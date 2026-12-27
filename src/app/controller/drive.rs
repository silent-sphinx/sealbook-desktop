//! The Drive screen's half of the controller: what it shows and the writes and
//! transfers its actions start.

use crate::DialogOwner;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sealbook_core::{
    default_drive_folder_id, file_opens_as_program, file_runs_programs, safe_file_name,
    CoreDriveFile, CoreDriveFileDraft, CoreDriveFolder, CoreDriveFolderDraft, CoreNoteAttachment,
    CorePayloadKind, PendingWrite,
};
use sealbook_vault::drive_names::{give_back, keep_apart, Renamed};
use sealbook_vault::edits::new_id;
use sealbook_vault::transfers::{
    Direction, DownloadTarget, DriveUpload, HeldFiles, TransferInfo, TransferState,
};
use sealbook_vault::{trash, EditContext, EditFn, Reply, VaultError, VaultEvent};
use slint::{ComponentHandle, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};

use super::{
    report, report_with_undo, slint_index, toast, with_controller, Controller, Shared, Source,
};
use crate::app::cursor::Cursor;
use crate::app::menu::{actions, actions_with_hints};
use crate::app::selection::Selection;
use crate::app::trash_list::{forever_prompt, restore_all_writes};
use crate::app::type_ahead::TypeAhead;
use crate::chats::virtual_drive::VirtualDrive;
use crate::contacts::attachments::reference_of;
use crate::display::counted;
use crate::drive::actions::{self, DriveAction, FolderSubject};
use crate::drive::bridge::{shown_tone, Shown};
use crate::drive::fetches::Fetches;
use crate::drive::filters::{Filter, Filters};
use crate::drive::left_out::LeftOut;
use crate::drive::model::{self, DriveView, TrashItem, SORTS};
use crate::drive::thumbnail;
use crate::{
    images, AppWindow, Choice, DragBridge, DriveBridge, DriveTransfer, NoticeTone, Route,
    ShellBridge,
};
use sealbook_client::UploadedAttachment;
use uuid::Uuid;

/// What a confirmation is about to do.
#[derive(Clone, Debug)]
enum Pending {
    Trash(Vec<String>),
    Purge(Vec<String>),
    Open(String),
    CancelUploads,
}

/// What is being dragged: the row or folder the pointer took hold of, and
/// everything that goes with it.
struct Drag {
    held: String,
    in_list: bool,
    ids: Vec<String>,
}

/// What a download was for, so that one that fails can be tried again. The vault
/// keeps no trace of it.
#[derive(Clone)]
enum Wanted {
    Save(Save),
    /// The file was to be shown or played, or opened in another program.
    Open(String),
}

#[derive(Clone)]
struct Save {
    name: String,
    reference: UploadedAttachment,
    modified_at: Option<String>,
    dir: PathBuf,
}

#[derive(Default)]
pub struct DriveState {
    view: DriveView,
    query: String,
    /// Keeps a search to the open folder and the folders inside it.
    search_in_folder: bool,
    filters: Filters,
    expanded: HashSet<String>,
    /// The folder the sidebar was last opened to, so it opens once for each visit
    /// and a folder above it can still be closed.
    revealed: Option<String>,
    /// The folder being renamed in the sidebar, or where a new one is named.
    renaming: String,
    adding_under: String,
    /// The row being renamed in the list.
    renaming_row: String,
    pending: Option<Pending>,
    left_out: LeftOut,
    transfers: Vec<TransferInfo>,
    /// The downloads that have not finished, by transfer.
    downloads: HashMap<Uuid, Wanted>,
    /// Uploads the drive already had, not yet reported.
    already_stored: usize,
    pub(super) thumbnails: HashMap<String, SharedPixelBuffer<Rgba8Pixel>>,
    /// The thumbnails held, oldest first.
    thumbnail_order: VecDeque<String>,
    pub(super) fetches: Fetches,
    /// What can be opened offline, and whether that is being read, or must be
    /// again once it has been.
    held: HeldFiles,
    reading_held: bool,
    held_changed: bool,
    thumbnail_refresh: slint::Timer,
    /// What the open "Move to" menu will move.
    move_ids: Vec<String>,
    move_request: i32,
    selection: Selection,
    /// The rows on screen, in order.
    listed: Vec<String>,
    /// The listed files that have a thumbnail to fetch.
    previewable: HashSet<String>,
    /// Which of the listed rows are on screen.
    shown: Range<usize>,
    /// The row the keyboard is on, and where a Shift click starts from.
    cursor: Cursor,
    type_ahead: TypeAhead,
    drag: Option<Drag>,
    /// What "Properties" was asked about, until the selection or the cursor moves on.
    inspected: Option<String>,
    /// The folder holding what the info pane describes.
    info_place: Option<(String, String)>,
    /// The folder the colour dialog is for.
    colouring: Option<String>,
    usage: String,
    /// The file in the viewer, for its save and open-elsewhere buttons.
    viewer_id: String,
    /// The transfer fetching its picture.
    viewer_download: Option<Uuid>,
}

/// Names the latest viewer request, so a slow fetch cannot fill a viewer that was
/// closed or reopened on another file. Global, so a lock does not restart it.
static VIEWER: AtomicU32 = AtomicU32::new(0);

/// How long arriving thumbnails are gathered before the screens redraw.
const THUMBNAIL_BATCH: Duration = Duration::from_millis(50);

/// How many thumbnails are kept, beyond those on screen or near it. Each is held
/// decoded, so a folder of thousands would otherwise fill the memory.
const THUMBNAILS_KEPT: usize = 300;

/// Names the open folder as where a new one goes, typed above the list.
const ADD_HERE: &str = "here";

/// For a download whose reply was dropped, which is how the vault ends one that is
/// cancelled, or cut short by a lock.
const DOWNLOAD_STOPPED: &str = "Download stopped.";

/// For a file that cannot be fetched now and was not kept from before.
const NOT_HELD: &str = "This file is not on this device. Try again once you are online.";

const NONE_HELD: &str = "None of these files are on this device. Try again once you are online.";

/// How long the viewer rests on a file it was stepped to before fetching it, so
/// holding an arrow key fetches only the file it stops at.
const STEP_REST: Duration = Duration::from_millis(150);

enum Viewed {
    Image(SharedPixelBuffer<Rgba8Pixel>),
    Text { text: String, truncated: bool },
    Failed,
}

/// The vault's drive, wherever the data on screen comes from.
struct DriveData<'a> {
    files: Vec<&'a CoreDriveFile>,
    folders: Vec<&'a CoreDriveFolder>,
    hidden: Cow<'a, HashSet<String>>,
    trash: Vec<TrashItem>,
    /// The read-only Messages folder and what is in it.
    locked: &'a HashSet<String>,
}

impl Source {
    fn drive_data<'a>(&'a self, messages: &'a VirtualDrive) -> DriveData<'a> {
        let mut data = match self {
            Source::Demo(data) => DriveData {
                locked: &messages.ids,
                files: data.drive_files.iter().collect(),
                folders: data.drive_folders.iter().collect(),
                hidden: Cow::Owned(data.drive_trashed.iter().cloned().collect()),
                trash: data
                    .drive_trashed
                    .iter()
                    .map(|id| TrashItem {
                        id: id.clone(),
                        days_left: Some(21),
                        contained: 0,
                    })
                    .collect(),
            },
            Source::Live(vault) => DriveData {
                locked: &messages.ids,
                files: vault.drive_files().collect(),
                folders: vault.drive_folders().collect(),
                hidden: Cow::Borrowed(vault.hidden()),
                trash: vault
                    .trash_roots(jiff::Timestamp::now().as_second())
                    .into_iter()
                    .filter(|root| {
                        matches!(
                            root.kind,
                            CorePayloadKind::DriveFile | CorePayloadKind::DriveFolder
                        )
                    })
                    .map(|root| TrashItem {
                        id: root.id,
                        days_left: root.days_left,
                        contained: root.contained,
                    })
                    .collect(),
            },
        };
        data.folders.extend(&messages.folders);
        data.files.extend(&messages.files);
        data
    }

    /// How to fetch the preview of each of `ids` that has one, found in one pass.
    fn preview_references(
        &self,
        messages: &VirtualDrive,
        ids: &[String],
    ) -> HashMap<String, UploadedAttachment> {
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let files: Box<dyn Iterator<Item = &CoreDriveFile> + '_> = match self {
            Source::Demo(data) => Box::new(data.drive_files.iter()),
            Source::Live(vault) => Box::new(vault.drive_files()),
        };
        files
            .chain(&messages.files)
            .filter(|file| wanted.contains(file.id.as_str()))
            .filter_map(|file| {
                let reference = reference_of(file.preview.as_ref()?)?;
                Some((file.id.clone(), reference))
            })
            .collect()
    }
}

fn is_held(held: &HeldFiles, entry: &CoreNoteAttachment) -> bool {
    entry
        .id
        .parse()
        .is_ok_and(|id| held.whole(id, entry.chunk_count))
}

fn transfer_row(info: &TransferInfo, downloads: &HashMap<Uuid, Wanted>) -> DriveTransfer {
    let (status, failed) = match &info.state {
        TransferState::Queued => ("Waiting".to_string(), false),
        TransferState::Running => (
            format!("{}%", percent(info.chunks_done, info.chunks_total)),
            false,
        ),
        TransferState::Failed(reason) => (reason.clone(), true),
        TransferState::Done => ("Done".into(), false),
        TransferState::Skipped => ("Already in the drive".into(), false),
        TransferState::Cancelled => ("Cancelled".into(), false),
    };
    DriveTransfer {
        id: info.id.to_string().into(),
        name: info.name.as_str().into(),
        upload: info.direction == Direction::Upload,
        fraction: fraction(info),
        status: status.into(),
        failed,
        can_retry: failed
            && (info.direction == Direction::Upload || downloads.contains_key(&info.id)),
        active: matches!(info.state, TransferState::Queued | TransferState::Running),
    }
}

/// How much of a transfer has gone through, 0 to 1.
pub(super) fn fraction(info: &TransferInfo) -> f32 {
    if info.chunks_total == 0 {
        0.0
    } else {
        info.chunks_done as f32 / info.chunks_total as f32
    }
}

fn is_failed(info: &TransferInfo) -> bool {
    matches!(info.state, TransferState::Failed(_))
}

/// The line above the list of transfers: every upload, and the downloads that
/// failed. Empty when there are neither.
fn transfer_summary(transfers: &[TransferInfo]) -> String {
    let count = |direction, failed: bool| {
        transfers
            .iter()
            .filter(|info| info.direction == direction && (!failed || is_failed(info)))
            .count()
    };
    let mut parts = Vec::new();
    let uploads = count(Direction::Upload, false);
    if uploads > 0 {
        parts.push(counted(uploads, "upload"));
    }
    let failed = count(Direction::Upload, true);
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    let failed = count(Direction::Download, true);
    if failed > 0 {
        parts.push(format!("{} failed", counted(failed, "download")));
    }
    parts.join(", ")
}

/// What a download of several files and folders came to.
#[derive(Default)]
struct BatchResult {
    /// Files wanted, of which some may not have been tried if it was stopped.
    total: usize,
    saved: usize,
    failed: usize,
    folders_made: usize,
    folders_failed: usize,
    stopped: bool,
}

impl BatchResult {
    fn text(&self) -> String {
        let (saved, failed, total) = (self.saved, self.failed, self.total);
        let mut sentences = Vec::new();
        if self.stopped {
            sentences.push(DOWNLOAD_STOPPED.to_string());
        }
        if total > 0 {
            sentences.push(match (self.stopped, failed) {
                (false, 0) => format!("Saved {total} file(s)."),
                (_, 0) => format!("Saved {saved} of {total}."),
                _ => format!("Saved {saved} of {total}; {failed} failed."),
            });
        } else if self.folders_made > 0 {
            sentences.push(format!("Saved {}.", counted(self.folders_made, "folder")));
        }
        if self.folders_failed > 0 {
            sentences.push(format!(
                "{} could not be made.",
                counted(self.folders_failed, "folder")
            ));
        }
        sentences.join(" ")
    }

    fn tone(&self) -> NoticeTone {
        if self.failed == 0 && self.folders_failed == 0 {
            if self.stopped {
                NoticeTone::Info
            } else {
                NoticeTone::Success
            }
        } else if self.saved > 0 || (self.failed == 0 && self.folders_made > 0) {
            NoticeTone::Warning
        } else {
            NoticeTone::Error
        }
    }
}

fn percent(done: u32, total: u32) -> u32 {
    if total == 0 {
        0
    } else {
        (u64::from(done) * 100 / u64::from(total)) as u32
    }
}

