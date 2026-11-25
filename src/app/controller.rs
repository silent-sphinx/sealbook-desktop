//! The app's one owner of state: where the data comes from, what the person has
//! chosen to look at, and the views that show it. Slint callbacks call into it,
//! and so do vault events, so every change reaches the screen the same way.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use std::path::PathBuf;
use std::time::Duration;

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

mod bookmarks;
pub(crate) mod tasks;

use super::accents::{ACCENTS_DARK, ACCENTS_LIGHT, DEFAULT_ACCENT};
use super::idle::{self, Idle};
use super::prefs::DevicePrefs;
use super::status::Status;
use super::theme::{self, ThemeMode};
use crate::bookmarks::bridge::BookmarksView;
use crate::contacts::books;
use crate::contacts::bridge::ContactsView;
use crate::contacts::edit::{self, ContactForm, Relation};
use crate::contacts::model::{self, View, ViewState};
use crate::contacts::photo;
use crate::demo::DemoData;
use crate::tasks::bridge::TasksView;
use crate::tasks::model::TaskView;
use crate::{
    AccentOption, AppWindow, AuthBridge, ContactForm as FormRow, ContactsBridge, DialogKind,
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
    tasks: TasksView,
    bookmarks: BookmarksView,
    bookmark_state: bookmarks::BookmarkState,
    task_view: TaskView,
    selected_task: Option<String>,
    reload_task_detail: bool,
    parent_choices: Vec<String>,
    state: ViewState,
    picker: Option<(Relation, String)>,
    dark: bool,
    prefs: DevicePrefs,
    /// What the OS reports, tracked because Slint cannot hand it back once the palette is overridden.
    system_dark: bool,
    accent: String,
    idle: Option<Idle>,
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
            tasks: TasksView::new(ui),
            bookmarks: BookmarksView::new(ui),
            bookmark_state: bookmarks::BookmarkState::default(),
            task_view: TaskView::default(),
            selected_task: None,
            reload_task_detail: false,
            parent_choices: Vec::new(),
            state,
            picker: None,
            dark,
            prefs: DevicePrefs::default(),
            system_dark: dark,
            accent: DEFAULT_ACCENT.to_string(),
            idle: None,
        }
    }

    /// Hands over the device's saved choices and the idle timer they drive.
    pub fn configure_device(&mut self, prefs: DevicePrefs, system_dark: bool, idle: Option<Idle>) {
        self.prefs = prefs;
        self.system_dark = system_dark;
        self.idle = idle;
        self.show_prefs();
    }

    pub fn system_theme_changed(&mut self, dark: bool) {
        self.system_dark = dark;
        if self.prefs.theme == ThemeMode::System {
            self.restyle();
        }
    }

    /// Applies the theme mode and accent as they stand now.
    fn restyle(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let dark = self.prefs.theme.resolve(self.system_dark);
        theme::apply(&ui, dark, &self.accent);
        self.set_dark(dark);
        self.show_prefs();
    }

    fn show_prefs(&self) {
        let options: Vec<AccentOption> = if self.dark {
            &ACCENTS_DARK
        } else {
            &ACCENTS_LIGHT
        }
        .iter()
        .map(|(key, pair)| AccentOption {
            key: (*key).into(),
            color: theme::colour(pair.base),
        })
        .collect();
        let labels: Vec<SharedString> = idle::CHOICES_MINUTES
            .iter()
            .map(|minutes| idle::choice_label(*minutes).into())
            .collect();
        let theme_index = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
            .iter()
            .position(|mode| *mode == self.prefs.theme)
            .unwrap_or(0);
        let lock_index = idle::CHOICES_MINUTES
            .iter()
            .position(|minutes| *minutes == self.prefs.auto_lock_minutes)
            .unwrap_or(0);
        self.with_shell(|shell| {
            shell.set_accent_options(ModelRc::new(VecModel::from(options)));
            shell.set_accent_key(self.accent.as_str().into());
            shell.set_auto_lock_labels(ModelRc::new(VecModel::from(labels)));
            shell.set_auto_lock_index(lock_index as i32);
            shell.set_theme_index(theme_index as i32);
        });
    }

    fn save_prefs(&self) {
        let Some(root) = &self.data_root else { return };
        if let Err(error) = self.prefs.save(root) {
            toast(
                &self.ui,
                &format!("Could not save this setting: {error}"),
                true,
            );
        }
    }

    fn choose_theme(&mut self, index: i32) {
        let modes = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
        let Some(mode) = usize::try_from(index).ok().and_then(|i| modes.get(i)) else {
            return;
        };
        self.prefs.theme = *mode;
        self.save_prefs();
        self.restyle();
    }

    fn choose_auto_lock(&mut self, index: i32) {
        let Some(minutes) = usize::try_from(index)
            .ok()
            .and_then(|i| idle::CHOICES_MINUTES.get(i))
        else {
            return;
        };
        self.prefs.auto_lock_minutes = *minutes;
        self.save_prefs();
        if let Some(idle) = &self.idle {
            idle.timeout_changed(idle::timeout_from_minutes(*minutes));
        }
        self.show_prefs();
    }

    /// The accent follows the account, so it is written to the vault and every
    /// device restyles when the change arrives. Demo data has no vault to write to.
    fn choose_accent(&mut self, key: &str) {
        if self.vault.is_none() {
            self.accent = key.to_string();
            self.restyle();
            return;
        }
        let key = key.to_string();
        let ui = self.ui.clone();
        self.write(
            "save accent",
            move |context| {
                let mut draft = context.model.settings().draft();
                draft.accent = key;
                Ok(vec![context.editor.settings(&draft)?])
            },
            move |error| {
                if let Some(error) = error {
                    toast(&ui, &format!("Could not change the accent: {error}"), true);
                }
            },
        );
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
        // Another device may have trashed the book being viewed.
        if let View::Book(id) = &self.state.view {
            if model::is_trashed_book(&books, id) {
                self.state
                    .select_view(View::Book(default_address_book_id()));
            }
        }
        let order = model::listed_ids(&contacts, &books, &self.state);
        self.state.keep_listed(&order);
        let snapshot = model::build(&contacts, &books, &self.state);
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_bulk_allowed(self.state.view != View::Trash);
        bridge.set_bulk_restores(self.state.view == View::ArchivedContacts);
        self.contacts.show(&ui, &snapshot, self.dark);
        self.refresh_tasks();
        self.refresh_bookmarks();
    }

    /// Routes what the vault reports to the views it affects.
    pub fn on_vault_event(&mut self, event: VaultEvent) {
        if self.status.apply(&event) {
            self.show_status();
        }
        match event {
            VaultEvent::Snapshot { model, changes, .. } => {
                let accent = changes
                    .touches(CorePayloadKind::AccountSettings)
                    .then(|| model.settings().accent)
                    .filter(|accent| *accent != self.accent);
                self.source = Source::Live(model);
                if let Some(accent) = accent {
                    self.accent = accent;
                    self.restyle();
                }
                if changes.touches(CorePayloadKind::Contact)
                    || changes.touches(CorePayloadKind::AddressBook)
                {
                    self.refresh();
                } else if changes.touches(CorePayloadKind::Task)
                    || changes.touches(CorePayloadKind::TaskList)
                {
                    self.refresh_tasks();
                }
                if changes.touches(CorePayloadKind::Bookmark)
                    || changes.touches(CorePayloadKind::BookmarkCollection)
                {
                    self.refresh_bookmarks();
                }
            }
            VaultEvent::Locked => {
                self.source = Source::Live(Arc::default());
                self.state = ViewState::default();
                self.task_view = TaskView::default();
                self.bookmark_state = bookmarks::BookmarkState::default();
                self.refresh();
                if let Some(ui) = self.ui.upgrade() {
                    let shell = ui.global::<ShellBridge>();
                    shell.set_dialog(DialogKind::None);
                    shell.set_dialog_busy(false);
                    shell.set_new_phrase_words(ModelRc::default());
                    if let Some(root) = &self.data_root {
                        crate::auth::screen::show_home(&ui, root, self.account.as_ref());
                    }
                }
            }
            VaultEvent::Notice(message) => toast(&self.ui, &message, false),
            VaultEvent::Sync(_) | VaultEvent::SignInNeeded | VaultEvent::RotationOwed { .. } => {}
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

    pub(super) fn lock(&self) {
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

    /// Opens a linked person's card, in whichever list holds it.
    fn open_linked(&mut self, id: &str) {
        let view = match &self.source {
            Source::Demo(data) => data
                .contacts
                .iter()
                .find(|card| card.id == id)
                .map(model::view_of),
            Source::Live(model) => model
                .contacts()
                .find(|card| card.id == id)
                .map(model::view_of),
        };
        let Some(view) = view else { return };
        self.state.select_view(view);
        self.select_contact(id);
    }

    fn select_contact(&mut self, id: &str) {
        self.state.selected = Some(id.to_string());
        self.refresh();
    }

    fn toggle_check(&mut self, id: &str, range: bool) {
        if range {
            let order = self.listed_ids();
            self.state.check_range(id, &order);
        } else {
            self.state.toggle_checked(id);
        }
        self.refresh();
    }

    fn listed_ids(&self) -> Vec<String> {
        let (contacts, books): (Vec<&CoreContact>, Vec<&sealbook_core::CoreAddressBook>) =
            match &self.source {
                Source::Demo(data) => (data.contacts.iter().collect(), data.books.iter().collect()),
                Source::Live(model) => {
                    (model.contacts().collect(), model.address_books().collect())
                }
            };
        model::listed_ids(&contacts, &books, &self.state)
    }

    /// Writes one change per ticked card, then drops the selection. Cards the
    /// change does not apply to are skipped.
    fn bulk(
        &mut self,
        what: &'static str,
        change: impl Fn(&EditContext<'_>, &CoreContact) -> Result<Option<PendingWrite>, CoreError>
            + Send
            + 'static,
    ) {
        let ids = std::mem::take(&mut self.state.checked);
        self.state.anchor = None;
        if let Some(open) = &self.state.selected {
            if ids.contains(open) {
                self.state.selected = None;
            }
        }
        self.refresh();
        self.write(
            what,
            move |ctx| {
                let mut writes = Vec::new();
                for id in &ids {
                    if let Some(card) = ctx.model.contacts().find(|card| card.id == *id) {
                        writes.extend(change(ctx, card)?);
                    }
                }
                Ok(writes)
            },
            report(&self.ui, what),
        );
    }

    fn bulk_archive(&mut self) {
        let archive = self.state.view != View::ArchivedContacts;
        self.bulk("archive contacts", move |ctx, card| {
            match edit::archived(card, archive) {
                Some(draft) => Ok(Some(ctx.editor.contact(&card.id, &draft)?)),
                None => Ok(None),
            }
        });
    }

    fn bulk_trash(&mut self) {
        self.bulk("trash contacts", |ctx, card| {
            trash::trash(&ctx.editor, ctx.model, &card.id, ctx.now)
        });
    }

    fn bulk_move(&mut self, book_id: String) {
        self.bulk(
            "move contacts",
            move |ctx, card| match edit::moved_to_book(card, &book_id) {
                Some(draft) => Ok(Some(ctx.editor.contact(&card.id, &draft)?)),
                None => Ok(None),
            },
        );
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

    fn book(&self, id: &str) -> Option<&sealbook_core::CoreAddressBook> {
        match &self.source {
            Source::Demo(data) => data.books.iter().find(|book| book.id == id),
            Source::Live(model) => model.address_books().find(|book| book.id == id),
        }
    }

    fn open_book_editor(&self, id: &str) {
        let book = self.book(id);
        let name = book.map(|book| book.name.clone()).unwrap_or_default();
        let archived = book.is_some_and(|book| book.archived);
        self.with_contacts(|bridge| {
            bridge.set_book_editor_id(id.into());
            bridge.set_book_editor_name(name.into());
            bridge.set_book_editor_archived(archived);
            bridge.set_book_editor_protected(books::is_default(id));
            bridge.set_book_error("".into());
            bridge.set_book_editor_open(true);
        });
    }

    /// Writes a book from the editor and closes it, or says why it could not.
    fn change_book(&self, id: String, name: Option<String>, archive: Option<bool>, leave: bool) {
        if let Some(name) = &name {
            if let Err(message) = books::validate_name(name) {
                self.with_contacts(|bridge| bridge.set_book_error(message.into()));
                return;
            }
        }
        let ui = self.ui.clone();
        let created = id.is_empty().then(new_id);
        let target = created.clone().unwrap_or_else(|| id.clone());
        let view_id = target.clone();
        self.write(
            "save address book",
            move |ctx| {
                let book = ctx.model.address_books().find(|book| book.id == target);
                let raw = ctx.model.get(&target).map(|entry| entry.raw.as_str());
                let name = name
                    .or_else(|| book.map(|book| book.name.clone()))
                    .unwrap_or_default();
                let archived = archive.unwrap_or_else(|| book.is_some_and(|book| book.archived));
                let draft = books::draft(book, raw, &name, archived);
                Ok(vec![ctx.editor.address_book(&target, &draft)?])
            },
            move |error| {
                let Some(ui) = ui.upgrade() else { return };
                let bridge = ui.global::<ContactsBridge>();
                match error {
                    None => {
                        bridge.set_book_editor_open(false);
                        with_controller(|controller| {
                            if leave {
                                controller.leave_book(&view_id);
                            } else if created.is_some() {
                                controller.state.select_view(View::Book(view_id));
                                controller.refresh();
                            }
                        });
                    }
                    Some(message) => bridge.set_book_error(message.into()),
                }
            },
        );
    }

    /// Back to the default book when the one being looked at goes away.
    fn leave_book(&mut self, id: &str) {
        if self.state.view == View::Book(id.to_string()) {
            self.state
                .select_view(View::Book(default_address_book_id()));
        }
        self.refresh();
    }

    fn trash_book(&self, id: String) {
        if books::is_default(&id) {
            return;
        }
        let ui = self.ui.clone();
        let view_id = id.clone();
        self.write(
            "trash address book",
            move |ctx| {
                Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                    .into_iter()
                    .collect())
            },
            move |error| {
                let Some(ui) = ui.upgrade() else { return };
                let bridge = ui.global::<ContactsBridge>();
                match error {
                    None => {
                        bridge.set_book_editor_open(false);
                        with_controller(|controller| controller.leave_book(&view_id));
                    }
                    Some(message) => bridge.set_book_error(message.into()),
                }
            },
        );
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
        self.write(what, move |ctx| build(ctx, &id), report(&self.ui, what));
    }

    /// Asks for a picture and sets it as the open card's photo.
    fn change_photo(&self) {
        if self.state.selected.is_none() {
            return;
        }
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Choose a photo")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let bytes = file.read().await;
            with_controller(|controller| controller.set_photo(&bytes));
        });
    }

    fn set_photo(&self, bytes: &[u8]) {
        let Some(id) = self.state.selected.clone() else {
            return;
        };
        let uri = match photo::avatar_uri(bytes) {
            Ok(uri) => uri,
            Err(message) => {
                eprintln!("set photo: {message}");
                toast(&self.ui, &message, true);
                return;
            }
        };
        self.write(
            "set photo",
            move |ctx| {
                let card = ctx.model.contacts().find(|card| card.id == id);
                let Some(card) = card else {
                    return Ok(Vec::new());
                };
                let mut draft = card.draft();
                draft.avatar = Some(uri);
                Ok(vec![ctx.editor.contact(&id, &draft)?])
            },
            report(&self.ui, "set photo"),
        );
    }

    /// Clears the open card's photo, so its initials show again.
    fn remove_photo(&self) {
        let Some(id) = self.state.selected.clone() else {
            return;
        };
        self.write(
            "remove photo",
            move |ctx| {
                let card = ctx.model.contacts().find(|card| card.id == id);
                let Some(card) = card.filter(|card| card.avatar.is_some()) else {
                    return Ok(Vec::new());
                };
                let mut draft = card.draft();
                draft.avatar = None;
                Ok(vec![ctx.editor.contact(&id, &draft)?])
            },
            report(&self.ui, "remove photo"),
        );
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
                    Err(error) => {
                        eprintln!("unlink: {error}");
                        toast(&self.ui, &format!("Could not unlink: {error}"), true);
                    }
                }
                self.refresh();
            }
            Source::Live(_) => {
                let linked_id = linked_id.to_string();
                self.write(
                    "unlink",
                    move |ctx| pair_writes(ctx, &selected, &linked_id, relation, false),
                    |_| {},
                );
            }
        }
    }

    /// Opens the picker for one relation of the open card.
    fn open_picker(&mut self, relation: Relation) {
        self.picker = Some((relation, String::new()));
        self.show_picker();
        self.with_contacts(|bridge| {
            bridge.set_picker_title(
                format!("Link a contact to {}", relation.as_str().to_lowercase()).into(),
            );
            bridge.set_picker_open(true);
        });
    }

    fn show_picker(&mut self) {
        let (Some(ui), Some((relation, search)), Some(card)) =
            (self.ui.upgrade(), self.picker.clone(), self.selected_card())
        else {
            return;
        };
        let all: Vec<&CoreContact> = match &self.source {
            Source::Demo(data) => data.contacts.iter().collect(),
            Source::Live(model) => model.contacts().collect(),
        };
        let candidates = edit::link_candidates(card, relation, &all, &search);
        self.contacts.show_picker(&ui, &candidates, self.dark);
    }

    fn close_picker(&mut self) {
        self.picker = None;
        self.with_contacts(|bridge| bridge.set_picker_open(false));
    }

    fn link_to(&mut self, other_id: String) {
        let (Some((relation, _)), Some(selected)) =
            (self.picker.clone(), self.state.selected.clone())
        else {
            return;
        };
        self.close_picker();
        self.write(
            "link",
            move |ctx| pair_writes(ctx, &selected, &other_id, relation, true),
            report(&self.ui, "link contacts"),
        );
    }
}

