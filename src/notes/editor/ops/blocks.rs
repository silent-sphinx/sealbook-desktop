//! Moving, removing and ticking whole blocks.

use super::*;

/// The gap between blocks that a dragged one is let go in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPlace {
    Before(u64),
    End,
}

impl NoteEditor {
    /// Puts quotes and list depths back in order after blocks have moved.
    pub(super) fn normalise(&mut self) {
        if self.blocks.is_empty() {
            let id = self.ids.next();
            self.blocks
                .push(Block::new(id, BlockKind::Paragraph, String::new()));
        }
        for index in 0..self.blocks.len() {
            let limit = match index.checked_sub(1).map(|before| &self.blocks[before]) {
                Some(above)
                    if matches!(above.kind, BlockKind::Item(_))
                        && above.quotes == self.blocks[index].quotes =>
                {
                    above.depth + 1
                }
                _ => 0,
            };
            let block = &mut self.blocks[index];
            block.depth = if matches!(block.kind, BlockKind::Item(_)) {
                block.depth.min(limit)
            } else {
                0
            };
        }
    }

    /// Moves a block, with anything nested under it, to sit before the block now
    /// at `to` (or at the end).
    pub(super) fn move_group(&mut self, from: usize, to: usize) -> bool {
        let end = self.group_end(from);
        if (from..=end).contains(&to) {
            return false;
        }
        let moved: Vec<Block> = self.blocks.drain(from..end).collect();
        let length = moved.len();
        let at = if to > from { to - length } else { to };
        self.blocks.splice(at..at, moved);
        // Dropped inside a quote it joins it, and dropped outside it leaves.
        let above = at.checked_sub(1).map(|i| self.blocks[i].quotes.clone());
        let below = self.blocks.get(at + length).map(|b| b.quotes.clone());
        let between = match (&above, &below) {
            (Some(above), Some(below)) => shared_quotes(above, below),
            _ => Vec::new(),
        };
        let own = self.blocks[at].quotes.clone();
        let beside = |quotes: &Option<Vec<u64>>| {
            quotes
                .as_ref()
                .is_some_and(|quotes| !shared_quotes(quotes, &own).is_empty())
        };
        let keeps = own.starts_with(&between) && (beside(&above) || beside(&below));
        if !keeps {
            for block in &mut self.blocks[at..at + length] {
                block.quotes = between.clone();
            }
        }
        self.join_neighbour_list(at);
        self.normalise();
        true
    }

    /// One step up or down, past a whole sibling.
    pub(super) fn shift_block(&mut self, id: u64, down: bool) -> bool {
        let Some(index) = self.index(id) else {
            return true;
        };
        let depth = self.blocks[index].depth;
        let target = if down {
            let end = self.group_end(index);
            (end < self.blocks.len()).then(|| self.group_end(end))
        } else {
            self.blocks[..index]
                .iter()
                .rposition(|each| each.depth <= depth)
        };
        let Some(target) = target else {
            return true;
        };
        let before = self.snapshot();
        if self.move_group(index, target) {
            self.history.record(before);
            self.generation += 1;
        }
        true
    }

    pub fn move_up(&mut self, id: u64) {
        self.shift_block(id, false);
    }

    pub fn move_down(&mut self, id: u64) {
        self.shift_block(id, true);
    }

    /// Where a drag of block `id` would leave it, with the pointer on the upper
    /// or lower (`after`) half of `target`. None if it would not move.
    pub fn drop_place(&self, id: u64, target: u64, after: bool) -> Option<DropPlace> {
        let from = self.index(id)?;
        let to = self.index(target)? + usize::from(after);
        if (from..=self.group_end(from)).contains(&to) {
            return None;
        }
        Some(
            self.blocks
                .get(to)
                .map_or(DropPlace::End, |block| DropPlace::Before(block.id)),
        )
    }

    pub fn drag_to(&mut self, id: u64, place: DropPlace) {
        let to = match place {
            DropPlace::Before(next) => self.index(next),
            DropPlace::End => Some(self.blocks.len()),
        };
        let (Some(from), Some(to)) = (self.index(id), to) else {
            return;
        };
        let before = self.snapshot();
        if self.move_group(from, to) {
            self.history.record(before);
            self.generation += 1;
        }
    }

    pub fn remove_block(&mut self, id: u64) {
        let Some(index) = self.index(id) else { return };
        self.record();
        self.blocks.remove(index);
        if self.focus.is_some_and(|focus| focus.block == id) {
            self.focus = None;
        }
        self.slash = None;
        self.normalise();
        self.generation += 1;
    }

    pub fn toggle_task(&mut self, id: u64) {
        let Some(index) = self.index(id) else { return };
        if !matches!(&self.blocks[index].kind, BlockKind::Item(item) if item.task.is_some()) {
            return;
        }
        self.record();
        if let BlockKind::Item(item) = &mut self.blocks[index].kind {
            item.task = item.task.map(|done| !done);
        }
    }
}
