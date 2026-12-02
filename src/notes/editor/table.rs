//! A table as a grid in which every position belongs to exactly one cell, so
//! that rows and columns can be added, removed and merged. Core's table keeps
//! cells as the markdown spells them, placeholders included; this converts both
//! ways.

use std::collections::{HashMap, HashSet};

use sealbook_core::markdown::{Align, Inline, Table, TableCell, TableFill, TableLayout};

use super::doc;

/// The row heights the web's toolbar offers, after "Automatic".
pub const ROW_HEIGHTS: [u32; 4] = [32, 48, 72, 104];

/// The tallest row core keeps.
const MAX_HEIGHT: u32 = 2000;

/// The narrowest a column is drawn, where there is room for every one to be.
const COMFORTABLE_COLUMN: f32 = 64.0;

/// Pixel widths for columns with these shares, 0 standing for none. The web and
/// Android size columns by the same rule, but they let a table with many columns
/// scroll sideways, where here the columns go on narrowing to stay in view.
pub fn fit_columns(shares: &[u32], room: f32) -> Vec<f32> {
    let count = shares.len().max(1) as f32;
    let minimum = COMFORTABLE_COLUMN.min(room / count);
    if count * minimum >= room {
        return vec![minimum.max(0.0); shares.len()];
    }
    let listed: Vec<u32> = shares.iter().copied().filter(|share| *share > 0).collect();
    let average = match listed.len() {
        0 => 1.0,
        some => listed.iter().sum::<u32>() as f32 / some as f32,
    };
    let weights: Vec<f32> = shares
        .iter()
        .map(|share| if *share > 0 { *share as f32 } else { average })
        .collect();
    // Columns too narrow at their share are held at the minimum, and the rest
    // share what is left.
    let mut held = vec![false; shares.len()];
    loop {
        let spare = room - held.iter().filter(|held| **held).count() as f32 * minimum;
        let total: f32 = (0..shares.len())
            .filter(|i| !held[*i])
            .map(|i| weights[i])
            .sum();
        let widths: Vec<f32> = (0..shares.len())
            .map(|i| match held[i] {
                true => minimum,
                false => spare * weights[i] / total,
            })
            .collect();
        let narrow: Vec<usize> = (0..shares.len())
            .filter(|i| !held[*i] && widths[*i] < minimum)
            .collect();
        if narrow.is_empty() {
            return widths;
        }
        for i in narrow {
            held[i] = true;
        }
    }
}

/// Moves the line before column `line` by `by` pixels, which only its two
/// neighbours feel. A line at either edge of the table does not move.
pub fn move_line(widths: &mut [f32], line: usize, by: f32) {
    if line == 0 || line >= widths.len() {
        return;
    }
    let room: f32 = widths.iter().sum();
    let minimum = COMFORTABLE_COLUMN.min(room / widths.len() as f32);
    let pair = widths[line - 1] + widths[line];
    let left = (widths[line - 1] + by).min(pair - minimum).max(minimum);
    widths[line - 1] = left;
    widths[line] = pair - left;
}

/// Shares in thousandths for columns drawn at these widths.
pub fn shares_of(widths: &[f32]) -> Vec<u32> {
    let room: f32 = widths.iter().sum();
    widths
        .iter()
        .map(|width| ((width / room * 1000.0).round() as u32).clamp(1, 1000))
        .collect()
}

/// A cell's top left corner, as (row, column). The header is row 0.
pub type Spot = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub row: usize,
    pub column: usize,
    pub rows: usize,
    pub columns: usize,
    /// Inline markdown.
    pub text: String,
    pub fill: Option<TableFill>,
    /// As for a block: the loaded tree stands while the text is untouched.
    loaded: Option<(String, Vec<Inline>)>,
}

impl Cell {
    fn empty(row: usize, column: usize) -> Self {
        Self {
            row,
            column,
            rows: 1,
            columns: 1,
            text: String::new(),
            fill: None,
            loaded: None,
        }
    }

