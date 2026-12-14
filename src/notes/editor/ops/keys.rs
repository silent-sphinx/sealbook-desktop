//! What Enter, Backspace, Delete, Tab and the arrows do to blocks.

use super::selection::Span;
use super::*;

impl NoteEditor {
    /// A paragraph after `index`, in the same quote, with the caret in it.
    pub(super) fn open_below(&mut self, index: usize, text: String) {
        let id = self.ids.next();
        let mut next = Block::new(id, BlockKind::Paragraph, text);
        next.quotes = self.blocks[index].quotes.clone();
        let at = self.group_end(index);
        self.blocks.insert(at, next);
        self.move_focus(id, 0);
    }

    pub(super) fn enter(&mut self, index: usize, shift: bool, command: bool) -> bool {
        let block = &self.blocks[index];
        let kind = block.kind.clone();
        if matches!(kind, BlockKind::Code { .. }) {
            if shift || command {
                self.record();
                self.open_below(index, String::new());
                return true;
            }
            return false;
        }
        if command {
            if let BlockKind::Item(item) = &kind {
                if item.task.is_some() {
                    let id = block.id;
                    self.toggle_task(id);
                    return true;
                }
            }
            return true;
        }
        if shift {
            // A newline is a hard break, which a heading cannot hold.
            return matches!(kind, BlockKind::Heading(_));
        }
        let Some(focus) = self.focus else {
            return false;
        };
        let (from, to) = focus.range();
        let text = block.text.clone();
        let (from, to) = (boundary(&text, from), boundary(&text, to));
        if kind == BlockKind::Paragraph {
            if let Some(code) = rules::fence(&text) {
                let id = block.id;
                self.record();
                self.blocks[index].kind = code;
                self.blocks[index].text.clear();
                self.place(id, 0);
                return true;
            }
        }
        self.record();
        if text.is_empty() && self.lift(index) {
            return true;
        }
        // Enter at the start of a heading makes room above it.
        if matches!(kind, BlockKind::Heading(_)) && to == 0 && !text.is_empty() {
            let id = self.ids.next();
            let mut above = Block::new(id, BlockKind::Paragraph, String::new());
            above.quotes = self.blocks[index].quotes.clone();
            self.blocks.insert(index, above);
            self.generation += 1;
            return true;
        }
        let id = self.ids.next();
        let next_kind = match &kind {
            BlockKind::Item(item) => BlockKind::Item(Item {
                task: item.task.map(|_| false),
                boundary: false,
                ..item.clone()
            }),
            _ => BlockKind::Paragraph,
        };
        let mut next = Block::new(id, next_kind, text[to..].to_string());
        next.quotes = self.blocks[index].quotes.clone();
        next.depth = self.blocks[index].depth;
        self.blocks[index].text = text[..from].to_string();
        let left = self.blocks[index].id;
        self.settle_text(left);
        self.blocks.insert(index + 1, next);
        self.slash = None;
        self.place(id, 0);
        true
    }

    /// Takes one layer off an empty or newly emptied block: a list level, the
    /// list, then a quote.
    pub(super) fn lift(&mut self, index: usize) -> bool {
        let block = &self.blocks[index];
        let id = block.id;
        match block.kind {
            BlockKind::Item(_) if block.depth > 0 => {
                self.indent(index, false);
            }
            BlockKind::Item(_) | BlockKind::Heading(_) => {
                let end = self.group_end(index);
                for child in &mut self.blocks[index + 1..end] {
                    child.depth = child.depth.saturating_sub(1);
                }
                self.blocks[index].kind = BlockKind::Paragraph;
                self.blocks[index].depth = 0;
            }
            _ if !block.quotes.is_empty() => {
                self.blocks[index].quotes.pop();
                self.split_quote_after(index);
            }
            _ => return false,
        }
        self.normalise();
        self.place(id, 0);
        true
    }

