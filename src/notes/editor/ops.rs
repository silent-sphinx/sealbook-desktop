//! What each keystroke and command does to the note being edited.

pub mod blocks;
mod cells;
mod inline;
mod keys;
mod paste;
mod slash;
mod typing;
use std::time::Instant;

use sealbook_core::markdown::{self, Align, TableFill};

use super::doc::{self, Block, BlockKind, Ids, Item};
use super::history::History;
use super::marks::{self, boundary, Mark};
use super::rules::{self, Command, Entry, Shape};
use super::table::{Area, Grid, Spot};
use slash::takes_caret;

pub mod find;
pub mod selection;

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
    /// Moves the end of a selection one word.
    ExtendWord {
        forward: bool,
    },
    /// The plain arrows, which end a selection across blocks.
    Left,
    Right,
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
    span: Option<selection::Span>,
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
    /// The selection before the caret last moved. A paste reports its new caret
    /// before its text, so this is what it replaced.
    selection_before: (usize, usize),
    /// Set while pasted text is to be taken as it reads, not as markdown.
    plain: bool,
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
    /// A selection across blocks.
    span: Option<selection::Span>,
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
            span: self.span,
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
        self.span = snapshot.span;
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
            | Press::ExtendWord { .. }
            | Press::Left
            | Press::Right
            | Press::SelectAll
            | Press::Backspace
            | Press::Delete
            | Press::Undo
            | Press::Redo => false,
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
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