impl Controller {
    fn with_drive(&self, apply: impl FnOnce(&DriveBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<DriveBridge>());
        }
    }

    pub(super) fn refresh_drive(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.show_drive_transfers();
        let sort = self.prefs.drive_sort;
        let grid = self.prefs.drive_grid;
        let dark = self.dark;
        let data = self.source.drive_data(&self.virtual_drive);
        let state = &mut self.drive_state;

        // A folder trashed on another device leaves the view on its parent.
        if let DriveView::Folder(id) = &state.view {
            if *id != default_drive_folder_id()
                && !data
                    .folders
                    .iter()
                    .any(|folder| folder.id == *id && !data.hidden.contains(&folder.id))
            {
                state.view = DriveView::default();
            }
        }
        if let DriveView::Folder(id) = &state.view {
            if state.revealed.as_ref() != Some(id) {
                let items: Vec<(String, Option<String>)> = data
                    .folders
                    .iter()
                    .map(|folder| (folder.id.clone(), folder.parent_id.clone()))
                    .collect();
                state
                    .expanded
                    .extend(sealbook_core::ancestor_ids(&items, id));
                state.revealed = Some(id.clone());
            }
        }
        let now = crate::tasks::model::now();
        let snapshot = model::build(&model::Inputs {
            files: &data.files,
            folders: &data.folders,
            hidden: &data.hidden,
            trash: &data.trash,
            view: &state.view,
            expanded: &state.expanded,
            query: &state.query,
            search_in_folder: state.search_in_folder,
            limits: &state.filters.limits(&now),
            sort,
            zone: now.time_zone(),
        });
        let trash_count = data.trash.len() as i32;
        state.previewable = snapshot
            .rows
            .iter()
            .filter(|row| row.previewable)
            .map(|row| row.id.clone())
            .collect();
        state.listed = snapshot.rows.iter().map(|row| row.id.clone()).collect();
        state.selection.keep(&state.listed);
        state.cursor.keep(&state.listed);
        // A sync can take away the row being dragged, which would never be let go.
        let lost = state.drag.as_ref().is_some_and(|drag| {
            if drag.in_list {
                !state.listed.contains(&drag.held)
            } else {
                !known_folders(&data).contains_key(&drag.held)
            }
        });
        if lost {
            state.drag = None;
            let bridge = ui.global::<DragBridge>();
            bridge.set_id("".into());
            bridge.set_target("".into());
        }
        let info_open = self.prefs.drive_info;
        let mut info = match &state.view {
            DriveView::Folder(folder) if info_open => {
                let describe = |ids: &[String]| {
                    model::info(
                        &data.files,
                        &data.folders,
                        &data.hidden,
                        ids,
                        now.time_zone(),
                    )
                };
                let marked = if !state.selection.is_empty() {
                    state.selection.ordered(&state.listed)
                } else {
                    state.cursor.id().map(str::to_string).into_iter().collect()
                };
                state
                    .inspected
                    .as_ref()
                    .and_then(|id| describe(std::slice::from_ref(id)))
                    .or_else(|| describe(&marked))
                    .or_else(|| describe(std::slice::from_ref(folder)))
            }
            _ => None,
        };
        state.info_place = info
            .as_ref()
            .and_then(|info| Some((info.id.clone(), info.place.clone()?)));
        let offline: HashSet<&str> = data
            .files
            .iter()
            .filter(|file| {
                let entry = file.file.as_ref();
                entry.is_some_and(|entry| is_held(&state.held, entry))
            })
            .map(|file| file.id.as_str())
            .collect();
        if let Some(info) = info
            .as_mut()
            .filter(|info| self.vault.is_some() && !info.is_folder && !info.id.is_empty())
        {
            let text = if offline.contains(info.id.as_str()) {
                "Available"
            } else {
                "Not on this device"
            };
            info.facts.push(("Offline", text.into()));
        }
        let targets = move_choices(&data, &state.move_ids, dark);
        let bulk_targets = move_choices(&data, &state.selection.ordered(&state.listed), dark);

        self.drive.show(
            &ui,
            &snapshot,
            Shown {
                view_key: &state.view.key(),
                thumbnails: &state.thumbnails,
                offline: &offline,
                trash_count,
                dark,
                selection: &state.selection,
                cursor: state.cursor.id(),
            },
        );
        self.drive.show_sorts(&ui, sort);
        self.drive.show_filters(&ui, &state.filters);
        let bridge = ui.global::<DriveBridge>();
        bridge.set_info_open(info_open);
        if let Some(info) = &info {
            self.drive.show_info(
                &ui,
                info,
                state.thumbnails.get(&info.id),
                &state.view.key(),
                dark,
            );
        }
        bridge.set_query(state.query.as_str().into());
        bridge.set_search_everywhere(!state.search_in_folder);
        bridge.set_grid(grid);
        bridge.set_notice(state.left_out.text().into());
        bridge.set_renaming_id(state.renaming.as_str().into());
        bridge.set_adding_under(state.adding_under.as_str().into());
        bridge.set_renaming_row(state.renaming_row.as_str().into());
        bridge.set_usage_text(state.usage.as_str().into());
        bridge.set_targets(ModelRc::new(VecModel::from(targets)));
        bridge.set_bulk_targets(ModelRc::new(VecModel::from(bulk_targets)));
        if bridge.get_move_request() != state.move_request {
            bridge.set_move_request(state.move_request);
        }
        drop(data);
        self.show_drive_viewer_place();
        self.fetch_shown_thumbnails();
    }

    fn drive_rows_shown(&mut self, first: usize, count: usize) {
        self.drive_state.shown = first..first.saturating_add(count);
        self.fetch_shown_thumbnails();
    }

    /// The rows on screen, then a screenful after them and one before, which are
    /// what scrolling shows next.
    fn drive_rows_nearby(&self) -> impl Iterator<Item = &String> {
        let state = &self.drive_state;
        let Range { start, end } = state.shown;
        let screenful = end - start;
        let rows = move |range: Range<usize>| {
            let end = range.end.min(state.listed.len());
            &state.listed[range.start.min(end)..end]
        };
        rows(start..end)
            .iter()
            .chain(rows(end..end + screenful))
            .chain(rows(start.saturating_sub(screenful)..start))
    }

    fn fetch_shown_thumbnails(&mut self) {
        let state = &self.drive_state;
        let wanted = self
            .drive_rows_nearby()
            .filter(|id| state.previewable.contains(*id) && !state.thumbnails.contains_key(*id))
            .cloned()
            .collect();
        self.fetch_thumbnails(wanted);
    }

    /// Lets go of the oldest thumbnails past the limit. Those near the screen
    /// stay, and those of messages, which a conversation may be showing.
    fn trim_thumbnails(&mut self) {
        let excess = self
            .drive_state
            .thumbnails
            .len()
            .saturating_sub(THUMBNAILS_KEPT);
        if excess == 0 {
            return;
        }
        let nearby: HashSet<&String> = self.drive_rows_nearby().collect();
        let going: HashSet<String> = self
            .drive_state
            .thumbnail_order
            .iter()
            .filter(|id| !nearby.contains(id) && !self.virtual_drive.ids.contains(*id))
            .take(excess)
            .cloned()
            .collect();
        let state = &mut self.drive_state;
        state.thumbnail_order.retain(|id| !going.contains(id));
        state.thumbnails.retain(|id, _| !going.contains(id));
    }

    /// Shows the thumbnails that have arrived, without working the list out again.
    fn refresh_drive_thumbnails(&mut self) {
        self.trim_thumbnails();
        self.drive.show_thumbnails(&self.drive_state.thumbnails);
        let info_waits = self.prefs.drive_info
            && self.ui.upgrade().is_some_and(|ui| {
                let info = ui.global::<DriveBridge>().get_info();
                !info.has_thumbnail && self.drive_state.thumbnails.contains_key(info.id.as_str())
            });
        if info_waits {
            self.refresh_drive();
        } else {
            self.fetch_shown_thumbnails();
        }
    }

    /// Fetches and decodes the thumbnails of `ids`, a few at a time.
    pub(super) fn fetch_thumbnails(&mut self, ids: Vec<String>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| self.drive_state.fetches.may_start(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut references = self.source.preview_references(&self.virtual_drive, &ids);
        for id in ids {
            if !self.drive_state.fetches.may_start(&id) {
                continue;
            }
            let Some(reference) = references.remove(&id) else {
                continue;
            };
            self.drive_state.fetches.start(&id);
            let vault = vault.clone();
            let _ = slint::spawn_local(async move {
                let pixels = match vault.attachment(reference).await {
                    Ok(Ok(bytes)) => images::off_thread(move || {
                        images::decode(&bytes, images::SMALL)
                            .ok()
                            .map(images::to_pixels)
                    })
                    .await
                    .flatten(),
                    _ => None,
                };
                with_controller(|controller| {
                    let state = &mut controller.drive_state;
                    if !state.fetches.finish(&id, pixels.is_some()) {
                        return;
                    }
                    if let Some(pixels) = pixels {
                        state.thumbnail_order.push_back(id.clone());
                        state.thumbnails.insert(id, pixels);
                    }
                    controller.schedule_thumbnail_refresh();
                });
            });
        }
    }

    /// Redraws once for the thumbnails that arrive close together, instead of once each.
    fn schedule_thumbnail_refresh(&mut self) {
        if self.drive_state.thumbnail_refresh.running() {
            return;
        }
        self.drive_state.thumbnail_refresh.start(
            slint::TimerMode::SingleShot,
            THUMBNAIL_BATCH,
            || {
                with_controller(|controller| {
                    controller.refresh_open_chat_thread();
                    controller.refresh_drive_thumbnails();
                });
            },
        );
    }

    /// Fetches again the thumbnails that failed while the server was out of reach.
    pub(super) fn retry_thumbnails_after_offline(&mut self) {
        if self.drive_state.fetches.synced() {
            self.refresh_open_chat_thread();
            self.refresh_drive();
        }
    }

    /// Finds out which files are on this device, and marks them in the list.
    pub(super) fn refresh_held_files(&mut self) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        if self.drive_state.reading_held {
            self.drive_state.held_changed = true;
            return;
        }
        self.drive_state.reading_held = true;
        let _ = slint::spawn_local(async move {
            let read = vault.drive_held().await;
            with_controller(|controller| {
                let state = &mut controller.drive_state;
                // A lock came between, and what was read is the last session's.
                if !std::mem::take(&mut state.reading_held) {
                    return;
                }
                let again = std::mem::take(&mut state.held_changed);
                if let Ok(Ok(held)) = read {
                    if state.held != held {
                        state.held = held;
                        controller.refresh_drive();
                    }
                }
                if again {
                    controller.refresh_held_files();
                }
            });
        });
    }

    pub(super) fn drive_locked(&mut self) {
        self.drive_state = DriveState::default();
        self.close_drive_viewer();
    }

    pub(super) fn on_drive_transfer(&mut self, info: TransferInfo) {
        if self.drive_state.viewer_download == Some(info.id) {
            self.with_drive(|bridge| bridge.set_viewer_fetched(fraction(&info)));
        }
        self.show_media_fetch(&info);
        let state = &mut self.drive_state;
        let at = state.transfers.iter().position(|each| each.id == info.id);
        if info.state == TransferState::Skipped {
            state.already_stored += 1;
        }
        let finished = matches!(
            info.state,
            TransferState::Done | TransferState::Skipped | TransferState::Cancelled
        );
        if finished {
            state.downloads.remove(&info.id);
        }
        match (at, finished) {
            (Some(at), true) => {
                state.transfers.remove(at);
            }
            (Some(at), false) => state.transfers[at] = info,
            (None, false) => state.transfers.push(info),
            (None, true) => {}
        }
        // Said once the queue is quiet, not once for each file.
        let uploading = state.transfers.iter().any(|each| {
            each.direction == Direction::Upload
                && matches!(each.state, TransferState::Queued | TransferState::Running)
        });
        if !uploading && state.already_stored > 0 {
            let count = std::mem::take(&mut state.already_stored);
            let what = if count == 1 {
                "1 file was".to_string()
            } else {
                format!("{count} files were")
            };
            toast(
                &self.ui,
                &format!("{what} already in the drive and not uploaded again."),
                NoticeTone::Info,
            );
        }
        // Progress is the common case: leave the lists alone.
        self.show_drive_transfers();
    }

    fn show_drive_transfers(&mut self) {
        let DriveState {
            transfers,
            downloads,
            ..
        } = &self.drive_state;
        let rows = transfers.iter().rev();
        self.drive
            .show_transfers(rows.map(|info| transfer_row(info, downloads)).collect());
        let summary = transfer_summary(transfers);
        let has_uploads = transfers
            .iter()
            .any(|info| info.direction == Direction::Upload);
        let can_retry = transfers.iter().any(|info| {
            let again = info.direction == Direction::Upload
                || matches!(downloads.get(&info.id), Some(Wanted::Save(_)));
            again && is_failed(info)
        });
        self.with_drive(|bridge| {
            bridge.set_transfer_summary(summary.into());
            bridge.set_can_retry_all(can_retry);
            bridge.set_has_uploads(has_uploads);
        });
    }

    /// Shows the folder holding a file, with no search narrowing it.
    pub(super) fn focus_drive_file(&mut self, id: &str) {
        let data = self.source.drive_data(&self.virtual_drive);
        let folder = data
            .files
            .iter()
            .find(|file| file.id == id)
            .map(|file| model::container_of(file, &known_folders(&data)));
        drop(data);
        if let Some(folder) = folder {
            self.select_drive_view(&folder);
        }
    }

    fn select_drive_view(&mut self, key: &str) {
        let state = &mut self.drive_state;
        state.view = DriveView::from_key(key);
        state.revealed = None;
        // The name being typed was for the folder just left.
        if state.adding_under == ADD_HERE {
            state.adding_under.clear();
        }
        state.query.clear();
        state.filters = Filters::default();
        state.selection.clear();
        state.cursor.clear();
        state.inspected = None;
        state.renaming_row.clear();
        state.fetches.forget_failures();
        self.refresh_drive();
    }

    fn toggle_drive_expanded(&mut self, id: &str) {
        let expanded = &mut self.drive_state.expanded;
        if !expanded.remove(id) {
            expanded.insert(id.to_string());
        }
        self.refresh_drive();
    }

    fn drive_home(&mut self) {
        self.select_drive_view(&default_drive_folder_id());
    }

    fn set_drive_search(&mut self, query: String) {
        self.drive_state.query = query;
        self.refresh_drive();
    }

    fn pick_drive_sort(&mut self, index: usize) {
        if let Some((key, _)) = SORTS.get(index) {
            self.set_drive_sort(key);
        }
    }

    fn sort_drive_by(&mut self, column: &str) {
        if let Some(key) = model::sort_by_column(column, self.prefs.drive_sort) {
            self.set_drive_sort(key);
        }
    }

    fn set_drive_sort(&mut self, key: &'static str) {
        self.prefs.drive_sort = key;
        self.save_prefs();
        self.refresh_drive();
    }

    fn set_drive_search_scope(&mut self, everywhere: bool) {
        self.drive_state.search_in_folder = !everywhere;
        self.refresh_drive();
    }

    fn pick_drive_filter(&mut self, key: &str, entry: usize) {
        if let Some(filter) = Filter::from_key(key) {
            self.drive_state.filters.pick(filter, entry);
            self.refresh_drive();
        }
    }

    fn clear_drive_filters(&mut self) {
        self.drive_state.filters = Filters::default();
        self.refresh_drive();
    }

    fn set_drive_grid(&mut self, grid: bool) {
        if self.prefs.drive_grid == grid {
            return;
        }
        self.prefs.drive_grid = grid;
        self.save_prefs();
        self.refresh_drive();
    }

    /// The folder new files and folders go into.
    fn drive_folder_here(&self) -> String {
        match &self.drive_state.view {
            DriveView::Folder(id) => id.clone(),
            DriveView::Trash => default_drive_folder_id(),
        }
    }

    /// The open folder, unless it is part of the read-only Messages folder.
    fn drive_upload_folder(&self) -> Option<String> {
        let folder = self.drive_folder_here();
        (!self.refuses_read_only(std::slice::from_ref(&folder))).then_some(folder)
    }

    /// True, having said so, if any of `ids` cannot be changed.
    fn refuses_read_only(&self, ids: &[String]) -> bool {
        let read_only = ids.iter().any(|id| self.virtual_drive.ids.contains(id));
        if read_only {
            toast(
                &self.ui,
                "The Messages folder is read-only.",
                NoticeTone::Info,
            );
        }
        read_only
    }

    /// True, having said so, if `folder` already shows a folder, or a file,
    /// called `name`.
    fn refuses_taken_name(&self, folder: &str, name: &str, is_folder: bool) -> bool {
        let taken = name_taken(
            &self.source.drive_data(&self.virtual_drive),
            folder,
            name,
            is_folder,
        );
        if taken {
            let what = if is_folder { "folder" } else { "file" };
            let text = format!("There is already a {what} called \u{201c}{name}\u{201d} here.");
            toast(&self.ui, &text, NoticeTone::Error);
        }
        taken
    }

    /// Like `refuses_taken_name`, for the item `id`, which may keep its own name.
    fn refuses_rename(&self, id: &str, name: &str) -> bool {
        let data = self.source.drive_data(&self.virtual_drive);
        let known = known_folders(&data);
        let (place, old, is_folder) = match data.files.iter().find(|file| file.id == id) {
            Some(file) => (model::container_of(file, &known), &file.name, false),
            None => match known.get(id) {
                Some(folder) => (model::parent_of(folder, &known), &folder.name, true),
                None => return false,
            },
        };
        old != name && self.refuses_taken_name(&place, name, is_folder)
    }

    /// A file or folder dropped on the window goes into the open folder, and only
    /// on the Drive screen, outside the trash.
    pub(crate) fn dropped_file(&mut self, path: PathBuf) {
        let on_drive = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<ShellBridge>().get_route() == Route::Drive);
        if !on_drive || matches!(self.drive_state.view, DriveView::Trash) || !self.can_transfer() {
            return;
        }
        let Some(folder) = self.drive_upload_folder() else {
            return;
        };
        // `metadata` follows a link, so a dropped link is judged by what it points at,
        // as a picked file is.
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => self.upload_drive_folder(path, folder),
            Ok(meta) if meta.is_file() => self.upload_drive_files(vec![path], folder),
            _ => {}
        }
    }

    /// A Drive or Messages file's name and where its bytes are.
    pub(super) fn drive_file_source(&self, id: &str) -> Option<(String, UploadedAttachment)> {
        let data = self.source.drive_data(&self.virtual_drive);
        let file = data.files.iter().find(|file| file.id == id)?;
        Some((
            file.name.clone(),
            file.file.as_ref().and_then(reference_of)?,
        ))
    }

    pub(super) fn can_transfer(&self) -> bool {
        if self.vault.is_none() {
            toast(
                &self.ui,
                "This is demo data, so it can't be changed.",
                NoticeTone::Info,
            );
            return false;
        }
        if self.status.offline() {
            toast(
                &self.ui,
                "Files need the server. Try again once you are online.",
                NoticeTone::Warning,
            );
            return false;
        }
        true
    }

    /// Whether a file's contents can be had now: from this device, or from the
    /// server. Says why when they cannot.
    pub(super) fn can_fetch(&self, reference: &UploadedAttachment) -> bool {
        if self.vault.is_none() || !self.status.offline() {
            return self.can_transfer();
        }
        let held = self
            .drive_state
            .held
            .whole(reference.attachment_id, reference.chunk_count);
        if !held {
            toast(&self.ui, NOT_HELD, NoticeTone::Warning);
        }
        held
    }

    fn pick_files_to_upload(&self) {
        if !self.can_transfer() {
            return;
        }
        let Some(folder) = self.drive_upload_folder() else {
            return;
        };
        let _ = slint::spawn_local(async move {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_title("Upload files")
                .pick_files()
                .await
            else {
                return;
            };
            let paths = files.iter().map(|file| file.path().to_path_buf()).collect();
            with_controller(|controller| controller.upload_drive_files(paths, folder));
        });
    }

    fn pick_folder_to_upload(&self) {
        if !self.can_transfer() {
            return;
        }
        let Some(folder) = self.drive_upload_folder() else {
            return;
        };
        let _ = slint::spawn_local(async move {
            let Some(dir) = rfd::AsyncFileDialog::new()
                .set_title("Upload a folder")
                .pick_folder()
                .await
            else {
                return;
            };
            let path = dir.path().to_path_buf();
            with_controller(|controller| controller.upload_drive_folder(path, folder));
        });
    }

    /// Queues each file, with a thumbnail made first for a picture.
    pub(crate) fn upload_drive_files(&self, paths: Vec<PathBuf>, folder: String) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            for path in paths {
                if let Err(error) = queue_upload(&vault, path.clone(), &folder).await {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    toast(
                        &ui,
                        &format!("Could not upload \"{name}\": {error}"),
                        NoticeTone::Error,
                    );
                }
            }
        });
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_upload_to_drive(&self, paths: Vec<PathBuf>, as_folder: bool) {
        let folder = self.drive_folder_here();
        if as_folder {
            for path in paths {
                self.upload_drive_folder(path, folder.clone());
            }
        } else {
            self.upload_drive_files(paths, folder);
        }
    }

    /// Recreates a folder's tree in the drive and queues every file in it.
    /// Folders already there are filled rather than made again.
    /// Links and anything that is not a plain file or folder are left out, so
    /// a link cannot lead the upload out of the chosen folder.
    fn upload_drive_folder(&self, dir: PathBuf, parent: String) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let top_name = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Folder".into());
            let listing = images::off_thread({
                let dir = dir.clone();
                move || list_tree(&dir)
            })
            .await;
            let Some(Tree {
                folders,
                files,
                skipped,
                unreadable: mut left_out,
            }) = listing
            else {
                toast(
                    &ui,
                    &format!("Could not read \"{top_name}\"."),
                    NoticeTone::Error,
                );
                return;
            };
            // Nothing in the folder itself could be listed, so there is nothing to make.
            if folders.is_empty() && files.is_empty() {
                if let Some((_, reason)) = left_out.first() {
                    toast(
                        &ui,
                        &format!("Could not read \"{top_name}\": {reason}"),
                        NoticeTone::Error,
                    );
                    return;
                }
            }
            let uploaded_name = top_name.clone();
            // One edit makes every missing folder, so none is missing when a file
            // lands, and looking inside it means two uploads cannot both make one.
            let (found, ids) = std::sync::mpsc::channel();
            let reply = vault.edit(move |ctx| {
                let existing: Vec<&CoreDriveFolder> = ctx.model.drive_folders().collect();
                let plan = plan_folders(
                    &existing,
                    &trash::hidden(ctx.model),
                    &parent,
                    &top_name,
                    &folders,
                );
                let writes = plan
                    .missing
                    .iter()
                    .map(|folder| {
                        ctx.editor.drive_folder(
                            &folder.id,
                            &CoreDriveFolderDraft {
                                name: folder.name.clone(),
                                parent_id: Some(folder.parent.clone()),
                                ..Default::default()
                            },
                        )
                    })
                    .collect();
                // The receiver is only gone if the whole upload was dropped.
                let _ = found.send(plan.ids);
                writes
            });
            match reply.await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    toast(
                        &ui,
                        &format!("Could not make the folders: {error}"),
                        NoticeTone::Error,
                    );
                    return;
                }
                Err(_) => return,
            }
            let Ok(ids) = ids.try_recv() else {
                return;
            };
            for relative in files {
                let above = relative.parent().map(Path::to_path_buf).unwrap_or_default();
                let queued = match ids.get(&above) {
                    Some(folder) => queue_upload(&vault, dir.join(&relative), folder).await,
                    None => Err("its folder could not be made".into()),
                };
                if let Err(error) = queued {
                    left_out.push((relative, error));
                }
            }
            if !left_out.is_empty() {
                with_controller(|controller| {
                    controller
                        .drive_state
                        .left_out
                        .add(&uploaded_name, &left_out);
                    controller.refresh_drive();
                });
            }
            if skipped > 0 {
                toast(
                    &ui,
                    &format!("{skipped} link or special file(s) were left out."),
                    NoticeTone::Warning,
                );
            }
        });
    }

    /// How many rows a menu covers: the selection when a listed row is one of
    /// several ticked, else just the row.
    fn drive_menu_count(&self, id: &str, in_list: bool) -> usize {
        let picked = &self.drive_state.selection.picked;
        if in_list && picked.len() > 1 && picked.contains(id) {
            picked.len()
        } else {
            1
        }
    }

    fn drive_actions(&self, id: &str, in_list: bool) -> Vec<(DriveAction, String)> {
        let count = self.drive_menu_count(id, in_list);
        let locked = &self.virtual_drive.ids;
        if count > 1 {
            let read_only = self
                .drive_state
                .selection
                .picked
                .iter()
                .any(|id| locked.contains(id));
            let mut offered = actions::picked_actions(count);
            if read_only {
                offered.retain(|(action, _)| action.reads_only());
            }
            return offered;
        }
        let data = self.source.drive_data(&self.virtual_drive);
        let folder = data.folders.iter().find(|folder| folder.id == id);
        if locked.contains(id) {
            let conversation = self.virtual_drive.conversation_of(id).is_some();
            return actions::locked_actions(folder.is_some(), conversation, in_list)
                .into_iter()
                .map(|(action, label)| (action, label.to_string()))
                .collect();
        }
        let subject = folder.map(|folder| FolderSubject {
            top_level: model::is_top_level(&data.folders, &data.hidden, id),
            coloured: folder
                .color
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty()),
        });
        actions::item_actions(subject, in_list)
            .into_iter()
            .map(|(action, label)| (action, label.to_string()))
            .collect()
    }

    /// `in_list` says which menu was used, since a rename is typed where it was asked for.
    fn drive_action_chosen(&mut self, id: String, index: usize, in_list: bool) {
        let Some((action, _)) = self.drive_actions(&id, in_list).into_iter().nth(index) else {
            return;
        };
        let ids = if self.drive_menu_count(&id, in_list) > 1 {
            self.picked_drive_items()
        } else {
            vec![id.clone()]
        };
        match action {
            DriveAction::Open if in_list => self.open_drive_row(id),
            DriveAction::Open => self.select_drive_view(&id),
            DriveAction::NewSubfolder => self.add_drive_subfolder(id),
            DriveAction::Download => self.download_drive_items(ids),
            DriveAction::Properties => {
                let one = self.drive_menu_count(&id, in_list) == 1;
                self.drive_state.inspected = one.then_some(id);
                self.set_drive_info(true);
            }
            DriveAction::Rename if in_list => {
                self.drive_state.renaming.clear();
                self.drive_state.renaming_row = id;
                self.refresh_drive();
            }
            DriveAction::Rename => {
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_sidebar_open(true);
                }
                self.drive_state.adding_under.clear();
                self.drive_state.renaming = id;
                self.refresh_drive();
            }
            DriveAction::MoveTo => {
                self.drive_state.move_ids = ids;
                self.drive_state.move_request += 1;
                self.refresh_drive();
            }
            DriveAction::Colour => self.open_drive_colour(id),
            DriveAction::ClearColour => self.set_drive_colour(id, None),
            DriveAction::Select => self.pick_drive_row(id, false),
            DriveAction::Trash => self.ask_trash_drive(ids),
            DriveAction::CopyToDrive => self.copy_message_file(&id),
            DriveAction::ShowConversation => {
                let conversation = self.virtual_drive.conversation_of(&id).map(String::from);
                if let Some(conversation) = conversation {
                    self.go_to(Route::Chats);
                    self.open_chat(&conversation);
                }
            }
        }
    }

    /// A new drive file over the same stored blob, so nothing is uploaded again.
    fn copy_message_file(&mut self, id: &str) {
        let Some(file) = self.virtual_drive.files.iter().find(|file| file.id == id) else {
            return;
        };
        let mut draft = file.draft();
        draft.folder_id = default_drive_folder_id();
        let copy = new_id();
        let renames = Renames::default();
        let ui = self.ui.clone();
        self.write(
            "copy to drive",
            {
                let renames = renames.clone();
                move |ctx| renames.keep_apart(ctx, vec![ctx.editor.drive_file(&copy, &draft)?])
            },
            move |error| match error {
                Some(_) => report(&ui, "copy it")(error),
                None => toast(
                    &ui,
                    &format!("Copied to Drive.{}", renames.text()),
                    NoticeTone::Success,
                ),
            },
        );
    }

    fn set_drive_info(&mut self, open: bool) {
        if self.prefs.drive_info != open {
            self.prefs.drive_info = open;
            self.save_prefs();
        }
        self.refresh_drive();
    }

    fn toggle_drive_info(&mut self) {
        self.drive_state.inspected = None;
        self.set_drive_info(!self.prefs.drive_info);
    }

    /// Opens the folder holding what the pane describes, keeping it marked there.
    fn show_drive_info_place(&mut self) {
        let Some((id, place)) = self.drive_state.info_place.clone() else {
            return;
        };
        self.select_drive_view(&place);
        self.drive_state.cursor.set(&id);
        self.refresh_drive();
    }

    /// The ticked rows, leaving out what a ticked folder already holds.
    fn picked_drive_items(&self) -> Vec<String> {
        let state = &self.drive_state;
        let data = self.source.drive_data(&self.virtual_drive);
        model::outermost(
            &data.files,
            &data.folders,
            &data.hidden,
            &state.selection.ordered(&state.listed),
        )
    }

    /// A plain click opens a folder and marks a file. With a modifier, or once
    /// anything is ticked, it ticks instead.
    fn press_drive_row(&mut self, id: String, command: bool, shift: bool) {
        let state = &mut self.drive_state;
        state.inspected = None;
        if command || shift || !state.selection.is_empty() {
            let from = state.cursor.take();
            state
                .selection
                .press(&state.listed, from.as_deref(), &id, shift);
            state.cursor.set(&id);
            self.refresh_drive();
        } else if self
            .source
            .drive_data(&self.virtual_drive)
            .files
            .iter()
            .any(|file| file.id == id)
        {
            self.drive_state.cursor.set(&id);
            self.refresh_drive();
        } else {
            self.select_drive_view(&id);
        }
    }

    fn pick_drive_row(&mut self, id: String, shift: bool) {
        self.drive_state.inspected = None;
        let state = &mut self.drive_state;
        state.selection.press(&state.listed, None, &id, shift);
        state.cursor.set(&id);
        self.refresh_drive();
    }

    fn select_all_drive(&mut self) {
        self.drive_state.inspected = None;
        let state = &mut self.drive_state;
        state.selection.toggle_all(&state.listed);
        self.refresh_drive();
    }

    fn clear_drive_selection(&mut self) {
        self.drive_state.inspected = None;
        self.drive_state.selection.clear();
        self.refresh_drive();
    }

    /// Moves the keyboard's row, stopping at either end. With no row yet, any
    /// key starts at the top.
    fn move_drive_cursor(&mut self, delta: i32, ticking: bool) {
        self.go_to_drive_row(ticking, |cursor, listed| cursor.step(listed, delta));
    }

    fn jump_drive_cursor(&mut self, to_end: bool, ticking: bool) {
        self.go_to_drive_row(ticking, |cursor, listed| {
            if to_end {
                cursor.jump_to_last(listed);
            } else {
                cursor.jump_to_first(listed);
            }
        });
    }

    /// Moves the keyboard's row, ticking the rows on the way if asked.
    fn go_to_drive_row(&mut self, ticking: bool, go: impl FnOnce(&mut Cursor, &[String])) {
        let state = &mut self.drive_state;
        state.inspected = None;
        let from = state.cursor.id().map(str::to_string);
        go(&mut state.cursor, &state.listed);
        if let (true, Some(to)) = (ticking, state.cursor.id()) {
            let from = from.as_deref().unwrap_or(to);
            state.selection.stretch(&state.listed, from, to);
        }
        self.refresh_drive();
    }

    /// Goes to the row whose name is being typed. False when `text` types nothing.
    fn type_ahead_drive(&mut self, text: &str) -> bool {
        if !self.drive_state.type_ahead.press(text, Instant::now()) {
            return false;
        }
        let names: Vec<String> = {
            let data = self.source.drive_data(&self.virtual_drive);
            let files = data.files.iter().map(|file| (&file.id, &file.name));
            let folders = data.folders.iter().map(|folder| (&folder.id, &folder.name));
            let known: HashMap<&String, &String> = files.chain(folders).collect();
            let name = |id| {
                known
                    .get(id)
                    .map_or_else(String::new, |name| name.to_string())
            };
            self.drive_state.listed.iter().map(name).collect()
        };
        let state = &self.drive_state;
        let current = state
            .cursor
            .id()
            .and_then(|id| state.listed.iter().position(|row| row == id));
        if let Some(at) = state.type_ahead.find(&names, current) {
            self.go_to_drive_row(false, |cursor, listed| cursor.set(&listed[at]));
        }
        true
    }

    /// Renames the row the keyboard is on, when its menu would offer to.
    fn rename_drive_cursor(&mut self) {
        let Some(id) = self.drive_state.cursor.id().map(str::to_string) else {
            return;
        };
        let offered = self.drive_actions(&id, true);
        if let Some(index) = offered
            .iter()
            .position(|(action, _)| *action == DriveAction::Rename)
        {
            self.drive_action_chosen(id, index, true);
        }
    }

    /// Opens the folder holding the open one, with the keyboard on the one left.
    fn drive_up(&mut self) {
        let DriveView::Folder(open) = self.drive_state.view.clone() else {
            return;
        };
        let data = self.source.drive_data(&self.virtual_drive);
        let path = model::path_to(&data.folders, &data.hidden, &open);
        drop(data);
        let above = match path.as_slice() {
            [] => return,
            [_] => default_drive_folder_id(),
            [.., above, _] => above.id.clone(),
        };
        self.select_drive_view(&above);
        self.drive_state.cursor.set(&open);
        self.refresh_drive();
    }

    pub(super) fn focus_drive_search(&self) {
        self.with_drive(|bridge| bridge.set_search_request(bridge.get_search_request() + 1));
    }

    fn open_drive_cursor(&mut self) {
        if let Some(id) = self.drive_state.cursor.id().map(str::to_string) {
            self.open_drive_row(id);
        }
    }

    fn press_drive_cursor(&mut self) {
        // A space inside a name being typed is part of it.
        if self.drive_state.type_ahead.is_active(Instant::now()) {
            self.type_ahead_drive(" ");
            return;
        }
        if let Some(id) = self.drive_state.cursor.id().map(str::to_string) {
            self.pick_drive_row(id, false);
        }
    }

    /// The Delete key: the ticked rows, else the row the keyboard is on.
    fn trash_picked_drive(&mut self) {
        let mut ids = self.picked_drive_items();
        if ids.is_empty() {
            ids.extend(self.drive_state.cursor.id().map(str::to_string));
        }
        if !ids.is_empty() {
            self.ask_trash_drive(ids);
        }
    }

    fn bulk_move_drive(&mut self, target: String) {
        let ids = self.picked_drive_items();
        self.drive_state.selection.clear();
        self.move_drive_items(ids, target);
    }

    /// A new folder in the open one, holding what was ticked.
    fn bulk_move_drive_new(&mut self, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if self.refuses_taken_name(&self.drive_folder_here(), &name, true) {
            return;
        }
        let ids = self.picked_drive_items();
        self.drive_state.selection.clear();
        let parent = match &self.drive_state.view {
            DriveView::Folder(id) if *id != default_drive_folder_id() => Some(id.clone()),
            _ => None,
        };
        if self.refuses_read_only(&ids)
            || parent.iter().any(|id| self.virtual_drive.ids.contains(id))
        {
            self.refresh_drive();
            return;
        }
        let folder = new_id();
        let places = places(&self.source.drive_data(&self.virtual_drive), &ids, &folder);
        let message = moved_text(places.len(), &name);
        let made = folder.clone();
        let renames = Renames::default();
        let renaming = renames.clone();
        self.write(
            "move to a new folder",
            move |ctx| {
                let draft = CoreDriveFolderDraft {
                    name,
                    parent_id: parent.clone(),
                    ..Default::default()
                };
                let mut writes = vec![ctx.editor.drive_folder(&folder, &draft)?];
                // The new folder is not in the model yet, so loops are judged by its parent.
                let judged_by = parent.unwrap_or_else(default_drive_folder_id);
                writes.extend(drive_move_writes(ctx, &ids, &folder, &judged_by)?);
                renaming.keep_apart(ctx, writes)
            },
            report_move(
                &self.ui,
                "move them",
                message,
                renames.clone(),
                Box::new(move |ctx| {
                    let mut writes = move_back_writes(ctx, &places, &made, &renames.all())?;
                    writes.extend(trash_if_emptied(ctx, &places, &made)?);
                    Ok(writes)
                }),
            ),
        );
        self.refresh_drive();
    }

    fn bulk_download_drive(&mut self) {
        let ids = self.picked_drive_items();
        self.download_drive_items(ids);
    }

    /// One file keeps its own "Saved name" message; anything else is a batch.
    fn download_drive_items(&mut self, ids: Vec<String>) {
        let single_file = match ids.as_slice() {
            [id] => self
                .source
                .drive_data(&self.virtual_drive)
                .files
                .iter()
                .any(|file| file.id == *id),
            _ => false,
        };
        if single_file {
            self.download_drive_file(ids[0].clone());
        } else {
            self.download_drive_batch(ids);
        }
    }

    /// The new folder is named in the sidebar, so its parent has to be showing there.
    fn add_drive_subfolder(&mut self, id: String) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_sidebar_open(true);
        }
        let ancestors: Vec<String> = {
            let data = self.source.drive_data(&self.virtual_drive);
            model::path_to(&data.folders, &data.hidden, &id)
                .into_iter()
                .map(|crumb| crumb.id)
                .collect()
        };
        self.drive_state.expanded.extend(ancestors);
        self.drive_state.renaming.clear();
        self.drive_state.adding_under = id;
        self.refresh_drive();
    }

    fn stored_drive_colour(&self, id: &str) -> Option<String> {
        let data = self.source.drive_data(&self.virtual_drive);
        data.folders
            .iter()
            .find(|folder| folder.id == id)
            .and_then(|folder| folder.color.clone())
    }

    fn open_drive_colour(&mut self, id: String) {
        let current = self
            .stored_drive_colour(&id)
            .unwrap_or_default()
            .to_lowercase();
        self.drive_state.colouring = Some(id);
        self.show_colours(DialogOwner::Drive, &current);
    }

    pub(super) fn close_drive_colour(&mut self) {
        self.drive_state.colouring = None;
        self.close_colours(DialogOwner::Drive);
    }

    pub(super) fn pick_drive_colour(&mut self, picked: String) {
        let Some(id) = self.drive_state.colouring.clone() else {
            return;
        };
        self.close_drive_colour();
        let unchanged = self
            .stored_drive_colour(&id)
            .is_some_and(|stored| stored.eq_ignore_ascii_case(&picked));
        if !unchanged {
            self.set_drive_colour(id, Some(picked));
        }
    }

    fn set_drive_colour(&mut self, id: String, color: Option<String>) {
        self.write(
            "colour a folder",
            move |ctx| {
                let Some(folder) = ctx.model.drive_folders().find(|folder| folder.id == id) else {
                    return Ok(Vec::new());
                };
                let mut draft = folder.draft();
                draft.color = color;
                Ok(vec![ctx.editor.drive_folder(&id, &draft)?])
            },
            report(&self.ui, "change the colour"),
        );
        self.refresh_drive();
    }

    pub(super) fn open_drive_row(&mut self, id: String) {
        let data = self.source.drive_data(&self.virtual_drive);
        let file = data.files.iter().find(|file| file.id == id).copied();
        let Some(file) = file else {
            drop(data);
            self.select_drive_view(&id);
            return;
        };
        let risky = file_opens_as_program(&file.name);
        drop(data);
        if risky {
            self.drive_state.pending = Some(Pending::Open(id));
            self.show_drive_confirm(
                "Open this file?",
                "This kind of file can run programs or change settings on your computer. Only open it if you trust where it came from.",
                "Open anyway",
            );
        } else {
            let (name, size) = (
                file.name.clone(),
                file.file.as_ref().map_or(0, |f| f.byte_size),
            );
            match model::preview_kind(&name, size) {
                model::PreviewKind::External => self.open_drive_file(&id, false),
                kind => self.view_drive_file(id, name, kind, Duration::ZERO),
            }
        }
    }

    /// Shows a picture or a text file over the screen. A picture is fetched whole and
    /// checked first; a text file shows its start, which is never taken for the file.
    /// Nothing is fetched until `rest` has passed with the viewer still on the file.
    fn view_drive_file(
        &mut self,
        id: String,
        name: String,
        kind: model::PreviewKind,
        rest: Duration,
    ) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let data = self.source.drive_data(&self.virtual_drive);
        let entry = data
            .files
            .iter()
            .find(|file| file.id == id)
            .and_then(|file| file.file.clone());
        drop(data);
        let size = entry.as_ref().map_or(0, |entry| entry.byte_size);
        let Some(reference) = entry.as_ref().and_then(reference_of) else {
            toast(
                &self.ui,
                "This file cannot be opened on this device.",
                NoticeTone::Error,
            );
            return;
        };
        if !self.can_fetch(&reference) {
            return;
        }
        let request = VIEWER.fetch_add(1, Ordering::SeqCst) + 1;
        let media = match kind {
            model::PreviewKind::Media(media) => Some(media),
            _ => None,
        };
        self.drive_state.viewer_id = id.clone();
        self.drive_state.viewer_download = None;
        if let Some(ui) = self.ui.upgrade() {
            let bridge = ui.global::<DriveBridge>();
            bridge.set_viewer_name(name.clone().into());
            bridge.set_viewer_media(crate::media::screen_name(media).into());
            bridge.set_viewer_media_id(id.as_str().into());
            bridge.set_viewer_loading(media.is_none());
            bridge.set_viewer_fetched(0.0);
            bridge.set_viewer_failed(false);
            bridge.set_viewer_has_image(false);
            bridge.set_viewer_text("".into());
            bridge.set_viewer_note("".into());
            bridge.set_viewer_open(true);
        }
        self.show_drive_viewer_place();
        if media.is_some() && rest.is_zero() {
            self.start_media(id);
            return;
        }
        self.stop_media();
        if media.is_some() {
            slint::Timer::single_shot(rest, move || {
                with_controller(|controller| {
                    if VIEWER.load(Ordering::SeqCst) == request {
                        controller.start_media(id);
                    }
                });
            });
            return;
        }
        let fetch = async move {
            let viewed = match kind {
                model::PreviewKind::Image => {
                    let byte_limit = model::image_preview_limit(&name);
                    let decoder_name = name.clone();
                    let download = Uuid::new_v4();
                    with_controller(|controller| {
                        controller.drive_state.viewer_download = Some(download);
                        controller.remember_opening(download, &id);
                    });
                    match vault
                        .drive_download_as(download, name, reference, DownloadTarget::Open)
                        .await
                    {
                        Ok(Ok(path)) => {
                            let decoded = images::off_thread({
                                let path = path.clone();
                                move || {
                                    let bytes = crate::files::read_capped(&path, byte_limit)
                                        .ok()
                                        .flatten()?;
                                    images::decode_named(&bytes, &decoder_name, images::FULL)
                                        .ok()
                                        .map(images::to_pixels)
                                }
                            })
                            .await
                            .flatten();
                            // The copy was only for this; nothing stays decrypted on disk.
                            let _ = std::fs::remove_file(&path);
                            decoded.map_or(Viewed::Failed, Viewed::Image)
                        }
                        _ => Viewed::Failed,
                    }
                }
                _ => match vault
                    .drive_preview(reference, model::TEXT_PREVIEW_LIMIT)
                    .await
                {
                    Ok(Ok(bytes)) => {
                        let truncated = size > bytes.len() as u64;
                        match model::text_of(&bytes, truncated) {
                            Some(text) => Viewed::Text { text, truncated },
                            None => Viewed::Failed,
                        }
                    }
                    _ => Viewed::Failed,
                },
            };
            with_controller(|controller| {
                controller.finish_drive_viewer(request, viewed);
                // A text file is read without a transfer that would say it is here.
                controller.refresh_held_files();
            });
        };
        slint::Timer::single_shot(rest, move || {
            if VIEWER.load(Ordering::SeqCst) == request {
                let _ = slint::spawn_local(fetch);
            }
        });
    }

    /// The listed files the viewer can show, in order, with their names and how
    /// each is shown. Offline, only those on this device. Empty when the open file
    /// is not among them, as when it was opened from a message.
    fn viewable_drive_files(&self) -> Vec<(String, String, model::PreviewKind)> {
        let state = &self.drive_state;
        let on_drive = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<ShellBridge>().get_route() == Route::Drive);
        if !on_drive || !state.listed.contains(&state.viewer_id) {
            return Vec::new();
        }
        let data = self.source.drive_data(&self.virtual_drive);
        let files = files_by_id(&data);
        state
            .listed
            .iter()
            .filter_map(|id| {
                let file = files.get(id.as_str())?;
                let entry = file.file.as_ref()?;
                let kind = model::preview_kind(&file.name, entry.byte_size);
                let at_hand =
                    !self.status.offline() || *id == state.viewer_id || is_held(&state.held, entry);
                let shown = at_hand
                    && kind != model::PreviewKind::External
                    && !file_opens_as_program(&file.name)
                    && reference_of(entry).is_some();
                shown.then(|| (id.clone(), file.name.clone(), kind))
            })
            .collect()
    }

    /// Tells the open viewer how many files it steps through and where it is.
    pub(super) fn show_drive_viewer_place(&self) {
        if self.drive_state.viewer_id.is_empty() {
            return;
        }
        let files = self.viewable_drive_files();
        let at = files
            .iter()
            .position(|(id, ..)| *id == self.drive_state.viewer_id);
        self.with_drive(|bridge| {
            bridge.set_viewer_count(at.map_or(0, |_| files.len() as i32));
            bridge.set_viewer_index(at.unwrap_or(0) as i32);
        });
    }

    /// Shows the next or previous file, going round at either end.
    fn step_drive_viewer(&mut self, delta: i32) {
        let files = self.viewable_drive_files();
        let at = files
            .iter()
            .position(|(id, ..)| *id == self.drive_state.viewer_id);
        if let Some(at) = at {
            let next = (at as i32 + delta).rem_euclid(files.len() as i32);
            self.pick_drive_viewer(next as usize);
        }
    }

    /// Shows one of the files the viewer steps through, and moves the keyboard's
    /// row with it, so closing the viewer leaves the list at that file.
    fn pick_drive_viewer(&mut self, index: usize) {
        let Some((id, name, kind)) = self.viewable_drive_files().into_iter().nth(index) else {
            return;
        };
        if id == self.drive_state.viewer_id {
            return;
        }
        self.view_drive_file(id.clone(), name, kind, STEP_REST);
        if self.drive_state.viewer_id == id {
            self.drive_state.inspected = None;
            self.drive_state.cursor.set(&id);
            self.refresh_drive();
        }
    }

    fn finish_drive_viewer(&mut self, request: u32, viewed: Viewed) {
        if VIEWER.load(Ordering::SeqCst) != request {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<DriveBridge>();
        bridge.set_viewer_loading(false);
        match viewed {
            Viewed::Image(pixels) => {
                bridge.set_viewer_image(slint::Image::from_rgba8(pixels));
                bridge.set_viewer_has_image(true);
            }
            Viewed::Text { text, truncated } => {
                bridge.set_viewer_text(text.into());
                if truncated {
                    bridge.set_viewer_note("Showing the start of this file.".into());
                }
            }
            Viewed::Failed => bridge.set_viewer_failed(true),
        }
    }

    fn close_drive_viewer(&mut self) {
        VIEWER.fetch_add(1, Ordering::SeqCst);
        if !self.drive_state.viewer_id.is_empty() {
            self.stop_media();
        }
        self.drive_state.viewer_id.clear();
        self.drive_state.viewer_download = None;
        if let Some(ui) = self.ui.upgrade() {
            let bridge = ui.global::<DriveBridge>();
            bridge.set_viewer_open(false);
            bridge.set_viewer_image(slint::Image::default());
            bridge.set_viewer_has_image(false);
            bridge.set_viewer_text("".into());
        }
    }

    /// Decrypts a copy into a private folder and hands it to the system. A copy
    /// that can run programs is only opened when the person has `confirmed` it.
    fn open_drive_file(&mut self, id: &str, confirmed: bool) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let data = self.source.drive_data(&self.virtual_drive);
        let Some(file) = data.files.iter().find(|file| file.id == id) else {
            return;
        };
        let Some(reference) = file.file.as_ref().and_then(reference_of) else {
            toast(
                &self.ui,
                "This file cannot be opened on this device.",
                NoticeTone::Error,
            );
            return;
        };
        if !self.can_fetch(&reference) {
            return;
        }
        let name = file.name.clone();
        drop(data);
        let ui = self.ui.clone();
        let download = Uuid::new_v4();
        self.remember_opening(download, id);
        let _ = slint::spawn_local(async move {
            match vault
                .drive_download_as(download, name, reference, DownloadTarget::Open)
                .await
            {
                Ok(Ok(path)) => {
                    // The name can have changed since the caller looked at it.
                    let risky = path
                        .file_name()
                        .is_some_and(|name| file_runs_programs(&name.to_string_lossy()));
                    if risky && !confirmed {
                        if let Err(error) = std::fs::remove_file(&path) {
                            eprintln!("could not remove the unopened copy: {error}");
                        }
                        toast(
                            &ui,
                            "This file can run programs or change settings. Open it from the file list to confirm, or download it.",
                            NoticeTone::Warning,
                        );
                        return;
                    }
                    if let Err(error) = open::that_detached(&path) {
                        toast(
                            &ui,
                            &format!("Could not open the file: {error}"),
                            NoticeTone::Error,
                        );
                    }
                }
                Ok(Err(error)) => toast(
                    &ui,
                    &format!("Could not open the file: {error}"),
                    NoticeTone::Error,
                ),
                Err(_) => toast(&ui, DOWNLOAD_STOPPED, NoticeTone::Info),
            }
        });
    }

    pub(super) fn download_drive_file(&self, id: String) {
        if self.vault.is_none() {
            return;
        }
        let data = self.source.drive_data(&self.virtual_drive);
        let Some(file) = data.files.iter().find(|file| file.id == id) else {
            return;
        };
        let Some(reference) = file.file.as_ref().and_then(reference_of) else {
            toast(
                &self.ui,
                "This file cannot be downloaded on this device.",
                NoticeTone::Error,
            );
            return;
        };
        if !self.can_fetch(&reference) {
            return;
        }
        let name = file.name.clone();
        let modified_at = file.modified_at.clone();
        drop(data);
        let _ = slint::spawn_local(async move {
            let Some(dir) = rfd::AsyncFileDialog::new()
                .set_title("Save to")
                .pick_folder()
                .await
            else {
                return;
            };
            let save = Save {
                name,
                reference,
                modified_at,
                dir: dir.path().to_path_buf(),
            };
            with_controller(|controller| controller.save_files(vec![(Uuid::new_v4(), save)]));
        });
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_save_from_drive(&mut self, id: &str, dir: PathBuf) {
        let modified_at = self
            .source
            .drive_data(&self.virtual_drive)
            .files
            .iter()
            .find(|file| file.id == id)
            .and_then(|file| file.modified_at.clone());
        if let Some((name, reference)) = self.drive_file_source(id) {
            let save = Save {
                name,
                reference,
                modified_at,
                dir,
            };
            self.save_files(vec![(Uuid::new_v4(), save)]);
        }
    }

    /// Remembers what a download is for, if Drive lists the file and so can open
    /// it again.
    pub(super) fn remember_opening(&mut self, download: Uuid, file: &str) {
        if self.drive_file_source(file).is_some() {
            let wanted = Wanted::Open(file.to_string());
            self.drive_state.downloads.insert(download, wanted);
        }
    }

    /// Queues every file at once, each to be cancelled on its own, and says how
    /// they came out when the last has ended.
    fn save_files(&mut self, saves: Vec<(Uuid, Save)>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let waiting: Vec<(String, Reply<Result<PathBuf, VaultError>>)> = saves
            .into_iter()
            .map(|(id, save)| {
                self.drive_state
                    .downloads
                    .insert(id, Wanted::Save(save.clone()));
                let target = DownloadTarget::Export {
                    dir: save.dir,
                    modified_at: save.modified_at,
                };
                let reply = vault.drive_download_as(id, save.name.clone(), save.reference, target);
                (save.name, reply)
            })
            .collect();
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let mut result = BatchResult {
                total: waiting.len(),
                ..Default::default()
            };
            let alone = waiting.len() == 1;
            for (name, reply) in waiting {
                match reply.await {
                    Ok(Ok(path)) => {
                        result.saved += 1;
                        if alone {
                            let saved = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or(name);
                            toast(&ui, &format!("Saved {saved}"), NoticeTone::Success);
                        }
                    }
                    Ok(Err(error)) => {
                        result.failed += 1;
                        if alone {
                            toast(
                                &ui,
                                &format!("Could not save the file: {error}"),
                                NoticeTone::Error,
                            );
                        }
                    }
                    Err(_) => result.stopped = true,
                }
            }
            if !alone {
                toast(&ui, &result.text(), result.tone());
            } else if result.stopped {
                toast(&ui, DOWNLOAD_STOPPED, NoticeTone::Info);
            }
        });
    }

    /// Saves each file, and every file under each folder into a folder of the same
    /// name, recreating the tree. A file that fails is counted and the rest go on,
    /// but cancelling one stops them all, since only one is ever on screen to cancel.
    fn download_drive_batch(&self, ids: Vec<String>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let data = self.source.drive_data(&self.virtual_drive);
        let mut wanted: Vec<(Vec<String>, String)> = Vec::new();
        let mut dirs: Vec<Vec<String>> = Vec::new();
        for id in &ids {
            if data.files.iter().any(|file| file.id == *id) {
                wanted.push((Vec::new(), id.clone()));
            } else {
                let plan = model::export_plan(&data.folders, &data.files, &data.hidden, id);
                wanted.extend(plan.files.into_iter().map(|item| (item.dir, item.file_id)));
                dirs.extend(plan.dirs);
            }
        }
        let total = wanted.len();
        let offline = self.status.offline();
        let jobs: Vec<(Vec<String>, String, _, _, bool)> = wanted
            .into_iter()
            .filter_map(|(dir, id)| {
                let file = data.files.iter().find(|file| file.id == id)?;
                let entry = file.file.as_ref()?;
                let at_hand = !offline || is_held(&self.drive_state.held, entry);
                Some((
                    dir,
                    file.name.clone(),
                    reference_of(entry)?,
                    file.modified_at.clone(),
                    at_hand,
                ))
            })
            .collect();
        drop(data);
        if total == 0 && dirs.is_empty() {
            toast(
                &self.ui,
                "There is nothing there to download.",
                NoticeTone::Info,
            );
            return;
        }
        if offline && total > 0 && !jobs.iter().any(|(.., at_hand)| *at_hand) {
            toast(&self.ui, NONE_HELD, NoticeTone::Warning);
            return;
        }
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(base) = rfd::AsyncFileDialog::new()
                .set_title("Save to")
                .pick_folder()
                .await
            else {
                return;
            };
            let mut result = BatchResult {
                total,
                // A file whose stored entry this build cannot read has nothing to fetch.
                failed: total - jobs.len(),
                ..Default::default()
            };
            if !jobs.is_empty() {
                toast(
                    &ui,
                    &format!("Downloading {} file(s)\u{2026}", jobs.len()),
                    NoticeTone::Info,
                );
            }
            let place = |segments: &[String]| {
                let mut dir = base.path().to_path_buf();
                dir.extend(segments.iter().map(|part| safe_file_name(part)));
                dir
            };
            for segments in &dirs {
                match std::fs::create_dir_all(place(segments)) {
                    Ok(()) => result.folders_made += 1,
                    Err(_) => result.folders_failed += 1,
                }
            }
            for (segments, name, reference, modified_at, at_hand) in jobs {
                let id = Uuid::new_v4();
                let save = Save {
                    name: name.clone(),
                    reference: reference.clone(),
                    modified_at,
                    dir: place(&segments),
                };
                let target = DownloadTarget::Export {
                    dir: save.dir.clone(),
                    modified_at: save.modified_at.clone(),
                };
                with_controller(|controller| {
                    if !at_hand {
                        controller.list_unfetched(id, &save);
                    }
                    let downloads = &mut controller.drive_state.downloads;
                    downloads.insert(id, Wanted::Save(save));
                    controller.show_drive_transfers();
                });
                if !at_hand {
                    result.failed += 1;
                    continue;
                }
                match vault.drive_download_as(id, name, reference, target).await {
                    Ok(Ok(_)) => result.saved += 1,
                    Ok(Err(_)) => result.failed += 1,
                    Err(_) => {
                        result.stopped = true;
                        break;
                    }
                }
            }
            toast(&ui, &result.text(), result.tone());
        });
    }

    /// Lists a file that was not tried, as it could not be had offline, with those
    /// that failed, so that it can be retried like them.
    fn list_unfetched(&mut self, id: Uuid, save: &Save) {
        self.drive_state.transfers.push(TransferInfo {
            id,
            direction: Direction::Download,
            name: save.name.clone(),
            bytes_total: save.reference.byte_size,
            chunks_done: 0,
            chunks_total: save.reference.chunk_count,
            state: TransferState::Failed("Not on this device".into()),
        });
    }

    fn rename_drive_item(&mut self, id: String, name: String) {
        self.drive_state.renaming_row.clear();
        self.drive_state.renaming.clear();
        let name = name.trim().to_string();
        if name.is_empty() || self.refuses_rename(&id, &name) {
            self.refresh_drive();
            return;
        }
        self.write(
            "rename in drive",
            move |ctx| {
                if let Some(file) = ctx.model.drive_files().find(|file| file.id == id) {
                    if file.name == name {
                        return Ok(Vec::new());
                    }
                    let mut draft = file.draft();
                    draft.name = name;
                    return Ok(vec![ctx.editor.drive_file(&id, &draft)?]);
                }
                if let Some(folder) = ctx.model.drive_folders().find(|folder| folder.id == id) {
                    if folder.name == name {
                        return Ok(Vec::new());
                    }
                    let mut draft = folder.draft();
                    draft.name = name;
                    return Ok(vec![ctx.editor.drive_folder(&id, &draft)?]);
                }
                Ok(Vec::new())
            },
            report(&self.ui, "rename it"),
        );
        self.refresh_drive();
    }

    fn move_drive_items(&mut self, ids: Vec<String>, target: String) {
        self.drive_state.move_ids.clear();
        if self.refuses_read_only(&ids) || self.refuses_read_only(std::slice::from_ref(&target)) {
            return;
        }
        let data = self.source.drive_data(&self.virtual_drive);
        let places = places(&data, &ids, &target);
        let name = known_folders(&data)
            .get(&target)
            .map_or("Drive", |folder| folder.name.as_str());
        let message = moved_text(places.len(), name);
        drop(data);
        if places.is_empty() {
            self.refresh_drive();
            return;
        }
        let moved_to = target.clone();
        let renames = Renames::default();
        let renaming = renames.clone();
        self.write(
            "move in drive",
            move |ctx| {
                let writes = drive_move_writes(ctx, &ids, &target, &target)?;
                renaming.keep_apart(ctx, writes)
            },
            report_move(
                &self.ui,
                "move it",
                message,
                renames.clone(),
                Box::new(move |ctx| move_back_writes(ctx, &places, &moved_to, &renames.all())),
            ),
        );
        self.refresh_drive();
    }

    pub(super) fn start_drive_drag(&mut self, id: String, in_list: bool) -> String {
        let ids = if in_list && self.drive_state.selection.picked.contains(&id) {
            self.picked_drive_items()
        } else {
            vec![id.clone()]
        };
        let label = match ids.as_slice() {
            [only] => {
                let data = self.source.drive_data(&self.virtual_drive);
                data.files
                    .iter()
                    .find(|file| file.id == *only)
                    .map(|file| file.name.clone())
                    .or_else(|| {
                        let known = known_folders(&data);
                        known.get(only).map(|folder| folder.name.clone())
                    })
                    .unwrap_or_default()
            }
            several => format!("{} items", several.len()),
        };
        self.drive_state.drag = Some(Drag {
            held: id,
            in_list,
            ids,
        });
        label
    }

    pub(super) fn can_drop_drive(&self, key: &str) -> bool {
        let Some(drag) = &self.drive_state.drag else {
            return false;
        };
        let data = self.source.drive_data(&self.virtual_drive);
        let target = drop_folder(key);
        !data.locked.contains(&target)
            && !drag.ids.iter().any(|id| data.locked.contains(id))
            && model::may_drop(&data.files, &data.folders, &data.hidden, &drag.ids, &target)
    }

    pub(super) fn drop_drive(&mut self, key: String) {
        if !self.can_drop_drive(&key) {
            return;
        }
        let Some(drag) = self.drive_state.drag.take() else {
            return;
        };
        if drag
            .ids
            .iter()
            .any(|id| self.drive_state.selection.picked.contains(id))
        {
            self.drive_state.selection.clear();
        }
        self.move_drive_items(drag.ids, drop_folder(&key));
    }

    fn start_adding_drive_folder(&mut self, under: String) {
        if under == ADD_HERE {
            if self.refuses_read_only(&[self.drive_folder_here()]) {
                return;
            }
            // Search results would hide the folder once it is made.
            self.drive_state.query.clear();
            self.drive_state.filters = Filters::default();
        } else if under != "top" {
            self.drive_state.expanded.insert(under.clone());
        }
        self.drive_state.renaming.clear();
        self.drive_state.renaming_row.clear();
        self.drive_state.adding_under = under;
        self.refresh_drive();
    }

    fn commit_new_drive_folder(&mut self, name: String) {
        let mut under = std::mem::take(&mut self.drive_state.adding_under);
        if under == ADD_HERE {
            under = self.drive_folder_here();
        }
        let name = name.trim().to_string();
        if !under.is_empty()
            && !name.is_empty()
            && !self.refuses_read_only(std::slice::from_ref(&under))
            && !self.refuses_taken_name(&drop_folder(&under), &name, true)
        {
            let parent = if under == "top" { None } else { Some(under) };
            let id = new_id();
            self.write(
                "add folder",
                move |ctx| {
                    Ok(vec![ctx.editor.drive_folder(
                        &id,
                        &CoreDriveFolderDraft {
                            name,
                            parent_id: parent,
                            ..Default::default()
                        },
                    )?])
                },
                report(&self.ui, "add the folder"),
            );
        }
        self.refresh_drive();
    }

    fn cancel_drive_naming(&mut self) {
        let state = &mut self.drive_state;
        state.renaming.clear();
        state.renaming_row.clear();
        state.adding_under.clear();
        self.refresh_drive();
    }

    fn show_drive_confirm(&self, title: &str, body: &str, confirm: &str) {
        self.ask(DialogOwner::Drive, title, body, confirm, true);
    }

    pub(super) fn close_drive_confirm(&mut self) {
        self.drive_state.pending = None;
        self.close_confirm(DialogOwner::Drive);
    }

    fn ask_trash_drive(&mut self, ids: Vec<String>) {
        if self.refuses_read_only(&ids) {
            return;
        }
        self.drive_state.pending = Some(Pending::Trash(ids));
        self.confirm_drive_dialog();
    }

    fn ask_purge_drive(&mut self, ids: Vec<String>, everything: bool) {
        let (title, body, confirm) = forever_prompt(everything);
        self.drive_state.pending = Some(Pending::Purge(ids));
        self.show_drive_confirm(title, body, confirm);
    }

    fn ask_empty_drive_trash(&mut self) {
        let ids: Vec<String> = self
            .source
            .drive_data(&self.virtual_drive)
            .trash
            .iter()
            .map(|item| item.id.clone())
            .collect();
        if !ids.is_empty() {
            self.ask_purge_drive(ids, true);
        }
    }

    /// Trashing is undoable, so it needs no question.
    pub(super) fn confirm_drive_dialog(&mut self) {
        let Some(pending) = self.drive_state.pending.take() else {
            return;
        };
        match pending {
            Pending::Trash(ids) => {
                let ids = to_trash(&self.source.drive_data(&self.virtual_drive), &ids);
                let what = match ids.len() {
                    1 => "Moved to the trash. It".to_string(),
                    count => format!("Moved {count} items to the trash. They"),
                };
                let trashed = ids.clone();
                self.drive_state.selection.clear();
                self.write(
                    "trash from drive",
                    move |ctx| trash_writes(ctx, &ids),
                    report_with_undo(
                        &self.ui,
                        "move it to the trash",
                        format!("{what} can be restored for 30 days."),
                        Box::new(move |ctx| {
                            restore_drive_writes(ctx, &trashed, &Renames::default())
                        }),
                    ),
                );
            }
            Pending::Purge(ids) => {
                self.write(
                    "delete from drive for good",
                    move |ctx| Ok(crate::app::trash_list::purge_writes(ctx, &ids)),
                    report(&self.ui, "delete it"),
                );
            }
            Pending::Open(id) => self.open_drive_file(&id, true),
            Pending::CancelUploads => {
                if let Some(vault) = &self.vault {
                    vault.drive_cancel_uploads();
                }
            }
        }
        self.close_drive_confirm();
        self.refresh_drive();
    }

    fn restore_drive_item(&self, id: String) {
        let renames = Renames::default();
        let renaming = renames.clone();
        let ui = self.ui.clone();
        self.write(
            "restore from drive",
            move |ctx| restore_drive_writes(ctx, &[id], &renaming),
            move |error| match error {
                Some(_) => report(&ui, "restore it")(error),
                None if renames.all().is_empty() => {}
                None => toast(
                    &ui,
                    &format!("Restored.{}", renames.text()),
                    NoticeTone::Success,
                ),
            },
        );
    }

    fn cancel_drive_transfer(&mut self, id: &str) {
        let Ok(id) = id.parse::<Uuid>() else {
            return;
        };
        // The vault has already dropped a failed download, and would not answer.
        let dropped =
            self.drive_state.transfers.iter().any(|info| {
                info.id == id && info.direction == Direction::Download && is_failed(info)
            });
        if dropped {
            self.forget_downloads(&[id]);
        } else if let Some(vault) = &self.vault {
            vault.drive_cancel(id);
        }
    }

    fn retry_drive_transfer(&mut self, id: &str) {
        let Ok(id) = id.parse::<Uuid>() else {
            return;
        };
        match self.drive_state.downloads.get(&id).cloned() {
            Some(Wanted::Save(save)) => {
                if self.can_fetch(&save.reference) {
                    self.retry_saves(vec![(id, save)]);
                }
            }
            Some(Wanted::Open(file)) => {
                let Some((_, reference)) = self.drive_file_source(&file) else {
                    toast(
                        &self.ui,
                        "This file is no longer in the drive.",
                        NoticeTone::Error,
                    );
                    return;
                };
                if self.can_fetch(&reference) {
                    self.forget_downloads(&[id]);
                    self.open_drive_row(file);
                }
            }
            None => {
                if let Some(vault) = &self.vault {
                    vault.drive_retry(id);
                }
            }
        }
    }

    /// Retries every failed upload, and every failed download that was to be saved.
    /// Those that were to be opened would all open at once.
    fn retry_drive_transfers(&mut self) {
        let offline = self.status.offline();
        let mut away = false;
        let mut saves = Vec::new();
        for info in self
            .drive_state
            .transfers
            .iter()
            .filter(|info| is_failed(info))
        {
            if info.direction == Direction::Upload {
                if let Some(vault) = &self.vault {
                    vault.drive_retry(info.id);
                }
            } else if let Some(Wanted::Save(save)) = self.drive_state.downloads.get(&info.id) {
                let Save { reference, .. } = save;
                let held = &self.drive_state.held;
                if offline && !held.whole(reference.attachment_id, reference.chunk_count) {
                    away = true;
                } else {
                    saves.push((info.id, save.clone()));
                }
            }
        }
        if !saves.is_empty() {
            self.retry_saves(saves);
        } else if away {
            toast(&self.ui, NONE_HELD, NoticeTone::Warning);
        }
    }

    fn retry_saves(&mut self, saves: Vec<(Uuid, Save)>) {
        // Shown as waiting at once, so a second press cannot save a file twice.
        for info in &mut self.drive_state.transfers {
            if saves.iter().any(|(id, _)| *id == info.id) {
                info.state = TransferState::Queued;
                info.chunks_done = 0;
            }
        }
        self.show_drive_transfers();
        self.save_files(saves);
    }

    fn forget_downloads(&mut self, ids: &[Uuid]) {
        let state = &mut self.drive_state;
        state.transfers.retain(|info| !ids.contains(&info.id));
        state.downloads.retain(|id, _| !ids.contains(id));
        self.show_drive_transfers();
    }

    /// Asks before cancelling uploads. With none, only failed downloads are left,
    /// and taking those off the list loses nothing.
    fn ask_clear_drive_transfers(&mut self) {
        let transfers = &self.drive_state.transfers;
        if !transfers
            .iter()
            .any(|info| info.direction == Direction::Upload)
        {
            let failed: Vec<Uuid> = transfers
                .iter()
                .filter(|info| is_failed(info))
                .map(|info| info.id)
                .collect();
            self.forget_downloads(&failed);
            return;
        }
        self.drive_state.pending = Some(Pending::CancelUploads);
        self.show_drive_confirm(
            "Delete all uploads?",
            "Everything waiting, running or failed is removed from the upload queue. Files on this computer and files already uploaded are kept.",
            "Delete all",
        );
    }

    fn clear_drive_transfer(&mut self, id: &str) {
        self.drive_state
            .transfers
            .retain(|info| info.id.to_string() != id);
        self.refresh_drive();
    }

    /// Reads what the account stores, for the line under the folders and the account menu.
    pub(super) fn refresh_drive_usage(&self) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let _ = slint::spawn_local(async move {
            let usage = match vault.attachment_usage().await {
                Ok(Ok(usage)) => usage,
                Ok(Err(error)) => {
                    eprintln!("storage usage: {error}");
                    return;
                }
                Err(_) => return,
            };
            let text = match usage.max_bytes {
                Some(max) => format!(
                    "{} of {} used",
                    model::format_size(usage.bytes),
                    model::format_size(max)
                ),
                None => format!("{} stored", model::format_size(usage.bytes)),
            };
            let (storage_text, fraction) = model::storage_summary(usage.bytes, usage.max_bytes);
            with_controller(|controller| {
                if let Some(ui) = controller.ui.upgrade() {
                    let shell = ui.global::<ShellBridge>();
                    shell.set_storage_text(storage_text.into());
                    shell.set_storage_limited(fraction.is_some());
                    shell.set_storage_fraction(fraction.unwrap_or(0.0));
                }
                controller.drive_state.usage = text;
                controller.refresh_drive();
            });
        });
    }

    pub(super) fn drive_event(&mut self, event: &VaultEvent) {
        if let VaultEvent::Transfer(info) = event {
            let done = info.state == TransferState::Done;
            self.on_drive_transfer(info.clone());
            if done {
                if info.direction == Direction::Download {
                    self.refresh_held_files();
                }
                if !self.status.offline() {
                    self.refresh_drive_usage();
                }
            }
        }
    }
}

