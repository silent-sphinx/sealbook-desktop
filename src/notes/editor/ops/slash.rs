//! The slash menu and the blocks its commands make.

use super::*;

pub(super) fn takes_caret(block: &Block) -> bool {
    block.kind.is_text() || matches!(block.kind, BlockKind::Table(_))
}

impl NoteEditor {
    /// Adds a photo after the block `after`, or at the end.
    pub fn insert_image(&mut self, after: Option<u64>, id: String, alt: String) {
        self.record();
        let kind = BlockKind::Image { id, alt };
        let index = after
            .and_then(|after| self.index(after))
            .unwrap_or(self.blocks.len() - 1);
        self.insert_standalone(index, kind);
    }

    /// Puts a block that takes no text at `index`: in place of an empty
    /// paragraph there, otherwise after it. The caret goes below.
    pub(super) fn insert_standalone(&mut self, index: usize, kind: BlockKind) -> u64 {
        let current = &self.blocks[index];
        let quotes = current.quotes.clone();
        let replace = current.kind == BlockKind::Paragraph && current.is_empty();
        let inserted = self.ids.next();
        let mut block = Block::new(inserted, kind, String::new());
        block.quotes = quotes.clone();
        let at = if replace {
            self.blocks[index] = block;
            index
        } else {
            let at = self.group_end(index);
            self.blocks.insert(at, block);
            at
        };
        let next = self
            .blocks
            .get(at + 1)
            .filter(|next| next.kind == BlockKind::Paragraph && next.is_empty())
            .map(|next| next.id);
        let next = next.unwrap_or_else(|| {
            let id = self.ids.next();
            let mut tail = Block::new(id, BlockKind::Paragraph, String::new());
            tail.quotes = quotes;
            self.blocks.insert(at + 1, tail);
            id
        });
        self.normalise();
        self.place(next, 0);
        inserted
    }

    pub(super) fn follow_slash(&mut self, id: u64, opened: bool, caret: usize) {
        let Some(index) = self.index(id) else { return };
        let block = &self.blocks[index];
        let cell = self.focus.and_then(|focus| focus.cell);
        if cell.is_none() && !block.kind.is_prose() {
            self.slash = None;
            return;
        }
        let text = block.field(cell);
        if opened && caret > 0 {
            let at = caret - 1;
            let starts_word = text
                .get(..at)
                .unwrap_or_default()
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
            if starts_word {
                self.slash = Some(Slash {
                    block: id,
                    at,
                    chosen: 0,
                });
                return;
            }
        }
        if let Some(slash) = self.slash {
            let still = slash.block == id
                && caret > slash.at
                && text.as_bytes().get(slash.at) == Some(&b'/')
                && text
                    .get(slash.at + 1..caret)
                    .is_some_and(|query| !query.contains(char::is_whitespace));
            if !still {
                self.slash = None;
            }
        }
    }

    /// The menu's rows and which one is highlighted, while it is open.
    pub fn slash_menu(&self) -> Option<(Vec<&'static Entry>, usize)> {
        let slash = self.slash?;
        let focus = self.focus.filter(|focus| focus.block == slash.block)?;
        let block = &self.blocks[self.index(slash.block)?];
        let query = block.field(focus.cell).get(slash.at + 1..focus.caret)?;
        let mut entries = rules::matching(query);
        // A cell holds one line of text, so only what goes inside a line.
        if focus.cell.is_some() {
            entries.retain(|entry| entry.command == Command::Link);
        }
        let chosen = slash.chosen.min(entries.len().checked_sub(1)?);
        Some((entries, chosen))
    }

    pub(super) fn press_slash(&mut self, press: Press) -> bool {
        let Some((entries, chosen)) = self.slash_menu() else {
            return false;
        };
        let count = entries.len();
        match press {
            Press::Up | Press::Down => {
                let step = if press == Press::Down { 1 } else { count - 1 };
                if let Some(slash) = &mut self.slash {
                    slash.chosen = (chosen + step) % count;
                }
                true
            }
            Press::Escape => {
                self.slash = None;
                true
            }
            _ => false,
        }
    }

    /// The highlighted command, if the menu is open.
    pub fn slash_choice(&self) -> Option<Command> {
        self.slash_menu()
            .map(|(entries, chosen)| entries[chosen].command)
    }

    /// Enter or Tab with the menu open runs the highlighted row. Returns it, so
    /// the caller can follow up on the ones that need more than the text.
    pub fn accept_command(&mut self, press: Press) -> Option<Command> {
        let accepts = matches!(
            press,
            Press::Enter {
                shift: false,
                command: false
            } | Press::Tab { shift: false }
        );
        let command = self.slash_choice().filter(|_| accepts)?;
        self.run_command(command);
        Some(command)
    }

    /// Runs a menu command: the typed `/word` goes, and the block takes the
    /// shape. [`Command::Photo`] and [`Command::Link`] only do the first part.
    pub fn run_command(&mut self, command: Command) {
        let (Some(slash), Some(focus)) = (self.slash.take(), self.focus) else {
            return;
        };
        let Some(index) = self.index(slash.block) else {
            return;
        };
        self.record();
        let mut text = self.blocks[index].field(focus.cell).to_string();
        let end = boundary(&text, focus.caret).max(slash.at);
        text.replace_range(slash.at..end, "");
        self.blocks[index].set_field(focus.cell, text);
        if let Some(cell) = focus.cell {
            self.place_cell(slash.block, cell, slash.at);
            return;
        }
        let block = &self.blocks[index];
        let id = block.id;
        let caret = slash.at;
        let was_code = matches!(block.kind, BlockKind::Code { .. });
        let item = |ordered, task| {
            BlockKind::Item(Item {
                ordered,
                start: 1,
                task,
                boundary: false,
            })
        };
        let shape = match command {
            Command::Text => Some(BlockKind::Paragraph),
            Command::Heading(level) => Some(BlockKind::Heading(level)),
            Command::Bullet => Some(item(false, None)),
            Command::Ordered => Some(item(true, None)),
            Command::Task => Some(item(false, Some(false))),
            Command::Code => Some(BlockKind::Code { language: None }),
            Command::Quote => {
                if self.blocks[index].quotes.is_empty() {
                    let quote = self.ids.next();
                    self.blocks[index].quotes.push(quote);
                }
                None
            }
            Command::Table => {
                // Three columns, a header and two rows.
                let table = self.insert_standalone(index, BlockKind::Table(Grid::new(3, 3)));
                self.place_cell(table, (0, 0), 0);
                return;
            }
            Command::Rule => {
                self.insert_standalone(index, BlockKind::Rule);
                return;
            }
            // What these add comes from the host, once the `/word` is gone.
            Command::Photo | Command::Link => None,
        };
        if let Some(shape) = shape {
            let block = &mut self.blocks[index];
            if matches!(shape, BlockKind::Code { .. }) && !was_code {
                // Code is stored as it is, so the markdown marks go.
                block.text = markdown::inline_text(&block.inline());
            }
            block.kind = shape;
            self.join_neighbour_list(index);
        }
        self.normalise();
        let caret = caret.min(self.index(id).map_or(0, |i| self.blocks[i].text.len()));
        self.place(id, caret);
    }
}
