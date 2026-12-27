//! The app's one owner of state: where the data comes from, what the person has
//! chosen to look at, and the views that show it. Slint callbacks call into it,
//! and so do vault events, so every change reaches the screen the same way.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use sealbook_core::{
    contact_parse, contact_write, default_address_book_id, CoreContact, CoreError, CorePayloadKind,
    PendingWrite,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::transfers::Direction;
use sealbook_vault::{trash, EditContext, EditFn};
use sealbook_vault::{AccountEntry, EventSink, SyncStatus, VaultError, VaultEvent, VaultHandle};
use slint::ComponentHandle;
use slint::{ModelRc, SharedString, VecModel};
use zeroize::Zeroizing;

/// Defines `on!(on_name, |controller, args..| body)`, which registers a callback of
/// `$bridge` that runs with the controller borrowed.
macro_rules! define_on {
    ($bridge:ident, $controller:ident) => {
        // The `$` is passed in so that the macro defined below can use it.
        define_on!($bridge, $controller, $);
    };
    ($bridge:ident, $controller:ident, $d:tt) => {
        macro_rules! on {
            ($d register:ident, |$d c:ident $d(, $d arg:ident)*| $d body:expr) => {{
                let shared = std::rc::Rc::clone($controller);
                $bridge.$d register(move |$d($d arg),*| {
                    #[allow(unused_mut)]
                    let mut $d c = shared.borrow_mut();
                    $d body
                });
            }};
        }
    };
}

mod add_device;
mod bookmarks;
mod calendar;
mod calendar_data;
mod certificate;
mod chats;
mod dialogs;
mod drafts;
mod drag;
mod drive;
mod duplicates;
mod export;
mod external_link;
mod live;
#[cfg(test)]
pub(crate) mod lock_tests;
mod media;
mod network;
pub(crate) mod notes;
mod onboarding;
mod overview;
mod phrase;
mod reminders;
mod search;
mod secret_clipboard;
pub(crate) mod settings;
pub(crate) mod tasks;

use super::accents::{ACCENTS_DARK, ACCENTS_LIGHT, DEFAULT_ACCENT};
use super::device_settings::{self, DeviceSettings};
use super::idle::{self, Idle};
use super::menu::{self as menus, actions};
use super::prefs::{self, DevicePrefs};
use super::status::Status;
use super::theme::{self, ThemeMode};
use super::trash_list;
use super::trash_sweep::SweepSchedule;
use crate::auth::{hand_over, secret};
use crate::bookmarks::bridge::BookmarksView;
use crate::calendar::bridge::CalendarView;
use crate::chats::bridge::ChatsView;
use crate::chats::virtual_drive::VirtualDrive;
use crate::contacts::attachments;
use crate::contacts::books::{self, BookAction};
use crate::contacts::bridge::ContactsView;
use crate::contacts::edit::{self, Change, Editing, Relation, Section};
use crate::contacts::links::is_contact_href;
use crate::contacts::model::{self, View, ViewState};
use crate::contacts::partial_date;
use crate::contacts::photo;
use crate::demo::DemoData;
use crate::display::Rgb;
use crate::drive::bridge::DriveView;
use crate::files;
use crate::images;
use crate::notes::bridge::NotesViewModels;
use crate::overview::bridge::OverviewView;
use crate::tasks::bridge::TasksView;
use crate::{
    AccentOption, AppWindow, AuthBridge, CalendarBridge, ContactsBridge, DialogKind, MenuItem,
    NoticeTone, Route, SettingsBridge, ShellBridge,
};

/// Somewhere to go that would drop an open draft, held while the person is
/// asked whether to discard it.
#[derive(Clone, Debug)]
enum Nav {
    View(View),
    Linked(String),
    Contact(String),
    /// A new card, in the named address book when one is given.
    NewContact(Option<String>),
    Book(String),
    ShowAllBooks,
    Home,
    Edit(String),
    /// A card picked from search.
    Found(String),
    /// The duplicate review, from the sidebar.
    Duplicates,
}

/// What a contact row's context menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowAction {
    Edit,
    Archive,
    Trash,
    Restore,
    Purge,
    BulkArchive,
    BulkRestore,
    BulkTrash,
}

impl crate::app::menu::MenuAction for RowAction {
    fn tone(self) -> menus::Tone {
        match self {
            Self::Trash | Self::Purge | Self::BulkTrash => menus::Tone::Danger,
            Self::Archive | Self::BulkArchive => menus::Tone::Caution,
            _ => menus::Tone::Plain,
        }
    }

    fn section(self) -> menus::Section {
        match self {
            Self::Edit => menus::Section::Change,
            _ => menus::Section::Remove,
        }
    }
}

/// Puts a failed book write in the editor, or in a toast when a menu asked for it.
fn show_book_error(ui: &slint::Weak<AppWindow>, message: &str) {
    let Some(window) = ui.upgrade() else { return };
    let bridge = window.global::<ContactsBridge>();
    if bridge.get_book_editor_open() {
        bridge.set_book_error(message.into());
    } else {
        toast(ui, message, NoticeTone::Error);
    }
}

/// The data on screen: a made-up account, or the unlocked vault's model.
pub enum Source {
    Demo(Box<DemoData>),
    Live(live::Live),
}

pub struct Controller {
    ui: slint::Weak<AppWindow>,
    source: Source,
    vault: Option<VaultHandle>,
    /// Replaced at every lock; see `export::Session`.
    session: Rc<()>,
    data_root: Option<PathBuf>,
    account: Option<AccountEntry>,
    status: Status,
    contacts: ContactsView,
    tasks: TasksView,
    bookmarks: BookmarksView,
    bookmark_state: bookmarks::BookmarkState,
    drive: DriveView,
    drive_state: drive::DriveState,
    chats: ChatsView,
    chats_state: chats::ChatsState,
    duplicates: duplicates::DuplicateState,
    media: media::MediaState,
    virtual_drive: VirtualDrive,
    notes: NotesViewModels,
    note_state: notes::NoteState,
    overview: OverviewView,
    search: search::SearchState,
    add_device: add_device::Flow,
    /// Held only while the camera is on.
    camera: Option<crate::auth::camera::Scanner>,
    /// Kept so it goes on ticking; set when the screen is wired.
    overview_clock: Option<slint::Timer>,
    calendar_view: CalendarView,
    calendar: calendar::CalendarState,
    reminders: reminders::Reminders,
    task_state: tasks::TaskState,
    /// What "Undo" on the message last shown with one does.
    undo: Option<EditFn>,
    trash_sweep: SweepSchedule,
    /// Paces asking within a session; the vault keeps the once-a-day rule
    /// across restarts.
    attachment_sweep: SweepSchedule,
    /// The certificate the trust dialog is asking about.
    certificate: Option<certificate::Presented>,
    /// The address book a trash confirmation is asking about.
    book_to_trash: Option<String>,
    state: ViewState,
    /// The card being edited or made in the detail pane, if any.
    editing: Option<Editing>,
    picker: Option<(Relation, String)>,
    /// The link the person is being asked to open.
    external_link: Option<crate::external_links::ExternalLink>,
    /// Where to go once the person agrees to drop the open draft.
    pending_nav: Option<Nav>,
    /// The card a "Move to trash?" prompt is asking about.
    pending_trash: Option<String>,
    /// The file the attachment viewer shows: its card and its id.
    viewer: Option<(String, String)>,
    network: network::NetworkState,
    settings: settings::SettingsState,
    dark: bool,
    theme_mode: ThemeMode,
    prefs: DevicePrefs,
    /// `prefs` and the calendar's are the open account's, so they may be saved over its record.
    settings_loaded: bool,
    /// What the OS reports, tracked because Slint cannot hand it back once the palette is overridden.
    system_dark: bool,
    accent: String,
    idle: Option<Idle>,
    /// Kept forms have been asked for since the last unlock.
    drafts_checked: bool,
    /// The new recovery phrase waiting to be written down and checked.
    phrase_check: Option<phrase::PhraseCheck>,
    phrase_clipboard: secret_clipboard::SecretClipboard,
    text_clipboard: notes::RichClipboard,
    /// Takes a copied phrase back off the clipboard.
    phrase_clipboard_timer: slint::Timer,
    onboarding: Option<onboarding::Wizard>,
}

pub type Shared = Rc<RefCell<Controller>>;

