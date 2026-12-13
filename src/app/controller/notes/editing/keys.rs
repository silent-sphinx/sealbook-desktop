//! Keys and typing from the title and the blocks.

use super::*;

pub(super) fn press_for(key: NoteKey, shift: bool, command: bool) -> Option<Press> {
    Some(match key {
        NoteKey::Enter => Press::Enter { shift, command },
        NoteKey::Backspace => Press::Backspace,
        NoteKey::Delete => Press::Delete,
        NoteKey::Up => Press::Up,
        NoteKey::Down => Press::Down,
        NoteKey::Tab => Press::Tab { shift },
        NoteKey::MoveUp => Press::MoveUp,
        NoteKey::MoveDown => Press::MoveDown,
        NoteKey::Bold => Press::Mark(Mark::Bold),
        NoteKey::Italic => Press::Mark(Mark::Italic),
        NoteKey::Strike => Press::Mark(Mark::Strike),
        NoteKey::Code => Press::Mark(Mark::Code),
        NoteKey::Undo => Press::Undo,
        NoteKey::Redo => Press::Redo,
        NoteKey::Escape => Press::Escape,
        NoteKey::SelectUp => Press::Extend(Side::Up),
        NoteKey::SelectDown => Press::Extend(Side::Down),
        NoteKey::SelectLeft => Press::Extend(Side::Left),
        NoteKey::SelectRight => Press::Extend(Side::Right),
        NoteKey::SelectWordLeft => Press::ExtendWord { forward: false },
        NoteKey::SelectWordRight => Press::ExtendWord { forward: true },
        NoteKey::Left => Press::Left,
        NoteKey::Right => Press::Right,
        NoteKey::SelectAll => Press::SelectAll,
        NoteKey::DocStart => Press::DocStart { shift },
        NoteKey::DocEnd => Press::DocEnd { shift },
        NoteKey::Copy | NoteKey::Cut => return None,
    })
}

impl Controller {
    pub(super) fn block_key(
        &mut self,
        id: i32,
        generation: i32,
        key: NoteKey,
        (shift, command): (bool, bool),
        (caret, anchor): (usize, usize),
    ) -> bool {
        self.release_find_focus();
        let Some(editor) = self.speaking(id, generation) else {
            // From an input already replaced, which must not act on the text.
            return true;
        };
        editor.selected(caret, anchor);
        if matches!(key, NoteKey::Copy | NoteKey::Cut) {
            return self.copy_text(key == NoteKey::Cut);
        }
        if key == NoteKey::Escape && self.dismiss_format() {
            return true;
        }
        let Some(editor) = self.speaking(id, generation) else {
            return true;
        };
        let Some(press) = press_for(key, shift, command) else {
            return false;
        };
        let after = editor.focus().map(|focus| focus.block);
        if let Some(chosen) = editor.accept_command(press) {
            self.edited();
            self.after_command(chosen, after);
            return true;
        }
        let handled = editor.press(press, caret, anchor);
        if handled {
            self.edited();
        }
        handled
    }

    /// Copies the selected table cells as spreadsheet text. With fewer than two
    /// cells selected the key is left to the text input.
    pub(super) fn copy_cells(&mut self, cut: bool) -> bool {
        let Some(editor) = self.draft_mut().map(|draft| &mut draft.editor) else {
            return false;
        };
        let Some(text) = editor.cell_range_text() else {
            return false;
        };
        if cut {
            editor.press(Press::Delete, 0, 0);
        }
        self.with_notes(|bridge| {
            bridge.set_copy_text(text.into());
            bridge.set_copy_request(bridge.get_copy_request() + 1);
        });
        if cut {
            self.edited();
        }
        true
    }

    /// A key pressed while the selection is not in an input, so no block has the
    /// caret. A note that can only be read takes those that change nothing.
    pub(super) fn selection_key(&mut self, key: NoteKey, shift: bool, command: bool) -> bool {
        let reading = self.note_state.draft.is_none();
        let Some(editor) = self.body_editor_mut() else {
            return false;
        };
        if !editor.blocks_selected() {
            if reading && key == NoteKey::SelectAll {
                self.select_all_text();
                return true;
            }
            return false;
        }
        if matches!(key, NoteKey::Copy | NoteKey::Cut) {
            return self.copy_text(key == NoteKey::Cut);
        }
        if reading && key == NoteKey::Escape {
            editor.clear_block_selection();
            self.draw_open_note();
            return true;
        }
        let selects = matches!(
            key,
            NoteKey::SelectAll
                | NoteKey::SelectUp
                | NoteKey::SelectDown
                | NoteKey::SelectLeft
                | NoteKey::SelectRight
                | NoteKey::SelectWordLeft
                | NoteKey::SelectWordRight
        ) || (shift && matches!(key, NoteKey::DocStart | NoteKey::DocEnd));
        if reading && !selects {
            return false;
        }
        let Some(press) = press_for(key, shift, command) else {
            return false;
        };
        let handled = editor.press(press, 0, 0);
        if handled && reading {
            self.draw_open_note();
        } else if handled {
            self.edited();
        }
        handled
    }

    pub(super) fn selection_typed(&mut self, text: &str) -> bool {
        // Slint names the keys without a character from this range.
        let unprintable = |c: char| c.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&c);
        let Some(editor) = self.draft_mut().map(|draft| &mut draft.editor) else {
            return false;
        };
        if !editor.blocks_selected() || text.is_empty() || text.chars().any(unprintable) {
            return false;
        }
        editor.type_over_blocks(text);
        self.edited();
        true
    }

    pub(super) fn block_edited(&mut self, id: i32, generation: i32, text: &str, caret: usize) {
        self.release_find_focus();
        if let Some(editor) = self.speaking(id, generation) {
            let block = editor.focus().map_or(0, |focus| focus.block);
            editor.typed(block, text, caret, Instant::now());
            self.edited();
        }
    }

    pub(super) fn caret_moved(&mut self, id: i32, generation: i32, caret: usize, anchor: usize) {
        if let Some(editor) = self.speaking(id, generation) {
            let before = editor.focus().map(|focus| focus.range());
            editor.selected(caret, anchor);
            if editor.focus().map(|focus| focus.range()) != before {
                self.note_state.text.dismissed = false;
            }
            self.show_format();
        }
    }

    pub(super) fn change_note(&mut self, change: impl FnOnce(&mut NoteEditor)) {
        if let Some(draft) = self.draft_mut() {
            change(&mut draft.editor);
            self.edited();
        }
    }

    pub(super) fn type_title(&mut self, id: &str, text: String) {
        if let Some(draft) = self.draft_mut().filter(|draft| draft.id == id) {
            draft.title = text.clone();
            // The title field reloads from the bridge when the screen comes
            // back, so it has to follow what was typed.
            self.with_notes(|bridge| bridge.set_note_title(text.into()));
            self.touch_note();
        }
    }

    pub(super) fn leave_body(&mut self) {
        if let Some(draft) = self.draft_mut() {
            let selected = draft.editor.blocks_selected();
            if draft.editor.focus().is_some() || selected {
                draft.editor.clear_block_selection();
                draft.editor.blur();
                self.show_open_note();
            }
        }
    }
}
