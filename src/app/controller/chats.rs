//! The Messages screen's half of the controller: the conversation list, the
//! open thread, what can be changed about it, and importing.
//!
//! Message text is only ever held in memory here, and goes with a lock.

use crate::DialogOwner;
use std::collections::HashSet;
use std::future::{poll_fn, Future};
use std::ops::Range;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::Poll;
use std::time::Duration;

use sealbook_core::{
    chat_collection_parse, chat_part_page_start, chat_thread_order, default_chat_collection_id,
    CoreChatCollection, CoreChatCollectionDraft, CoreChatConversation, CoreChatMessage,
    CoreChatPart, CoreContact, CorePayloadKind,
};
use sealbook_vault::chats::{
    self, ChatHit, ChatSearch, ChatThread, ExportFormat, ExportRead, ReadOptions,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::transfers::{TransferInfo, TransferState};
use sealbook_vault::{trash, Item, VaultHandle, VaultModel};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tokio::sync::oneshot;

use super::{report, toast, with_controller, Controller, Shared, Source};

mod delete;
mod merge;
use crate::app::cursor::Cursor;
use crate::app::menu::{self, ticked};
use crate::app::selection::Selection;
use crate::app::trash_list::{forever_prompt, purge_writes, restore_writes};
use crate::chats::model::{self, ReviewChat, SORTS};
use crate::chats::virtual_drive::VirtualDrive;
use crate::display::counted;
use crate::{
    images, AppWindow, ChatCsvField, ChatFound, ChatImportStage, ChatPerson, ChatReviewPerson,
    ChatReviewRow, ChatsBridge, Choice, DriveFact, DriveTransfer, MenuItem, NoticeTone, Route,
    TrashRow,
};

#[derive(Clone, Debug)]
enum Pending {
    Trash(String),
    TrashChats(Vec<String>),
    Purge(String),
    /// Messages of a thread, by its id and theirs.
    Messages(String, Vec<u64>),
}

/// Where to put the view once the history it needs has been read.
#[derive(Clone, Copy, Debug)]
enum Then {
    End,
    Earlier,
    Show(u64),
    /// Like `Show`, reading further back for as long as it is not found.
    Original(u64),
    Date(jiff::civil::Date),
}

/// The open conversation: the newest parts read so far, and the stretch of
/// their messages on screen.
#[derive(Default)]
struct Thread {
    id: String,
    /// The conversations and parts it reads from. `None` in the demo.
    view: Option<ChatThread>,
    /// The [`reading`] of each part read, oldest first, always up to the newest.
    parts: Vec<String>,
    messages: Vec<CoreChatMessage>,
    versions: model::Versions,
    window: Range<usize>,
    highlight: Option<u64>,
    loading: bool,
    /// Set while the parts read are read again: what they will be then.
    rereading: Option<Vec<String>>,
    error: String,
    /// Messages ticked, by their `seq`.
    selection: Selection,
}

impl Thread {
    fn seqs(&self) -> Vec<String> {
        self.messages
            .iter()
            .map(|message| message.seq.to_string())
            .collect()
    }
}

/// Names a part as it was read. Deleting messages gives it another transcript.
fn reading(part: &CoreChatPart) -> String {
    let transcript = part.transcript.as_ref().map_or("", |entry| &entry.id);
    format!("{}/{transcript}", part.id)
}

/// How long typing has to pause before a conversation is searched, as that can
/// read all of its history.
const FIND_AFTER: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Find {
    query: String,
    /// Newest first.
    matches: Vec<u64>,
    parts: Vec<String>,
    at: usize,
    searching: bool,
    /// Whether there are more matches than were returned.
    truncated: bool,
    /// Why the matches may not be all there are, or empty.
    problem: String,
    pause: slint::Timer,
    running: Option<Running>,
}

impl Find {
    fn status(&self) -> String {
        if self.query.trim().is_empty() {
            String::new()
        } else if self.searching {
            "Searching\u{2026}".into()
        } else if !self.matches.is_empty() {
            let more = if self.truncated { "+" } else { "" };
            format!("{} of {}{more}", self.at + 1, self.matches.len())
        } else if self.problem.is_empty() {
            "No matches".into()
        } else {
            String::new()
        }
    }

    fn finish(&mut self, result: Result<ChatSearch, String>) {
        self.searching = false;
        match result {
            Ok(result) => {
                self.truncated = result.truncated;
                if !result.unsearched.is_empty() {
                    self.problem = if result.hits.is_empty() {
                        "Nothing found, but some messages could not be read to search them."
                    } else {
                        "Some messages could not be read to search them."
                    }
                    .into();
                }
                (self.matches, self.parts) = result
                    .hits
                    .into_iter()
                    .map(|hit| (hit.seq, hit.part_id))
                    .unzip();
            }
            Err(error) => self.problem = format!("Could not search: {error}"),
        }
    }
}

/// A search under way, which stops when this is dropped.
struct Running {
    _stop: oneshot::Sender<()>,
}

/// What `search` gives, or `None` once the other end of `stopped` is dropped.
async fn unless_stopped<T>(
    stopped: oneshot::Receiver<()>,
    search: impl Future<Output = T>,
) -> Option<T> {
    let mut stopped = pin!(stopped);
    let mut search = pin!(search);
    poll_fn(|cx| match stopped.as_mut().poll(cx) {
        Poll::Ready(_) => Poll::Ready(None),
        Poll::Pending => search.as_mut().poll(cx).map(Some),
    })
    .await
}

/// Runs `search` and hands over what it gives, unless the [`Running`] returned
/// is dropped first.
fn run_search<T: 'static>(
    search: impl Future<Output = T> + 'static,
    then: impl FnOnce(T) + 'static,
) -> Running {
    let (stop, stopped) = oneshot::channel();
    let _ = slint::spawn_local(async move {
        if let Some(found) = unless_stopped(stopped, search).await {
            then(found);
        }
    });
    Running { _stop: stop }
}

/// What the choice offered after a conversation's menu is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RowChoice {
    Move(Vec<String>),
    Export(String),
}

/// The formats a conversation is exported in, in the order the screen has them.
const EXPORTS: [(&str, ExportFormat); 3] = [
    ("Text", ExportFormat::Text),
    ("CSV", ExportFormat::Csv),
    ("JSON", ExportFormat::Json),
];

/// What is being dragged in the Messages screen.
#[derive(Clone, Debug)]
enum Drag {
    Conversations(Vec<String>),
    Collection(String),
}

#[derive(Default)]
struct Import {
    path: PathBuf,
    options: ReadOptions,
    read: Option<ExportRead>,
    chats: Vec<ReviewChat>,
    zone: String,
    error: String,
    reading: bool,
}

#[derive(Default)]
pub struct ChatsState {
    merging: Option<merge::Merging>,
    /// The collection being looked at, empty for all conversations.
    view: String,
    collapsed: HashSet<String>,
    renaming: String,
    adding_under: String,
    /// The conversation being renamed in the list.
    renaming_row: String,
    choosing: Option<RowChoice>,
    /// The top-level collection the colour dialog is for.
    colouring: Option<String>,
    query: String,
    in_trash: bool,
    thread: Option<Thread>,
    find: Find,
    found: Vec<ChatHit>,
    found_note: String,
    searching_all: Option<Running>,
    scroll: i32,
    scroll_to_highlight: bool,
    pending: Option<Pending>,
    transfers: Vec<TransferInfo>,
    import: Option<Import>,
    prefetching: bool,
    deleting: bool,
    drag: Option<Drag>,
    /// Conversations ticked for a bulk change.
    selection: Selection,
    /// The row the arrow keys are on. With none, they start from the open conversation.
    cursor: Cursor,
    /// The ids listed, in order.
    listed: Vec<String>,
}

/// Names the latest request of each kind, so a slow reply cannot fill a thread
/// or a dialog that has moved on. Global, so a lock does not restart them.
static THREAD: AtomicU32 = AtomicU32::new(0);
static IMPORT: AtomicU32 = AtomicU32::new(0);

fn next(counter: &AtomicU32) -> u32 {
    counter.fetch_add(1, Ordering::SeqCst) + 1
}

fn latest(counter: &AtomicU32, request: u32) -> bool {
    counter.load(Ordering::SeqCst) == request
}

/// "Conversation" is last, as a folder of chats does without it.
const CSV_FIELDS: [&str; 7] = [
    "Time",
    "Sender",
    "Text",
    "Direction",
    "Media path",
    "Has media",
    "Conversation",
];

impl Source {
    /// The threads that are neither in the trash nor inside something that is,
    /// each as one conversation.
    pub(super) fn chat_conversations(&self) -> Vec<&CoreChatConversation> {
        match self {
            Source::Demo(data) => data.chats.iter().collect(),
            Source::Live(vault) => vault
                .chat_threads()
                .iter()
                .map(|thread| &thread.conversation)
                .collect(),
        }
    }

    /// The thread holding conversation `id`, as one of those.
    fn chat_conversation(&self, id: &str) -> Option<&CoreChatConversation> {
        match self {
            Source::Demo(data) => data.chats.iter().find(|chat| chat.id == id),
            Source::Live(vault) => vault.chat_thread_of(id).map(|thread| &thread.conversation),
        }
    }

    /// The conversations merged into the thread holding `id`, the kept one
    /// first, or nothing for one that stands alone.
    fn chat_sources(&self, id: &str) -> &[CoreChatConversation] {
        match self {
            Source::Demo(_) => &[],
            Source::Live(vault) => vault
                .chat_thread_of(id)
                .map(|thread| thread.sources.as_slice())
                .filter(|sources| sources.len() > 1)
                .unwrap_or_default(),
        }
    }

    /// The sources of every merged thread, by the thread's id.
    fn merged_chats(&self) -> model::Merged<'_> {
        self.chat_conversations()
            .into_iter()
            .map(|chat| (chat.id.as_str(), self.chat_sources(&chat.id)))
            .filter(|(_, sources)| !sources.is_empty())
            .collect()
    }

    /// Every conversation that shows, merged or not, which is what an import
    /// can add to.
    fn stored_chats(&self) -> Vec<&CoreChatConversation> {
        match self {
            Source::Demo(data) => data.chats.iter().collect(),
            Source::Live(vault) => vault
                .chat_threads()
                .iter()
                .flat_map(|thread| &thread.sources)
                .collect(),
        }
    }

    /// The thread holding `id` with its parts. The demo's has none stored.
    fn chat_thread(&self, id: &str) -> Option<ChatThread> {
        match self {
            Source::Demo(_) => None,
            Source::Live(vault) => vault
                .chat_thread_of(id)
                .map(|thread| ChatThread::new(vault, thread.clone())),
        }
    }

    fn chat_collections(&self) -> Vec<&CoreChatCollection> {
        match self {
            Source::Demo(data) => data.chat_collections.iter().collect(),
            Source::Live(vault) => {
                let hidden = vault.hidden();
                vault
                    .chat_collections()
                    .filter(|each| !hidden.contains(&each.id))
                    .collect()
            }
        }
    }

    fn contacts_shown(&self) -> Vec<&CoreContact> {
        match self {
            Source::Demo(data) => data
                .contacts
                .iter()
                .filter(|contact| contact.trashed_at.is_none())
                .collect(),
            Source::Live(vault) => {
                let hidden = vault.hidden();
                vault
                    .contacts()
                    .filter(|contact| !hidden.contains(&contact.id))
                    .collect()
            }
        }
    }

    fn contact_photos(&self) -> model::Photos<'_> {
        self.contacts_shown()
            .into_iter()
            .filter_map(|contact| Some((contact.id.as_str(), contact.avatar.as_deref()?)))
            .collect()
    }
}

/// The conversation stored under `id`, in the trash or not.
fn conversation_in<'a>(vault: &'a VaultModel, id: &str) -> Option<&'a CoreChatConversation> {
    match &vault.get(id)?.item {
        Item::ChatConversation(chat) => Some(chat),
        _ => None,
    }
}

/// The read-only drive folder for what `vault` holds, empty while Messages is
/// switched off.
pub(super) fn virtual_drive_of(vault: &VaultModel) -> VirtualDrive {
    if !vault.settings().is_enabled("chats") {
        return VirtualDrive::default();
    }
    VirtualDrive::new(chats::media_tree(vault))
}

fn transfer_row(info: &TransferInfo) -> DriveTransfer {
    let fraction = if info.chunks_total == 0 {
        0.0
    } else {
        info.chunks_done as f32 / info.chunks_total as f32
    };
    let (status, failed) = match &info.state {
        TransferState::Queued => ("waiting".to_string(), false),
        TransferState::Failed(reason) => (reason.clone(), true),
        _ => (format!("{}%", (fraction * 100.0) as u32), false),
    };
    DriveTransfer {
        id: info.id.to_string().into(),
        name: info.name.as_str().into(),
        upload: true,
        fraction,
        status: status.into(),
        failed,
        can_retry: failed,
        active: !failed,
    }
}

