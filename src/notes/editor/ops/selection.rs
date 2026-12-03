//! A selection of whole blocks, which the text input of one block cannot hold.
//! While it exists nothing is being typed in, so the keys go here instead.

use super::{doc, Block, BlockKind, NoteEditor, Press, Side};

impl NoteEditor {
    pub fn blocks_selected(&self) -> bool {
        self.span.is_some()
    }

    pub fn block_selected(&self, id: u64) -> bool {
        self.selected_indices()
            .zip(self.index(id))
            .is_some_and(|((first, last), at)| (first..=last).contains(&at))
    }

    /// The first and last selected block, in note order.
    fn selected_indices(&self) -> Option<(usize, usize)> {
        let (anchor, head) = self.span?;
        let (anchor, head) = (self.index(anchor)?, self.index(head)?);
        Some((anchor.min(head), anchor.max(head)))
    }

    /// Selects every block, as the second select-all in a block does.
    pub fn select_all_blocks(&mut self) {
        let (Some(first), Some(last)) = (self.blocks.first(), self.blocks.last()) else {
            return;
        };
        self.span = Some((first.id, last.id));
        self.blur();
    }

    /// Takes the block being typed in, and the one beside it, into the selection,
    /// or moves the selection's far end one block.
    pub fn extend_blocks(&mut self, down: bool) {
        let Some((anchor, head)) = self.span.or_else(|| {
            let block = self.focus?.block;
            Some((block, block))
        }) else {
            return;
        };
        let Some(at) = self.index(head) else { return };
        let to = if down {
            (at + 1).min(self.blocks.len() - 1)
        } else {
            at.saturating_sub(1)
        };
        self.span = Some((anchor, self.blocks[to].id));
        self.blur();
    }

    /// Selects the blocks from `anchor` to `head`, as a drag of the pointer
    /// across them does. Staying on the first block selects nothing.
    pub fn select_block_range(&mut self, anchor: u64, head: u64) {
        if anchor == head || self.index(anchor).is_none() || self.index(head).is_none() {
            return;
        }
        self.span = Some((anchor, head));
        self.blur();
    }

    pub fn clear_block_selection(&mut self) {
        self.span = None;
    }

    /// The selected blocks as the markdown they are saved as.
    pub fn selected_markdown(&self) -> Option<String> {
        let (first, last) = self.selected_indices()?;
        Some(doc::to_markdown(&self.blocks[first..=last]))
    }

    /// Removes the selected blocks, leaving the caret where they were.
    pub fn delete_selected_blocks(&mut self) {
        let Some((first, last)) = self.selected_indices() else {
            return;
        };
        self.record();
        self.blocks.drain(first..=last);
        self.span = None;
        self.slash = None;
        self.normalise();
        let near = first.min(self.blocks.len() - 1);
        self.caret_near(near);
        self.generation += 1;
    }

    /// Replaces the selected blocks with one paragraph of `text`, as typing over
    /// a selection does in a text field.
    pub fn type_over_blocks(&mut self, text: &str) {
        let Some((first, last)) = self.selected_indices() else {
            return;
        };
        self.record();
        let id = self.ids.next();
        self.blocks.splice(
            first..=last,
            [Block::new(id, BlockKind::Paragraph, text.to_string())],
        );
        self.span = None;
        self.slash = None;
        self.normalise();
        self.move_focus(id, text.len());
        self.generation += 1;
    }

    /// Puts the caret in the text block at `index`, or the closest one before it
    /// and then after it.
    fn caret_near(&mut self, index: usize) {
        let takes = |block: &&Block| block.kind.is_text();
        let before = self.blocks[..=index].iter().rev().find(takes);
        let after = self.blocks[index..].iter().find(takes);
        let Some(block) = before.or(after) else {
            return;
        };
        let (id, end) = (block.id, block.text.len());
        self.move_focus(id, end);
    }

    /// The keys that mean something with blocks selected.
    pub(super) fn press_blocks(&mut self, press: Press) -> bool {
        let Some((first, last)) = self.selected_indices() else {
            self.span = None;
            return false;
        };
        match press {
            Press::Extend(Side::Up) => self.extend_blocks(false),
            Press::Extend(Side::Down) => self.extend_blocks(true),
            Press::SelectAll => self.select_all_blocks(),
            Press::DocStart { shift } => return self.jump(false, shift),
            Press::DocEnd { shift } => return self.jump(true, shift),
            Press::Backspace | Press::Delete => self.delete_selected_blocks(),
            Press::Up => {
                self.span = None;
                self.caret_near(first);
            }
            Press::Down | Press::Escape | Press::Enter { .. } => {
                self.span = None;
                self.caret_near(last);
            }
            _ => return false,
        }
        true
    }
}