    /// A block lifted out of the middle of a quote leaves two quotes behind.
    pub(super) fn split_quote_after(&mut self, index: usize) {
        let level = self.blocks[index].quotes.len();
        let Some(old) = index
            .checked_sub(1)
            .and_then(|before| self.blocks[before].quotes.get(level).copied())
        else {
            return;
        };
        let fresh = self.ids.next();
        for block in &mut self.blocks[index + 1..] {
            if block.quotes.get(level) != Some(&old) {
                break;
            }
            block.quotes[level] = fresh;
        }
    }

    pub(super) fn backspace_at_start(&mut self, index: usize) -> bool {
        let block = &self.blocks[index];
        if matches!(block.kind, BlockKind::Code { .. }) {
            if block.text.is_empty() {
                let id = block.id;
                self.record();
                self.blocks[index].kind = BlockKind::Paragraph;
                self.place(id, 0);
            }
            return true;
        }
        let starts_quote = !block.quotes.is_empty()
            && index
                .checked_sub(1)
                .is_none_or(|before| self.blocks[before].quotes != block.quotes);
        if block.kind != BlockKind::Paragraph || starts_quote {
            self.record();
            return self.lift(index);
        }
        let Some(before) = index.checked_sub(1) else {
            return true;
        };
        let current = self.blocks[index].clone();
        let previous = self.blocks[before].clone();
        match previous.kind {
            BlockKind::Rule | BlockKind::Image { .. } => {
                self.record();
                self.blocks.remove(before);
                self.normalise();
                self.place(current.id, 0);
            }
            // A table is too much to lose to a stray keystroke.
            BlockKind::Table(_) | BlockKind::Code { .. } => {
                if current.is_empty() {
                    self.record();
                    self.blocks.remove(index);
                    self.focus = None;
                    match &previous.kind {
                        BlockKind::Table(grid) => {
                            let last = grid.last();
                            let end = previous.field(Some(last)).len();
                            self.place_cell(previous.id, last, end);
                        }
                        _ => self.place(previous.id, previous.text.len()),
                    }
                }
            }
            _ => {
                self.record();
                let join = previous.text.len();
                self.blocks[before].text.push_str(&current.text);
                self.blocks.remove(index);
                self.normalise();
                self.place(previous.id, join);
            }
        }
        true
    }

    pub(super) fn delete_at_end(&mut self, index: usize) -> bool {
        let current = self.blocks[index].clone();
        let Some(next) = self.blocks.get(index + 1).cloned() else {
            return true;
        };
        let code = matches!(current.kind, BlockKind::Code { .. });
        match next.kind {
            BlockKind::Rule | BlockKind::Image { .. } => {
                self.record();
                self.blocks.remove(index + 1);
            }
            BlockKind::Table(_) | BlockKind::Code { .. } => return true,
            _ if code => return true,
            _ => {
                self.record();
                self.blocks[index].text.push_str(&next.text);
                self.blocks.remove(index + 1);
            }
        }
        self.normalise();
        self.place(current.id, current.text.len());
        true
    }

    /// Moves the caret into the next or previous block that takes text.
    pub(super) fn step(&mut self, index: usize, down: bool) -> bool {
        let mut candidates: Box<dyn Iterator<Item = &Block>> = if down {
            Box::new(self.blocks[index + 1..].iter())
        } else {
            Box::new(self.blocks[..index].iter().rev())
        };
        let found = candidates.find(|block| takes_caret(block)).map(|block| {
            let cell = match &block.kind {
                BlockKind::Table(grid) if down => Some(grid.first()),
                BlockKind::Table(grid) => Some(grid.last_row_start()),
                _ => None,
            };
            let caret = if down { 0 } else { block.field(cell).len() };
            (block.id, cell, caret)
        });
        drop(candidates);
        match found {
            Some((id, Some(cell), caret)) => {
                self.move_cell(id, cell, caret);
                true
            }
            Some((id, None, caret)) => {
                self.move_focus(id, caret);
                true
            }
            // The only way out of a code block that ends the note.
            None if down && matches!(self.blocks[index].kind, BlockKind::Code { .. }) => {
                self.focus_end();
                true
            }
            None => false,
        }
    }

