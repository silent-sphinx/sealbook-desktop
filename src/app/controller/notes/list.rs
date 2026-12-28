//! The notes list: views, sorting, opening, selecting and moving.

use super::*;
use crate::notes::model::{note_row_actions, NoteRowAction};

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
        state.tag = None;
        state.selection.clear();
        state.open = None;
        state.opening = None;
        self.refresh_notes();
    }

    pub(super) fn set_note_search(&mut self, query: String) {
        self.note_state.query = query;
        self.refresh_notes();
    }

    pub(super) fn set_note_search_scope(&mut self, everywhere: bool) {
        self.note_state.search_everywhere = everywhere;
        self.refresh_notes();
    }

    /// Filters by `tag`. An empty one, or the one already picked, clears the filter.
    pub(super) fn pick_note_tag(&mut self, tag: String) {
        let clears = tag.is_empty() || self.note_state.tag.as_ref() == Some(&tag);
        self.note_state.tag = (!clears).then_some(tag);
        self.refresh_notes();
    }

    pub(super) fn tag_selected(&mut self, edit: TagEdit) {
        self.tag_notes(self.picked_notes(), edit);
    }

    pub(super) fn tag_open_note(&mut self, edit: TagEdit) {
        if let Some(id) = self.note_state.open.clone() {
            self.tag_notes(vec![id], edit);
        }
    }

    fn tag_notes(&mut self, ids: Vec<String>, edit: TagEdit) {
        let (TagEdit::Add(tag) | TagEdit::Remove(tag)) = &edit;
        if tag.trim().is_empty() || ids.is_empty() {
            return;
        }
        self.save_open_note();
        self.write(
            "tag notes",
            move |ctx| tag_writes(ctx, &ids, &edit),
            report(&self.ui, "change the tags"),
        );
    }

    pub(super) fn toggle_note_outline(&mut self) {
        self.prefs.note_outline = !self.prefs.note_outline;
        self.save_prefs();
        let open = self.prefs.note_outline;
        self.with_notes(|bridge| bridge.set_outline_open(open));
        self.show_open_note();
    }

    pub(super) fn toggle_note_expanded(&mut self) {
        self.prefs.note_expanded = !self.prefs.note_expanded;
        self.save_prefs();
        let expanded = self.prefs.note_expanded;
        self.with_notes(|bridge| bridge.set_note_expanded(expanded));
    }

    pub(super) fn toggle_notebook_expanded(&mut self, id: &str) {
        let expanded = &mut self.note_state.expanded;
        if !expanded.remove(id) {
            expanded.insert(id.to_string());
        }
        self.refresh_notes();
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
        self.note_state.tag = None;
        self.note_state.opening = None;
        // The page is rebuilt on arrival, and the title it would load predates any typing.
        self.note_state.shown = None;
        self.open_note(id);
    }

    pub(in crate::app::controller) fn open_note(&mut self, id: String) {
        self.save_open_note();
        self.note_state.selection.clear();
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

    /// Copies a note beside the original, and opens the copy.
    fn duplicate_note(&mut self, id: String) {
        // The copy is made from the vault, so text still being typed goes there first.
        self.save_open_note();
        let copy_id = new_id();
        self.note_state.opening = Some(copy_id.clone());
        self.write(
            "duplicate note",
            move |ctx| duplicate_writes(ctx, &id, &copy_id),
            report(&self.ui, "duplicate the note"),
        );
    }

    pub(super) fn press_note(&mut self, id: String, command: bool, shift: bool) {
        if shift || command || !self.note_state.selection.is_empty() {
            self.pick_note(id, shift);
        } else {
            self.note_state.last_opened = Some(id.clone());
            self.open_note(id);
        }
    }

    pub(super) fn pick_note(&mut self, id: String, shift: bool) {
        let state = &mut self.note_state;
        // A Shift-click back in the list selects from the note last opened.
        if let (true, None, Some(last)) = (shift, &state.open, &state.last_opened) {
            state.selection.start_from(last);
        }
        state
            .selection
            .press(&state.listed, state.open.as_deref(), &id, shift);
        self.show_note_selection();
    }

    pub(super) fn select_all_notes(&mut self) {
        let state = &mut self.note_state;
        state.selection.toggle_all(&state.listed);
        self.show_note_selection();
    }

    pub(super) fn clear_note_selection(&mut self) {
        self.note_state.selection.clear();
        self.show_note_selection();
    }

    fn show_note_selection(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let picked = &self.note_state.selection.picked;
        self.notes.show_picked(&ui, picked);
        let removable = removable_tags(&self.source.note_data().notes, picked);
        let bridge = ui.global::<NotesBridge>();
        if let Some(tags) = changed(&bridge.get_remove_tag_choices(), removable) {
            bridge.set_remove_tag_choices(tags);
        }
    }

    /// The picked ids in the order they are listed.
    pub(super) fn picked_notes(&self) -> Vec<String> {
        let state = &self.note_state;
        state.selection.ordered(&state.listed)
    }

    pub(super) fn move_notes(&mut self, picked: Vec<String>, target: String) {
        if picked.is_empty() {
            return;
        }
        self.note_state.selection.clear();
        self.write(
            "move notes",
            move |ctx| move_writes(ctx, &picked, &target),
            report(&self.ui, "move the notes"),
        );
        self.refresh_notes();
    }

    /// Starts dragging the selection when `id` is one of several picked, else
    /// just `id`, and names what is dragged.
    pub(in crate::app::controller) fn start_note_drag(&mut self, id: String) -> String {
        let state = &self.note_state;
        let (ids, label) =
            if state.selection.picked.len() > 1 && state.selection.picked.contains(&id) {
                let ids = self.picked_notes();
                let label = counted(ids.len(), "note");
                (ids, label)
            } else {
                let title = self
                    .source
                    .note(&id)
                    .map(|note| note.title.clone())
                    .unwrap_or_default();
                (vec![id], title)
            };
        self.note_state.dragged = ids;
        self.note_state.dragged_notebook = None;
        label
    }

    /// What is dragged, notes or a notebook, may be dropped on `key`: a
    /// notebook's id, or "top" for the top level of notebooks.
    pub(in crate::app::controller) fn can_drop_on_notebook(&self, key: &str) -> bool {
        if self.note_state.dragged_notebook.is_some() {
            self.can_drop_notebook(key)
        } else {
            key != "top" && self.can_drop_notes(key)
        }
    }

    pub(in crate::app::controller) fn drop_on_notebook(&mut self, key: String) {
        if self.note_state.dragged_notebook.is_some() {
            self.drop_notebook(key);
        } else {
            self.drop_notes(key);
        }
    }

    /// Whether dropping the dragged notes on `notebook` would move any of them.
    fn can_drop_notes(&self, notebook: &str) -> bool {
        let state = &self.note_state;
        state.move_targets.iter().any(|target| target == notebook)
            && state.dragged.iter().any(|id| {
                self.source
                    .note(id)
                    .is_some_and(|note| note.readable && note.notebook_id != notebook)
            })
    }

    fn drop_notes(&mut self, notebook: String) {
        if !self.can_drop_notes(&notebook) {
            return;
        }
        let dragged = std::mem::take(&mut self.note_state.dragged);
        self.move_notes(dragged, notebook);
    }

    pub(super) fn move_selected(&mut self, notebook: String) {
        self.move_notes(self.picked_notes(), notebook);
    }

    pub(super) fn move_selected_to_new(&mut self, name: String) {
        let name = name.trim().to_string();
        let picked = self.picked_notes();
        if name.is_empty() || picked.is_empty() {
            return;
        }
        self.note_state.selection.clear();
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

    pub(super) fn move_open_note(&mut self, notebook: String) {
        self.save_open_note();
        if let Some(id) = self.note_state.open.clone() {
            self.move_notes(vec![id], notebook);
        }
    }

    /// How many notes a row's menu covers: the selection when the row is in
    /// one of several, else just the row.
    fn note_menu_count(&self, id: &str) -> usize {
        let picked = &self.note_state.selection.picked;
        if picked.len() > 1 && picked.contains(id) {
            picked.len()
        } else {
            1
        }
    }

    fn note_row_actions(&self, id: &str) -> Vec<(NoteRowAction, String)> {
        let picked = self.note_menu_count(id);
        self.with_move_names(|names| note_row_actions(picked, names))
    }

    pub(super) fn note_menu(&mut self, id: &str) -> ModelRc<MenuItem> {
        actions(self.note_row_actions(id))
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
        let Some((action, _)) = self.note_row_actions(&id).into_iter().nth(index) else {
            return;
        };
        let whole_selection = self.note_menu_count(&id) > 1;
        match action {
            NoteRowAction::Open => self.open_note(id),
            NoteRowAction::Rename => self.open_rename(id),
            NoteRowAction::Duplicate => self.duplicate_note(id),
            NoteRowAction::MoveTo(index) => {
                if let Some(notebook) = self.note_state.move_targets.get(index).cloned() {
                    self.move_selected(notebook);
                }
            }
            NoteRowAction::Delete if whole_selection => {
                self.ask_trash_notes(self.picked_notes());
            }
            NoteRowAction::Delete => self.ask_trash_notes(vec![id]),
        }
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
