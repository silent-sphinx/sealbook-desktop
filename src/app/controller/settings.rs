//! The Settings screen's controller half: account work that goes to the vault,
//! and the imports and exports that need no screen of their own.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sealbook_core::{
    account_export_filename, account_export_parse, account_export_write, bookmark_export,
    bookmark_export_html, bookmark_import, bookmark_import_plan, default_address_book_id,
    default_bookmark_collection_id, default_task_list_id, device_entries, device_label_rename,
    normalize_display_name, notes_import, notes_write_json, notes_write_markdown, settings_parse,
    settings_with_feature, stale_device_labels, CoreAccountImport, CoreAccountSettings,
    CoreBookmarkCollectionDraft, CoreBookmarkImport, CoreBookmarkImportOptions, CoreContactFile,
    CoreDeviceEntry, CoreDeviceLabelObject, CoreNoteDraft, CoreNoteFileEntry, CoreNotebook,
    CorePayloadKind, CoreTaskImport, CoreTaskListDraft, DEVICE_LABEL_CONTENT_TYPE,
};
use sealbook_vault::edits::{new_id, NotebookEdit};
use sealbook_vault::{
    store, trash, DeviceRoster, KeyChange, KeyChanged, VaultError, VaultHandle, VaultModel,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::export::{write_export, Session};
use super::tasks::{read_import, MAX_IMPORT_BYTES};
use super::{sign_out, toast, with_controller, Controller, Shared, Source, CURRENT};
use crate::app::menu::plain;
use crate::auth::{flows, hand_over, lock_name, secret, touch_id};
use crate::contacts::books;
use crate::display::counted;
use crate::files;
use crate::images;
use crate::settings::model;
use crate::{
    AppWindow, DeviceRow, FeatureRow, ImportFolderRow, NoticeTone, Route, SettingsBridge,
    SettingsModal, SettingsPage, ShellBridge,
};

/// Core's own limit on a bookmark file, checked before the file is read.
const MAX_BOOKMARK_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CONTACT_BYTES: u64 = 5 * 1024 * 1024;
const MAX_ACCOUNT_BYTES: u64 = 256 * 1024 * 1024;
/// Core's own limit on a notes file.
pub(super) const MAX_NOTES_BYTES: u64 = 128 * 1024 * 1024;
/// Core's own limit on the notes in one file, held to for several files too.
pub(super) const MAX_IMPORT_NOTES: usize = 500;
/// A browser profile can hold thousands of folders, more than a preview needs.
const MAX_PREVIEW_FOLDERS: usize = 100;

pub(super) const DEMO: &str = "This is demo data, so there is no account to change.";

#[derive(Default)]
pub(super) struct SettingsState {
    roster: Option<DeviceRoster>,
    revoking: Vec<Uuid>,
    confirming: Option<Confirming>,
    import: Option<CoreAccountImport>,
    /// `None` is the default book.
    import_book: Option<String>,
    /// Import into a book made for it; `import_book` is ignored while set.
    import_new_book: bool,
    /// `None` is every book.
    export_book: Option<String>,
    book_ids: Vec<String>,
    /// `None` is every list.
    task_export: Option<String>,
    task_list_ids: Vec<String>,
    task_import: Option<(String, CoreTaskImport)>,
    contact_import: Option<CoreContactFile>,
    notes_import: Option<PendingNotes>,
    /// `None` makes a new notebook.
    note_target: Option<String>,
    note_target_ids: Vec<String>,
    bookmark_import: Option<CoreBookmarkImport>,
    /// What a bookmark import does with the file's folders.
    bookmark_folders: model::FolderHandling,
    /// `None` makes a new collection.
    bookmark_target: Option<String>,
    bookmark_target_ids: Vec<String>,
    bookmark_new_name: String,
    /// `None` makes a new list.
    task_target: Option<String>,
    /// The demo account's switches and name, which have no vault to live in.
    demo_features: Option<CoreAccountSettings>,
}

/// What the password prompt goes ahead with once the password is right.
#[derive(Clone)]
pub(super) enum Confirming {
    Username(String),
    Password(Zeroizing<String>),
    TouchId,
    AccountExport,
    ContactExport(model::ContactFormat),
    NotesExport { json: bool },
    BookmarkExport { html: bool },
    TaskExport,
    CalendarExport,
}

impl Confirming {
    fn page(&self) -> SettingsPage {
        match self {
            Self::Username(_) => SettingsPage::Profile,
            Self::Password(_) => SettingsPage::Password,
            Self::TouchId => SettingsPage::Lock,
            Self::AccountExport => SettingsPage::Data,
            Self::ContactExport(_) => SettingsPage::Contacts,
            Self::NotesExport { .. } => SettingsPage::Notes,
            Self::BookmarkExport { .. } => SettingsPage::Bookmarks,
            Self::TaskExport => SettingsPage::Tasks,
            Self::CalendarExport => SettingsPage::Calendar,
        }
    }

    /// The prompt's title, its explanation and the button that goes ahead.
    fn prompt(&self) -> (&'static str, String, &'static str) {
        let export = |title, format: &str| {
            let body = format!(
                "Enter your password to export as {format}. The file is not encrypted, so anyone who opens it can read it."
            );
            (title, body, "Export")
        };
        match self {
            Self::Username(name) => (
                "Change username",
                format!("Enter your password to change your username to \"{name}\"."),
                "Change username",
            ),
            Self::Password(_) => (
                "Change password",
                "Enter the password you use now to replace it with the new one.".into(),
                "Change password",
            ),
            Self::TouchId => (
                "Turn on Touch ID unlock",
                "Enter your password to keep an encrypted copy of it on this Mac for your fingerprint to open.".into(),
                "Turn on",
            ),
            Self::AccountExport => export("Export account data", "JSON"),
            Self::ContactExport(format) => export("Export contacts", format.label()),
            Self::NotesExport { json: true } => export("Export notes", "JSON"),
            Self::NotesExport { json: false } => export("Export notes", "Markdown"),
            Self::BookmarkExport { html: true } => export("Export bookmarks", "HTML"),
            Self::BookmarkExport { html: false } => export("Export bookmarks", "JSON"),
            Self::TaskExport => export("Export tasks", "JSON"),
            Self::CalendarExport => (
                "Export events",
                "Enter your password to export these events. The file is not encrypted, so anyone who opens it can read it.".into(),
                "Export",
            ),
        }
    }
}

/// Notes read for import, not yet written.
#[derive(Debug, Default)]
pub(super) struct PendingNotes {
    /// Each note with the folder it came from under the chosen one, which is
    /// empty for a single file and for the chosen folder itself.
    pub(super) notes: Vec<(PathBuf, CoreNoteFileEntry)>,
    /// Notes too large to store.
    too_large: usize,
    /// Files that could not be read as text.
    unreadable: usize,
    /// Folders that could not be opened, which may have held notes.
    unopened: usize,
    /// Files with no note in them.
    pub(super) empty: usize,
}

impl PendingNotes {
    /// Adds the notes in the file at `path`, as from `folder`, and takes its
    /// size off `budget`. False if the file is larger than that.
    pub(super) fn add_file(
        &mut self,
        path: &Path,
        folder: &Path,
        budget: &mut u64,
    ) -> Result<bool, String> {
        let text = match files::read_capped(path, *budget) {
            Ok(Some(bytes)) => String::from_utf8(bytes).ok(),
            Ok(None) => return Ok(false),
            Err(_) => None,
        };
        let Some(text) = text else {
            self.unreadable += 1;
            return Ok(true);
        };
        *budget -= text.len() as u64;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let file = notes_import(&name, &text, "").map_err(|error| error.to_string())?;
        if file.notes.is_empty() && file.skipped.is_empty() {
            self.empty += 1;
        }
        self.too_large += file.skipped.len();
        self.notes.extend(
            file.notes
                .into_iter()
                .map(|note| (folder.to_path_buf(), note)),
        );
        Ok(true)
    }

    /// What was left out, as sentences to follow others. Empty if nothing was.
    pub(super) fn left_out(&self) -> String {
        let mut text = String::new();
        if self.too_large > 0 {
            text.push_str(&format!(
                " {} too large to store and skipped.",
                self.too_large
            ));
        }
        if self.unreadable > 0 {
            text.push_str(&format!(
                " {} could not be read as text and skipped.",
                counted(self.unreadable, "file")
            ));
        }
        if self.unopened > 0 {
            text.push_str(&format!(
                " {} could not be opened, so any notes inside are missing.",
                counted(self.unopened, "folder")
            ));
        }
        text
    }

    /// Every folder a note sits in, and the folders above those. Parents sort
    /// before the folders inside them.
    fn folders(&self) -> BTreeSet<PathBuf> {
        let mut folders = BTreeSet::new();
        for (folder, _) in &self.notes {
            for above in folder.ancestors() {
                if !above.as_os_str().is_empty() {
                    folders.insert(above.to_path_buf());
                }
            }
        }
        folders
    }
}

fn is_hidden(relative: &Path) -> bool {
    relative
        .components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
}

/// The note files in a folder: Markdown and plain text. Hidden files and
/// folders, such as an editor's settings or a git checkout, are left out.
fn is_note_file(relative: &Path) -> bool {
    let extension = relative
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    !is_hidden(relative) && matches!(extension.as_str(), "md" | "markdown" | "txt")
}

/// Reads every note file under `root`, keeping the folder each came from.
/// Blocks, so run it off the UI thread.
fn read_notes_folder(root: &Path) -> Result<PendingNotes, String> {
    let tree = super::drive::list_tree(root);
    if tree.folders.is_empty() && tree.files.is_empty() {
        if let Some((_, reason)) = tree.unreadable.first() {
            return Err(format!("Could not read that folder: {reason}"));
        }
    }
    let mut pending = PendingNotes {
        unopened: tree
            .unreadable
            .iter()
            .filter(|(path, _)| !is_hidden(path))
            .count(),
        ..PendingNotes::default()
    };
    let mut budget = MAX_NOTES_BYTES;
    for relative in tree.files.iter().filter(|path| is_note_file(path)) {
        let folder = relative.parent().unwrap_or(Path::new(""));
        if !pending.add_file(&root.join(relative), folder, &mut budget)? {
            return Err(format!(
                "The notes in a folder must come to {} MB or less.",
                MAX_NOTES_BYTES / (1024 * 1024)
            ));
        }
        if pending.notes.len() > MAX_IMPORT_NOTES {
            return Err(format!(
                "That folder holds more than {MAX_IMPORT_NOTES} notes. Import the folders in it one at a time."
            ));
        }
    }
    Ok(pending)
}

/// An imported note, filed in `notebook_id`. As on the web, the notebook the
/// file names is not followed.
pub(super) fn imported_draft(entry: CoreNoteFileEntry, notebook_id: String) -> CoreNoteDraft {
    CoreNoteDraft {
        title: entry.title,
        body: entry.body,
        notebook_id,
        created_at: entry.created_at,
        pinned: entry.pinned,
        tags: entry.tags,
        ..Default::default()
    }
}

/// A notebook a folder import has to make.
#[derive(Debug, PartialEq, Eq)]
struct MissingNotebook {
    id: String,
    name: String,
    parent: String,
}

/// Matches each folder to a notebook under `target` by name, taking the
/// oldest when several share one, so importing a folder again fills the
/// notebooks it made last time.
fn plan_notebooks(
    existing: &[&CoreNotebook],
    hidden: &HashSet<String>,
    target: &str,
    folders: &BTreeSet<PathBuf>,
) -> (HashMap<PathBuf, String>, Vec<MissingNotebook>) {
    let mut ids = HashMap::from([(PathBuf::new(), target.to_string())]);
    let mut missing = Vec::new();
    for folder in folders {
        let above = folder.parent().unwrap_or(Path::new(""));
        let Some(parent) = ids.get(above).cloned() else {
            continue;
        };
        let name = folder
            .file_name()
            .map(|name| name.to_string_lossy().trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Folder".into());
        let found = existing
            .iter()
            .filter(|book| {
                !book.archived
                    && !hidden.contains(&book.id)
                    && book.parent_id.as_deref() == Some(parent.as_str())
                    && book.name.trim() == name
            })
            .min_by_key(|book| (&book.created_at, &book.id))
            .map(|book| book.id.clone());
        let id = found.unwrap_or_else(|| {
            let id = new_id();
            missing.push(MissingNotebook {
                id: id.clone(),
                name,
                parent,
            });
            id
        });
        ids.insert(folder.clone(), id);
    }
    (ids, missing)
}

/// A file ready to be saved, and what to say once it is.
struct Document {
    name: String,
    text: String,
    done: String,
    tone: NoticeTone,
}

/// The tone of an import or export that is done, by whether it had to leave anything out.
pub(super) fn done_tone(left_some_out: bool) -> NoticeTone {
    if left_some_out {
        NoticeTone::Warning
    } else {
        NoticeTone::Success
    }
}

pub(super) fn describe(error: &VaultError) -> String {
    match error {
        VaultError::Client(client) if client.is_wrong_password() => "Wrong password.".into(),
        VaultError::Client(client) if client.http_status() == Some(429) => {
            "Too many attempts. Wait a minute and try again.".into()
        }
        other => other.to_string(),
    }
}

fn label_objects(vault: &VaultModel) -> Vec<CoreDeviceLabelObject> {
    vault
        .of_kind(CorePayloadKind::DeviceLabel)
        .map(|entry| CoreDeviceLabelObject {
            object_id: entry.id.clone(),
            payload: entry.raw.clone(),
        })
        .collect()
}

/// Runs `done` on the controller once the vault replies. A vault that stopped
/// reads as [`VaultError::Gone`].
fn when_replied<T: 'static, E: 'static>(
    reply: impl Future<Output = Result<Result<T, VaultError>, E>> + 'static,
    done: impl FnOnce(&mut Controller, Result<T, VaultError>) + 'static,
) {
    let _ = slint::spawn_local(async move {
        let result = reply.await.unwrap_or(Err(VaultError::Gone));
        with_controller(|controller| done(controller, result));
    });
}

/// The first few names in a file, then how many more there are.
fn preview_rows<'a>(names: impl Iterator<Item = &'a str>, total: usize) -> Vec<SharedString> {
    let mut rows: Vec<SharedString> = names.take(3).map(SharedString::from).collect();
    if total > rows.len() {
        rows.push(format!("and {} more", total - rows.len()).into());
    }
    rows
}

/// Asks for a file no larger than `limit` and hands over its name and text.
fn pick_text(
    title: &'static str,
    extensions: &'static [&'static str],
    limit: u64,
    page: SettingsPage,
    done: impl FnOnce(&mut Controller, String, String) + 'static,
) {
    let _ = slint::spawn_local(async move {
        let Some(file) = rfd::AsyncFileDialog::new()
            .set_title(title)
            .add_filter(title, extensions)
            .pick_file()
            .await
        else {
            return;
        };
        let name = file.file_name();
        let path = file.path().to_path_buf();
        let text = match images::off_thread(move || files::read_capped(&path, limit)).await {
            Some(Ok(Some(bytes))) => {
                String::from_utf8(bytes).map_err(|_| "That file is not text.".to_string())
            }
            Some(Ok(None)) => Err(format!(
                "Import files must be {} MB or smaller.",
                limit / (1024 * 1024)
            )),
            Some(Err(error)) => Err(format!("Could not read \"{name}\": {error}")),
            None => Err(format!("Could not read \"{name}\".")),
        };
        with_controller(|controller| match text {
            Ok(text) => done(controller, name, text),
            Err(message) => controller.settings_notice(page, NoticeTone::Error, &message),
        });
    });
}

