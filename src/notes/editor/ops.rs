//! What each keystroke and command does to the note being edited.

use std::time::Instant;

use sealbook_core::markdown::{self, Align, TableFill};

use super::doc::{self, Block, BlockKind, Ids, Item};
use super::history::History;
use super::marks::{self, boundary, Mark};
use super::rules::{self, Command, Entry, Shape};
use super::table::{Area, Grid, Spot};

pub mod find;
mod selection;

/// The block being typed in. Offsets are UTF-8 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Focus {
    pub block: u64,
    /// The cell, when the block is a table.
    pub cell: Option<Spot>,
    pub caret: usize,
    /// The other end of the selection, equal to `caret` with nothing selected.
    pub anchor: usize,
}

impl Focus {
    fn at(block: u64, caret: usize) -> Self {
        Self {
            block,
            cell: None,
            caret,
            anchor: caret,
        }
    }

    pub fn range(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
}

/// A keystroke the editor may take over. Anything it declines is left to the
/// text input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Enter {
        shift: bool,
        command: bool,
    },
    Backspace,
    Delete,
    /// The caret is on the block's first line.
    Up,
    /// The caret is on the block's last line.
    Down,
    Tab {
        shift: bool,
    },
    MoveUp,
    MoveDown,
    Mark(Mark),
    Undo,
    Redo,
    Escape,
    /// Grows or shrinks a selection of cells.
    Extend(Side),
    /// To the note's first block, or with `shift` selects the blocks up to it.
    DocStart {
        shift: bool,
    },
    /// As [`Self::DocStart`], for the last block.
    DocEnd {
        shift: bool,
    },
    /// Select all, which takes in every block once the block's own text is all selected.
    SelectAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Up,
    Down,
    Left,
    Right,
}

/// A button on the table toolbar. All but `Delete` act on the selected cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAction {
    InsertRow,
    InsertRowAbove,
    DeleteRow,
    MoveRowUp,
    MoveRowDown,
    MoveColumnLeft,
    MoveColumnRight,
    InsertColumn,
    InsertColumnLeft,
    DeleteColumn,
    Merge,
    Split,
    Fill(Option<TableFill>),
    Height(Option<u32>),
    Align(Option<Align>),
    /// Drops every column's width, whatever is selected.
    EvenColumns,
    Delete,
}

/// What the toolbar offers for the selected cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableState {
    pub area: Area,
    /// The table's size, for the moves that stop at its edges.
    pub rows: usize,
    pub columns: usize,
    pub can_delete_row: bool,
    pub can_delete_column: bool,
    pub can_merge: bool,
    pub can_split: bool,
    /// Whether any column has a width of its own.
    pub sized: bool,
    /// What every selected cell shares, or `None` where they differ.
    pub fill: Option<Option<TableFill>>,
    pub height: Option<Option<u32>>,
    pub align: Option<Option<Align>>,
}

/// The one value they all have, if they agree.
fn shared<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

#[derive(Clone, Debug)]
struct Snapshot {
    blocks: Vec<Block>,
    focus: Option<Focus>,
}

#[derive(Clone, Copy, Debug)]
struct Slash {
    block: u64,
    /// Where the `/` is.
    at: usize,
    chosen: usize,
}

#[derive(Debug, Default)]
pub struct NoteEditor {
    blocks: Vec<Block>,
    ids: Ids,
    focus: Option<Focus>,
    /// The far corner of a selection of cells, from the one being typed in.
    reach: Option<Spot>,
    /// Goes up whenever the editor itself changes the focused text or caret, so
    /// the screen knows to load them into a fresh input.
    generation: u32,
    history: History<Snapshot>,
    slash: Option<Slash>,
    /// The first and last block of a selection of whole blocks, by id.
    span: Option<(u64, u64)>,
}

fn shared_quotes(a: &[u64], b: &[u64]) -> Vec<u64> {
    a.iter()
        .zip(b)
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| *a)
        .collect()
}

impl NoteEditor {
    pub fn load(body: &str) -> Self {
        let mut ids = Ids::default();
        Self {
            blocks: doc::load(body, &mut ids),
            ids,
            ..Self::default()
        }
    }

