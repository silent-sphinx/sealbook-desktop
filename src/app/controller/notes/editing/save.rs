//! When the open note is written, and what happens if the vault refuses.

use super::*;
use crate::NoticeTone;

/// How long after a refused write it is tried again.
pub(super) const RETRY: Duration = Duration::from_secs(5);

/// Makes sending `write` a merge from `held`, the stored note its text started
/// from. The vault merges a write whose base is not the server's revision, so
/// the base is given an older one. A note the server never had has no base.
pub(super) fn merge_from(write: &mut PendingWrite, held: String) {
    if let Some(base) = &mut write.base {
        base.revision = base.revision.saturating_sub(1);
        base.payload = held;
    }
}

impl Controller {
    pub(super) fn touch_note(&mut self) {
        let now = Instant::now();
        let Some(draft) = self.note_state.draft.as_mut() else {
            return;
        };
        draft.autosave.touch(now);
        if let Some(wait) = draft.autosave.due_in(now) {
            self.arm_autosave(wait);
        }
    }

    pub(super) fn arm_autosave(&self, wait: Duration) {
        self.note_state
            .timer
            .start(TimerMode::SingleShot, wait, || {
                with_controller(|controller| controller.autosave_due());
            });
    }

    pub(super) fn autosave_due(&mut self) {
        let Some(draft) = self.note_state.draft.as_ref() else {
            return;
        };
        match draft.autosave.due_in(Instant::now()) {
            Some(wait) if wait.is_zero() => {
                self.show_note_meta();
                self.save_open_note();
            }
            Some(wait) => self.arm_autosave(wait),
            None => {}
        }
    }

    /// Writes whatever of the open note, or of one left with a write unanswered or
    /// refused, is waiting. Called wherever the page can
    /// be left, before anything else writes the note, and before a lock. The
    /// vault takes writes in order, so one queued here lands first.
    pub(crate) fn save_open_note(&mut self) {
        let ids: Vec<String> = self
            .note_state
            .draft
            .iter()
            .chain(&self.note_state.parked)
            .map(|draft| draft.id.clone())
            .collect();
        for id in ids {
            self.save_note(&id);
        }
    }

    pub(super) fn save_note(&mut self, id: &str) {
        let live = self.vault.is_some();
        let Some(draft) = self.note_state.draft_for(id) else {
            return;
        };
        draft.autosave.clear();
        // Demo data is edited on screen only.
        if !live || !draft.dirty() {
            return;
        }
        let title = draft.title.trim().to_string();
        let body = draft.editor.markdown();
        let title_changed = draft.unwritten || title != draft.saved_title;
        let body_changed = draft.unwritten || body != draft.saved_body;
        let added = std::mem::take(&mut draft.added);
        let widths = std::mem::take(&mut draft.widths);
        let held_body = draft.held_body.clone();
        let held_raw = draft.held_raw.clone();
        let earlier: Vec<String> = draft.sent.iter().map(|(_, body)| body.clone()).collect();
        draft.begin_write(&title, &body);

        let id = draft.id.clone();
        let written_id = id.clone();
        let retry = (added.clone(), widths.clone());
        self.write(
            "save note",
            move |ctx| {
                let Some(note) = ctx.model.notes().find(|note| note.id == written_id) else {
                    return Ok(Vec::new());
                };
                if !note.readable {
                    return Ok(Vec::new());
                }
                let mut next = model::draft_of(note);
                if title_changed {
                    next.title = title;
                }
                // The text moved on without the editor seeing it.
                let diverged = body_changed
                    && note.body != held_body
                    && note.body != body
                    && !earlier.contains(&note.body);
                if body_changed {
                    next.body = body;
                }
                for entry in added {
                    if !next.attachments.iter().any(|each| each.id == entry.id) {
                        next.attachments.push(entry);
                    }
                }
                for entry in &mut next.attachments {
                    if let Some(width) = widths.get(&entry.id) {
                        entry.display_width = Some(*width);
                    }
                }
                let mut write = note_write(ctx, &written_id, &next)?;
                if diverged {
                    merge_from(&mut write, held_raw);
                }
                Ok(vec![write])
            },
            move |error| {
                with_controller(|controller| controller.note_written(&id, error, retry));
            },
        );
    }

    pub(super) fn note_written(
        &mut self,
        id: &str,
        error: Option<String>,
        (added, widths): (Vec<CoreNoteAttachment>, HashMap<String, u32>),
    ) {
        let draft = self.note_state.draft_for(id);
        match error {
            None => {
                if let Some(draft) = draft {
                    draft.write_saved();
                }
                // A change passed over while the write was queued is taken in now.
                if self.note_state.open.as_deref() == Some(id) {
                    self.refresh_notes();
                }
            }
            Some(error) => {
                let repeat = draft.is_some_and(|draft| draft.write_refused(added, widths));
                if !repeat {
                    toast(
                        &self.ui,
                        &format!("Could not save the note: {error}"),
                        NoticeTone::Error,
                    );
                }
                // Edits are refused for as long as a key change, export or import runs.
                self.note_state
                    .retry
                    .start(TimerMode::SingleShot, RETRY, || {
                        with_controller(|controller| controller.save_open_note());
                    });
            }
        }
        self.note_state.parked.retain(Draft::unsettled);
    }

    /// Leaves the open note, keeping its draft while a write could still fail.
    pub(in crate::app::controller::notes) fn close_draft(&mut self) {
        self.save_open_note();
        if let Some(mut draft) = self.note_state.draft.take() {
            if draft.unsettled() {
                draft.editor.blur();
                self.note_state.parked.push(draft);
            }
        }
    }
}