    pub(super) fn jump(&mut self, down: bool, shift: bool) -> bool {
        let found = if down {
            self.blocks.iter().rev().find(|block| takes_caret(block))
        } else {
            self.blocks.iter().find(|block| takes_caret(block))
        };
        if shift {
            let end = if down {
                self.blocks.last()
            } else {
                self.blocks.first()
            };
            let anchor = self
                .span
                .map(|span| span.start_block())
                .or(self.focus.map(|focus| focus.block));
            let (Some(anchor), Some(end)) = (anchor, end.map(|block| block.id)) else {
                return false;
            };
            // Within the end block already, the input selects its own text.
            if self.span.is_none() && anchor == end {
                return false;
            }
            self.span = Some(Span::blocks(anchor, end));
            self.blur();
            return true;
        }
        let Some(block) = found else { return false };
        let id = block.id;
        let cell = match &block.kind {
            BlockKind::Table(grid) if down => Some(grid.last_row_start()),
            BlockKind::Table(grid) => Some(grid.first()),
            _ => None,
        };
        let caret = if down { block.field(cell).len() } else { 0 };
        self.span = None;
        match cell {
            Some(cell) => self.move_cell(id, cell, caret),
            None => self.move_focus(id, caret),
        }
        true
    }

    /// One past `index` and, for a list item, everything nested under it.
    pub(super) fn group_end(&self, index: usize) -> usize {
        let block = &self.blocks[index];
        if !matches!(block.kind, BlockKind::Item(_)) {
            return index + 1;
        }
        index
            + 1
            + self.blocks[index + 1..]
                .iter()
                .take_while(|each| {
                    matches!(each.kind, BlockKind::Item(_))
                        && each.depth > block.depth
                        && each.quotes == block.quotes
                })
                .count()
    }

    pub(super) fn indent(&mut self, index: usize, deeper: bool) -> bool {
        let block = &self.blocks[index];
        if !matches!(block.kind, BlockKind::Item(_)) {
            return false;
        }
        let allowed = if deeper {
            index.checked_sub(1).is_some_and(|before| {
                let above = &self.blocks[before];
                matches!(above.kind, BlockKind::Item(_))
                    && above.quotes == block.quotes
                    && above.depth >= block.depth
            })
        } else {
            block.depth > 0
        };
        if !allowed {
            return false;
        }
        let end = self.group_end(index);
        for each in &mut self.blocks[index..end] {
            each.depth = if deeper {
                each.depth + 1
            } else {
                each.depth.saturating_sub(1)
            };
        }
        // Moved to another level, it takes up the list that is there.
        self.join_neighbour_list(index);
        self.normalise();
        true
    }

    pub(super) fn join_neighbour_list(&mut self, index: usize) {
        let depth = self.blocks[index].depth;
        let sibling = self.blocks[..index]
            .iter()
            .rev()
            .take_while(|each| matches!(each.kind, BlockKind::Item(_)) && each.depth >= depth)
            .find(|each| each.depth == depth)
            .and_then(|each| match &each.kind {
                BlockKind::Item(item) => Some((item.ordered, item.start)),
                _ => None,
            });
        if let BlockKind::Item(item) = &mut self.blocks[index].kind {
            item.boundary = false;
            if let Some((ordered, start)) = sibling {
                item.ordered = ordered;
                item.start = start;
            }
        }
    }

    pub(super) fn tab(&mut self, index: usize, shift: bool) -> bool {
        match self.blocks[index].kind {
            BlockKind::Code { .. } if !shift => {
                let Some(focus) = self.focus else {
                    return true;
                };
                self.record();
                let text = &mut self.blocks[index].text;
                let (from, to) = focus.range();
                let (from, to) = (boundary(text, from), boundary(text, to));
                text.replace_range(from..to, "  ");
                let id = self.blocks[index].id;
                self.place(id, from + 2);
            }
            BlockKind::Item(_) => {
                let before = self.snapshot();
                if self.indent(index, !shift) {
                    self.history.record(before);
                    self.generation += 1;
                }
            }
            _ => {}
        }
        // Tab would otherwise move focus out of the note.
        true
    }
}