impl Controller {
    fn with_chats(&self, apply: impl FnOnce(&ChatsBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<ChatsBridge>());
        }
    }

    fn chat(&self, id: &str) -> Option<&CoreChatConversation> {
        self.source.chat_conversation(id)
    }

    fn open_chat_id(&self) -> Option<String> {
        self.chats_state
            .thread
            .as_ref()
            .map(|thread| thread.id.clone())
    }

    pub(super) fn refresh_chats(&mut self) {
        if let Some(id) = self.open_chat_id() {
            match self.chat(&id).map(|chat| chat.id.clone()) {
                // A conversation trashed or purged on another device closes.
                None => self.close_thread(),
                // One merged into another is followed there.
                Some(kept) if kept != id => {
                    self.open_chat(&kept);
                    return;
                }
                Some(_) => {}
            }
        }
        if self.reread_thread() {
            return;
        }
        self.show_chat_list();
        self.show_chat_thread();
        self.show_chat_info();
        self.show_contact_chats();
        self.chats.sweep_photos();
        self.fetch_chat_photos();
    }

    /// Decodes the contact photos Messages asked for on another thread, then
    /// redraws with them. Until then their faces show initials.
    pub(super) fn fetch_chat_photos(&mut self) {
        let uris = self.chats.take_wanted_photos();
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
            super::with_controller(|controller| {
                controller.chats.store_photos(uris, decoded);
                controller.refresh_chats();
            });
        });
    }

    /// Starts the open thread again when its parts or what is merged into it
    /// have changed, from an import or a merge here or elsewhere.
    fn reread_thread(&mut self) -> bool {
        let Some(thread) = &self.chats_state.thread else {
            return false;
        };
        if thread.loading {
            return false;
        }
        let next = self.source.chat_thread(&thread.id);
        let mut stale = false;
        if let Some((old, new)) = thread.view.as_ref().zip(next.as_ref()) {
            let readings = |view: &ChatThread| view.parts.iter().map(reading).collect::<Vec<_>>();
            let now = readings(new);
            stale = !new.reads_like(old)
                || !thread.parts.is_empty() && !now.ends_with(&thread.parts)
                || !thread.error.is_empty() && now != readings(old);
            let same = !thread.parts.is_empty() && delete::same_parts(&now, &thread.parts);
            if stale && same && new.reads_like(old) {
                self.reread_parts(new.clone());
                return false;
            }
        }
        let id = thread.id.clone();
        if stale {
            self.open_chat(&id);
        } else if let Some(thread) = &mut self.chats_state.thread {
            thread.view = next;
        }
        stale
    }

    pub(super) fn show_contact_chats(&mut self) {
        let contact = self
            .state
            .selected
            .as_ref()
            .filter(|_| self.account_settings().is_enabled("chats"));
        let Some(contact) = contact else {
            self.chats.show_for_contact(&[], self.dark);
            return;
        };
        let linked: Vec<&CoreChatConversation> = self
            .source
            .chat_conversations()
            .into_iter()
            .filter(|chat| {
                chat.participants
                    .iter()
                    .any(|person| person.contact_id.as_ref() == Some(contact))
            })
            .collect();
        let tones = model::tones(&self.source.chat_collections());
        let rows = model::list(
            &linked,
            &tones,
            &self.source.merged_chats(),
            &self.source.contact_photos(),
            "",
            SORTS[0].0,
            jiff::ZonedDateTime::now().date(),
        );
        self.chats.show_for_contact(&rows, self.dark);
    }

    fn show_chat_list(&mut self) {
        let today = jiff::ZonedDateTime::now().date();
        let collections = self.source.chat_collections();
        // A collection trashed on another device leaves the view on everything.
        if self.chats_state.view != default_chat_collection_id()
            && !collections
                .iter()
                .any(|each| each.id == self.chats_state.view)
        {
            self.chats_state.view.clear();
        }
        let state = &self.chats_state;
        let all = self.source.chat_conversations();
        let all_count = model::in_view(&collections, &all, "").len() as i32;
        let tree = model::collection_rows(&collections, &all, &state.collapsed);
        let archived = model::archived_rows(&collections, &all);
        let view_archived = model::put_away(&collections).contains(&state.view);
        let view_title = if state.view.is_empty() {
            "All conversations".to_string()
        } else {
            model::collection_name(&collections, &state.view)
        };
        let shown = model::in_view(&collections, &all, &state.view);
        let sort = self.prefs.chat_sort;
        let rows = model::list(
            &shown,
            &model::tones(&collections),
            &self.source.merged_chats(),
            &self.source.contact_photos(),
            &state.query,
            sort,
            today,
        );
        let listed: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let bulk_targets = collection_choices(&collections, None);
        let empty = if !state.query.trim().is_empty() {
            "No conversation matches."
        } else if !state.view.is_empty() {
            "Nothing in this collection yet. Drag a conversation onto it, or add it from Info."
        } else {
            "No conversations yet. Import an export from WhatsApp, Telegram, Instagram, an SMS backup or a CSV file."
        };
        self.chats_state.listed = listed;
        let state = &mut self.chats_state;
        state.selection.keep(&state.listed);
        state.cursor.keep(&state.listed);
        let trashed: Vec<TrashRow> = match &self.source {
            Source::Demo(_) => Vec::new(),
            Source::Live(vault) => vault
                .trash_roots(jiff::Timestamp::now().as_second())
                .into_iter()
                .filter_map(|root| {
                    let title = match root.kind {
                        CorePayloadKind::ChatConversation => {
                            model::visible(&conversation_in(vault, &root.id)?.title)
                        }
                        CorePayloadKind::ChatCollection => {
                            let Item::ChatCollection(each) = &vault.get(&root.id)?.item else {
                                return None;
                            };
                            format!("Collection: {}", model::visible(&each.name))
                        }
                        _ => return None,
                    };
                    Some(TrashRow {
                        id: root.id.as_str().into(),
                        is_container: root.kind == CorePayloadKind::ChatCollection,
                        title: title.into(),
                        detail: match root.days_left {
                            Some(days) => format!("{days} days left").into(),
                            None => "In the trash".into(),
                        },
                    })
                })
                .collect(),
        };
        self.chats.show_collections(&tree, &archived, self.dark);
        let open = self.open_chat_id();
        self.chats.show_list(
            &rows,
            open.as_deref(),
            &self.chats_state.selection.picked,
            self.chats_state.cursor.id(),
            self.dark,
        );
        let trash_count = trashed.len() as i32;
        self.chats.show_trash(trashed);

        let found: Vec<ChatFound> = self
            .chats_state
            .found
            .iter()
            .filter_map(|hit| {
                let chat = self.chat(&hit.conversation_id)?;
                Some(ChatFound {
                    title: model::visible(&chat.title).into(),
                    snippet: model::visible(&hit.snippet.replace('\n', " ")).into(),
                    when: model::local_time(&hit.at, &model::zone_of(chat))
                        .map(|at| at.strftime("%-d %b %Y").to_string())
                        .unwrap_or_default()
                        .into(),
                })
            })
            .collect();
        let sorts = ticked(SORTS.iter().map(|(key, label)| (label, *key == sort)));
        let keep = self.prefs.chat_keep_downloaded;
        let state = &self.chats_state;
        self.with_chats(|bridge| {
            bridge.set_view_key(state.view.as_str().into());
            bridge.set_view_title(view_title.into());
            bridge.set_all_count(all_count);
            bridge.set_view_archived(view_archived);
            bridge.set_renaming_id(state.renaming.as_str().into());
            bridge.set_renaming_row(state.renaming_row.as_str().into());
            bridge.set_adding_under(state.adding_under.as_str().into());
            bridge.set_query(state.query.as_str().into());
            bridge.set_in_trash(state.in_trash);
            bridge.set_trash_count(trash_count);
            bridge.set_empty_text(empty.into());
            bridge.set_sort_items(sorts);
            bridge.set_keep_downloaded(keep);
            bridge.set_found(ModelRc::new(VecModel::from(found)));
            bridge.set_found_note(state.found_note.as_str().into());
            bridge.set_selected_count(state.selection.picked.len() as i32);
            bridge.set_bulk_targets(ModelRc::new(VecModel::from(bulk_targets)));
        });
    }

    /// Redraws the open conversation, if any, for a thumbnail that has arrived.
    pub(super) fn refresh_open_chat_thread(&mut self) {
        if self.chats_state.thread.is_some() {
            self.show_chat_thread();
        }
    }

    pub(super) fn show_chat_thread(&mut self) {
        let Some(thread) = &self.chats_state.thread else {
            self.chats.show_thread(
                &[],
                &self.drive_state.thumbnails,
                &HashSet::new(),
                self.dark,
            );
            self.with_chats(|bridge| {
                bridge.set_picked_messages(0);
                bridge.set_open_id("".into());
                bridge.set_open_platform("".into());
            });
            return;
        };
        let Some(chat) = self.chat(&thread.id) else {
            return;
        };
        let no_files = Default::default();
        let files = self.virtual_drive.files_of(&thread.id).unwrap_or(&no_files);
        let window = thread.window.start.min(thread.messages.len())
            ..thread.window.end.min(thread.messages.len());
        let sources = self.source.chat_sources(&thread.id);
        let mut rows = model::thread(
            &thread.messages,
            window.clone(),
            chat,
            &model::apps(sources),
            files,
            &self.source.contact_photos(),
            thread.highlight,
        );
        let total_parts = thread.view.as_ref().map_or(0, |view| view.parts.len());
        let unread = thread.parts.len() < total_parts;
        model::add_quotes(
            &mut rows,
            &thread.messages,
            window.clone(),
            chat,
            files,
            &thread.versions,
            unread,
        );
        let has_earlier = window.start > 0 || unread;
        let has_later = window.end < thread.messages.len();
        let find = &self.chats_state.find;
        let (find_status, find_problem) = (find.status(), find.problem.clone());
        let title = model::visible(&chat.title);
        let platform = model::platform_label(chat, sources);
        // A merged thread's count includes the copies it hides, so it is left
        // to the parts in Details.
        let detail = if sources.is_empty() {
            format!(
                "{} messages from {}",
                chat.message_count,
                model::source_name(&chat.source.format)
            )
        } else {
            format!("Merged from {} threads", sources.len())
        };
        let (id, loading, error) = (thread.id.clone(), thread.loading, thread.error.clone());
        let wanted: Vec<String> = rows
            .iter()
            .flat_map(|row| &row.files)
            .filter(|file| file.image)
            .map(|file| file.id.clone())
            .collect();
        let query = find.query.clone();
        let picked = thread.selection.picked.clone();
        let read = thread.messages.len() as i32;
        let deleting = self.chats_state.deleting;
        self.chats
            .show_thread(&rows, &self.drive_state.thumbnails, &picked, self.dark);
        let (scroll, to_highlight) = (
            self.chats_state.scroll,
            self.chats_state.scroll_to_highlight,
        );
        self.with_chats(|bridge| {
            bridge.set_open_id(id.as_str().into());
            bridge.set_picked_messages(picked.len() as i32);
            bridge.set_read_messages(read);
            bridge.set_deleting(deleting);
            bridge.set_open_title(title.into());
            bridge.set_open_detail(detail.into());
            bridge.set_open_platform(platform.into());
            bridge.set_has_earlier(has_earlier && !loading);
            bridge.set_has_later(has_later && !loading);
            bridge.set_loading(loading);
            bridge.set_thread_error(error.into());
            bridge.set_find_status(find_status.into());
            bridge.set_find_problem(find_problem.into());
            bridge.set_find_query(query.into());
            bridge.set_scroll_to_highlight(to_highlight);
            if bridge.get_scroll_request() != scroll {
                bridge.set_scroll_request(scroll);
            }
        });
        let wanted = wanted
            .into_iter()
            .filter(|id| !self.drive_state.thumbnails.contains_key(id))
            .collect();
        self.fetch_thumbnails(wanted);
    }

    fn show_chat_info(&mut self) {
        let Some(chat) = self
            .open_chat_id()
            .and_then(|id| self.source.chat_conversation(&id))
        else {
            return;
        };
        let contacts = self.source.contacts_shown();
        let photos = self.source.contact_photos();
        let dark = self.dark;
        let chats = &mut self.chats;
        let people: Vec<ChatPerson> = chat
            .participants
            .iter()
            .map(|person| ChatPerson {
                id: person.id.as_str().into(),
                name: model::visible(person.shown_name()).into(),
                avatar: chats.face_avatar(&model::face_of(person, &photos), dark),
                original: person
                    .alias
                    .as_ref()
                    .map(|_| model::visible(&person.name))
                    .unwrap_or_default()
                    .into(),
                address: person.addresses.first().cloned().unwrap_or_default().into(),
                own: person.is_self,
                contact: person
                    .contact_id
                    .as_ref()
                    .and_then(|id| contacts.iter().find(|contact| contact.id == *id))
                    .map(|contact| contact.display_name.clone())
                    .unwrap_or_default()
                    .into(),
            })
            .collect();
        let mut choices: Vec<Choice> = contacts
            .iter()
            .map(|contact| Choice {
                key: contact.id.as_str().into(),
                label: contact.display_name.as_str().into(),
                ..Default::default()
            })
            .collect();
        choices.sort_by_key(|choice| choice.label.to_lowercase());
        let day = |at: &Option<String>| {
            at.as_deref()
                .and_then(|at| model::local_time(at, &model::zone_of(chat)))
                .map(|at| at.strftime("%-d %b %Y").to_string())
        };
        let sources = self.source.chat_sources(&chat.id);
        let imported = sources
            .iter()
            .chain([chat])
            .filter_map(|each| each.source.imported_at.last())
            .max()
            .and_then(|at| model::local_time(at, &jiff::tz::TimeZone::system()))
            .map(|at| at.strftime("%-d %b %Y").to_string());
        let span = match (day(&chat.first_at), day(&chat.last_at)) {
            (Some(first), Some(last)) if first != last => format!("{first} to {last}"),
            (Some(first), _) => first,
            (None, Some(last)) => last,
            (None, None) => String::new(),
        };
        let mut formats: Vec<&str> = sources
            .iter()
            .chain(sources.is_empty().then_some(chat))
            .map(|each| model::source_name(&each.source.format))
            .collect();
        formats.sort_unstable();
        formats.dedup();
        let facts: Vec<DriveFact> = [
            ("From", Some(formats.join(", "))),
            ("Messages", Some(chat.message_count.to_string())),
            ("Files", Some(chat.media_count.to_string())),
            ("First", day(&chat.first_at)),
            ("Last", day(&chat.last_at)),
            // Each part of a merged thread can have its own.
            (
                "Time zone",
                chat.time_zone.clone().filter(|_| sources.is_empty()),
            ),
            ("Imported", imported),
        ]
        .into_iter()
        .filter_map(|(label, value)| {
            Some(DriveFact {
                label: label.into(),
                value: value?.into(),
            })
        })
        .collect();
        let collections = self.source.chat_collections();
        let filed = model::collection_name(&collections, &chat.collection_id);
        let tone = model::tones(&collections).remove(&chat.collection_id);
        let has_tone = tone.is_some();
        let face =
            crate::chats::bridge::avatar(&model::visible(&chat.title), tone.as_deref(), self.dark);
        let faces = self
            .chats
            .faces(&model::thread_faces(chat, &photos), self.dark);
        let targets = collection_choices(&collections, Some(&chat.collection_id));
        // "Automatic" goes back to what the import format implies.
        let automatic = chat
            .platform
            .is_some()
            .then(|| (String::new(), "Automatic".to_string()));
        let platforms: Vec<Choice> = automatic
            .into_iter()
            .chain(model::platform_choices(&self.source.stored_chats()))
            .map(|(key, label)| Choice {
                current: chat.platform_key() == Some(key.as_str()),
                key: key.into(),
                label: label.into(),
                ..Default::default()
            })
            .collect();
        let info = self.prefs.chat_info;
        let merged = merge::source_rows(sources);
        let others = merge::other_choices(&self.source.chat_conversations(), chat);
        self.with_chats(|bridge| {
            bridge.set_merged(ModelRc::new(VecModel::from(merged)));
            bridge.set_merge_choices(ModelRc::new(VecModel::from(others)));
            bridge.set_info_open(info);
            bridge.set_people(ModelRc::new(VecModel::from(people)));
            bridge.set_contacts(ModelRc::new(VecModel::from(choices)));
            bridge.set_facts(ModelRc::new(VecModel::from(facts)));
            bridge.set_open_avatar(face);
            bridge.set_open_face_count(faces.count);
            bridge.set_open_face(faces.first);
            bridge.set_open_second_face(faces.second);
            bridge.set_open_has_tone(has_tone);
            bridge.set_open_span(span.into());
            bridge.set_open_collection(filed.into());
            bridge.set_collection_choices(ModelRc::new(VecModel::from(targets)));
            bridge.set_platform_choices(ModelRc::new(VecModel::from(platforms)));
        });
    }

    fn close_thread(&mut self) {
        self.stop_media();
        next(&THREAD);
        self.chats_state.thread = None;
        self.chats_state.find = Find::default();
    }

    /// Opens the thread holding conversation `id`.
    pub(super) fn open_chat(&mut self, id: &str) {
        let Some(id) = self.chat(id).map(|chat| chat.id.clone()) else {
            return;
        };
        self.close_thread();
        self.chats_state.cursor.clear();
        self.chats_state.in_trash = false;
        self.drive_state.fetches.forget_failures();
        let view = self.source.chat_thread(&id);
        let from = view.as_ref().map_or(0, |view| {
            let counts: Vec<u32> = view.parts.iter().map(|part| part.message_count).collect();
            model::first_part_to_load(&counts)
        });
        self.chats_state.thread = Some(Thread {
            id,
            view,
            ..Thread::default()
        });
        if matches!(self.source, Source::Demo(_)) {
            if let Some(thread) = &mut self.chats_state.thread {
                thread.messages = crate::demo::demo_chat_messages();
            }
            self.place_thread(Then::End);
        } else {
            self.load_parts(from, Then::End);
        }
        self.show_chat_list();
        self.show_chat_info();
    }

    /// Opens a conversation at one of its messages.
    fn open_chat_at(&mut self, id: &str, part: &str, seq: u64) {
        if self.open_chat_id().as_deref() != Some(id) {
            if self.chat(id).is_none() {
                return;
            }
            self.close_thread();
            self.chats_state.cursor.clear();
            self.chats_state.in_trash = false;
            self.chats_state.thread = Some(Thread {
                id: id.to_string(),
                view: self.source.chat_thread(id),
                ..Thread::default()
            });
            self.show_chat_list();
            self.show_chat_info();
        }
        let at = self
            .chats_state
            .thread
            .as_ref()
            .and_then(|thread| thread.view.as_ref())
            .and_then(|view| view.parts.iter().position(|each| each.id == part));
        if let Some(at) = at {
            self.load_parts(at, Then::Show(seq));
        }
    }

    /// Reads the parts from `from` up to the ones already held, then moves the
    /// view as `then` says.
    fn load_parts(&mut self, from: usize, then: Then) {
        let Some(thread) = &self.chats_state.thread else {
            return;
        };
        let Some(view) = thread.view.clone() else {
            return;
        };
        let parts: Vec<&CoreChatPart> = view.parts.iter().collect();
        let from = chat_part_page_start(&parts, from);
        let until = parts.len().saturating_sub(thread.parts.len());
        if from >= until {
            self.place_thread(then);
            return;
        }
        let wanted: Vec<CoreChatPart> = view.parts[from..until].to_vec();
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let request = next(&THREAD);
        if let Some(thread) = &mut self.chats_state.thread {
            thread.loading = true;
            // Reading more puts off reading again, which `loaded_parts` takes up.
            thread.rereading = None;
            thread.error.clear();
        }
        self.show_chat_thread();
        let _ = slint::spawn_local(async move {
            let (parts, messages, error) = read_parts(&vault, &view, wanted).await;
            with_controller(|controller| {
                controller.loaded_parts(request, parts, messages, error, then)
            });
        });
    }

    fn loaded_parts(
        &mut self,
        request: u32,
        mut parts: Vec<String>,
        mut messages: Vec<CoreChatMessage>,
        error: Option<String>,
        then: Then,
    ) {
        if !latest(&THREAD, request) {
            return;
        }
        let Some(thread) = &mut self.chats_state.thread else {
            return;
        };
        thread.loading = false;
        if let Some(error) = error {
            // A gap would pass for the whole history, so nothing is added.
            thread.error = error;
            self.show_chat_thread();
            return;
        }
        let read = std::mem::take(&mut messages);
        thread.versions.extend(model::versions(&read));
        let mut messages = match &thread.view {
            Some(view) => view.order(read),
            None => chat_thread_order(read),
        };
        let added = messages.len();
        messages.append(&mut thread.messages);
        thread.messages = messages;
        thread.window = thread.window.start + added..thread.window.end + added;
        parts.append(&mut thread.parts);
        thread.parts = parts;
        self.place_thread(then);
        // A change that synced while these were being read was passed over.
        self.reread_thread();
    }

    /// Goes to the message `reply` answers.
    fn show_original(&mut self, reply: &str) {
        let Some(thread) = self.chats_state.thread.as_ref().filter(|t| !t.loading) else {
            return;
        };
        let original = thread
            .messages
            .iter()
            .find(|message| message.seq.to_string() == reply)
            .and_then(|message| message.reply_to);
        if let Some(seq) = original {
            self.place_thread(Then::Original(seq));
        }
    }

    fn place_original(&mut self, seq: u64) {
        let Some(thread) = &self.chats_state.thread else {
            return;
        };
        let shown = model::latest_version(&thread.versions, seq);
        if thread.messages.iter().any(|message| message.seq == shown) {
            self.place_thread(Then::Show(shown));
            return;
        }
        let total = thread.view.as_ref().map_or(0, |view| view.parts.len());
        match total.checked_sub(thread.parts.len() + 1) {
            Some(previous) => self.load_parts(previous, Then::Original(seq)),
            None => {
                self.show_chat_thread();
                toast(
                    &self.ui,
                    "The original message is not in this conversation.",
                    NoticeTone::Info,
                );
            }
        }
    }

    fn place_thread(&mut self, then: Then) {
        if let Then::Original(seq) = then {
            return self.place_original(seq);
        }
        let Some(chat_id) = self.open_chat_id() else {
            return;
        };
        let date_index = match then {
            Then::Date(date) => self.chat(&chat_id).and_then(|chat| {
                let thread = self.chats_state.thread.as_ref()?;
                model::index_of_date(&thread.messages, chat, date)
            }),
            _ => None,
        };
        let Some(thread) = &mut self.chats_state.thread else {
            return;
        };
        let len = thread.messages.len();
        let mut to_highlight = false;
        let mut scroll = true;
        match then {
            Then::End => {
                thread.highlight = None;
                thread.window = model::window_ending(len, len);
            }
            Then::Earlier => {
                let end = thread.window.end.saturating_sub(model::STEP);
                thread.window = model::window_ending(len, end);
                scroll = false;
            }
            Then::Show(seq) => {
                if let Some(at) = thread.messages.iter().position(|m| m.seq == seq) {
                    thread.window = model::window_around(len, at);
                    thread.highlight = Some(seq);
                    to_highlight = true;
                }
            }
            Then::Original(_) => {}
            Then::Date(_) => {
                if let Some(at) = date_index {
                    thread.window = model::window_around(len, at);
                    thread.highlight = Some(thread.messages[at].seq);
                    to_highlight = true;
                }
            }
        }
        if scroll {
            self.chats_state.scroll += 1;
            self.chats_state.scroll_to_highlight = to_highlight;
        }
        self.show_chat_thread();
    }

    /// Fills the open demo conversation with more messages than fit on screen,
    /// as the demo's own are too few to scroll.
    pub(crate) fn show_long_demo_chat(&mut self, count: u64) {
        let Some(thread) = &mut self.chats_state.thread else {
            return;
        };
        let sample = crate::demo::demo_chat_messages();
        thread.messages = (0..count)
            .zip(sample.iter().cycle())
            .map(|(seq, message)| CoreChatMessage {
                seq,
                reply_to: message.reply_to.map(|to| seq - (message.seq - to)),
                ..message.clone()
            })
            .collect();
        self.place_thread(Then::End);
    }

    /// Scrolling far back drops the newest messages from the window, which the
    /// conversation should not still be missing when it is next shown.
    fn rest_chat_thread(&mut self) {
        let at_rest = self
            .chats_state
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.loading && !thread.messages.is_empty());
        if at_rest {
            self.place_thread(Then::End);
        }
    }

    fn earlier_messages(&mut self) {
        let Some(thread) = self.chats_state.thread.as_ref().filter(|t| !t.loading) else {
            return;
        };
        if thread.window.start > 0 {
            self.place_thread(Then::Earlier);
            return;
        }
        let total = thread.view.as_ref().map_or(0, |view| view.parts.len());
        if let Some(previous) = total.checked_sub(thread.parts.len() + 1) {
            self.load_parts(previous, Then::Earlier);
        }
    }

    fn later_messages(&mut self) {
        if let Some(thread) = &mut self.chats_state.thread {
            let end = thread.window.end + model::STEP;
            thread.window = model::window_ending(thread.messages.len(), end);
        }
        self.show_chat_thread();
    }

    fn go_to_chat_date(&mut self, text: &str) {
        let Ok(date) = text.trim().parse::<jiff::civil::Date>() else {
            toast(
                &self.ui,
                "Write the date as year-month-day.",
                NoticeTone::Error,
            );
            return;
        };
        let Some(chat) = self.open_chat_id().and_then(|id| self.chat(&id)) else {
            return;
        };
        let zone = model::zone_of(chat);
        let thread = self.chats_state.thread.as_ref();
        let parts = thread
            .and_then(|thread| thread.view.as_ref())
            .map_or(&[][..], |view| &view.parts);
        let at = parts
            .iter()
            .position(|part| {
                part.last_at
                    .as_deref()
                    .and_then(|at| model::local_time(at, &zone))
                    .is_some_and(|at| at.date() >= date)
            })
            .unwrap_or(parts.len().saturating_sub(1));
        self.load_parts(at, Then::Date(date));
    }

    fn find_in_chat(&mut self, query: String) {
        let searching = !query.trim().is_empty();
        self.chats_state.find = Find {
            query,
            searching,
            ..Find::default()
        };
        if searching {
            self.chats_state
                .find
                .pause
                .start(slint::TimerMode::SingleShot, FIND_AFTER, || {
                    with_controller(Controller::run_chat_find)
                });
        }
        if let Some(thread) = &mut self.chats_state.thread {
            thread.highlight = None;
        }
        self.show_chat_thread();
    }

    fn run_chat_find(&mut self) {
        let Some(vault) = self.vault.clone() else {
            self.found_in_chat(Err("this is demo data".into()));
            return;
        };
        let query = self.chats_state.find.query.clone();
        let search = vault.chat_search(query, self.open_chat_id());
        self.chats_state.find.running = Some(run_search(search, |result| {
            let result = match result {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("the vault is not running".into()),
            };
            with_controller(|controller| controller.found_in_chat(result));
        }));
    }

    fn found_in_chat(&mut self, result: Result<ChatSearch, String>) {
        self.chats_state.find.finish(result);
        self.show_found_match();
    }

    /// Cmd/Ctrl+F: the open conversation's box, or the list's with none open.
    pub(super) fn focus_chat_search(&self) {
        if self.chats_state.in_trash {
            return;
        }
        let reading = self.chats_state.thread.is_some();
        self.with_chats(|bridge| {
            if reading {
                bridge.set_find_request(bridge.get_find_request() + 1);
            } else {
                bridge.set_search_request(bridge.get_search_request() + 1);
            }
        });
    }

    fn show_found_match(&mut self) {
        let find = &self.chats_state.find;
        match (find.matches.get(find.at), find.parts.get(find.at)) {
            (Some(&seq), Some(part)) => {
                let part = part.clone();
                if let Some(id) = self.open_chat_id() {
                    self.open_chat_at(&id, &part, seq);
                }
            }
            _ => self.show_chat_thread(),
        }
    }

    /// `1` moves to an older match, `-1` to a newer one, wrapping round.
    fn step_found_match(&mut self, delta: i32) {
        let find = &mut self.chats_state.find;
        let count = find.matches.len();
        if count == 0 {
            return;
        }
        find.at = (find.at as i64 + i64::from(delta)).rem_euclid(count as i64) as usize;
        self.show_found_match();
    }

    fn set_chat_query(&mut self, query: String) {
        self.chats_state.searching_all = None;
        self.chats_state.query = query;
        self.chats_state.selection.clear();
        self.chats_state.found.clear();
        self.chats_state.found_note.clear();
        self.show_chat_list();
    }

    fn search_all_chats(&mut self) {
        let query = self.chats_state.query.trim().to_string();
        let Some(vault) = self.vault.clone() else {
            return;
        };
        if query.is_empty() {
            return;
        }
        self.chats_state.found_note = "Searching\u{2026}".into();
        self.show_chat_list();
        let search = vault.chat_search(query, None);
        self.chats_state.searching_all = Some(run_search(search, |result| {
            with_controller(|controller| {
                let state = &mut controller.chats_state;
                match result {
                    Ok(Ok(result)) => {
                        let mut notes = Vec::new();
                        if result.hits.is_empty() {
                            notes.push("No messages match.".to_string());
                        }
                        if result.truncated {
                            notes.push("Showing the first matches only.".into());
                        }
                        if !result.unsearched.is_empty() {
                            notes.push(format!(
                                "{} conversation(s) are not on this device and were not searched.",
                                result.unsearched.len()
                            ));
                        }
                        state.found = result.hits;
                        state.found_note = notes.join(" ");
                    }
                    Ok(Err(error)) => state.found_note = error.to_string(),
                    Err(_) => state.found_note = "The vault is not running.".into(),
                }
                controller.show_chat_list();
            });
        }));
    }

    /// Fetches what a device that keeps its history does not have yet.
    pub(super) fn prefetch_chats(&mut self) {
        if !self.prefs.chat_keep_downloaded
            || self.chats_state.prefetching
            || !self.account_settings().is_enabled("chats")
            || self.source.chat_conversations().is_empty()
        {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return;
        };
        self.chats_state.prefetching = true;
        let _ = slint::spawn_local(async move {
            // A failure is left for the next sync to try again.
            let _ = vault.chat_prefetch().await;
            with_controller(|controller| controller.chats_state.prefetching = false);
        });
    }

    fn open_chat_file(&mut self, id: String) {
        self.open_drive_row(id);
    }

    fn open_chat_link(&mut self, link: String) {
        self.ask_to_open(&link);
    }

    fn ask_chats(&self, title: &str, body: &str, action: &str, danger: bool) {
        self.ask(DialogOwner::Chats, title, body, action, danger);
    }

    pub(super) fn close_chats_confirm(&mut self) {
        self.chats_state.pending = None;
        self.close_confirm(DialogOwner::Chats);
    }

    pub(super) fn confirm_chats(&mut self) {
        let pending = self.chats_state.pending.take();
        self.close_chats_confirm();
        match pending {
            Some(Pending::Trash(id)) => self.write(
                "move to trash",
                move |ctx| {
                    Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                        .into_iter()
                        .collect())
                },
                report(&self.ui, "move it to the trash"),
            ),
            Some(Pending::TrashChats(ids)) => {
                self.chats_state.selection.clear();
                self.write(
                    "move to trash",
                    move |ctx| {
                        let mut writes = Vec::new();
                        for id in &ids {
                            writes.extend(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?);
                        }
                        Ok(writes)
                    },
                    report(&self.ui, "move them to the trash"),
                );
            }
            Some(Pending::Messages(id, seqs)) => self.delete_messages(id, seqs),
            Some(Pending::Purge(id)) => self.write(
                "delete for good",
                move |ctx| Ok(purge_writes(ctx, std::slice::from_ref(&id))),
                report(&self.ui, "delete it"),
            ),
            None => {}
        }
    }

    fn ask_trash_chat(&mut self, id: String) {
        let merged = self.source.chat_sources(&id).len();
        let body = if merged == 0 {
            "Its messages and files can be restored from the trash until it is emptied.".to_string()
        } else {
            format!(
                "All {merged} threads merged here go with it. Their messages and files can be restored from the trash until it is emptied."
            )
        };
        self.chats_state.pending = Some(Pending::Trash(id));
        self.ask_chats(
            "Move this conversation to the trash?",
            &body,
            "Move to trash",
            true,
        );
    }

    fn ask_trash_chats(&mut self, ids: Vec<String>) {
        if let [id] = ids.as_slice() {
            return self.ask_trash_chat(id.clone());
        }
        if ids.is_empty() {
            return;
        }
        let title = format!("Move {} to the trash?", counted(ids.len(), "conversation"));
        self.chats_state.pending = Some(Pending::TrashChats(ids));
        self.ask_chats(
            &title,
            "Their messages and files can be restored from the trash until it is emptied.",
            "Move to trash",
            true,
        );
    }

    fn ask_trash_chat_collection(&mut self, id: String) {
        if id == default_chat_collection_id() {
            return;
        }
        self.chats_state.pending = Some(Pending::Trash(id));
        self.ask_chats(
            "Move this collection to the trash?",
            "The collections and conversations in it go too. They can be restored until the trash is emptied.",
            "Move to trash",
            true,
        );
    }

    fn ask_purge_chat(&mut self, id: String) {
        self.chats_state.pending = Some(Pending::Purge(id));
        let (title, body, confirm) = forever_prompt(false);
        self.ask_chats(title, body, confirm, true);
    }

    fn restore_chat(&self, id: String) {
        self.write(
            "restore a conversation",
            move |ctx| restore_writes(ctx, &id),
            report(&self.ui, "restore it"),
        );
    }

    fn commit_chat_row_rename(&mut self, id: String, title: String) {
        // Losing the keyboard commits too, which Enter has then done already.
        if self.chats_state.renaming_row != id {
            return;
        }
        self.chats_state.renaming_row.clear();
        // A title is shown with some characters replaced, which is no edit.
        let shown = self.chat(&id).map(|chat| model::visible(&chat.title));
        let title = title.trim().to_string();
        if !title.is_empty() && shown.is_some_and(|shown| shown != title) {
            self.rename_chat(id, title);
        }
        self.show_chat_list();
    }

    fn rename_chat(&self, id: String, title: String) {
        self.write(
            "rename a conversation",
            move |ctx| {
                Ok(chats::rename(&ctx.editor, ctx.model, &id, &title)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "rename it"),
        );
    }

    fn open_chat_colour(&mut self, id: String) {
        let current = self
            .source
            .chat_collections()
            .into_iter()
            .find(|each| each.id == id)
            .and_then(|each| each.color.clone())
            .unwrap_or_default();
        self.chats_state.colouring = Some(id);
        self.show_colours(DialogOwner::Chats, &current);
    }

    /// Colours the top-level collection the dialog was opened for.
    pub(super) fn pick_chat_colour(&mut self, colour: String) {
        self.close_colours(DialogOwner::Chats);
        let Some(id) = self.chats_state.colouring.take() else {
            return;
        };
        self.write(
            "change a colour",
            move |ctx| {
                let Some(mut draft) = collection_draft(ctx.model, &id) else {
                    return Ok(Vec::new());
                };
                draft.color = (!colour.is_empty()).then_some(colour);
                Ok(vec![ctx.editor.chat_collection(&id, &draft)?])
            },
            report(&self.ui, "change the colour"),
        );
    }

    fn select_chat_collection(&mut self, id: String) {
        self.chats_state.view = id;
        self.chats_state.in_trash = false;
        self.chats_state.selection.clear();
        self.show_chat_list();
    }

    fn start_adding_chat_collection(&mut self, under: String) {
        if under != "top" {
            self.chats_state.collapsed.remove(&under);
        }
        self.chats_state.renaming.clear();
        self.chats_state.adding_under = under;
        self.show_chat_list();
    }

    fn cancel_chat_collection_naming(&mut self) {
        self.chats_state.renaming.clear();
        self.chats_state.adding_under.clear();
        self.show_chat_list();
    }

    /// Writes a new collection, and files `conversation` in it when one is named.
    fn add_chat_collection(
        &mut self,
        name: String,
        parent: Option<String>,
        conversations: Vec<String>,
    ) {
        let id = new_id();
        self.write(
            "add a collection",
            move |ctx| {
                let draft = CoreChatCollectionDraft {
                    name,
                    parent_id: parent,
                    ..Default::default()
                };
                let mut writes = vec![ctx.editor.chat_collection(&id, &draft)?];
                // The new collection is not in the model yet, so it is set directly.
                for chat in conversations
                    .iter()
                    .filter_map(|chat| conversation_in(ctx.model, chat))
                {
                    let mut draft = chat.draft();
                    draft.collection_id = id.clone();
                    writes.push(ctx.editor.chat_conversation(&chat.id, &draft)?);
                }
                Ok(writes)
            },
            report(&self.ui, "add the collection"),
        );
    }

    fn commit_new_chat_collection(&mut self, name: String) {
        let under = std::mem::take(&mut self.chats_state.adding_under);
        let name = name.trim().to_string();
        if !under.is_empty() && !name.is_empty() {
            self.add_chat_collection(name, (under != "top").then_some(under), Vec::new());
        }
        self.show_chat_list();
    }

    fn rename_chat_collection(&mut self, id: String, name: String) {
        self.chats_state.renaming.clear();
        let name = name.trim().to_string();
        if !name.is_empty() {
            self.write(
                "rename a collection",
                move |ctx| {
                    let Some(mut draft) = collection_draft(ctx.model, &id) else {
                        return Ok(Vec::new());
                    };
                    if draft.name == name {
                        return Ok(Vec::new());
                    }
                    draft.name = name;
                    Ok(vec![ctx.editor.chat_collection(&id, &draft)?])
                },
                report(&self.ui, "rename it"),
            );
        }
        self.show_chat_list();
    }

    /// What a collection's menu offers: only a top-level one has a colour of its
    /// own, the default one can be neither archived nor trashed, and an archived
    /// one can only come back or go.
    fn chat_collection_actions(&self, id: &str) -> Vec<(CollectionAction, &'static str)> {
        let collections = self.source.chat_collections();
        if model::put_away(&collections).contains(id) {
            let top = collections
                .iter()
                .any(|each| each.id == id && each.archived);
            return [
                (CollectionAction::Restore, "Restore collection"),
                (CollectionAction::Trash, "Move to trash"),
            ]
            .into_iter()
            .filter(|(action, _)| top || matches!(action, CollectionAction::Trash))
            .collect();
        }
        let top_level = model::is_top_level(&collections, id);
        let default = id == default_chat_collection_id();
        COLLECTION_MENU
            .into_iter()
            .filter(|(action, _)| match action {
                CollectionAction::Colour => top_level,
                CollectionAction::Archive | CollectionAction::Trash => !default,
                _ => true,
            })
            .collect()
    }

    fn set_chat_collection_archived(&mut self, id: String, archived: bool) {
        if id == default_chat_collection_id() {
            return;
        }
        // Archiving what is on screen would leave the view on a hidden list.
        if archived
            && model::within(&self.source.chat_collections(), &id).contains(&self.chats_state.view)
        {
            self.chats_state.view.clear();
        }
        let (doing, failed) = if archived {
            ("archive a collection", "archive the collection")
        } else {
            ("restore a collection", "restore the collection")
        };
        self.write(
            doing,
            move |ctx| {
                let Some(mut draft) = collection_draft(ctx.model, &id) else {
                    return Ok(Vec::new());
                };
                draft.archived = archived;
                Ok(vec![ctx.editor.chat_collection(&id, &draft)?])
            },
            report(&self.ui, failed),
        );
        self.show_chat_list();
    }

    fn chat_collection_menu_chosen(&mut self, id: String, index: i32) {
        let actions = self.chat_collection_actions(&id);
        match usize::try_from(index).ok().and_then(|at| actions.get(at)) {
            Some((CollectionAction::AddInside, _)) => self.start_adding_chat_collection(id),
            Some((CollectionAction::Rename, _)) => {
                self.chats_state.adding_under.clear();
                self.chats_state.renaming = id;
                self.show_chat_list();
            }
            Some((CollectionAction::Colour, _)) => self.open_chat_colour(id),
            Some((CollectionAction::Archive, _)) => self.set_chat_collection_archived(id, true),
            Some((CollectionAction::Restore, _)) => self.set_chat_collection_archived(id, false),
            Some((CollectionAction::Trash, _)) => self.ask_trash_chat_collection(id),
            None => {}
        }
    }

    fn move_chat_to(&self, collection: String) {
        if let Some(id) = self.open_chat_id() {
            self.move_chat_into(id, collection);
        }
    }

    fn move_chat_into(&self, id: String, collection: String) {
        self.move_chats_into(vec![id], collection);
    }

    fn move_chats_into(&self, ids: Vec<String>, collection: String) {
        self.write(
            "move conversations",
            move |ctx| {
                let mut writes = Vec::new();
                for id in &ids {
                    writes.extend(chats::move_to_collection(
                        &ctx.editor,
                        ctx.model,
                        id,
                        &collection,
                    )?);
                }
                Ok(writes)
            },
            report(&self.ui, "move them"),
        );
    }

    fn bulk_move_chats(&mut self, collection: String) {
        let ids = self.picked_chats();
        self.chats_state.selection.clear();
        self.move_chats_into(ids, collection);
    }

    fn bulk_move_chats_new(&mut self, name: String) {
        let name = name.trim().to_string();
        let ids = self.picked_chats();
        if name.is_empty() || ids.is_empty() {
            return;
        }
        self.chats_state.selection.clear();
        self.add_chat_collection(name, None, ids);
    }

    fn press_chat(&mut self, id: String, command: bool, shift: bool) {
        if command || shift || !self.chats_state.selection.is_empty() {
            self.pick_chat(id, shift);
        } else {
            self.open_chat(&id);
        }
    }

    fn enter_chat_list(&mut self) {
        let state = &mut self.chats_state;
        state.cursor.jump_to_first(&state.listed);
        self.show_chat_selection();
    }

    fn move_chat_cursor(&mut self, delta: i32) {
        let open = self.open_chat_id();
        let state = &mut self.chats_state;
        if state.cursor.id().is_none() {
            if let Some(open) = open.filter(|open| state.listed.contains(open)) {
                state.cursor.set(&open);
            }
        }
        state.cursor.step(&state.listed, delta);
        self.show_chat_selection();
    }

    fn open_cursor_chat(&mut self) {
        if let Some(id) = self.chats_state.cursor.id().map(str::to_owned) {
            self.open_chat(&id);
        }
    }

    fn pick_chat(&mut self, id: String, shift: bool) {
        let state = &mut self.chats_state;
        state.cursor.set(&id);
        let open = state.thread.as_ref().map(|thread| thread.id.as_str());
        state.selection.press(&state.listed, open, &id, shift);
        self.show_chat_selection();
    }

    fn select_all_chats(&mut self) {
        let state = &mut self.chats_state;
        state.selection.toggle_all(&state.listed);
        self.show_chat_selection();
    }

    fn clear_chat_selection(&mut self) {
        self.chats_state.selection.clear();
        self.show_chat_selection();
    }

    fn show_chat_selection(&self) {
        let picked = &self.chats_state.selection.picked;
        self.chats.show_picked(picked, self.chats_state.cursor.id());
        self.with_chats(|bridge| bridge.set_selected_count(picked.len() as i32));
    }

    /// The picked ids in the order they are listed.
    fn picked_chats(&self) -> Vec<String> {
        let state = &self.chats_state;
        state.selection.ordered(&state.listed)
    }

    /// What a conversation's menu in the list offers.
    fn chat_row_actions(&self, id: &str) -> Vec<(RowAction, &'static str)> {
        if self.chat(id).is_none() {
            return Vec::new();
        }
        if self.is_in_picked_chats(id) {
            return vec![
                (RowAction::Merge, "Merge selected\u{2026}"),
                (RowAction::Move, "Move selected to\u{2026}"),
                (RowAction::Trash, "Move selected to trash"),
            ];
        }
        vec![
            (RowAction::Rename, "Rename"),
            (RowAction::Move, "Move to\u{2026}"),
            (RowAction::Export, "Export\u{2026}"),
            (RowAction::Trash, "Move to trash"),
        ]
    }

    /// Whether a conversation's menu is for all the ticked ones.
    fn is_in_picked_chats(&self, id: &str) -> bool {
        let picked = &self.chats_state.selection.picked;
        picked.len() > 1 && picked.contains(id)
    }

    /// Answers whether there is a choice to make next.
    fn chat_row_menu_chosen(&mut self, id: String, index: i32) -> bool {
        let actions = self.chat_row_actions(&id);
        let Some((action, _)) = usize::try_from(index).ok().and_then(|at| actions.get(at)) else {
            return false;
        };
        let several = self.is_in_picked_chats(&id);
        match action {
            RowAction::Merge => self.merge_picked_chats(),
            RowAction::Rename => {
                self.chats_state.renaming_row = id;
                self.show_chat_list();
            }
            RowAction::Move => {
                let ids = if several {
                    self.picked_chats()
                } else {
                    vec![id]
                };
                self.offer_row_choice(RowChoice::Move(ids));
                return true;
            }
            RowAction::Export => {
                self.offer_row_choice(RowChoice::Export(id));
                return true;
            }
            RowAction::Trash if several => self.ask_trash_chats(self.picked_chats()),
            RowAction::Trash => self.ask_trash_chat(id),
        }
        false
    }

    fn offer_row_choice(&mut self, choice: RowChoice) {
        let (heading, choices, create) = match &choice {
            RowChoice::Move(ids) => {
                let current = match ids.as_slice() {
                    [id] => self.chat(id).map(|chat| chat.collection_id.as_str()),
                    _ => None,
                };
                let choices = collection_choices(&self.source.chat_collections(), current);
                ("Move to", choices, "New collection")
            }
            RowChoice::Export(_) => {
                let choices = EXPORTS
                    .iter()
                    .enumerate()
                    .map(|(at, (label, _))| Choice {
                        key: at.to_string().into(),
                        label: (*label).into(),
                        ..Default::default()
                    })
                    .collect();
                ("Export an unencrypted copy as", choices, "")
            }
        };
        self.with_chats(|bridge| {
            bridge.set_row_choices_heading(heading.into());
            bridge.set_row_choices(ModelRc::new(VecModel::from(choices)));
            bridge.set_row_create_label(create.into());
        });
        self.chats_state.choosing = Some(choice);
    }

    fn pick_row_choice(&mut self, key: String) {
        match self.chats_state.choosing.take() {
            Some(RowChoice::Move(ids)) => {
                if ids.len() > 1 {
                    self.chats_state.selection.clear();
                }
                self.move_chats_into(ids, key);
            }
            Some(RowChoice::Export(id)) => {
                if let Ok(format) = key.parse() {
                    self.export_chat(id, format);
                }
            }
            None => {}
        }
    }

    fn pick_new_row_collection(&mut self, name: String) {
        let name = name.trim().to_string();
        let choosing = self.chats_state.choosing.take();
        if let Some(RowChoice::Move(ids)) = choosing.filter(|_| !name.is_empty()) {
            if ids.len() > 1 {
                self.chats_state.selection.clear();
            }
            self.add_chat_collection(name, None, ids);
        }
    }

    pub(super) fn start_chat_drag(&mut self, id: String, collection: bool) -> String {
        let (drag, label) = if collection {
            let label = model::collection_name(&self.source.chat_collections(), &id);
            (Drag::Collection(id), label)
        } else if self.chats_state.selection.picked.contains(&id)
            && self.chats_state.selection.picked.len() > 1
        {
            let ids = self.picked_chats();
            let label = counted(ids.len(), "conversation");
            (Drag::Conversations(ids), label)
        } else {
            let label = self
                .chat(&id)
                .map(|chat| model::visible(&chat.title))
                .unwrap_or_default();
            (Drag::Conversations(vec![id]), label)
        };
        self.chats_state.drag = Some(drag);
        label
    }

    /// Whether what is being dragged would change if dropped on `key`: a
    /// collection's id or "top". Nothing goes into an archived collection.
    pub(super) fn can_drop_chat(&self, key: &str) -> bool {
        let collections = self.source.chat_collections();
        let is_collection =
            key == default_chat_collection_id() || collections.iter().any(|each| each.id == key);
        if model::put_away(&collections).contains(key) {
            return false;
        }
        match &self.chats_state.drag {
            None => false,
            Some(Drag::Conversations(ids)) => {
                is_collection
                    && ids
                        .iter()
                        .any(|id| self.chat(id).is_some_and(|chat| chat.collection_id != key))
            }
            Some(Drag::Collection(id)) => {
                let parent = match key {
                    "top" => None,
                    _ if is_collection => Some(key),
                    _ => return false,
                };
                let current = collections
                    .iter()
                    .find(|each| each.id == *id)
                    .and_then(|each| each.parent_id.as_deref());
                current != parent && model::can_move_collection(&collections, id, parent)
            }
        }
    }

    pub(super) fn drop_chat(&mut self, key: String) {
        if !self.can_drop_chat(&key) {
            return;
        }
        match self.chats_state.drag.take() {
            Some(Drag::Conversations(ids)) => {
                self.chats_state.selection.clear();
                self.move_chats_into(ids, key);
            }
            Some(Drag::Collection(id)) => {
                let parent = (key != "top").then_some(key);
                if let Some(parent) = &parent {
                    self.chats_state.collapsed.remove(parent);
                }
                self.write(
                    "move a collection",
                    move |ctx| {
                        let Some(mut draft) = collection_draft(ctx.model, &id) else {
                            return Ok(Vec::new());
                        };
                        draft.parent_id = parent;
                        Ok(vec![ctx.editor.chat_collection(&id, &draft)?])
                    },
                    report(&self.ui, "move the collection"),
                );
            }
            None => {}
        }
    }

    fn set_chat_platform(&self, platform: String) {
        let Some(id) = self.open_chat_id() else {
            return;
        };
        self.write(
            "set the platform",
            move |ctx| {
                let platform = (!platform.is_empty()).then_some(platform.as_str());
                Ok(chats::set_platform(&ctx.editor, ctx.model, &id, platform)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "change the platform"),
        );
    }

    fn rename_chat_person(&self, person: String, name: String) {
        let Some(id) = self.open_chat_id() else {
            return;
        };
        self.write(
            "rename a participant",
            move |ctx| chats::rename_participant(&ctx.editor, ctx.model, &id, &person, &name),
            report(&self.ui, "rename them"),
        );
    }

    fn link_chat_person(&self, person: String, contact: Option<String>) {
        let Some(id) = self.open_chat_id() else {
            return;
        };
        self.write(
            "link a participant",
            move |ctx| {
                chats::link_participant(&ctx.editor, ctx.model, &id, &person, contact.as_deref())
            },
            report(&self.ui, "change the link"),
        );
    }

    fn toggle_chat_self(&self, person: String) {
        let Some(chat) = self.open_chat_id().and_then(|id| self.chat(&id)) else {
            return;
        };
        let id = chat.id.clone();
        let already = chat
            .participants
            .iter()
            .any(|each| each.id == person && each.is_self);
        self.write(
            "say which participant is you",
            move |ctx| {
                let own = (!already).then_some(person.as_str());
                chats::set_self(&ctx.editor, ctx.model, &id, own)
            },
            report(&self.ui, "change that"),
        );
    }

    fn open_chat_contact(&mut self, person: &str) {
        let contact = self
            .open_chat_id()
            .and_then(|id| self.chat(&id))
            .and_then(|chat| chat.participants.iter().find(|each| each.id == person))
            .and_then(|person| person.contact_id.clone());
        if let Some(contact) = contact {
            self.open_overview_contact(&contact);
        }
    }

    /// `format` is a place in [`EXPORTS`].
    fn export_chat(&self, id: String, format: usize) {
        let Some((_, format)) = EXPORTS.get(format).copied() else {
            return;
        };
        let Some(vault) = self.vault.clone() else {
            toast(
                &self.ui,
                "This is demo data, so it can't be exported.",
                NoticeTone::Info,
            );
            return;
        };
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(dir) = rfd::AsyncFileDialog::new()
                .set_title("Export to")
                .pick_folder()
                .await
            else {
                return;
            };
            toast(&ui, "Exporting\u{2026}", NoticeTone::Info);
            match vault
                .chat_export(id, dir.path().to_path_buf(), format)
                .await
            {
                Ok(Ok(folder)) => {
                    let name = folder
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    toast(&ui, &format!("Exported to {name}"), NoticeTone::Success);
                }
                Ok(Err(error)) => toast(
                    &ui,
                    &format!("Could not export: {error}"),
                    NoticeTone::Error,
                ),
                Err(_) => toast(&ui, "The vault is not running.", NoticeTone::Error),
            }
        });
    }

    pub(super) fn on_chat_transfer(&mut self, info: TransferInfo) {
        let finished = matches!(
            info.state,
            TransferState::Done | TransferState::Skipped | TransferState::Cancelled
        );
        match info.state {
            TransferState::Done => toast(
                &self.ui,
                &format!("Imported {}", info.name),
                NoticeTone::Success,
            ),
            TransferState::Skipped => toast(
                &self.ui,
                &format!("Everything in {} was already archived.", info.name),
                NoticeTone::Info,
            ),
            _ => {}
        }
        let transfers = &mut self.chats_state.transfers;
        let at = transfers.iter().position(|each| each.id == info.id);
        match (at, finished) {
            (Some(at), true) => {
                transfers.remove(at);
            }
            (Some(at), false) => transfers[at] = info,
            (None, false) => transfers.push(info),
            (None, true) => {}
        }
        self.show_chat_transfers();
    }

    fn show_chat_transfers(&mut self) {
        let rows = self
            .chats_state
            .transfers
            .iter()
            .map(transfer_row)
            .collect();
        self.chats.show_transfers(rows);
    }

    pub(super) fn chats_locked(&mut self) {
        self.close_thread();
        next(&IMPORT);
        self.chats_state = ChatsState::default();
        self.show_chat_transfers();
        self.with_chats(|bridge| {
            bridge.set_import_open(false);
            bridge.set_find_query("".into());
            bridge.set_copy_text("".into());
            bridge.set_import_people(ModelRc::default());
            bridge.set_import_chats(ModelRc::default());
            bridge.set_people(ModelRc::default());
            bridge.set_contacts(ModelRc::default());
        });
        self.clear_merge_bridge();
    }

    fn open_chat_import(&mut self) {
        next(&IMPORT);
        self.chats_state.import = Some(Import {
            zone: jiff::tz::TimeZone::system()
                .iana_name()
                .unwrap_or_default()
                .to_string(),
            ..Import::default()
        });
        self.show_chat_import();
    }

    fn close_chat_import(&mut self) {
        next(&IMPORT);
        self.chats_state.import = None;
        self.show_chat_import();
    }

    fn choose_chat_export(&self, folder: bool) {
        let _ = slint::spawn_local(async move {
            let dialog = rfd::AsyncFileDialog::new().set_title("Choose an export");
            let picked = if folder {
                dialog.pick_folder().await
            } else {
                dialog
                    .add_filter(
                        "Chat exports",
                        &["txt", "zip", "json", "html", "xml", "csv"],
                    )
                    .pick_file()
                    .await
            };
            if let Some(picked) = picked {
                let path = picked.path().to_path_buf();
                with_controller(|controller| controller.read_chat_export(path));
            }
        });
    }

    fn choose_import_media_folder(&self) {
        let _ = slint::spawn_local(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Choose the media folder")
                .pick_folder()
                .await;
            if let Some(picked) = picked {
                let folder = picked.path().to_path_buf();
                with_controller(|controller| controller.set_import_media_folder(folder));
            }
        });
    }

    fn set_import_media_folder(&mut self, folder: PathBuf) {
        let Some(import) = &mut self.chats_state.import else {
            return;
        };
        import.options.media_folder = Some(folder);
        let path = import.path.clone();
        self.read_chat_export(path);
    }

    pub(crate) fn read_chat_export(&mut self, path: PathBuf) {
        let Some(import) = &mut self.chats_state.import else {
            return;
        };
        // A new file starts over; the same one keeps what was said about it.
        if import.path != path {
            import.options = ReadOptions {
                day_first: true,
                ..ReadOptions::default()
            };
        }
        import.path = path.clone();
        import.reading = true;
        import.error.clear();
        let options = import.options.clone();
        let request = next(&IMPORT);
        self.show_chat_import();
        let _ = slint::spawn_local(async move {
            let read = images::off_thread(move || {
                chats::read_export(&path, &options).map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|| Err("The export could not be read.".into()));
            with_controller(|controller| controller.review_chat_export(request, read));
        });
    }

    fn review_chat_export(&mut self, request: u32, read: Result<ExportRead, String>) {
        if !latest(&IMPORT, request) {
            return;
        }
        let archived = self.source.stored_chats();
        let contacts = self.source.contacts_shown();
        let Some(import) = &mut self.chats_state.import else {
            return;
        };
        import.reading = false;
        match read {
            Ok(read) => {
                import.chats = model::review(&read, &archived, &contacts);
                // One that was merged says which thread it now shows in.
                for chat in &mut import.chats {
                    for (id, title) in &mut chat.targets {
                        let kept = self.source.chat_conversation(id);
                        if let Some(kept) = kept.filter(|kept| kept.id != *id) {
                            *title = format!("{title} (in {})", kept.title);
                        }
                    }
                }
                import.read = Some(read);
            }
            Err(error) => {
                import.read = None;
                import.error = error;
            }
        }
        self.show_chat_import();
    }

    fn show_chat_import(&self) {
        let Some(import) = &self.chats_state.import else {
            self.with_chats(|bridge| bridge.set_import_open(false));
            return;
        };
        let stage = if import.reading {
            ChatImportStage::Reading
        } else if import.read.is_some() {
            ChatImportStage::Review
        } else {
            ChatImportStage::Choose
        };
        let mut summary = String::new();
        let mut note = String::new();
        let mut ambiguous = false;
        let mut needs_zone = false;
        let mut columns = Vec::new();
        let mut column_items = ModelRc::default();
        let mut media_folder = String::new();
        if let Some(read) = &import.read {
            let format = read
                .import
                .chats
                .first()
                .map_or("", |chat| chat.format.as_str());
            let messages: usize = import.chats.iter().map(|chat| chat.messages).sum();
            summary = format!(
                "{}: {} conversation(s), {messages} messages, {} files.",
                model::source_name(format),
                import.chats.len(),
                read.media_found
            );
            let mut notes = Vec::new();
            if read.media_missing > 0 {
                notes.push(format!(
                    "{} file(s) the messages mention are not in the export.",
                    read.media_missing
                ));
            }
            if read.import.skipped > 0 {
                notes.push(format!(
                    "{} line(s) could not be read.",
                    read.import.skipped
                ));
            }
            notes.extend(model::csv_notes(read));
            note = notes.join(" ");
            ambiguous = read.import.date_order_ambiguous;
            needs_zone = model::needs_zone(read);
            if let Some(csv) = &read.csv {
                let mapping = &csv.mapping;
                let name = |column: Option<u32>| {
                    column
                        .and_then(|at| mapping.headers.get(at as usize))
                        .map_or("None", String::as_str)
                        .to_string()
                };
                columns = CSV_FIELDS
                    .iter()
                    .zip([
                        mapping.time,
                        mapping.sender,
                        mapping.text,
                        mapping.direction,
                        mapping.media_path,
                        mapping.has_media,
                        mapping.conversation,
                    ])
                    .filter(|(label, _)| !(csv.from_folder && **label == "Conversation"))
                    .map(|(label, column)| ChatCsvField {
                        label: (*label).into(),
                        value: name(column).into(),
                    })
                    .collect();
                column_items = menu::plain(
                    std::iter::once("None").chain(mapping.headers.iter().map(String::as_str)),
                );
                if mapping.media_path.is_some() && !csv.from_folder {
                    media_folder = import.options.media_folder.as_ref().map_or_else(
                        || "Same folder as the CSV".to_string(),
                        |folder| model::visible(&folder.to_string_lossy()),
                    );
                }
            }
        }
        let chats: Vec<ChatReviewRow> = import
            .chats
            .iter()
            .map(|chat| ChatReviewRow {
                title: model::visible(&chat.title).into(),
                detail: format!("{} messages", chat.messages).into(),
                include: chat.include,
                into: chat
                    .targets
                    .iter()
                    .find(|(id, _)| chat.into.as_ref() == Some(id))
                    .map(|(_, title)| model::visible(title))
                    .unwrap_or_default()
                    .into(),
                targets: target_choices(chat),
            })
            .collect();
        let people: Vec<ChatReviewPerson> = match import.chats.as_slice() {
            [only] => only
                .people
                .iter()
                .map(|person| ChatReviewPerson {
                    name: person.name.as_str().into(),
                    address: person.address.as_str().into(),
                    own: person.own,
                    contact: person
                        .contact
                        .as_ref()
                        .map(|contact| contact.name.clone())
                        .unwrap_or_default()
                        .into(),
                    link: person.link,
                })
                .collect(),
            _ => Vec::new(),
        };
        if import.chats.len() > 1 {
            let linked = import
                .chats
                .iter()
                .flat_map(|chat| &chat.people)
                .filter(|person| person.link)
                .count();
            if linked > 0 {
                note = format!(
                    "{note} {linked} participant(s) with a matching number or address will be linked to contacts."
                )
                .trim()
                .to_string();
            }
        }
        let ready = import.read.is_some() && import.chats.iter().any(|chat| chat.include);
        let (error, zone, day_first) = (
            import.error.clone(),
            import.zone.clone(),
            import.options.day_first,
        );
        self.with_chats(|bridge| {
            bridge.set_import_stage(stage);
            bridge.set_import_error(error.into());
            bridge.set_import_summary(summary.into());
            bridge.set_import_note(note.into());
            bridge.set_import_ambiguous(ambiguous);
            bridge.set_import_day_first(day_first);
            bridge.set_import_needs_zone(needs_zone);
            if bridge.get_import_zone().is_empty() || !bridge.get_import_open() {
                bridge.set_import_zone(zone.into());
            }
            bridge.set_import_columns(ModelRc::new(VecModel::from(columns)));
            bridge.set_import_column_items(column_items);
            bridge.set_import_media_folder(media_folder.into());
            bridge.set_import_chats(ModelRc::new(VecModel::from(chats)));
            bridge.set_import_people(ModelRc::new(VecModel::from(people)));
            bridge.set_import_ready(ready);
            bridge.set_import_open(true);
        });
    }

    fn set_import_day_first(&mut self, day_first: bool) {
        let Some(import) = &mut self.chats_state.import else {
            return;
        };
        import.options.day_first = day_first;
        let path = import.path.clone();
        self.read_chat_export(path);
    }

    /// `choice` is 0 for no column, else one past the column's place.
    fn set_import_column(&mut self, field: i32, choice: i32) {
        let Some(import) = &mut self.chats_state.import else {
            return;
        };
        let Some(mut mapping) = import
            .read
            .as_ref()
            .and_then(|read| read.csv.as_ref())
            .map(|csv| csv.mapping.clone())
        else {
            return;
        };
        let column = u32::try_from(choice - 1).ok();
        match field {
            0 => mapping.time = column,
            1 => mapping.sender = column,
            2 => mapping.text = column,
            3 => mapping.direction = column,
            4 => mapping.media_path = column,
            5 => mapping.has_media = column,
            6 => mapping.conversation = column,
            _ => return,
        }
        import.options.csv = Some(mapping);
        let path = import.path.clone();
        self.read_chat_export(path);
    }

    fn change_review(&mut self, apply: impl FnOnce(&mut Vec<ReviewChat>)) {
        if let Some(import) = &mut self.chats_state.import {
            apply(&mut import.chats);
        }
        self.show_chat_import();
    }

    fn run_chat_import(&mut self) {
        let Some(vault) = self.vault.clone() else {
            toast(
                &self.ui,
                "This is demo data, so it can't be changed.",
                NoticeTone::Info,
            );
            return;
        };
        let zone = self
            .ui
            .upgrade()
            .map(|ui| ui.global::<ChatsBridge>().get_import_zone().to_string())
            .unwrap_or_default();
        let Some(import) = &mut self.chats_state.import else {
            return;
        };
        let needs_zone = import.read.as_ref().is_some_and(model::needs_zone);
        if needs_zone && jiff::tz::TimeZone::get(zone.trim()).is_err() {
            import.error = "That time zone is not known. Write it like Europe/London.".into();
            self.show_chat_import();
            return;
        }
        let Some(request) = model::request(
            import.path.clone(),
            import.options.clone(),
            if needs_zone { &zone } else { "" },
            &import.chats,
        ) else {
            return;
        };
        self.close_chat_import();
        let ui = self.ui.clone();
        let reply = vault.chat_import(request);
        let _ = slint::spawn_local(async move {
            match reply.await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => toast(
                    &ui,
                    &format!("Could not import: {error}"),
                    NoticeTone::Error,
                ),
                Err(_) => toast(&ui, "The vault is not running.", NoticeTone::Error),
            }
        });
    }

    fn chat_transfer_action(&self, id: &str, retry: bool) {
        let (Some(vault), Ok(id)) = (&self.vault, id.parse()) else {
            return;
        };
        if retry {
            vault.drive_retry(id);
        } else {
            vault.drive_cancel(id);
        }
    }
}

