//! What the search palette searches and the rows it lists. Matching, ranking
//! and snippets are core's [`VaultIndex`].

use std::collections::HashSet;

use sealbook_core::{
    resolve_address_book_id, resolve_collection_id, resolve_notebook_id, resolve_task_list_id,
    CoreAccountSettings, CoreAddressBook, CoreBookName, CoreBookmark, CoreBookmarkCollection,
    CoreCalendar, CoreCalendarEvent, CoreChatConversation, CoreContact, CoreContactSource,
    CoreDriveFile, CoreDriveFolder, CoreNote, CoreNotebook, CoreSearchContainer, CoreSearchHit,
    CoreSearchKind, CoreSearchSource, CoreTask, CoreTaskList, VaultIndex,
};

use crate::{bookmarks, notes, tasks};

/// Results listed per kind.
pub const PER_KIND: u32 = 5;

/// The vault's records, with whatever is in the trash already left out.
#[derive(Default)]
pub struct Inputs<'a> {
    pub contacts: Vec<&'a CoreContact>,
    pub books: Vec<&'a CoreAddressBook>,
    pub calendars: Vec<&'a CoreCalendar>,
    pub events: Vec<&'a CoreCalendarEvent>,
    pub notes: Vec<&'a CoreNote>,
    pub notebooks: Vec<&'a CoreNotebook>,
    pub bookmarks: Vec<&'a CoreBookmark>,
    pub collections: Vec<&'a CoreBookmarkCollection>,
    pub tasks: Vec<&'a CoreTask>,
    pub task_lists: Vec<&'a CoreTaskList>,
    pub drive_files: Vec<&'a CoreDriveFile>,
    pub drive_folders: Vec<&'a CoreDriveFolder>,
    pub chats: Vec<&'a CoreChatConversation>,
}

#[derive(Default)]
struct Indexed {
    contacts: Vec<CoreContactSource>,
    books: Vec<CoreBookName>,
    sources: Vec<CoreSearchSource>,
    containers: Vec<CoreSearchContainer>,
}

impl Indexed {
    fn add(&mut self, kind: CoreSearchKind, id: &str, raw: &str) {
        self.sources.push(CoreSearchSource {
            kind,
            id: id.to_string(),
            raw: raw.to_string(),
        });
    }

    fn name(&mut self, kind: CoreSearchKind, id: &str, name: &str) {
        self.containers.push(CoreSearchContainer {
            kind,
            id: id.to_string(),
            name: name.to_string(),
        });
    }
}

