//! Puts a notes [`Snapshot`] and the open note on the screen.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use sealbook_core::markdown::{Align, TableFill, TABLE_FILLS};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, StyledText, VecModel};

use super::editor::doc::{Block, BlockKind};
use super::editor::highlight;
use super::editor::ops::NoteEditor;
use super::editor::table::{fit_columns, move_line, ROW_HEIGHTS};
use super::model::{NotebookData, Snapshot};
use super::render::{self, Cell, DisplayBlock, Kind};
use crate::app::keyed_model::{sync_rows, KeyedModel};
use crate::display::Rgb;
use crate::{
    AppWindow, NoteBlock, NoteBlockKind, NoteCell, NoteCommand, NoteHeading, NoteRow, NotebookItem,
    NotesBridge, TrashRow,
};

/// A note photo as far as it has loaded.
#[derive(Clone, Default)]
pub struct Photo {
    /// The picture shrunk to [`photo_pixels`], or the small preview the note
    /// carries until it arrives.
    pub image: Option<Image>,
    /// How wide the whole picture is, once it has arrived.
    pub natural: Option<u32>,
    pub failed: bool,
    /// The width it was dragged to on any device.
    pub width: Option<u32>,
}

/// About as wide as a note is drawn on a high-density screen.
pub const PHOTO_WIDTH: u32 = 2_560;

/// How many pixels to keep of each photo in a note that shows `count`, so that
/// all of them together take about 256 MB at most.
pub fn photo_pixels(count: usize) -> u64 {
    const EACH: u64 = 8_000_000;
    const TOGETHER: u64 = 64_000_000;
    EACH.min(TOGETHER / count.max(1) as u64)
}

pub struct NotesViewModels {
    rows: KeyedModel<NoteRow, SharedString>,
    notebooks: KeyedModel<NotebookItem, SharedString>,
    archived: KeyedModel<NotebookItem, SharedString>,
    cards: KeyedModel<NotebookItem, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
    blocks: KeyedModel<NoteBlock, (i32, i32, i32)>,
    /// Highlighted code, for the blocks that have to be drawn again.
    painted: RefCell<HashMap<(String, String, bool), String>>,
    /// Each of the editor's blocks as last drawn, by block id. Every keystroke
    /// redraws the note, and only the block typed in has changed.
    drawn_blocks: RefCell<HashMap<u64, Drawn>>,
    /// Blocks holding a match of the find bar's text.
    found: RefCell<HashSet<u64>>,
    outline: std::rc::Rc<VecModel<NoteHeading>>,
    /// Each table's cells, by block id. A table keeps its model so that typing
    /// updates the cell's row and the input in it survives.
    tables: RefCell<HashMap<i32, std::rc::Rc<VecModel<NoteCell>>>>,
    /// Each editable table's row and column grips, by block id.
    grips: RefCell<HashMap<i32, [std::rc::Rc<VecModel<i32>>; 2]>>,
    /// Each table's column shares, by block id, kept so an unchanged row stays
    /// unchanged.
    shares: RefCell<HashMap<i32, std::rc::Rc<VecModel<i32>>>>,
    /// The generation of the input in each table being typed in, by block id.
    inputs: RefCell<HashMap<i32, std::rc::Rc<VecModel<i32>>>>,
    commands: std::rc::Rc<VecModel<NoteCommand>>,
}

/// The most pieces of highlighted code kept at once.
const PAINTED_LIMIT: usize = 64;

/// A block's rows before what depends on the focus, the selection and photos.
struct Drawn {
    source: Block,
    marker: String,
    dark: bool,
    pieces: Vec<Piece>,
}

struct Piece {
    shape: DisplayBlock,
    text: StyledText,
    cells: Vec<NoteCell>,
}

/// `NoteBlock::edge`: the selection starts in this row, ends in it, or both.
pub const STARTS: i32 = 1;
pub const ENDS: i32 = 2;

const PLACEHOLDER: &str = "Write something. Press / for blocks, or type markdown.";

