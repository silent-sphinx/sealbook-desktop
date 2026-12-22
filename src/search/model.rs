//! What search covers and the rows it lists. Matching, ranking
//! and snippets are core's [`VaultIndex`].

use std::collections::HashSet;

use sealbook_core::{
    name_key, resolve_address_book_id, resolve_collection_id, resolve_notebook_id,
    resolve_task_list_id, CoreAccountSettings, CoreBookName, CoreContactSource,
    CoreSearchContainer, CoreSearchHit, CoreSearchKind, CoreSearchSource, VaultIndex,
};

use crate::app::live_view::LiveView;
use crate::{bookmarks, notes, tasks};

/// Results listed per kind.
pub const PER_KIND: u32 = 5;
/// Results listed when search keeps to one kind.
pub const PER_SCOPE: u32 = 30;
/// A match further into a line than this is left unmarked: the part before it
/// cannot be shortened, so it would push the match out of the row.
const MARK_WITHIN: usize = 44;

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
fn indexed(inputs: &LiveView, settings: &CoreAccountSettings) -> Indexed {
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

pub fn build_index(inputs: &LiveView, settings: &CoreAccountSettings) -> VaultIndex {
    let indexed = indexed(inputs, settings);
    VaultIndex::new(
        &indexed.contacts,
        &indexed.books,
        &indexed.sources,
        &indexed.containers,
    )
}

/// A line split around what matched in it. All of it is `rest` when nothing did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marked {
    pub lead: String,
    pub hit: String,
    pub rest: String,
}

/// Splits `text` around the first of the query's words found in it, with case and
/// accents folded as core folds them to match.
pub fn mark(text: &str, query: &str) -> Marked {
    let whole = || Marked {
        rest: text.to_string(),
        ..Marked::default()
    };
    // Folding can change a character's length, so each folded byte keeps the
    // place of the character it came from.
    let mut folded = String::new();
    let mut origin = Vec::new();
    for (at, c) in text.char_indices() {
        let piece = name_key(c.encode_utf8(&mut [0; 4]));
        origin.extend(std::iter::repeat_n(at, piece.len()));
        folded.push_str(&piece);
    }
    let query = name_key(query);
    let Some((from, length)) = query
        .split_whitespace()
        .filter_map(|word| Some((folded.find(word)?, word.len())))
        .min_by_key(|&(from, length)| (from, std::cmp::Reverse(length)))
    else {
        return whole();
    };
    let start = origin[from];
    let last = origin[from + length - 1];
    // With any accent stored after the last letter, which folds to nothing.
    let end = text[last..]
        .char_indices()
        .skip(1)
        .find(|(_, c)| !name_key(c.encode_utf8(&mut [0; 4])).is_empty())
        .map_or(text.len(), |(at, _)| last + at);
    if text[..start].chars().count() > MARK_WITHIN {
        return whole();
    }
    Marked {
        lead: text[..start].to_string(),
        hit: text[start..end].to_string(),
        rest: text[end..].to_string(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub kind: CoreSearchKind,
    pub id: String,
    /// The group's name on its first row, empty on the rest.
    pub heading: &'static str,
    pub title: String,
    pub marked_title: Marked,
    pub snippet: String,
    pub marked_snippet: Marked,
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

/// The rows to list, in the order core ranked the hits. An event shows its
/// date, which core leaves to the host's time zone.
pub fn rows(
    hits: &[CoreSearchHit],
    query: &str,
    event_date: impl Fn(&str) -> Option<String>,
) -> Vec<RowData> {
    let mut last = None;
    hits.iter()
        .map(|hit| {
            let first = last.replace(hit.kind) != Some(hit.kind);
            let date = (hit.kind == CoreSearchKind::Event)
                .then(|| event_date(&hit.id))
                .flatten();
            let snippet = hit.snippet.clone().unwrap_or_default();
            RowData {
                kind: hit.kind,
                id: hit.id.clone(),
                heading: if first { heading(hit.kind) } else { "" },
                title: hit.title.clone(),
                marked_title: mark(&hit.title, query),
                marked_snippet: mark(&snippet, query),
                snippet,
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