/// A row number from Slint. A negative one means no row, so it matches none.
fn slint_index(value: i32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

impl Controller {
    pub fn new(
        ui: &AppWindow,
        source: Source,
        vault: Option<VaultHandle>,
        data_root: Option<PathBuf>,
        state: ViewState,
        dark: bool,
    ) -> Self {
        let virtual_drive = match &source {
            Source::Live(model) => chats::virtual_drive_of(model),
            Source::Demo(_) => VirtualDrive::default(),
        };
        Self {
            ui: ui.as_weak(),
            source,
            vault,
            session: Rc::default(),
            calendar: calendar::CalendarState::new(),
            data_root,
            account: None,
            status: Status::default(),
            contacts: ContactsView::new(ui),
            tasks: TasksView::new(ui),
            bookmarks: BookmarksView::new(ui),
            bookmark_state: bookmarks::BookmarkState::default(),
            drive: DriveView::new(ui),
            drive_state: drive::DriveState::default(),
            chats: ChatsView::new(ui),
            chats_state: chats::ChatsState::default(),
            duplicates: duplicates::DuplicateState::default(),
            media: media::MediaState::default(),
            virtual_drive,
            notes: NotesViewModels::new(ui),
            note_state: notes::NoteState::default(),
            overview: OverviewView::default(),
            search: search::SearchState::default(),
            add_device: add_device::Flow::default(),
            camera: None,
            overview_clock: None,
            calendar_view: CalendarView::new(ui),
            reminders: reminders::Reminders::new(),
            task_state: tasks::TaskState::default(),
            undo: None,
            trash_sweep: SweepSchedule::default(),
            attachment_sweep: SweepSchedule::default(),
            certificate: None,
            book_to_trash: None,
            state,
            editing: None,
            picker: None,
            external_link: None,
            pending_nav: None,
            pending_trash: None,
            viewer: None,
            network: network::NetworkState::default(),
            settings: settings::SettingsState::default(),
            dark,
            theme_mode: ThemeMode::default(),
            prefs: DevicePrefs::default(),
            settings_loaded: false,
            system_dark: dark,
            accent: DEFAULT_ACCENT.to_string(),
            idle: None,
            drafts_checked: false,
            phrase_check: None,
            phrase_clipboard: secret_clipboard::SecretClipboard::default(),
            text_clipboard: notes::RichClipboard::default(),
            phrase_clipboard_timer: slint::Timer::default(),
            onboarding: None,
        }
    }

    /// Hands over what is known before an unlock, and the idle timer the
    /// settings drive once they are read.
    pub fn configure_device(
        &mut self,
        theme_mode: ThemeMode,
        system_dark: bool,
        idle: Option<Idle>,
    ) {
        self.theme_mode = theme_mode;
        self.system_dark = system_dark;
        self.idle = idle;
        self.sync_task_zone();
        self.show_prefs();
    }

    pub fn system_theme_changed(&mut self, dark: bool) {
        self.system_dark = dark;
        if self.theme_mode == ThemeMode::System {
            self.restyle();
        }
    }

    /// Applies the theme mode and accent as they stand now.
    fn restyle(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let dark = self.theme_mode.resolve(self.system_dark);
        theme::apply(&ui, dark, &self.accent);
        self.set_dark(dark);
        self.show_prefs();
    }

    /// Shows an accent without choosing it, while the pointer is over it. An
    /// empty key puts the chosen accent back.
    fn preview_accent(&self, key: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let dark = self.theme_mode.resolve(self.system_dark);
        let key = if key.is_empty() { &self.accent } else { key };
        theme::apply(&ui, dark, key);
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
            label: capitalised(key).into(),
            color: theme::colour(pair.base),
        })
        .collect();
        let labels: Vec<SharedString> = idle::CHOICES_MINUTES
            .iter()
            .map(|minutes| idle::choice_label(*minutes).into())
            .collect();
        let theme_index = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
            .iter()
            .position(|mode| *mode == self.theme_mode)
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
            shell.set_contacts_detailed(self.state.detailed);
        });
    }

    /// Takes up the settings sealed with the account that is opening, or those
    /// an older version left in plain files when it has none yet.
    fn load_settings(&mut self, sealed: Option<Vec<u8>>) {
        let settings = match (&sealed, &self.data_root) {
            (Some(bytes), _) => DeviceSettings::from_bytes(bytes),
            (None, Some(root)) => DeviceSettings::from_old_files(root),
            (None, None) => DeviceSettings::default(),
        };
        self.prefs = settings.device;
        self.calendar.prefs = settings.calendar;
        self.settings_loaded = true;
        self.apply_auto_lock();
        self.sync_task_zone();
        self.show_prefs();
        self.show_calendar_settings();
        self.calendar_view.reset();
        if sealed.is_some() {
            self.remove_old_settings();
        } else {
            self.store_settings(|controller| controller.remove_old_settings());
        }
    }

    fn remove_old_settings(&mut self) {
        let Some(root) = &self.data_root else { return };
        if let Err(error) = device_settings::remove_old_files(root, self.theme_mode) {
            toast(
                &self.ui,
                &format!("Could not remove the old settings files: {error}"),
                NoticeTone::Error,
            );
        }
    }

    pub(super) fn save_prefs(&self) {
        self.store_settings(|_| {});
    }

    /// Seals every setting of this device, then runs `saved`.
    fn store_settings(&self, saved: impl FnOnce(&mut Self) + 'static) {
        let Some(vault) = self.vault.as_ref().filter(|_| self.settings_loaded) else {
            return;
        };
        let settings = DeviceSettings {
            device: self.prefs,
            calendar: self.calendar.prefs.clone(),
        };
        let reply = vault.save_device_settings(settings.to_bytes());
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            match reply.await {
                Ok(Ok(())) => with_controller(saved),
                Ok(Err(VaultError::NotUnlocked)) | Err(_) => {}
                Ok(Err(error)) => {
                    toast(
                        &ui,
                        &format!("Could not save this setting: {error}"),
                        NoticeTone::Error,
                    );
                }
            }
        });
    }

    fn apply_auto_lock(&self) {
        if let Some(idle) = &self.idle {
            idle.timeout_changed(idle::timeout_from_minutes(self.prefs.auto_lock_minutes));
        }
    }

    fn choose_theme(&mut self, index: i32) {
        let modes = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
        let Some(mode) = usize::try_from(index).ok().and_then(|i| modes.get(i)) else {
            return;
        };
        self.theme_mode = *mode;
        if let Some(root) = &self.data_root {
            if let Err(error) = prefs::save_theme(root, *mode) {
                toast(
                    &self.ui,
                    &format!("Could not save this setting: {error}"),
                    NoticeTone::Error,
                );
            }
        }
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
        self.apply_auto_lock();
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
                    toast(
                        &ui,
                        &format!("Could not change the accent: {error}"),
                        NoticeTone::Error,
                    );
                }
            },
        );
    }

    /// Detailed or basic contacts, for the whole account like the accent.
    fn choose_contact_mode(&mut self, detailed: bool) {
        if self.vault.is_none() {
            self.state.detailed = detailed;
            self.show_prefs();
            self.refresh();
            return;
        }
        let ui = self.ui.clone();
        self.write(
            "save contact mode",
            move |context| {
                let mut draft = context.model.settings().draft();
                draft.contact_mode = if detailed { "detailed" } else { "basic" }.into();
                Ok(vec![context.editor.settings(&draft)?])
            },
            move |error| {
                if let Some(error) = error {
                    toast(
                        &ui,
                        &format!("Could not change the contact detail: {error}"),
                        NoticeTone::Error,
                    );
                }
            },
        );
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
        self.refresh_all();
    }

    /// Redraws Contacts and its network map, the screens a contact change reaches.
    pub fn refresh(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (contacts, books) = match &self.source {
            Source::Demo(data) => (
                data.contacts.iter().collect::<Vec<_>>(),
                data.books.iter().collect::<Vec<_>>(),
            ),
            Source::Live(model) => (model.contacts().collect(), model.address_books().collect()),
        };
        let order = model::listed_ids(&contacts, &books, &self.state);
        self.state.selection.keep(&order);
        let mut snapshot = model::build(&contacts, &books, &self.state);
        // The pane shows the draft while one is open, so a sync never overwrites what was typed.
        if let Some(editing) = &self.editing {
            snapshot.detail = Some(model::detail(
                &editing.preview,
                &contacts,
                &books,
                self.state.detailed,
                false,
            ));
        }
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_editing(self.editing.is_some());
        bridge.set_editing_new(self.editing.as_ref().is_some_and(|editing| editing.is_new));
        bridge.set_bulk_allowed(self.state.view != View::Trash);
        bridge.set_bulk_restores(self.state.view == View::ArchivedContacts);
        bridge.set_detailed(self.state.detailed);
        self.show_attachments_access();
        self.contacts
            .show(&ui, &snapshot, self.dark, contacts.iter().copied());
        self.refresh_network();
        self.fetch_photos();
        self.show_contact_chats();
        self.refresh_duplicates();
    }

    /// Decodes the contact photos a draw asked for on another thread, then
    /// redraws with them. Until then their cards show initials.
    fn fetch_photos(&mut self) {
        let uris = self.contacts.take_wanted_photos();
        if uris.is_empty() {
            return;
        }
        let _ = slint::spawn_local(async move {
            let decoded = images::off_thread({
                let uris = uris.clone();
                move || {
                    uris.iter()
                        .map(|uri| crate::contacts::bridge::decode_photo_pixels(uri))
                        .collect::<Vec<_>>()
                }
            })
            .await
            .unwrap_or_default();
            with_controller(|controller| {
                controller.contacts.store_photos(uris, decoded);
                controller.refresh();
            });
        });
    }

    /// Redraws every screen, for changes that reach them all: the theme, a
    /// lock, the first frame.
    pub fn refresh_all(&mut self) {
        self.refresh();
        self.refresh_tasks();
        self.refresh_bookmarks();
        self.refresh_drive();
        self.refresh_chats();
        self.refresh_notes();
        self.refresh_calendar();
        self.show_username();
        self.show_features();
        self.refresh_overview();
    }

    /// Routes what the vault reports to the views it affects.
    pub fn on_vault_event(&mut self, event: VaultEvent) {
        if self.status.apply(&event) {
            self.show_status();
            // Offline, it steps only through the files held here.
            self.show_drive_viewer_place();
        }
        match event {
            VaultEvent::DeviceSettings(sealed) => self.load_settings(sealed),
            VaultEvent::Snapshot { model, changes, .. } => {
                let accent = changes
                    .touches(CorePayloadKind::AccountSettings)
                    .then(|| model.settings().accent)
                    .filter(|accent| *accent != self.accent);
                let detailed = model.settings().contact_mode == "detailed";
                let mode_changed = detailed != self.state.detailed;
                self.state.detailed = detailed;
                if mode_changed {
                    self.show_prefs();
                }
                let chats_changed = changes.everything
                    || changes.touches(CorePayloadKind::ChatConversation)
                    || changes.touches(CorePayloadKind::ChatPart)
                    || changes.touches(CorePayloadKind::ChatCollection);
                let features_changed = changes.touches(CorePayloadKind::AccountSettings);
                if chats_changed || features_changed {
                    self.virtual_drive = chats::virtual_drive_of(&model);
                }
                self.source = Source::Live(live::Live::new(model));
                if changes.everything {
                    self.refresh_held_files();
                }
                self.recover_drafts();
                self.reminders.unlocked();
                if changes.touches(CorePayloadKind::Calendar)
                    || changes.touches(CorePayloadKind::CalendarEvent)
                    || changes.touches(CorePayloadKind::Contact)
                {
                    self.refill_reminders();
                }
                if let Some(accent) = accent {
                    self.accent = accent;
                    self.restyle();
                }
                if mode_changed
                    || changes.touches(CorePayloadKind::Contact)
                    || changes.touches(CorePayloadKind::AddressBook)
                {
                    self.refresh();
                }
                if changes.touches(CorePayloadKind::Task)
                    || changes.touches(CorePayloadKind::TaskList)
                {
                    self.refresh_tasks();
                }
                if changes.touches(CorePayloadKind::Bookmark)
                    || changes.touches(CorePayloadKind::BookmarkCollection)
                {
                    self.refresh_bookmarks();
                }
                if changes.touches(CorePayloadKind::DriveFile)
                    || changes.touches(CorePayloadKind::DriveFolder)
                    || chats_changed
                    || features_changed
                {
                    self.refresh_drive();
                }
                // Contacts too: participants are shown by their linked names.
                if chats_changed || changes.touches(CorePayloadKind::Contact) {
                    self.refresh_chats();
                }
                if changes.touches(CorePayloadKind::Note)
                    || changes.touches(CorePayloadKind::Notebook)
                {
                    self.refresh_notes();
                }
                if changes.touches(CorePayloadKind::Calendar)
                    || changes.touches(CorePayloadKind::CalendarEvent)
                    || changes.touches(CorePayloadKind::Task)
                    || changes.touches(CorePayloadKind::AccountSettings)
                {
                    self.refresh_calendar();
                }
                if changes.everything || changes.touches(CorePayloadKind::AccountSettings) {
                    self.show_features();
                    self.show_username();
                    self.update_lock_name();
                }
                if changes.everything || changes.touches(CorePayloadKind::DeviceLabel) {
                    self.show_devices();
                }
                if changes.everything || changes.touches(CorePayloadKind::AddressBook) {
                    self.show_settings_books();
                }
                if changes.everything
                    || changes.touches(CorePayloadKind::Task)
                    || changes.touches(CorePayloadKind::TaskList)
                {
                    self.show_settings_task_lists();
                }
                // Search reads the same records the Overview does.
                if overview::reaches_overview(&changes) {
                    self.refresh_overview();
                    self.refresh_search_soon();
                }
                self.open_pending_reminder();
            }
            VaultEvent::Locked => {
                self.end_session();
                // Before the model goes: the queue keeps firing without it.
                self.reminders.locked();
                self.drafts_checked = false;
                self.settings_loaded = false;
                // Dropping the answer declines a rotation that was waiting for it.
                self.phrase_check = None;
                self.forget_copied_phrase();
                self.close_search();
                self.editing = None;
                self.stop_media();
                images::forget_helpers();
                self.close_viewer();
                self.close_leftovers();
                self.close_onboarding();
                self.network = network::NetworkState::default();
                self.reset_settings();
                self.reset_add_device();
                self.source = Source::Live(live::Live::default());
                self.state = ViewState::default();
                self.lock_tasks();
                self.trash_sweep = SweepSchedule::default();
                self.attachment_sweep = SweepSchedule::default();
                self.bookmark_state = bookmarks::BookmarkState::default();
                self.drive_locked();
                self.undo = None;
                self.virtual_drive = VirtualDrive::default();
                self.chats_locked();
                self.lock_notes();
                self.calendar.locked();
                self.calendar_view.reset();
                if let Some(ui) = self.ui.upgrade() {
                    let calendar = ui.global::<CalendarBridge>();
                    calendar.set_dialog_open(false);
                    calendar.set_data_open(false);
                    // The next unlock starts where a new session does.
                    ui.global::<ShellBridge>().set_route(Route::Overview);
                }
                self.refresh_all();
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
            VaultEvent::Notice(message) => toast(&self.ui, &message, NoticeTone::Warning),
            VaultEvent::Transfer(ref info) if info.direction == Direction::Import => {
                self.on_chat_transfer(info.clone())
            }
            VaultEvent::Transfer(_) => self.drive_event(&event),
            VaultEvent::Sync(SyncStatus::Offline) => {
                self.drive_state.fetches.offline();
                self.refresh_held_files();
            }
            VaultEvent::Sync(SyncStatus::Synced) => {
                self.retry_thumbnails_after_offline();
                self.sweep_trash_if_due();
                self.sweep_attachments_if_due();
                self.prefetch_chats();
                if !self.calendar.synced {
                    self.calendar.synced = true;
                    let on_calendar = self.ui.upgrade().is_some_and(|ui| {
                        ui.global::<ShellBridge>().get_route() == Route::Calendar
                    });
                    if on_calendar {
                        self.ensure_default_calendar();
                    }
                }
            }
            VaultEvent::Sync(_) | VaultEvent::SignInNeeded | VaultEvent::RotationOwed { .. } => {}
        }
    }

    /// Asks the vault to delete what has outstayed the trash. Only called after
    /// a finished sync, and the vault reads everything again before deleting.
    fn sweep_trash_if_due(&mut self) {
        let now = Instant::now();
        if !self.trash_sweep.due(now) {
            return;
        }
        let (Some(vault), Source::Live(model)) = (&self.vault, &self.source) else {
            return;
        };
        // Looked for here first, so a full read is only made when it may matter.
        if trash::expired(model, jiff::Timestamp::now().as_second()).is_empty() {
            self.trash_sweep.nothing_expired(now);
            return;
        }
        self.trash_sweep.started(now);
        let reply = vault.sweep_trash();
        let _ = slint::spawn_local(async move {
            let Ok(result) = reply.await else { return };
            match &result {
                Ok(count) => eprintln!("trash sweep: {count} deleted"),
                // The session ended, and the next one has its own schedule.
                Err(VaultError::NotUnlocked | VaultError::Gone) => return,
                Err(error) => eprintln!("trash sweep: {error}"),
            }
            with_controller(|controller| {
                controller.trash_sweep.finished(&result, Instant::now());
            });
        });
    }

    /// Asks the vault to delete stored photos and files nothing names. The
    /// vault answers at once, without a read, when it swept in the last day.
    fn sweep_attachments_if_due(&mut self) {
        let now = Instant::now();
        if !self.attachment_sweep.due(now) {
            return;
        }
        let (Some(vault), Source::Live(_)) = (&self.vault, &self.source) else {
            return;
        };
        self.attachment_sweep.started(now);
        let reply = vault.sweep_attachments();
        let _ = slint::spawn_local(async move {
            let Ok(result) = reply.await else { return };
            match &result {
                Ok(Some(count)) => eprintln!("attachment sweep: {count} deleted"),
                Ok(None) => {}
                // The session ended, and the next one has its own schedule.
                Err(VaultError::NotUnlocked | VaultError::Gone) => return,
                Err(error) => eprintln!("attachment sweep: {error}"),
            }
            with_controller(|controller| {
                controller
                    .attachment_sweep
                    .finished(&result, Instant::now());
            });
        });
    }

    fn show_status(&self) {
        // The count of unsent changes can move while the dialog is open.
        self.show_sign_out_warning();
        let Some(ui) = self.ui.upgrade() else { return };
        let shell = ui.global::<ShellBridge>();
        let (kind, text) = self.status.banner();
        shell.set_banner_kind(kind);
        shell.set_banner_text(text.into());
        shell.set_outbox_text(self.status.outbox_text().into());
        shell.set_outbox_failed(self.status.failed() as i32);
        shell.set_syncing(self.status.syncing());
        shell.set_first_read(self.status.first_read());
        self.show_attachments_access();
    }

    fn with_shell(&self, apply: impl FnOnce(&ShellBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<ShellBridge>());
        }
    }

    fn show_sign_out_warning(&self) {
        let only_device = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<SettingsBridge>().get_only_device());
        let warning = crate::settings::model::sign_out_warning(self.status.pending(), only_device);
        self.with_shell(|shell| shell.set_sign_out_text(warning.into()));
    }

    fn open_dialog(&self, kind: DialogKind) {
        self.show_sign_out_warning();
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

    /// Closes what a lock would otherwise leave for the next unlock, which may
    /// be of another account, and drops the text it was showing.
    fn close_leftovers(&mut self) {
        self.close_picker();
        self.close_link_dialog();
        self.certificate = None;
        self.book_to_trash = None;
        self.pending_trash = None;
        self.pending_nav = None;
        self.duplicates_locked();
        self.with_contacts(|bridge| {
            bridge.set_picker_rows(ModelRc::default());
            bridge.set_book_editor_open(false);
            bridge.set_book_editor_id("".into());
            bridge.set_book_editor_name("".into());
            bridge.set_book_error("".into());
            bridge.set_trash_book_name("".into());
        });
        let Some(ui) = self.ui.upgrade() else { return };
        ui.set_search_text("".into());
        self.close_dialogs();
        let calendar = ui.global::<CalendarBridge>();
        calendar.set_editor_open(false);
        calendar.set_editor_name("".into());
        calendar.set_search_query("".into());
        clear_toast(&ui);
    }

    pub(super) fn lock(&mut self) {
        self.end_session();
        // Queued ahead of the lock, so the vault still takes it.
        self.save_open_note();
        self.keep_drafts();
        if let Some(vault) = &self.vault {
            drop(vault.lock());
        }
    }

    fn sync_now(&self) {
        if let Some(vault) = &self.vault {
            vault.sync_now();
        }
    }

    /// True while a card is open for editing, after asking whether to discard
    /// the draft: going to `nav` would lose it. Discarding goes there.
    fn editing_blocks(&mut self, nav: Nav) -> bool {
        if self.editing.is_none() {
            return false;
        }
        self.pending_nav = Some(nav);
        self.open_dialog(DialogKind::DiscardEdit);
        true
    }

    /// Drops the draft and goes where the person was heading.
    fn discard_and_go(&mut self) {
        self.close_dialog();
        self.editing = None;
        match self.pending_nav.take() {
            Some(nav) => self.go(nav),
            None => self.refresh(),
        }
    }

    fn go(&mut self, nav: Nav) {
        match nav {
            Nav::View(view) => self.select_view(view),
            Nav::Linked(id) => self.open_linked(&id),
            Nav::Contact(id) => self.select_contact(&id),
            Nav::NewContact(book) => self.new_contact(book),
            Nav::Book(id) => self.toggle_book(&id),
            Nav::ShowAllBooks => self.show_all_books(),
            Nav::Home => self.go_home(),
            Nav::Edit(id) => self.edit_contact(&id),
            Nav::Found(id) => self.open_found_contact(&id),
            Nav::Duplicates => self.open_duplicates(),
        }
    }

    fn clear_search(&mut self) {
        self.state.search.clear();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_search_text("".into());
        }
        self.refresh();
    }

    /// The sidebar title: back to the address books, with no search and no card open.
    fn go_home(&mut self) {
        if self.editing_blocks(Nav::Home) {
            return;
        }
        self.state.select_view(View::Contacts);
        self.state.selected = None;
        self.clear_search();
    }

    /// Opens a card straight into editing, as the row menu's "Edit contact" does.
    fn edit_contact(&mut self, id: &str) {
        if self.editing_blocks(Nav::Edit(id.to_string())) {
            return;
        }
        self.state.selected = Some(id.to_string());
        self.begin_edit();
    }

    fn select_view(&mut self, view: View) {
        if self.editing_blocks(Nav::View(view.clone())) {
            return;
        }
        self.state.select_view(view);
        self.refresh();
    }

    /// Opens a linked person's card, in whichever list holds it.
    fn open_linked(&mut self, id: &str) {
        if self.editing_blocks(Nav::Linked(id.to_string())) {
            return;
        }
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

    /// Opens a card picked from search, with the list's own search cleared.
    fn open_found_contact(&mut self, id: &str) {
        if self.editing_blocks(Nav::Found(id.to_string())) {
            return;
        }
        self.clear_search();
        self.open_linked(id);
    }

    fn select_contact(&mut self, id: &str) {
        if self.editing_blocks(Nav::Contact(id.to_string())) {
            return;
        }
        self.state.selected = Some(id.to_string());
        self.refresh();
    }

    fn toggle_check(&mut self, id: &str, range: bool) {
        let order = self.listed_ids();
        self.state.selection.press(&order, None, id, range);
        self.refresh();
    }

    /// Ctrl+A and the bulk bar's tick: every listed card, or none once all are.
    fn check_all(&mut self) {
        if self.state.view == View::Trash || self.editing.is_some() {
            return;
        }
        let order = self.listed_ids();
        self.state.selection.toggle_all(&order);
        self.refresh();
    }

    /// The row menu's entries for one card: the whole selection's when the card
    /// is part of a larger one, else that card's own.
    fn row_actions(&self, id: &str) -> Vec<(RowAction, String)> {
        let count = self.state.selection.picked.len();
        if count > 1 && self.state.selection.picked.contains(id) {
            let noun = format!("{count} contacts");
            let archive = if self.state.view == View::ArchivedContacts {
                (
                    RowAction::BulkRestore,
                    format!("Restore {noun} from archive"),
                )
            } else {
                (RowAction::BulkArchive, format!("Archive {noun}"))
            };
            return vec![archive, (RowAction::BulkTrash, format!("Delete {noun}"))];
        }
        let Some(card) = self.card(id) else {
            return Vec::new();
        };
        if card.trashed_at.is_some() {
            return vec![
                (RowAction::Restore, "Restore contact".into()),
                (RowAction::Purge, "Delete for good".into()),
            ];
        }
        let archive = if card.archived {
            (RowAction::Restore, "Restore from archive".into())
        } else {
            (RowAction::Archive, "Archive contact".into())
        };
        vec![
            (RowAction::Edit, "Edit contact".into()),
            archive,
            (RowAction::Trash, "Delete contact".into()),
        ]
    }

    fn row_menu(&self, id: &str) -> ModelRc<MenuItem> {
        actions(self.row_actions(id))
    }

    fn row_chosen(&mut self, id: &str, index: usize) {
        let Some((action, _)) = self.row_actions(id).get(index).cloned() else {
            return;
        };
        let guarded = matches!(
            action,
            RowAction::Archive | RowAction::Restore | RowAction::Purge
        );
        if guarded && self.editing_blocks(Nav::Contact(id.to_string())) {
            return;
        }
        match action {
            RowAction::Edit => self.edit_contact(id),
            RowAction::Archive => self.archive_contact(id),
            RowAction::Restore => self.restore_contact(id),
            RowAction::Trash => self.ask_trash(id),
            RowAction::Purge => {
                self.state.selected = Some(id.to_string());
                self.refresh();
                self.open_dialog(DialogKind::PurgeContact);
            }
            RowAction::BulkArchive | RowAction::BulkRestore => self.bulk_archive(),
            RowAction::BulkTrash => self.open_dialog(DialogKind::TrashContacts),
        }
    }

    /// Asks before moving one card to the trash.
    fn ask_trash(&mut self, id: &str) {
        if self.editing_blocks(Nav::Contact(id.to_string())) {
            return;
        }
        self.pending_trash = Some(id.to_string());
        self.open_dialog(DialogKind::TrashContact);
    }

    fn card(&self, id: &str) -> Option<&CoreContact> {
        match &self.source {
            Source::Demo(data) => data.contacts.iter().find(|card| card.id == id),
            Source::Live(model) => model.contacts().find(|card| card.id == id),
        }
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
        let ids = self.state.selection.ordered(&self.listed_ids());
        self.state.selection.clear();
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

    /// Makes an address book and moves the ticked cards into it, in one write.
    fn bulk_move_new(&mut self, name: String) {
        if let Err(message) = books::validate_name(&name) {
            self.dialog_failed(message);
            return;
        }
        self.close_dialog();
        let book_id = new_id();
        let ids = self.state.selection.ordered(&self.listed_ids());
        self.state.selection.clear();
        self.refresh();
        self.write(
            "move contacts",
            move |ctx| {
                let draft = books::draft(None, None, &name, false);
                let mut writes = vec![ctx.editor.address_book(&book_id, &draft)?];
                for id in &ids {
                    let card = ctx.model.contacts().find(|card| card.id == *id);
                    if let Some(draft) = card.and_then(|card| edit::moved_to_book(card, &book_id)) {
                        writes.push(ctx.editor.contact(id, &draft)?);
                    }
                }
                Ok(writes)
            },
            report(&self.ui, "move contacts"),
        );
    }

    /// Attachments need the server, so they are read-only offline, in the demo
    /// and on a card in the trash.
    fn show_attachments_access(&self) {
        let trashed = self
            .state
            .selected
            .as_deref()
            .and_then(|id| self.card(id))
            .is_some_and(|card| card.trashed_at.is_some());
        let readonly = self.vault.is_none() || self.status.offline() || trashed;
        self.with_contacts(|bridge| bridge.set_attachments_readonly(readonly));
    }

    fn set_attachments_state(&self, busy: bool, error: &str) {
        self.with_contacts(|bridge| {
            bridge.set_attachments_busy(busy);
            bridge.set_attachments_error(error.into());
        });
    }

    /// Asks for files and uploads them to the open card.
    fn add_attachments(&self) {
        if self.state.selected.is_none() || self.vault.is_none() {
            return;
        }
        if self.status.offline() {
            toast(
                &self.ui,
                "Attachments need the server. Try again once you are online.",
                NoticeTone::Warning,
            );
            return;
        }
        let _ = slint::spawn_local(async move {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_title("Add photos or files")
                .pick_files()
                .await
            else {
                return;
            };
            let paths = files.iter().map(|file| file.path().to_path_buf()).collect();
            with_controller(|controller| controller.upload_paths(paths));
        });
    }

    /// Uploads files to the open card one at a time. Each is recorded on the
    /// card as it lands, so a failure part way keeps the ones before it; files
    /// over the limit are skipped and named.
    pub(crate) fn upload_paths(&self, paths: Vec<PathBuf>) {
        let (Some(card_id), Some(vault)) = (self.state.selected.clone(), self.vault.clone()) else {
            return;
        };
        self.set_attachments_state(true, "");
        let _ = slint::spawn_local(async move {
            let mut oversized = Vec::new();
            let mut failure = None;
            for path in paths {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                let mime = attachments::mime_for(&path);
                let wants_preview = attachments::is_image(mime);
                let read = images::off_thread({
                    let path = path.clone();
                    move || {
                        let Some(bytes) = files::read_capped(&path, attachments::max_size())?
                        else {
                            return Ok(None);
                        };
                        let preview = wants_preview
                            .then(|| attachments::preview(&bytes))
                            .flatten();
                        Ok::<_, std::io::Error>(Some((bytes, preview)))
                    }
                })
                .await;
                let (bytes, preview) = match read {
                    Some(Ok(Some(read))) => read,
                    Some(Ok(None)) => {
                        oversized.push(name);
                        continue;
                    }
                    Some(Err(error)) => {
                        failure = Some(format!("Could not read \"{name}\": {error}"));
                        break;
                    }
                    None => {
                        failure = Some(format!("Could not read \"{name}\"."));
                        break;
                    }
                };
                let uploaded = match vault.upload_attachment(bytes).await {
                    Ok(Ok(uploaded)) => uploaded,
                    Ok(Err(error)) => {
                        failure = Some(format!("Could not upload \"{name}\": {error}"));
                        break;
                    }
                    Err(_) => {
                        failure = Some("The vault is not running.".to_string());
                        break;
                    }
                };
                let entry = attachments::entry(&name, mime, &uploaded, preview);
                let id = card_id.clone();
                let recorded = vault
                    .edit(move |ctx| {
                        let card = ctx.model.contacts().find(|card| card.id == id);
                        match card.and_then(|card| attachments::with_added(card, entry)) {
                            Some(draft) => Ok(vec![ctx.editor.contact(&id, &draft)?]),
                            None => Ok(Vec::new()),
                        }
                    })
                    .await;
                if !matches!(recorded, Ok(Ok(_))) {
                    failure = Some("The upload could not be recorded on this contact.".into());
                    break;
                }
            }
            let message: Vec<String> = attachments::oversized_message(&oversized)
                .into_iter()
                .chain(failure)
                .collect();
            with_controller(|controller| {
                controller.set_attachments_state(false, &message.join(" "));
            });
        });
    }

    /// The viewer's file, and where it sits in its card's list.
    fn viewed_attachment(&self) -> Option<(usize, usize, sealbook_core::CoreNoteAttachment)> {
        let (card_id, id) = self.viewer.as_ref()?;
        let card = self.card(card_id)?;
        let index = card.attachments.iter().position(|entry| entry.id == *id)?;
        Some((
            index,
            card.attachments.len(),
            card.attachments[index].clone(),
        ))
    }

    fn open_attachment(&mut self, index: usize) {
        let Some(card) = self.state.selected.as_deref().and_then(|id| self.card(id)) else {
            return;
        };
        let Some(entry) = card.attachments.get(index) else {
            return;
        };
        self.viewer = Some((card.id.clone(), entry.id.clone()));
        self.load_viewer();
    }

    fn step_viewer(&mut self, delta: i32) {
        let Some((index, len, _)) = self.viewed_attachment() else {
            return;
        };
        self.open_attachment(attachments::step(index, delta, len));
    }

    fn close_viewer(&mut self) {
        if self.viewer.take().is_some() {
            self.stop_media();
        }
        self.with_contacts(|bridge| {
            bridge.set_viewer_open(false);
            bridge.set_viewer_image(slint::Image::default());
        });
    }

    /// Shows the viewer's file, fetching it from the cache or the server. A
    /// download that lands after the viewer moved on is dropped.
    fn load_viewer(&mut self) {
        let Some((index, _, entry)) = self.viewed_attachment() else {
            return;
        };
        let media = crate::media::kind_of(&entry.filename);
        self.with_contacts(|bridge| {
            bridge.set_viewer_media(crate::media::screen_name(media).into());
            bridge.set_viewer_media_id(entry.id.as_str().into());
            bridge.set_viewer_open(true);
            bridge.set_viewer_index(index as i32);
            bridge.set_viewer_name(entry.filename.as_str().into());
            bridge.set_viewer_mime(entry.mime_type.as_str().into());
            bridge.set_viewer_loading(true);
            bridge.set_viewer_failed(false);
            bridge.set_viewer_has_image(false);
            bridge.set_viewer_image(slint::Image::default());
        });
        if media.is_some() {
            self.with_contacts(|bridge| bridge.set_viewer_loading(false));
            self.start_media(entry.id);
            return;
        }
        self.stop_media();
        let (Some(vault), Some(reference)) =
            (self.vault.clone(), attachments::reference_of(&entry))
        else {
            self.with_contacts(|bridge| {
                bridge.set_viewer_loading(false);
                bridge.set_viewer_failed(true);
            });
            return;
        };
        let _ = slint::spawn_local(async move {
            let bytes = match vault.attachment(reference).await {
                Ok(Ok(bytes)) => Some(bytes),
                Ok(Err(error)) => {
                    eprintln!("open attachment: {error}");
                    None
                }
                Err(_) => None,
            };
            let found = bytes.is_some();
            let pixels = match bytes {
                Some(bytes) if attachments::is_image(&entry.mime_type) => {
                    images::off_thread(move || {
                        images::decode(&bytes, images::FULL)
                            .ok()
                            .map(images::to_pixels)
                    })
                    .await
                    .flatten()
                }
                _ => None,
            };
            with_controller(|controller| {
                if controller.viewer.as_ref().map(|(_, id)| id) != Some(&entry.id) {
                    return;
                }
                let image = pixels.map(slint::Image::from_rgba8);
                controller.with_contacts(|bridge| {
                    bridge.set_viewer_loading(false);
                    bridge.set_viewer_failed(!found);
                    bridge.set_viewer_has_image(image.is_some());
                    bridge.set_viewer_image(image.unwrap_or_default());
                });
            });
        });
    }

    /// Saves the viewer's file where the person chooses.
    fn download_attachment(&self) {
        let (Some((_, _, entry)), Some(vault)) = (self.viewed_attachment(), self.vault.clone())
        else {
            return;
        };
        let Some(reference) = attachments::reference_of(&entry) else {
            return;
        };
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(target) = rfd::AsyncFileDialog::new()
                .set_title("Save attachment")
                .set_file_name(&entry.filename)
                .save_file()
                .await
            else {
                return;
            };
            let result = match vault.attachment(reference).await {
                Ok(Ok(bytes)) => {
                    let path = target.path().to_path_buf();
                    images::off_thread(move || files::save_from_outside(&path, &bytes))
                        .await
                        .unwrap_or_else(|| Err(std::io::Error::other("saving stopped")))
                        .map_err(|error| error.to_string())
                }
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("The vault is not running.".into()),
            };
            match result {
                Ok(()) => toast(
                    &ui,
                    &format!("Saved {}", entry.filename),
                    NoticeTone::Success,
                ),
                Err(error) => toast(
                    &ui,
                    &format!("Could not save the file: {error}"),
                    NoticeTone::Error,
                ),
            }
        });
    }

    fn ask_delete_attachment(&self) {
        if self.viewed_attachment().is_some() {
            self.open_dialog(DialogKind::DeleteAttachment);
        }
    }

    /// Takes the viewer's file off its card, then deletes the stored bytes. The
    /// card goes first: if the second step fails the file is an orphan for a
    /// sweep, never a reference to nothing.
    fn delete_attachment(&mut self) {
        let Some((index, len, entry)) = self.viewed_attachment() else {
            return;
        };
        let (Some((card_id, _)), Some(vault)) = (self.viewer.clone(), self.vault.clone()) else {
            return;
        };
        self.dialog_working();
        let id = entry.id.clone();
        let removed = id.clone();
        self.write(
            "delete attachment",
            move |ctx| {
                let card = ctx.model.contacts().find(|card| card.id == card_id);
                match card.and_then(|card| attachments::with_removed(card, &removed)) {
                    Some(draft) => Ok(vec![ctx.editor.contact(&card_id, &draft)?]),
                    None => Ok(Vec::new()),
                }
            },
            move |error| {
                if let Some(error) = error {
                    // The card still lists the file, so its bytes must stay.
                    with_controller(|controller| {
                        controller.dialog_failed(&format!(
                            "The change could not be saved on this contact: {error}"
                        ));
                    });
                    return;
                }
                with_controller(|controller| {
                    controller.with_shell(|shell| {
                        shell.set_dialog_busy(false);
                        shell.set_dialog(DialogKind::None);
                    });
                    match attachments::index_after_delete(index, len) {
                        Some(next) => controller.open_attachment(next),
                        None => controller.close_viewer(),
                    }
                });
                if let Ok(uuid) = id.parse() {
                    let reply = vault.delete_attachment(uuid);
                    let _ = slint::spawn_local(async move {
                        if let Ok(Err(error)) = reply.await {
                            eprintln!("delete attachment: left for a sweep: {error}");
                        }
                    });
                }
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

    /// Opens an empty card in the detail pane, filed in the one book showing or the default.
    fn new_contact(&mut self, book: Option<String>) {
        if self.editing_blocks(Nav::NewContact(book.clone())) {
            return;
        }
        let book_id = book
            .or_else(|| self.sole_shown_book())
            .unwrap_or_else(default_address_book_id);
        self.state.selected = None;
        self.editing = Some(Editing::create(&new_id(), &book_id));
        self.show_form_error("");
        self.refresh();
    }

    /// Opens the selected card in the detail pane for editing.
    fn begin_edit(&mut self) {
        let Some(card) = self.selected_card() else {
            return;
        };
        if card.trashed_at.is_some() || !card.readable {
            toast(&self.ui, "This contact can't be edited.", NoticeTone::Error);
            return;
        }
        self.editing = Some(Editing::open(card));
        self.show_form_error("");
        self.refresh();
    }

    /// Drops the draft. A card that was never saved leaves nothing selected.
    fn cancel_edit(&mut self) {
        if self.editing.take().is_some() {
            self.refresh();
        }
    }

    fn choose_book(&mut self, id: &str) {
        self.change_card(Change::Book(id.to_string()));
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

    /// Says what was done, with a button that takes it back.
    fn offer_undo(&mut self, message: &str, undo: EditFn) {
        self.undo = Some(undo);
        toast_with_action(&self.ui, message, "Undo");
    }

    fn run_undo(&mut self) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        if let Some(ui) = self.ui.upgrade() {
            clear_toast(&ui);
        }
        self.write("undo", undo, report(&self.ui, "undo that"));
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
        let colour = book
            .and_then(|book| book.color.clone())
            .unwrap_or_else(|| sealbook_core::address_book_tone(id, None))
            .to_lowercase();
        let swatch = |hex: &&str| AccentOption {
            key: (*hex).into(),
            label: "".into(),
            color: Rgb::parse_hex(hex)
                .map(|Rgb(r, g, b)| slint::Color::from_rgb_u8(r, g, b))
                .unwrap_or_default(),
        };
        let palette: Vec<ModelRc<AccentOption>> = books::PALETTE
            .iter()
            .map(|shade| ModelRc::new(VecModel::from(shade.iter().map(swatch).collect::<Vec<_>>())))
            .collect();
        self.with_contacts(|bridge| {
            bridge.set_book_palette(ModelRc::new(VecModel::from(palette)));
            bridge.set_book_editor_color(if id.is_empty() { "" } else { colour.as_str() }.into());
            bridge.set_book_editor_id(id.into());
            bridge.set_book_editor_name(name.into());
            bridge.set_book_editor_archived(archived);
            bridge.set_book_editor_protected(books::is_default(id));
            bridge.set_book_error("".into());
            bridge.set_book_editor_open(true);
        });
    }

    fn book_menu(&self, id: &str) -> Vec<(BookAction, &'static str)> {
        if self.vault.is_none() {
            return Vec::new();
        }
        let Some(book) = self.book(id) else {
            return Vec::new();
        };
        let shown = if book.archived {
            self.state.shown_archived.contains(id)
        } else {
            !book.hide_from_all
        };
        books::actions(id, book.archived, shown)
    }

    fn book_menu_chosen(&mut self, id: String, index: usize) {
        let Some((action, _)) = self.book_menu(&id).get(index).copied() else {
            return;
        };
        match action {
            BookAction::NewContact => self.new_contact(Some(id)),
            BookAction::Edit => self.open_book_editor(&id),
            BookAction::ToggleShown => self.switch_book(&id),
            BookAction::Archive => self.change_book(id, None, Some(true), None, true),
            BookAction::Unarchive => self.change_book(id, None, Some(false), None, true),
            BookAction::Trash => self.ask_trash_book(id),
        }
    }

    fn ask_trash_book(&mut self, id: String) {
        let name = self
            .book(&id)
            .map(|book| book.name.clone())
            .unwrap_or_default();
        self.with_contacts(|bridge| bridge.set_trash_book_name(name.into()));
        self.book_to_trash = Some(id);
        self.open_dialog(DialogKind::TrashBook);
    }

    fn confirm_trash_book(&mut self) {
        self.close_dialog();
        if let Some(id) = self.book_to_trash.take() {
            self.trash_book(id);
        }
    }

    /// Writes a book from the editor and closes it, or says why it could not.
    fn change_book(
        &self,
        id: String,
        name: Option<String>,
        archive: Option<bool>,
        colour: Option<String>,
        leave: bool,
    ) {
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
                let mut draft = books::draft(book, raw, &name, archived);
                if let Some(colour) = colour
                    .as_deref()
                    .and_then(|colour| books::chosen_colour(book, &target, colour))
                {
                    draft.color = Some(colour);
                }
                Ok(vec![ctx.editor.address_book(&target, &draft)?])
            },
            move |error| {
                let Some(window) = ui.upgrade() else { return };
                let bridge = window.global::<ContactsBridge>();
                match error {
                    None => {
                        bridge.set_book_editor_open(false);
                        with_controller(|controller| {
                            if leave {
                                controller.leave_book(&view_id);
                            } else if created.is_some() {
                                controller.state.select_view(View::Contacts);
                                controller.refresh();
                            }
                        });
                    }
                    Some(message) => show_book_error(&ui, &message),
                }
            },
        );
    }

    /// Forgets a book that went away or was put away, so it is not shown if it comes back.
    fn leave_book(&mut self, id: &str) {
        self.state.shown_archived.remove(id);
        self.refresh();
    }

    fn books_list(&self) -> Vec<&sealbook_core::CoreAddressBook> {
        match &self.source {
            Source::Demo(data) => data.books.iter().collect(),
            Source::Live(model) => model.address_books().collect(),
        }
    }

    /// The one address book showing, when exactly one is; a new card goes there.
    fn sole_shown_book(&self) -> Option<String> {
        model::sole_shown_book(&self.books_list(), &self.state)
    }

    /// Switches one address book on or off in the contact list. From the archive
    /// or the trash a click only returns to the list, as on the web, so the book
    /// landed on is not switched off by the same click.
    fn toggle_book(&mut self, id: &str) {
        if self.editing_blocks(Nav::Book(id.to_string())) {
            return;
        }
        if self.state.view != View::Contacts {
            self.select_view(View::Contacts);
            return;
        }
        self.switch_book(id);
    }

    fn switch_book(&mut self, id: &str) {
        let Some(book) = self.book(id) else { return };
        if book.archived {
            if !self.state.shown_archived.remove(id) {
                self.state.shown_archived.insert(id.to_string());
            }
            self.refresh();
            return;
        }
        let hide = !book.hide_from_all;
        self.set_books_hidden(vec![id.to_string()], hide);
    }

    /// Switches every live book that is off back on.
    fn show_all_books(&mut self) {
        if self.editing_blocks(Nav::ShowAllBooks) {
            return;
        }
        self.state.select_view(View::Contacts);
        let off: Vec<String> = self
            .books_list()
            .iter()
            .filter(|book| book.trashed_at.is_none() && !book.archived && book.hide_from_all)
            .map(|book| book.id.clone())
            .collect();
        self.state.shown_archived.clear();
        if off.is_empty() {
            self.refresh();
        } else {
            self.set_books_hidden(off, false);
        }
    }

    /// The flag lives on the book, so the choice follows the account to every device.
    fn set_books_hidden(&self, ids: Vec<String>, hidden: bool) {
        self.write(
            "switch address books",
            move |ctx| {
                let mut writes = Vec::new();
                for id in &ids {
                    let Some(book) = ctx.model.address_books().find(|book| book.id == *id) else {
                        continue;
                    };
                    let raw = ctx.model.get(id).map(|entry| entry.raw.as_str());
                    let draft = books::with_hidden(book, raw, hidden);
                    writes.push(ctx.editor.address_book(id, &draft)?);
                }
                Ok(writes)
            },
            report(&self.ui, "switch address books"),
        );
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
                let Some(window) = ui.upgrade() else { return };
                match error {
                    None => {
                        window
                            .global::<ContactsBridge>()
                            .set_book_editor_open(false);
                        with_controller(|controller| controller.leave_book(&view_id));
                    }
                    Some(message) => show_book_error(&ui, &message),
                }
            },
        );
    }

    /// A change to the open card that leaves it out of the current list.
    /// Writes a change that takes `id` out of the list it is in, closing it if open.
    fn leave_card(
        &mut self,
        id: &str,
        what: &'static str,
        build: impl FnOnce(&EditContext<'_>, &str) -> Result<Vec<PendingWrite>, CoreError>
            + Send
            + 'static,
    ) {
        let id = id.to_string();
        if self.state.selected.as_deref() == Some(id.as_str()) {
            self.state.selected = None;
        }
        self.state.selection.picked.remove(&id);
        self.refresh();
        self.write(what, move |ctx| build(ctx, &id), report(&self.ui, what));
    }

    /// Asks for a picture and sets it as the open card's photo.
    fn change_photo(&self) {
        if self.editing.is_none() {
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
            let path = file.path().to_path_buf();
            let prepared = images::off_thread(move || {
                match files::read_capped(&path, photo::MAX_BYTES as u64) {
                    Ok(Some(bytes)) => photo::avatar_uri(&bytes),
                    Ok(None) => Err(photo::TOO_LARGE.into()),
                    Err(error) => Err(format!("Could not read that picture: {error}")),
                }
            })
            .await;
            with_controller(|controller| {
                controller.photo_prepared(
                    prepared.unwrap_or_else(|| Err("Could not prepare the picture.".into())),
                );
            });
        });
    }

    #[cfg(debug_assertions)]
    fn set_photo(&mut self, bytes: &[u8]) {
        self.photo_prepared(photo::avatar_uri(bytes));
    }

    fn photo_prepared(&mut self, prepared: Result<String, String>) {
        match prepared {
            Ok(uri) => self.change_card(Change::Avatar(Some(uri))),
            Err(message) => {
                eprintln!("set photo: {message}");
                toast(&self.ui, &message, NoticeTone::Error);
            }
        }
    }

    /// Clears the draft's photo, so the initials show again.
    fn remove_photo(&mut self) {
        self.change_card(Change::Avatar(None));
    }

    fn archive_contact(&mut self, id: &str) {
        let Some(archive) = self.card(id).map(|card| !card.archived) else {
            return;
        };
        self.leave_card(id, "archive contact", move |ctx, id| {
            let card = ctx.model.contacts().find(|card| card.id == id);
            match card.and_then(|card| edit::archived(card, archive)) {
                Some(draft) => Ok(vec![ctx.editor.contact(id, &draft)?]),
                None => Ok(Vec::new()),
            }
        });
    }

    fn trash_contact(&mut self, id: &str) {
        self.leave_card(id, "trash contact", |ctx, id| {
            Ok(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?
                .into_iter()
                .collect())
        });
    }

    fn restore_contact(&mut self, id: &str) {
        self.leave_card(id, "restore contact", |ctx, id| {
            trash_list::restore_writes(ctx, id)
        });
    }

    fn purge_contact(&mut self, id: &str) {
        self.leave_card(id, "delete contact", |ctx, id| {
            trash_list::purge_unlinking_writes(ctx, &[id.to_string()])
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
                        toast(
                            &self.ui,
                            &format!("Could not unlink: {error}"),
                            NoticeTone::Error,
                        );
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

    /// What stops the form being saved, shown above it until the next edit.
    fn show_form_error(&self, message: &str) {
        self.with_contacts(|bridge| bridge.set_form_error(message.into()));
    }

    /// Applies one edit to the draft. A refused one says why and sends every
    /// field back to the draft's value.
    fn change_card(&mut self, change: Change) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        match editing.apply(&change) {
            Ok(()) => {
                self.show_form_error("");
                self.refresh_draft();
            }
            Err(message) => {
                toast(&self.ui, &message, NoticeTone::Error);
                reset_fields(&self.ui);
            }
        }
    }

    /// Redraws only the detail pane: a draft keystroke cannot change the list.
    fn refresh_draft(&mut self) {
        let (Some(ui), Some(editing)) = (self.ui.upgrade(), &self.editing) else {
            return;
        };
        let (contacts, books) = match &self.source {
            Source::Demo(data) => (
                data.contacts.iter().collect::<Vec<_>>(),
                data.books.iter().collect::<Vec<_>>(),
            ),
            Source::Live(model) => (model.contacts().collect(), model.address_books().collect()),
        };
        let detail = model::detail(
            &editing.preview,
            &contacts,
            &books,
            self.state.detailed,
            false,
        );
        self.contacts.show_detail(&ui, Some(&detail), self.dark);
        self.fetch_photos();
    }

    /// Writes the draft to the vault and shows the saved card.
    fn save_edit(&mut self) {
        let Some(editing) = &self.editing else {
            return;
        };
        let draft = match editing.finish() {
            Ok(draft) => draft,
            Err(message) => {
                self.show_form_error(&message);
                return;
            }
        };
        let id = editing.id.clone();
        match &mut self.source {
            Source::Demo(data) => {
                let now = jiff::Timestamp::now().to_string();
                match contact_write(&draft, &now) {
                    Ok(raw) => {
                        let card = contact_parse(&id, &raw);
                        match data.contacts.iter_mut().find(|slot| slot.id == id) {
                            Some(slot) => *slot = card,
                            None => data.contacts.push(card),
                        }
                        self.finish_edit(id);
                    }
                    Err(error) => toast(
                        &self.ui,
                        &format!("Could not save: {error}"),
                        NoticeTone::Error,
                    ),
                }
            }
            Source::Live(_) => {
                let written = id.clone();
                let write_id = id;
                self.write(
                    "save contact",
                    move |ctx| Ok(vec![ctx.editor.contact(&write_id, &draft)?]),
                    move |error| match error {
                        None => with_controller(|controller| controller.finish_edit(written)),
                        Some(message) => with_controller(|controller| {
                            toast(
                                &controller.ui,
                                &format!("Could not save: {message}"),
                                NoticeTone::Error,
                            );
                        }),
                    },
                );
            }
        }
    }

    fn finish_edit(&mut self, id: String) {
        self.editing = None;
        self.state.selected = Some(id);
        self.refresh();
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
        self.fetch_photos();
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

/// Puts every form field back to the card's value, dropping typed text and half-entered dates.
fn reset_fields(ui: &slint::Weak<AppWindow>) {
    if let Some(ui) = ui.upgrade() {
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_edit_reset(bridge.get_edit_reset() + 1);
    }
}

fn reconnect(controller: &Shared, password: Zeroizing<String>) {
    let (unchanged, reply) = {
        let this = controller.borrow();
        let Some(vault) = &this.vault else { return };
        this.dialog_working();
        // Checked against the saved copy, which still has the old password
        // when it was changed on another device.
        let unchanged = vault.check_password(hand_over(password.clone()));
        (unchanged, vault.reconnect(hand_over(password)))
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let result = reply.await;
        let unchanged = unchanged.await.unwrap_or(true);
        let mut this = controller.borrow_mut();
        match result {
            Ok(Ok(())) => {
                this.status.clear_sign_in_needed();
                this.with_shell(|shell| shell.set_dialog_busy(false));
                this.close_dialog();
                this.show_status();
                this.sync_now();
                if !unchanged {
                    if let Some(note) = this.forget_touch_id_password() {
                        toast(
                            &this.ui,
                            &format!("Your password has changed. {note}"),
                            NoticeTone::Warning,
                        );
                    }
                }
            }
            Ok(Err(error)) => this.dialog_failed(&error.to_string()),
            Err(_) => this.dialog_failed("The vault stopped before it could sign in."),
        }
    });
}

fn rotate(controller: &Shared, password: Zeroizing<String>) {
    if password.is_empty() {
        return;
    }
    let reply = {
        let mut this = controller.borrow_mut();
        let Some(vault) = this.vault.clone() else {
            return;
        };
        this.dialog_working();
        let change = this.confirmed_rotation(password, Vec::new());
        vault.key_change(change)
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let result = reply.await;
        let mut this = controller.borrow_mut();
        match result {
            Ok(Ok(_)) => {
                this.status.clear_rotation_owed();
                this.show_status();
                this.finish_phrase();
                toast(
                    &this.ui,
                    "The key was rotated and your new recovery phrase is in use.",
                    NoticeTone::Success,
                );
            }
            Ok(Err(error)) => {
                if !this.rotation_refused(&error) {
                    this.dialog_failed(&settings::describe(&error));
                }
            }
            Err(_) => {
                this.phrase_check = None;
                this.dialog_failed("The vault stopped before it could rotate the key.");
            }
        }
    });
}

/// Locks, then removes this device's saved copy of the account. The server
/// keeps the data, so it can be joined or recovered again. This device's sessions
/// are ended there too, later if the server cannot be told now: signing out does
/// not wait for it or depend on it.
fn sign_out(controller: &Shared) {
    let (reply, account, root) = {
        let this = controller.borrow();
        let (Some(vault), Some(account), Some(root)) =
            (&this.vault, this.account.clone(), this.data_root.clone())
        else {
            return;
        };
        this.dialog_working();
        // For servers too old to end the saved sessions. Queued ahead of the lock.
        drop(vault.end_session());
        drop(vault.lock());
        let reply = vault.end_saved_sessions(account.account_id);
        (reply, account, root)
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        // Failing leaves the sessions to expire, which must not keep the
        // account on this device.
        let _ = reply.await;
        let removed = crate::auth::screen::remove_saved_account(&root, &account);
        let mut this = controller.borrow_mut();
        this.reminders.clear();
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
                    format!("Signed out, but not everything saved here was removed: {message}")
                        .into(),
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
            controller.account = Some(entry);
            controller.show_username();
            controller.update_lock_name();
            controller.offer_onboarding();
        }
    });
}