/// Reads `wanted` of the thread's parts, up to the first that cannot be, whose
/// reason is last.
async fn read_parts(
    vault: &VaultHandle,
    view: &ChatThread,
    wanted: Vec<CoreChatPart>,
) -> (Vec<String>, Vec<CoreChatMessage>, Option<String>) {
    let mut parts = Vec::new();
    let mut messages = Vec::new();
    for part in wanted {
        let read = match part.transcript.clone() {
            Some(entry) => match vault.chat_transcript(entry).await {
                Ok(Ok(read)) => Ok(read),
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("The vault is not running.".into()),
            },
            None => Err("Some messages cannot be read on this device.".into()),
        };
        match read {
            Ok(read) => {
                messages.extend(view.adopt(&part, &read));
                parts.push(reading(&part));
            }
            Err(reason) => return (parts, messages, Some(reason)),
        }
    }
    (parts, messages, None)
}

#[derive(Clone, Copy)]
enum CollectionAction {
    AddInside,
    Rename,
    Colour,
    Archive,
    Restore,
    Trash,
}

#[derive(Clone, Copy)]
enum RowAction {
    Rename,
    Move,
    Export,
    Merge,
    Trash,
}

const COLLECTION_MENU: [(CollectionAction, &str); 5] = [
    (CollectionAction::AddInside, "New subcollection"),
    (CollectionAction::Rename, "Rename"),
    (CollectionAction::Colour, "Change colour"),
    (CollectionAction::Archive, "Archive collection"),
    (CollectionAction::Trash, "Move to trash"),
];

