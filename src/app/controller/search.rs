//! The search palette: an index over the whole vault, kept only while the
//! palette is open, and what picking a result opens.

use std::rc::Rc;
use std::time::Duration;

use sealbook_core::{CoreSearchHit, CoreSearchKind, VaultIndex};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::calendar::short_date;
use super::{with_controller, Controller, Nav, Shared, Source};
use crate::search::model::{self, Inputs, RowData, PER_KIND};
use crate::{AppWindow, AuthBridge, AuthStep, Route, SearchBridge, SearchKind, SearchRow};

/// How long changes are gathered before the index is built again, so a sync
/// arriving in pieces builds it once.
const REBUILD_AFTER: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct SearchState {
    /// Some exactly while the palette is open: it holds decrypted text.
    index: Option<VaultIndex>,
    query: String,
    hits: Vec<CoreSearchHit>,
    cursor: usize,
    /// Running while a change waits to be indexed.
    rebuild: slint::Timer,
}

fn row(data: RowData) -> SearchRow {
    SearchRow {
        kind: match data.kind {
            CoreSearchKind::Contact => SearchKind::Contact,
            CoreSearchKind::Event => SearchKind::Event,
            CoreSearchKind::Note => SearchKind::Note,
            CoreSearchKind::Bookmark => SearchKind::Bookmark,
            CoreSearchKind::Task => SearchKind::Task,
            CoreSearchKind::File => SearchKind::File,
            CoreSearchKind::Chat => SearchKind::Chat,
        },
        id: data.id.into(),
        heading: data.heading.into(),
        title: data.title.into(),
        snippet: data.snippet.into(),
        detail: data.detail.into(),
    }
}

