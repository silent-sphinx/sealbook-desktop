//! The app's one owner of state: where the data comes from, what the person has
//! chosen to look at, and the views that show it. Slint callbacks call into it,
//! and so do vault events, so every change reaches the screen the same way.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use sealbook_core::{contact_parse, contact_write, CoreContact, CorePayloadKind};
use sealbook_vault::{EventSink, VaultEvent, VaultHandle, VaultModel};
use slint::ComponentHandle;

use crate::contacts::bridge::ContactsView;
use crate::contacts::edit::{self, Relation};
use crate::contacts::model::{self, View, ViewState};
use crate::demo::DemoData;
use crate::{AppWindow, ContactsBridge};

/// The data on screen: a made-up account, or the unlocked vault's model.
pub enum Source {
    Demo(DemoData),
    Live(Arc<VaultModel>),
}

pub struct Controller {
    ui: slint::Weak<AppWindow>,
    source: Source,
    vault: Option<VaultHandle>,
    contacts: ContactsView,
    state: ViewState,
    dark: bool,
}

pub type Shared = Rc<RefCell<Controller>>;

impl Controller {
    pub fn new(
        ui: &AppWindow,
        source: Source,
        vault: Option<VaultHandle>,
        state: ViewState,
        dark: bool,
    ) -> Self {
        Self {
            ui: ui.as_weak(),
            source,
            vault,
            contacts: ContactsView::new(ui),
            state,
            dark,
        }
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
        self.refresh();
    }

    pub fn refresh(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (contacts, books) = match &self.source {
            Source::Demo(data) => (
                data.contacts.iter().collect::<Vec<_>>(),
                data.books.iter().collect::<Vec<_>>(),
            ),
            Source::Live(model) => (model.contacts().collect(), model.address_books().collect()),
        };
        let snapshot = model::build(&contacts, &books, &self.state);
        self.contacts.show(&ui, &snapshot, self.dark);
    }

    /// Routes what the vault reports to the views it affects.
    pub fn on_vault_event(&mut self, event: VaultEvent) {
        match event {
            VaultEvent::Snapshot { model, changes, .. } => {
                self.source = Source::Live(model);
                if changes.touches(CorePayloadKind::Contact)
                    || changes.touches(CorePayloadKind::AddressBook)
                {
                    self.refresh();
                }
            }
            VaultEvent::Locked => {
                self.source = Source::Live(Arc::default());
                self.state = ViewState::default();
                self.refresh();
            }
            VaultEvent::Sync(_)
            | VaultEvent::Notice(_)
            | VaultEvent::SignInNeeded
            | VaultEvent::RotationOwed { .. } => {}
        }
    }

    fn select_view(&mut self, view: View) {
        self.state.select_view(view);
        self.refresh();
    }

    fn select_contact(&mut self, id: &str) {
        self.state.selected = Some(id.to_string());
        self.refresh();
    }

    fn unlink(&mut self, relation: Relation, linked_id: &str) {
        let Some(selected) = self.state.selected.clone() else {
            return;
        };
        match &mut self.source {
            Source::Demo(data) => {
                let Some(slot) = data.contacts.iter_mut().find(|card| card.id == selected) else {
                    return;
                };
                let Some(draft) = edit::unlink(slot, relation, linked_id) else {
                    return;
                };
                let now = jiff::Timestamp::now().to_string();
                match contact_write(&draft, &now) {
                    Ok(raw) => *slot = contact_parse(&selected, &raw),
                    Err(error) => eprintln!("unlink: {error}"),
                }
                self.refresh();
            }
            Source::Live(_) => {
                let Some(vault) = &self.vault else { return };
                let linked_id = linked_id.to_string();
                let reply = vault.edit(move |ctx| {
                    let card: Option<&CoreContact> =
                        ctx.model.contacts().find(|card| card.id == selected);
                    match card.and_then(|card| edit::unlink(card, relation, &linked_id)) {
                        Some(draft) => Ok(vec![ctx.editor.contact(&selected, &draft)?]),
                        None => Ok(Vec::new()),
                    }
                });
                // The vault's snapshot event redraws; only a failure needs saying here.
                let _ = slint::spawn_local(async move {
                    if let Ok(Err(error)) = reply.await {
                        eprintln!("unlink: {error}");
                    }
                });
            }
        }
    }
}

/// Connects the Contacts screen's callbacks to the controller.
pub fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<ContactsBridge>();

    let shared = Rc::clone(controller);
    bridge.on_select_book(move |id| {
        shared.borrow_mut().select_view(View::Book(id.into()));
    });
    let shared = Rc::clone(controller);
    bridge.on_select_archived_contacts(move || {
        shared.borrow_mut().select_view(View::ArchivedContacts);
    });
    let shared = Rc::clone(controller);
    bridge.on_select_trash(move || shared.borrow_mut().select_view(View::Trash));
    let shared = Rc::clone(controller);
    bridge.on_select_contact(move |id| shared.borrow_mut().select_contact(&id));
    let shared = Rc::clone(controller);
    bridge.on_close_detail(move || {
        let mut controller = shared.borrow_mut();
        controller.state.selected = None;
        controller.refresh();
    });
    let shared = Rc::clone(controller);
    bridge.on_search_edited(move |text| {
        let mut controller = shared.borrow_mut();
        controller.state.search = text.into();
        controller.refresh();
    });
    let shared = Rc::clone(controller);
    bridge.on_unlink(move |kind, id| match Relation::parse(&kind) {
        Some(relation) => shared.borrow_mut().unlink(relation, &id),
        None => eprintln!("unlink: unknown relationship kind {kind:?}"),
    });
}

thread_local! {
    static CURRENT: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

pub fn install(controller: &Shared) {
    CURRENT.with(|slot| *slot.borrow_mut() = Some(Rc::clone(controller)));
}

pub fn event_sink() -> EventSink {
    Arc::new(|event| {
        let _ = slint::invoke_from_event_loop(move || {
            CURRENT.with(|slot| {
                if let Some(controller) = slot.borrow().as_ref() {
                    controller.borrow_mut().on_vault_event(event);
                }
            });
        });
    })
}