impl Controller {
    fn with_settings(&self, apply: impl FnOnce(&SettingsBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<SettingsBridge>());
        }
    }

    fn settings_busy(&self) -> bool {
        self.ui
            .upgrade()
            .is_some_and(|ui| ui.global::<SettingsBridge>().get_busy())
    }

    pub(super) fn set_settings_busy(&self, busy: bool) {
        self.with_settings(|bridge| bridge.set_busy(busy));
    }

    /// Shown on the page that asked, or as a toast if the person has moved on.
    fn settings_notice(&self, page: SettingsPage, tone: NoticeTone, text: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<SettingsBridge>();
        let showing =
            ui.global::<ShellBridge>().get_route() == Route::Settings && bridge.get_page() == page;
        if showing {
            bridge.set_notice_tone(tone);
            bridge.set_notice_text(text.into());
        } else {
            toast(&self.ui, text, tone);
        }
    }

    /// Ends a page's action. Success also empties the page's fields.
    fn settings_finished(&mut self, page: SettingsPage, result: Result<String, String>) {
        self.settings_finished_as(page, NoticeTone::Success, result);
    }

    /// Like `settings_finished`, for an action that can be done and still leave
    /// something to say about it. `done` is the tone of its success.
    fn settings_finished_as(
        &mut self,
        page: SettingsPage,
        done: NoticeTone,
        result: Result<String, String>,
    ) {
        self.set_settings_busy(false);
        match result {
            Ok(text) => {
                self.with_settings(|bridge| bridge.set_form_epoch(bridge.get_form_epoch() + 1));
                self.settings_notice(page, done, &text);
            }
            Err(text) => self.settings_notice(page, NoticeTone::Error, &text),
        }
    }

    fn open_settings_page(&mut self, page: SettingsPage) {
        self.preview_accent("");
        self.with_settings(|bridge| {
            bridge.set_page(page);
            bridge.set_notice_text("".into());
            bridge.set_renaming_id("".into());
        });
        match page {
            SettingsPage::Devices | SettingsPage::Leave => self.load_devices(),
            SettingsPage::Contacts => {
                self.cancel_contact_import();
                self.show_settings_books();
            }
            SettingsPage::Bookmarks => self.cancel_bookmark_import(),
            SettingsPage::Notes => self.cancel_notes_import(),
            SettingsPage::Tasks => {
                self.cancel_task_import();
                self.show_settings_task_lists();
            }
            SettingsPage::Data => self.cancel_account_import(),
            SettingsPage::Lock => {
                self.show_touch_id();
                self.show_lock_name();
            }
            SettingsPage::Server => self.show_server_trust(),
            _ => {}
        }
        if page == SettingsPage::Calendar {
            self.show_calendar_settings();
        }
    }

    fn show_touch_id(&self) {
        let on = match (&self.data_root, &self.account) {
            (Some(root), Some(account)) => touch_id::is_on(root, account),
            _ => false,
        };
        let available = self.vault.is_some() && touch_id::available();
        self.with_settings(|bridge| {
            bridge.set_touch_id_available(available);
            bridge.set_touch_id_on(on);
        });
    }

    fn show_server_trust(&self) {
        let address = self
            .account
            .as_ref()
            .map(|account| account.server.clone())
            .unwrap_or_default();
        self.with_settings(|bridge| bridge.set_server_address(address.into()));
        let Some(vault) = &self.vault else {
            return self.with_settings(|bridge| bridge.set_server_pinned(false));
        };
        let pinned = vault.certificate_pinned();
        let _ = slint::spawn_local(async move {
            let pinned = pinned.await.unwrap_or(false);
            with_controller(|c| c.with_settings(|bridge| bridge.set_server_pinned(pinned)));
        });
    }

    /// Only the saved pin goes: the running session keeps the certificate it
    /// connected with, and the next unlock uses the public roots.
    fn forget_pinned_certificate(&mut self) {
        let Some(vault) = &self.vault else {
            return;
        };
        let reply = vault.forget_certificate();
        let _ = slint::spawn_local(async move {
            let result = reply.await;
            with_controller(|c| {
                let page = SettingsPage::Server;
                let failed = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error.to_string()),
                    Err(_) => Some("The vault stopped before it could.".into()),
                };
                match failed {
                    None => c.settings_notice(
                        page,
                        NoticeTone::Success,
                        "Forgotten. It takes effect the next time Sealbook unlocks this account.",
                    ),
                    Some(error) => c.settings_notice(
                        page,
                        NoticeTone::Error,
                        &format!("Could not forget the certificate: {error}"),
                    ),
                }
                c.show_server_trust();
            });
        });
    }

    fn turn_on_touch_id(&mut self, password: Zeroizing<String>) {
        let page = SettingsPage::Lock;
        let (Some(root), Some(account)) = (self.data_root.clone(), self.account.clone()) else {
            return self.set_settings_busy(false);
        };
        let _ = slint::spawn_local(async move {
            let result =
                flows::run(move || async move { touch_id::turn_on(&root, &account, &password) })
                    .await
                    .unwrap_or(Err(touch_id::Error::Failed));
            with_controller(|c| {
                match result {
                    Ok(()) => c.settings_finished(page, Ok("Touch ID unlock is on.".into())),
                    Err(error) => match error.message() {
                        Some(message) => c.settings_finished(page, Err(message)),
                        // Cancelled by the person, so there is nothing to report.
                        None => c.set_settings_busy(false),
                    },
                }
                c.show_touch_id();
            });
        });
    }

    fn turn_off_touch_id(&mut self) {
        let page = SettingsPage::Lock;
        let (Some(root), Some(account)) = (&self.data_root, &self.account) else {
            return;
        };
        match touch_id::turn_off(root, account) {
            Ok(()) => self.settings_notice(page, NoticeTone::Success, "Touch ID unlock is off."),
            Err(error) => self.settings_notice(
                page,
                NoticeTone::Error,
                &format!("Could not turn off Touch ID unlock: {error}"),
            ),
        }
        self.show_touch_id();
    }

    /// Removes the saved password once the account's has changed. Returns what
    /// to tell the person, or `None` when Touch ID unlock was not on.
    pub(super) fn forget_touch_id_password(&self) -> Option<String> {
        let (root, account) = (self.data_root.as_ref()?, self.account.as_ref()?);
        if !touch_id::is_on(root, account) {
            return None;
        }
        Some(match touch_id::turn_off(root, account) {
            Ok(()) => "Touch ID unlock is now off. Turn it on again under Lock and unlock.".into(),
            Err(error) => format!("The old Touch ID unlock could not be removed: {error}"),
        })
    }

    pub(super) fn reset_settings(&mut self) {
        self.settings = SettingsState::default();
        self.with_settings(|bridge| {
            bridge.set_page(SettingsPage::Profile);
            bridge.set_modal(SettingsModal::None);
            bridge.set_busy(false);
            bridge.set_notice_text("".into());
            bridge.set_modal_error("".into());
            bridge.set_renaming_id("".into());
            bridge.set_devices(ModelRc::default());
            bridge.set_devices_loading(false);
            bridge.set_only_device(false);
            bridge.set_import_picked(false);
            bridge.set_task_import_picked(false);
            bridge.set_task_import_preview(ModelRc::default());
            bridge.set_contact_import_picked(false);
            bridge.set_bookmark_import_picked(false);
            bridge.set_notes_import_picked(false);
        });
    }

    pub(super) fn show_username(&self) {
        let name = self
            .account
            .as_ref()
            .map_or("demo", |account| account.username.as_str());
        self.with_settings(|bridge| bridge.set_username(name.into()));
        let chosen = self.account_settings().display_name;
        if let Some(ui) = self.ui.upgrade() {
            let initials = crate::display::initials(chosen.as_deref().unwrap_or(name));
            ui.set_account_initial(initials.into());
        }
    }

    /// Keeps the lock screen's copy of the name in step with the vault. A vault
    /// with no settings object is locked or not read yet, and says nothing about
    /// the name.
    pub(super) fn update_lock_name(&self) {
        let (Some(root), Some(account)) = (&self.data_root, &self.account) else {
            return;
        };
        let settings = self.account_settings();
        if settings.raw.is_empty() {
            return;
        }
        if let Err(error) = lock_name::update(root, account, settings.display_name.as_deref()) {
            toast(
                &self.ui,
                &format!("Could not update the name on the lock screen: {error}"),
                NoticeTone::Error,
            );
        }
    }

    fn show_lock_name(&self) {
        let on = match (&self.data_root, &self.account) {
            (Some(root), Some(account)) => lock_name::is_on(root, account),
            _ => false,
        };
        self.with_settings(|bridge| bridge.set_lock_name_on(on));
    }

    fn set_lock_name(&self, on: bool) {
        let page = SettingsPage::Lock;
        let (Some(root), Some(account)) = (&self.data_root, &self.account) else {
            return self.settings_notice(page, NoticeTone::Info, DEMO);
        };
        let name = self.account_settings().display_name;
        let result = if on {
            lock_name::turn_on(root, account, name.as_deref())
        } else {
            lock_name::turn_off(root, account)
        };
        match result {
            Ok(()) => self.with_settings(|bridge| bridge.set_notice_text("".into())),
            Err(error) => self.settings_notice(
                page,
                NoticeTone::Error,
                &format!("Could not change the lock screen: {error}"),
            ),
        }
        self.show_lock_name();
    }

    pub(super) fn account_settings(&self) -> CoreAccountSettings {
        match &self.source {
            Source::Live(vault) => vault.settings(),
            Source::Demo(_) => self
                .settings
                .demo_features
                .clone()
                .unwrap_or_else(|| settings_parse("")),
        }
    }

    /// The feature switches, the rail, the sidebar and the chosen name, which all
    /// follow the account.
    pub(super) fn show_features(&mut self) {
        let settings = self.account_settings();
        let rows: Vec<FeatureRow> = model::features(&settings)
            .into_iter()
            .map(|feature| FeatureRow {
                key: feature.key.into(),
                label: feature.label.into(),
                description: feature.description.into(),
                enabled: feature.enabled,
                locked: feature.locked,
            })
            .collect();
        let on = |key| settings.is_enabled(key);
        self.with_settings(|bridge| {
            bridge.set_features(ModelRc::new(VecModel::from(rows)));
            bridge.set_display_name(settings.display_name.clone().unwrap_or_default().into());
            bridge.set_show_contacts(on("contacts"));
            bridge.set_show_calendar(on("calendar"));
            bridge.set_show_notes(on("notes"));
            bridge.set_show_bookmarks(on("bookmarks"));
            bridge.set_show_drive(on("drive"));
            bridge.set_show_tasks(on("tasks"));
            bridge.set_show_chats(on("chats"));
        });
        let Some(ui) = self.ui.upgrade() else { return };
        // A screen that was just switched off hands over to the Overview.
        let routes = [
            ("contacts", Route::Contacts),
            ("calendar", Route::Calendar),
            ("notes", Route::Notes),
            ("bookmarks", Route::Bookmarks),
            ("drive", Route::Drive),
            ("tasks", Route::Tasks),
            ("chats", Route::Chats),
        ];
        let shell = ui.global::<ShellBridge>();
        let current = shell.get_route();
        if routes
            .iter()
            .any(|(key, route)| *route == current && !on(key))
        {
            shell.set_route(Route::Overview);
        }
        let bridge = ui.global::<SettingsBridge>();
        let gone = match bridge.get_page() {
            SettingsPage::Contacts => !on("contacts"),
            SettingsPage::Calendar => !on("calendar"),
            SettingsPage::Notes => !on("notes"),
            SettingsPage::Bookmarks => !on("bookmarks"),
            SettingsPage::Tasks => !on("tasks"),
            _ => false,
        };
        if gone {
            bridge.set_page(SettingsPage::Features);
        }
    }

    fn set_feature(&mut self, key: String, enabled: bool) {
        let label = model::feature_label(&key);
        let done = format!(
            "{label} {} for this account.",
            if enabled { "enabled" } else { "disabled" }
        );
        if self.vault.is_none() {
            let next = settings_with_feature(&self.account_settings(), &key, enabled);
            self.settings.demo_features = Some(next);
            self.show_features();
            return;
        }
        self.write(
            "save features",
            move |ctx| {
                let next = settings_with_feature(&ctx.model.settings(), &key, enabled);
                Ok(vec![ctx.editor.settings(&next.draft())?])
            },
            move |error| {
                with_controller(|c| match error {
                    Some(error) => {
                        c.settings_notice(SettingsPage::Features, NoticeTone::Error, &error)
                    }
                    None => c.settings_notice(SettingsPage::Features, NoticeTone::Success, &done),
                });
            },
        );
    }

    fn set_display_name(&mut self, typed: &str) {
        let name = normalize_display_name(typed);
        let done = match &name {
            Some(name) => format!("Sealbook will call you {name}."),
            None => "Name removed. Sealbook will use your username.".into(),
        };
        if self.vault.is_none() {
            let mut next = self.account_settings();
            next.display_name = name;
            self.settings.demo_features = Some(next);
            self.show_features();
            self.show_username();
            return self.name_saved(Ok(done));
        }
        self.set_settings_busy(true);
        self.write(
            "save your name",
            move |ctx| {
                let mut next = ctx.model.settings().draft();
                next.display_name = name;
                Ok(vec![ctx.editor.settings(&next)?])
            },
            move |error| {
                with_controller(|c| c.name_saved(error.map_or(Ok(done), Err)));
            },
        );
    }

    /// Leaves the username form beside the name as it was typed.
    fn name_saved(&self, result: Result<String, String>) {
        self.set_settings_busy(false);
        let (tone, text) = match result {
            Ok(text) => {
                self.with_settings(|bridge| bridge.set_name_epoch(bridge.get_name_epoch() + 1));
                (NoticeTone::Success, text)
            }
            Err(text) => (NoticeTone::Error, text),
        };
        self.settings_notice(SettingsPage::Profile, tone, &text);
    }

    /// The account the vault has saved, which a rename changes.
    fn refresh_account_entry(&mut self) {
        let (Some(root), Some(account)) = (&self.data_root, &self.account) else {
            return;
        };
        if let Some(saved) = store::read_accounts(root)
            .into_iter()
            .find(|entry| entry.account_id == account.account_id)
        {
            self.account = Some(saved);
        }
        self.show_username();
    }

    fn ask_username(&mut self, typed: &str) {
        let current = self
            .account
            .as_ref()
            .map(|account| account.username.clone())
            .unwrap_or_default();
        match model::new_username(typed, &current) {
            Ok(name) => self.ask_to_confirm(Confirming::Username(name)),
            Err(message) => {
                self.settings_notice(SettingsPage::Profile, NoticeTone::Error, &message);
            }
        }
    }

    fn change_username(&mut self, vault: &VaultHandle, name: String, password: Zeroizing<String>) {
        let reply = vault.key_change(KeyChange::ChangeUsername {
            new: name.clone(),
            password,
        });
        when_replied(reply, move |c, result| {
            c.refresh_account_entry();
            if let Err(error) = result {
                return c.modal_failed(&describe(&error));
            }
            c.confirmed();
            c.settings_finished(
                SettingsPage::Profile,
                Ok(format!("Username changed to \"{name}\".")),
            );
        });
    }

    fn ask_password(&mut self, new: Zeroizing<String>, repeated: &str) {
        let username = self
            .account
            .as_ref()
            .map(|account| account.username.clone())
            .unwrap_or_default();
        match model::password_problem(&new, repeated, &username) {
            Some(problem) => {
                self.settings_notice(SettingsPage::Password, NoticeTone::Error, &problem);
            }
            None => self.ask_to_confirm(Confirming::Password(new)),
        }
    }

    fn change_password(
        &mut self,
        vault: &VaultHandle,
        current: Zeroizing<String>,
        new: Zeroizing<String>,
    ) {
        let reply = vault.key_change(KeyChange::ChangePassword { current, new });
        when_replied(reply, |c, result| {
            if let Err(error) = result {
                return c.modal_failed(&describe(&error));
            }
            c.confirmed();
            let mut tone = NoticeTone::Success;
            let mut text =
                "Password updated. Your other devices sign in with the new one.".to_string();
            if let Some(note) = c.forget_touch_id_password() {
                text = format!("{text} {note}");
                tone = NoticeTone::Warning;
            }
            c.settings_finished_as(SettingsPage::Password, tone, Ok(text));
        });
    }

    fn device_list(&self) -> Vec<CoreDeviceEntry> {
        let (Some(roster), Source::Live(vault)) = (&self.settings.roster, &self.source) else {
            return Vec::new();
        };
        device_entries(&roster.devices, &label_objects(vault), roster.current)
    }

    pub(super) fn show_devices(&self) {
        let rows: Vec<DeviceRow> = match &self.source {
            Source::Live(_) => self
                .device_list()
                .into_iter()
                .map(|device| DeviceRow {
                    id: device.device_id.to_string().into(),
                    name: device.name.into(),
                    detail: device.detail.into(),
                    current: device.is_current,
                })
                .collect(),
            Source::Demo(_) => [
                ("1", "Quiet Heron", "Desktop · macOS", true),
                ("2", "Amber Fox", "Web · Firefox on Linux", false),
                ("3", "Mossy Lark", "Android · Pixel 9", false),
            ]
            .into_iter()
            .map(|(id, name, detail, current)| DeviceRow {
                id: id.into(),
                name: name.into(),
                detail: detail.into(),
                current,
            })
            .collect(),
        };
        // An unloaded list claims nothing about other devices.
        let only = rows.len() == 1;
        self.with_settings(|bridge| {
            bridge.set_only_device(only);
            bridge.set_devices(ModelRc::new(VecModel::from(rows)));
        });
    }

    pub(super) fn load_devices(&mut self) {
        self.show_devices();
        let Some(vault) = &self.vault else { return };
        let reply = vault.devices();
        self.with_settings(|bridge| bridge.set_devices_loading(true));
        when_replied(reply, |c, result| {
            c.with_settings(|bridge| bridge.set_devices_loading(false));
            match result {
                Ok(roster) => {
                    c.settings.roster = Some(roster);
                    c.show_devices();
                }
                Err(error) => {
                    c.settings_notice(SettingsPage::Devices, NoticeTone::Error, &describe(&error))
                }
            }
        });
    }

    fn rename_device(&mut self, id: String, name: String) {
        let Ok(device) = Uuid::parse_str(&id) else {
            return self.settings_notice(SettingsPage::Devices, NoticeTone::Info, DEMO);
        };
        self.with_settings(|bridge| bridge.set_renaming_id("".into()));
        self.write(
            "rename device",
            move |ctx| {
                let label = device_label_rename(&label_objects(ctx.model), device, &name)?;
                Ok(vec![ctx.editor.put(
                    &label.object_id,
                    DEVICE_LABEL_CONTENT_TYPE,
                    label.payload,
                )])
            },
            |error| {
                with_controller(|c| match error {
                    Some(error) => {
                        c.settings_notice(SettingsPage::Devices, NoticeTone::Error, &error)
                    }
                    None => c.show_devices(),
                });
            },
        );
    }

    fn open_settings_modal(&self, modal: SettingsModal) {
        self.with_settings(|bridge| {
            bridge.set_modal_error("".into());
            bridge.set_notice_text("".into());
            bridge.set_modal(modal);
        });
    }

    fn ask_revoke(&mut self, id: String) {
        let devices = self.device_list();
        let targets: Vec<&CoreDeviceEntry> = devices
            .iter()
            .filter(|device| !device.is_current)
            .filter(|device| id.is_empty() || device.device_id.to_string() == id)
            .collect();
        if targets.is_empty() {
            return self.settings_notice(SettingsPage::Devices, NoticeTone::Info, DEMO);
        }
        let (title, body) = model::revoke_prompt(&targets);
        self.settings.revoking = targets.iter().map(|device| device.device_id).collect();
        self.with_settings(|bridge| {
            bridge.set_revoke_title(title.into());
            bridge.set_revoke_body(body.into());
        });
        self.open_settings_modal(SettingsModal::Revoke);
    }

    pub(super) fn close_settings_modal(&mut self) {
        if !self.settings_busy() {
            self.confirmed();
        }
    }

    fn modal_failed(&self, message: &str) {
        self.set_settings_busy(false);
        self.with_settings(|bridge| bridge.set_modal_error(message.into()));
    }

    /// Asks for the password before `what`, or says why there is nothing to do.
    pub(super) fn ask_to_confirm(&mut self, what: Confirming) {
        if self.settings_busy() {
            return;
        }
        if self.vault.is_none() {
            return self.settings_notice(what.page(), NoticeTone::Info, DEMO);
        }
        let (title, body, action) = what.prompt();
        self.with_settings(|bridge| {
            bridge.set_confirm_title(title.into());
            bridge.set_confirm_body(body.into());
            bridge.set_confirm_action(action.into());
        });
        self.settings.confirming = Some(what);
        self.open_settings_modal(SettingsModal::Confirm);
    }

    /// Answers the prompt. It stays up, with the reason, until the password is right.
    fn confirm(&mut self, password: Zeroizing<String>) {
        if password.is_empty() || self.settings_busy() {
            return;
        }
        let (Some(vault), Some(what)) = (self.vault.clone(), self.settings.confirming.clone())
        else {
            return;
        };
        self.set_settings_busy(true);
        self.with_settings(|bridge| bridge.set_modal_error("".into()));
        match what {
            Confirming::Username(name) => self.change_username(&vault, name, password),
            Confirming::Password(new) => self.change_password(&vault, password, new),
            what => {
                let check = vault.check_password(hand_over(password.clone()));
                let _ = slint::spawn_local(async move {
                    let right = check.await.unwrap_or(false);
                    with_controller(|c| {
                        // Locking in the meantime withdrew the question.
                        if c.settings.confirming.is_none() {
                            return;
                        }
                        if !right {
                            return c.modal_failed("Wrong password.");
                        }
                        c.confirmed();
                        c.go_ahead(what, password);
                    });
                });
            }
        }
    }

    fn confirmed(&mut self) {
        self.settings.confirming = None;
        self.with_settings(|bridge| bridge.set_modal(SettingsModal::None));
    }

    /// Does what only needed the password checked on this device: writing
    /// decrypted data to a file, or keeping the password for a fingerprint.
    fn go_ahead(&mut self, what: Confirming, password: Zeroizing<String>) {
        let page = what.page();
        let document = match what {
            Confirming::TouchId => return self.turn_on_touch_id(password),
            Confirming::AccountExport => return self.export_account(),
            Confirming::CalendarExport => {
                self.set_settings_busy(false);
                return self.save_calendar_export();
            }
            Confirming::ContactExport(format) => self.contacts_document(format),
            Confirming::NotesExport { json } => self.notes_document(json),
            Confirming::BookmarkExport { html } => self.bookmarks_document(html),
            Confirming::TaskExport => self.tasks_document(),
            Confirming::Username(_) | Confirming::Password(_) => return,
        };
        match document {
            Ok(document) => {
                let session = self.session();
                let _ = slint::spawn_local(async move {
                    save_document(&session, page, document).await;
                });
            }
            Err(message) => {
                self.set_settings_busy(false);
                self.settings_notice(page, NoticeTone::Info, &message);
            }
        }
    }

    /// Rotates the key, revoking `revoke`. The vault signs in with the password
    /// first, which also stops this being one click on a session someone else
    /// is sitting at.
    fn rotate_with_password(
        &mut self,
        password: Zeroizing<String>,
        revoke: Vec<Uuid>,
        done: impl FnOnce(&mut Controller, KeyChanged) + 'static,
    ) {
        if password.is_empty() || self.settings_busy() {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return self.modal_failed(DEMO);
        };
        let change = self.confirmed_rotation(password, revoke);
        self.set_settings_busy(true);
        self.with_settings(|bridge| bridge.set_modal_error("".into()));
        when_replied(vault.key_change(change), |c, result| match result {
            Ok(changed) => {
                c.finish_phrase();
                c.set_settings_busy(false);
                c.close_settings_modal();
                done(c, changed);
            }
            Err(error) => {
                if !c.rotation_refused(&error) {
                    c.modal_failed(&describe(&error));
                }
            }
        });
    }

    fn revoke(&mut self, password: Zeroizing<String>) {
        let revoke = self.settings.revoking.clone();
        self.rotate_with_password(password, revoke, |c, _| {
            c.settings_notice(
                SettingsPage::Devices,
                NoticeTone::Success,
                "Access revoked and the vault key rotated. Your previous recovery phrase no longer works.",
            );
            c.forget_revoked_labels();
        });
    }

    /// Reloads the roster, then drops the labels of devices no longer on it.
    fn forget_revoked_labels(&mut self) {
        let Some(vault) = &self.vault else { return };
        when_replied(vault.devices(), |c, result| {
            let Ok(roster) = result else { return };
            let devices: HashSet<Uuid> = roster.devices.iter().copied().collect();
            c.settings.roster = Some(roster);
            c.write(
                "remove old device names",
                move |ctx| {
                    let devices: Vec<Uuid> = devices.into_iter().collect();
                    Ok(stale_device_labels(&devices, &label_objects(ctx.model))
                        .iter()
                        .map(|id| ctx.editor.delete(id, DEVICE_LABEL_CONTENT_TYPE))
                        .collect())
                },
                |_| with_controller(|c| c.show_devices()),
            );
            c.show_devices();
        });
    }

    fn generate_phrase(&mut self, password: Zeroizing<String>) {
        self.rotate_with_password(password, Vec::new(), |c, _| {
            c.settings_notice(
                SettingsPage::Recovery,
                NoticeTone::Success,
                "New recovery phrase generated and the vault key rotated. Your previous words no longer work.",
            );
        });
    }

    fn delete_account(&mut self, typed: String, password: Zeroizing<String>) {
        let matches = self
            .account
            .as_ref()
            .is_some_and(|account| account.username == typed.trim());
        if self.vault.is_none() {
            return self.modal_failed(DEMO);
        }
        if !matches {
            return self.modal_failed("Type your username exactly to confirm.");
        }
        if password.is_empty() || self.settings_busy() {
            return;
        }
        let Some(vault) = &self.vault else { return };
        let reply = vault.delete_account(hand_over(password));
        self.set_settings_busy(true);
        let _ = slint::spawn_local(async move {
            let result = reply.await.unwrap_or(Err(VaultError::Gone));
            let Some(shared) = CURRENT.with(|slot| slot.borrow().clone()) else {
                return;
            };
            match result {
                Ok(()) => {
                    {
                        let mut controller = shared.borrow_mut();
                        controller.set_settings_busy(false);
                        controller.close_settings_modal();
                    }
                    // The server has nothing left, so the saved copy goes too.
                    sign_out(&shared);
                }
                Err(error) => shared.borrow().modal_failed(&describe(&error)),
            }
        });
    }

    fn export_account(&mut self) {
        let page = SettingsPage::Data;
        let Some(vault) = self.vault.clone() else {
            return self.set_settings_busy(false);
        };
        let session = self.session();
        let _ = slint::spawn_local(async move {
            match vault
                .export_account()
                .await
                .unwrap_or(Err(VaultError::Gone))
            {
                Ok(export) => {
                    let now = jiff::Timestamp::now().to_string();
                    let objects: Vec<_> = export
                        .vault
                        .objects
                        .iter()
                        .map(|object| sealbook_core::CoreExportObject {
                            id: object.id.to_string(),
                            content_type: object.content_type.clone(),
                            payload: object.payload.clone(),
                        })
                        .collect();
                    let unreadable = u32::try_from(export.vault.unreadable).unwrap_or(u32::MAX);
                    let mut done = format!("Exported {}", counted(objects.len(), "item"));
                    if unreadable > 0 {
                        done.push_str(&format!(
                            ". {unreadable} could not be opened on this device and are not in the file"
                        ));
                    }
                    save_document(
                        &session,
                        page,
                        Document {
                            name: account_export_filename(&export.account.username, &now[..10]),
                            text: account_export_write(&export.account, &objects, unreadable, &now),
                            done,
                            tone: done_tone(unreadable > 0),
                        },
                    )
                    .await;
                }
                Err(error) => {
                    with_controller(|c| c.settings_finished(page, Err(describe(&error))));
                }
            }
        });
    }

    fn pick_account_file(&mut self) {
        pick_text(
            "Sealbook account export",
            &["json"],
            MAX_ACCOUNT_BYTES,
            SettingsPage::Data,
            |c, name, text| c.load_account_file(&name, &text),
        );
    }

    /// Parsed on pick, so a file that cannot be restored says so before anything is written.
    fn load_account_file(&mut self, name: &str, text: &str) {
        match account_export_parse(text) {
            Ok(import) => {
                let username = self
                    .account
                    .as_ref()
                    .map(|account| account.username.clone())
                    .unwrap_or_default();
                let (summary, warning) = model::import_review(&import, &username);
                self.settings.import = Some(import);
                self.with_settings(|bridge| {
                    bridge.set_notice_text("".into());
                    bridge.set_import_name(name.into());
                    bridge.set_import_summary(summary.into());
                    bridge.set_import_warning(warning.into());
                    bridge.set_import_overwrite(false);
                    bridge.set_import_picked(true);
                });
            }
            Err(error) => {
                self.cancel_account_import();
                self.settings_notice(
                    SettingsPage::Data,
                    NoticeTone::Error,
                    &format!("That file cannot be imported: {error}"),
                );
            }
        }
    }

    fn cancel_account_import(&mut self) {
        self.settings.import = None;
        self.with_settings(|bridge| {
            bridge.set_import_picked(false);
            bridge.set_import_overwrite(false);
        });
    }

    fn run_account_import(&mut self) {
        let page = SettingsPage::Data;
        if self.settings_busy() {
            return;
        }
        let Some(import) = &self.settings.import else {
            return;
        };
        let objects = match model::exported_objects(import) {
            Ok(objects) => objects,
            Err(message) => return self.settings_notice(page, NoticeTone::Error, &message),
        };
        let Some(vault) = &self.vault else {
            return self.settings_notice(page, NoticeTone::Info, DEMO);
        };
        let overwrite = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<SettingsBridge>().get_import_overwrite());
        let reply = vault.import_account(objects, overwrite);
        self.set_settings_busy(true);
        when_replied(reply, move |c, result| {
            if result.is_ok() {
                c.cancel_account_import();
            }
            c.settings_finished(
                page,
                result
                    .map(|outcome| {
                        let mut text =
                            format!("Imported {}.", counted(outcome.imported, "item"));
                        if outcome.skipped > 0 {
                            text.push_str(&format!(
                                " {} already in this vault left alone; tick \"Replace\" to restore those too.",
                                outcome.skipped
                            ));
                        }
                        text
                    })
                    .map_err(|error| format!("Import failed: {}", describe(&error))),
            );
        });
    }

    /// The books offered for contact import and export: those not archived or in the trash.
    pub(super) fn show_settings_books(&mut self) {
        let books: Vec<(String, String)> = match &self.source {
            Source::Demo(data) => data
                .books
                .iter()
                .filter(|book| !book.archived)
                .map(|book| (book.id.clone(), book.name.clone()))
                .collect(),
            Source::Live(vault) => {
                let hidden = trash::hidden(vault);
                vault
                    .address_books()
                    .filter(|book| !book.archived && !hidden.contains(&book.id))
                    .map(|book| (book.id.clone(), book.name.clone()))
                    .collect()
            }
        };
        let known = |id: &String| books.iter().any(|(book, _)| book == id);
        self.settings.import_book = self.settings.import_book.take().filter(known);
        self.settings.export_book = self.settings.export_book.take().filter(known);
        let name_of = |id: &str| {
            books.iter().find(|(book, _)| book == id).map_or_else(
                || "Default address book".to_string(),
                |(_, name)| name.clone(),
            )
        };
        let new_book = "New address book\u{2026}".to_string();
        let making = self.settings.import_new_book;
        let import_label = if making {
            new_book.clone()
        } else {
            name_of(
                &self
                    .settings
                    .import_book
                    .clone()
                    .unwrap_or_else(default_address_book_id),
            )
        };
        let export_label = self
            .settings
            .export_book
            .as_deref()
            .map_or_else(|| "All address books".to_string(), name_of);
        let names: Vec<String> = books.iter().map(|(_, name)| name.clone()).collect();
        self.settings.book_ids = books.into_iter().map(|(id, _)| id).collect();
        self.with_settings(|bridge| {
            bridge.set_import_books(plain(
                names.iter().cloned().chain(std::iter::once(new_book)),
            ));
            bridge.set_import_book_new(making);
            bridge.set_export_books(plain(
                std::iter::once("All address books".to_string()).chain(names),
            ));
            bridge.set_import_book_label(import_label.into());
            bridge.set_export_book_label(export_label.into());
        });
    }

    /// The index past the last book is a new one.
    fn choose_import_book(&mut self, index: i32) {
        let chosen = usize::try_from(index).ok();
        self.settings.import_new_book = chosen == Some(self.settings.book_ids.len());
        self.settings.import_book = chosen.and_then(|i| self.settings.book_ids.get(i).cloned());
        self.show_settings_books();
    }

    /// Index 0 is every book.
    fn choose_export_book(&mut self, index: i32) {
        self.settings.export_book = usize::try_from(index)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| self.settings.book_ids.get(i).cloned());
        self.show_settings_books();
    }

    fn pick_contact_import(&mut self) {
        pick_text(
            "Contacts",
            &["vcf", "csv", "json"],
            MAX_CONTACT_BYTES,
            SettingsPage::Contacts,
            |c, name, text| c.review_contact_import(&name, &text),
        );
    }

    /// Shows what a picked file holds before anything is written.
    fn review_contact_import(&mut self, name: &str, text: &str) {
        let page = SettingsPage::Contacts;
        let book = default_address_book_id();
        let file = match model::read_contacts(name, text, &book) {
            Ok(file) => file,
            Err(message) => return self.settings_notice(page, NoticeTone::Error, &message),
        };
        let mut summary = format!("{} in {name}.", counted(file.contacts.len(), "contact"));
        if !file.skipped.is_empty() {
            summary.push_str(&format!(" {} could not be read.", file.skipped.len()));
        }
        let preview = preview_rows(
            file.contacts.iter().map(|draft| draft.name.as_str()),
            file.contacts.len(),
        );
        self.settings.contact_import = Some(file);
        self.with_settings(|bridge| {
            bridge.set_notice_text("".into());
            bridge.set_contact_import_summary(summary.into());
            bridge.set_contact_import_preview(ModelRc::new(VecModel::from(preview)));
            bridge.set_contact_import_picked(true);
        });
    }

    fn cancel_contact_import(&mut self) {
        self.settings.contact_import = None;
        self.with_settings(|bridge| {
            bridge.set_contact_import_picked(false);
            bridge.set_contact_import_preview(ModelRc::default());
        });
    }

    /// One vault edit, so a failure leaves nothing behind. The book is the one
    /// chosen now, so it can still be changed after the file is read.
    fn run_contact_import(&mut self, new_name: &str) {
        let page = SettingsPage::Contacts;
        if self.settings_busy() {
            return;
        }
        let new_name = new_name.trim().to_string();
        if self.settings.import_new_book {
            if let Err(message) = books::validate_name(&new_name) {
                return self.settings_notice(page, NoticeTone::Error, message);
            }
        }
        let Some(file) = self.settings.contact_import.take() else {
            return;
        };
        let making = self.settings.import_new_book;
        let book = if making {
            new_id()
        } else {
            self.settings
                .import_book
                .clone()
                .unwrap_or_else(default_address_book_id)
        };
        let (mut drafts, held) = match (&self.source, making) {
            (Source::Live(vault), false) => {
                let hidden = trash::hidden(vault);
                model::without_held(
                    file.contacts,
                    vault.contacts().filter(|card| !hidden.contains(&card.id)),
                    &book,
                )
            }
            _ => (file.contacts, 0),
        };
        let mut done = format!("Imported {}.", counted(drafts.len(), "contact"));
        if held > 0 {
            done.push_str(&format!(" {held} already in the address book left out."));
        }
        if !file.skipped.is_empty() {
            done.push_str(&format!(" {} could not be read.", file.skipped.len()));
        }
        let tone = done_tone(!file.skipped.is_empty());
        for draft in &mut drafts {
            draft.address_book_id.clone_from(&book);
        }
        self.cancel_contact_import();
        if drafts.is_empty() {
            return self.settings_notice(
                page,
                NoticeTone::Info,
                &format!("Nothing to import: all {held} are already in the address book."),
            );
        }
        self.set_settings_busy(true);
        self.write(
            "import contacts",
            move |ctx| {
                let mut writes = Vec::new();
                if making {
                    let draft = books::draft(None, None, &new_name, false);
                    writes.push(ctx.editor.address_book(&book, &draft)?);
                }
                for draft in &drafts {
                    writes.push(ctx.editor.contact(&new_id(), draft)?);
                }
                Ok(writes)
            },
            move |error| {
                with_controller(|c| {
                    c.settings_finished_as(page, tone, error.map_or(Ok(done), Err));
                });
            },
        );
    }

    fn contacts_document(&self, format: model::ContactFormat) -> Result<Document, String> {
        let Source::Live(vault) = &self.source else {
            return Err(DEMO.into());
        };
        let hidden = trash::hidden(vault);
        let books: Vec<_> = vault.address_books().cloned().collect();
        let now = jiff::Timestamp::now().to_string();
        let (text, written) = model::contacts_export(
            vault.contacts().filter(|card| !hidden.contains(&card.id)),
            &books,
            self.settings.export_book.as_deref(),
            format,
            &now,
        );
        if written == 0 {
            return Err("There are no contacts to export.".into());
        }
        Ok(Document {
            name: format.file_name(&today()),
            text,
            done: format!("Exported {}", counted(written, "contact")),
            tone: NoticeTone::Success,
        })
    }

    fn pick_bookmark_import(&mut self) {
        pick_text(
            "Bookmarks",
            &["json", "html", "htm"],
            MAX_BOOKMARK_BYTES,
            SettingsPage::Bookmarks,
            |c, _, text| c.review_bookmark_import(&text),
        );
    }

    /// Shows what a picked file holds before anything is written.
    fn review_bookmark_import(&mut self, text: &str) {
        let page = SettingsPage::Bookmarks;
        let import = match bookmark_import(text) {
            Ok(import) if !import.bookmarks.is_empty() => import,
            Ok(_) => {
                return self.settings_notice(
                    page,
                    NoticeTone::Error,
                    "No bookmarks could be read from that file.",
                )
            }
            Err(error) => return self.settings_notice(page, NoticeTone::Error, &error.to_string()),
        };
        let folders: HashSet<&[String]> = import
            .bookmarks
            .iter()
            .filter(|found| !found.folder.is_empty())
            .map(|found| found.folder.as_slice())
            .collect();
        let mut summary = counted(import.bookmarks.len(), "bookmark");
        if !folders.is_empty() {
            summary.push_str(&format!(" in {}", counted(folders.len(), "folder")));
        }
        summary.push('.');
        if import.skipped > 0 {
            summary.push_str(&format!(" {} could not be read.", import.skipped));
        }
        let has_folders = !folders.is_empty();
        self.settings.bookmark_import = Some(import);
        self.settings.bookmark_folders = model::FolderHandling::default();
        self.settings.bookmark_target = Some(default_bookmark_collection_id());
        self.settings.bookmark_new_name.clear();
        self.show_bookmark_import_choices(has_folders);
        self.with_settings(|bridge| {
            bridge.set_notice_text("".into());
            bridge.set_bookmark_import_summary(summary.into());
            bridge.set_bookmark_import_picked(true);
        });
    }

    /// The pickers of a bookmark import: what becomes of the folders and where the bookmarks go.
    fn show_bookmark_import_choices(&mut self, has_folders: bool) {
        let targets = self.bookmark_targets();
        let state = &mut self.settings;
        let known = |id: &String| targets.iter().any(|target| target.id == *id);
        state.bookmark_target = state.bookmark_target.take().filter(known);
        let new_collection = "New collection\u{2026}".to_string();
        let label = state
            .bookmark_target
            .as_ref()
            .and_then(|id| targets.iter().find(|target| target.id == *id))
            .map_or_else(|| new_collection.clone(), |target| target.name.clone());
        let making = state.bookmark_target.is_none();
        let names = targets.iter().map(|target| {
            format!(
                "{}{}",
                "    ".repeat(usize::try_from(target.depth).unwrap_or(0)),
                target.name
            )
        });
        let menu = plain(names.chain(std::iter::once(new_collection)));
        state.bookmark_target_ids = targets.into_iter().map(|target| target.id).collect();
        let folders = state.bookmark_folders;
        self.with_settings(|bridge| {
            bridge.set_bookmark_import_has_folders(has_folders);
            bridge.set_bookmark_import_folder_choices(plain(
                model::FolderHandling::ALL
                    .iter()
                    .map(|choice| choice.label().to_string()),
            ));
            bridge.set_bookmark_import_folder_label(folders.label().into());
            bridge.set_bookmark_import_targets(menu);
            bridge.set_bookmark_import_target_label(label.trim_start().into());
            bridge.set_bookmark_import_new(making);
        });
        self.show_bookmark_import_preview();
    }

    fn show_bookmark_import_preview(&self) {
        let Some(import) = &self.settings.bookmark_import else {
            return;
        };
        let collections: Vec<_> = match &self.source {
            Source::Demo(data) => data.bookmark_collections.clone(),
            Source::Live(vault) => vault.bookmark_collections().cloned().collect(),
        };
        let options = CoreBookmarkImportOptions {
            depth: self.settings.bookmark_folders.depth(),
            ..Default::default()
        };
        let found = model::bookmark_destinations(
            import,
            &collections,
            self.settings.bookmark_target.as_deref(),
            &self.settings.bookmark_new_name,
            &options,
        );
        let mut rows: Vec<ImportFolderRow> = found
            .iter()
            .take(MAX_PREVIEW_FOLDERS)
            .map(|folder| ImportFolderRow {
                name: folder.name.as_str().into(),
                // A collection that only holds others has no count to show.
                detail: if folder.count > 0 {
                    counted(folder.count, "bookmark").into()
                } else {
                    SharedString::new()
                },
                depth: i32::try_from(folder.depth).unwrap_or(0),
                fresh: folder.new,
            })
            .collect();
        if found.len() > rows.len() {
            rows.push(ImportFolderRow {
                name: format!("and {} more collections", found.len() - rows.len()).into(),
                ..Default::default()
            });
        }
        self.with_settings(|bridge| {
            bridge.set_bookmark_import_preview(ModelRc::new(VecModel::from(rows)));
        });
    }

    fn name_bookmark_import(&mut self, name: &str) {
        self.settings.bookmark_new_name = name.to_string();
        self.show_bookmark_import_preview();
    }

    fn choose_bookmark_import_folders(&mut self, index: i32) {
        let Some(import) = &self.settings.bookmark_import else {
            return;
        };
        let has_folders = import
            .bookmarks
            .iter()
            .any(|found| !found.folder.is_empty());
        if let Some(choice) = usize::try_from(index)
            .ok()
            .and_then(|at| model::FolderHandling::ALL.get(at))
        {
            self.settings.bookmark_folders = *choice;
        }
        self.show_bookmark_import_choices(has_folders);
    }

    /// The index past the last collection is a new one.
    fn choose_bookmark_import_target(&mut self, index: i32) {
        let Some(import) = &self.settings.bookmark_import else {
            return;
        };
        let has_folders = import
            .bookmarks
            .iter()
            .any(|found| !found.folder.is_empty());
        self.settings.bookmark_target = usize::try_from(index)
            .ok()
            .and_then(|at| self.settings.bookmark_target_ids.get(at).cloned());
        self.show_bookmark_import_choices(has_folders);
    }

    fn cancel_bookmark_import(&mut self) {
        self.settings.bookmark_import = None;
        self.with_settings(|bridge| {
            bridge.set_bookmark_import_picked(false);
            bridge.set_bookmark_import_preview(ModelRc::default());
        });
    }

    fn run_bookmark_import(&mut self, new_name: &str) {
        let page = SettingsPage::Bookmarks;
        if self.settings_busy() {
            return;
        }
        let new_name = new_name.trim().to_string();
        if self.settings.bookmark_target.is_none() && new_name.is_empty() {
            return self.settings_notice(page, NoticeTone::Error, "Name the new collection.");
        }
        let Some(import) = self.settings.bookmark_import.take() else {
            return;
        };
        let target = self.settings.bookmark_target.clone();
        let depth = self.settings.bookmark_folders.depth();
        let mut done = format!("Imported {}.", counted(import.bookmarks.len(), "bookmark"));
        if import.skipped > 0 {
            done.push_str(&format!(" {} could not be read.", import.skipped));
        }
        let tone = done_tone(import.skipped > 0);
        self.cancel_bookmark_import();
        self.set_settings_busy(true);
        self.write(
            "import bookmarks",
            move |ctx| {
                let collections: Vec<_> = ctx.model.bookmark_collections().cloned().collect();
                let options = CoreBookmarkImportOptions {
                    depth,
                    ..Default::default()
                };
                let mut writes = Vec::new();
                let target = match target {
                    Some(id) => id,
                    None => {
                        let id = new_id();
                        let draft = CoreBookmarkCollectionDraft {
                            name: new_name,
                            ..Default::default()
                        };
                        writes.push(ctx.editor.bookmark_collection(&id, &draft)?);
                        id
                    }
                };
                let plan = bookmark_import_plan(&import, &collections, Some(&target), &options);
                for made in &plan.collections {
                    writes.push(ctx.editor.bookmark_collection(&made.id, &made.draft)?);
                }
                for draft in &plan.bookmarks {
                    writes.push(ctx.editor.bookmark(&new_id(), draft)?);
                }
                Ok(writes)
            },
            move |error| {
                with_controller(|c| {
                    c.settings_finished_as(page, tone, error.map_or(Ok(done), Err));
                });
            },
        );
    }

    fn bookmarks_document(&self, html: bool) -> Result<Document, String> {
        let Source::Live(vault) = &self.source else {
            return Err(DEMO.into());
        };
        let hidden = trash::hidden(vault);
        let bookmarks: Vec<_> = vault
            .bookmarks()
            .filter(|bookmark| !hidden.contains(&bookmark.id))
            .cloned()
            .collect();
        let collections: Vec<_> = vault
            .bookmark_collections()
            .filter(|collection| !hidden.contains(&collection.id))
            .cloned()
            .collect();
        if bookmarks.is_empty() {
            return Err("There are no bookmarks to export.".into());
        }
        let (extension, text) = if html {
            ("html", bookmark_export_html(&bookmarks, &collections))
        } else {
            let now = jiff::Timestamp::now().to_string();
            ("json", bookmark_export(&bookmarks, &collections, &now))
        };
        Ok(Document {
            name: format!("sealbook-bookmarks-{}.{extension}", today()),
            text,
            done: format!("Exported {}", counted(bookmarks.len(), "bookmark")),
            tone: NoticeTone::Success,
        })
    }

    fn pick_notes_import(&mut self) {
        pick_text(
            "Notes",
            &["md", "markdown", "txt", "json"],
            MAX_NOTES_BYTES,
            SettingsPage::Notes,
            |c, name, text| c.review_notes_import(&name, &text),
        );
    }

    fn pick_notes_folder(&mut self) {
        let _ = slint::spawn_local(async move {
            let Some(dir) = rfd::AsyncFileDialog::new()
                .set_title("Import a folder of notes")
                .pick_folder()
                .await
            else {
                return;
            };
            let path = dir.path().to_path_buf();
            let name = dir.file_name();
            let read = images::off_thread(move || read_notes_folder(&path))
                .await
                .unwrap_or_else(|| Err(format!("Could not read \"{name}\".")));
            with_controller(|controller| match read {
                Ok(pending) => controller.review_notes_folder(&name, pending),
                Err(message) => {
                    controller.settings_notice(SettingsPage::Notes, NoticeTone::Error, &message);
                }
            });
        });
    }

    /// Shows what a picked file holds before anything is written.
    fn review_notes_import(&mut self, name: &str, text: &str) {
        let page = SettingsPage::Notes;
        let (open_notebook, _) = self.note_import_target();
        let file = match notes_import(name, text, &open_notebook) {
            Ok(file) => file,
            Err(error) => return self.settings_notice(page, NoticeTone::Error, &error.to_string()),
        };
        if file.notes.is_empty() {
            let message = if file.skipped.is_empty() {
                "No notes could be read from that file. Expected a Markdown or JSON file."
            } else {
                "Every note in that file was too large to store."
            };
            return self.settings_notice(page, NoticeTone::Error, message);
        }
        let pending = PendingNotes {
            notes: file
                .notes
                .into_iter()
                .map(|note| (PathBuf::new(), note))
                .collect(),
            too_large: file.skipped.len(),
            ..PendingNotes::default()
        };
        let summary = format!("{} in {name}.", counted(pending.notes.len(), "note"));
        self.show_notes_review(pending, summary);
    }

    /// Shows what a picked folder holds before anything is written.
    fn review_notes_folder(&mut self, name: &str, pending: PendingNotes) {
        if pending.notes.is_empty() {
            let left_out = pending.left_out();
            let message = if left_out.is_empty() {
                "No notes were found in that folder. Expected Markdown or text files.".to_string()
            } else {
                format!("No notes could be read from that folder.{left_out}")
            };
            return self.settings_notice(SettingsPage::Notes, NoticeTone::Error, &message);
        }
        let notes = counted(pending.notes.len(), "note");
        let summary = match pending.folders().len() {
            0 => format!("{notes} in {name}."),
            folders => format!(
                "{notes} in {name}. Its {} become notebooks inside the one you choose.",
                counted(folders, "folder")
            ),
        };
        self.show_notes_review(pending, summary);
    }

    fn show_notes_review(&mut self, pending: PendingNotes, mut summary: String) {
        summary.push_str(&pending.left_out());
        let labels: Vec<String> = pending
            .notes
            .iter()
            .take(3)
            .map(|(folder, note)| folder.join(&note.title).to_string_lossy().into_owned())
            .collect();
        let preview = preview_rows(labels.iter().map(String::as_str), pending.notes.len());
        self.settings.notes_import = Some(pending);
        self.settings.note_target = Some(self.note_import_target().0);
        self.show_notes_import_choices();
        self.with_settings(|bridge| {
            bridge.set_notice_text("".into());
            bridge.set_notes_import_summary(summary.into());
            bridge.set_notes_import_preview(ModelRc::new(VecModel::from(preview)));
            bridge.set_notes_import_picked(true);
        });
    }

    fn show_notes_import_choices(&mut self) {
        let targets = self.note_import_targets();
        let state = &mut self.settings;
        let known = |id: &String| targets.iter().any(|(target, _)| target == id);
        state.note_target = state.note_target.take().filter(known);
        let new_notebook = "New notebook\u{2026}".to_string();
        let label = state
            .note_target
            .as_ref()
            .and_then(|id| targets.iter().find(|(target, _)| target == id))
            .map_or_else(|| new_notebook.clone(), |(_, name)| name.trim().to_string());
        let making = state.note_target.is_none();
        let menu = plain(
            targets
                .iter()
                .map(|(_, name)| name.clone())
                .chain(std::iter::once(new_notebook)),
        );
        state.note_target_ids = targets.into_iter().map(|(id, _)| id).collect();
        self.with_settings(|bridge| {
            bridge.set_notes_import_targets(menu);
            bridge.set_notes_import_target_label(label.into());
            bridge.set_notes_import_new(making);
        });
    }

    /// The index past the last notebook is a new one.
    fn choose_notes_import_target(&mut self, index: i32) {
        if self.settings.notes_import.is_none() {
            return;
        }
        self.settings.note_target = usize::try_from(index)
            .ok()
            .and_then(|at| self.settings.note_target_ids.get(at).cloned());
        self.show_notes_import_choices();
    }

    fn cancel_notes_import(&mut self) {
        self.settings.notes_import = None;
        self.with_settings(|bridge| {
            bridge.set_notes_import_picked(false);
            bridge.set_notes_import_preview(ModelRc::default());
        });
    }

    fn run_notes_import(&mut self, new_name: &str) {
        let page = SettingsPage::Notes;
        if self.settings_busy() {
            return;
        }
        let new_name = new_name.trim().to_string();
        if self.settings.note_target.is_none() && new_name.is_empty() {
            return self.settings_notice(page, NoticeTone::Error, "Name the new notebook.");
        }
        let Some(pending) = self.settings.notes_import.take() else {
            return;
        };
        let existing = self.settings.note_target.clone();
        let target_name = match &existing {
            Some(id) => self
                .note_import_targets()
                .into_iter()
                .find(|(target, _)| target == id)
                .map_or_else(String::new, |(_, name)| name.trim().to_string()),
            None => new_name.clone(),
        };
        let mut done = format!(
            "Imported {} into \"{target_name}\".",
            counted(pending.notes.len(), "note")
        );
        if pending.too_large > 0 {
            done.push_str(&format!(
                " {} too large to store and skipped.",
                pending.too_large
            ));
        }
        let tone = done_tone(pending.too_large > 0);
        let folders = pending.folders();
        self.cancel_notes_import();
        self.set_settings_busy(true);
        self.write(
            "import notes",
            move |ctx| {
                let mut writes = Vec::new();
                let target = match existing {
                    Some(id) => id,
                    None => {
                        let id = new_id();
                        writes.push(ctx.editor.notebook(&id, &NotebookEdit::named(&new_name))?);
                        id
                    }
                };
                let books: Vec<&CoreNotebook> = ctx.model.notebooks().collect();
                let (ids, missing) =
                    plan_notebooks(&books, &trash::hidden(ctx.model), &target, &folders);
                for book in &missing {
                    let edit = NotebookEdit {
                        parent_id: Some(&book.parent),
                        ..NotebookEdit::named(&book.name)
                    };
                    writes.push(ctx.editor.notebook(&book.id, &edit)?);
                }
                for (folder, entry) in pending.notes {
                    let notebook_id = ids.get(&folder).cloned().unwrap_or_else(|| target.clone());
                    let draft = imported_draft(entry, notebook_id);
                    writes.push(ctx.editor.note(&new_id(), &draft)?);
                }
                Ok(writes)
            },
            move |error| {
                with_controller(|c| {
                    c.settings_finished_as(page, tone, error.map_or(Ok(done), Err));
                });
            },
        );
    }

    fn notes_document(&self, json: bool) -> Result<Document, String> {
        let Source::Live(vault) = &self.source else {
            return Err(DEMO.into());
        };
        let hidden = trash::hidden(vault);
        let notes: Vec<CoreNoteFileEntry> = vault
            .notes()
            .filter(|note| !hidden.contains(&note.id))
            .map(|note| CoreNoteFileEntry {
                title: note.title.clone(),
                body: note.body.clone(),
                notebook_id: note.notebook_id.clone(),
                created_at: note.created_at.clone(),
                updated_at: note.updated_at.clone(),
                pinned: note.pinned,
                tags: note.tags.clone(),
            })
            .collect();
        if notes.is_empty() {
            return Err("There are no notes to export.".into());
        }
        let notebooks: Vec<_> = vault
            .notebooks()
            .filter(|book| !hidden.contains(&book.id))
            .cloned()
            .collect();
        let (name, text) = if json {
            let now = jiff::Timestamp::now().to_string();
            (
                format!("sealbook-notes-backup-{}.json", today()),
                notes_write_json(&notes, &notebooks, &now),
            )
        } else {
            (
                format!("sealbook-notes-{}.md", today()),
                notes_write_markdown(&notes, &notebooks),
            )
        };
        Ok(Document {
            name,
            text,
            done: format!("Exported {}", counted(notes.len(), "note")),
            tone: NoticeTone::Success,
        })
    }

    fn tasks_document(&self) -> Result<Document, String> {
        let (text, written) = self
            .export_document(self.settings.task_export.as_deref())
            .ok_or(DEMO)?;
        if written == 0 {
            return Err("No tasks to export in the selected list.".into());
        }
        Ok(Document {
            name: format!("sealbook-tasks-{}.json", today()),
            text,
            done: format!("Exported {}", counted(written, "task")),
            tone: NoticeTone::Success,
        })
    }

    pub(super) fn show_settings_task_lists(&mut self) {
        let lists = self.task_list_options();
        let known = |id: &String| lists.iter().any(|(list, _, _)| list == id);
        self.settings.task_export = self.settings.task_export.take().filter(known);
        self.settings.task_target = self.settings.task_target.take().filter(|id| known(id));
        let total: usize = lists.iter().map(|(_, _, count)| count).sum();
        let all = format!("All tasks ({total})");
        let labels: Vec<String> = lists
            .iter()
            .map(|(_, name, count)| format!("{name} ({count})"))
            .collect();
        let export_label = self
            .settings
            .task_export
            .as_ref()
            .and_then(|id| lists.iter().position(|(list, _, _)| list == id))
            .map_or_else(|| all.clone(), |at| labels[at].trim_start().to_string());
        let new_list = "New list\u{2026}".to_string();
        let target_label = self
            .settings
            .task_target
            .as_ref()
            .and_then(|id| lists.iter().find(|(list, _, _)| list == id))
            .map_or_else(|| new_list.clone(), |(_, name, _)| name.trim_start().into());
        let making = self.settings.task_target.is_none();
        let names: Vec<String> = lists.iter().map(|(_, name, _)| name.clone()).collect();
        self.settings.task_list_ids = lists.into_iter().map(|(id, _, _)| id).collect();
        self.with_settings(|bridge| {
            bridge.set_task_export_lists(plain(std::iter::once(all).chain(labels)));
            bridge.set_task_export_label(export_label.into());
            bridge.set_task_import_lists(plain(names.into_iter().chain(std::iter::once(new_list))));
            bridge.set_task_import_label(target_label.into());
            bridge.set_task_import_new(making);
        });
    }

    /// Index 0 is every list.
    fn choose_task_export(&mut self, index: i32) {
        self.settings.task_export = usize::try_from(index)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| self.settings.task_list_ids.get(i).cloned());
        self.show_settings_task_lists();
    }

    /// The index past the last list is a new one.
    fn choose_task_import(&mut self, index: i32) {
        self.settings.task_target = usize::try_from(index)
            .ok()
            .and_then(|i| self.settings.task_list_ids.get(i).cloned());
        self.show_settings_task_lists();
    }

    fn pick_task_file(&mut self) {
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Import tasks")
                .add_filter("JSON", &["json"])
                .pick_file()
                .await
            else {
                return;
            };
            let name = file.file_name();
            let path = file.path().to_path_buf();
            let read =
                images::off_thread(move || files::read_capped(&path, MAX_IMPORT_BYTES as u64))
                    .await;
            let bytes = match read {
                Some(Ok(Some(bytes))) => Ok(bytes),
                Some(Ok(None)) => Err("Import files must be 32 MB or smaller.".to_string()),
                Some(Err(error)) => Err(format!("Could not read \"{name}\": {error}")),
                None => Err(format!("Could not read \"{name}\".")),
            };
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(message) => {
                    with_controller(|c| {
                        c.settings_notice(SettingsPage::Tasks, NoticeTone::Error, &message)
                    });
                    return;
                }
            };
            with_controller(|c| c.review_task_import(&name, &bytes));
        });
    }

    /// Shows what a picked file holds before anything is written.
    fn review_task_import(&mut self, name: &str, bytes: &[u8]) {
        let import = match read_import(name, bytes) {
            Ok(import) => import,
            Err(message) => {
                return self.settings_notice(SettingsPage::Tasks, NoticeTone::Error, &message)
            }
        };
        let mut summary = format!("{} in {name}.", counted(import.tasks.len(), "task"));
        if import.skipped > 0 {
            summary.push_str(&format!(" {} without a title skipped.", import.skipped));
        }
        let preview = preview_rows(
            import.tasks.iter().map(|task| task.draft.title.as_str()),
            import.tasks.len(),
        );
        self.settings.task_import = Some((name.to_string(), import));
        self.settings.task_target = Some(default_task_list_id());
        self.show_settings_task_lists();
        self.with_settings(|bridge| {
            bridge.set_notice_text("".into());
            bridge.set_task_import_summary(summary.into());
            bridge.set_task_import_preview(ModelRc::new(VecModel::from(preview)));
            bridge.set_task_import_picked(true);
        });
    }

    fn cancel_task_import(&mut self) {
        self.settings.task_import = None;
        self.with_settings(|bridge| {
            bridge.set_task_import_picked(false);
            bridge.set_task_import_preview(ModelRc::default());
        });
    }

    fn run_task_import(&mut self, new_name: &str) {
        let page = SettingsPage::Tasks;
        if self.settings_busy() {
            return;
        }
        let (list, new_list, list_name) = match &self.settings.task_target {
            Some(id) => {
                let name = self
                    .task_list_options()
                    .into_iter()
                    .find(|(list, _, _)| list == id)
                    .map(|(_, name, _)| name.trim_start().to_string())
                    .unwrap_or_default();
                (id.clone(), None, name)
            }
            None => {
                let name = new_name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                let draft = CoreTaskListDraft {
                    name: name.clone(),
                    ..Default::default()
                };
                (new_id(), Some(draft), name)
            }
        };
        let Some((_, import)) = self.settings.task_import.clone() else {
            return;
        };
        let mut done = format!(
            "Imported {} into \u{201c}{list_name}\u{201d}.",
            counted(import.tasks.len(), "task")
        );
        if import.skipped > 0 {
            done.push_str(&format!(" {} without a title skipped.", import.skipped));
        }
        let tone = done_tone(import.skipped > 0);
        self.set_settings_busy(true);
        self.import_tasks(import, list, new_list, move |error| {
            // A write can report from inside the call that made it.
            slint::Timer::single_shot(Duration::ZERO, move || {
                with_controller(|c| {
                    let result = match error {
                        Some(error) => Err(format!("Could not import the tasks: {error}")),
                        None => {
                            c.cancel_task_import();
                            Ok(done)
                        }
                    };
                    c.settings_finished_as(page, tone, result);
                });
            });
        });
    }
}