/// An editing row is a new row each generation, which gives it a fresh input.
/// A table's row stays, as a menu or a drag across its cells has to outlive the
/// caret moving; the cell being typed in has its input remade by itself.
fn row_key(row: &NoteBlock) -> (i32, i32, i32) {
    let remade = row.editing && row.kind != NoteBlockKind::Table;
    let input = if remade { row.generation + 1 } else { 0 };
    (row.id, row.piece, input)
}

/// A `#rrggbb` tone as a colour.
pub fn colour(hex: &str) -> Color {
    Rgb::parse_hex(hex)
        .map(|Rgb(r, g, b)| Color::from_rgb_u8(r, g, b))
        .unwrap_or_default()
}

/// The row of a list headed by "none" that `value` is on, or -1 for no row.
fn menu_row<T: PartialEq>(value: Option<Option<T>>, listed: &[T]) -> i32 {
    match value {
        Some(None) => 0,
        Some(Some(value)) => listed
            .iter()
            .position(|each| *each == value)
            .map_or(-1, |at| at as i32 + 1),
        None => -1,
    }
}

/// A cell fill, faint enough that the text stays readable in either theme.
fn fill_colour(fill: TableFill) -> Color {
    let (r, g, b) = match fill {
        TableFill::Grey => (0x8f, 0x8f, 0x8f),
        TableFill::Red => (0xd2, 0x7a, 0x7a),
        TableFill::Amber => (0xe0, 0xaf, 0x68),
        TableFill::Green => (0x8f, 0xbf, 0x73),
        TableFill::Blue => (0x7a, 0xa2, 0xf7),
        TableFill::Purple => (0xbb, 0x9a, 0xf7),
    };
    Color::from_argb_u8(0x38, r, g, b)
}

fn styled(markup: &str) -> StyledText {
    StyledText::from_markdown(markup).unwrap_or_else(|error| {
        // Showing the markup beats showing nothing.
        eprintln!("note markup: {error}");
        StyledText::from_plain_text(markup)
    })
}

fn cell(cell: &Cell) -> NoteCell {
    NoteCell {
        // An empty cell still needs a line's height, to be seen and clicked.
        text: styled(if cell.markup.is_empty() {
            "&#32;"
        } else {
            &cell.markup
        }),
        row: cell.row as i32,
        column: cell.column as i32,
        rowspan: cell.rows as i32,
        colspan: cell.columns as i32,
        align: match cell.align {
            Some(Align::Center) => 1,
            Some(Align::Right) => 2,
            _ => 0,
        },
        filled: cell.fill.is_some(),
        fill: cell.fill.map(fill_colour).unwrap_or_default(),
        height: cell.height.unwrap_or(0) as f32,
        ..Default::default()
    }
}

/// Marks the cells the editor has selected, and loads the one being typed in.
fn edit_cells(
    cells: &mut [NoteCell],
    editor: &NoteEditor,
    source: &crate::notes::editor::doc::Block,
) {
    let (Some(focus), BlockKind::Table(grid)) = (editor.focus(), &source.kind) else {
        return;
    };
    let Some(typing) = focus.cell.filter(|_| focus.block == source.id) else {
        return;
    };
    let area = editor.cell_area();
    let several = area.is_some_and(|area| grid.cells_in(area).count() > 1);
    for (cell, each) in cells.iter_mut().zip(grid.cells()) {
        cell.selected = several && area.is_some_and(|area| area.holds(each));
        if each.spot() == typing {
            cell.editing = true;
            cell.source = each.text.as_str().into();
            cell.caret = focus.caret as i32;
            cell.anchor = focus.anchor as i32;
        }
    }
}

