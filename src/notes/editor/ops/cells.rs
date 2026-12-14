//! Table cells: focus, selection, and the actions on rows and columns.

use super::*;

impl NoteEditor {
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

    pub(super) fn extend(
        &mut self,
        id: u64,
        spot: Spot,
        side: Side,
        (caret, length): (usize, usize),
    ) -> bool {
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

    pub(super) fn move_cell(&mut self, id: u64, spot: Spot, caret: usize) {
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
    pub(super) fn enter_cell(&mut self, id: u64, spot: Spot) {
        self.move_cell(id, spot, usize::MAX);
    }

    pub(super) fn grid(&self, id: u64) -> Option<&Grid> {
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

    /// The selected cells as spreadsheet text, when more than one is selected.
    pub fn cell_range_text(&self) -> Option<String> {
        self.reach?;
        let area = self.cell_area()?;
        self.grid(self.focus?.block)
            .map(|grid| grid.area_text(area))
    }

    /// Spreadsheet text pasted into a cell fills the cells from there on.
    pub(super) fn paste_cells(&mut self, index: usize, cell: Option<Spot>, text: &str) {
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
    pub(super) fn clear_cells(&mut self, index: usize) -> bool {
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
    pub(super) fn move_cells(
        &mut self,
        index: usize,
        focus: Focus,
        area: Area,
        rows: bool,
        forward: bool,
    ) {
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

    pub(super) fn press_cell(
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
            | Press::ExtendWord { .. }
            | Press::Left
            | Press::Right
            | Press::Undo
            | Press::Redo => false,
        }
    }

    /// On from a table's last row: to what follows it, or to a new paragraph.
    pub(super) fn leave_table(&mut self, index: usize) {
        if !self.step(index, true) {
            self.record();
            self.open_below(index, String::new());
        }
    }
}