fn today() -> String {
    jiff::ZonedDateTime::now().date().to_string()
}

/// Asks where to save `document` and ends the page's action. Cancelling the
/// picker just frees the page.
async fn save_document(session: &Session, page: SettingsPage, document: Document) {
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Export")
        .set_file_name(&document.name)
        .save_file()
        .await
    else {
        with_controller(|c| c.set_settings_busy(false));
        return;
    };
    let result = write_export(session, &file, &document.text)
        .await
        .map(|()| format!("{} as \"{}\".", document.done, file.file_name()))
        .map_err(|error| format!("Export failed: {error}"));
    with_controller(|c| c.settings_finished_as(page, document.tone, result));
}

/// The text a notes export would save, for the debug driver.
#[cfg(debug_assertions)]
pub fn drive_note_export(json: bool) -> Result<String, String> {
    let mut out = Err("There is no controller.".to_string());
    with_controller(|controller| {
        out = controller
            .notes_document(json)
            .map(|document| document.text);
    });
    out
}

#[cfg(debug_assertions)]
pub fn drive_note_import(name: &str, text: &str) {
    with_controller(|controller| {
        controller.review_notes_import(name, text);
        controller.run_notes_import("");
    });
}

/// For the debug driver, which has no file picker or save panel to press.
#[cfg(debug_assertions)]
pub fn drive_task_export() -> String {
    let mut text = String::new();
    with_controller(|controller| {
        text = controller
            .export_document(None)
            .map(|document| document.0)
            .unwrap_or_default();
    });
    text
}

