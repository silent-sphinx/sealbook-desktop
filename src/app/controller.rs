//! The app's one owner of state: where the data comes from, what the person has
//! chosen to look at, and the views that show it. Slint callbacks call into it,
//! and so do vault events, so every change reaches the screen the same way.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use std::path::PathBuf;

use sealbook_core::{
    contact_parse, contact_write, default_address_book_id, CoreContact, CoreError, CorePayloadKind,
    PendingWrite,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::store::{self, Store};
use sealbook_vault::{trash, EditContext};
use sealbook_vault::{AccountEntry, EventSink, KeyChange, VaultEvent, VaultHandle, VaultModel};
use slint::ComponentHandle;
use slint::{ModelRc, SharedString, VecModel};

use super::status::Status;
use crate::contacts::bridge::ContactsView;
use crate::contacts::edit::{self, ContactForm, Relation};
use crate::contacts::model::{self, View, ViewState};
use crate::demo::DemoData;
use crate::{
    AppWindow, AuthBridge, AuthStep, ContactForm as FormRow, ContactsBridge, DialogKind,
    ShellBridge,
};

/// The data on screen: a made-up account, or the unlocked vault's model.
pub enum Source {
    Demo(DemoData),
    Live(Arc<VaultModel>),
}

pub struct Controller {
    ui: slint::Weak<AppWindow>,
    source: Source,
    vault: Option<VaultHandle>,
    data_root: Option<PathBuf>,
    account: Option<AccountEntry>,
    status: Status,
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
        data_root: Option<PathBuf>,
        state: ViewState,
        dark: bool,
    ) -> Self {
        Self {
            ui: ui.as_weak(),
            source,
            vault,
            data_root,
            account: None,
            status: Status::default(),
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
        if self.status.apply(&event) {
            self.show_status();
        }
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
                if let Some(ui) = self.ui.upgrade() {
                    let shell = ui.global::<ShellBridge>();
                    shell.set_dialog(DialogKind::None);
                    shell.set_dialog_busy(false);
                    shell.set_new_phrase_words(ModelRc::default());
                    ui.global::<AuthBridge>().set_step(AuthStep::Signin);
                }
            }
            VaultEvent::Sync(_)
            | VaultEvent::Notice(_)
            | VaultEvent::SignInNeeded
            | VaultEvent::RotationOwed { .. } => {}
        }
    }

    fn show_status(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let shell = ui.global::<ShellBridge>();
        let (kind, text) = self.status.banner();
        shell.set_banner_kind(kind);
        shell.set_banner_text(text.into());
        shell.set_outbox_text(self.status.outbox_text().into());
        shell.set_outbox_failed(self.status.failed() as i32);
        shell.set_syncing(self.status.syncing());
    }

    fn with_shell(&self, apply: impl FnOnce(&ShellBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<ShellBridge>());
        }
    }

    fn open_dialog(&self, kind: DialogKind) {
        self.with_shell(|shell| {
            shell.set_dialog_error("".into());
            shell.set_dialog(kind);
        });
    }

    fn close_dialog(&self) {
        self.with_shell(|shell| {
            if !shell.get_dialog_busy() {
                shell.set_dialog(DialogKind::None);
                shell.set_new_phrase_words(ModelRc::default());
            }
        });
    }

    fn dialog_failed(&self, message: &str) {
        self.with_shell(|shell| {
            shell.set_dialog_busy(false);
            shell.set_dialog_error(message.into());
        });
    }

    fn dialog_working(&self) {
        self.with_shell(|shell| {
            shell.set_dialog_error("".into());
            shell.set_dialog_busy(true);
        });
    }

    fn lock(&self) {
        if let Some(vault) = &self.vault {
            drop(vault.lock());
        }
    }

    fn sync_now(&self) {
        if let Some(vault) = &self.vault {
            vault.sync_now();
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

    /// The open card, from whichever source is showing.
    fn selected_card(&self) -> Option<&CoreContact> {
        let id = self.state.selected.as_deref()?;
        match &self.source {
            Source::Demo(data) => data.contacts.iter().find(|card| card.id == id),
            Source::Live(model) => model.contacts().find(|card| card.id == id),
        }
    }

    fn with_contacts(&self, apply: impl FnOnce(&ContactsBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<ContactsBridge>());
        }
    }

    fn open_editor(&self, form: ContactForm, is_new: bool) {
        self.with_contacts(|bridge| {
            bridge.set_form(FormRow {
                name: form.name.into(),
                nickname: form.nickname.into(),
                email: form.email.into(),
                phone: form.phone.into(),
                organisation: form.organisation.into(),
                job_title: form.job_title.into(),
                book_id: form.book_id.into(),
            });
            bridge.set_form_error("".into());
            bridge.set_editor_new(is_new);
            bridge.set_editor_open(true);
        });
    }

    fn new_contact(&self) {
        let book_id = match &self.state.view {
            View::Book(id) => id.clone(),
            _ => default_address_book_id(),
        };
        self.open_editor(
            ContactForm {
                book_id,
                ..Default::default()
            },
            true,
        );
    }

    fn edit_contact(&self) {
        if let Some(card) = self.selected_card() {
            self.open_editor(edit::form_of(card), false);
        }
    }

    /// Queues `build`'s writes. `done` runs once the vault has saved them, with
    /// the error text if it could not.
    fn write(
        &self,
        what: &'static str,
        build: impl FnOnce(&EditContext<'_>) -> Result<Vec<PendingWrite>, CoreError> + Send + 'static,
        done: impl FnOnce(Option<String>) + 'static,
    ) {
        let Some(vault) = &self.vault else {
            done(Some("This is demo data, so it can't be changed.".into()));
            return;
        };
        let reply = vault.edit(build);
        let _ = slint::spawn_local(async move {
            let error = match reply.await {
                Ok(Ok(_)) => None,
                Ok(Err(error)) => Some(error.to_string()),
                Err(_) => Some("The vault is not running.".into()),
            };
            if let Some(error) = &error {
                eprintln!("{what}: {error}");
            }
            done(error);
        });
    }

    fn save_form(&self, form: ContactForm) {
        if let Err(message) = edit::validate(&form) {
            self.with_contacts(|bridge| bridge.set_form_error(message.into()));
            return;
        }
        let existing = (!self.with_new_flag())
            .then(|| self.state.selected.clone())
            .flatten();
        let id = existing.clone().unwrap_or_else(new_id);
        let ui = self.ui.clone();
        let written_id = id.clone();
        self.write(
            "save contact",
            move |ctx| {
                let card = existing
                    .as_deref()
                    .and_then(|id| ctx.model.contacts().find(|card| card.id == id));
                let draft = edit::apply(&form, card);
                Ok(vec![ctx.editor.contact(&id, &draft)?])
            },
            move |error| {
                let Some(ui) = ui.upgrade() else { return };
                let bridge = ui.global::<ContactsBridge>();
                match error {
                    None => {
                        bridge.set_editor_open(false);
                        with_controller(|controller| {
                            controller.state.selected = Some(written_id);
                            controller.refresh();
                        });
                    }
                    Some(message) => bridge.set_form_error(message.into()),
                }
            },
        );
    }

    fn with_new_flag(&self) -> bool {
        self.ui
            .upgrade()
            .is_some_and(|ui| ui.global::<ContactsBridge>().get_editor_new())
    }

    /// A change to the open card that leaves it out of the current list.
    fn leave_card(
        &mut self,
        what: &'static str,
        build: impl FnOnce(&EditContext<'_>, &str) -> Result<Vec<PendingWrite>, CoreError>
            + Send
            + 'static,
    ) {
        let Some(id) = self.state.selected.take() else {
            return;
        };
        self.refresh();
        self.write(what, move |ctx| build(ctx, &id), |_| {});
    }

    fn archive_contact(&mut self) {
        let Some(archive) = self.selected_card().map(|card| !card.archived) else {
            return;
        };
        self.leave_card("archive contact", move |ctx, id| {
            let card = ctx.model.contacts().find(|card| card.id == id);
            match card.and_then(|card| edit::archived(card, archive)) {
                Some(draft) => Ok(vec![ctx.editor.contact(id, &draft)?]),
                None => Ok(Vec::new()),
            }
        });
    }

    fn trash_contact(&mut self) {
        self.leave_card("trash contact", |ctx, id| {
            Ok(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?
                .into_iter()
                .collect())
        });
    }

    fn restore_contact(&mut self) {
        self.leave_card("restore contact", |ctx, id| {
            Ok(trash::restore(&ctx.editor, ctx.model, id)?
                .into_iter()
                .collect())
        });
    }

    fn purge_contact(&mut self) {
        self.leave_card("delete contact", |ctx, id| {
            Ok(trash::purge(&ctx.editor, ctx.model, &[id.to_string()]))
        });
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

fn reconnect(controller: &Shared, password: String) {
    let reply = {
        let this = controller.borrow();
        let Some(vault) = &this.vault else { return };
        this.dialog_working();
        vault.reconnect(password)
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let result = reply.await;
        let mut this = controller.borrow_mut();
        match result {
            Ok(Ok(())) => {
                this.status.clear_sign_in_needed();
                this.with_shell(|shell| shell.set_dialog_busy(false));
                this.close_dialog();
                this.show_status();
                this.sync_now();
            }
            Ok(Err(error)) => this.dialog_failed(&error.to_string()),
            Err(_) => this.dialog_failed("The vault stopped before it could sign in."),
        }
    });
}

fn rotate(controller: &Shared) {
    let reply = {
        let this = controller.borrow();
        let Some(vault) = &this.vault else { return };
        this.dialog_working();
        vault.key_change(KeyChange::Rotate { revoke: Vec::new() })
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let result = reply.await;
        let mut this = controller.borrow_mut();
        match result {
            Ok(Ok(changed)) => {
                this.status.clear_rotation_owed();
                this.show_status();
                let words = changed.recovery_phrase.map(|phrase| {
                    phrase
                        .split_whitespace()
                        .enumerate()
                        .map(|(index, word)| SharedString::from(format!("{}. {word}", index + 1)))
                        .collect::<Vec<_>>()
                });
                this.with_shell(|shell| {
                    shell.set_dialog_busy(false);
                    match words {
                        Some(words) => {
                            shell.set_new_phrase_words(ModelRc::new(VecModel::from(words)));
                            shell.set_dialog(DialogKind::Phrase);
                        }
                        None => shell.set_dialog(DialogKind::None),
                    }
                });
            }
            Ok(Err(error)) => this.dialog_failed(&error.to_string()),
            Err(_) => this.dialog_failed("The vault stopped before it could rotate the key."),
        }
    });
}

/// Locks, then removes this device's saved copy of the account. The server
/// keeps the data, so it can be joined or recovered again.
fn sign_out(controller: &Shared) {
    let (reply, account, root) = {
        let this = controller.borrow();
        let (Some(vault), Some(account), Some(root)) =
            (&this.vault, this.account.clone(), this.data_root.clone())
        else {
            return;
        };
        this.dialog_working();
        (vault.lock(), account, root)
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let _ = reply.await;
        let dir = Store::account_dir(&root, account.account_id);
        let removed = match std::fs::remove_dir_all(&dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => {
                store::forget_account(&root, account.account_id).map_err(|error| error.to_string())
            }
        };
        let mut this = controller.borrow_mut();
        this.account = None;
        this.with_shell(|shell| {
            shell.set_dialog_busy(false);
            shell.set_dialog(DialogKind::None);
        });
        if let Err(message) = removed {
            if let Some(ui) = this.ui.upgrade() {
                ui.global::<AuthBridge>().set_error(
                    format!("Signed out, but the saved copy was not removed: {message}").into(),
                );
            }
        }
    });
}

/// Tells the controller which account the vault opened.
pub fn signed_in(entry: AccountEntry) {
    CURRENT.with(|slot| {
        if let Some(controller) = slot.borrow().as_ref() {
            controller.borrow_mut().account = Some(entry);
        }
    });
}

/// Connects the shell's callbacks (banner, dialogs, lock) to the controller.
fn wire_shell(ui: &AppWindow, controller: &Shared) {
    let shell = ui.global::<ShellBridge>();
    let shared = Rc::clone(controller);
    shell.on_sync_now(move || shared.borrow().sync_now());
    let shared = Rc::clone(controller);
    shell.on_lock(move || shared.borrow().lock());
    let shared = Rc::clone(controller);
    shell.on_open_dialog(move |kind| shared.borrow().open_dialog(kind));
    let shared = Rc::clone(controller);
    shell.on_close_dialog(move || shared.borrow().close_dialog());
    let shared = Rc::clone(controller);
    shell.on_reconnect(move |password| reconnect(&shared, password.into()));
    let shared = Rc::clone(controller);
    shell.on_rotate(move || rotate(&shared));
    let shared = Rc::clone(controller);
    shell.on_sign_out(move || sign_out(&shared));
    let shared = Rc::clone(controller);
    shell.on_confirm_purge(move || {
        let mut controller = shared.borrow_mut();
        controller.close_dialog();
        controller.purge_contact();
    });
}

/// Connects the Contacts screen's callbacks to the controller.
pub fn wire(ui: &AppWindow, controller: &Shared) {
    wire_shell(ui, controller);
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
    bridge.on_new_contact(move || shared.borrow().new_contact());
    let shared = Rc::clone(controller);
    bridge.on_edit_contact(move || shared.borrow().edit_contact());
    let shared = Rc::clone(controller);
    bridge.on_save_form(move |form| {
        shared.borrow().save_form(ContactForm {
            name: form.name.into(),
            nickname: form.nickname.into(),
            email: form.email.into(),
            phone: form.phone.into(),
            organisation: form.organisation.into(),
            job_title: form.job_title.into(),
            book_id: form.book_id.into(),
        });
    });
    let shared = Rc::clone(controller);
    bridge.on_close_editor(move || shared.borrow().with_contacts(|b| b.set_editor_open(false)));
    let shared = Rc::clone(controller);
    bridge.on_archive_contact(move || shared.borrow_mut().archive_contact());
    let shared = Rc::clone(controller);
    bridge.on_trash_contact(move || shared.borrow_mut().trash_contact());
    let shared = Rc::clone(controller);
    bridge.on_restore_contact(move || shared.borrow_mut().restore_contact());
    let shared = Rc::clone(controller);
    bridge.on_purge_contact(move || shared.borrow().open_dialog(DialogKind::PurgeContact));
    let shared = Rc::clone(controller);
    bridge.on_unlink(move |kind, id| match Relation::parse(&kind) {
        Some(relation) => shared.borrow_mut().unlink(relation, &id),
        None => eprintln!("unlink: unknown relationship kind {kind:?}"),
    });
}

thread_local! {
    static CURRENT: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn with_controller(apply: impl FnOnce(&mut Controller)) {
    CURRENT.with(|slot| {
        if let Some(controller) = slot.borrow().as_ref() {
            apply(&mut controller.borrow_mut());
        }
    });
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