/// Connects the shell's callbacks (banner, dialogs, lock) to the controller.
fn wire_shell(ui: &AppWindow, controller: &Shared) {
    let shell = ui.global::<ShellBridge>();
    let shared = Rc::clone(controller);
    shell.on_sync_now(move || shared.borrow().sync_now());
    let shared = Rc::clone(controller);
    shell.on_account_menu_opened(move || shared.borrow().refresh_drive_usage());
    let shared = Rc::clone(controller);
    shell.on_set_theme_index(move |index| shared.borrow_mut().choose_theme(index));
    let shared = Rc::clone(controller);
    shell.on_set_auto_lock_index(move |index| shared.borrow_mut().choose_auto_lock(index));
    let shared = Rc::clone(controller);
    shell.on_preview_accent(move |key| shared.borrow().preview_accent(&key));
    let shared = Rc::clone(controller);
    shell.on_set_accent(move |key| shared.borrow_mut().choose_accent(&key));
    let shared = Rc::clone(controller);
    shell.on_set_contacts_detailed(move |detailed| {
        shared.borrow_mut().choose_contact_mode(detailed);
    });
    let shared = Rc::clone(controller);
    shell.on_lock(move || shared.borrow_mut().lock());
    let shared = Rc::clone(controller);
    shell.on_open_dialog(move |kind| {
        // Queued now, so the warning's count of unsent changes includes it.
        if kind == DialogKind::SignOut {
            shared.borrow_mut().save_open_note();
        }
        shared.borrow().open_dialog(kind);
    });
    let shared = Rc::clone(controller);
    shell.on_dismiss_toast(move || {
        if let Some(ui) = shared.borrow().ui.upgrade() {
            clear_toast(&ui);
        }
    });
    let shared = Rc::clone(controller);
    shell.on_toast_action(move || shared.borrow_mut().run_undo());
    let shared = Rc::clone(controller);
    shell.on_close_dialog(move || shared.borrow().close_dialog());
    let shared = Rc::clone(controller);
    shell.on_reconnect(move |password| reconnect(&shared, secret(&password)));
    let shared = Rc::clone(controller);
    shell.on_rotate(move |password| rotate(&shared, secret(&password)));
    let shared = Rc::clone(controller);
    shell.on_sign_out(move || sign_out(&shared));
    let shared = Rc::clone(controller);
    shell.on_confirm_purge(move || {
        let mut controller = shared.borrow_mut();
        controller.close_dialog();
        if let Some(id) = controller.state.selected.clone() {
            controller.purge_contact(&id);
        }
    });
    let shared = Rc::clone(controller);
    shell.on_confirm_trash(move || {
        let mut controller = shared.borrow_mut();
        controller.close_dialog();
        if let Some(id) = controller.pending_trash.take() {
            controller.trash_contact(&id);
        }
    });
    let shared = Rc::clone(controller);
    shell.on_confirm_delete_attachment(move || shared.borrow_mut().delete_attachment());
    let shared = Rc::clone(controller);
    shell.on_discard_edit(move || shared.borrow_mut().discard_and_go());
}