#[cfg(debug_assertions)]
pub fn drive_task_file(name: &str, bytes: &[u8]) {
    with_controller(|controller| controller.review_task_import(name, bytes));
}

/// For the debug driver, which has no file picker to press.
#[cfg(debug_assertions)]
pub fn drive_imports(vcard: &str) {
    with_controller(|controller| controller.review_contact_import("drive.vcf", vcard));
}

/// For the debug driver, which has no folder picker to press.
#[cfg(debug_assertions)]
pub fn drive_notes_folder(dir: &Path) {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let read = read_notes_folder(dir);
    with_controller(|controller| match read {
        Ok(pending) => {
            controller.review_notes_folder(&name, pending);
            controller.run_notes_import("");
        }
        Err(message) => println!("drive: notes folder: {message}"),
    });
}

#[cfg(debug_assertions)]
pub fn drive_notes_review(name: &str, text: &str) {
    with_controller(|controller| controller.review_notes_import(name, text));
}

#[cfg(debug_assertions)]
pub fn drive_bookmark_review(bookmarks: &str) {
    with_controller(|controller| controller.review_bookmark_import(bookmarks));
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<SettingsBridge>();
    define_on!(bridge, controller);
    on!(on_opened, |c| {
        let page =
            c.ui.upgrade()
                .map(|ui| ui.global::<SettingsBridge>().get_page());
        if let Some(page) = page {
            c.open_settings_page(page);
        }
    });
    on!(on_open_page, |c, page| c.open_settings_page(page));
    on!(on_ask_username, |c, name| c.ask_username(&name));
    on!(on_ask_password, |c, new, repeated| c
        .ask_password(secret(&new), &repeated));
    on!(on_ask_touch_id, |c| c.ask_to_confirm(Confirming::TouchId));
    on!(on_ask_account_export, |c| c
        .ask_to_confirm(Confirming::AccountExport));
    on!(on_ask_contact_export, |c, format| c.ask_to_confirm(
        Confirming::ContactExport(model::ContactFormat::from_key(&format))
    ));
    on!(on_ask_notes_export, |c, json| c
        .ask_to_confirm(Confirming::NotesExport { json }));
    on!(on_ask_bookmark_export, |c, html| c
        .ask_to_confirm(Confirming::BookmarkExport { html }));
    on!(on_ask_task_export, |c| c
        .ask_to_confirm(Confirming::TaskExport));
    on!(on_confirm, |c, password| c.confirm(secret(&password)));
    on!(on_rename_device, |c, id, name| c
        .rename_device(id.into(), name.into()));
    on!(on_ask_revoke, |c, id| c.ask_revoke(id.into()));
    on!(on_revoke, |c, password| c.revoke(secret(&password)));
    on!(on_ask_phrase, |c| c
        .open_settings_modal(SettingsModal::Phrase));
    on!(on_generate_phrase, |c, password| c
        .generate_phrase(secret(&password)));
    on!(on_ask_delete, |c| c
        .open_settings_modal(SettingsModal::Delete));
    on!(on_delete_account, |c, name, password| c
        .delete_account(name.into(), secret(&password)));
    on!(on_close_modal, |c| c.close_settings_modal());
    on!(on_pick_account_file, |c| c.pick_account_file());
    on!(on_cancel_account_import, |c| c.cancel_account_import());
    on!(on_run_account_import, |c| c.run_account_import());
    on!(on_turn_off_touch_id, |c| c.turn_off_touch_id());
    on!(on_set_display_name, |c, name| c.set_display_name(&name));
    on!(on_set_lock_name, |c, on| c.set_lock_name(on));
    on!(on_set_feature, |c, key, enabled| c
        .set_feature(key.into(), enabled));
    on!(on_choose_import_book, |c, index| c
        .choose_import_book(index));
    on!(on_choose_export_book, |c, index| c
        .choose_export_book(index));
    on!(on_import_contacts, |c| c.pick_contact_import());
    on!(on_run_contact_import, |c, name| c.run_contact_import(&name));
    on!(on_cancel_contact_import, |c| c.cancel_contact_import());
    on!(on_import_bookmarks, |c| c.pick_bookmark_import());
    on!(on_run_bookmark_import, |c, name| c
        .run_bookmark_import(&name));
    on!(on_choose_bookmark_import_folders, |c, index| c
        .choose_bookmark_import_folders(index));
    on!(on_choose_bookmark_import_target, |c, index| c
        .choose_bookmark_import_target(index));
    on!(on_name_bookmark_import, |c, name| c
        .name_bookmark_import(&name));
    on!(on_cancel_bookmark_import, |c| c.cancel_bookmark_import());
    on!(on_forget_pinned_certificate, |c| c
        .forget_pinned_certificate());
    on!(on_import_notes, |c| c.pick_notes_import());
    on!(on_import_notes_folder, |c| c.pick_notes_folder());
    on!(on_run_notes_import, |c, name| c.run_notes_import(&name));
    on!(on_cancel_notes_import, |c| c.cancel_notes_import());
    on!(on_choose_notes_import_target, |c, index| c
        .choose_notes_import_target(index));
    on!(on_choose_task_export, |c, index| c
        .choose_task_export(index));
    on!(on_pick_task_file, |c| c.pick_task_file());
    on!(on_choose_task_import, |c, index| c
        .choose_task_import(index));
    on!(on_run_task_import, |c, name| c.run_task_import(&name));
    on!(on_cancel_task_import, |c| c.cancel_task_import());
}

