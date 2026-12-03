//! The notes list: views, sorting, opening, selecting and moving.

use super::*;

impl Controller {
    pub(super) fn rename_note(&mut self, id: String, typed: String) {
        let Some(note) = self.source.note(&id) else {
            return;
        };
        let typed = typed.trim().to_string();
        let unchanged =
            typed == note.title || (typed.is_empty() && note.title == UNTITLED_NOTE_TITLE);
        if unchanged || !note.readable {
            return;
        }
        self.write(
            "rename note",
            move |ctx| {
                let Some(note) = ctx.model.notes().find(|note| note.id == id) else {
                    return Ok(Vec::new());
                };
                let mut draft = model::draft_of(note);
                draft.title = typed;
                Ok(vec![note_write(ctx, &id, &draft)?])
            },
            report(&self.ui, "rename the note"),
        );
    }

    pub(super) fn select_notes_view(&mut self, key: &str) {
        self.save_open_note();
        let state = &mut self.note_state;
        state.view = NotesView::from_key(key);
        state.query.clear();
        state.picked.clear();
        state.open = None;
        state.opening = None;
        self.refresh_notes();
    }

    pub(super) fn set_note_search(&mut self, query: String) {
        self.note_state.query = query;
        self.refresh_notes();
    }

    pub(super) fn toggle_note_outline(&mut self) {
        self.prefs.note_outline = !self.prefs.note_outline;
        self.save_prefs();
        let open = self.prefs.note_outline;
        self.with_notes(|bridge| bridge.set_outline_open(open));
        self.show_open_note();
    }

    pub(super) fn pick_note_sort(&mut self, index: usize) {
        if let Some((sort, _)) = SORTS.get(index) {
            self.prefs.note_sort = *sort;
            self.save_prefs();
            self.refresh_notes();
        }
    }

    pub(super) fn set_note_table_view(&mut self, table: bool) {
        self.prefs.note_table = table;
        self.save_prefs();
        self.refresh_notes();
    }

    /// Opens a note from search, over the unfiltered overview.
    pub(in crate::app::controller) fn focus_note(&mut self, id: String) {
        if self.source.note(&id).is_none() {
            return;
        }
        self.note_state.view = NotesView::Overview;
        self.note_state.query.clear();
        self.note_state.opening = None;
        // The page is rebuilt on arrival, and the title it would load predates any typing.
        self.note_state.shown = None;
        self.open_note(id);
    }

    pub(in crate::app::controller) fn open_note(&mut self, id: String) {
        self.save_open_note();
        self.note_state.picked.clear();
        self.note_state.open = Some(id);
        self.refresh_notes();
    }

    pub(super) fn close_note(&mut self) {
        self.save_open_note();
        self.note_state.open = None;
        self.refresh_notes();
    }

    pub(super) fn new_note(&mut self) {
        self.save_open_note();
        let notebook_id = match &self.note_state.view {
            NotesView::Notebook(id) => id.clone(),
            _ => default_notebook_id(),
        };
        let id = new_id();
        self.note_state.opening = Some(id.clone());
        self.write(
            "add note",
            move |ctx| {
                let draft = CoreNoteDraft {
                    notebook_id,
                    ..Default::default()
                };
                Ok(vec![note_write(ctx, &id, &draft)?])
            },
            report(&self.ui, "add the note"),
        );
    }

    pub(super) fn press_note(&mut self, id: String, command: bool, shift: bool) {
        if shift || command || !self.note_state.picked.is_empty() {
            self.pick_note(id, shift);
        } else {
            self.open_note(id);
        }
    }

    pub(super) fn pick_note(&mut self, id: String, shift: bool) {
        let state = &mut self.note_state;
        let at = |wanted: &str| state.listed.iter().position(|each| each == wanted);
        let range = state
            .anchor
            .as_deref()
            .filter(|_| shift)
            .and_then(|anchor| Some((at(anchor)?, at(&id)?)));
        match range {
            Some((from, to)) => {
                let span = from.min(to)..=from.max(to);
                state.picked.extend(state.listed[span].iter().cloned());
            }
            None => {
                if !state.picked.remove(&id) {
                    state.picked.insert(id.clone());
                }
                state.anchor = Some(id);
            }
        }
        self.refresh_notes();
    }

