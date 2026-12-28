//! Notebook menus and the notebook dialog.

use super::*;
use crate::DialogOwner;

/// What a rewrite of a stored notebook changes. `None` keeps what is stored.
#[derive(Default)]
pub(super) struct Rewrite {
    archived: Option<bool>,
    hidden: Option<bool>,
    /// The new parent, `Some(None)` for the top level.
    parent: Option<Option<String>>,
}

impl Controller {
    pub(super) fn notebook_actions(&self, id: &str) -> Vec<(NotebookAction, &'static str)> {
        let book = self.source.notebook(id);
        let hidden = book.is_some_and(|book| book.hide_from_all);
        let parent = book.and_then(|book| book.parent_id.as_deref());
        model::notebook_actions(
            id,
            book.is_some_and(|book| book.archived),
            hidden,
            model::can_toggle_hidden(&self.source.note_data().notebooks, parent, hidden),
        )
    }

    pub(super) fn notebook_menu(&self, id: &str) -> ModelRc<MenuItem> {
        actions(self.notebook_actions(id))
    }

    pub(super) fn notebook_menu_chosen(&mut self, id: String, index: usize) {
        let Some((action, _)) = self.notebook_actions(&id).get(index).copied() else {
            return;
        };
        match action {
            NotebookAction::Open => self.select_notes_view(&id),
            NotebookAction::NewNote => {
                self.select_notes_view(&id);
                self.new_note();
            }
            NotebookAction::AddSub => self.add_subnotebook(id),
            NotebookAction::Edit => self.open_notebook_editor(Some(id)),
            NotebookAction::ToggleHidden => {
                let hide = !self
                    .source
                    .notebook(&id)
                    .is_some_and(|book| book.hide_from_all);
                self.rewrite_notebook(
                    id,
                    "change the notebook",
                    Rewrite {
                        hidden: Some(hide),
                        ..Rewrite::default()
                    },
                );
            }
            NotebookAction::Archive => self.set_notebook_archived(id, true),
            NotebookAction::Unarchive => self.set_notebook_archived(id, false),
            NotebookAction::Delete => self.ask_trash_notebook(id),
        }
    }

    /// Starts dragging a notebook to nest it in another, and names it.
    pub(in crate::app::controller) fn start_notebook_drag(&mut self, id: String) -> String {
        let name = self.source.notebook(&id).map_or_else(
            || sealbook_core::DEFAULT_NOTEBOOK_NAME.to_string(),
            |book| book.name.clone(),
        );
        self.note_state.dragged.clear();
        self.note_state.dragged_notebook = Some(id);
        name
    }

    /// Whether the dragged notebook may go inside `key`, or to the top level
    /// for "top". Archived notebooks take nothing in, as with notes.
    pub(super) fn can_drop_notebook(&self, key: &str) -> bool {
        let Some(id) = &self.note_state.dragged_notebook else {
            return false;
        };
        let parent = (key != "top").then_some(key);
        if parent.is_some_and(|parent| !self.note_state.move_targets.iter().any(|t| t == parent)) {
            return false;
        }
        let data = self.source.note_data();
        let books: Vec<&CoreNotebook> = data
            .notebooks
            .iter()
            .copied()
            .filter(|book| !data.hidden.contains(&book.id))
            .collect();
        model::can_nest(&books, id, parent)
    }

    pub(super) fn drop_notebook(&mut self, key: String) {
        if !self.can_drop_notebook(&key) {
            return;
        }
        let Some(id) = self.note_state.dragged_notebook.take() else {
            return;
        };
        let parent = (key != "top").then_some(key);
        self.rewrite_notebook(
            id,
            "move the notebook",
            Rewrite {
                parent: Some(parent),
                ..Rewrite::default()
            },
        );
        self.refresh_notes();
    }

    pub(super) fn add_subnotebook(&mut self, id: String) {
        // The sidebar lists a notebook's children only while it is viewed.
        self.select_notes_view(&id);
        self.open_notebook_editor(None);
        if let Dialog::Notebook { parent, .. } = &mut self.note_state.dialog {
            *parent = Some(id);
        }
        self.show_parent_choices();
    }

    pub(super) fn open_rename(&mut self, id: String) {
        self.save_open_note();
        let Some(note) = self.source.note(&id) else {
            return;
        };
        let title = if note.title == UNTITLED_NOTE_TITLE {
            String::new()
        } else {
            note.title.clone()
        };
        self.note_state.dialog = Dialog::RenameNote(id);
        self.with_notes(|bridge| {
            bridge.set_dialog_title("Rename note".into());
            bridge.set_dialog_name(title.into());
            bridge.set_dialog_error("".into());
            bridge.set_dialog(NotesDialog::RenameNote);
        });
    }

