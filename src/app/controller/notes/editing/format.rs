//! The toolbar that floats over selected text.

use super::*;
use crate::notes::bridge::{ENDS, STARTS};
use crate::NoteSpot;

/// Where the selection is drawn, in the window.
struct Bounds {
    middle: f32,
    top: f32,
    bottom: f32,
}

impl Controller {
    /// A row the selection starts or ends in says where its text is.
    fn selection_placed(&mut self, spot: NoteSpot, edge: i32) {
        let text = &mut self.note_state.text;
        if edge & STARTS != 0 {
            text.starts = Some(spot.clone());
        }
        if edge & ENDS != 0 {
            text.ends = Some(spot);
        }
        self.show_format();
    }

    fn selection_bounds(&self) -> Option<Bounds> {
        let text = &self.note_state.text;
        let (starts, ends) = (text.starts.as_ref()?, text.ends.as_ref()?);
        let opening = self.selected_lines(starts)?;
        let first = opening.first()?;
        let closing = self.selected_lines(ends)?;
        let last = closing.last()?;
        Some(Bounds {
            middle: starts.x + first.x + first.width / 2.0,
            top: starts.y + first.y,
            bottom: ends.y + last.y + last.height,
        })
    }

    /// Shows the toolbar for the selection as it now is, or hides it.
    pub(super) fn show_format(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<NotesBridge>();
        let draft = self.note_state.draft.as_ref();
        let editor = draft.map(|draft| &draft.editor).filter(|editor| {
            let typed = editor
                .focus()
                .is_some_and(|focus| focus.cell.is_none() && focus.caret != focus.anchor);
            !self.note_state.text.dismissed
                && (typed || editor.blocks_selected())
                && !bridge.get_find_holds_focus()
                && editor.takes_marks()
        });
        let placed = editor.and_then(|editor| Some((editor, self.selection_bounds()?)));
        bridge.set_format_shown(placed.is_some());
        let Some((editor, bounds)) = placed else {
            return;
        };
        bridge.set_format_x(bounds.middle);
        bridge.set_format_top(bounds.top);
        bridge.set_format_bottom(bounds.bottom);
        bridge.set_format_bold(editor.has_mark(Mark::Bold));
        bridge.set_format_italic(editor.has_mark(Mark::Italic));
        bridge.set_format_strike(editor.has_mark(Mark::Strike));
        bridge.set_format_code(editor.has_mark(Mark::Code));
        bridge.set_format_can_link(editor.link_focus().is_some());
    }

    /// Escape puts the toolbar away before it does anything else. Returns
    /// whether there was one.
    pub(super) fn dismiss_format(&mut self) -> bool {
        let shown = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<NotesBridge>().get_format_shown());
        if shown {
            self.note_state.text.dismissed = true;
            self.show_format();
        }
        shown
    }

    pub(super) fn format(&mut self, mark: Mark) {
        self.change_note(|editor| {
            let (caret, anchor) = editor
                .focus()
                .map_or((0, 0), |focus| (focus.caret, focus.anchor));
            editor.press(Press::Mark(mark), caret, anchor);
        });
        self.take_keys();
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<NotesBridge>();
    define_on!(bridge, controller);
    let shared = std::rc::Rc::clone(controller);
    // Reported by rows as they are laid out, which can be while one is drawn.
    bridge.on_selection_placed(move |spot, edge| {
        if let Ok(mut controller) = shared.try_borrow_mut() {
            controller.selection_placed(spot, edge);
        }
    });
    on!(on_format, |c, key| {
        if let Some(Press::Mark(mark)) = keys::press_for(key, false, true) {
            c.format(mark);
        }
    });
    on!(on_format_link, |c| c.open_link_box());
}