/// Where `ids` could all be moved, with the folder they share ticked.
fn move_choices(data: &DriveData<'_>, ids: &[String], dark: bool) -> Vec<Choice> {
    if ids.is_empty() || ids.iter().any(|id| data.locked.contains(id)) {
        return Vec::new();
    }
    let known = known_folders(data);
    let files = files_by_id(data);
    let containers: HashSet<String> = ids
        .iter()
        .map(|id| match files.get(id.as_str()) {
            Some(file) => model::container_of(file, &known),
            None => known
                .get(id)
                .and_then(|folder| folder.parent_id.clone())
                .unwrap_or_else(default_drive_folder_id),
        })
        .collect();
    let current = (containers.len() == 1)
        .then(|| containers.into_iter().next())
        .flatten();
    model::targets(&data.folders, &data.hidden, ids)
        .into_iter()
        .filter(|target| !data.locked.contains(&target.id))
        .map(|target| Choice {
            key: target.id.as_str().into(),
            label: target.name.as_str().into(),
            depth: target.depth,
            current: current.as_deref() == Some(target.id.as_str()),
            tone: shown_tone(target.tone.as_deref(), dark),
            has_tone: target.tone.is_some(),
            ..Default::default()
        })
        .collect()
}

/// The folder a drop target names.
fn drop_folder(key: &str) -> String {
    if key == "top" {
        default_drive_folder_id()
    } else {
        key.to_string()
    }
}