fn block(block: &DisplayBlock, photos: &HashMap<String, Photo>, text: StyledText) -> NoteBlock {
    let photo = photos.get(&block.photo_id);
    let image = photo.and_then(|photo| photo.image.clone());
    let natural = photo
        .and_then(|photo| photo.natural)
        .or_else(|| image.as_ref().map(|image| image.size().width));
    NoteBlock {
        kind: match block.kind {
            Kind::Text => NoteBlockKind::Text,
            Kind::Heading => NoteBlockKind::Heading,
            Kind::Item => NoteBlockKind::Item,
            Kind::Code => NoteBlockKind::Code,
            Kind::Rule => NoteBlockKind::Rule,
            Kind::Photo => NoteBlockKind::Photo,
            Kind::Table => NoteBlockKind::Table,
        },
        level: i32::from(block.level),
        indent: i32::from(block.indent),
        quote: i32::from(block.quote),
        marker: block.marker.as_str().into(),
        task: block.task,
        checked: block.checked,
        text,
        has_photo: image.is_some(),
        photo: image.unwrap_or_default(),
        // A photo the note holds no entry for can never load.
        photo_failed: photo.is_none_or(|photo| photo.failed),
        photo_width: photo.and_then(|photo| photo.width).unwrap_or(0) as f32,
        photo_natural: natural.unwrap_or(0) as f32,
        photo_id: block.photo_id.as_str().into(),
        alt: block.alt.as_str().into(),
        columns: block.columns as i32,
        ..Default::default()
    }
}

fn notebook(data: &NotebookData) -> NotebookItem {
    NotebookItem {
        id: data.id.as_str().into(),
        name: data.name.as_str().into(),
        count: data.count,
        depth: data.depth,
        tone: colour(&data.tone),
        hidden_from_all: data.hidden,
        has_children: data.has_children,
        expanded: data.expanded,
        movable: data.id != sealbook_core::default_notebook_id(),
    }
}

/// Where each column of a table starts, and where the last ends, with the line
/// before column `line` dragged `moved` pixels (line 0 for no drag).
pub fn column_edges(shares: &ModelRc<i32>, room: f32, line: usize, moved: f32) -> ModelRc<f32> {
    let shares: Vec<u32> = shares.iter().map(|share| share.max(0) as u32).collect();
    let mut widths = fit_columns(&shares, room);
    move_line(&mut widths, line, moved);
    let edges: Vec<f32> = std::iter::once(0.0)
        .chain(widths.iter().scan(0.0, |at, width| {
            *at += width;
            Some(*at)
        }))
        .collect();
    ModelRc::new(VecModel::from(edges))
}