/// The stored collection to change, or the default one before it is stored.
fn target_choices(chat: &model::ReviewChat) -> ModelRc<Choice> {
    if chat.targets.is_empty() {
        return ModelRc::default();
    }
    let new = (String::new(), "New conversation".to_string());
    let choices: Vec<Choice> = std::iter::once(new)
        .chain(chat.targets.iter().cloned())
        .map(|(id, title)| Choice {
            current: chat.into.as_deref().unwrap_or_default() == id,
            label: model::visible(&title).into(),
            key: id.into(),
            ..Default::default()
        })
        .collect();
    ModelRc::new(VecModel::from(choices))
}

/// Where a conversation can be filed, with the collection it is in ticked.
fn collection_choices(collections: &[&CoreChatCollection], current: Option<&str>) -> Vec<Choice> {
    model::collection_rows(collections, &[], &HashSet::new())
        .into_iter()
        .map(|row| Choice {
            current: current == Some(row.id.as_str()),
            key: row.id.into(),
            label: row.name.into(),
            depth: row.depth,
            ..Default::default()
        })
        .collect()
}

fn collection_draft(model: &VaultModel, id: &str) -> Option<CoreChatCollectionDraft> {
    model
        .chat_collections()
        .find(|each| each.id == id)
        .map(|each| each.draft())
        .or_else(|| {
            (id == default_chat_collection_id()).then(|| chat_collection_parse(id, "{}").draft())
        })
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<ChatsBridge>();

    define_on!(bridge, controller);
    merge::wire(ui, controller);
    delete::wire(ui, controller);

    on!(on_select, |c, id| c.open_chat(&id));
    on!(on_press_row, |c, id, command, shift| c.press_chat(
        id.into(),
        command,
        shift
    ));
    on!(on_pick_row, |c, id, shift| c.pick_chat(id.into(), shift));
    on!(on_enter_list, |c| c.enter_chat_list());
    on!(on_move_cursor, |c, delta| c.move_chat_cursor(delta));
    on!(on_open_cursor, |c| c.open_cursor_chat());
    on!(on_select_all, |c| c.select_all_chats());
    on!(on_clear_selection, |c| c.clear_chat_selection());
    on!(on_bulk_move, |c, id| c.bulk_move_chats(id.into()));
    on!(on_bulk_move_new, |c, name| c
        .bulk_move_chats_new(name.into()));
    on!(on_bulk_trash, |c| {
        let ids = c.picked_chats();
        c.ask_trash_chats(ids);
    });
    on!(on_open_from_contact, |c, id| {
        c.go_to(Route::Chats);
        c.open_chat(&id);
    });
    on!(on_set_search, |c, query| c.set_chat_query(query.into()));
    on!(on_search_messages, |c| c.search_all_chats());
    on!(on_open_found, |c, index| {
        let hit = usize::try_from(index)
            .ok()
            .and_then(|at| c.chats_state.found.get(at).cloned());
        if let Some(hit) = hit {
            c.open_chat_at(&hit.conversation_id, &hit.part_id, hit.seq);
        }
    });
    on!(on_pick_sort, |c, index| {
        if let Some((key, _)) = usize::try_from(index).ok().and_then(|at| SORTS.get(at)) {
            c.prefs.chat_sort = key;
            c.save_prefs();
            c.show_chat_list();
        }
    });
    on!(on_show_trash, |c, on| {
        c.chats_state.in_trash = on;
        c.chats_state.selection.clear();
        if on {
            c.rest_chat_thread();
        }
        c.show_chat_list();
    });
    on!(on_rest_thread, |c| c.rest_chat_thread());
    on!(on_restore, |c, id| c.restore_chat(id.into()));
    on!(on_ask_purge, |c, id| c.ask_purge_chat(id.into()));
    on!(on_set_keep_downloaded, |c, keep| {
        c.prefs.chat_keep_downloaded = keep;
        c.save_prefs();
        c.show_chat_list();
        c.prefetch_chats();
    });
    on!(on_earlier, |c| c.earlier_messages());
    on!(on_later, |c| c.later_messages());
    on!(on_find, |c, query| c.find_in_chat(query.into()));
    on!(on_find_step, |c, delta| c.step_found_match(delta));
    on!(on_show_original, |c, reply| c.show_original(&reply));
    on!(on_retry_find, |c| {
        let query = c.chats_state.find.query.clone();
        c.find_in_chat(query);
    });
    on!(on_go_to_date, |c, text| c.go_to_chat_date(&text));
    on!(on_open_file, |c, id| c.open_chat_file(id.into()));
    on!(on_save_file, |c, id| c.download_drive_file(id.into()));
    on!(on_open_link, |c, link| c.open_chat_link(link.into()));
    on!(on_toggle_info, |c| {
        c.prefs.chat_info = !c.prefs.chat_info;
        c.save_prefs();
        c.show_chat_info();
    });
    on!(on_rename, |c, title| {
        if let Some(id) = c.open_chat_id() {
            c.rename_chat(id, title.into());
        }
    });
    on!(on_link_person, |c, person, contact| c.link_chat_person(
        person.into(),
        Some(SharedString::into(contact))
    ));
    on!(on_unlink_person, |c, person| c
        .link_chat_person(person.into(), None));
    on!(on_toggle_self, |c, person| c
        .toggle_chat_self(person.into()));
    on!(on_open_contact, |c, person| c.open_chat_contact(&person));
    on!(on_select_collection, |c, id| c
        .select_chat_collection(id.into()));
    on!(on_toggle_expanded, |c, id| {
        let id = String::from(id);
        if !c.chats_state.collapsed.remove(&id) {
            c.chats_state.collapsed.insert(id);
        }
        c.show_chat_list();
    });
    on!(on_start_add, |c, under| c
        .start_adding_chat_collection(under.into()));
    on!(on_commit_add, |c, name| c
        .commit_new_chat_collection(name.into()));
    on!(on_commit_rename, |c, id, name| c
        .rename_chat_collection(id.into(), name.into()));
    on!(on_cancel_naming, |c| c.cancel_chat_collection_naming());
    on!(on_collection_menu_chosen, |c, id, index| c
        .chat_collection_menu_chosen(id.into(), index));
    on!(on_collection_menu, |c, id| {
        let items: Vec<MenuItem> = c
            .chat_collection_actions(&id)
            .into_iter()
            .map(|(action, label)| MenuItem {
                label: label.into(),
                danger: matches!(action, CollectionAction::Trash),
                ..Default::default()
            })
            .collect();
        ModelRc::new(VecModel::from(items))
    });
    on!(on_row_menu, |c, id| {
        let items: Vec<MenuItem> = c
            .chat_row_actions(&id)
            .into_iter()
            .map(|(action, label)| MenuItem {
                label: label.into(),
                danger: matches!(action, RowAction::Trash),
                starts_section: matches!(action, RowAction::Trash),
                ..Default::default()
            })
            .collect();
        ModelRc::new(VecModel::from(items))
    });
    on!(on_row_menu_chosen, |c, id, index| c
        .chat_row_menu_chosen(id.into(), index));
    on!(on_row_choice_picked, |c, key| c.pick_row_choice(key.into()));
    on!(on_row_choice_new, |c, name| c
        .pick_new_row_collection(name.into()));
    on!(on_commit_row_rename, |c, id, title| c
        .commit_chat_row_rename(id.into(), title.into()));
    on!(on_cancel_row_rename, |c| {
        c.chats_state.renaming_row.clear();
        c.show_chat_list();
    });
    on!(on_move_to_collection, |c, id| c.move_chat_to(id.into()));
    on!(on_move_to_new_collection, |c, name| {
        let name = name.trim().to_string();
        let conversations: Vec<String> = c.open_chat_id().into_iter().collect();
        if !name.is_empty() && !conversations.is_empty() {
            c.add_chat_collection(name, None, conversations);
        }
    });
    on!(on_set_platform, |c, key| c.set_chat_platform(key.into()));
    on!(on_rename_person, |c, person, name| c
        .rename_chat_person(person.into(), name.into()));
    on!(on_export, |c, format| {
        if let (Some(id), Ok(format)) = (c.open_chat_id(), usize::try_from(format)) {
            c.export_chat(id, format);
        }
    });
    on!(on_ask_trash, |c| {
        if let Some(id) = c.open_chat_id() {
            c.ask_trash_chat(id);
        }
    });
    on!(on_cancel_transfer, |c, id| c
        .chat_transfer_action(&id, false));
    on!(on_retry_transfer, |c, id| c.chat_transfer_action(&id, true));
    on!(on_open_import, |c| c.open_chat_import());
    on!(on_close_import, |c| c.close_chat_import());
    on!(on_choose_file, |c| c.choose_chat_export(false));
    on!(on_choose_folder, |c| c.choose_chat_export(true));
    on!(on_choose_media_folder, |c| c.choose_import_media_folder());
    on!(on_set_day_first, |c, day_first| c
        .set_import_day_first(day_first));
    on!(on_set_column, |c, field, choice| c
        .set_import_column(field, choice));
    on!(on_toggle_include, |c, index| c.change_review(|chats| {
        if let Some(chat) = chats.get_mut(index as usize) {
            chat.include = !chat.include;
        }
    }));
    on!(on_set_target, |c, index, id| c.change_review(|chats| {
        model::set_target(chats, index as usize, &id);
    }));
    on!(on_toggle_own, |c, index| c.change_review(|chats| {
        if let [only] = chats.as_mut_slice() {
            let was = only.people.get(index as usize).is_some_and(|p| p.own);
            for (at, person) in only.people.iter_mut().enumerate() {
                person.own = at == index as usize && !was;
            }
        }
    }));
    on!(on_toggle_link, |c, index| c.change_review(|chats| {
        if let [only] = chats.as_mut_slice() {
            if let Some(person) = only.people.get_mut(index as usize) {
                person.link = !person.link;
            }
        }
    }));
    on!(on_run_import, |c| c.run_chat_import());
}