    pub fn spot(&self) -> Spot {
        (self.row, self.column)
    }

    pub fn inline(&self) -> Vec<Inline> {
        match &self.loaded {
            Some((text, tree)) if *text == self.text => tree.clone(),
            _ => doc::parse_source(&self.text),
        }
    }

    fn covers(&self, row: usize, column: usize) -> bool {
        (self.row..self.row + self.rows).contains(&row)
            && (self.column..self.column + self.columns).contains(&column)
    }
}

/// Rows `top..bottom` by columns `left..right`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub top: usize,
    pub left: usize,
    pub bottom: usize,
    pub right: usize,
}

impl Area {
    pub fn holds(&self, cell: &Cell) -> bool {
        cell.row >= self.top
            && cell.row < self.bottom
            && cell.column >= self.left
            && cell.column < self.right
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    /// One entry per column.
    align: Vec<Option<Align>>,
    /// One entry per column: its share of the table's width, if it has one.
    widths: Vec<Option<u32>>,
    /// One entry per row.
    heights: Vec<Option<u32>>,
    /// In reading order.
    cells: Vec<Cell>,
    /// The table as loaded, and the grid it made. An untouched table is
    /// written from this, as even a span the grid had to trim stays as it was.
    loaded: Option<Box<(Table, Grid)>>,
}

impl Grid {
    pub fn new(columns: usize, rows: usize) -> Self {
        let (columns, rows) = (columns.max(1), rows.max(1));
        Self {
            loaded: None,
            align: vec![None; columns],
            widths: vec![None; columns],
            heights: vec![None; rows],
            cells: (0..rows)
                .flat_map(|row| (0..columns).map(move |column| Cell::empty(row, column)))
                .collect(),
        }
    }

    pub fn from_table(table: &Table) -> Self {
        let spelled: Vec<&[TableCell]> = std::iter::once(table.header.as_slice())
            .chain(table.rows.iter().map(Vec::as_slice))
            .collect();
        let rows = spelled.len();
        let columns = table.align.len().max(1);

        // A position a rowspan reaches is spelled as a placeholder, which is no
        // cell. This follows core's serialiser, so an untouched table is
        // written back as it would have been.
        let mut placeholders = HashSet::new();
        let mut kept = Vec::new();
        for (row, cells) in spelled.iter().enumerate() {
            let mut column = 0;
            let mut real = Vec::new();
            for cell in *cells {
                let at = (row as u32, column as u32);
                let rowspan = table.layout.rowspans.get(&at).map_or(1, |n| *n as usize);
                let span = cell.span.max(1) as usize;
                if !placeholders.contains(&(row, column)) {
                    real.push((cell, column, rowspan));
                }
                for below in 1..rowspan.min(rows) {
                    for across in 0..span {
                        placeholders.insert((row + below, column + across));
                    }
                }
                column += span;
            }
            kept.push(real);
        }

        let mut taken: HashMap<Spot, ()> = HashMap::new();
        let mut out = Vec::new();
        for (row, cells) in kept.into_iter().enumerate() {
            let mut column = 0;
            for (cell, spelled_column, rowspan) in cells {
                while taken.contains_key(&(row, column)) {
                    column += 1;
                }
                if column >= columns {
                    break;
                }
                let span = cell.span.max(1) as usize;
                let width = (column..columns.min(column + span))
                    .take_while(|each| !taken.contains_key(&(row, *each)))
                    .count();
                let height = (row..rows.min(row + rowspan.max(1)))
                    .take_while(|r| (column..column + width).all(|c| !taken.contains_key(&(*r, c))))
                    .count();
                for r in row..row + height {
                    for c in column..column + width {
                        taken.insert((r, c), ());
                    }
                }
                let text = doc::to_source(&cell.children);
                out.push(Cell {
                    row,
                    column,
                    rows: height,
                    columns: width,
                    loaded: Some((text.clone(), cell.children.clone())),
                    text,
                    fill: table
                        .layout
                        .fills
                        .get(&(row as u32, spelled_column as u32))
                        .copied(),
                });
                column += span;
            }
        }

        let mut grid = Self {
            align: (0..columns)
                .map(|column| table.align.get(column).copied().flatten())
                .collect(),
            widths: (0..columns)
                .map(|column| table.layout.widths.get(&(column as u32)).copied())
                .collect(),
            heights: (0..rows)
                .map(|row| table.layout.heights.get(&(row as u32)).copied())
                .collect(),
            cells: out,
            loaded: None,
        };
        grid.fill_gaps();
        let as_loaded = grid.clone();
        grid.loaded = Some(Box::new((table.clone(), as_loaded)));
        grid
    }