    /// Takes another device's body, keeping ids unused so far unused.
    pub fn reload(&mut self, body: &str) {
        self.blocks = doc::load(body, &mut self.ids);
        self.focus = None;
        self.reach = None;
        self.slash = None;
        self.span = None;
        self.history = History::default();
        self.generation += 1;
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn focus(&self) -> Option<Focus> {
        self.focus
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn markdown(&self) -> String {
        doc::to_markdown(&self.blocks)
    }

    fn index(&self, id: u64) -> Option<usize> {
        self.blocks.iter().position(|block| block.id == id)
    }

    fn focused_index(&self) -> Option<usize> {
        self.index(self.focus?.block)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            blocks: self.blocks.clone(),
            focus: self.focus,
        }
    }

    fn record(&mut self) {
        let before = self.snapshot();
        self.history.record(before);
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.blocks = snapshot.blocks;
        self.focus = snapshot.focus;
        self.reach = None;
        self.slash = None;
        self.span = None;
        self.generation += 1;
    }

    fn place(&mut self, id: u64, caret: usize) {
        self.span = None;
        self.focus = Some(Focus::at(id, caret));
        self.reach = None;
        self.generation += 1;
    }

    fn place_cell(&mut self, id: u64, cell: Spot, caret: usize) {
        self.place(id, caret);
        if let Some(focus) = &mut self.focus {
            focus.cell = Some(cell);
        }
    }

    /// Respells a block's inline markdown the way it will be stored.
    fn settle_text(&mut self, id: u64) {
        let Some(index) = self.index(id) else { return };
        let block = &mut self.blocks[index];
        if block.kind.is_prose() {
            block.text = doc::to_source(&block.inline());
        }
    }

    /// As [`Self::settle_text`], for whatever was being typed in.
    fn settle(&mut self, focus: Focus) {
        let Some(spot) = focus.cell else {
            self.settle_text(focus.block);
            return;
        };
        let Some(index) = self.index(focus.block) else {
            return;
        };
        if let BlockKind::Table(grid) = &mut self.blocks[index].kind {
            if let Some(cell) = grid.cell_mut(spot) {
                cell.text = doc::to_source(&cell.inline());
            }
        }
    }

    fn move_focus(&mut self, id: u64, caret: usize) {
        if let Some(old) = self.focus.filter(|old| old.block != id) {
            self.settle(old);
            self.slash = None;
        }
        let length = self.index(id).map_or(0, |i| self.blocks[i].text.len());
        self.place(id, caret.min(length));
    }

    /// Puts the caret in a block, at its end unless `caret` says otherwise.
    pub fn focus_block(&mut self, id: u64, caret: Option<usize>) {
        let Some(index) = self.index(id) else { return };
        if !self.blocks[index].kind.is_text() {
            return;
        }
        let caret = caret.unwrap_or(self.blocks[index].text.len());
        self.move_focus(id, caret);
    }

    pub fn blur(&mut self) {
        if let Some(focus) = self.focus.take() {
            self.settle(focus);
            self.reach = None;
            self.slash = None;
            self.generation += 1;
        }
    }

    /// Puts the caret in a table's cell. With `extend`, the cells from the one
    /// being typed in to this one are selected instead.
    pub fn focus_cell(&mut self, id: u64, spot: Spot, extend: bool) {
        let Some(end) = self.grid(id).and_then(|grid| grid.cell(spot)) else {
            return;
        };
        let end = end.text.len();
        let focused = self.focus.filter(|focus| focus.block == id);
        if extend && focused.is_some_and(|focus| focus.cell.is_some()) {
            self.reach = Some(spot);
            return;
        }
        if focused.is_some_and(|focus| focus.cell == Some(spot)) {
            self.reach = None;
            return;
        }
        self.move_cell(id, spot, end);
    }

    /// Selects the cells from the one covering `from` to the one covering `to`,
    /// typing in the first.
    pub fn select_cells(&mut self, id: u64, from: Spot, to: Spot) {
        let Some(grid) = self.grid(id) else { return };
        let covering = |(row, column): Spot| grid.at(row, column).map(|cell| cell.spot());
        let (Some(from), Some(to)) = (covering(from), covering(to)) else {
            return;
        };
        let typing = self
            .focus
            .is_some_and(|focus| focus.block == id && focus.cell == Some(from));
        if !typing {
            self.move_cell(id, from, usize::MAX);
        }
        self.reach = (to != from).then_some(to);
    }

    /// Readies the cell menu: a cell outside the selection becomes the selection.
    pub fn context_cell(&mut self, id: u64, spot: Spot) {
        let selected = self.focus.is_some_and(|focus| focus.block == id)
            && self.cell_area().is_some_and(|area| {
                self.grid(id)
                    .and_then(|grid| grid.cell(spot))
                    .is_some_and(|cell| area.holds(cell))
            });
        if !selected {
            self.select_cells(id, spot, spot);
        }
    }

    pub fn select_row(&mut self, id: u64, row: usize) {
        let Some(grid) = self.grid(id) else { return };
        let last = grid.columns() - 1;
        self.select_cells(id, (row, 0), (row, last));
    }

    pub fn select_column(&mut self, id: u64, column: usize) {
        let Some(grid) = self.grid(id) else { return };
        let last = grid.rows() - 1;
        self.select_cells(id, (0, column), (last, column));
    }

    /// Widens the selection to the whole of its rows, or of its columns.
    pub fn select_lines(&mut self, rows: bool) {
        let (Some(area), Some(focus)) = (self.cell_area(), self.focus) else {
            return;
        };
        let Some(grid) = self.grid(focus.block) else {
            return;
        };
        let (from, to) = if rows {
            ((area.top, 0), (area.bottom - 1, grid.columns() - 1))
        } else {
            ((0, area.left), (grid.rows() - 1, area.right - 1))
        };
        self.select_cells(focus.block, from, to);
    }

    fn extend(&mut self, id: u64, spot: Spot, side: Side, (caret, length): (usize, usize)) -> bool {
        // Until cells are selected, the text takes the key up to its own edge.
        let at_edge = match side {
            Side::Left => caret == 0,
            Side::Right => caret == length,
            Side::Up | Side::Down => true,
        };
        if self.reach.is_none() && !at_edge {
            return false;
        }
        let Some(grid) = self.grid(id) else {
            return false;
        };
        let Some(head) = grid.cell(self.reach.unwrap_or(spot)) else {
            return false;
        };
        let next = match side {
            Side::Up => head.row.checked_sub(1).map(|row| (row, head.column)),
            Side::Down => Some((head.row + head.rows, head.column)),
            Side::Left => head.column.checked_sub(1).map(|column| (head.row, column)),
            Side::Right => Some((head.row, head.column + head.columns)),
        };
        match next.and_then(|(row, column)| grid.at(row, column)) {
            Some(cell) => {
                let next = cell.spot();
                self.reach = (next != spot).then_some(next);
                true
            }
            None => self.reach.is_some(),
        }
    }

    fn move_cell(&mut self, id: u64, spot: Spot, caret: usize) {
        if let Some(old) = self.focus {
            self.settle(old);
        }
        self.slash = None;
        // Typing in the next cell is a step of its own.
        self.history.pause();
        let length = self
            .grid(id)
            .and_then(|grid| grid.cell(spot))
            .map_or(0, |cell| cell.text.len());
        self.place_cell(id, spot, caret.min(length));
    }

    /// Moves to a cell, with the caret at its end.
    fn enter_cell(&mut self, id: u64, spot: Spot) {
        self.move_cell(id, spot, usize::MAX);
    }

    fn grid(&self, id: u64) -> Option<&Grid> {
        match &self.blocks[self.index(id)?].kind {
            BlockKind::Table(grid) => Some(grid),
            _ => None,
        }
    }

    pub fn column_shares(&self, id: u64) -> Option<Vec<u32>> {
        self.grid(id).map(Grid::shares)
    }

    /// Sizes a table's columns, or makes them equal. No cell need be focused,
    /// and one that is keeps its input.
    pub fn set_column_shares(&mut self, id: u64, shares: Option<&[u32]>) {
        let Some(mut sized) = self.grid(id).cloned() else {
            return;
        };
        sized.set_shares(shares);
        if self.grid(id) == Some(&sized) {
            return;
        }
        self.record();
        if let Some(index) = self.index(id) {
            self.blocks[index].kind = BlockKind::Table(sized);
        }
    }

    /// The cells selected in the table being typed in.
    pub fn cell_area(&self) -> Option<Area> {
        let focus = self.focus?;
        let spot = focus.cell?;
        self.grid(focus.block)?
            .area(spot, self.reach.unwrap_or(spot))
    }

    pub fn table_state(&self) -> Option<TableState> {
        let area = self.cell_area()?;
        let grid = self.grid(self.focus?.block)?;
        let fill = shared(grid.cells_in(area).map(|cell| cell.fill));
        let height = shared((area.top..area.bottom).map(|row| grid.height(row)));
        let align = shared((area.left..area.right).map(|column| grid.align(column)));
        Some(TableState {
            area,
            rows: grid.rows(),
            columns: grid.columns(),
            fill,
            height,
            align,
            can_delete_row: area.bottom - area.top < grid.rows(),
            can_delete_column: area.right - area.left < grid.columns(),
            can_merge: grid.cells_in(area).count() > 1,
            can_split: grid
                .cells_in(area)
                .any(|cell| cell.rows > 1 || cell.columns > 1),
            sized: grid.is_sized(),
        })
    }

    pub fn table_action(&mut self, action: TableAction) {
        let (Some(state), Some(focus)) = (self.table_state(), self.focus) else {
            return;
        };
        let (Some(index), Some(spot)) = (self.index(focus.block), focus.cell) else {
            return;
        };
        if action == TableAction::Delete {
            self.remove_block(focus.block);
            return;
        }
        let area = state.area;
        if let Some((rows, forward)) = match action {
            TableAction::MoveRowUp => Some((true, false)),
            TableAction::MoveRowDown => Some((true, true)),
            TableAction::MoveColumnLeft => Some((false, false)),
            TableAction::MoveColumnRight => Some((false, true)),
            _ => None,
        } {
            self.move_cells(index, focus, area, rows, forward);
            return;
        }
        let refused = match action {
            TableAction::DeleteRow => !state.can_delete_row,
            TableAction::DeleteColumn => !state.can_delete_column,
            TableAction::Merge => !state.can_merge,
            TableAction::Split => !state.can_split,
            _ => false,
        };
        if refused {
            return;
        }
        self.record();
        let BlockKind::Table(grid) = &mut self.blocks[index].kind else {
            return;
        };
        // Where the caret goes when the cells themselves change.
        let next = match action {
            TableAction::InsertRow => {
                grid.insert_row(area.bottom);
                Some(spot)
            }
            TableAction::InsertColumn => {
                grid.insert_column(area.right);
                Some(spot)
            }
            // The caret's cell moves down or right with everything after the new line.
            TableAction::InsertRowAbove => {
                grid.insert_row(area.top);
                Some((spot.0 + 1, spot.1))
            }
            TableAction::InsertColumnLeft => {
                grid.insert_column(area.left);
                Some((spot.0, spot.1 + 1))
            }
            TableAction::DeleteRow => {
                grid.delete_rows(area.top, area.bottom);
                grid.at(area.top.min(grid.rows() - 1), area.left)
                    .map(|cell| cell.spot())
            }
            TableAction::DeleteColumn => {
                grid.delete_columns(area.left, area.right);
                grid.at(area.top, area.left.min(grid.columns() - 1))
                    .map(|cell| cell.spot())
            }
            TableAction::Merge => grid.merge(area),
            TableAction::Split => {
                let merged: Vec<Spot> = grid.cells_in(area).map(|cell| cell.spot()).collect();
                for each in merged {
                    grid.split(each);
                }
                Some(spot)
            }
            TableAction::Fill(fill) => {
                grid.set_fill(area, fill);
                None
            }
            TableAction::Height(height) => {
                grid.set_height(area, height);
                None
            }
            TableAction::Align(align) => {
                grid.set_align(area, align);
                None
            }
            TableAction::EvenColumns => {
                grid.set_shares(None);
                None
            }
            TableAction::Delete
            | TableAction::MoveRowUp
            | TableAction::MoveRowDown
            | TableAction::MoveColumnLeft
            | TableAction::MoveColumnRight => None,
        };
        let Some(next) = next else {
            // The menu took the keyboard, so the input is made again. The
            // selection stays, for a second choice.
            self.generation += 1;
            return;
        };
        // A merged cell holds new text; otherwise the caret's cell reads as before.
        let keeps_caret = (next == spot && action != TableAction::Merge)
            || matches!(
                action,
                TableAction::InsertRowAbove | TableAction::InsertColumnLeft
            );
        let end = self.blocks[index].field(Some(next)).len();
        let caret = if keeps_caret {
            focus.caret.min(end)
        } else {
            end
        };
        self.place_cell(focus.block, next, caret);
    }

    /// The caret moved without the text changing.
    pub fn selected(&mut self, caret: usize, anchor: usize) {
        if let Some(focus) = &mut self.focus {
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
        // Copying the note is only worth it when this starts a new step.
        let (blocks, focus) = (&self.blocks, self.focus);
        self.history.record_typing(id, now, || Snapshot {
            blocks: blocks.clone(),
            focus,
        });
        self.blocks[index].set_field(cell, text.to_string());
        self.focus = Some(Focus {
            cell,
            ..Focus::at(id, caret)
        });
        self.reach = None;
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

    fn rule_after_space(&mut self, index: usize, caret: usize) {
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

    fn rule_dashes(&mut self, index: usize) {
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

    /// Splits the pasted markdown into the blocks it spells, in place of the
    /// `length` bytes that arrived at `from`.
    fn paste(&mut self, index: usize, from: usize, inserted: &str) {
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

    /// Returns whether the key was taken; otherwise the input handles it.
    pub fn press(&mut self, press: Press, caret: usize, anchor: usize) -> bool {
        match press {
            Press::Undo => return self.undo(),
            Press::Redo => return self.redo(),
            _ => {}
        }
        if self.span.is_some() {
            return self.press_blocks(press);
        }
        let Some(index) = self.focused_index() else {
            return false;
        };
        self.selected(caret, anchor);
        match press {
            Press::DocStart { shift } => return self.jump(false, shift),
            Press::DocEnd { shift } => return self.jump(true, shift),
            _ => {}
        }
        if self.slash.is_some() && self.press_slash(press) {
            return true;
        }
        let collapsed = caret == anchor;
        if let Some(spot) = self.focus.and_then(|focus| focus.cell) {
            let length = self.blocks[index].field(Some(spot)).len();
            return self.press_cell(index, spot, press, (collapsed, caret, length));
        }
        let length = self.blocks[index].text.len();
        match press {
            Press::Enter { shift, command } => self.enter(index, shift, command),
            Press::Backspace if collapsed && caret == 0 => self.backspace_at_start(index),
            Press::Delete if collapsed && caret == length => self.delete_at_end(index),
            Press::Up => self.step(index, false),
            Press::Down => self.step(index, true),
            Press::Tab { shift } => self.tab(index, shift),
            Press::MoveUp => self.shift_block(self.blocks[index].id, false),
            Press::MoveDown => self.shift_block(self.blocks[index].id, true),
            Press::Mark(mark) => self.mark(index, mark),
            Press::Escape => {
                self.blur();
                true
            }
            Press::Extend(Side::Up) if caret == 0 && index > 0 => {
                self.extend_blocks(false);
                true
            }
            Press::Extend(Side::Down) if caret == length && index + 1 < self.blocks.len() => {
                self.extend_blocks(true);
                true
            }
            Press::SelectAll if caret.min(anchor) == 0 && caret.max(anchor) == length => {
                self.select_all_blocks();
                true
            }
            Press::DocStart { .. }
            | Press::DocEnd { .. }
            | Press::Extend(_)
            | Press::SelectAll
            | Press::Backspace
            | Press::Delete
            | Press::Undo
            | Press::Redo => false,
        }
    }

    /// The selected cells as spreadsheet text, when more than one is selected.
    pub fn cell_range_text(&self) -> Option<String> {
        self.reach?;
        let area = self.cell_area()?;
        self.grid(self.focus?.block)
            .map(|grid| grid.area_text(area))
    }

    /// Spreadsheet text pasted into a cell fills the cells from there on.
    fn paste_cells(&mut self, index: usize, cell: Option<Spot>, text: &str) {
        let Some(spot) = cell else { return };
        let id = self.blocks[index].id;
        if let BlockKind::Table(grid) = &mut self.blocks[index].kind {
            grid.paste_text(spot, text);
        }
        let end = self.blocks[index].field(cell).len();
        self.place_cell(id, spot, end);
        self.generation += 1;
    }

    /// Empties the selected cells and keeps them selected.
    fn clear_cells(&mut self, index: usize) -> bool {
        let Some(area) = self.cell_area() else {
            return false;
        };
        self.record();
        if let BlockKind::Table(grid) = &mut self.blocks[index].kind {
            grid.clear(area);
        }
        self.selected(0, 0);
        self.generation += 1;
        true
    }

    /// Moves the selected rows or columns one place, with the caret and the
    /// selection going along. A move that cannot be made changes nothing.
    fn move_cells(&mut self, index: usize, focus: Focus, area: Area, rows: bool, forward: bool) {
        let apply = |grid: &mut Grid| {
            if rows {
                grid.move_rows(area.top, area.bottom, forward)
            } else {
                grid.move_columns(area.left, area.right, forward)
            }
        };
        let BlockKind::Table(grid) = &self.blocks[index].kind else {
            return;
        };
        if !apply(&mut grid.clone()) {
            return;
        }
        self.record();
        if let BlockKind::Table(grid) = &mut self.blocks[index].kind {
            apply(grid);
        }
        let shift = |(row, column): Spot| match (rows, forward) {
            (true, true) => (row + 1, column),
            (true, false) => (row - 1, column),
            (false, true) => (row, column + 1),
            (false, false) => (row, column - 1),
        };
        let reach = self.reach.map(shift);
        if let Some(spot) = focus.cell {
            self.place_cell(focus.block, shift(spot), focus.caret);
        }
        self.reach = reach;
        self.generation += 1;
    }

    fn press_cell(
        &mut self,
        index: usize,
        spot: Spot,
        press: Press,
        (collapsed, caret, length): (bool, usize, usize),
    ) -> bool {
        let id = self.blocks[index].id;
        let BlockKind::Table(grid) = &self.blocks[index].kind else {
            return false;
        };
        let (above, below) = (grid.above(spot), grid.below(spot));
        let (rows, next, previous) = (
            grid.rows(),
            grid.neighbour(spot, true),
            grid.neighbour(spot, false),
        );
        match press {
            Press::Extend(side) => self.extend(id, spot, side, (caret, length)),
            // The first Escape only drops the selected cells.
            Press::Escape if self.reach.is_some() => {
                self.reach = None;
                true
            }
            // A cell is one line.
            Press::Enter {
                shift: true,
                command: false,
            } => true,
            Press::Enter { command: true, .. } => {
                self.record();
                self.open_below(index, String::new());
                true
            }
            Press::Enter { .. } => {
                match below {
                    Some(below) => self.enter_cell(id, below),
                    None => self.leave_table(index),
                }
                true
            }
            Press::Tab { shift: false } => {
                match next {
                    Some(next) => self.enter_cell(id, next),
                    // Tab from the last cell carries on into a new row.
                    None => {
                        self.record();
                        if let BlockKind::Table(grid) = &mut self.blocks[index].kind {
                            grid.insert_row(rows);
                        }
                        self.enter_cell(id, (rows, 0));
                    }
                }
                true
            }
            Press::Tab { shift: true } => {
                if let Some(previous) = previous {
                    self.enter_cell(id, previous);
                }
                true
            }
            Press::Up => match above {
                Some(above) => {
                    self.enter_cell(id, above);
                    true
                }
                None => self.step(index, false),
            },
            Press::Down => {
                match below {
                    Some(below) => self.enter_cell(id, below),
                    None => self.leave_table(index),
                }
                true
            }
            Press::Backspace | Press::Delete if self.reach.is_some() => self.clear_cells(index),
            // Nothing joins across cells.
            Press::Backspace => collapsed && caret == 0,
            Press::Delete => collapsed && caret == length,
            Press::MoveUp => self.shift_block(id, false),
            Press::MoveDown => self.shift_block(id, true),
            Press::Mark(mark) => self.mark(index, mark),
            Press::Escape => {
                self.blur();
                true
            }
            Press::DocStart { .. }
            | Press::DocEnd { .. }
            | Press::SelectAll
            | Press::Undo
            | Press::Redo => false,
        }
    }

    /// On from a table's last row: to what follows it, or to a new paragraph.
    fn leave_table(&mut self, index: usize) {
        if !self.step(index, true) {
            self.record();
            self.open_below(index, String::new());
        }
    }

    fn undo(&mut self) -> bool {
        let current = self.snapshot();
        if let Some(previous) = self.history.undo(current) {
            self.restore(previous);
        }
        // Taken either way: the input's own undo knows only part of the note.
        true
    }

    fn redo(&mut self) -> bool {
        let current = self.snapshot();
        if let Some(next) = self.history.redo(current) {
            self.restore(next);
        }
        true
    }

    /// A paragraph after `index`, in the same quote, with the caret in it.
    fn open_below(&mut self, index: usize, text: String) {
        let id = self.ids.next();
        let mut next = Block::new(id, BlockKind::Paragraph, text);
        next.quotes = self.blocks[index].quotes.clone();
        let at = self.group_end(index);
        self.blocks.insert(at, next);
        self.move_focus(id, 0);
    }

    fn enter(&mut self, index: usize, shift: bool, command: bool) -> bool {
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
    fn lift(&mut self, index: usize) -> bool {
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
    fn split_quote_after(&mut self, index: usize) {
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

    fn backspace_at_start(&mut self, index: usize) -> bool {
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

    fn delete_at_end(&mut self, index: usize) -> bool {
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
    fn step(&mut self, index: usize, down: bool) -> bool {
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

    fn jump(&mut self, down: bool, shift: bool) -> bool {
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
                .map(|(anchor, _)| anchor)
                .or(self.focus.map(|focus| focus.block));
            let (Some(anchor), Some(end)) = (anchor, end.map(|block| block.id)) else {
                return false;
            };
            // Within the end block already, the input selects its own text.
            if self.span.is_none() && anchor == end {
                return false;
            }
            self.span = Some((anchor, end));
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
    fn group_end(&self, index: usize) -> usize {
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

    fn indent(&mut self, index: usize, deeper: bool) -> bool {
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

    fn join_neighbour_list(&mut self, index: usize) {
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

    fn tab(&mut self, index: usize, shift: bool) -> bool {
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

    fn mark(&mut self, index: usize, mark: Mark) -> bool {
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

    fn set_link_labelled(&mut self, focus: Focus, href: &str, fallback: &str) {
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

    /// Puts quotes and list depths back in order after blocks have moved.
    fn normalise(&mut self) {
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
    fn move_group(&mut self, from: usize, to: usize) -> bool {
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
    fn shift_block(&mut self, id: u64, down: bool) -> bool {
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

    /// For a drag: moves block `id` to where block `target` is, on the far side
    /// of it from where it started.
    pub fn drag_to(&mut self, id: u64, target: u64) {
        let (Some(from), Some(to)) = (self.index(id), self.index(target)) else {
            return;
        };
        let to = if to > from { to + 1 } else { to };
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
    fn insert_standalone(&mut self, index: usize, kind: BlockKind) -> u64 {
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

    fn follow_slash(&mut self, id: u64, opened: bool, caret: usize) {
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

    fn press_slash(&mut self, press: Press) -> bool {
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

fn takes_caret(block: &Block) -> bool {
    block.kind.is_text() || matches!(block.kind, BlockKind::Table(_))
}

/// What a keystroke or paste added: where it starts, and the text. The caret
/// says which of several equal places it was.
fn inserted_text<'a>(old: &str, new: &'a str, caret: usize) -> (usize, &'a str) {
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

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
