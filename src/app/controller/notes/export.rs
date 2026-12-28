//! Exporting a note, and where imported ones can go.

use super::super::export::write_export;
use super::*;

impl Controller {
    pub(super) fn export_open_note(&mut self) {
        self.save_open_note();
        let Some(note) = self
            .note_state
            .open
            .as_deref()
            .and_then(|id| self.source.note(id))
        else {
            return;
        };
        let mut note = note.clone();
        // What is on screen may be ahead of the vault.
        if let Some(draft) = &self.note_state.draft {
            note.body = draft.editor.markdown();
            if !draft.title.trim().is_empty() {
                note.title = draft.title.trim().to_string();
            }
        }
        let name = model::file_name_for(&note.title);
        let text = model::single_export(&note);
        let (ui, session) = (self.ui.clone(), self.session());
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Export note")
                .set_file_name(&name)
                .save_file()
                .await
            else {
                return;
            };
            match write_export(&session, &file, &text).await {
                Ok(()) => toast(
                    &ui,
                    &format!("Exported \"{}\".", file.file_name()),
                    NoticeTone::Success,
                ),
                Err(error) => toast(&ui, &format!("Export failed: {error}"), NoticeTone::Error),
            }
        });
    }

    /// The notebook an import lands in: the one open on the Notes screen.
    pub(in crate::app::controller) fn note_import_targets(&self) -> Vec<(String, String)> {
        notebook_targets(&self.source.note_data().live_notebooks())
            .into_iter()
            .map(|target| {
                let indent = "  ".repeat(target.depth as usize);
                (target.key.into(), format!("{indent}{}", target.label))
            })
            .collect()
    }

    pub(in crate::app::controller) fn note_import_target(&self) -> (String, String) {
        let id = match &self.note_state.view {
            NotesView::Notebook(id) => id.clone(),
            _ => default_notebook_id(),
        };
        let name = self.source.notebook(&id).map_or_else(
            || sealbook_core::DEFAULT_NOTEBOOK_NAME.to_string(),
            |book| book.name.clone(),
        );
        (id, name)
    }
}