/// Connects the Contacts screen's callbacks to the controller.
pub fn wire(ui: &AppWindow, controller: &Shared) {
    onboarding::wire(ui, controller);
    dialogs::wire(ui, controller);
    external_link::wire(ui, controller);
    wire_shell(ui, controller);
    crate::app::choices::wire(ui);
    tasks::wire(ui, controller);
    bookmarks::wire(ui, controller);
    drag::wire(ui, controller);
    drive::wire(ui, controller);
    media::wire(ui, controller);
    chats::wire(ui, controller);
    notes::wire(ui, controller);
    calendar::wire(ui, controller);
    calendar_data::wire(ui, controller);
    settings::wire(ui, controller);
    phrase::wire(ui, controller);
    certificate::wire(ui, controller);
    reminders::wire(controller);
    network::wire(ui, controller);
    duplicates::wire(ui, controller);
    overview::wire(ui, controller);
    search::wire(ui, controller);
    add_device::wire(ui, controller);
    partial_date::wire(ui);
    let bridge = ui.global::<ContactsBridge>();

    let shared = Rc::clone(controller);
    bridge.on_select_book(move |id| shared.borrow_mut().toggle_book(&id));
    let shared = Rc::clone(controller);
    bridge.on_show_all_books(move || shared.borrow_mut().show_all_books());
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
        controller.state.selection.clear();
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
        controller.editing = None;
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
    bridge.on_new_contact(move || shared.borrow_mut().new_contact(None));
    let shared = Rc::clone(controller);
    bridge.on_book_menu(move |id| actions(shared.borrow().book_menu(&id)));
    let shared = Rc::clone(controller);
    bridge.on_book_menu_chosen(move |id, index| {
        shared
            .borrow_mut()
            .book_menu_chosen(id.into(), slint_index(index));
    });
    let shared = Rc::clone(controller);
    bridge.on_confirm_trash_book(move || shared.borrow_mut().confirm_trash_book());
    let shared = Rc::clone(controller);
    bridge.on_begin_edit(move || shared.borrow_mut().begin_edit());
    let shared = Rc::clone(controller);
    bridge.on_save_edit(move || shared.borrow_mut().save_edit());
    let shared = Rc::clone(controller);
    bridge.on_cancel_edit(move || shared.borrow_mut().cancel_edit());
    let shared = Rc::clone(controller);
    bridge.on_choose_book(move |id| shared.borrow_mut().choose_book(&id));
    let shared = Rc::clone(controller);
    bridge.on_edit_text(move |field, value| {
        shared.borrow_mut().change_card(Change::Text {
            field: field.into(),
            value: value.into(),
        });
    });
    let shared = Rc::clone(controller);
    bridge.on_edit_entry(move |section, index, field, value| {
        let Some(section) = Section::parse(&section) else {
            return;
        };
        shared.borrow_mut().change_card(Change::Entry {
            section,
            index: index.max(0) as usize,
            field: field.into(),
            value: value.into(),
        });
    });
    let shared = Rc::clone(controller);
    bridge.on_add_entry(move |section, first, second| {
        let Some(section) = Section::parse(&section) else {
            return;
        };
        shared.borrow_mut().change_card(Change::Add {
            section,
            first: first.into(),
            second: second.into(),
        });
    });
    let shared = Rc::clone(controller);
    bridge.on_remove_entry(move |section, index| {
        let Some(section) = Section::parse(&section) else {
            return;
        };
        let mut this = shared.borrow_mut();
        this.change_card(Change::Remove {
            section,
            index: index.max(0) as usize,
        });
        // Rows are reused by position, so a half-entered date would move to the next entry.
        reset_fields(&this.ui);
    });
    let shared = Rc::clone(controller);
    bridge.on_set_kind(move |section, index, kind| {
        let Some(section) = Section::parse(&section) else {
            return;
        };
        shared.borrow_mut().change_card(Change::Kind {
            section,
            index: index.max(0) as usize,
            kind: kind.into(),
        });
    });
    let shared = Rc::clone(controller);
    bridge.on_toggle_current(move |section, index| {
        let Some(section) = Section::parse(&section) else {
            return;
        };
        shared.borrow_mut().change_card(Change::ToggleCurrent {
            section,
            index: index.max(0) as usize,
        });
    });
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
    bridge.on_open_href(move |href| {
        // The UI hands back what the bridge gave it; anything else is not opened.
        if !is_contact_href(&href) {
            eprintln!("open-href: refusing {href:?}");
            return;
        }
        shared.borrow_mut().ask_to_open(&href);
    });
    let shared = Rc::clone(controller);
    bridge.on_close_picker(move || shared.borrow_mut().close_picker());
    let shared = Rc::clone(controller);
    bridge.on_new_book(move || shared.borrow().open_book_editor(""));
    let shared = Rc::clone(controller);
    bridge.on_edit_book(move |id| shared.borrow().open_book_editor(&id));
    let shared = Rc::clone(controller);
    bridge.on_save_book(move |id, name, colour| {
        shared.borrow().change_book(
            id.into(),
            Some(name.into()),
            None,
            Some(colour.into()),
            false,
        );
    });
    let shared = Rc::clone(controller);
    bridge.on_toggle_book_archive(move |id| {
        let controller = shared.borrow();
        let archive = controller.book(&id).map(|book| !book.archived);
        // Archiving the book being viewed leaves it; unarchiving one stays on it.
        let leave = archive == Some(true);
        controller.change_book(id.into(), None, archive, None, leave);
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
    bridge.on_archive_contact(move || {
        let mut controller = shared.borrow_mut();
        if let Some(id) = controller.state.selected.clone() {
            controller.archive_contact(&id);
        }
    });
    let shared = Rc::clone(controller);
    bridge.on_trash_contact(move || {
        let mut controller = shared.borrow_mut();
        if let Some(id) = controller.state.selected.clone() {
            controller.ask_trash(&id);
        }
    });
    let shared = Rc::clone(controller);
    bridge.on_restore_contact(move || {
        let mut controller = shared.borrow_mut();
        if let Some(id) = controller.state.selected.clone() {
            controller.restore_contact(&id);
        }
    });
    let shared = Rc::clone(controller);
    bridge.on_add_attachments(move || shared.borrow().add_attachments());
    let shared = Rc::clone(controller);
    bridge.on_open_attachment(move |index| {
        shared.borrow_mut().open_attachment(index.max(0) as usize);
    });
    let shared = Rc::clone(controller);
    bridge.on_viewer_step(move |delta| shared.borrow_mut().step_viewer(delta));
    let shared = Rc::clone(controller);
    bridge.on_close_viewer(move || shared.borrow_mut().close_viewer());
    let shared = Rc::clone(controller);
    bridge.on_download_attachment(move || shared.borrow().download_attachment());
    let shared = Rc::clone(controller);
    bridge.on_delete_attachment(move || shared.borrow().ask_delete_attachment());
    let shared = Rc::clone(controller);
    bridge.on_row_menu(move |id| shared.borrow().row_menu(&id));
    let shared = Rc::clone(controller);
    bridge.on_row_chosen(move |id, index| {
        shared.borrow_mut().row_chosen(&id, index.max(0) as usize);
    });
    let shared = Rc::clone(controller);
    bridge.on_run_empty_action(move |key| {
        let mut controller = shared.borrow_mut();
        match model::EmptyAction::parse(&key) {
            model::EmptyAction::ClearSearch => controller.clear_search(),
            model::EmptyAction::LeaveArchive => controller.select_view(View::Contacts),
            model::EmptyAction::NewContact => controller.new_contact(None),
            model::EmptyAction::ShowAllBooks => controller.show_all_books(),
            model::EmptyAction::None => {}
        }
    });
    let shared = Rc::clone(controller);
    bridge.on_check_all(move || shared.borrow_mut().check_all());
    let shared = Rc::clone(controller);
    bridge.on_go_home(move || shared.borrow_mut().go_home());
    let shared = Rc::clone(controller);
    bridge.on_bulk_move_new(move |name| shared.borrow_mut().bulk_move_new(name.into()));
    let shared = Rc::clone(controller);
    bridge.on_purge_contact(move || shared.borrow().open_dialog(DialogKind::PurgeContact));
    let shared = Rc::clone(controller);
    bridge.on_change_photo(move || shared.borrow().change_photo());
    let shared = Rc::clone(controller);
    bridge.on_remove_photo(move || shared.borrow_mut().remove_photo());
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
pub fn toast(ui: &slint::Weak<AppWindow>, text: &str, tone: NoticeTone) {
    let Some(window) = ui.upgrade() else { return };
    let shell = window.global::<ShellBridge>();
    shell.set_toast_action_label("".into());
    shell.set_toast_text(text.into());
    shell.set_toast_tone(tone);
    let seconds = match tone {
        NoticeTone::Info | NoticeTone::Success => 4,
        NoticeTone::Warning | NoticeTone::Error => 7,
    };
    hide_toast_after(ui, Duration::from_secs(seconds));
}

/// A toast with a button, which `ShellBridge.toast-action` reports. It stays
/// longer, to give time to press it.
pub fn toast_with_action(ui: &slint::Weak<AppWindow>, text: &str, action: &str) {
    let Some(window) = ui.upgrade() else { return };
    toast(ui, text, NoticeTone::Success);
    window
        .global::<ShellBridge>()
        .set_toast_action_label(action.into());
    hide_toast_after(ui, Duration::from_secs(8));
}

fn clear_toast(window: &AppWindow) {
    TOAST_TIMER.with(|timer| timer.stop());
    let shell = window.global::<ShellBridge>();
    shell.set_toast_action_label("".into());
    shell.set_toast_text("".into());
}

fn hide_toast_after(ui: &slint::Weak<AppWindow>, lifetime: Duration) {
    let ui = ui.clone();
    TOAST_TIMER.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, lifetime, move || {
            if let Some(window) = ui.upgrade() {
                window.global::<ShellBridge>().set_toast_text("".into());
            }
        });
    });
}