#[cfg(test)]
mod tests {
    use sealbook_vault::VaultEvent;

    use super::super::lock_tests::{bare_controller, headless_window};
    use super::*;

    #[test]
    fn locking_withdraws_the_password_prompt() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        controller.settings.confirming = Some(Confirming::Password(Zeroizing::new(
            "a new password".into(),
        )));
        controller.open_settings_modal(SettingsModal::Confirm);

        controller.on_vault_event(VaultEvent::Locked);

        assert!(controller.settings.confirming.is_none());
        assert_eq!(
            ui.global::<SettingsBridge>().get_modal(),
            SettingsModal::None
        );
    }

    #[test]
    fn cancelling_the_password_prompt_forgets_what_it_was_for() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        controller.settings.confirming = Some(Confirming::TaskExport);
        controller.open_settings_modal(SettingsModal::Confirm);

        controller.set_settings_busy(true);
        controller.close_settings_modal();
        assert!(controller.settings.confirming.is_some(), "still checking");

        controller.set_settings_busy(false);
        controller.close_settings_modal();
        assert!(controller.settings.confirming.is_none());
    }

    #[test]
    fn demo_data_is_not_asked_for_a_password() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        controller.ask_to_confirm(Confirming::AccountExport);

        assert!(controller.settings.confirming.is_none());
        assert_eq!(
            ui.global::<SettingsBridge>().get_modal(),
            SettingsModal::None
        );
    }

    #[test]
    fn an_unusable_name_or_password_is_refused_before_the_prompt() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let bridge = ui.global::<SettingsBridge>();
        ui.global::<ShellBridge>().set_route(Route::Settings);

        bridge.set_page(SettingsPage::Profile);
        controller.ask_username("ab");
        assert!(bridge.get_notice_text().contains("between 3 and 64"));

        bridge.set_page(SettingsPage::Password);
        controller.ask_password(Zeroizing::new("password".into()), "password");
        assert!(bridge.get_notice_text().contains("too easy to guess"));
    }

    fn rows(names: &[&str]) -> Vec<String> {
        preview_rows(names.iter().copied(), names.len())
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_short_file_is_listed_in_full() {
        assert_eq!(rows(&["Ada", "Grace"]), ["Ada", "Grace"]);
    }

    #[test]
    fn a_long_file_stops_at_three_and_counts_the_rest() {
        assert_eq!(
            rows(&["a", "b", "c", "d", "e"]),
            ["a", "b", "c", "and 2 more"]
        );
    }

    fn book(id: &str, name: &str, parent: Option<&str>, created: &str) -> CoreNotebook {
        CoreNotebook {
            id: id.into(),
            name: name.into(),
            parent_id: parent.map(Into::into),
            color: None,
            archived: false,
            hide_from_all: false,
            trashed_at: None,
            created_at: Some(created.into()),
            updated_at: None,
            readable: true,
            raw: String::new(),
        }
    }

    fn paths(list: &[&str]) -> BTreeSet<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn folders_include_the_ones_above_a_note() {
        let note = |folder: &str| (PathBuf::from(folder), CoreNoteFileEntry::default());
        let pending = PendingNotes {
            notes: vec![note(""), note("a/b/c"), note("d")],
            ..Default::default()
        };
        assert_eq!(pending.folders(), paths(&["a", "a/b", "a/b/c", "d"]));
    }

    #[test]
    fn only_visible_markdown_and_text_files_are_notes() {
        for yes in ["a.md", "b/c.MARKDOWN", "d.txt"] {
            assert!(is_note_file(Path::new(yes)), "{yes}");
        }
        for no in [
            "a.png",
            "b/c.json",
            ".obsidian/x.md",
            "d/.hidden.md",
            "readme",
        ] {
            assert!(!is_note_file(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn folders_become_notebooks_nested_under_the_target() {
        let (ids, missing) =
            plan_notebooks(&[], &HashSet::new(), "top", &paths(&["a", "a/b", "c"]));
        assert_eq!(ids[Path::new("")], "top");
        let made: Vec<(&str, &str)> = missing
            .iter()
            .map(|book| (book.name.as_str(), book.parent.as_str()))
            .collect();
        assert_eq!(
            made,
            [
                ("a", "top"),
                ("b", ids[Path::new("a")].as_str()),
                ("c", "top")
            ]
        );
        assert_eq!(ids[Path::new("a/b")], missing[1].id);
    }

    #[test]
    fn a_folder_fills_the_oldest_notebook_of_its_name_under_the_same_parent() {
        let books = [
            book("newer", "a", Some("top"), "2026-02-01T00:00:00Z"),
            book("older", "a", Some("top"), "2026-01-01T00:00:00Z"),
            book("elsewhere", "b", Some("other"), "2026-01-01T00:00:00Z"),
            book("gone", "b", Some("older"), "2026-01-01T00:00:00Z"),
        ];
        let refs: Vec<&CoreNotebook> = books.iter().collect();
        let hidden = HashSet::from(["gone".to_string()]);
        let (ids, missing) = plan_notebooks(&refs, &hidden, "top", &paths(&["a", "a/b"]));
        assert_eq!(ids[Path::new("a")], "older");
        assert_eq!(missing.len(), 1);
        assert_eq!(
            (missing[0].name.as_str(), missing[0].parent.as_str()),
            ("b", "older")
        );
    }

    #[test]
    fn a_folder_is_read_with_each_note_in_the_folder_it_came_from() {
        let root = std::env::temp_dir().join(format!("sealbook-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Work/Plans")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join("top.md"), "# Top\n\nBody").unwrap();
        std::fs::write(root.join("Work/Plans/q1.txt"), "Quarter one").unwrap();
        std::fs::write(root.join("Work/photo.png"), [0u8, 1, 2]).unwrap();
        std::fs::write(root.join("Work/bad.md"), [0xffu8, 0xfe]).unwrap();
        std::fs::write(root.join(".obsidian/app.md"), "settings").unwrap();
        let pending = read_notes_folder(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let pending = pending.unwrap();
        let mut found: Vec<(String, String)> = pending
            .notes
            .iter()
            .map(|(folder, note)| (folder.to_string_lossy().into_owned(), note.title.clone()))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                (String::new(), "Top".to_string()),
                ("Work/Plans".to_string(), "q1".to_string())
            ]
        );
        assert_eq!(pending.unreadable, 1);
        assert_eq!(pending.unopened, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_opened_is_reported_unless_it_is_hidden() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("sealbook-notes-shut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let shut = [root.join("Work"), root.join(".git")];
        let set_mode = |mode: u32| {
            for dir in &shut {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        for dir in &shut {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(root.join("top.md"), "# Top").unwrap();
        set_mode(0o000);
        // Root opens them all the same.
        let enforced = std::fs::read_dir(&shut[0]).is_err();
        let pending = read_notes_folder(&root);
        set_mode(0o700);
        std::fs::remove_dir_all(&root).unwrap();

        let pending = pending.unwrap();
        assert_eq!(pending.notes.len(), 1);
        if enforced {
            assert_eq!(
                pending.left_out(),
                " 1 folder could not be opened, so any notes inside are missing."
            );
        }
        assert!(read_notes_folder(&root).is_err());
    }
}
