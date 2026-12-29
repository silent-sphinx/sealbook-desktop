//! Search over the whole vault, in the palette and in the Overview's own bar: an
//! index kept only while one of them is searching, and what picking a result opens.

use std::time::Duration;

use sealbook_core::{CoreSearchHit, CoreSearchKind, VaultIndex};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::calendar::short_date;
use super::{slint_index, with_controller, Controller, Nav, Shared};
use crate::search::bridge::{core_kind, kind, row};
use crate::search::model::{self, PER_KIND, PER_SCOPE};
use crate::{AppWindow, AuthBridge, AuthStep, Route, SearchBridge, SearchRow, ShellBridge};

/// How long changes are gathered before the index is built again, so a sync
/// arriving in pieces builds it once.
const REBUILD_AFTER: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct SearchState {
    /// Some exactly while the palette is open or the Overview's bar holds a query:
    /// it holds decrypted text.
    index: Option<VaultIndex>,
    query: String,
    /// The one kind the Overview's bar keeps to.
    scope: Option<CoreSearchKind>,
    hits: Vec<CoreSearchHit>,
    cursor: usize,
    /// Running while a change waits to be indexed.
    rebuild: slint::Timer,
}

impl Controller {
    fn build_search_index(&self) -> VaultIndex {
        model::build_index(&self.source.live_view(), &self.account_settings())
    }

    /// Cmd/Ctrl+F, which the open note, Drive and Messages answer.
    pub(crate) fn find_here(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.search.index.is_none()
            && ui.global::<AuthBridge>().get_step() == AuthStep::Main
            && !ui.get_dialog_showing()
        {
            match ui.global::<ShellBridge>().get_route() {
                Route::Notes => self.open_find(),
                Route::Drive => self.focus_drive_search(),
                Route::Chats => self.focus_chat_search(),
                _ => {}
            }
        }
    }

    /// Opens the palette, or goes to the Overview's bar where that is on screen.
    /// Does nothing before sign-in, over a dialog, or when already open.
    pub(crate) fn open_search(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.global::<AuthBridge>().get_step() != AuthStep::Main
            || self.status.first_read()
            || ui.get_dialog_showing()
        {
            return;
        }
        if ui.global::<ShellBridge>().get_route() == Route::Overview {
            let bridge = ui.global::<SearchBridge>();
            bridge.set_bar_request(bridge.get_bar_request() + 1);
            return;
        }
        if self.search.index.is_some() {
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
        bridge.set_in_bar(false);
        bridge.set_scoped(false);
        bridge.set_query("".into());
        bridge.set_rows(ModelRc::default());
        bridge.set_empty_title("".into());
        bridge.set_empty_detail("".into());
    }

    /// Has a search under way look through the vault again shortly.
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
        self.search.hits = match self.search.scope {
            None => index.search(&self.search.query, PER_KIND),
            Some(kind) => {
                let mut hits = index.search(&self.search.query, PER_SCOPE);
                hits.retain(|hit| hit.kind == kind);
                hits
            }
        };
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
        let rows: Vec<SearchRow> = model::rows(&self.search.hits, &self.search.query, |id| {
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
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<SearchBridge>();
        self.search.query = query;
        if !bridge.get_open() {
            // The Overview's bar, which is on screen whether or not it is in use.
            let searching = !self.search.query.trim().is_empty();
            if !searching {
                self.search.index = None;
                self.search.hits.clear();
                self.search.rebuild.stop();
            } else if self.search.index.is_none() {
                self.search.index = Some(self.build_search_index());
            }
            bridge.set_in_bar(searching);
        }
        self.run_search();
        self.show_search_results();
    }

    /// Keeps the Overview's bar to one kind, or lets it look everywhere.
    fn set_search_scope(&mut self, scope: Option<CoreSearchKind>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<SearchBridge>();
        bridge.set_scoped(scope.is_some());
        if let Some(scope) = scope {
            bridge.set_scope(kind(scope));
        }
        self.search.scope = scope;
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
    define_on!(bridge, controller);
    on!(on_show, |c| c.open_search());
    on!(on_edited, |c, query| c.set_search_query(query.into()));
    on!(on_move_cursor, |c, delta| c.move_search_cursor(delta));
    on!(on_point, |c, index| c.set_search_cursor(slint_index(index)));
    on!(on_pick, |c, index| c.pick_search_hit(slint_index(index)));
    on!(on_scope_to, |c, scoped, kind| {
        c.set_search_scope(scoped.then(|| core_kind(kind)));
    });
    on!(on_close, |c| c.close_search());
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use sealbook_core::{CorePayloadKind, LocalObject, LocalVault, Outbox};
    use sealbook_vault::{Change, ChangeKind, ChangeSet, VaultEvent, VaultModel};

    use super::*;
    use crate::app::controller::lock_tests::{advance_time, headless_window};
    use crate::app::controller::{install, Source};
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

    fn demo_controller(ui: &AppWindow) -> Shared {
        ui.global::<AuthBridge>().set_step(AuthStep::Main);
        let controller = Rc::new(RefCell::new(Controller::new(
            ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        )));
        install(&controller);
        controller
    }

    #[test]
    fn on_the_overview_search_goes_to_its_bar_and_keeps_no_index_until_typed_in() {
        let (_screen, ui) = headless_window();
        let controller = demo_controller(&ui);
        let bridge = ui.global::<SearchBridge>();
        ui.global::<ShellBridge>().set_route(Route::Overview);
        let holds_index = || controller.borrow().search.index.is_some();

        let asked = bridge.get_bar_request();
        controller.borrow_mut().open_search();
        assert_eq!(bridge.get_bar_request(), asked + 1);
        assert!(!bridge.get_open());
        assert!(!holds_index());

        controller.borrow_mut().set_search_query("standup".into());
        assert!(bridge.get_in_bar());
        assert!(holds_index());
        assert!(!controller.borrow().search.hits.is_empty());

        controller.borrow_mut().set_search_query(" ".into());
        assert!(!bridge.get_in_bar());
        assert!(!holds_index());
        assert!(controller.borrow().search.hits.is_empty());
    }

    #[test]
    fn a_scope_keeps_the_bar_to_one_kind_until_the_search_is_closed() {
        let (_screen, ui) = headless_window();
        let controller = demo_controller(&ui);
        let bridge = ui.global::<SearchBridge>();
        let kinds = || -> Vec<CoreSearchKind> {
            let mut kinds: Vec<_> = controller
                .borrow()
                .search
                .hits
                .iter()
                .map(|hit| hit.kind)
                .collect();
            kinds.dedup();
            kinds
        };
        controller.borrow_mut().set_search_query("e".into());
        assert!(kinds().len() > 1);

        controller
            .borrow_mut()
            .set_search_scope(Some(CoreSearchKind::Task));
        assert!(bridge.get_scoped());
        assert_eq!(kinds(), [CoreSearchKind::Task]);

        controller.borrow_mut().close_search();
        assert!(!bridge.get_scoped());
        assert!(!bridge.get_in_bar());
        assert!(controller.borrow().search.index.is_none());
        controller.borrow_mut().set_search_query("e".into());
        assert!(kinds().len() > 1);
    }

    #[test]
    fn an_open_search_picks_up_a_change_a_moment_later() {
        let (_screen, ui) = headless_window();
        let controller = demo_controller(&ui);
        ui.global::<ShellBridge>().set_route(Route::Contacts);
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