fn capitalised(word: &str) -> String {
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// A write's `done` for callers with nothing else to update: a failure becomes a toast.
fn report(
    ui: &slint::Weak<AppWindow>,
    what: &'static str,
) -> impl FnOnce(Option<String>) + 'static {
    let ui = ui.clone();
    move |error| {
        if let Some(error) = error {
            toast(
                &ui,
                &format!("Could not {what}: {error}"),
                NoticeTone::Error,
            );
        }
    }
}

/// Like `report`, and once the write is in, offers to take it back.
fn report_with_undo(
    ui: &slint::Weak<AppWindow>,
    what: &'static str,
    message: String,
    undo: EditFn,
) -> impl FnOnce(Option<String>) + 'static {
    let report = report(ui, what);
    move |error| match error {
        Some(_) => report(error),
        None => later(move |controller| controller.offer_undo(&message, undo)),
    }
}

/// Runs `apply` once the controller is free again: a write can report from
/// inside the call that made it.
fn later(apply: impl FnOnce(&mut Controller) + 'static) {
    slint::Timer::single_shot(Duration::ZERO, move || with_controller(apply));
}

/// For the debug driver, which has no file picker to press.
#[cfg(debug_assertions)]
pub fn drive_upload(paths: Vec<PathBuf>) {
    with_controller(|controller| controller.upload_paths(paths));
}