    pub(super) fn select_all_notes(&mut self) {
        let state = &mut self.note_state;
        if state.picked.len() == state.listed.len() {
            state.picked.clear();
        } else {
            state.picked = state.listed.iter().cloned().collect();
        }
        self.refresh_notes();
    }

    pub(super) fn clear_note_selection(&mut self) {
        self.note_state.picked.clear();
        self.refresh_notes();
    }

    /// The picked ids in the order they are listed.
    pub(super) fn picked_notes(&self) -> Vec<String> {
        self.note_state
            .listed
            .iter()
            .filter(|id| self.note_state.picked.contains(*id))
            .cloned()
            .collect()
    }

    pub(super) fn move_notes(&mut self, picked: Vec<String>, target: String) {
        if picked.is_empty() {
            return;
        }
        self.note_state.picked.clear();
        self.write(
            "move notes",
            move |ctx| move_writes(ctx, &picked, &target),
            report(&self.ui, "move the notes"),
        );
        self.refresh_notes();
    }

    pub(super) fn move_selected(&mut self, index: usize) {
        if let Some(target) = self.note_state.move_targets.get(index).cloned() {
            self.move_notes(self.picked_notes(), target);
        }
    }

    pub(super) fn move_selected_to_new(&mut self, name: String) {
        let name = name.trim().to_string();
        let picked = self.picked_notes();
        if name.is_empty() || picked.is_empty() {
            return;
        }
        self.note_state.picked.clear();
        self.write(
            "move notes",
            move |ctx| {
                let id = new_id();
                let mut writes = vec![ctx.editor.notebook(&id, &NotebookEdit::named(&name))?];
                writes.extend(move_writes(ctx, &picked, &id)?);
                Ok(writes)
            },
            report(&self.ui, "move the notes"),
        );
        self.refresh_notes();
    }

    pub(super) fn move_open_note(&mut self, index: usize) {
        self.save_open_note();
        let (Some(id), Some(target)) = (
            self.note_state.open.clone(),
            self.note_state.move_targets.get(index).cloned(),
        ) else {
            return;
        };
        self.move_notes(vec![id], target);
    }

    pub(super) fn note_menu(&mut self, id: &str) -> ModelRc<MenuItem> {
        let picked = self.note_state.picked.len();
        if self.note_state.picked.contains(id) && picked > 1 {
            let moves: Vec<(String, bool)> = self.with_move_names(|names| {
                names
                    .map(|name| (format!("Move {picked} to {}", name.trim_start()), false))
                    .collect()
            });
            let delete = (format!("Delete {}", counted(picked)), true);
            return menu(moves.into_iter().chain([delete]));
        }
        menu([
            ("Open note".to_string(), false),
            ("Rename note".to_string(), false),
            ("Delete note".to_string(), true),
        ])
    }

    pub(super) fn with_move_names<T>(
        &self,
        apply: impl FnOnce(&mut dyn Iterator<Item = String>) -> T,
    ) -> T {
        let mut names = self.note_state.move_targets.iter().map(|id| {
            self.source.notebook(id).map_or_else(
                || sealbook_core::DEFAULT_NOTEBOOK_NAME.to_string(),
                |book| book.name.clone(),
            )
        });
        apply(&mut names)
    }

    pub(super) fn note_menu_chosen(&mut self, id: String, index: usize) {
        let state = &self.note_state;
        if state.picked.contains(&id) && state.picked.len() > 1 {
            if index < state.move_targets.len() {
                self.move_selected(index);
            } else {
                self.ask_trash_notes(self.picked_notes());
            }
            return;
        }
        match index {
            0 => self.open_note(id),
            1 => self.open_rename(id),
            _ => self.ask_trash_notes(vec![id]),
        }
    }
}
