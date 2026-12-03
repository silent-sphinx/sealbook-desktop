//! Pasted text.

use super::*;

/// The rows of text copied from a spreadsheet: tabs on every line, which are
/// not just all indented.
fn spreadsheet(text: &str) -> Option<Vec<&str>> {
    let lines: Vec<&str> = text.trim_end_matches(['\r', '\n']).lines().collect();
    let tabbed = lines.len() > 1 && lines.iter().all(|line| line.contains('\t'));
    (tabbed && !lines.iter().all(|line| line.starts_with('\t'))).then_some(lines)
}

fn literal(line: &str) -> String {
    doc::to_source(&[markdown::Inline::Text {
        text: line.to_string(),
    }])
}

impl NoteEditor {
    /// While set, text arriving is a paste to be kept as it reads.
    pub fn plain_paste(&mut self, on: bool) {
        self.plain = on;
    }

    /// Links the selection if what replaced it is a web or mail address.
    pub(super) fn link_pasted(
        &mut self,
        index: usize,
        cell: Option<Spot>,
        text: &str,
        caret: usize,
    ) -> bool {
        let Some(focus) = self.focus else {
            return false;
        };
        let old = self.blocks[index].field(cell).to_string();
        let Some((from, to, pasted)) = [focus.range(), self.selection_before]
            .into_iter()
            .filter(|(from, to)| from < to)
            .find_map(|(from, to)| {
                let (head, tail) = (old.get(..from)?, old.get(to..)?);
                let pasted = text.strip_prefix(head)?.strip_suffix(tail)?;
                (caret == from + pasted.len()).then_some((from, to, pasted))
            })
        else {
            return false;
        };
        let scheme = ["https://", "http://", "mailto:"]
            .iter()
            .any(|scheme| pasted.starts_with(scheme));
        // A label cannot hold brackets or a second line.
        if !scheme
            || pasted.contains(char::is_whitespace)
            || old[from..to].contains(['[', ']', '\n'])
        {
            return false;
        }
        let Some(href) = marks::address(pasted) else {
            return false;
        };
        self.record();
        let (next, _, end) = marks::set_link(&old, from, to, &href, &href);
        let id = self.blocks[index].id;
        self.blocks[index].set_field(cell, next);
        match cell {
            Some(cell) => self.place_cell(id, cell, end),
            None => self.place(id, end),
        }
        self.generation += 1;
        true
    }

    /// Escapes what arrived at `from`, giving each further line a block of its
    /// own.
    pub(super) fn paste_plain(
        &mut self,
        index: usize,
        cell: Option<Spot>,
        from: usize,
        inserted: &str,
    ) {
        let full = self.blocks[index].field(cell).to_string();
        let (before, after) = (&full[..from], &full[from + inserted.len()..]);
        let mut lines: Vec<String> = inserted
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(literal)
            .collect();
        if lines.is_empty() {
            return;
        }
        let target = self.blocks[index].clone();
        if let Some(cell) = cell {
            let middle = lines.join(" ");
            let end = before.len() + middle.len();
            self.blocks[index].set_field(Some(cell), format!("{before}{middle}{after}"));
            self.place_cell(target.id, cell, end);
            self.generation += 1;
            return;
        }
        let first = lines.remove(0);
        self.blocks[index].text = format!("{before}{first}");
        let (mut focus, mut caret) = (target.id, before.len() + first.len());
        for (offset, line) in lines.into_iter().enumerate() {
            let kind = match &target.kind {
                BlockKind::Item(item) => BlockKind::Item(item.clone()),
                _ => BlockKind::Paragraph,
            };
            focus = self.ids.next();
            caret = line.len();
            let mut block = Block::new(focus, kind, line);
            block.quotes = target.quotes.clone();
            block.depth = target.depth;
            self.blocks.insert(index + 1 + offset, block);
        }
        if let Some(last) = self.index(focus) {
            self.blocks[last].text.push_str(after);
        }
        self.normalise();
        self.place(focus, caret);
        self.generation += 1;
    }

    /// Puts a table of the pasted rows where they arrived.
    fn paste_table(&mut self, index: usize, from: usize, length: usize, rows: &[&str]) {
        let target = self.blocks[index].clone();
        let before = &target.text[..from];
        let after = target.text[from + length..].to_string();
        let columns = rows.iter().map(|row| row.split('\t').count()).max();
        let mut grid = Grid::new(columns.unwrap_or(1), rows.len());
        grid.paste_text(Grid::new(1, 1).first(), &rows.join("\n"));

        let mut out = Vec::new();
        if !before.is_empty() {
            let mut head = target.clone();
            head.text = before.to_string();
            out.push(head);
        }
        let mut table = Block::new(self.ids.next(), BlockKind::Table(grid), String::new());
        table.quotes = target.quotes.clone();
        out.push(table);
        let id = self.ids.next();
        let mut tail = Block::new(id, BlockKind::Paragraph, after);
        tail.quotes = target.quotes.clone();
        out.push(tail);
        self.blocks.splice(index..=index, out);
        self.normalise();
        self.place(id, 0);
    }

    /// Splits the pasted markdown into the blocks it spells, in place of the
    /// `length` bytes that arrived at `from`.
    pub(super) fn paste(&mut self, index: usize, from: usize, inserted: &str) {
        let in_list = matches!(self.blocks[index].kind, BlockKind::Item(_));
        if let Some(rows) = spreadsheet(inserted).filter(|_| !in_list) {
            self.paste_table(index, from, inserted.len(), &rows);
            return;
        }
        let full = self.blocks[index].text.clone();
        let before = full[..from].to_string();
        let after = full[from + inserted.len()..].to_string();
        let mut pieces = doc::from_tree(&markdown::parse(inserted), &mut self.ids);
        if pieces.is_empty() {
            return;
        }
        let target = self.blocks[index].clone();
        let single_line = pieces.len() == 1 && pieces[0].kind == BlockKind::Paragraph;
        if single_line && pieces[0].quotes.is_empty() {
            let middle = pieces.remove(0).text;
            let caret = before.len() + middle.len();
            self.blocks[index].text = format!("{before}{middle}{after}");
            self.place(target.id, caret);
            return;
        }
        for piece in &mut pieces {
            // Pasted into a quote or a list, it all stays in there.
            let mut quotes = target.quotes.clone();
            quotes.append(&mut piece.quotes);
            piece.quotes = quotes;
            if matches!(piece.kind, BlockKind::Item(_)) {
                piece.depth += target.depth;
            }
        }
        let mut out = Vec::new();
        if !before.is_empty() {
            let joins = pieces[0].kind == BlockKind::Paragraph && pieces[0].quotes == target.quotes;
            let mut head = target.clone();
            head.text = if joins {
                format!("{before}{}", pieces.remove(0).text)
            } else {
                before
            };
            out.push(head);
        }
        out.append(&mut pieces);
        // The caret ends up after what was pasted.
        let (mut focus, mut caret) = out
            .last()
            .map_or((target.id, 0), |last| (last.id, last.text.len()));
        let takes_text = out.last().is_some_and(|last| last.kind.is_prose());
        if takes_text {
            if let Some(last) = out.last_mut() {
                last.text.push_str(&after);
            }
        } else {
            let id = self.ids.next();
            let mut tail = Block::new(id, BlockKind::Paragraph, after);
            tail.quotes = target.quotes.clone();
            out.push(tail);
            (focus, caret) = (id, 0);
        }
        self.blocks.splice(index..=index, out);
        self.normalise();
        self.place(focus, caret);
    }
}