/// For the debug driver: reads an export as if the picker had returned it.
#[cfg(debug_assertions)]
pub fn drive_chat_export(path: PathBuf) {
    with_controller(|controller| controller.read_chat_export(path));
}

/// For the debug driver: uploads files, or a folder's tree, into the open Drive folder.
#[cfg(debug_assertions)]
pub fn drive_files_upload(paths: Vec<PathBuf>, as_folder: bool) {
    with_controller(|controller| controller.debug_upload_to_drive(paths, as_folder));
}

/// For the debug driver: saves a Drive file into a folder.
#[cfg(debug_assertions)]
pub fn drive_files_save(id: &str, dir: PathBuf) {
    with_controller(|controller| controller.debug_save_from_drive(id, dir));
}

/// For the debug driver, which has no file picker to press.
#[cfg(debug_assertions)]
pub fn drive_calendar_import(name: &str, bytes: &[u8]) {
    with_controller(|controller| controller.load_calendar_import(name, bytes));
}

/// For the debug driver: follows an Overview task row.
#[cfg(debug_assertions)]
pub fn drive_open_overview_task(id: &str) {
    with_controller(|controller| controller.open_overview_task(id.to_string()));
}

/// The export as the save dialog would be handed it, as (text, file name).
#[cfg(debug_assertions)]
pub fn drive_calendar_export() -> (String, String) {
    let mut document = Default::default();
    with_controller(|controller| {
        if let Some((text, name, _)) = controller.calendar_export_document() {
            document = (text, name);
        }
    });
    document
}