#[cfg(test)]
mod tests {
    use super::super::lock_tests::{advance_time, draw, headless_window};
    use super::super::*;
    use super::{
        run_search, unless_stopped, ChatHit, ChatSearch, Find, Pending, RowChoice, FIND_AFTER,
    };

    fn demo_controller(ui: &AppWindow) -> Controller {
        Controller::new(
            ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        )
    }

    #[test]
    fn a_dragged_conversation_drops_where_it_would_change() {
        let (_screen, ui) = headless_window();
        let mut controller = demo_controller(&ui);
        assert_eq!(
            controller.start_chat_drag("demo-chat".into(), false),
            "Weekend plans"
        );
        assert!(
            !controller.can_drop_chat("demo-walks"),
            "it is already there"
        );
        assert!(controller.can_drop_chat("demo-deliveries"));
        assert!(controller.can_drop_chat(&sealbook_core::default_chat_collection_id()));
        assert!(!controller.can_drop_chat("top"));
        assert!(!controller.can_drop_chat("no-such-collection"));
    }

    #[test]
    fn a_dragged_collection_goes_anywhere_but_under_itself() {
        let (_screen, ui) = headless_window();
        let mut controller = demo_controller(&ui);
        assert_eq!(
            controller.start_chat_drag("demo-friends".into(), true),
            "Friends"
        );
        assert!(!controller.can_drop_chat("demo-walks"), "its own child");
        assert!(!controller.can_drop_chat("top"), "already at the top");
        assert!(controller.can_drop_chat("demo-deliveries"));

        controller.start_chat_drag("demo-walks".into(), true);
        assert!(controller.can_drop_chat("top"));
        assert!(!controller.can_drop_chat("demo-friends"), "already there");
    }

