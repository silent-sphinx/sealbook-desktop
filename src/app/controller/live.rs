//! The unlocked vault's model, with the trash state worked out once per snapshot.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::Arc;

use sealbook_core::{trash_roots, CoreChatThread, TrashNode, TrashRoot};
use sealbook_vault::{chats, trash, VaultModel};

use super::Source;
use crate::app::live_view::LiveView;

#[derive(Default)]
pub struct Live {
    model: Arc<VaultModel>,
    nodes: Vec<TrashNode>,
    hidden: HashSet<String>,
    threads: OnceCell<Threads>,
}

/// The message threads that show, and which one each conversation is in.
#[derive(Default)]
struct Threads {
    all: Vec<CoreChatThread>,
    by_conversation: HashMap<String, usize>,
}

impl Live {
    pub fn new(model: Arc<VaultModel>) -> Self {
        let nodes = trash::nodes(&model);
        let hidden = sealbook_core::trash_hidden(&nodes);
        Self {
            model,
            nodes,
            hidden,
            threads: OnceCell::new(),
        }
    }

    fn threads(&self) -> &Threads {
        self.threads.get_or_init(|| {
            let all = chats::grouped(&self.model);
            let by_conversation = all
                .iter()
                .enumerate()
                .flat_map(|(at, thread)| {
                    thread
                        .sources
                        .iter()
                        .map(move |source| (source.id.clone(), at))
                })
                .collect();
            Threads {
                all,
                by_conversation,
            }
        })
    }

    pub fn chat_threads(&self) -> &[CoreChatThread] {
        &self.threads().all
    }

    /// The thread a conversation is kept or merged in.
    pub fn chat_thread_of(&self, id: &str) -> Option<&CoreChatThread> {
        let threads = self.threads();
        threads.by_conversation.get(id).map(|&at| &threads.all[at])
    }

    /// Ids left out of the live views, because they or something above them
    /// is in the trash.
    pub fn hidden(&self) -> &HashSet<String> {
        &self.hidden
    }

    /// What the trash lists. Read against `now_secs` each time so the days
    /// left stay current while a snapshot is on screen.
    pub fn trash_roots(&self, now_secs: i64) -> Vec<TrashRoot> {
        trash_roots(&self.nodes, now_secs)
    }
}

impl Source {
    pub(super) fn live_view(&self) -> LiveView<'_> {
        match self {
            Source::Demo(data) => LiveView {
                contacts: data
                    .contacts
                    .iter()
                    .filter(|contact| contact.trashed_at.is_none())
                    .collect(),
                books: data.books.iter().collect(),
                calendars: data.calendars.iter().collect(),
                events: data.events.iter().collect(),
                tasks: data.tasks.iter().collect(),
                task_lists: data.task_lists.iter().collect(),
                notes: data.notes.iter().collect(),
                notebooks: data.notebooks.iter().collect(),
                bookmarks: data.bookmarks.iter().collect(),
                collections: data.bookmark_collections.iter().collect(),
                chats: data.chats.iter().collect(),
                ..LiveView::default()
            },
            Source::Live(vault) => {
                let hidden = vault.hidden();
                let shown = |id: &String| !hidden.contains(id);
                LiveView {
                    contacts: vault.contacts().filter(|item| shown(&item.id)).collect(),
                    books: vault
                        .address_books()
                        .filter(|item| shown(&item.id))
                        .collect(),
                    calendars: vault.calendars().filter(|item| shown(&item.id)).collect(),
                    events: vault.events().filter(|item| shown(&item.id)).collect(),
                    tasks: vault.tasks().filter(|item| shown(&item.id)).collect(),
                    task_lists: vault.task_lists().filter(|item| shown(&item.id)).collect(),
                    notes: vault.notes().filter(|item| shown(&item.id)).collect(),
                    notebooks: vault.notebooks().filter(|item| shown(&item.id)).collect(),
                    bookmarks: vault.bookmarks().filter(|item| shown(&item.id)).collect(),
                    collections: vault
                        .bookmark_collections()
                        .filter(|item| shown(&item.id))
                        .collect(),
                    drive_files: vault.drive_files().filter(|item| shown(&item.id)).collect(),
                    drive_folders: vault
                        .drive_folders()
                        .filter(|item| shown(&item.id))
                        .collect(),
                    chats: vault
                        .chat_conversations()
                        .filter(|item| shown(&item.id))
                        .collect(),
                }
            }
        }
    }
}

impl Deref for Live {
    type Target = VaultModel;

    fn deref(&self) -> &VaultModel {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use sealbook_core::{LocalObject, LocalVault, Outbox};

    use super::*;

    #[test]
    fn a_live_view_leaves_out_the_trash_and_what_is_inside_it() {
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
                object("kept", serde_json::json!({"@type": "Note", "title": "A"})),
                object(
                    "binned",
                    serde_json::json!({"@type": "Note", "title": "B",
                        "trashedAt": "2026-01-01T00:00:00Z"}),
                ),
                object(
                    "binned-book",
                    serde_json::json!({"@type": "Notebook", "name": "C",
                        "trashedAt": "2026-01-01T00:00:00Z"}),
                ),
                object(
                    "inside",
                    serde_json::json!({"@type": "Note", "title": "D",
                        "notebookId": "binned-book"}),
                ),
            ],
        };
        let model = VaultModel::rebuild(&vault, &Outbox::default());
        let source = Source::Live(Live::new(Arc::new(model)));

        let view = source.live_view();
        let notes: Vec<&str> = view.notes.iter().map(|note| note.id.as_str()).collect();
        assert_eq!(notes, ["kept"]);
        assert!(view.notebooks.is_empty());
    }
}