/// Writes that put `ids` in `target`. A folder is checked against `judged_by`,
/// which differs from the target only when the target is being made in the same edit.
fn drive_move_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
    target: &str,
    judged_by: &str,
) -> Result<Vec<PendingWrite>, sealbook_core::CoreError> {
    let hidden = trash::hidden(ctx.model);
    let folders: Vec<&CoreDriveFolder> = ctx.model.drive_folders().collect();
    let files: HashMap<&str, &CoreDriveFile> = ctx
        .model
        .drive_files()
        .map(|file| (file.id.as_str(), file))
        .collect();
    let mut writes = Vec::new();
    for id in ids {
        if let Some(file) = files.get(id.as_str()) {
            if file.folder_id != target {
                let mut draft: CoreDriveFileDraft = file.draft();
                draft.folder_id = target.to_string();
                writes.push(ctx.editor.drive_file(id, &draft)?);
            }
        } else if let Some(folder) = folders.iter().find(|folder| folder.id == *id) {
            if !model::may_move_folder(&folders, &hidden, id, judged_by) {
                return Err(sealbook_core::CoreError::malformed(
                    "A folder cannot be moved into itself.",
                ));
            }
            let mut draft = folder.draft();
            if draft.parent_id.as_deref() != Some(target) {
                draft.parent_id = Some(target.to_string());
                writes.push(ctx.editor.drive_folder(id, &draft)?);
            }
        }
    }
    Ok(writes)
}