/// A reminder notification was clicked: brings the window forward and opens
/// its event, once the vault is unlocked if it is not.
pub fn reminder_clicked(event_id: String) {
    with_controller(|controller| controller.reminder_clicked(event_id));
}

/// Drops queued reminders when the account is removed from the lock screen.
pub fn forget_reminders() {
    with_controller(|controller| controller.reminders.clear());
}

/// Copies a recovery phrase shown before sign-in, through the same clipboard
/// as the settings one, so it comes off at the same times.
pub fn copy_recovery_phrase(plain: &str) -> Result<(), String> {
    CURRENT.with(|slot| match slot.borrow().as_ref() {
        Some(controller) => controller.borrow_mut().copy_secret_phrase(plain),
        None => Err("the app is still starting".into()),
    })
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

#[cfg(test)]
mod row_action_tests {
    use super::*;
    use crate::app::menu::MenuAction;

    #[test]
    fn archiving_a_contact_is_a_caution_and_deleting_it_a_danger() {
        assert_eq!(RowAction::Archive.tone(), menus::Tone::Caution);
        assert_eq!(RowAction::BulkArchive.tone(), menus::Tone::Caution);
        for danger in [RowAction::Trash, RowAction::Purge, RowAction::BulkTrash] {
            assert_eq!(danger.tone(), menus::Tone::Danger, "{danger:?}");
        }
    }

    #[test]
    fn restoring_a_contact_is_plain_and_editing_sits_apart_from_removing() {
        for plain in [RowAction::Restore, RowAction::BulkRestore, RowAction::Edit] {
            assert_eq!(plain.tone(), menus::Tone::Plain, "{plain:?}");
        }
        assert_eq!(RowAction::Edit.section(), menus::Section::Change);
        assert_eq!(RowAction::Trash.section(), menus::Section::Remove);
    }
}