    pub(super) fn open_notebook_editor(&mut self, id: Option<String>) {
        let book = id.as_deref().and_then(|id| self.source.notebook(id));
        let name = book.map(|book| book.name.clone()).unwrap_or_else(|| {
            if id.is_some() {
                sealbook_core::DEFAULT_NOTEBOOK_NAME.into()
            } else {
                String::new()
            }
        });
        let parent = book.and_then(|book| book.parent_id.clone());
        let archived = book.is_some_and(|book| book.archived);
        let hidden = book.is_some_and(|book| book.hide_from_all);
        let chosen = book
            .and_then(|book| book.color.clone())
            .unwrap_or_default()
            .to_lowercase();
        let swatches: Vec<ModelRc<AccentOption>> = books::PALETTE
            .iter()
            .map(|shade| {
                ModelRc::new(VecModel::from(
                    shade
                        .iter()
                        .map(|hex| AccentOption {
                            key: (*hex).into(),
                            label: "".into(),
                            color: colour(hex),
                        })
                        .collect::<Vec<_>>(),
                ))
            })
            .collect();
        let protected = id.as_deref() == Some(default_notebook_id().as_str());
        let title = if id.is_some() {
            "Notebook"
        } else {
            "New notebook"
        };
        let dialog_id = id.clone().unwrap_or_default();
        self.note_state.dialog = Dialog::Notebook { id, parent };
        self.with_notes(|bridge| {
            bridge.set_dialog_title(title.into());
            bridge.set_dialog_name(name.into());
            bridge.set_dialog_error("".into());
            bridge.set_dialog_id(dialog_id.into());
            bridge.set_dialog_protected(protected);
            bridge.set_dialog_archived(archived);
            bridge.set_dialog_hidden(hidden);
            bridge.set_dialog_color(chosen.into());
            bridge.set_palette(ModelRc::new(VecModel::from(swatches)));
        });
        self.show_parent_choices();
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::Notebook));
    }

    pub(super) fn show_parent_choices(&mut self) {
        let Dialog::Notebook { id, parent } = &self.note_state.dialog else {
            return;
        };
        let data = self.source.note_data();
        let books: Vec<&CoreNotebook> = data
            .notebooks
            .iter()
            .copied()
            .filter(|book| !data.hidden.contains(&book.id))
            .collect();
        let choices = model::parent_choices(&books, id.as_deref().unwrap_or_default());
        let label = parent
            .as_deref()
            .and_then(|parent| books.iter().find(|book| book.id == parent))
            .map_or_else(
                || "No parent notebook".to_string(),
                |book| format!("Inside {}", book.name),
            );
        let colour_from = model::colour_source(&books, parent.as_deref())
            .map(|top| top.name.clone())
            .unwrap_or_default();
        let stored_hidden = books
            .iter()
            .any(|book| Some(&book.id) == id.as_ref() && book.hide_from_all);
        let can_toggle_hidden = model::can_toggle_hidden(&books, parent.as_deref(), stored_hidden);
        let mut rows = vec!["No parent notebook".to_string()];
        rows.extend(
            choices
                .iter()
                .map(|(_, name, depth)| format!("{}{name}", "  ".repeat(*depth as usize))),
        );
        let mut ids = vec![None];
        ids.extend(choices.into_iter().map(|(id, _, _)| Some(id)));
        drop(books);
        drop(data);
        self.note_state.parent_choices = ids;
        self.with_notes(|bridge| {
            bridge.set_parent_label(label.into());
            bridge.set_dialog_color_from(colour_from.into());
            bridge.set_dialog_can_toggle_hidden(can_toggle_hidden);
            bridge.set_parent_items(plain(rows));
        });
    }

    pub(super) fn pick_parent_notebook(&mut self, index: usize) {
        let Some(choice) = self.note_state.parent_choices.get(index).cloned() else {
            return;
        };
        if let Dialog::Notebook { parent, .. } = &mut self.note_state.dialog {
            *parent = choice;
        }
        self.show_parent_choices();
    }

    pub(in crate::app::controller) fn close_note_dialog(&mut self) {
        let closed = std::mem::take(&mut self.note_state.dialog);
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::None));
        self.close_confirm(DialogOwner::Notes);
        // The link box took the keyboard, so the caret goes back where it was.
        if let (Dialog::Link(focus), Some(draft)) = (closed, &mut self.note_state.draft) {
            draft.editor.focus_block(focus.block, Some(focus.caret));
            draft.editor.selected(focus.caret, focus.anchor);
            self.show_open_note();
        }
    }

    pub(super) fn save_note_dialog(&mut self, name: String) {
        match self.note_state.dialog.clone() {
            Dialog::RenameNote(id) => {
                self.close_note_dialog();
                self.rename_note(id, name);
            }
            Dialog::Notebook { id, parent } => self.save_notebook(id, parent, name),
            Dialog::Link(_) => self.save_link(&name),
            Dialog::None | Dialog::Confirm(_) => {}
        }
    }

    pub(super) fn save_notebook(
        &mut self,
        id: Option<String>,
        parent: Option<String>,
        name: String,
    ) {
        let name = name.trim().to_string();
        if name.is_empty() {
            self.with_notes(|bridge| bridge.set_dialog_error("Give the notebook a name.".into()));
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<NotesBridge>();
        let picked = Some(bridge.get_dialog_color().to_string()).filter(|c| !c.is_empty());
        let hidden = bridge.get_dialog_hidden();
        self.close_note_dialog();
        let id = id.unwrap_or_else(new_id);
        self.write(
            "save notebook",
            move |ctx| {
                let books: Vec<&CoreNotebook> = ctx.model.notebooks().collect();
                let previous = books.iter().copied().find(|book| book.id == id);
                let color = model::colour_to_store(
                    &books,
                    parent.as_deref(),
                    previous.and_then(|book| book.color.as_deref()),
                    picked,
                );
                // The box may have been ticked before a parent was picked.
                let stored_hidden = previous.is_some_and(|book| book.hide_from_all);
                let hidden =
                    hidden && model::can_toggle_hidden(&books, parent.as_deref(), stored_hidden);
                let edit = NotebookEdit {
                    name: &name,
                    parent_id: parent.as_deref(),
                    color: color.as_deref(),
                    archived: previous.is_some_and(|book| book.archived),
                    hide_from_all: hidden,
                    previous_raw: previous.map(|book| book.raw.as_str()),
                };
                Ok(vec![ctx.editor.notebook(&id, &edit)?])
            },
            report(&self.ui, "save the notebook"),
        );
    }

    pub(super) fn toggle_notebook_archive(&mut self) {
        let Dialog::Notebook { id: Some(id), .. } = self.note_state.dialog.clone() else {
            return;
        };
        let Some(archived) = self.source.notebook(&id).map(|book| book.archived) else {
            return;
        };
        self.close_note_dialog();
        self.set_notebook_archived(id, !archived);
    }

    pub(super) fn set_notebook_archived(&mut self, id: String, archived: bool) {
        if archived && self.note_state.view == NotesView::Notebook(id.clone()) {
            self.note_state.view = NotesView::Overview;
        }
        let failure = if archived {
            "archive the notebook"
        } else {
            "restore the notebook"
        };
        self.rewrite_notebook(
            id,
            failure,
            Rewrite {
                archived: Some(archived),
                ..Rewrite::default()
            },
        );
        self.refresh_notes();
    }

    /// Writes a stored notebook again with what `change` names changed.
    pub(super) fn rewrite_notebook(&self, id: String, failure: &'static str, change: Rewrite) {
        let Rewrite {
            archived,
            hidden,
            parent,
        } = change;
        self.write(
            "edit notebook",
            move |ctx| {
                let stored = ctx.model.notebooks().find(|book| book.id == id);
                // The default notebook is shown before it is ever written.
                if stored.is_none() && id != default_notebook_id() {
                    return Ok(Vec::new());
                }
                let edit = NotebookEdit {
                    name: stored.map_or(sealbook_core::DEFAULT_NOTEBOOK_NAME, |book| &book.name),
                    parent_id: match &parent {
                        Some(parent) => parent.as_deref(),
                        None => stored.and_then(|book| book.parent_id.as_deref()),
                    },
                    color: stored.and_then(|book| book.color.as_deref()),
                    archived: archived.unwrap_or_else(|| stored.is_some_and(|book| book.archived)),
                    hide_from_all: hidden
                        .unwrap_or_else(|| stored.is_some_and(|book| book.hide_from_all)),
                    previous_raw: stored.map(|book| book.raw.as_str()),
                };
                Ok(vec![ctx.editor.notebook(&id, &edit)?])
            },
            report(&self.ui, failure),
        );
    }
}