/// The picked items a trash acts on. What is inside a picked folder goes with it,
/// and one restore brings it all back in place.
fn to_trash(data: &DriveData<'_>, ids: &[String]) -> Vec<String> {
    model::outermost(&data.files, &data.folders, &data.hidden, ids)
}

fn trash_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
) -> Result<Vec<PendingWrite>, sealbook_core::CoreError> {
    ids.iter()
        .filter_map(|id| trash::trash(&ctx.editor, ctx.model, id, ctx.now).transpose())
        .collect()
}

/// The folder each of `ids` shows in, leaving out any already in `target`.
fn places(data: &DriveData<'_>, ids: &[String], target: &str) -> Vec<(String, String)> {
    let known = known_folders(data);
    let files = files_by_id(data);
    ids.iter()
        .filter_map(|id| {
            let place = match files.get(id.as_str()) {
                Some(file) => model::container_of(file, &known),
                None => model::parent_of(known.get(id)?, &known),
            };
            (place != target).then(|| (id.clone(), place))
        })
        .collect()
}

/// Whether `folder` shows a folder, or a file, called `name`.
fn name_taken(data: &DriveData<'_>, folder: &str, name: &str, is_folder: bool) -> bool {
    let known = known_folders(data);
    if is_folder {
        known
            .values()
            .any(|each| each.name == name && model::parent_of(each, &known) == folder)
    } else {
        data.files.iter().any(|file| {
            file.name == name
                && !data.hidden.contains(&file.id)
                && model::container_of(file, &known) == folder
        })
    }
}

/// What an edit had to rename, filled in as it is made so that its message can
/// say so and its undo can put it right.
#[derive(Clone, Default)]
struct Renames(Arc<Mutex<Vec<Renamed>>>);

impl Renames {
    fn keep_apart(
        &self,
        ctx: &EditContext<'_>,
        writes: Vec<PendingWrite>,
    ) -> Result<Vec<PendingWrite>, sealbook_core::CoreError> {
        let (writes, renamed) = keep_apart(ctx, writes)?;
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = renamed;
        Ok(writes)
    }

    fn all(&self) -> Vec<Renamed> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Follows the message that says what was done, so it starts with a space.
    fn text(&self) -> String {
        match self.all().as_slice() {
            [] => String::new(),
            [one] => format!(
                " \u{201c}{}\u{201d} was taken, so it is now \u{201c}{}\u{201d}.",
                one.from, one.to
            ),
            several => format!(
                " {} were given new names, as theirs were taken.",
                several.len()
            ),
        }
    }
}

/// Like `report_with_undo`, adding what had to be renamed to the message.
fn report_move(
    ui: &slint::Weak<AppWindow>,
    what: &'static str,
    message: String,
    renames: Renames,
    undo: EditFn,
) -> impl FnOnce(Option<String>) + 'static {
    let ui = ui.clone();
    move |error| {
        let message = format!("{message}{}", renames.text());
        report_with_undo(&ui, what, message, undo)(error);
    }
}

fn moved_text(count: usize, folder: &str) -> String {
    match count {
        1 => format!("Moved to \u{201c}{folder}\u{201d}."),
        _ => format!("Moved {count} items to \u{201c}{folder}\u{201d}."),
    }
}

/// The ids of what is directly in `folder`.
fn held_by(ctx: &EditContext<'_>, folder: &str) -> HashSet<String> {
    let root = default_drive_folder_id();
    let files = ctx.model.drive_files();
    let folders = ctx.model.drive_folders();
    files
        .filter(|file| file.folder_id == folder)
        .map(|file| file.id.clone())
        .chain(
            folders
                .filter(|each| each.id != root)
                .filter(|each| each.parent_id.as_deref().unwrap_or(&root) == folder)
                .map(|each| each.id.clone()),
        )
        .collect()
}

/// Writes that return each item to the folder `places` pairs it with, under the
/// name it had there, leaving any that has since been moved out of `moved_to`.
fn move_back_writes(
    ctx: &EditContext<'_>,
    places: &[(String, String)],
    moved_to: &str,
    renamed: &[Renamed],
) -> Result<Vec<PendingWrite>, sealbook_core::CoreError> {
    let root = default_drive_folder_id();
    let hidden = trash::hidden(ctx.model);
    let held = held_by(ctx, moved_to);
    let mut by_place: HashMap<&str, Vec<String>> = HashMap::new();
    for (id, place) in places.iter().filter(|(id, _)| held.contains(id)) {
        by_place.entry(place).or_default().push(id.clone());
    }
    let mut writes = Vec::new();
    for (place, ids) in by_place {
        let gone = hidden.contains(place) || ctx.model.get(place).is_none();
        if place != root && gone {
            return Err(sealbook_core::CoreError::malformed(
                "The folder it came from is no longer there.",
            ));
        }
        writes.extend(drive_move_writes(ctx, &ids, place, place)?);
    }
    let writes = give_back(ctx, writes, renamed)?;
    Ok(keep_apart(ctx, writes)?.0)
}