/// The writes that link or unlink two cards: each side gets the same change, as
/// the web does, so neither keeps pointing at the other. A card that is gone
/// (deleted elsewhere) is skipped.
fn pair_writes(
    ctx: &EditContext<'_>,
    id: &str,
    other_id: &str,
    relation: Relation,
    add: bool,
) -> Result<Vec<PendingWrite>, CoreError> {
    let find = |wanted: &str| ctx.model.contacts().find(|card| card.id == wanted);
    let (Some(card), other) = (find(id), find(other_id)) else {
        return Ok(Vec::new());
    };
    let change = |from: &CoreContact, to: &CoreContact| {
        if add {
            edit::link(from, relation, to)
        } else {
            edit::unlink(from, relation, &to.id)
        }
    };
    let mut writes = Vec::new();
    if let Some(other) = other {
        if let Some(draft) = change(card, other) {
            writes.push(ctx.editor.contact(id, &draft)?);
        }
        if let Some(draft) = change(other, card) {
            writes.push(ctx.editor.contact(other_id, &draft)?);
        }
    } else if !add {
        let draft = edit::unlink(card, relation, other_id);
        if let Some(draft) = draft {
            writes.push(ctx.editor.contact(id, &draft)?);
        }
    }
    Ok(writes)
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
        if let Some(ui) = this.ui.upgrade() {
            crate::auth::screen::show_home(&ui, &root, None);
        }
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
            let mut controller = controller.borrow_mut();
            if let (Some(ui), Some(first)) =
                (controller.ui.upgrade(), entry.username.chars().next())
            {
                ui.set_account_initial(first.to_uppercase().to_string().into());
            }
            controller.account = Some(entry);
        }
    });
}