/// What each screen lists by default, as the web's palette searches. Archived
/// records, anything in an archived container, finished tasks and disabled
/// features are left out. Hiding a container from the overviews leaves nothing
/// out.
fn indexed(inputs: &Inputs, settings: &CoreAccountSettings) -> Indexed {
    let mut out = Indexed::default();

    if settings.is_enabled("contacts") {
        let archived: HashSet<&str> = inputs
            .books
            .iter()
            .filter(|book| book.archived)
            .map(|book| book.id.as_str())
            .collect();
        out.contacts = inputs
            .contacts
            .iter()
            .filter(|contact| {
                let book = resolve_address_book_id(Some(contact.address_book_id.clone()));
                !contact.archived && !archived.contains(book.as_str())
            })
            .map(|contact| CoreContactSource {
                id: contact.id.clone(),
                raw: contact.raw.clone(),
            })
            .collect();
        out.books = inputs
            .books
            .iter()
            .map(|book| CoreBookName {
                id: book.id.clone(),
                name: book.name.clone(),
            })
            .collect();
    }

    if settings.is_enabled("calendar") {
        let archived: HashSet<&str> = inputs
            .calendars
            .iter()
            .filter(|calendar| calendar.archived)
            .map(|calendar| calendar.id.as_str())
            .collect();
        for event in &inputs.events {
            let shelved = event
                .calendar_id
                .as_deref()
                .is_some_and(|id| archived.contains(id));
            if !shelved {
                out.add(CoreSearchKind::Event, &event.id, &event.raw);
            }
        }
        for calendar in &inputs.calendars {
            out.name(CoreSearchKind::Event, &calendar.id, &calendar.name);
        }
    }

    if settings.is_enabled("notes") {
        let archived = notes::model::flagged(&inputs.notebooks, |book| book.archived);
        for note in &inputs.notes {
            if !archived.contains(&resolve_notebook_id(Some(note.notebook_id.clone()))) {
                out.add(CoreSearchKind::Note, &note.id, &note.raw);
            }
        }
        for book in &inputs.notebooks {
            if !archived.contains(&book.id) {
                out.name(CoreSearchKind::Note, &book.id, &book.name);
            }
        }
    }

    if settings.is_enabled("bookmarks") {
        let archived = bookmarks::model::flagged(&inputs.collections, |entry| entry.archived);
        for bookmark in &inputs.bookmarks {
            let home = resolve_collection_id(Some(bookmark.collection_id.clone()));
            if !archived.contains(&home) {
                out.add(CoreSearchKind::Bookmark, &bookmark.id, &bookmark.raw);
            }
        }
        for entry in &inputs.collections {
            if !archived.contains(&entry.id) {
                out.name(CoreSearchKind::Bookmark, &entry.id, &entry.name);
            }
        }
    }

    if settings.is_enabled("tasks") {
        let archived = tasks::model::flagged(&inputs.task_lists, |list| list.archived);
        for task in &inputs.tasks {
            let list = resolve_task_list_id(Some(task.task_list_id.clone()));
            if !task.done && !archived.contains(&list) {
                out.add(CoreSearchKind::Task, &task.id, &task.raw);
            }
        }
        for list in &inputs.task_lists {
            if !archived.contains(&list.id) {
                out.name(CoreSearchKind::Task, &list.id, &list.name);
            }
        }
    }

    if settings.is_enabled("drive") {
        for file in &inputs.drive_files {
            out.add(CoreSearchKind::File, &file.id, &file.raw);
        }
        let none = HashSet::new();
        let root = sealbook_core::default_drive_folder_id();
        out.name(CoreSearchKind::File, &root, "Drive");
        for folder in &inputs.drive_folders {
            let mut path = vec!["Drive".to_string()];
            path.extend(
                crate::drive::model::path_to(&inputs.drive_folders, &none, &folder.id)
                    .into_iter()
                    .map(|crumb| crumb.name),
            );
            out.name(CoreSearchKind::File, &folder.id, &path.join(" / "));
        }
    }

    if settings.is_enabled("chats") {
        for chat in &inputs.chats {
            out.add(CoreSearchKind::Chat, &chat.id, &chat.raw);
        }
    }

    out
}

pub fn build_index(inputs: &Inputs, settings: &CoreAccountSettings) -> VaultIndex {
    let indexed = indexed(inputs, settings);
    VaultIndex::new(
        &indexed.contacts,
        &indexed.books,
        &indexed.sources,
        &indexed.containers,
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub kind: CoreSearchKind,
    pub id: String,
    /// The group's name on its first row, empty on the rest.
    pub heading: &'static str,
    pub title: String,
    pub snippet: String,
    pub detail: String,
}

fn heading(kind: CoreSearchKind) -> &'static str {
    match kind {
        CoreSearchKind::Contact => "Contacts",
        CoreSearchKind::Event => "Calendar",
        CoreSearchKind::Note => "Notes",
        CoreSearchKind::Bookmark => "Bookmarks",
        CoreSearchKind::Task => "Tasks",
        CoreSearchKind::File => "Files",
        CoreSearchKind::Chat => "Messages",
    }
}

/// The palette's rows, in the order core ranked the hits. An event shows its
/// date, which core leaves to the host's time zone.
pub fn rows(hits: &[CoreSearchHit], event_date: impl Fn(&str) -> Option<String>) -> Vec<RowData> {
    let mut last = None;
    hits.iter()
        .map(|hit| {
            let first = last.replace(hit.kind) != Some(hit.kind);
            let date = (hit.kind == CoreSearchKind::Event)
                .then(|| event_date(&hit.id))
                .flatten();
            RowData {
                kind: hit.kind,
                id: hit.id.clone(),
                heading: if first { heading(hit.kind) } else { "" },
                title: hit.title.clone(),
                snippet: hit.snippet.clone().unwrap_or_default(),
                detail: date.or_else(|| hit.context.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

/// The highlight after moving `delta` rows, wrapping at both ends.
pub fn step(cursor: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (cursor as isize + delta).rem_euclid(len as isize) as usize
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