/// The writes that take `ids` out of the trash, which can have had their names
/// taken while they were in it.
fn restore_drive_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
    renames: &Renames,
) -> Result<Vec<PendingWrite>, sealbook_core::CoreError> {
    renames.keep_apart(ctx, restore_all_writes(ctx, ids)?)
}

/// The write that trashes `folder`, made to hold what `places` lists, unless
/// something else has been put in it.
fn trash_if_emptied(
    ctx: &EditContext<'_>,
    places: &[(String, String)],
    folder: &str,
) -> Result<Option<PendingWrite>, sealbook_core::CoreError> {
    let keeps_something = held_by(ctx, folder)
        .iter()
        .any(|id| !places.iter().any(|(moved, _)| moved == id));
    if keeps_something || trash::hidden(ctx.model).contains(folder) {
        return Ok(None);
    }
    trash::trash(&ctx.editor, ctx.model, folder, ctx.now)
}

fn files_by_id<'a>(data: &DriveData<'a>) -> HashMap<&'a str, &'a CoreDriveFile> {
    data.files
        .iter()
        .map(|file| (file.id.as_str(), *file))
        .collect()
}

fn known_folders<'a>(data: &DriveData<'a>) -> HashMap<String, &'a CoreDriveFolder> {
    let root = default_drive_folder_id();
    data.folders
        .iter()
        .filter(|folder| folder.id != root && !data.hidden.contains(&folder.id))
        .map(|folder| (folder.id.clone(), *folder))
        .collect()
}

/// Reads `path` for its thumbnail when it is a picture, then queues it.
async fn queue_upload(
    vault: &sealbook_vault::VaultHandle,
    path: PathBuf,
    folder: &str,
) -> Result<(), String> {
    let mime = thumbnail::mime_for(&path);
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_string();
    let preview = if mime.starts_with("image/") && mime != "image/svg+xml" {
        images::off_thread({
            let path = path.clone();
            move || {
                let bytes = crate::files::read_capped(&path, 64 * 1024 * 1024)
                    .ok()
                    .flatten()?;
                thumbnail::make_named(&bytes, &name)
            }
        })
        .await
        .flatten()
        .map(
            |(bytes, width, height)| sealbook_vault::transfers::DrivePreview {
                bytes,
                mime_type: "image/jpeg".into(),
                width,
                height,
            },
        )
    } else {
        None
    };
    let request = DriveUpload {
        path,
        folder_id: folder.to_string(),
        name: None,
        mime_type: mime.to_string(),
        preview,
    };
    match vault.drive_upload(request).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("The vault is not running.".into()),
    }
}

/// The folders and files under a chosen folder, relative to it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Tree {
    /// Parents come before the folders inside them.
    pub folders: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    /// Links and special files, which are never followed.
    pub skipped: usize,
    /// What could not be read, and why. The chosen folder itself is the empty path.
    pub unreadable: Vec<(PathBuf, String)>,
}

/// Finder's own metadata, which it writes beside files on macOS.
fn is_mac_sidecar(name: &OsStr) -> bool {
    name == ".DS_Store" || name.as_encoded_bytes().starts_with(b"._")
}

struct MissingFolder {
    id: String,
    name: String,
    parent: String,
}

struct FolderPlan {
    /// The drive folder for each directory, by its path under the chosen one.
    ids: HashMap<PathBuf, String>,
    /// Parents come before the folders inside them.
    missing: Vec<MissingFolder>,
}

/// Matches an uploaded tree to the drive folders under `parent` by name,
/// taking the oldest when several share one.
fn plan_folders(
    existing: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    parent: &str,
    top_name: &str,
    folders: &[PathBuf],
) -> FolderPlan {
    let root = default_drive_folder_id();
    let live: HashMap<&str, &CoreDriveFolder> = existing
        .iter()
        .filter(|folder| folder.id != root && !hidden.contains(&folder.id))
        .map(|folder| (folder.id.as_str(), *folder))
        .collect();
    let find = |name: &str, above: &str| {
        live.values()
            .filter(|folder| {
                let shown_in = folder
                    .parent_id
                    .as_deref()
                    .filter(|id| live.contains_key(id))
                    .unwrap_or(&root);
                // Stored names are trimmed when written.
                folder.name == name.trim() && shown_in == above
            })
            .min_by_key(|folder| (&folder.created_at, &folder.id))
            .map(|folder| folder.id.clone())
    };

    let mut plan = FolderPlan {
        ids: HashMap::new(),
        missing: Vec::new(),
    };
    let top = (PathBuf::new(), top_name.to_string());
    let below = folders.iter().map(|relative| {
        let name = relative
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        (relative.clone(), name)
    });
    for (relative, name) in std::iter::once(top).chain(below) {
        let above = match relative.parent() {
            Some(above) => match plan.ids.get(above) {
                Some(id) => id.clone(),
                None => continue,
            },
            None => parent.to_string(),
        };
        let id = find(&name, &above).unwrap_or_else(|| {
            let id = new_id();
            plan.missing.push(MissingFolder {
                id: id.clone(),
                name,
                parent: above,
            });
            id
        });
        plan.ids.insert(relative, id);
    }
    plan
}

