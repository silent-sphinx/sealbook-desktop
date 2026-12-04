//! Trashing, restoring and the confirmations before them.

use super::*;

impl Controller {
    pub(super) fn confirm_notes(
        &mut self,
        pending: Pending,
        title: &str,
        body: String,
        confirm: &str,
    ) {
        self.note_state.dialog = Dialog::Confirm(pending);
        self.with_notes(|bridge| {
            bridge.set_dialog_title(title.into());
            bridge.set_dialog_body(body.into());
            bridge.set_dialog_confirm(confirm.into());
            bridge.set_dialog(NotesDialog::Confirm);
        });
    }

    pub(super) fn ask_trash_notes(&mut self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let title = if ids.len() == 1 {
            "Delete this note?".to_string()
        } else {
            format!("Delete {}?", counted(ids.len()))
        };
        self.confirm_notes(
            Pending::TrashNotes(ids),
            &title,
            "Anything nested inside goes with it. It stays in the trash for 30 days.".into(),
            "Move to trash",
        );
    }

    pub(super) fn ask_trash_notebook(&mut self, id: String) {
        if id == default_notebook_id() {
            return;
        }
        let name = self
            .source
            .notebook(&id)
            .map(|book| book.name.clone())
            .unwrap_or_default();
        self.confirm_notes(
            Pending::TrashNotebook(id),
            &format!("Delete \"{name}\"?"),
            "The notebook and the notes in it go to the trash, where they stay for 30 days.".into(),
            "Move to trash",
        );
    }

    pub(super) fn delete_dialog_notebook(&mut self) {
        if let Dialog::Notebook { id: Some(id), .. } = self.note_state.dialog.clone() {
            self.close_note_dialog();
            self.ask_trash_notebook(id);
        }
    }

    pub(super) fn ask_purge_note(&mut self, id: String) {
        self.confirm_notes(
            Pending::Purge(id),
            "Delete for good?",
            "This cannot be undone. Anything inside it is deleted too.".into(),
            "Delete for good",
        );
    }

    pub(super) fn confirm_note_dialog(&mut self) {
        let Dialog::Confirm(pending) = self.note_state.dialog.clone() else {
            return;
        };
        self.close_note_dialog();
        match pending {
            Pending::TrashNotes(ids) => {
                // A waiting title must land before the trash stamp does.
                self.save_open_note();
                self.note_state.picked.clear();
                self.write(
                    "trash notes",
                    move |ctx| {
                        let notes: Vec<&CoreNote> = ctx.model.notes().collect();
                        trash_writes(ctx, &model::outermost(&notes, &ids))
                    },
                    report(&self.ui, "delete the note"),
                );
            }
            Pending::TrashNotebook(id) => {
                if self.note_state.view == NotesView::Notebook(id.clone()) {
                    self.note_state.view = NotesView::Overview;
                }
                self.write(
                    "trash notebook",
                    move |ctx| trash_writes(ctx, std::slice::from_ref(&id)),
                    report(&self.ui, "delete the notebook"),
                );
            }
            Pending::Purge(id) => self.write(
                "purge note",
                move |ctx| {
                    Ok(trash::purge(
                        &ctx.editor,
                        ctx.model,
                        std::slice::from_ref(&id),
                    ))
                },
                report(&self.ui, "delete it"),
            ),
        }
        self.refresh_notes();
    }

    pub(super) fn restore_note(&self, id: String) {
        self.write(
            "restore note",
            move |ctx| {
                Ok(trash::restore(&ctx.editor, ctx.model, &id)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "restore it"),
        );
    }
}