    pub fn to_table(&self) -> Table {
        if let Some(loaded) = &self.loaded {
            let (table, was) = &**loaded;
            let before = (&was.align, &was.widths, &was.heights, &was.cells);
            if before == (&self.align, &self.widths, &self.heights, &self.cells) {
                return table.clone();
            }
        }
        self.spell()
    }

    fn spell(&self) -> Table {
        let mut rows: Vec<Vec<TableCell>> = Vec::with_capacity(self.rows());
        for row in 0..self.rows() {
            let mut spelled = Vec::new();
            let mut column = 0;
            while column < self.columns() {
                match self.cells.iter().find(|cell| cell.spot() == (row, column)) {
                    Some(cell) => {
                        spelled.push(TableCell {
                            children: cell.inline(),
                            raw: cell.text.clone(),
                            span: cell.columns as u32,
                        });
                        column += cell.columns;
                    }
                    None => {
                        spelled.push(TableCell {
                            children: Vec::new(),
                            raw: String::new(),
                            span: 1,
                        });
                        column += 1;
                    }
                }
            }
            rows.push(spelled);
        }

        let mut layout = TableLayout::default();
        for (column, width) in self.widths.iter().enumerate() {
            if let Some(width) = width {
                layout.widths.insert(column as u32, *width);
            }
        }
        for (row, height) in self.heights.iter().enumerate() {
            if let Some(height) = height {
                layout.heights.insert(row as u32, *height);
            }
        }
        for cell in &self.cells {
            let at = (cell.row as u32, cell.column as u32);
            if let Some(fill) = cell.fill {
                layout.fills.insert(at, fill);
            }
            if cell.rows > 1 {
                layout.rowspans.insert(at, cell.rows as u32);
            }
        }
        let header = rows.remove(0);
        Table {
            align: self.align.clone(),
            header,
            rows,
            layout,
        }
    }

    pub fn rows(&self) -> usize {
        self.heights.len()
    }