/// Lists `root` without following links, and without reading special files
/// such as pipes and devices, which can block forever.
pub(crate) fn list_tree(root: &Path) -> Tree {
    let mut tree = Tree::default();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let listing = match std::fs::read_dir(root.join(&relative)) {
            Ok(listing) => listing,
            Err(error) => {
                tree.unreadable.push((relative, error.to_string()));
                continue;
            }
        };
        let mut entries = Vec::new();
        for entry in listing {
            match entry {
                Ok(entry) => entries.push(entry),
                Err(error) => tree.unreadable.push((relative.clone(), error.to_string())),
            }
        }
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = relative.join(entry.file_name());
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    tree.unreadable.push((path, error.to_string()));
                    continue;
                }
            };
            if kind.is_symlink() {
                tree.skipped += 1;
            } else if kind.is_dir() {
                tree.folders.push(path.clone());
                pending.push(path);
            } else if kind.is_file() {
                if !is_mac_sidecar(&entry.file_name()) {
                    tree.files.push(path);
                }
            } else {
                tree.skipped += 1;
            }
        }
    }
    tree.folders.sort_by_key(|path| path.components().count());
    tree
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<DriveBridge>();
    define_on!(bridge, controller);

    on!(on_select_view, |c, key| c.select_drive_view(&key));
    on!(on_toggle_expanded, |c, id| c.toggle_drive_expanded(&id));
    on!(on_go_home, |c| c.drive_home());
    on!(on_set_search, |c, query| c.set_drive_search(query.into()));
    on!(on_pick_sort, |c, row| c.pick_drive_sort(slint_index(row)));
    on!(on_sort_by, |c, column| c.sort_drive_by(&column));
    on!(on_set_search_scope, |c, everywhere| c
        .set_drive_search_scope(everywhere));
    on!(on_pick_filter, |c, key, entry| c
        .pick_drive_filter(&key, slint_index(entry)));
    on!(on_clear_filters, |c| c.clear_drive_filters());
    on!(on_set_grid, |c, grid| c.set_drive_grid(grid));
    on!(on_upload_files, |c| c.pick_files_to_upload());
    on!(on_upload_folder, |c| c.pick_folder_to_upload());
    on!(on_start_add, |c, under| c
        .start_adding_drive_folder(under.into()));
    on!(on_commit_add, |c, name| c
        .commit_new_drive_folder(name.into()));
    on!(on_start_rename, |c, id| {
        c.drive_state.renaming_row = id.into();
        c.refresh_drive()
    });
    on!(on_commit_rename, |c, id, name| c
        .rename_drive_item(id.into(), name.into()));
    on!(on_cancel_naming, |c| c.cancel_drive_naming());
    on!(on_open_row, |c, id| c.open_drive_row(id.into()));
    on!(on_row_menu_chosen, |c, id, row| c.drive_action_chosen(
        id.into(),
        slint_index(row),
        true
    ));
    on!(on_folder_menu_chosen, |c, id, row| c.drive_action_chosen(
        id.into(),
        slint_index(row),
        false
    ));
    on!(on_download, |c, id| c.download_drive_items(vec![id.into()]));
    on!(on_toggle_info, |c| c.toggle_drive_info());
    on!(on_show_info_place, |c| c.show_drive_info_place());
    on!(on_move_to, |c, id, target| c
        .move_drive_items(vec![id.into()], target.into()));
    on!(on_move_chosen, |c, target| {
        let ids = std::mem::take(&mut c.drive_state.move_ids);
        c.drive_state.selection.clear();
        c.move_drive_items(ids, target.into())
    });
    on!(on_press_row, |c, id, command, shift| c.press_drive_row(
        id.into(),
        command,
        shift
    ));
    on!(on_pick_row, |c, id, shift| c
        .pick_drive_row(id.into(), shift));
    on!(on_select_all, |c| c.select_all_drive());
    on!(on_clear_selection, |c| c.clear_drive_selection());
    on!(on_move_cursor, |c, delta, ticking| c
        .move_drive_cursor(delta, ticking));
    on!(on_jump_cursor, |c, to_end, ticking| c
        .jump_drive_cursor(to_end, ticking));
    on!(on_type_ahead, |c, text| c.type_ahead_drive(&text));
    on!(on_rename_cursor, |c| c.rename_drive_cursor());
    on!(on_go_up, |c| c.drive_up());
    on!(on_rows_shown, |c, first, count| c.drive_rows_shown(
        first.max(0) as usize,
        count.max(0) as usize
    ));
    bridge.set_new_folder_shortcut(
        if cfg!(target_os = "macos") {
            "\u{21e7}\u{2318}N"
        } else {
            "Ctrl+Shift+N"
        }
        .into(),
    );
    on!(on_open_cursor, |c| c.open_drive_cursor());
    on!(on_press_cursor, |c| c.press_drive_cursor());
    on!(on_trash_picked, |c| c.trash_picked_drive());
    on!(on_bulk_move, |c, target| c.bulk_move_drive(target.into()));
    on!(on_bulk_move_new, |c, name| c
        .bulk_move_drive_new(name.into()));
    on!(on_bulk_download, |c| c.bulk_download_drive());
    on!(on_dismiss_notice, |c| {
        c.drive_state.left_out = LeftOut::default();
        c.refresh_drive()
    });
    on!(on_close_viewer, |c| c.close_drive_viewer());
    on!(on_step_viewer, |c, delta| c.step_drive_viewer(delta));
    on!(on_pick_viewer, |c, index| c
        .pick_drive_viewer(slint_index(index)));
    on!(on_download_viewer, |c| {
        let id = c.drive_state.viewer_id.clone();
        c.download_drive_file(id)
    });
    on!(on_open_viewer_external, |c| {
        let id = c.drive_state.viewer_id.clone();
        c.open_drive_file(&id, false)
    });
    on!(on_cancel_transfer, |c, id| c.cancel_drive_transfer(&id));
    on!(on_retry_transfer, |c, id| c.retry_drive_transfer(&id));
    on!(on_clear_transfer, |c, id| c.clear_drive_transfer(&id));
    on!(on_retry_transfers, |c| c.retry_drive_transfers());
    on!(on_ask_clear_transfers, |c| c.ask_clear_drive_transfers());
    on!(on_restore, |c, id| c.restore_drive_item(id.into()));
    on!(on_ask_purge, |c, id| c
        .ask_purge_drive(vec![id.into()], false));
    on!(on_ask_empty_trash, |c| c.ask_empty_drive_trash());

    for in_list in [true, false] {
        let shared = Rc::clone(controller);
        let offered = move |id: SharedString| shared.borrow().drive_actions(&id, in_list);
        if in_list {
            bridge.on_row_menu(move |id| actions_with_hints(offered(id), DriveAction::shortcut));
        } else {
            // The keys act on the list, so this menu names none.
            bridge.on_folder_menu(move |id| actions(offered(id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::lock_tests::headless_window;
    use super::super::ViewState;
    use super::*;
    use slint::Model;

    fn attachment(id: &str) -> CoreNoteAttachment {
        CoreNoteAttachment {
            id: id.into(),
            filename: "preview.png".into(),
            mime_type: "image/png".into(),
            byte_size: 10,
            width: None,
            height: None,
            adk: "key".into(),
            content_hash: "hash".into(),
            chunk_size: 10,
            chunk_count: 1,
            display_width: None,
            thumbnail: None,
            extra: "{}".into(),
        }
    }

    fn file(id: &str, preview: Option<CoreNoteAttachment>) -> CoreDriveFile {
        CoreDriveFile {
            id: id.into(),
            name: id.into(),
            folder_id: "folder".into(),
            file: None,
            preview,
            modified_at: None,
            created_at: None,
            updated_at: None,
            trashed_at: None,
            readable: true,
            raw: String::new(),
        }
    }

    /// A vault whose edits are applied on the spot.
    struct Edited {
        vault: sealbook_core::LocalVault,
        outbox: sealbook_core::Outbox,
        model: sealbook_vault::model::VaultModel,
    }

    impl Edited {
        /// Folders and files as `(id, where it is)`.
        fn with(folders: &[(&str, &str)], files: &[(&str, &str)]) -> Self {
            let vault = sealbook_core::LocalVault::default();
            let outbox = sealbook_core::Outbox::default();
            let model = sealbook_vault::model::VaultModel::rebuild(&vault, &outbox);
            let mut edited = Self {
                vault,
                outbox,
                model,
            };
            edited.edit(|ctx| {
                let mut writes = Vec::new();
                for (id, parent) in folders {
                    let draft = CoreDriveFolderDraft {
                        name: id.to_string(),
                        parent_id: Some(parent.to_string()),
                        ..Default::default()
                    };
                    writes.push(ctx.editor.drive_folder(id, &draft)?);
                }
                for (id, folder) in files {
                    let mut draft = file(id, None).draft();
                    draft.folder_id = folder.to_string();
                    draft.file = Some(attachment(id));
                    writes.push(ctx.editor.drive_file(id, &draft)?);
                }
                Ok(writes)
            });
            edited
        }

        fn try_edit(
            &mut self,
            build: impl FnOnce(&EditContext<'_>) -> Result<Vec<PendingWrite>, sealbook_core::CoreError>,
        ) -> Result<(), sealbook_core::CoreError> {
            let now = "2026-12-19T10:00:00Z";
            let writes = build(&EditContext {
                editor: sealbook_vault::edits::Editor::new(&self.vault, now),
                model: &self.model,
                now,
            })?;
            for write in writes {
                let id = write.id.clone();
                self.outbox = sealbook_core::outbox_push(&self.outbox, write);
                self.model.update(&self.vault, &self.outbox, &[id], false);
            }
            Ok(())
        }

        fn edit(
            &mut self,
            build: impl FnOnce(&EditContext<'_>) -> Result<Vec<PendingWrite>, sealbook_core::CoreError>,
        ) {
            self.try_edit(build).unwrap();
        }

        fn source(&self) -> Source {
            Source::Live(super::super::live::Live::new(std::sync::Arc::new(
                self.model.clone(),
            )))
        }

        fn move_to(&mut self, ids: &[&str], target: &str) -> Vec<(String, String)> {
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            let source = self.source();
            let moved = places(&source.drive_data(&VirtualDrive::default()), &ids, target);
            self.edit(|ctx| drive_move_writes(ctx, &ids, target, target));
            moved
        }

        /// Where everything outside the trash is, by id.
        fn layout(&self) -> Vec<(String, String)> {
            let hidden = trash::hidden(&self.model);
            let folders = self.model.drive_folders().map(|folder| {
                let parent = folder.parent_id.clone();
                (folder.id.clone(), parent.unwrap_or_default())
            });
            let files = self.model.drive_files();
            let mut all: Vec<_> = folders
                .chain(files.map(|file| (file.id.clone(), file.folder_id.clone())))
                .filter(|(id, _)| !hidden.contains(id))
                .collect();
            all.sort();
            all
        }
    }

    #[test]
    fn the_viewer_steps_through_the_listed_files_it_can_show() {
        let root = default_drive_folder_id();
        let names = ["d.txt", "c.zip", "b.sh", "a.png", "e.mp4"];
        let mut drive = Edited::with(&[("folder.png", &root)], &[]);
        drive.edit(|ctx| {
            names
                .iter()
                .map(|name| {
                    let mut draft = file(name, None).draft();
                    draft.folder_id = root.clone();
                    draft.file = Some(attachment(&new_id()));
                    ctx.editor.drive_file(name, &draft)
                })
                .collect()
        });
        let (_screen, ui) = headless_window();
        ui.global::<ShellBridge>().set_route(Route::Drive);
        let mut controller =
            Controller::new(&ui, drive.source(), None, None, ViewState::default(), false);
        controller.drive_home();
        assert_eq!(controller.viewable_drive_files().len(), 0);

        controller.drive_state.viewer_id = "d.txt".into();
        controller.refresh_drive();
        let files = controller.viewable_drive_files();
        let ids: Vec<&str> = files.iter().map(|(id, ..)| id.as_str()).collect();
        assert_eq!(ids, ["a.png", "d.txt", "e.mp4"]);
        let bridge = ui.global::<DriveBridge>();
        assert_eq!(bridge.get_viewer_count(), 3);
        assert_eq!(bridge.get_viewer_index(), 1);

        // Offline it steps through the open file and those on this device.
        let entry = |name: &str| {
            let files = controller
                .source
                .drive_data(&controller.virtual_drive)
                .files;
            let file = files.into_iter().find(|file| file.name == name).unwrap();
            file.file.clone().unwrap()
        };
        let (held, other) = (entry("e.mp4"), entry("a.png"));
        controller.drive_state.held = [
            (held.id.parse().unwrap(), held.chunk_count),
            (other.id.parse().unwrap(), other.chunk_count - 1),
        ]
        .into_iter()
        .collect();
        controller.on_vault_event(VaultEvent::Sync(sealbook_vault::SyncStatus::Offline));
        let files = controller.viewable_drive_files();
        let ids: Vec<&str> = files.iter().map(|(id, ..)| id.as_str()).collect();
        assert_eq!(ids, ["d.txt", "e.mp4"]);
        assert_eq!(bridge.get_viewer_count(), 2);
        assert_eq!(bridge.get_viewer_index(), 0);
        controller.refresh_drive();
        let marked: Vec<_> = bridge.get_rows().iter().filter(|row| row.offline).collect();
        assert_eq!(marked.len(), 1);
        assert_eq!(marked[0].name, "e.mp4");

        controller.drive_state.viewer_id = "from a message".into();
        controller.refresh_drive();
        assert_eq!(bridge.get_viewer_count(), 0);
    }

    #[test]
    fn undoing_a_move_returns_each_item_to_its_own_folder() {
        let root = default_drive_folder_id();
        let mut drive = Edited::with(
            &[("a", &root), ("b", "a"), ("target", &root)],
            &[("in-a", "a"), ("in-b", "b"), ("there", "target")],
        );
        let before = drive.layout();

        let moved = drive.move_to(&["a", "b", "in-b", "there"], "target");
        assert_eq!(moved.len(), 3, "what was already there did not move");
        assert_ne!(drive.layout(), before);
        drive.edit(|ctx| move_back_writes(ctx, &moved, "target", &[]));

        assert_eq!(drive.layout(), before);
    }

    #[test]
    fn undoing_a_move_leaves_what_was_moved_on_since() {
        let root = default_drive_folder_id();
        let mut drive = Edited::with(
            &[("a", &root), ("target", &root), ("later", &root)],
            &[("one", "a"), ("two", "a")],
        );
        let moved = drive.move_to(&["one", "two"], "target");
        drive.move_to(&["one"], "later");
        drive.edit(|ctx| move_back_writes(ctx, &moved, "target", &[]));

        let layout = drive.layout();
        assert!(layout.contains(&("one".into(), "later".into())));
        assert!(layout.contains(&("two".into(), "a".into())));
    }

    #[test]
    fn a_move_is_not_undone_into_a_folder_that_has_gone() {
        let root = default_drive_folder_id();
        let mut drive = Edited::with(&[("a", &root), ("target", &root)], &[("one", "a")]);
        let moved = drive.move_to(&["one"], "target");
        drive.edit(|ctx| {
            Ok(trash::trash(&ctx.editor, ctx.model, "a", ctx.now)?
                .into_iter()
                .collect())
        });

        assert!(drive
            .try_edit(|ctx| move_back_writes(ctx, &moved, "target", &[]))
            .is_err());
        assert!(drive.layout().contains(&("one".into(), "target".into())));
    }

    #[test]
    fn a_folder_made_for_a_move_goes_with_the_undo_unless_it_holds_more() {
        let root = default_drive_folder_id();
        for added in [false, true] {
            let mut drive = Edited::with(
                &[("a", &root), ("made", &root)],
                &[("one", "a"), ("two", "a")],
            );
            let moved = drive.move_to(&["one"], "made");
            if added {
                drive.move_to(&["two"], "made");
            }
            drive.edit(|ctx| {
                let mut writes = move_back_writes(ctx, &moved, "made", &[])?;
                writes.extend(trash_if_emptied(ctx, &moved, "made")?);
                Ok(writes)
            });

            let layout = drive.layout();
            assert!(layout.contains(&("one".into(), "a".into())));
            assert_eq!(layout.iter().any(|(id, _)| id == "made"), added);
        }
    }

    /// The name of each item outside the trash, by id.
    fn names(drive: &Edited) -> Vec<(String, String)> {
        let hidden = trash::hidden(&drive.model);
        let files = drive.model.drive_files();
        let mut all: Vec<_> = files
            .map(|file| (file.id.clone(), file.name.clone()))
            .filter(|(id, _)| !hidden.contains(id))
            .collect();
        all.sort();
        all
    }

    /// `one`, in folder `a`, and `two`, in the root, both called "x.txt".
    fn two_alike() -> Edited {
        let root = default_drive_folder_id();
        let mut drive = Edited::with(&[("a", &root)], &[("one", "a"), ("two", &root)]);
        drive.edit(|ctx| {
            ctx.model
                .drive_files()
                .map(|file| {
                    let mut draft = file.draft();
                    draft.name = "x.txt".into();
                    ctx.editor.drive_file(&file.id, &draft)
                })
                .collect()
        });
        drive
    }

    #[test]
    fn a_moved_file_is_numbered_if_its_name_is_taken_and_undo_gives_it_back() {
        let root = default_drive_folder_id();
        let mut drive = two_alike();
        let before = (drive.layout(), names(&drive));
        let places = [("one".to_string(), "a".to_string())];
        let renames = Renames::default();
        assert_eq!(renames.text(), "");
        drive.edit(|ctx| {
            let writes = drive_move_writes(ctx, &["one".into()], &root, &root)?;
            renames.keep_apart(ctx, writes)
        });
        assert_eq!(
            names(&drive),
            [
                ("one".into(), "x (2).txt".into()),
                ("two".into(), "x.txt".into())
            ]
        );
        assert_eq!(
            renames.text(),
            " \u{201c}x.txt\u{201d} was taken, so it is now \u{201c}x (2).txt\u{201d}."
        );

        drive.edit(|ctx| move_back_writes(ctx, &places, &root, &renames.all()));
        assert_eq!((drive.layout(), names(&drive)), before);
    }

    #[test]
    fn a_restored_file_is_numbered_if_its_name_was_taken_meanwhile() {
        let root = default_drive_folder_id();
        let mut drive = two_alike();
        let ids = ["two".to_string()];
        drive.edit(|ctx| trash_writes(ctx, &ids));
        drive.move_to(&["one"], &root);
        drive.edit(|ctx| restore_drive_writes(ctx, &ids, &Renames::default()));
        assert_eq!(
            names(&drive),
            [
                ("one".into(), "x.txt".into()),
                ("two".into(), "x (2).txt".into())
            ]
        );
    }

    #[test]
    fn a_taken_name_is_refused_for_a_rename_or_a_new_folder() {
        let root = default_drive_folder_id();
        let drive = Edited::with(
            &[("a", &root), ("b", &root), ("inner", "a")],
            &[("one", &root), ("two", &root), ("three", "a")],
        );
        let (_screen, ui) = headless_window();
        let controller =
            Controller::new(&ui, drive.source(), None, None, ViewState::default(), false);

        assert!(controller.refuses_rename("one", "two"));
        assert_eq!(
            ui.global::<ShellBridge>().get_toast_text(),
            "There is already a file called \u{201c}two\u{201d} here."
        );
        assert!(controller.refuses_rename("a", "b"));
        for (id, name) in [
            ("one", "one"),
            ("one", "three"),
            ("one", "a"),
            ("b", "inner"),
        ] {
            assert!(!controller.refuses_rename(id, name), "{id} to {name}");
        }
        assert!(controller.refuses_taken_name(&root, "a", true));
        assert!(!controller.refuses_taken_name(&root, "inner", true));
    }

    #[test]
    fn undoing_a_trash_puts_a_folder_and_a_picked_one_inside_it_back_in_place() {
        let root = default_drive_folder_id();
        let mut drive = Edited::with(
            &[("a", &root), ("b", "a")],
            &[("in-b", "b"), ("loose", &root)],
        );
        let before = drive.layout();
        let source = drive.source();
        let picked = ["a", "b", "in-b", "loose"].map(String::from);
        let ids = to_trash(&source.drive_data(&VirtualDrive::default()), &picked);
        assert_eq!(ids, ["a", "loose"]);

        drive.edit(|ctx| trash_writes(ctx, &ids));
        assert!(drive.layout().is_empty());
        drive.edit(|ctx| restore_drive_writes(ctx, &ids, &Renames::default()));

        assert_eq!(drive.layout(), before);
    }

    #[test]
    fn an_undo_is_offered_once_and_not_after_a_lock() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Live(Default::default()),
            None,
            None,
            ViewState::default(),
            false,
        );
        let shell = ui.global::<ShellBridge>();
        controller.offer_undo("Moved.", Box::new(|_| Ok(Vec::new())));
        assert_eq!(shell.get_toast_text(), "Moved.");
        assert_eq!(shell.get_toast_action_label(), "Undo");
        controller.run_undo();
        assert!(controller.undo.is_none());

        controller.offer_undo("Moved.", Box::new(|_| Ok(Vec::new())));
        controller.on_vault_event(VaultEvent::Locked);
        assert!(controller.undo.is_none());
        assert_eq!(shell.get_toast_action_label(), "");
    }

    #[test]
    fn a_folder_above_the_open_one_can_be_closed() {
        let folder = |id: &str, parent: Option<&str>| {
            let draft = CoreDriveFolderDraft {
                name: id.into(),
                parent_id: parent.map(str::to_string),
                ..Default::default()
            };
            let raw = sealbook_core::drive_folder_write(&draft, "2026-01-01T00:00:00Z").unwrap();
            sealbook_core::drive_folder_parse(id, &raw)
        };
        let mut data = crate::demo::data();
        data.drive_folders = vec![folder("outer", None), folder("inner", Some("outer"))];
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(data)),
            None,
            None,
            ViewState::default(),
            false,
        );
        let inner_listed = || {
            ui.global::<DriveBridge>()
                .get_folders()
                .iter()
                .any(|folder| folder.id == "inner")
        };

        controller.select_drive_view("inner");
        assert!(inner_listed(), "opening a folder shows the way to it");

        controller.toggle_drive_expanded("outer");
        assert!(!inner_listed());
        controller.refresh_drive();
        assert!(!inner_listed(), "a refresh keeps it closed");

        controller.select_drive_view("inner");
        assert!(inner_listed(), "opening it again shows the way once more");
    }

    #[test]
    fn opening_a_folder_shows_its_top_or_the_marked_file() {
        use slint::platform::WindowEvent;

        const WIDTH: usize = 1200;
        const HEIGHT: usize = 800;
        let folder = |id: &str| {
            let draft = CoreDriveFolderDraft {
                name: id.into(),
                ..Default::default()
            };
            let raw = sealbook_core::drive_folder_write(&draft, "2026-01-01T00:00:00Z").unwrap();
            sealbook_core::drive_folder_parse(id, &raw)
        };
        let mut data = crate::demo::data();
        data.drive_folders = vec![folder("one"), folder("two")];
        data.drive_files = ["one", "two"]
            .iter()
            .flat_map(|folder| {
                (10..70).map(move |n| CoreDriveFile {
                    folder_id: folder.to_string(),
                    ..file(&format!("{folder}-{n}"), None)
                })
            })
            .collect();
        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
        ui.global::<crate::AuthBridge>()
            .set_step(crate::AuthStep::Main);
        ui.global::<crate::ShellBridge>()
            .set_route(crate::Route::Drive);
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(data)),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.prefs.drive_info = false;
        let picture = || {
            let mut pixels = vec![slint::Rgb8Pixel::default(); WIDTH * HEIGHT];
            for _ in 0..3 {
                super::super::lock_tests::advance_time(std::time::Duration::from_secs(1));
                screen.request_redraw();
                screen.draw_if_needed(|renderer| {
                    renderer.render(&mut pixels, WIDTH);
                });
            }
            pixels
        };
        let scroll_down = || {
            ui.window().dispatch_event(WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(800.0, 500.0),
                delta_x: 0.0,
                delta_y: -900.0,
            });
            ui.window().dispatch_event(WindowEvent::PointerExited);
        };

        for grid in [false, true] {
            controller.prefs.drive_grid = grid;
            controller.select_drive_view("one");
            picture();
            controller.select_drive_view("two");
            let top_of_two = picture();
            controller.select_drive_view("one");
            let top_of_one = picture();
            scroll_down();
            assert!(picture() != top_of_one, "the wheel should scroll the list");

            controller.select_drive_view("two");
            assert!(picture() == top_of_two, "a folder should open at its top");

            // A search keeps the rows it shares with the folder, so the marked one can ask to show.
            controller.select_drive_view("one");
            controller.set_drive_search("two-".into());
            picture();
            controller.drive_state.info_place = Some(("two-60".into(), "two".into()));
            controller.show_drive_info_place();
            assert!(
                picture() != top_of_two,
                "a marked file should be scrolled to"
            );
        }
    }

    const WIDTH: usize = 1470;
    const HEIGHT: usize = 812;

    /// The Drive screen on the demo account, wired up and ready to be clicked.
    struct Screen {
        screen: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
        ui: AppWindow,
        controller: Shared,
    }

    impl Screen {
        fn open() -> Self {
            use slint::platform::WindowEvent;

            let (screen, ui) = headless_window();
            ui.show().unwrap();
            screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
            ui.window()
                .dispatch_event(WindowEvent::WindowActiveChanged(true));
            ui.global::<crate::AuthBridge>()
                .set_step(crate::AuthStep::Main);
            ui.global::<ShellBridge>().set_route(Route::Drive);
            let controller: Shared = Rc::new(std::cell::RefCell::new(Controller::new(
                &ui,
                Source::Demo(Box::new(crate::demo::data())),
                None,
                None,
                ViewState::default(),
                false,
            )));
            controller.borrow_mut().prefs.drive_info = false;
            wire(&ui, &controller);
            Self {
                screen,
                ui,
                controller,
            }
        }

        fn settle(&self) {
            let mut pixels = vec![slint::Rgb8Pixel::default(); WIDTH * HEIGHT];
            for _ in 0..3 {
                super::super::lock_tests::advance_time(Duration::from_millis(50));
                self.screen.request_redraw();
                self.screen.draw_if_needed(|renderer| {
                    renderer.render(&mut pixels, WIDTH);
                });
            }
        }

        fn key(&self, key: impl Into<SharedString>) {
            self.keys(&[], key);
        }

        fn keys(&self, held: &[slint::platform::Key], key: impl Into<SharedString>) {
            use slint::platform::WindowEvent;

            let window = self.ui.window();
            let text = key.into();
            for held in held {
                let text = SharedString::from(*held);
                window.dispatch_event(WindowEvent::KeyPressed { text });
            }
            window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            window.dispatch_event(WindowEvent::KeyReleased { text });
            for held in held {
                let text = SharedString::from(*held);
                window.dispatch_event(WindowEvent::KeyReleased { text });
            }
            self.settle();
        }

        fn cursor(&self) -> Option<String> {
            let controller = self.controller.borrow();
            controller.drive_state.cursor.id().map(str::to_string)
        }

        fn click(&self, x: f32, y: f32) {
            use slint::platform::{PointerEventButton, WindowEvent};

            let position = slint::LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                self.ui.window().dispatch_event(event);
            }
            self.settle();
        }
    }

    #[test]
    fn clicking_a_heading_sorts_by_it_and_again_reverses_it() {
        let drive = Screen::open();
        drive.controller.borrow_mut().prefs.drive_grid = false;
        drive.controller.borrow_mut().select_drive_view("projects");
        drive.settle();
        let sort = || drive.controller.borrow().prefs.drive_sort;

        for (x, first, second) in [
            (1276.0, "newest", "oldest"),
            (1225.0, "largest", "smallest"),
            (1086.0, "kind", "kind-desc"),
            (375.0, "name", "name-desc"),
        ] {
            drive.click(x, 98.0);
            assert_eq!(sort(), first);
            drive.click(x, 98.0);
            assert_eq!(sort(), second);
        }
        let bridge = drive.ui.global::<DriveBridge>();
        assert_eq!(bridge.get_sort_column(), "name");
        assert!(bridge.get_sort_down());
    }

    #[test]
    fn keys_move_tick_and_climb_through_folders() {
        use slint::platform::Key;

        let drive = Screen::open();
        drive.controller.borrow_mut().prefs.drive_grid = false;
        drive.controller.borrow_mut().drive_home();
        drive.settle();
        let listed = drive.controller.borrow().drive_state.listed.clone();
        let ticked = || drive.controller.borrow().picked_drive_items();

        drive.key(Key::End);
        assert_eq!(drive.cursor().as_ref(), listed.last());
        drive.key(Key::Home);
        assert_eq!(drive.cursor().as_ref(), listed.first());
        drive.keys(&[Key::Shift], Key::DownArrow);
        drive.keys(&[Key::Shift], Key::DownArrow);
        assert_eq!(ticked(), listed[..3]);
        drive.keys(&[Key::Shift], Key::UpArrow);
        assert_eq!(ticked(), listed[..2]);
        drive.key(Key::Escape);

        drive.key("p");
        assert_eq!(drive.cursor().as_deref(), Some("projects"));
        drive.keys(&[Key::Control], Key::DownArrow);
        let open = || drive.controller.borrow().drive_state.view.key();
        assert_eq!(open(), "projects");
        drive.keys(&[Key::Control], Key::UpArrow);
        assert_eq!(open(), default_drive_folder_id());
        assert_eq!(drive.cursor().as_deref(), Some("projects"));
    }

    #[test]
    fn the_list_has_the_keyboard_back_after_a_name_is_typed_or_dropped() {
        use slint::platform::Key;

        let drive = Screen::open();
        let bridge = drive.ui.global::<DriveBridge>();
        let shell = drive.ui.global::<ShellBridge>();
        for grid in [false, true] {
            drive.controller.borrow_mut().prefs.drive_grid = grid;
            drive.controller.borrow_mut().drive_home();
            drive.settle();

            drive.key(Key::Home);
            drive.key(Key::F2);
            assert_ne!(bridge.get_renaming_row(), "");
            drive.key("x");
            drive.key(Key::Escape);
            assert_eq!(bridge.get_renaming_row(), "");
            assert_eq!(shell.get_toast_text(), "", "nothing should be renamed");
            drive.key(Key::End);
            let last = drive.controller.borrow().drive_state.listed.last().cloned();
            assert_eq!(drive.cursor(), last);

            drive.key(Key::F2);
            drive.key(Key::Return);
            assert_eq!(bridge.get_renaming_row(), "");
            drive.key(Key::Home);
            assert_ne!(drive.cursor(), last);

            drive.keys(&[Key::Control, Key::Shift], "N");
            assert_eq!(bridge.get_adding_under(), ADD_HERE);
            drive.key(Key::Escape);
            assert_eq!(bridge.get_adding_under(), "");
            drive.key(Key::End);
            assert_eq!(drive.cursor(), last);
            shell.set_toast_text("".into());
        }
    }

    #[test]
    fn undo_by_key_needs_its_message_and_search_takes_the_keyboard() {
        use slint::platform::Key;

        let drive = Screen::open();
        drive.settle();
        let shell = drive.ui.global::<ShellBridge>();
        let undone = Rc::new(std::cell::Cell::new(0));
        shell.on_toast_action({
            let undone = Rc::clone(&undone);
            move || undone.set(undone.get() + 1)
        });
        drive.keys(&[Key::Control], "z");
        assert_eq!(undone.get(), 0);
        shell.set_toast_text("Moved.".into());
        shell.set_toast_action_label("Undo".into());
        drive.keys(&[Key::Control], "z");
        assert_eq!(undone.get(), 1);

        drive.controller.borrow().focus_drive_search();
        drive.settle();
        drive.key("q");
        assert_eq!(drive.ui.global::<DriveBridge>().get_query(), "q");
    }

    #[test]
    fn filters_picked_in_the_panel_last_until_taken_off_or_a_folder_opens() {
        let drive = Screen::open();
        drive.controller.borrow_mut().prefs.drive_grid = false;
        drive.controller.borrow_mut().select_drive_view("projects");
        drive.settle();
        let bridge = drive.ui.global::<DriveBridge>();
        let listed = || drive.controller.borrow().drive_state.listed.clone();
        let here = listed();

        drive.click(1276.0, 24.0);
        drive.click(1240.0, 118.0);
        assert_eq!(bridge.get_kind_picked(), 5, "PDFs should be pressed");
        assert_eq!(listed(), ["handbook", "invoice"]);
        drive.click(1126.0, 366.0);
        assert_eq!(bridge.get_size_picked(), 1, "the panel should stay open");
        assert_eq!(listed(), ["invoice"]);
        assert_eq!(bridge.get_filter_count(), 2);
        drive.key(slint::platform::Key::Escape);
        drive.key(slint::platform::Key::Home);
        assert_eq!(drive.cursor().as_deref(), Some("invoice"));

        drive.click(1408.0, 67.0);
        assert_eq!(bridge.get_size_picked(), 0, "its tag should be pressed");
        assert_eq!(listed(), ["handbook", "invoice"]);
        bridge.invoke_clear_filters();
        assert_eq!(listed(), here);
        bridge.invoke_pick_filter("kind".into(), 5);
        bridge.invoke_select_view("projects".into());
        assert_eq!(bridge.get_filter_count(), 0);
        assert_eq!(listed(), here);
    }

    #[test]
    fn where_to_search_is_picked_in_the_empty_box_which_then_takes_the_text() {
        let drive = Screen::open();
        drive.controller.borrow_mut().select_drive_view("projects");
        drive.settle();
        let bridge = drive.ui.global::<DriveBridge>();
        assert!(bridge.get_search_everywhere());

        drive.controller.borrow().focus_drive_search();
        // Until the box has widened.
        drive.settle();
        drive.settle();
        drive.click(800.0, 24.0);
        // The window reports a click on the menu as one outside the box.
        let shell = drive.ui.global::<ShellBridge>();
        shell.set_click_x(850.0);
        shell.set_click_y(89.0);
        shell.set_click_count(shell.get_click_count() + 1);
        drive.click(850.0, 89.0);
        assert!(
            !bridge.get_search_everywhere(),
            "the menu should be pressed"
        );
        drive.key("b");
        assert_eq!(bridge.get_query(), "b");
    }

    /// Fills the open folder with files named by number.
    fn fill(drive: &Screen, count: usize) {
        let mut data = crate::demo::data();
        data.drive_files = (0..count)
            .map(|n| CoreDriveFile {
                folder_id: "projects".into(),
                ..file(&format!("file-{n}"), Some(attachment("preview")))
            })
            .collect();
        data.drive_folders.retain(|folder| folder.id == "projects");
        let mut controller = drive.controller.borrow_mut();
        controller.source = Source::Demo(Box::new(data));
        controller.select_drive_view("projects");
    }

    #[test]
    fn a_long_list_shows_and_presses_the_files_scrolled_to() {
        use slint::platform::Key;

        let drive = Screen::open();
        for grid in [false, true] {
            drive.controller.borrow_mut().prefs.drive_grid = grid;
            fill(&drive, 2000);
            drive.settle();
            let shown = || drive.controller.borrow().drive_state.shown.clone();
            assert_eq!(shown().start, 0);
            assert!(shown().len() < 60, "only what fits should be made");

            drive.key(Key::End);
            assert!(shown().contains(&1999), "{:?}", shown());
            drive.key(Key::UpArrow);
            assert_ne!(drive.cursor().as_deref(), Some("file-1999"));
            // The last row, and in the grid the first tile of the last line.
            drive.click(450.0, HEIGHT as f32 - 40.0);
            let columns = if grid {
                drive.ui.global::<DriveBridge>().get_grid_columns()
            } else {
                1
            };
            let last = 1999 / columns * columns;
            assert_eq!(drive.cursor(), Some(format!("file-{last}")));

            drive.key(Key::Home);
            assert_eq!(shown().start, 0);
        }
    }

    #[test]
    fn old_thumbnails_are_let_go_but_not_those_near_the_screen() {
        let drive = Screen::open();
        fill(&drive, 1000);
        let mut controller = drive.controller.borrow_mut();
        controller.drive_rows_shown(0, 20);
        for n in 0..500 {
            let id = format!("file-{n}");
            let state = &mut controller.drive_state;
            state.thumbnail_order.push_back(id.clone());
            state.thumbnails.insert(id, SharedPixelBuffer::new(1, 1));
        }
        controller.refresh_drive_thumbnails();

        let state = &controller.drive_state;
        assert_eq!(state.thumbnails.len(), THUMBNAILS_KEPT);
        assert_eq!(state.thumbnail_order.len(), THUMBNAILS_KEPT);
        for (n, kept) in [(0, true), (39, true), (40, false), (499, true)] {
            assert_eq!(
                state.thumbnails.contains_key(&format!("file-{n}")),
                kept,
                "{n}"
            );
        }
        let rows = drive.ui.global::<DriveBridge>().get_rows();
        assert!(rows.row_data(0).unwrap().has_thumbnail);
        assert!(!rows.row_data(40).unwrap().has_thumbnail);
    }

    #[test]
    fn new_folder_in_the_new_menu_leaves_its_name_ready_to_type() {
        let drive = Screen::open();
        drive.controller.borrow_mut().select_drive_view("projects");
        let started = Rc::new(std::cell::Cell::new(false));
        let shared = Rc::clone(&drive.controller);
        drive.ui.global::<DriveBridge>().on_start_add({
            let started = Rc::clone(&started);
            move |under| {
                started.set(true);
                shared.borrow_mut().start_adding_drive_folder(under.into());
            }
        });

        drive.settle();
        drive.click(847.0, 24.0);
        drive.click(850.0, 61.0);

        assert!(started.get(), "the menu entry should be pressed");
        assert_eq!(
            drive.ui.global::<DriveBridge>().get_adding_under(),
            ADD_HERE,
            "the closing menu should not end the naming"
        );
    }

    #[test]
    fn leaving_a_folder_drops_the_new_one_being_named_in_it() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        let adding = || ui.global::<DriveBridge>().get_adding_under().to_string();

        controller.select_drive_view("projects");
        controller.start_adding_drive_folder(ADD_HERE.into());
        assert_eq!(adding(), ADD_HERE);
        assert_eq!(controller.drive_folder_here(), "projects");

        controller.drive_home();
        assert_eq!(adding(), "", "or it would be made in the folder now open");

        controller.virtual_drive.ids.insert("projects".into());
        controller.select_drive_view("projects");
        controller.start_adding_drive_folder(ADD_HERE.into());
        assert_eq!(adding(), "");
    }

    #[test]
    fn preview_references_come_from_one_pass_over_the_wanted_files() {
        let uuid = "7d6f4a4e-3f0b-4c0e-9c3a-0a1b2c3d4e5f";
        let mut data = crate::demo::data();
        data.drive_files = vec![
            file("with", Some(attachment(uuid))),
            file("without", None),
            file("unwanted", Some(attachment(uuid))),
            file("bad-id", Some(attachment("not-a-uuid"))),
        ];
        let source = Source::Demo(Box::new(data));
        let messages = VirtualDrive::default();
        let ids = ["with", "without", "bad-id", "missing"].map(String::from);

        let found = source.preview_references(&messages, &ids);

        assert_eq!(found.len(), 1);
        assert_eq!(found["with"].attachment_id.to_string(), uuid);
    }

    #[test]
    fn a_tree_lists_folders_before_what_is_in_them_and_skips_links() {
        let dir = std::env::temp_dir().join(format!("sealbook-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.as_path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("top.txt"), b"1").unwrap();
        std::fs::write(root.join("a/b/deep.txt"), b"2").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.join("out")).unwrap();
            std::os::unix::fs::symlink(root.join("a"), root.join("loop")).unwrap();
        }
        let tree = list_tree(root);
        assert_eq!(tree.folders, vec![PathBuf::from("a"), PathBuf::from("a/b")]);
        let mut files = tree.files.clone();
        files.sort();
        assert_eq!(
            files,
            vec![PathBuf::from("a/b/deep.txt"), PathBuf::from("top.txt")]
        );
        #[cfg(unix)]
        assert_eq!(tree.skipped, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_tree_says_which_folders_could_not_be_read() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("sealbook-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shut = dir.join("a/shut");
        std::fs::create_dir_all(&shut).unwrap();
        std::fs::write(dir.join("top.txt"), b"1").unwrap();
        std::fs::write(shut.join("lost.txt"), b"2").unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it all the same.
        let enforced = std::fs::read_dir(&shut).is_err();
        let tree = list_tree(&dir);
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(tree.files.contains(&PathBuf::from("top.txt")));
        if enforced {
            let paths: Vec<&PathBuf> = tree.unreadable.iter().map(|(path, _)| path).collect();
            assert_eq!(paths, [&PathBuf::from("a/shut")]);
        }

        let missing = list_tree(&dir);
        assert_eq!(missing.unreadable.len(), 1);
        assert_eq!(missing.unreadable[0].0, PathBuf::new());
    }

    #[test]
    fn a_tree_leaves_out_mac_sidecars_without_counting_them() {
        let dir = std::env::temp_dir().join(format!("sealbook-sidecars-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        for name in [
            ".DS_Store",
            "._top.txt",
            "top.txt",
            "a/.DS_Store",
            "a/._x",
            "a/.env",
        ] {
            std::fs::write(dir.join(name), b"1").unwrap();
        }
        let tree = list_tree(&dir);
        let mut files = tree.files.clone();
        files.sort();
        assert_eq!(
            files,
            vec![PathBuf::from("a/.env"), PathBuf::from("top.txt")]
        );
        assert_eq!(tree.skipped, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_uploaded_tree_fills_the_folders_already_there() {
        let folder = |id: &str, name: &str, parent: Option<&str>, created: &str| {
            let draft = CoreDriveFolderDraft {
                name: name.into(),
                parent_id: parent.map(str::to_string),
                ..Default::default()
            };
            let raw = sealbook_core::drive_folder_write(&draft, created).unwrap();
            sealbook_core::drive_folder_parse(id, &raw)
        };
        let early = "2026-01-01T00:00:00Z";
        let late = "2026-02-01T00:00:00Z";
        let stored = [
            folder("newer", "Photos", None, late),
            folder("older", "Photos", None, early),
            folder("sub", "2025", Some("older"), early),
            folder("binned", "2026", Some("older"), early),
            folder("elsewhere", "Raw", Some("newer"), early),
        ];
        let existing: Vec<&CoreDriveFolder> = stored.iter().collect();
        let hidden = HashSet::from(["binned".to_string()]);
        let tree = [
            PathBuf::from("2025"),
            PathBuf::from("2026"),
            PathBuf::from("Raw"),
            PathBuf::from("2025/Raw"),
        ];
        let plan = plan_folders(
            &existing,
            &hidden,
            &default_drive_folder_id(),
            "Photos",
            &tree,
        );

        assert_eq!(plan.ids[&PathBuf::new()], "older");
        assert_eq!(plan.ids[&PathBuf::from("2025")], "sub");
        let made: Vec<(&str, &str)> = plan
            .missing
            .iter()
            .map(|folder| (folder.name.as_str(), folder.parent.as_str()))
            .collect();
        assert_eq!(made, [("2026", "older"), ("Raw", "older"), ("Raw", "sub")]);
    }

    #[test]
    fn a_batch_says_what_was_saved_what_failed_and_if_it_was_stopped() {
        let files = |saved, failed, total, stopped| BatchResult {
            total,
            saved,
            failed,
            folders_made: 2,
            stopped,
            ..Default::default()
        };
        assert_eq!(files(3, 0, 3, false).text(), "Saved 3 file(s).");
        assert_eq!(files(2, 1, 3, false).text(), "Saved 2 of 3; 1 failed.");
        assert_eq!(
            files(3, 0, 10, true).text(),
            "Download stopped. Saved 3 of 10."
        );
        assert_eq!(
            files(3, 1, 10, true).text(),
            "Download stopped. Saved 3 of 10; 1 failed."
        );
        assert_eq!(files(0, 0, 0, false).text(), "Saved 2 folders.");

        let unmade = BatchResult {
            folders_failed: 1,
            ..files(3, 0, 3, false)
        };
        assert_eq!(
            unmade.text(),
            "Saved 3 file(s). 1 folder could not be made."
        );
        assert_eq!(unmade.tone(), NoticeTone::Warning);
        assert_eq!(files(3, 0, 3, false).tone(), NoticeTone::Success);
        assert_eq!(files(3, 0, 10, true).tone(), NoticeTone::Info);
        assert_eq!(files(2, 1, 3, false).tone(), NoticeTone::Warning);
        assert_eq!(files(0, 3, 3, false).tone(), NoticeTone::Error);
    }

    #[test]
    fn a_transfer_shows_its_progress_or_why_it_stopped() {
        let info = |state| TransferInfo {
            id: uuid::Uuid::nil(),
            direction: Direction::Upload,
            name: "a.bin".into(),
            bytes_total: 10,
            chunks_done: 1,
            chunks_total: 4,
            state,
        };
        let none = HashMap::new();
        let running = transfer_row(&info(TransferState::Running), &none);
        assert_eq!(running.status.as_str(), "25%");
        assert!(running.active && !running.failed);
        let failed = transfer_row(&info(TransferState::Failed("offline".into())), &none);
        let queue = [
            info(TransferState::Queued),
            info(TransferState::Failed("offline".into())),
        ];
        assert_eq!(transfer_summary(&queue), "2 uploads, 1 failed");
        assert_eq!(transfer_summary(&[]), "");
        assert!(failed.failed && failed.can_retry && !failed.active);
        assert_eq!(failed.status.as_str(), "offline");
    }

    #[test]
    fn the_viewer_shows_how_much_of_its_own_picture_has_arrived() {
        let (_screen, ui) = headless_window();
        let source = Source::Live(super::super::live::Live::default());
        let mut controller = Controller::new(&ui, source, None, None, ViewState::default(), false);
        let bridge = ui.global::<DriveBridge>();
        let info = |id, chunks_done| TransferInfo {
            id,
            direction: Direction::Download,
            name: "a.png".into(),
            bytes_total: 10,
            chunks_done,
            chunks_total: 4,
            state: TransferState::Running,
        };
        let shown = Uuid::new_v4();
        controller.drive_state.viewer_id = "file".into();
        controller.drive_state.viewer_download = Some(shown);
        controller.on_drive_transfer(info(shown, 1));
        assert_eq!(bridge.get_viewer_fetched(), 0.25);
        controller.on_drive_transfer(info(Uuid::new_v4(), 3));
        assert_eq!(bridge.get_viewer_fetched(), 0.25, "another file's");

        controller.close_drive_viewer();
        controller.on_drive_transfer(info(shown, 2));
        assert_eq!(bridge.get_viewer_fetched(), 0.25, "no longer shown");
    }

    #[test]
    fn a_failed_download_is_retried_if_it_is_known_what_it_was_for_and_can_be_dismissed() {
        let (_screen, ui) = headless_window();
        let source = Source::Live(super::super::live::Live::default());
        let mut controller = Controller::new(&ui, source, None, None, ViewState::default(), false);
        let bridge = ui.global::<DriveBridge>();
        let info = |id, state| TransferInfo {
            id,
            direction: Direction::Download,
            name: "a.bin".into(),
            bytes_total: 10,
            chunks_done: 1,
            chunks_total: 4,
            state,
        };
        let failed = || TransferState::Failed("no disk".into());
        let save = Save {
            name: "a.bin".into(),
            reference: reference_of(&attachment(&new_id())).unwrap(),
            modified_at: None,
            dir: "/tmp".into(),
        };
        let (saved, opened, unknown) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let downloads = &mut controller.drive_state.downloads;
        downloads.insert(saved, Wanted::Save(save));
        downloads.insert(opened, Wanted::Open("file".into()));
        for id in [opened, unknown] {
            controller.on_drive_transfer(info(id, failed()));
        }
        assert!(!bridge.get_can_retry_all(), "nothing was to be saved");
        controller.on_drive_transfer(info(saved, failed()));
        assert!(bridge.get_can_retry_all() && !bridge.get_has_uploads());
        assert_eq!(bridge.get_transfer_summary(), "3 downloads failed");
        let retried = |id: Uuid| {
            let rows = bridge.get_transfers();
            let row = rows.iter().find(|row| row.id == id.to_string().as_str());
            row.map(|row| row.can_retry)
        };
        assert_eq!(retried(saved), Some(true));
        assert_eq!(retried(opened), Some(true));
        assert_eq!(retried(unknown), Some(false));

        controller.retry_drive_transfers();
        assert_eq!(retried(saved), Some(false), "waiting, not failed");
        assert_eq!(bridge.get_transfer_summary(), "2 downloads failed");
        controller.on_drive_transfer(info(saved, TransferState::Done));
        assert_eq!(retried(saved), None);
        assert!(!controller.drive_state.downloads.contains_key(&saved));

        controller.cancel_drive_transfer(&unknown.to_string());
        assert_eq!(retried(unknown), None);
        controller.ask_clear_drive_transfers();
        assert_eq!(bridge.get_transfers().row_count(), 0);
        assert!(controller.drive_state.downloads.is_empty());
        assert_eq!(bridge.get_transfer_summary(), "");
    }
}