/// Connects the shell's callbacks (banner, dialogs, lock) to the controller.
fn wire_shell(ui: &AppWindow, controller: &Shared) {
    let shell = ui.global::<ShellBridge>();
    let shared = Rc::clone(controller);
    shell.on_sync_now(move || shared.borrow().sync_now());
    let shared = Rc::clone(controller);
    shell.on_set_theme_index(move |index| shared.borrow_mut().choose_theme(index));
    let shared = Rc::clone(controller);
    shell.on_set_auto_lock_index(move |index| shared.borrow_mut().choose_auto_lock(index));
    let shared = Rc::clone(controller);
    shell.on_set_accent(move |key| shared.borrow_mut().choose_accent(&key));
    let shared = Rc::clone(controller);
    shell.on_lock(move || shared.borrow().lock());
    let shared = Rc::clone(controller);
    shell.on_open_dialog(move |kind| shared.borrow().open_dialog(kind));
    let shared = Rc::clone(controller);
    shell.on_dismiss_toast(move || {
        TOAST_TIMER.with(|timer| timer.stop());
        shared
            .borrow()
            .with_shell(|shell| shell.set_toast_text("".into()));
    });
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
    tasks::wire(ui, controller);
    bookmarks::wire(ui, controller);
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
    bridge.on_open_linked(move |id| shared.borrow_mut().open_linked(&id));
    let shared = Rc::clone(controller);
    bridge.on_select_contact(move |id| shared.borrow_mut().select_contact(&id));
    let shared = Rc::clone(controller);
    bridge.on_toggle_check(move |id, range| shared.borrow_mut().toggle_check(&id, range));
    let shared = Rc::clone(controller);
    bridge.on_clear_checked(move || {
        let mut controller = shared.borrow_mut();
        controller.state.clear_checked();
        controller.refresh();
    });
    let shared = Rc::clone(controller);
    bridge.on_bulk_archive(move || shared.borrow_mut().bulk_archive());
    let shared = Rc::clone(controller);
    bridge.on_bulk_trash(move || {
        let mut controller = shared.borrow_mut();
        controller.close_dialog();
        controller.bulk_trash();
    });
    let shared = Rc::clone(controller);
    bridge.on_bulk_move(move |book| {
        let mut controller = shared.borrow_mut();
        controller.close_dialog();
        controller.bulk_move(book.into());
    });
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
    bridge.on_open_link(move |kind| match Relation::parse(&kind) {
        Some(relation) => shared.borrow_mut().open_picker(relation),
        None => eprintln!("link: unknown relationship kind {kind:?}"),
    });
    let shared = Rc::clone(controller);
    bridge.on_link_search(move |text| {
        let mut controller = shared.borrow_mut();
        if let Some((_, search)) = &mut controller.picker {
            *search = text.into();
        }
        controller.show_picker();
    });
    let shared = Rc::clone(controller);
    bridge.on_link_to(move |id| shared.borrow_mut().link_to(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_close_picker(move || shared.borrow_mut().close_picker());
    let shared = Rc::clone(controller);
    bridge.on_new_book(move || shared.borrow().open_book_editor(""));
    let shared = Rc::clone(controller);
    bridge.on_edit_book(move |id| shared.borrow().open_book_editor(&id));
    let shared = Rc::clone(controller);
    bridge.on_save_book(move |id, name| {
        shared
            .borrow()
            .change_book(id.into(), Some(name.into()), None, false);
    });
    let shared = Rc::clone(controller);
    bridge.on_toggle_book_archive(move |id| {
        let controller = shared.borrow();
        let archive = controller.book(&id).map(|book| !book.archived);
        // Archiving the book being viewed leaves it; unarchiving one stays on it.
        let leave = archive == Some(true);
        controller.change_book(id.into(), None, archive, leave);
    });
    let shared = Rc::clone(controller);
    bridge.on_trash_book(move |id| shared.borrow().trash_book(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_close_book_editor(move || {
        shared
            .borrow()
            .with_contacts(|b| b.set_book_editor_open(false));
    });
    let shared = Rc::clone(controller);
    bridge.on_archive_contact(move || shared.borrow_mut().archive_contact());
    let shared = Rc::clone(controller);
    bridge.on_trash_contact(move || shared.borrow_mut().trash_contact());
    let shared = Rc::clone(controller);
    bridge.on_restore_contact(move || shared.borrow_mut().restore_contact());
    let shared = Rc::clone(controller);
    bridge.on_purge_contact(move || shared.borrow().open_dialog(DialogKind::PurgeContact));
    let shared = Rc::clone(controller);
    bridge.on_change_photo(move || shared.borrow().change_photo());
    let shared = Rc::clone(controller);
    bridge.on_remove_photo(move || shared.borrow().remove_photo());
    let shared = Rc::clone(controller);
    bridge.on_unlink(move |kind, id| match Relation::parse(&kind) {
        Some(relation) => shared.borrow_mut().unlink(relation, &id),
        None => eprintln!("unlink: unknown relationship kind {kind:?}"),
    });
}

thread_local! {
    static CURRENT: RefCell<Option<Shared>> = const { RefCell::new(None) };
    static TOAST_TIMER: slint::Timer = slint::Timer::default();
}

/// Debug driver only: sets the open card's photo as if the picker had returned it.
#[cfg(debug_assertions)]
pub fn drive_photo(bytes: &[u8]) {
    with_controller(|controller| controller.set_photo(bytes));
}

/// Shows a message at the bottom of the window and clears it after a few seconds.
/// A newer message restarts the clock, so it is never cut short by an older one.
pub fn toast(ui: &slint::Weak<AppWindow>, text: &str, error: bool) {
    let Some(window) = ui.upgrade() else { return };
    let shell = window.global::<ShellBridge>();
    shell.set_toast_text(text.into());
    shell.set_toast_error(error);
    let ui = ui.clone();
    let lifetime = Duration::from_secs(if error { 7 } else { 4 });
    TOAST_TIMER.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, lifetime, move || {
            if let Some(window) = ui.upgrade() {
                window.global::<ShellBridge>().set_toast_text("".into());
            }
        });
    });
}

/// A write's `done` for callers with nothing else to update: a failure becomes a toast.
fn report(
    ui: &slint::Weak<AppWindow>,
    what: &'static str,
) -> impl FnOnce(Option<String>) + 'static {
    let ui = ui.clone();
    move |error| {
        if let Some(error) = error {
            toast(&ui, &format!("Could not {what}: {error}"), true);
        }
    }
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
