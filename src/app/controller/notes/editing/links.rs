//! The link box and the slash menu.

use super::*;

impl Controller {
    pub(super) fn open_link_box(&mut self) {
        let Some(draft) = self.note_state.draft.as_mut() else {
            return;
        };
        let Some(focus) = draft.editor.link_focus() else {
            return;
        };
        draft.editor.take_caret(focus);
        let current = draft.editor.link_here();
        self.draw_open_note();
        self.note_state.dialog = Dialog::Link(focus);
        let choices = self.note_link_choices();
        self.with_notes(|bridge| {
            bridge.set_link_choices(ModelRc::new(VecModel::from(choices)));
            bridge.set_dialog_title("Link".into());
            bridge.set_dialog_name(current.into());
            bridge.set_dialog_error("".into());
            bridge.set_dialog(NotesDialog::Link);
        });
    }

    pub(in crate::app::controller::notes) fn save_link(&mut self, typed: &str) {
        let Dialog::Link(focus) = self.note_state.dialog else {
            return;
        };
        let href = if typed.trim().is_empty() {
            String::new()
        } else {
            match marks::address(typed) {
                Some(href) => href,
                None => {
                    self.with_notes(|bridge| {
                        bridge.set_dialog_error("Only web and mail addresses can be linked.".into())
                    });
                    return;
                }
            }
        };
        // Not through `close_note_dialog`, which would put the caret back first.
        self.note_state.dialog = Dialog::None;
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::None));
        self.change_note(|editor| editor.set_link(focus, &href));
    }

    /// The notes the link box offers, each with its notebook.
    pub(super) fn note_link_choices(&self) -> Vec<Choice> {
        let data = self.source.note_data();
        let open = self.note_state.open.as_deref().unwrap_or_default();
        let books: Vec<_> = data
            .notebooks
            .iter()
            .copied()
            .filter(|book| !data.hidden.contains(&book.id))
            .collect();
        model::linkable(&data.notes, &data.hidden, open)
            .into_iter()
            // An id a link cannot spell would be saved as plain text.
            .filter(|note| note_link_id(&format!("{NOTE_LINK_PREFIX}{}", note.id)).is_some())
            .map(|note| {
                let filed = model::filed_in(note, &books);
                let book = books.iter().find(|book| book.id == filed);
                Choice {
                    key: note.id.as_str().into(),
                    label: note.title.as_str().into(),
                    detail: book
                        .map_or(sealbook_core::DEFAULT_NOTEBOOK_NAME, |book| &book.name)
                        .into(),
                    ..Default::default()
                }
            })
            .collect()
    }

    /// A note picked in the link box.
    pub(super) fn link_note(&mut self, id: &str) {
        let Dialog::Link(focus) = self.note_state.dialog else {
            return;
        };
        let Some(title) = self.linked_note(id).map(|note| note.title.clone()) else {
            return;
        };
        self.note_state.dialog = Dialog::None;
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::None));
        self.change_note(|editor| editor.set_note_link(focus, id, &title));
    }

    pub(super) fn pick_command(&mut self, index: usize) {
        let Some(draft) = self.draft_mut() else {
            return;
        };
        let Some(command) = draft
            .editor
            .slash_menu()
            .and_then(|(entries, _)| entries.get(index).map(|entry| entry.command))
        else {
            return;
        };
        let after = draft.editor.focus().map(|focus| focus.block);
        self.change_note(|editor| editor.run_command(command));
        self.after_command(command, after);
    }

    /// What a menu command needs beyond changing the text.
    pub(super) fn after_command(&mut self, command: Command, block: Option<u64>) {
        match command {
            Command::Photo => self.pick_photo(block),
            Command::Link => self.open_link_box(),
            _ => {}
        }
    }
}