impl Controller {
    fn search_inputs(&self) -> Inputs<'_> {
        match &self.source {
            Source::Demo(data) => Inputs {
                contacts: data
                    .contacts
                    .iter()
                    .filter(|contact| contact.trashed_at.is_none())
                    .collect(),
                books: data.books.iter().collect(),
                calendars: data.calendars.iter().collect(),
                events: data.events.iter().collect(),
                notes: data.notes.iter().collect(),
                notebooks: data.notebooks.iter().collect(),
                bookmarks: data.bookmarks.iter().collect(),
                collections: data.bookmark_collections.iter().collect(),
                tasks: data.tasks.iter().collect(),
                task_lists: data.task_lists.iter().collect(),
                chats: data.chats.iter().collect(),
                ..Inputs::default()
            },
            Source::Live(vault) => {
                let hidden = vault.hidden();
                let shown = |id: &String| !hidden.contains(id);
                Inputs {
                    contacts: vault.contacts().filter(|item| shown(&item.id)).collect(),
                    books: vault
                        .address_books()
                        .filter(|item| shown(&item.id))
                        .collect(),
                    calendars: vault.calendars().filter(|item| shown(&item.id)).collect(),
                    events: vault.events().filter(|item| shown(&item.id)).collect(),
                    notes: vault.notes().filter(|item| shown(&item.id)).collect(),
                    notebooks: vault.notebooks().filter(|item| shown(&item.id)).collect(),
                    bookmarks: vault.bookmarks().filter(|item| shown(&item.id)).collect(),
                    collections: vault
                        .bookmark_collections()
                        .filter(|item| shown(&item.id))
                        .collect(),
                    tasks: vault.tasks().filter(|item| shown(&item.id)).collect(),
                    task_lists: vault.task_lists().filter(|item| shown(&item.id)).collect(),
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

    fn build_search_index(&self) -> VaultIndex {
        model::build_index(&self.search_inputs(), &self.account_settings())
    }

    /// Does nothing before sign-in, over a dialog, or when already open.
    /// Cmd/Ctrl+F, which only the notes screen answers.
    pub(crate) fn find_in_note(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.search.index.is_none()
            && ui.global::<AuthBridge>().get_step() == AuthStep::Main
            && ui.global::<crate::ShellBridge>().get_route() == crate::Route::Notes
            && !ui.get_dialog_showing()
        {
            self.open_find();
        }
    }

    pub(crate) fn open_search(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.search.index.is_some()
            || ui.global::<AuthBridge>().get_step() != AuthStep::Main
            || self.status.first_read()
            || ui.get_dialog_showing()
        {
            return;
        }
        self.search = SearchState {
            index: Some(self.build_search_index()),
            ..SearchState::default()
        };
        let bridge = ui.global::<SearchBridge>();
        bridge.set_query("".into());
        self.show_search_results();
        bridge.set_open(true);
    }

    pub(super) fn close_search(&mut self) {
        self.search = SearchState::default();
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<SearchBridge>();
        bridge.set_open(false);
        bridge.set_query("".into());
        bridge.set_rows(ModelRc::default());
        bridge.set_empty_title("".into());
        bridge.set_empty_detail("".into());
    }

    /// Has an open palette search the vault again shortly.
    pub(super) fn refresh_search_soon(&mut self) {
        if self.search.index.is_none() || self.search.rebuild.running() {
            return;
        }
        self.search
            .rebuild
            .start(slint::TimerMode::SingleShot, REBUILD_AFTER, || {
                with_controller(Controller::refresh_search);
            });
    }

    /// Searches the vault as it now stands, keeping the highlight on its result.
    fn refresh_search(&mut self) {
        if self.search.index.is_none() {
            return;
        }
        let kept = self
            .search
            .hits
            .get(self.search.cursor)
            .map(|hit| (hit.kind, hit.id.clone()));
        self.search.index = Some(self.build_search_index());
        self.run_search();
        self.search.cursor = kept
            .and_then(|(kind, id)| {
                self.search
                    .hits
                    .iter()
                    .position(|hit| hit.kind == kind && hit.id == id)
            })
            .unwrap_or(0);
        self.show_search_results();
    }

    fn run_search(&mut self) {
        let Some(index) = &self.search.index else {
            return;
        };
        self.search.hits = index.search(&self.search.query, PER_KIND);
        self.search.cursor = 0;
    }

    fn show_search_results(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let events: Vec<&str> = self
            .search
            .hits
            .iter()
            .filter(|hit| hit.kind == CoreSearchKind::Event)
            .map(|hit| hit.id.as_str())
            .collect();
        let days = self.event_search_days(&events);
        let rows: Vec<SearchRow> = model::rows(&self.search.hits, |id| {
            days.get(id).map(|day| short_date(day))
        })
        .into_iter()
        .map(row)
        .collect();
        let query = self.search.query.trim();
        let (title, detail) = if query.is_empty() {
            (
                "Search the whole vault".to_string(),
                "Type to search. Use the arrow keys to move and Enter to open.",
            )
        } else {
            (format!("Nothing matches \u{201c}{query}\u{201d}"), "")
        };
        let bridge = ui.global::<SearchBridge>();
        bridge.set_empty_title(title.into());
        bridge.set_empty_detail(detail.into());
        // Before the rows, so that new ones are not built around the old highlight.
        bridge.set_cursor(self.search.cursor as i32);
        bridge.set_rows(ModelRc::new(VecModel::from(rows)));
    }

    fn set_search_query(&mut self, query: String) {
        self.search.query = query;
        self.run_search();
        self.show_search_results();
    }

    fn set_search_cursor(&mut self, cursor: usize) {
        if cursor >= self.search.hits.len() {
            return;
        }
        self.search.cursor = cursor;
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<SearchBridge>().set_cursor(cursor as i32);
        }
    }

    fn move_search_cursor(&mut self, delta: i32) {
        let next = model::step(self.search.cursor, self.search.hits.len(), delta as isize);
        self.set_search_cursor(next);
    }

    /// Closes the palette and opens the result on its own screen.
    fn pick_search_hit(&mut self, index: usize) {
        let Some(hit) = self.search.hits.get(index) else {
            return;
        };
        let (kind, id) = (hit.kind, hit.id.clone());
        self.close_search();
        match kind {
            CoreSearchKind::Contact => {
                self.go_to(Route::Contacts);
                self.go(Nav::Found(id));
            }
            CoreSearchKind::Event => {
                self.go_to(Route::Calendar);
                self.focus_event(&id);
            }
            CoreSearchKind::Note => {
                self.go_to(Route::Notes);
                self.focus_note(id);
            }
            CoreSearchKind::Bookmark => {
                self.go_to(Route::Bookmarks);
                self.focus_bookmark(id);
            }
            CoreSearchKind::Task => self.open_overview_task(id),
            CoreSearchKind::File => {
                self.go_to(Route::Drive);
                self.focus_drive_file(&id);
            }
            CoreSearchKind::Chat => {
                self.go_to(Route::Chats);
                self.open_chat(&id);
            }
        }
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<SearchBridge>();
    bridge.set_shortcut(
        if cfg!(target_os = "macos") {
            "\u{2318}K"
        } else {
            "Ctrl+K"
        }
        .into(),
    );
    macro_rules! on {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }
    let at = |value: i32| usize::try_from(value).unwrap_or(usize::MAX);
    on!(on_show, |c| c.open_search());
    on!(on_edited, |c, query| c.set_search_query(query.into()));
    on!(on_move_cursor, |c, delta| c.move_search_cursor(delta));
    on!(on_point, |c, index| c.set_search_cursor(at(index)));
    on!(on_pick, |c, index| c.pick_search_hit(at(index)));
    on!(on_close, |c| c.close_search());
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use sealbook_core::{CorePayloadKind, LocalObject, LocalVault, Outbox};
    use sealbook_vault::{Change, ChangeKind, ChangeSet, VaultEvent, VaultModel};

    use super::*;
    use crate::app::controller::install;
    use crate::app::controller::lock_tests::{advance_time, headless_window};
    use crate::contacts::model::ViewState;

    fn a_note_arrives(title: &str) -> VaultEvent {
        let note = LocalObject {
            id: "n".into(),
            content_type: "application/json".into(),
            revision: 1,
            tombstone: false,
            payload: serde_json::json!({"@type": "Note", "title": title, "body": ""}).to_string(),
        };
        let vault = LocalVault {
            version: 1,
            latest_revision: 1,
            key_epoch: 1,
            objects: vec![note],
        };
        VaultEvent::Snapshot {
            model: Arc::new(VaultModel::rebuild(&vault, &Outbox::default())),
            changes: ChangeSet {
                changes: vec![Change {
                    id: "n".into(),
                    kind: CorePayloadKind::Note,
                    change: ChangeKind::Added,
                }],
                everything: false,
            },
            pending: 0,
            failed: 0,
        }
    }

    #[test]
    fn an_open_search_picks_up_a_change_a_moment_later() {
        let (_screen, ui) = headless_window();
        ui.global::<AuthBridge>().set_step(AuthStep::Main);
        let controller = Rc::new(RefCell::new(Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        )));
        install(&controller);
        let found = || controller.borrow().search.hits.len();
        controller.borrow_mut().open_search();
        controller
            .borrow_mut()
            .set_search_query("quokka".to_string());
        assert_eq!(found(), 0);

        controller
            .borrow_mut()
            .on_vault_event(a_note_arrives("Quokka sightings"));
        assert_eq!(found(), 0, "not indexed straight away");
        advance_time(REBUILD_AFTER);
        assert_eq!(found(), 1);

        // The next change is waited for afresh.
        controller
            .borrow_mut()
            .on_vault_event(a_note_arrives("Wombat sightings"));
        advance_time(REBUILD_AFTER);
        assert_eq!(found(), 0);
    }
}