    #[test]
    fn only_a_collection_other_than_the_default_can_be_archived() {
        let (_screen, ui) = headless_window();
        let controller = demo_controller(&ui);
        let labels = |id: &str| -> Vec<&str> {
            controller
                .chat_collection_actions(id)
                .into_iter()
                .map(|(_, label)| label)
                .collect()
        };
        assert!(labels("demo-walks").contains(&"Archive collection"));
        assert!(
            !labels(&sealbook_core::default_chat_collection_id()).contains(&"Archive collection")
        );
    }

    #[test]
    fn a_conversation_menu_offers_what_can_be_done_with_it() {
        let (_screen, ui) = headless_window();
        let controller = demo_controller(&ui);
        let labels: Vec<&str> = controller
            .chat_row_actions("demo-chat")
            .into_iter()
            .map(|(_, label)| label)
            .collect();
        assert_eq!(
            labels,
            [
                "Rename",
                "Move to\u{2026}",
                "Export\u{2026}",
                "Move to trash"
            ]
        );
        assert!(controller.chat_row_actions("no-such-chat").is_empty());
    }

    fn controller_listing_chats(ui: &AppWindow) -> Controller {
        let mut controller = demo_controller(ui);
        controller.show_chat_list();
        controller
    }

    fn shown_window(controller: &Controller) -> std::ops::Range<usize> {
        controller
            .chats_state
            .thread
            .as_ref()
            .unwrap()
            .window
            .clone()
    }

