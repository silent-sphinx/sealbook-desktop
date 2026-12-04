//! Following links out of a note.

use super::*;

impl Controller {
    /// The note with this id, if it is one that can be opened.
    pub(in crate::app::controller) fn linked_note(&self, id: &str) -> Option<&CoreNote> {
        let data = self.source.note_data();
        if data.hidden.contains(id) {
            return None;
        }
        self.source.note(id)
    }

    /// Goes to a note from a link or a backlink, at its top.
    pub(super) fn follow_note_link(&mut self, id: &str) {
        if self.linked_note(id).is_none() {
            toast(&self.ui, "That note is no longer there.", true);
            return;
        }
        self.focus_note(id.to_string());
        self.with_notes(|bridge| bridge.invoke_jump(false));
    }

    pub(super) fn open_note_link(&mut self, url: &str) {
        self.note_state.link_followed = true;
        // Within the app, so never handed to the system.
        if let Some(id) = note_link_id(url) {
            self.follow_note_link(id);
            return;
        }
        // Checked again here: the markup is the first guard, not the only one.
        let Some(url) = safe_href(url) else {
            toast(&self.ui, "Only web and mail links can be opened.", true);
            return;
        };
        if let Err(error) = open::that_detached(url) {
            toast(&self.ui, &format!("Could not open the link: {error}"), true);
        }
    }
}