impl NotesViewModels {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            notebooks: KeyedModel::new(|book| book.id.clone()),
            archived: KeyedModel::new(|book| book.id.clone()),
            cards: KeyedModel::new(|book| book.id.clone()),
            trash: KeyedModel::new(|item| item.id.clone()),
            blocks: KeyedModel::new(row_key),
            painted: Default::default(),
            drawn_blocks: Default::default(),
            found: Default::default(),
            outline: Default::default(),
            tables: Default::default(),
            grips: Default::default(),
            shares: Default::default(),
            inputs: Default::default(),
            commands: Default::default(),
        };
        let bridge = ui.global::<NotesBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_notebooks(view.notebooks.model());
        bridge.set_archived_notebooks(view.archived.model());
        bridge.set_cards(view.cards.model());
        bridge.set_trash(view.trash.model());
        bridge.set_note_blocks(view.blocks.model());
        bridge.set_outline(ModelRc::from(view.outline.clone()));
        bridge.set_commands(ModelRc::from(view.commands.clone()));
        // Solid, as a swatch is too small to read at a cell's faintness.
        let swatches: Vec<Color> = TABLE_FILLS
            .iter()
            .map(|fill| fill_colour(*fill).with_alpha(1.0))
            .collect();
        bridge.set_table_swatches(ModelRc::new(VecModel::from(swatches)));
        view
    }

    pub fn show(
        &self,
        ui: &AppWindow,
        view_key: &str,
        snapshot: &Snapshot,
        picked: &HashSet<String>,
    ) {
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|row| NoteRow {
                    id: row.id.as_str().into(),
                    title: row.title.as_str().into(),
                    preview: row.preview.as_str().into(),
                    detail: row.detail.as_str().into(),
                    notebook_name: row.notebook_name.as_str().into(),
                    tags: row.tags.as_str().into(),
                    tone: colour(&row.tone),
                    date: row.date.as_str().into(),
                    picked: picked.contains(&row.id),
                })
                .collect(),
        );
        self.notebooks
            .apply(snapshot.notebooks.iter().map(notebook).collect());
        self.archived
            .apply(snapshot.archived_notebooks.iter().map(notebook).collect());
        self.cards
            .apply(snapshot.cards.iter().map(notebook).collect());
        self.trash.apply(
            snapshot
                .trash
                .iter()
                .map(|item| TrashRow {
                    id: item.id.as_str().into(),
                    title: item.title.as_str().into(),
                    detail: item.detail.as_str().into(),
                    is_container: item.is_notebook,
                })
                .collect(),
        );
        let bridge = ui.global::<NotesBridge>();
        bridge.set_view_key(view_key.into());
        bridge.set_title(snapshot.title.as_str().into());
        bridge.set_total(snapshot.total);
        bridge.set_all_count(snapshot.all_count);
        bridge.set_empty_title(snapshot.empty_title.as_str().into());
        bridge.set_empty_detail(snapshot.empty_detail.as_str().into());
        bridge.set_trash_count(snapshot.trash_count);
        bridge.set_notebook_archived(snapshot.notebook_archived);
        bridge.set_selected_count(picked.len() as i32);
    }

    /// Moves the ticks, leaving everything else as it is.
    pub fn show_picked(&self, ui: &AppWindow, picked: &HashSet<String>) {
        self.rows
            .amend(|row| row.picked = picked.contains(row.id.as_str()));
        ui.global::<NotesBridge>()
            .set_selected_count(picked.len() as i32);
    }

    fn painted(&self, block: &DisplayBlock, dark: bool) -> Option<String> {
        if block.kind != Kind::Code {
            return None;
        }
        let key = (block.code.clone(), block.language.clone(), dark);
        let mut painted = self.painted.borrow_mut();
        if painted.len() >= PAINTED_LIMIT && !painted.contains_key(&key) {
            painted.clear();
        }
        Some(
            painted
                .entry(key)
                .or_insert_with(|| {
                    highlight::highlight(&block.code, &block.language, dark)
                        .unwrap_or_else(|| highlight::plain(&block.code))
                })
                .clone(),
        )
    }

    fn text_of(&self, block: &DisplayBlock, dark: bool) -> StyledText {
        styled(
            self.painted(block, dark)
                .as_deref()
                .unwrap_or(&block.markup),
        )
    }

    /// Draws whichever blocks changed since the last time, and returns the
    /// photos the note now shows.
    pub fn prepare_editor(&self, editor: &NoteEditor, dark: bool) -> Vec<String> {
        let blocks = editor.blocks();
        let mut kept = self.drawn_blocks.borrow_mut();
        let mut next = HashMap::with_capacity(blocks.len());
        let mut photos = Vec::new();
        for (source, marker) in blocks.iter().zip(render::markers(blocks)) {
            let drawn = kept
                .remove(&source.id)
                .filter(|drawn| {
                    drawn.dark == dark && drawn.marker == marker && drawn.source == *source
                })
                .unwrap_or_else(|| self.draw(source, marker, dark));
            photos.extend(
                drawn
                    .pieces
                    .iter()
                    .filter(|piece| piece.shape.kind == Kind::Photo)
                    .map(|piece| piece.shape.photo_id.clone()),
            );
            next.insert(source.id, drawn);
        }
        *kept = next;
        photos
    }

    fn draw(&self, source: &Block, marker: String, dark: bool) -> Drawn {
        let pieces = render::editor_pieces(source, &marker)
            .into_iter()
            .map(|shape| {
                // An empty block still needs a line's height to be clicked.
                let blank = matches!(shape.kind, Kind::Text | Kind::Item | Kind::Heading)
                    && shape.markup.is_empty();
                Piece {
                    text: if blank {
                        styled("&#32;")
                    } else {
                        self.text_of(&shape, dark)
                    },
                    cells: shape.cells.iter().map(cell).collect(),
                    shape,
                }
            })
            .collect();
        Drawn {
            source: source.clone(),
            marker,
            dark,
            pieces,
        }
    }

    fn cells(&self, id: i32, cells: Vec<NoteCell>) -> ModelRc<NoteCell> {
        let mut tables = self.tables.borrow_mut();
        let model = tables.entry(id).or_default();
        sync_rows(model, cells);
        ModelRc::from(model.clone())
    }

    fn grips(&self, id: i32, lines: [u32; 2]) -> [ModelRc<i32>; 2] {
        let mut grips = self.grips.borrow_mut();
        let models = grips.entry(id).or_default();
        std::array::from_fn(|axis| {
            sync_rows(&models[axis], (0..lines[axis] as i32).collect());
            ModelRc::from(models[axis].clone())
        })
    }

    fn shares(&self, id: i32, shares: &[u32]) -> ModelRc<i32> {
        let mut kept = self.shares.borrow_mut();
        let model = kept.entry(id).or_default();
        sync_rows(model, shares.iter().map(|share| *share as i32).collect());
        ModelRc::from(model.clone())
    }

    /// A one-row model, reset when the generation moves on so that whatever
    /// repeats over it is made again.
    fn input(&self, id: i32, generation: i32) -> ModelRc<i32> {
        let mut inputs = self.inputs.borrow_mut();
        let model = inputs.entry(id).or_default();
        if model.row_data(0) != Some(generation) {
            model.set_vec(vec![generation]);
        }
        ModelRc::from(model.clone())
    }

    pub fn set_found(&self, found: HashSet<u64>) {
        self.found.replace(found);
    }

    pub fn show_outline(&self, headings: Vec<NoteHeading>) {
        sync_rows(&self.outline, headings);
    }

    /// The editor's blocks, the focused one as an input. A note that can only be
    /// read has nothing to change it with.
    pub fn show_editor(
        &self,
        ui: &AppWindow,
        editor: &NoteEditor,
        photos: &HashMap<String, Photo>,
        dark: bool,
        editable: bool,
    ) {
        let blocks = editor.blocks();
        let focus = editor.focus();
        let parts: HashMap<u64, Range<usize>> = editor.selected_parts().into_iter().collect();
        let last_selected = editor.selected_parts().last().map(|(id, _)| *id);
        let untouched = editable
            && matches!(blocks, [only] if only.kind == BlockKind::Paragraph && only.is_empty());
        let mut rows = Vec::new();
        let kept = self.drawn_blocks.borrow();
        for source in blocks {
            let id = source.id as i32;
            let focused = focus.filter(|focus| focus.block == source.id);
            // `prepare_editor` has drawn every block.
            let Some(drawn) = kept.get(&source.id) else {
                continue;
            };
            let editing = focused.filter(|focus| focus.cell.is_none()).map(|_| {
                let shape = render::editing_shape(source, &drawn.marker);
                Piece {
                    text: self.text_of(&shape, dark),
                    cells: Vec::new(),
                    shape,
                }
            });
            let pieces = match &editing {
                Some(piece) => std::slice::from_ref(piece),
                None => &drawn.pieces,
            };
            for (piece, Piece { shape, text, cells }) in pieces.iter().enumerate() {
                let mut row = block(shape, photos, text.clone());
                // An empty block being typed in is as tall as any other.
                if matches!(shape.kind, Kind::Text | Kind::Item | Kind::Heading)
                    && shape.markup.is_empty()
                {
                    row.text = styled("&#32;");
                }
                row.id = id;
                row.piece = piece as i32;
                row.editable = editable;
                if let Some(part) = parts.get(&source.id) {
                    if matches!(shape.kind, Kind::Photo | Kind::Rule | Kind::Table) {
                        row.selected = !source.kind.is_text() || part.contains(&shape.start);
                    } else if shape.length == 0 && last_selected != Some(source.id) {
                        // The space that stands for an empty line.
                        row.selected_to = 1;
                    } else {
                        let within = |at: usize| at.clamp(shape.start, shape.start + shape.length);
                        row.selected_from = (within(part.start) - shape.start) as i32;
                        row.selected_to = (within(part.end) - shape.start) as i32;
                    }
                }
                row.found = self.found.borrow().contains(&source.id);
                row.typable = source.kind.is_text();
                if shape.kind == Kind::Code {
                    row.marker = shape.language.as_str().into();
                }
                if shape.kind == Kind::Table {
                    let mut cells = cells.clone();
                    edit_cells(&mut cells, editor, source);
                    if let Some(typing) = cells.iter_mut().find(|cell| cell.editing) {
                        typing.input = self.input(id, editor.generation() as i32);
                    }
                    let rows = shape.cells.iter().map(|cell| cell.row + cell.rows).max();
                    if editable {
                        [row.row_grips, row.column_grips] =
                            self.grips(id, [rows.unwrap_or(0), shape.columns]);
                    }
                    row.cells = self.cells(id, cells);
                    row.column_shares = self.shares(id, &shape.shares);
                }
                if untouched {
                    row.placeholder = PLACEHOLDER.into();
                }
                if let Some(focus) = focused {
                    row.editing = true;
                    if focus.cell.is_none() {
                        row.edge = STARTS | ENDS;
                    }
                    row.generation = editor.generation() as i32;
                    row.source = source.text.as_str().into();
                    row.caret = focus.caret as i32;
                    row.anchor = focus.anchor as i32;
                    if source.kind == BlockKind::Paragraph && source.is_empty() {
                        row.placeholder = PLACEHOLDER.into();
                    }
                }
                rows.push(row);
            }
        }
        let selected = |row: &NoteBlock| row.selected || row.selected_to > row.selected_from;
        if let Some(row) = rows.iter_mut().find(|row| selected(row)) {
            row.edge |= STARTS;
        }
        if let Some(row) = rows.iter_mut().rev().find(|row| selected(row)) {
            row.edge |= ENDS;
        }
        self.blocks.apply(rows);
        let bridge = ui.global::<NotesBridge>();
        bridge.set_blocks_selected(editor.blocks_selected());
        let table = editor.table_state();
        bridge.set_table_can_delete_row(table.is_some_and(|t| t.can_delete_row));
        bridge.set_table_can_delete_column(table.is_some_and(|t| t.can_delete_column));
        bridge.set_table_can_merge(table.is_some_and(|t| t.can_merge));
        bridge.set_table_can_split(table.is_some_and(|t| t.can_split));
        let area = table.map(|t| t.area);
        bridge.set_table_active(table.is_some());
        bridge.set_table_top(area.map_or(0, |a| a.top as i32));
        bridge.set_table_bottom(area.map_or(0, |a| a.bottom as i32));
        bridge.set_table_left(area.map_or(0, |a| a.left as i32));
        bridge.set_table_right(area.map_or(0, |a| a.right as i32));
        bridge.set_cells_selected(table.is_some_and(|t| t.can_merge));
        bridge.set_table_fill(menu_row(table.and_then(|t| t.fill), &TABLE_FILLS));
        let height = table.and_then(|t| t.height);
        bridge.set_table_height(menu_row(height, &ROW_HEIGHTS));
        bridge.set_table_height_px(
            height
                .flatten()
                .map(|px| px.to_string())
                .unwrap_or_default()
                .into(),
        );
        bridge.set_table_align(menu_row(
            table.and_then(|t| t.align),
            &[Align::Left, Align::Center, Align::Right],
        ));

        let (entries, chosen) = editor.slash_menu().unwrap_or_default();
        sync_rows(
            &self.commands,
            entries
                .iter()
                .map(|entry| NoteCommand {
                    label: entry.label.into(),
                    hint: entry.hint.into(),
                })
                .collect(),
        );
        ui.global::<NotesBridge>().set_command_chosen(chosen as i32);
    }

    pub fn clear_body(&self) {
        self.blocks.apply(Vec::new());
        self.commands.set_vec(Vec::new());
        self.painted.borrow_mut().clear();
        self.drawn_blocks.borrow_mut().clear();
        self.found.borrow_mut().clear();
        self.outline.set_vec(Vec::new());
        self.tables.borrow_mut().clear();
        self.grips.borrow_mut().clear();
        self.shares.borrow_mut().clear();
        self.inputs.borrow_mut().clear();
    }
}