    pub fn columns(&self) -> usize {
        self.align.len()
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    pub fn align(&self, column: usize) -> Option<Align> {
        self.align.get(column).copied().flatten()
    }

    pub fn height(&self, row: usize) -> Option<u32> {
        self.heights.get(row).copied().flatten()
    }

    /// Each column's share of the width, 0 for one without.
    pub fn shares(&self) -> Vec<u32> {
        self.widths.iter().map(|width| width.unwrap_or(0)).collect()
    }

    pub fn is_sized(&self) -> bool {
        self.widths.iter().any(Option::is_some)
    }

    /// One share per column, or `None` to make them equal.
    pub fn set_shares(&mut self, shares: Option<&[u32]>) {
        for (column, width) in self.widths.iter_mut().enumerate() {
            *width = shares.and_then(|shares| shares.get(column).copied());
        }
    }

    /// The cell covering a position.
    pub fn at(&self, row: usize, column: usize) -> Option<&Cell> {
        self.cells.iter().find(|cell| cell.covers(row, column))
    }

    pub fn cell(&self, spot: Spot) -> Option<&Cell> {
        self.cells.iter().find(|cell| cell.spot() == spot)
    }

    pub fn cell_mut(&mut self, spot: Spot) -> Option<&mut Cell> {
        self.cells.iter_mut().find(|cell| cell.spot() == spot)
    }

    pub fn first(&self) -> Spot {
        (0, 0)
    }

    /// The first cell of the last row that has one.
    pub fn last_row_start(&self) -> Spot {
        self.at(self.rows() - 1, 0).map_or((0, 0), Cell::spot)
    }

    pub fn last(&self) -> Spot {
        self.cells.last().map_or((0, 0), Cell::spot)
    }

    /// The cell after, or before, `spot` in reading order.
    pub fn neighbour(&self, spot: Spot, forward: bool) -> Option<Spot> {
        let at = self.cells.iter().position(|cell| cell.spot() == spot)?;
        let next = if forward {
            at.checked_add(1)
        } else {
            at.checked_sub(1)
        }?;
        self.cells.get(next).map(Cell::spot)
    }

    pub fn below(&self, spot: Spot) -> Option<Spot> {
        let cell = self.cell(spot)?;
        self.at(cell.row + cell.rows, spot.1).map(Cell::spot)
    }

    pub fn above(&self, spot: Spot) -> Option<Spot> {
        let row = spot.0.checked_sub(1)?;
        self.at(row, spot.1).map(Cell::spot)
    }

    /// The smallest rectangle holding both cells that cuts no cell in two.
    pub fn area(&self, a: Spot, b: Spot) -> Option<Area> {
        let (a, b) = (self.cell(a)?, self.cell(b)?);
        let mut area = Area {
            top: a.row.min(b.row),
            left: a.column.min(b.column),
            bottom: (a.row + a.rows).max(b.row + b.rows),
            right: (a.column + a.columns).max(b.column + b.columns),
        };
        loop {
            let before = area;
            for cell in &self.cells {
                let touches = cell.row < before.bottom
                    && cell.row + cell.rows > before.top
                    && cell.column < before.right
                    && cell.column + cell.columns > before.left;
                if touches {
                    area.top = area.top.min(cell.row);
                    area.left = area.left.min(cell.column);
                    area.bottom = area.bottom.max(cell.row + cell.rows);
                    area.right = area.right.max(cell.column + cell.columns);
                }
            }
            if area == before {
                return Some(area);
            }
        }
    }

    pub fn cells_in(&self, area: Area) -> impl Iterator<Item = &Cell> {
        self.cells.iter().filter(move |cell| area.holds(cell))
    }

    fn sort(&mut self) {
        self.cells.sort_by_key(Cell::spot);
    }

    fn fill_gaps(&mut self) {
        for row in 0..self.rows() {
            for column in 0..self.columns() {
                if self.at(row, column).is_none() {
                    self.cells.push(Cell::empty(row, column));
                }
            }
        }
        self.sort();
    }

    /// A new row before row `at`. A cell reaching across the line grows into it.
    pub fn insert_row(&mut self, at: usize) {
        let at = at.min(self.rows());
        for cell in &mut self.cells {
            if cell.row >= at {
                cell.row += 1;
            } else if cell.row + cell.rows > at {
                cell.rows += 1;
            }
        }
        self.heights.insert(at, None);
        self.fill_gaps();
    }

    pub fn insert_column(&mut self, at: usize) {
        let at = at.min(self.columns());
        for cell in &mut self.cells {
            if cell.column >= at {
                cell.column += 1;
            } else if cell.column + cell.columns > at {
                cell.columns += 1;
            }
        }
        self.align.insert(at, None);
        self.widths.insert(at, None);
        self.fill_gaps();
    }

    /// Removes rows `top..bottom`. Refused if that would be all of them.
    pub fn delete_rows(&mut self, top: usize, bottom: usize) -> bool {
        let bottom = bottom.min(self.rows());
        if top >= bottom || bottom - top == self.rows() {
            return false;
        }
        self.cells.retain_mut(|cell| {
            let (start, length) = shrink(cell.row, cell.rows, top, bottom);
            (cell.row, cell.rows) = (start, length);
            length > 0
        });
        self.heights.drain(top..bottom);
        self.sort();
        true
    }

    /// Moves rows `top..bottom` one place, swapping them with the row beside
    /// them. Refused at the edge, or where a merged cell would be torn apart.
    pub fn move_rows(&mut self, top: usize, bottom: usize, down: bool) -> bool {
        let Some(order) = swapped(self.rows(), top, bottom, down) else {
            return false;
        };
        let spans = |cell: &Cell| (cell.row, cell.rows);
        let Some(moved) = remapped(&self.cells, &order, spans) else {
            return false;
        };
        for (cell, row) in self.cells.iter_mut().zip(moved) {
            cell.row = row;
        }
        reorder(&mut self.heights, &order);
        self.sort();
        true
    }

    pub fn move_columns(&mut self, left: usize, right: usize, forward: bool) -> bool {
        let Some(order) = swapped(self.columns(), left, right, forward) else {
            return false;
        };
        let spans = |cell: &Cell| (cell.column, cell.columns);
        let Some(moved) = remapped(&self.cells, &order, spans) else {
            return false;
        };
        for (cell, column) in self.cells.iter_mut().zip(moved) {
            cell.column = column;
        }
        reorder(&mut self.align, &order);
        reorder(&mut self.widths, &order);
        self.sort();
        true
    }

    pub fn delete_columns(&mut self, left: usize, right: usize) -> bool {
        let right = right.min(self.columns());
        if left >= right || right - left == self.columns() {
            return false;
        }
        self.cells.retain_mut(|cell| {
            let (start, length) = shrink(cell.column, cell.columns, left, right);
            (cell.column, cell.columns) = (start, length);
            length > 0
        });
        self.align.drain(left..right);
        self.widths.drain(left..right);
        self.sort();
        true
    }

    /// Makes the cells of `area` one, keeping all their text. Returns it.
    pub fn merge(&mut self, area: Area) -> Option<Spot> {
        if self.cells_in(area).count() < 2 {
            return None;
        }
        let text: Vec<&str> = self
            .cells_in(area)
            .map(|cell| cell.text.trim())
            .filter(|text| !text.is_empty())
            .collect();
        let text = text.join(" ");
        let fill = self.at(area.top, area.left)?.fill;
        self.cells.retain(|cell| !area.holds(cell));
        self.cells.push(Cell {
            row: area.top,
            column: area.left,
            rows: area.bottom - area.top,
            columns: area.right - area.left,
            text,
            fill,
            loaded: None,
        });
        self.sort();
        Some((area.top, area.left))
    }

    /// Breaks a merged cell into single ones, the first keeping the text.
    pub fn split(&mut self, spot: Spot) -> bool {
        let Some(cell) = self.cell_mut(spot) else {
            return false;
        };
        if cell.rows == 1 && cell.columns == 1 {
            return false;
        }
        let (rows, columns, fill) = (cell.rows, cell.columns, cell.fill);
        (cell.rows, cell.columns) = (1, 1);
        for row in spot.0..spot.0 + rows {
            for column in spot.1..spot.1 + columns {
                if (row, column) != spot {
                    let mut each = Cell::empty(row, column);
                    each.fill = fill;
                    self.cells.push(each);
                }
            }
        }
        self.sort();
        true
    }

    pub fn set_fill(&mut self, area: Area, fill: Option<TableFill>) {
        for cell in &mut self.cells {
            if area.holds(cell) {
                cell.fill = fill;
            }
        }
    }

    /// The area as tab and newline separated text, as a spreadsheet copies it.
    /// A merged cell gives its text once and empty cells for the rest.
    pub fn area_text(&self, area: Area) -> String {
        (area.top..area.bottom)
            .map(|row| {
                (area.left..area.right)
                    .map(|column| match self.at(row, column) {
                        Some(cell) if cell.spot() == (row, column) => cell.text.as_str(),
                        _ => "",
                    })
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Writes tab and newline separated values from `from`, adding rows to fit
    /// and dropping what falls past the last column.
    pub fn paste_text(&mut self, from: Spot, text: &str) {
        let lines: Vec<&str> = text.trim_end_matches(['\r', '\n']).lines().collect();
        while from.0 + lines.len() > self.rows() {
            self.insert_row(self.rows());
        }
        for (row, line) in lines.iter().enumerate() {
            for (column, value) in line.split('\t').enumerate() {
                let Some(cell) = self.at(from.0 + row, from.1 + column) else {
                    continue;
                };
                let spot = cell.spot();
                if let Some(cell) = self.cell_mut(spot) {
                    cell.text = value.trim().replace('\n', " ");
                }
            }
        }
    }

    /// Empties the text of every cell in the area.
    pub fn clear(&mut self, area: Area) {
        for cell in &mut self.cells {
            if area.holds(cell) {
                cell.text.clear();
            }
        }
    }

    pub fn set_height(&mut self, area: Area, height: Option<u32>) {
        let height = height.map(|height| height.clamp(1, MAX_HEIGHT));
        for row in area.top..area.bottom.min(self.rows()) {
            self.heights[row] = height;
        }
    }

    /// Aligns whole columns, as the markdown can say no more than that. A merged
    /// header cell has one alignment, so its columns are set together.
    pub fn set_align(&mut self, area: Area, align: Option<Align>) {
        let (mut left, mut right) = (area.left, area.right);
        for cell in self.cells.iter().filter(|cell| cell.row == 0) {
            if cell.column < area.right && cell.column + cell.columns > area.left {
                left = left.min(cell.column);
                right = right.max(cell.column + cell.columns);
            }
        }
        for column in left..right.min(self.columns()) {
            self.align[column] = align;
        }
    }
}

/// What is left of the span `start..start + length` once `from..to` is removed.
fn shrink(start: usize, length: usize, from: usize, to: usize) -> (usize, usize) {
    let end = start + length;
    let removed = end.min(to).saturating_sub(start.max(from));
    let start = if start >= to {
        start - (to - from)
    } else {
        start.min(from)
    };
    (start, length - removed)
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;

/// Where each line goes when `start..end` swaps places with the line after it
/// (or before it, when not `forward`).
fn swapped(length: usize, start: usize, end: usize, forward: bool) -> Option<Vec<usize>> {
    if start >= end || end > length || (forward && end == length) || (!forward && start == 0) {
        return None;
    }
    let mut order: Vec<usize> = (0..length).collect();
    if forward {
        order[end] = start;
        order[start..end].iter_mut().for_each(|at| *at += 1);
    } else {
        order[start - 1] = end - 1;
        order[start..end].iter_mut().for_each(|at| *at -= 1);
    }
    Some(order)
}

/// Each cell's new start along an axis, or `None` if its span would be split.
fn remapped(
    cells: &[Cell],
    order: &[usize],
    span: impl Fn(&Cell) -> (usize, usize),
) -> Option<Vec<usize>> {
    cells
        .iter()
        .map(|cell| {
            let (start, length) = span(cell);
            let new = *order.get(start)?;
            (0..length)
                .all(|step| order.get(start + step) == Some(&(new + step)))
                .then_some(new)
        })
        .collect()
}

/// Moves each entry to the place `order` gives it.
fn reorder<T: Clone>(items: &mut [T], order: &[usize]) {
    let before = items.to_vec();
    for (old, new) in order.iter().enumerate() {
        if let Some(item) = before.get(old) {
            items[*new] = item.clone();
        }
    }
}
