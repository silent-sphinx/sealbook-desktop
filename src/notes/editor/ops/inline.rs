//! Marks and links within a block.

use super::*;

impl NoteEditor {
    pub(super) fn mark(&mut self, index: usize, mark: Mark) -> bool {
        let Some(focus) = self.focus else {
            return false;
        };
        if focus.cell.is_none() && !self.blocks[index].kind.is_prose() {
            return true;
        }
        self.record();
        let (from, to) = focus.range();
        let (text, from, to) = marks::toggle(self.blocks[index].field(focus.cell), from, to, mark);
        self.blocks[index].set_field(focus.cell, text);
        self.focus = Some(Focus {
            caret: to,
            anchor: from,
            ..focus
        });
        self.generation += 1;
        true
    }

    /// The address of the link the caret is in.
    pub fn link_here(&self) -> String {
        let Some(focus) = self.focus else {
            return String::new();
        };
        self.focused_index()
            .and_then(|index| marks::link_at(self.blocks[index].field(focus.cell), focus.caret))
            .map(|(_, _, target)| target.to_string())
            .unwrap_or_default()
    }

    /// Links the selection of the block `focus` was in, which the link box took
    /// the caret from. An empty `href` removes the link.
    pub fn set_link(&mut self, focus: Focus, href: &str) {
        self.set_link_labelled(focus, href, href);
    }

    /// Links to a note, named by its title where nothing is selected.
    pub fn set_note_link(&mut self, focus: Focus, id: &str, title: &str) {
        // Brackets would end the label early, escaped or not, for the link box.
        let title = title.replace(['[', ']'], "").replace(['\r', '\n'], " ");
        let label = doc::to_source(&[markdown::Inline::Text { text: title }]);
        self.set_link_labelled(
            focus,
            &format!("{}{id}", markdown::NOTE_LINK_PREFIX),
            &label,
        );
    }

    pub(super) fn set_link_labelled(&mut self, focus: Focus, href: &str, fallback: &str) {
        let Some(index) = self.index(focus.block) else {
            return;
        };
        if focus.cell.is_none() && !self.blocks[index].kind.is_prose() {
            return;
        }
        self.record();
        let (from, to) = focus.range();
        let (text, _, caret) = marks::set_link(
            self.blocks[index].field(focus.cell),
            from,
            to,
            href,
            fallback,
        );
        self.blocks[index].set_field(focus.cell, text);
        match focus.cell {
            Some(cell) => self.place_cell(focus.block, cell, caret),
            None => self.place(focus.block, caret),
        }
    }
}