    #[test]
    fn a_thread_scrolled_back_returns_to_its_newest_message() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.open_chat("demo-chat");
        controller.show_long_demo_chat(300);

        controller.earlier_messages();
        assert_eq!(shown_window(&controller), 50..250);

        let scroll = controller.chats_state.scroll;
        controller.rest_chat_thread();
        assert_eq!(shown_window(&controller), 100..300);
        assert_ne!(controller.chats_state.scroll, scroll);
    }

    #[test]
    fn pressing_a_quote_shows_the_original_it_was_for() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.open_chat("demo-chat");
        controller.show_long_demo_chat(600);
        let thread = controller.chats_state.thread.as_mut().unwrap();
        thread.messages[599].reply_to = Some(20);
        thread.versions = [(20, 30)].into();

        controller.show_original("599");
        let thread = controller.chats_state.thread.as_ref().unwrap();
        assert_eq!(thread.highlight, Some(30));
        assert!(thread.window.contains(&30));

        let thread = controller.chats_state.thread.as_mut().unwrap();
        thread.messages[40].reply_to = Some(9_999);
        let before = shown_window(&controller);
        controller.show_original("40");
        assert_eq!(shown_window(&controller), before, "there is nowhere to go");
    }

    #[test]
    fn a_thread_still_loading_is_not_moved() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.open_chat("demo-chat");
        controller.show_long_demo_chat(300);
        controller.earlier_messages();
        controller.chats_state.thread.as_mut().unwrap().loading = true;

        controller.rest_chat_thread();
        assert_eq!(shown_window(&controller), 50..250);
    }

    #[test]
    fn pressing_a_row_opens_it_until_something_is_picked() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.press_chat("demo-chat".into(), false, false);
        assert_eq!(controller.open_chat_id().as_deref(), Some("demo-chat"));
        assert!(controller.chats_state.selection.picked.is_empty());

        // The open chat is where a selection starts, so it is ticked with the pressed one.
        controller.press_chat("demo-chat-2".into(), true, false);
        assert_eq!(controller.picked_chats(), ["demo-chat", "demo-chat-2"]);
        // With a selection under way a plain press ticks, so the open thread stays.
        controller.press_chat("demo-chat-2".into(), false, false);
        assert_eq!(controller.picked_chats(), ["demo-chat"]);
        assert_eq!(controller.open_chat_id().as_deref(), Some("demo-chat"));
    }

    #[test]
    fn shift_picks_a_range_and_select_all_toggles() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        let listed = controller.chats_state.listed.clone();
        assert!(listed.len() >= 2);

        controller.pick_chat(listed[0].clone(), false);
        controller.pick_chat(listed[listed.len() - 1].clone(), true);
        assert_eq!(controller.picked_chats(), listed);

        controller.clear_chat_selection();
        assert!(controller.chats_state.selection.picked.is_empty());
        controller.select_all_chats();
        assert_eq!(controller.picked_chats(), listed);
        controller.select_all_chats();
        assert!(controller.chats_state.selection.picked.is_empty());
    }

    #[test]
    fn ticking_shows_what_a_full_refresh_would() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        let bridge = ui.global::<crate::ChatsBridge>();
        let shown = || {
            let rows: Vec<_> = slint::Model::iter(&bridge.get_rows()).collect();
            (rows, bridge.get_selected_count())
        };

        controller.pick_chat("demo-chat".into(), false);
        let ticked = shown();
        assert_eq!(ticked.0.iter().filter(|row| row.picked).count(), 1);
        assert_eq!(ticked.1, 1);
        controller.show_chat_list();
        assert_eq!(shown(), ticked);
    }

    #[test]
    fn a_conversation_is_found_by_id_unless_it_is_in_the_trash() {
        use sealbook_core::{LocalObject, LocalVault, Outbox};
        use sealbook_vault::VaultModel;
        let object = |id: &str, payload: serde_json::Value| LocalObject {
            id: id.into(),
            content_type: "application/json".into(),
            revision: 1,
            tombstone: false,
            payload: payload.to_string(),
        };
        let vault = LocalVault {
            version: 1,
            latest_revision: 1,
            key_epoch: 1,
            objects: vec![
                object(
                    "kept",
                    serde_json::json!({"@type": "ChatConversation", "title": "A"}),
                ),
                object(
                    "binned",
                    serde_json::json!({"@type": "ChatConversation", "title": "B",
                        "trashedAt": "2026-01-01T00:00:00Z"}),
                ),
                object("note", serde_json::json!({"@type": "Note", "title": "C"})),
            ],
        };
        let model = VaultModel::rebuild(&vault, &Outbox::default());
        let source = Source::Live(live::Live::new(std::sync::Arc::new(model)));

        assert_eq!(source.chat_conversation("kept").unwrap().title, "A");
        for id in ["binned", "note", "missing"] {
            assert!(source.chat_conversation(id).is_none(), "{id}");
        }
    }

    fn found(seqs: &[u64], unsearched: bool, truncated: bool) -> Result<ChatSearch, String> {
        Ok(ChatSearch {
            hits: seqs
                .iter()
                .map(|seq| ChatHit {
                    conversation_id: "demo-chat".into(),
                    part_id: "part".into(),
                    seq: *seq,
                    at: String::new(),
                    from: None,
                    snippet: String::new(),
                })
                .collect(),
            unsearched: unsearched.then(|| "demo-chat".into()).into_iter().collect(),
            truncated,
        })
    }

    #[test]
    fn finding_says_no_matches_only_after_reading_everything() {
        for (result, status, warned) in [
            (found(&[], false, false), "No matches", false),
            (found(&[], true, false), "", true),
            (Err("offline".into()), "", true),
            (found(&[5, 2], false, false), "1 of 2", false),
            (found(&[5, 2], true, false), "1 of 2", true),
            (found(&[5, 2], false, true), "1 of 2+", false),
        ] {
            let mut find = Find {
                query: "maps".into(),
                searching: true,
                ..Find::default()
            };
            assert_eq!(find.status(), "Searching\u{2026}");
            find.finish(result);
            assert_eq!(find.status(), status);
            assert_eq!(!find.problem.is_empty(), warned, "{}", find.problem);
        }
    }

    #[test]
    fn finding_waits_for_typing_to_pause() {
        let (_screen, ui) = headless_window();
        let controller: Shared = Rc::new(std::cell::RefCell::new(demo_controller(&ui)));
        install(&controller);
        controller.borrow_mut().open_chat("demo-chat");
        let searching = || controller.borrow().chats_state.find.searching;
        let short = FIND_AFTER * 3 / 5;

        controller.borrow_mut().find_in_chat("ma".into());
        advance_time(short);
        controller.borrow_mut().find_in_chat("map".into());
        advance_time(short);
        assert!(searching(), "the second letter starts the wait again");
        advance_time(short);
        assert!(!searching());

        controller.borrow_mut().find_in_chat("maps".into());
        controller.borrow_mut().find_in_chat(String::new());
        advance_time(FIND_AFTER * 2);
        let find = &controller.borrow().chats_state.find;
        assert_eq!((find.status(), find.problem.as_str()), (String::new(), ""));
    }

    #[test]
    fn a_search_nobody_waits_for_stops() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        use tokio::sync::oneshot;

        let mut cx = Context::from_waker(Waker::noop());
        let (stop, stopped) = oneshot::channel();
        let (answer, reply) = oneshot::channel::<u8>();
        let mut search = Box::pin(unless_stopped(stopped, reply));
        assert!(search.as_mut().poll(&mut cx).is_pending());
        drop(stop);
        assert!(matches!(search.as_mut().poll(&mut cx), Poll::Ready(None)));
        drop(search);
        assert!(answer.is_closed(), "which is what the vault stops on");

        let (_stop, stopped) = oneshot::channel();
        let mut search = Box::pin(unless_stopped(stopped, std::future::ready(7)));
        assert!(matches!(
            search.as_mut().poll(&mut cx),
            Poll::Ready(Some(7))
        ));
    }

    #[test]
    fn opening_a_conversation_leaves_a_search_of_them_all_running() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        let search = || Some(run_search(std::future::pending(), |()| ()));
        controller.chats_state.searching_all = search();
        controller.open_chat("demo-chat");
        controller.chats_state.find.running = search();
        controller.open_chat("demo-chat-2");
        assert!(controller.chats_state.searching_all.is_some());
        assert!(controller.chats_state.find.running.is_none());

        controller.set_chat_query("maps".into());
        assert!(controller.chats_state.searching_all.is_none());
    }

    /// The menu, the choice after it and the name field, as they are used.
    #[test]
    fn a_conversation_is_moved_exported_and_renamed_from_its_menu() {
        use slint::platform::{Key, PointerEventButton, WindowEvent};

        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        ui.global::<crate::AuthBridge>()
            .set_step(crate::AuthStep::Main);
        ui.global::<crate::ShellBridge>().set_route(Route::Chats);
        let controller: Shared = Rc::new(std::cell::RefCell::new(controller_listing_chats(&ui)));
        super::wire(&ui, &controller);
        crate::app::choices::wire(&ui);
        let bridge = ui.global::<crate::ChatsBridge>();
        let settle = || {
            for _ in 0..3 {
                advance_time(std::time::Duration::from_millis(50));
                draw(&screen);
            }
        };
        let press = |x: f32, y: f32, button: PointerEventButton| {
            let position = slint::LogicalPosition::new(x, y);
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                ui.window().dispatch_event(event);
            }
            settle();
        };
        let key = |text: slint::SharedString| {
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            settle();
        };
        // The first conversation's menu, then its entry at `index`.
        let choose = |index: u8| {
            press(450.0, 78.0, PointerEventButton::Right);
            press(
                480.0,
                97.0 + f32::from(index) * 32.0,
                PointerEventButton::Left,
            );
        };
        let picked = Rc::new(std::cell::RefCell::new(Vec::new()));
        bridge.on_row_choice_picked({
            let picked = picked.clone();
            move |key| picked.borrow_mut().push(key.to_string())
        });
        settle();
        let first = controller.borrow().chats_state.listed[0].clone();

        choose(1);
        assert_eq!(
            controller.borrow().chats_state.choosing,
            Some(RowChoice::Move(vec![first.clone()]))
        );
        let choices: Vec<_> = slint::Model::iter(&bridge.get_row_choices()).collect();
        assert_eq!(choices.iter().filter(|each| each.current).count(), 1);
        // Below the heading.
        press(480.0, 127.0, PointerEventButton::Left);
        assert_eq!(picked.take(), [choices[0].key.as_str()]);

        choose(2);
        assert_eq!(
            controller.borrow().chats_state.choosing,
            Some(RowChoice::Export(first.clone()))
        );
        press(480.0, 157.0, PointerEventButton::Left);
        assert_eq!(picked.take(), ["1"]);

        let renamed = Rc::new(std::cell::RefCell::new(Vec::new()));
        bridge.on_commit_row_rename({
            let (renamed, controller) = (renamed.clone(), controller.clone());
            move |id, title| {
                renamed.borrow_mut().push(title.to_string());
                let mut controller = controller.borrow_mut();
                controller.commit_chat_row_rename(id.into(), title.into());
            }
        });
        choose(0);
        assert_eq!(bridge.get_renaming_row(), first);
        key(Key::Escape.into());
        assert_eq!(bridge.get_renaming_row(), "");
        assert!(renamed.borrow().is_empty());
        choose(0);
        // The title starts selected, so typing takes its place.
        key("W".into());
        key(Key::Return.into());
        assert_eq!(renamed.borrow().first().map(String::as_str), Some("W"));
        assert_eq!(bridge.get_renaming_row(), "");
    }

    #[test]
    fn arrows_start_from_the_open_conversation() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        let listed = controller.chats_state.listed.clone();
        let current = || {
            slint::Model::iter(&ui.global::<crate::ChatsBridge>().get_rows())
                .filter(|row| row.current)
                .map(|row| row.id.to_string())
                .collect::<Vec<_>>()
        };

        controller.move_chat_cursor(1);
        assert_eq!(current(), [listed[0].as_str()]);
        controller.open_chat(&listed[1]);
        assert!(current().is_empty());
        controller.move_chat_cursor(-1);
        assert_eq!(current(), [listed[0].as_str()]);
        assert_eq!(controller.open_chat_id().as_ref(), Some(&listed[1]));

        controller.show_chat_list();
        assert_eq!(current(), [listed[0].as_str()], "a refresh keeps the place");
        controller.set_chat_query("matches nothing".into());
        controller.set_chat_query(String::new());
        assert!(current().is_empty());
    }

    #[test]
    fn the_arrow_keys_and_enter_walk_and_open_the_list() {
        use crate::chats::model::ListRow;
        use slint::platform::{Key, PointerEventButton, WindowEvent};

        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        ui.global::<crate::AuthBridge>()
            .set_step(crate::AuthStep::Main);
        ui.global::<crate::ShellBridge>().set_route(Route::Chats);
        let controller: Shared = Rc::new(std::cell::RefCell::new(controller_listing_chats(&ui)));
        super::wire(&ui, &controller);
        let bridge = ui.global::<crate::ChatsBridge>();
        let settle = || {
            for _ in 0..3 {
                advance_time(std::time::Duration::from_millis(50));
                draw(&screen);
            }
        };
        let key = |text: slint::SharedString| {
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            settle();
        };
        let open = || controller.borrow().open_chat_id();
        let cursor = || {
            let controller = controller.borrow();
            controller.chats_state.cursor.id().map(str::to_owned)
        };
        settle();
        let listed = controller.borrow().chats_state.listed.clone();

        key(Key::Return.into());
        assert_eq!(open(), None, "no row to open yet");
        key(Key::DownArrow.into());
        key(Key::DownArrow.into());
        assert_eq!(open(), None);
        key(Key::Return.into());
        assert_eq!(open().as_ref(), Some(&listed[1]));
        key(Key::UpArrow.into());
        key(Key::Return.into());
        assert_eq!(open().as_ref(), Some(&listed[0]));

        // The search field keeps its keys until Down hands them to the list.
        bridge.set_search_request(bridge.get_search_request() + 1);
        settle();
        key(Key::UpArrow.into());
        assert_eq!(cursor(), None);
        key(Key::DownArrow.into());
        assert_eq!(cursor().as_ref(), Some(&listed[0]));
        key(Key::DownArrow.into());
        assert_eq!(cursor().as_ref(), Some(&listed[1]));

        // A list longer than the pane scrolls to keep the keyboard's row in view.
        let pressed = Rc::new(std::cell::RefCell::new(Vec::new()));
        bridge.on_press_row({
            let pressed = pressed.clone();
            move |id, _, _| pressed.borrow_mut().push(id.to_string())
        });
        {
            let mut controller = controller.borrow_mut();
            let rows: Vec<ListRow> = (0..20)
                .map(|at| ListRow {
                    id: format!("row-{at}"),
                    title: format!("Row {at}"),
                    preview: String::new(),
                    when: String::new(),
                    color: None,
                    platform: String::new(),
                    faces: Vec::new(),
                })
                .collect();
            controller.chats_state.listed = rows.iter().map(|row| row.id.clone()).collect();
            controller.chats_state.cursor.clear();
            controller
                .chats
                .show_list(&rows, None, &Default::default(), None, false);
        }
        settle();
        let click = |y: f32| {
            let position = slint::LogicalPosition::new(450.0, y);
            let button = PointerEventButton::Left;
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                ui.window().dispatch_event(event);
            }
            settle();
        };
        for _ in 0..20 {
            key(Key::DownArrow.into());
        }
        click(720.0);
        for _ in 0..19 {
            key(Key::UpArrow.into());
        }
        click(78.0);
        assert_eq!(pressed.take(), ["row-19", "row-0"]);
    }

    #[test]
    fn the_find_shortcut_goes_to_the_open_conversation_or_the_list() {
        use slint::platform::WindowEvent;

        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        ui.global::<crate::AuthBridge>()
            .set_step(crate::AuthStep::Main);
        ui.global::<crate::ShellBridge>().set_route(Route::Chats);
        let mut controller = controller_listing_chats(&ui);
        let bridge = ui.global::<crate::ChatsBridge>();
        let settle = || {
            for _ in 0..3 {
                advance_time(std::time::Duration::from_millis(50));
                draw(&screen);
            }
        };
        let press = |controller: &mut Controller, key: &str| {
            settle();
            controller.find_here();
            settle();
            let text = slint::SharedString::from(key);
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };

        press(&mut controller, "a");
        assert_eq!(
            (bridge.get_query(), bridge.get_find_query()),
            ("a".into(), "".into())
        );
        controller.open_chat("demo-chat");
        press(&mut controller, "b");
        assert_eq!(bridge.get_find_query(), "b");
    }

    #[test]
    fn a_selection_drops_what_leaves_the_list() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.pick_chat("demo-chat".into(), false);
        controller
            .chats_state
            .selection
            .picked
            .insert("gone".into());
        controller.show_chat_list();
        assert_eq!(controller.picked_chats(), ["demo-chat"]);
        assert!(!controller.chats_state.selection.picked.contains("gone"));

        controller.select_chat_collection("demo-deliveries".into());
        assert!(controller.chats_state.selection.picked.is_empty());
    }

    #[test]
    fn dragging_a_picked_row_carries_the_whole_selection() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.select_all_chats();
        assert_eq!(
            controller.start_chat_drag("demo-chat".into(), false),
            "2 conversations"
        );
        assert!(
            controller.can_drop_chat("demo-walks"),
            "one of them is elsewhere"
        );
        assert!(!controller.can_drop_chat("no-such-collection"));

        // A row outside the selection drags alone.
        controller.clear_chat_selection();
        controller.pick_chat("demo-chat-2".into(), false);
        assert_eq!(
            controller.start_chat_drag("demo-chat".into(), false),
            "Weekend plans"
        );
    }

    #[test]
    fn the_menu_of_a_picked_row_trashes_the_selection() {
        let (_screen, ui) = headless_window();
        let mut controller = controller_listing_chats(&ui);
        controller.select_all_chats();
        let labels: Vec<&str> = controller
            .chat_row_actions("demo-chat")
            .into_iter()
            .map(|(_, label)| label)
            .collect();
        assert_eq!(
            labels,
            [
                "Merge selected\u{2026}",
                "Move selected to\u{2026}",
                "Move selected to trash"
            ]
        );

        assert!(controller.chat_row_menu_chosen("demo-chat".into(), 1));
        match &controller.chats_state.choosing {
            Some(RowChoice::Move(ids)) => assert_eq!(ids.len(), 2),
            other => panic!("expected both to be moved, got {other:?}"),
        }
        assert!(!controller.chat_row_menu_chosen("demo-chat".into(), 2));
        match &controller.chats_state.pending {
            Some(Pending::TrashChats(ids)) => assert_eq!(ids.len(), 2),
            other => panic!("expected a bulk trash to be pending, got {other:?}"),
        }
    }
}
