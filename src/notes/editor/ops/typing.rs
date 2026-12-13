//! Text arriving in a block, and the markdown shortcuts it can set off.

use super::*;

/// What a keystroke or paste added: where it starts, and the text. The caret
/// says which of several equal places it was.
pub(super) fn inserted_text<'a>(old: &str, new: &'a str, caret: usize) -> (usize, &'a str) {
    let suffix_limit = new.len() - caret.min(new.len());
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(suffix_limit)
        .take_while(|(a, b)| a == b)
        .count();
    while !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let mut prefix = old
        .bytes()
        .zip(new.bytes())
        .take((old.len().min(new.len())).saturating_sub(suffix))
        .take_while(|(a, b)| a == b)
        .count();
    while !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    (prefix, &new[prefix..new.len() - suffix])
}

impl NoteEditor {
    /// The caret moved without the text changing.
    pub fn selected(&mut self, caret: usize, anchor: usize) {
        if let Some(focus) = &mut self.focus {
            self.selection_before = focus.range();
            focus.caret = caret;
            focus.anchor = anchor;
        }
    }

    /// Focuses the last block, adding an empty paragraph if it cannot be typed in
    /// or already has text. For a click below the note.
    pub fn focus_end(&mut self) {
        let Some(last) = self.blocks.last() else {
            return;
        };
        if last.kind == BlockKind::Paragraph && last.quotes.is_empty() {
            let id = last.id;
            self.focus_block(id, None);
            return;
        }
        self.record();
        let id = self.ids.next();
        self.blocks
            .push(Block::new(id, BlockKind::Paragraph, String::new()));
        self.move_focus(id, 0);
    }

    pub fn focus_start(&mut self) {
        if let Some(id) = self
            .blocks
            .iter()
            .find(|block| takes_caret(block))
            .map(|block| block.id)
        {
            match self.grid(id).map(Grid::first) {
                Some(first) => self.move_cell(id, first, 0),
                None => self.focus_block(id, Some(0)),
            }
        } else {
            self.focus_end();
        }
    }

    /// The input's text changed. `caret` is where it now is.
    pub fn typed(&mut self, id: u64, text: &str, caret: usize, now: Instant) {
        let Some(index) = self.index(id) else { return };
        let cell = self
            .focus
            .filter(|focus| focus.block == id)
            .and_then(|focus| focus.cell);
        let block = &self.blocks[index];
        if (cell.is_none() && !block.kind.is_text()) || block.field(cell) == text {
            return;
        }
        let old = block.field(cell).to_string();
        let caret = boundary(text, caret);
        let (from, inserted) = inserted_text(&old, text, caret);
        let takes_markdown = cell.is_some() || self.blocks[index].kind.is_prose();
        if takes_markdown && !self.plain && self.link_pasted(index, cell, text, caret) {
            return;
        }
        // Copying the note is only worth it when this starts a new step.
        let (blocks, focus) = (&self.blocks, self.focus);
        self.history.record_typing(id, now, || Snapshot {
            blocks: blocks.clone(),
            focus,
            span: None,
        });
        self.blocks[index].set_field(cell, text.to_string());
        self.focus = Some(Focus {
            cell,
            ..Focus::at(id, caret)
        });
        self.reach = None;
        if takes_markdown && self.plain {
            self.paste_plain(index, cell, from, inserted);
            return;
        }
        if cell.is_some() {
            if inserted.contains('\t') {
                self.paste_cells(index, cell, inserted);
                return;
            }
            // A cell is one line of markdown.
            if text.contains('\n') {
                let line = text.replace("\r\n", " ").replace('\n', " ");
                let end = line.len();
                self.blocks[index].set_field(cell, line);
                self.selected(end.min(caret), end.min(caret));
                self.generation += 1;
            }
            self.follow_slash(id, inserted == "/", caret);
            return;
        }

        // Only a paste can bring a newline in along with anything else.
        if self.blocks[index].kind.is_prose() && inserted.len() > 1 && inserted.contains('\n') {
            let inserted = inserted.to_string();
            self.paste(index, from, &inserted);
            return;
        }
        if inserted == " " {
            self.rule_after_space(index, caret);
        } else if inserted == "-" && text == "---" {
            self.rule_dashes(index);
        }
        self.follow_slash(id, inserted == "/", caret);
    }

    pub(super) fn rule_after_space(&mut self, index: usize, caret: usize) {
        let block = &self.blocks[index];
        let Some(prefix) = block.text.get(..caret.saturating_sub(1)) else {
            return;
        };
        let Some(shape) = rules::after_space(&block.kind, prefix) else {
            return;
        };
        let rest = block.text[caret..].to_string();
        // Undoing should give back the characters as typed.
        self.record();
        let id = self.blocks[index].id;
        self.blocks[index].text = rest;
        match shape {
            Shape::Kind(kind) => {
                // A bullet turned task keeps its place in the list around it.
                if let (BlockKind::Item(old), BlockKind::Item(new)) =
                    (&self.blocks[index].kind, &kind)
                {
                    let task = new.task;
                    let mut item = old.clone();
                    item.task = task;
                    self.blocks[index].kind = BlockKind::Item(item);
                } else {
                    self.blocks[index].kind = kind;
                }
            }
            Shape::Quote => {
                let quote = self.ids.next();
                self.blocks[index].quotes.push(quote);
            }
        }
        self.normalise();
        self.place(id, 0);
    }

    pub(super) fn rule_dashes(&mut self, index: usize) {
        if self.blocks[index].kind != BlockKind::Paragraph {
            return;
        }
        self.record();
        self.blocks[index].kind = BlockKind::Rule;
        self.blocks[index].text.clear();
        let id = self.ids.next();
        let mut next = Block::new(id, BlockKind::Paragraph, String::new());
        next.quotes = self.blocks[index].quotes.clone();
        self.blocks.insert(index + 1, next);
        self.place(id, 0);
    }
}
