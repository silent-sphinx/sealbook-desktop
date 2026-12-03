//! A note body as the flat list of blocks the screen draws. Text is handed to
//! Slint as its markdown dialect, written from core's parsed tree and never
//! from the note's own text, so the note follows our rules and not Slint's.
//! The escaping rules are in `docs/spikes.md`.

use sealbook_core::markdown::{self, safe_href, Align, Block, Inline, ListItem, TableFill};

use super::editor::doc::{self, BlockKind};
use super::editor::table::Grid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Text,
    Heading,
    Item,
    Code,
    Rule,
    Photo,
    Table,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub markup: String,
    pub row: u32,
    pub column: u32,
    pub rows: u32,
    pub columns: u32,
    /// The row's chosen height in pixels.
    pub height: Option<u32>,
    pub align: Option<Align>,
    pub fill: Option<TableFill>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayBlock {
    pub kind: Kind,
    /// A heading's level, 1 to 6.
    pub level: u8,
    /// How many lists this block sits inside, less one for an item itself.
    pub indent: u8,
    pub quote: u8,
    /// A list item's bullet or number.
    pub marker: String,
    pub task: bool,
    pub checked: bool,
    pub markup: String,
    /// A code block's text, drawn as it is.
    pub code: String,
    pub language: String,
    pub photo_id: String,
    pub alt: String,
    pub columns: u32,
    /// A table's columns' shares of its width, 0 for one without.
    pub shares: Vec<u32>,
    /// A table's cells in reading order. Row 0 is the header.
    pub cells: Vec<Cell>,
}

/// Where the blocks being walked sit.
#[derive(Clone, Copy, Default)]
struct Place {
    indent: u8,
    quote: u8,
}

pub fn blocks(body: &str) -> Vec<DisplayBlock> {
    let mut out = Vec::new();
    walk(&markdown::parse(body), Place::default(), &mut out);
    out
}

fn placed(kind: Kind, place: Place) -> DisplayBlock {
    DisplayBlock {
        kind,
        indent: place.indent,
        quote: place.quote,
        ..Default::default()
    }
}

fn walk(blocks: &[Block], place: Place, out: &mut Vec<DisplayBlock>) {
    for block in blocks {
        match block {
            Block::Paragraph { children } => prose(children, &placed(Kind::Text, place), out),
            Block::Heading { level, children } => {
                let mut shape = placed(Kind::Heading, place);
                shape.level = *level;
                prose(&bolded(children), &shape, out);
            }
            Block::List {
                ordered,
                start,
                items,
            } => list(*ordered, *start, items, place, out),
            Block::Quote { blocks } => {
                let inner = Place {
                    quote: place.quote + 1,
                    ..place
                };
                walk(blocks, inner, out);
            }
            Block::Code { language, text } => {
                let mut shape = placed(Kind::Code, place);
                shape.code = text.clone();
                shape.language = language.clone().unwrap_or_default();
                out.push(shape);
            }
            Block::Rule => out.push(placed(Kind::Rule, place)),
            Block::Table(table) => out.push(table_block(&Grid::from_table(table), place)),
        }
    }
}

fn list(ordered: bool, start: u32, items: &[ListItem], place: Place, out: &mut Vec<DisplayBlock>) {
    for (index, item) in items.iter().enumerate() {
        let mut shape = placed(Kind::Item, place);
        shape.task = item.task;
        shape.checked = item.checked;
        shape.marker = if ordered {
            format!("{}.", u64::from(start) + index as u64)
        } else {
            "\u{2022}".to_string()
        };
        prose(&item.children, &shape, out);
        let inner = Place {
            indent: place.indent + 1,
            ..place
        };
        walk(&item.blocks, inner, out);
    }
}

/// Slint has no font weight for styled text, so a heading is bold by markup.
/// Bold already inside it is dropped, since the marks cannot nest in themselves.
fn bolded(children: &[Inline]) -> Vec<Inline> {
    fn unbold(nodes: &[Inline]) -> Vec<Inline> {
        let mut out = Vec::new();
        for node in nodes {
            match node {
                Inline::Strong { children } => out.extend(unbold(children)),
                Inline::Em { children } => out.push(Inline::Em {
                    children: unbold(children),
                }),
                Inline::Strike { children } => out.push(Inline::Strike {
                    children: unbold(children),
                }),
                Inline::Link { href, children } => out.push(Inline::Link {
                    href: href.clone(),
                    children: unbold(children),
                }),
                leaf => out.push(leaf.clone()),
            }
        }
        out
    }
    vec![Inline::Strong {
        children: unbold(children),
    }]
}

enum Part {
    Text(Vec<Inline>),
    Photo { id: String, alt: String },
}

/// Puts the mark a node carried back around a piece of its content.
type Wrap<'a> = Box<dyn Fn(Vec<Inline>) -> Inline + 'a>;

/// Splits inline content around its photos, which are drawn as blocks. Marks
/// around a photo are kept on the text either side of it.
fn split_photos(nodes: &[Inline]) -> Vec<Part> {
    fn push_text(parts: &mut Vec<Part>, node: Inline) {
        match parts.last_mut() {
            Some(Part::Text(text)) => text.push(node),
            _ => parts.push(Part::Text(vec![node])),
        }
    }
    let mut parts = Vec::new();
    for node in nodes {
        let (children, wrap): (&[Inline], Wrap) = match node {
            Inline::Image { attachment_id, alt } => {
                parts.push(Part::Photo {
                    id: attachment_id.clone(),
                    alt: alt.clone(),
                });
                continue;
            }
            Inline::Strong { children } => {
                (children, Box::new(|children| Inline::Strong { children }))
            }
            Inline::Em { children } => (children, Box::new(|children| Inline::Em { children })),
            Inline::Strike { children } => {
                (children, Box::new(|children| Inline::Strike { children }))
            }
            Inline::Link { href, children } => (
                children,
                Box::new(|children| Inline::Link {
                    href: href.clone(),
                    children,
                }),
            ),
            leaf => {
                push_text(&mut parts, leaf.clone());
                continue;
            }
        };
        for part in split_photos(children) {
            match part {
                Part::Text(inner) => push_text(&mut parts, wrap(inner)),
                photo => parts.push(photo),
            }
        }
    }
    parts
}

/// Pushes `shape` filled with `children`. A photo becomes a block of its own,
/// and only the first piece keeps a list marker.
fn prose(children: &[Inline], shape: &DisplayBlock, out: &mut Vec<DisplayBlock>) {
    let mut first = true;
    let parts = split_photos(children);
    let leads_with_text = matches!(parts.first(), Some(Part::Text(_)));
    if !leads_with_text && (shape.kind == Kind::Item || parts.is_empty()) {
        out.push(shape.clone());
        first = false;
    }
    for part in parts {
        match part {
            Part::Text(nodes) => {
                let text = markup(&nodes);
                if !first && text.trim().is_empty() {
                    continue;
                }
                let mut block = shape.clone();
                if !first && shape.kind == Kind::Item {
                    block.kind = Kind::Text;
                    block.indent += 1;
                }
                block.markup = text;
                out.push(block);
                first = false;
            }
            Part::Photo { id, alt } => {
                let mut block = placed(
                    Kind::Photo,
                    Place {
                        indent: shape.indent + u8::from(shape.kind == Kind::Item),
                        quote: shape.quote,
                    },
                );
                block.photo_id = id;
                block.alt = alt;
                out.push(block);
                first = false;
            }
        }
    }
}

/// The number or bullet before each item, and nothing for other blocks.
pub fn markers(blocks: &[doc::Block]) -> Vec<String> {
    // How many items of its own list come before each ordered one.
    let mut counts = vec![0u64; blocks.len()];
    let mut out = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.iter().enumerate() {
        let BlockKind::Item(item) = &block.kind else {
            out.push(String::new());
            continue;
        };
        if !item.ordered {
            out.push("\u{2022}".to_string());
            continue;
        }
        if !item.boundary {
            // Back to the nearest sibling, which has counted the rest.
            for (at, above) in blocks[..index].iter().enumerate().rev() {
                let BlockKind::Item(other) = &above.kind else {
                    break;
                };
                if above.quotes != block.quotes || above.depth < block.depth {
                    break;
                }
                if above.depth > block.depth {
                    continue;
                }
                if other.ordered == item.ordered {
                    counts[index] = counts[at] + 1;
                }
                break;
            }
        }
        out.push(format!("{}.", u64::from(item.start) + counts[index]));
    }
    out
}

/// How the editor's block at `index` is drawn while it is not being typed in:
/// one piece, or more where photos sit among its text.
pub fn editor_pieces(block: &doc::Block, marker: &str) -> Vec<DisplayBlock> {
    let place = Place {
        indent: block.depth,
        quote: u8::try_from(block.quotes.len()).unwrap_or(u8::MAX),
    };
    let mut out = Vec::new();
    match &block.kind {
        BlockKind::Paragraph => prose(&block.inline(), &placed(Kind::Text, place), &mut out),
        BlockKind::Heading(level) => {
            let mut shape = placed(Kind::Heading, place);
            shape.level = *level;
            prose(&bolded(&block.inline()), &shape, &mut out);
        }
        BlockKind::Item(item) => {
            let mut shape = placed(Kind::Item, place);
            shape.task = item.task.is_some();
            shape.checked = item.task == Some(true);
            shape.marker = marker.to_string();
            prose(&block.inline(), &shape, &mut out);
        }
        BlockKind::Code { language } => {
            let mut shape = placed(Kind::Code, place);
            shape.code = block.text.clone();
            shape.language = language.clone().unwrap_or_default();
            out.push(shape);
        }
        BlockKind::Rule => out.push(placed(Kind::Rule, place)),
        BlockKind::Image { id, alt } => {
            let mut shape = placed(Kind::Photo, place);
            shape.photo_id = id.clone();
            shape.alt = alt.clone();
            out.push(shape);
        }
        BlockKind::Table(grid) => out.push(table_block(grid, place)),
    }
    out
}

/// The shape of the block being typed in: where it sits and what leads it.
pub fn editing_shape(block: &doc::Block, marker: &str) -> DisplayBlock {
    let place = Place {
        indent: block.depth,
        quote: u8::try_from(block.quotes.len()).unwrap_or(u8::MAX),
    };
    match &block.kind {
        BlockKind::Heading(level) => {
            let mut shape = placed(Kind::Heading, place);
            shape.level = *level;
            shape
        }
        BlockKind::Item(item) => {
            let mut shape = placed(Kind::Item, place);
            shape.task = item.task.is_some();
            shape.checked = item.task == Some(true);
            shape.marker = marker.to_string();
            shape
        }
        BlockKind::Code { language } => {
            let mut shape = placed(Kind::Code, place);
            shape.language = language.clone().unwrap_or_default();
            shape
        }
        _ => placed(Kind::Text, place),
    }
}

fn table_block(grid: &Grid, place: Place) -> DisplayBlock {
    let mut shape = placed(Kind::Table, place);
    shape.columns = grid.columns() as u32;
    shape.shares = grid.shares();
    shape.cells = grid
        .cells()
        .iter()
        .map(|cell| Cell {
            markup: markup(&cell.inline()),
            row: cell.row as u32,
            column: cell.column as u32,
            rows: cell.rows as u32,
            columns: cell.columns as u32,
            align: grid.align(cell.column),
            fill: cell.fill,
            // A taller cell takes its height from the rows it covers.
            height: grid.height(cell.row).filter(|_| cell.rows == 1),
        })
        .collect();
    shape
}

/// Slint markdown that shows `nodes`.
pub fn markup(nodes: &[Inline]) -> String {
    let mut out = String::new();
    emit(nodes, &mut out);
    keep_edge_spaces(&out)
}

/// Markdown strips a line's edge spaces, and reads four leading ones as code.
fn keep_edge_spaces(markup: &str) -> String {
    fn entity(c: char) -> &'static str {
        if c == '\t' {
            "&#9;"
        } else {
            "&#32;"
        }
    }
    markup
        .split("\\\n")
        .map(|line| {
            let body = line.trim_matches([' ', '\t']);
            let lead = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
            let tail = if body.is_empty() {
                ""
            } else {
                &line[line.trim_end_matches([' ', '\t']).len()..]
            };
            let mut out: String = lead.chars().map(entity).collect();
            out.push_str(body);
            out.extend(tail.chars().map(entity));
            out
        })
        .collect::<Vec<_>>()
        .join("\\\n")
}

/// Every ASCII punctuation character is backslashed, so none of it can mean anything.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\\n"),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// A code span whose fence is longer than any backtick run inside it.
fn code_span(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with(['`', ' ']) || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// Delimiters have to hug the text, so the run's own spaces stay outside them.
fn delimited(children: &[Inline], delimiter: &str, out: &mut String) {
    let mut inner = String::new();
    emit(children, &mut inner);
    let body = inner.trim();
    if body.is_empty() {
        out.push_str(&inner);
        return;
    }
    out.push_str(&inner[..inner.len() - inner.trim_start().len()]);
    out.push_str(delimiter);
    out.push_str(body);
    out.push_str(delimiter);
    out.push_str(&inner[inner.trim_end().len()..]);
}

fn emit(nodes: &[Inline], out: &mut String) {
    for node in nodes {
        match node {
            Inline::Text { text } => out.push_str(&escape(text)),
            Inline::Code { text } if text.is_empty() => {}
            Inline::Code { text } => out.push_str(&code_span(text)),
            Inline::Break => out.push_str("\\\n"),
            Inline::Strong { children } => delimited(children, "**", out),
            Inline::Em { children } => delimited(children, "*", out),
            Inline::Strike { children } => delimited(children, "~~", out),
            Inline::Link { href, children } => {
                let mut label = String::new();
                emit(children, &mut label);
                // Slint makes any scheme clickable, so the check is made here too.
                match safe_href(href) {
                    Some(href) => out.push_str(&format!("[{label}](<{href}>)")),
                    None => out.push_str(&label),
                }
            }
            Inline::Image { alt, .. } => out.push_str(&escape(alt)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::StyledText;

    fn kinds(body: &str) -> Vec<Kind> {
        blocks(body).iter().map(|block| block.kind).collect()
    }

    fn markups(blocks: &[DisplayBlock]) -> impl Iterator<Item = &str> {
        blocks.iter().flat_map(|block| {
            std::iter::once(block.markup.as_str())
                .chain(block.cells.iter().map(|cell| cell.markup.as_str()))
        })
    }

    #[test]
    fn slint_accepts_the_markup_of_every_shared_body() {
        let text = std::fs::read_to_string(
            "../sealbook/crates/sealbook-protocol/fixtures/notes/markdown-roundtrip.json",
        )
        .unwrap();
        let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut failures = Vec::new();
        for case in fixture["cases"].as_array().unwrap() {
            let body = case["input"].as_str().unwrap();
            for markup in markups(&blocks(body)) {
                if let Err(error) = StyledText::from_markdown(markup) {
                    failures.push(format!("{body:?} -> {markup:?}: {error}"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn plain_text_that_looks_like_markdown_is_shown_as_it_is() {
        for text in [
            "# not a heading",
            "- not a list",
            "1. not ordered",
            "> not a quote",
            "    not code",
            "  leading and trailing  ",
            "*a* _b_ ~~c~~ `d` [e](https://f) <u>g</u> &amp; \\ ![i](j)",
            "---",
            "[ ] not a task",
            "\ttab start",
        ] {
            let shown = markup(&[Inline::Text { text: text.into() }]);
            assert_eq!(
                StyledText::from_markdown(&shown).unwrap(),
                StyledText::from_plain_text(text),
                "{text:?} as {shown:?}"
            );
        }
    }

    #[test]
    fn marks_reach_slint_as_marks_and_not_as_asterisks() {
        for body in [
            "**bold** and *italic*",
            "***both***",
            "~~**struck bold**~~",
            "**a *b* c**",
            "[**bold** link](https://e.com/(x))",
        ] {
            let shown = &blocks(body)[0].markup;
            let parsed = format!("{:?}", StyledText::from_markdown(shown).unwrap());
            assert!(!parsed.contains("**") && !parsed.contains("~~"), "{parsed}");
        }
    }

    #[test]
    fn a_link_that_is_not_web_or_mail_is_never_written() {
        let shown = markup(&[Inline::Link {
            href: "javascript:alert(1)".into(),
            children: vec![Inline::Text { text: "x".into() }],
        }]);
        assert_eq!(shown, "x");
    }

    #[test]
    fn lists_and_quotes_flatten_with_their_depth() {
        let list = blocks("3. a\n    - [x] b\n4. c");
        let shape: Vec<(&str, u8, bool)> = list
            .iter()
            .map(|block| (block.marker.as_str(), block.indent, block.checked))
            .collect();
        assert_eq!(
            shape,
            [("3.", 0, false), ("\u{2022}", 1, true), ("4.", 0, false)]
        );
        let quoted = blocks("> a\n> > b");
        assert_eq!(quoted.iter().map(|b| b.quote).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn a_photo_is_a_block_between_the_text_either_side_of_it() {
        assert_eq!(
            kinds("before ![a](attachment:one) after"),
            [Kind::Text, Kind::Photo, Kind::Text]
        );
        assert_eq!(kinds("**![a](attachment:one)**"), [Kind::Photo]);
        // A list item keeps its marker when a photo is all it holds.
        assert_eq!(kinds("- ![a](attachment:one)"), [Kind::Item, Kind::Photo]);
        assert_eq!(kinds("# ![a](attachment:one)"), [Kind::Photo]);
    }

    #[test]
    fn the_editor_draws_a_note_as_the_reader_does() {
        let body = "# T\n\n3. a\n   - [x] b\n4. c\n\n> q\n>\n> 1. one\n> 2. two\n\n```js\nx\n```\n\n---\n\nsee ![p](attachment:1) here\n\n| a |\n| --- |\n| 1 |";
        let blocks_ = doc::load(body, &mut doc::Ids::default());
        let drawn: Vec<DisplayBlock> = blocks_
            .iter()
            .zip(markers(&blocks_))
            .flat_map(|(block, marker)| editor_pieces(block, &marker))
            .collect();
        assert_eq!(drawn, blocks(body));
    }

    #[test]
    fn a_link_to_a_note_is_drawn_as_a_link() {
        let drawn = blocks("[Plan](sealbook:note/abc-1)");
        assert_eq!(drawn[0].markup, "[Plan](<sealbook:note/abc-1>)");
        assert!(slint::StyledText::from_markdown(&drawn[0].markup).is_ok());
    }

    #[test]
    fn numbering_skips_nested_items_and_restarts_with_a_new_list() {
        let body = "1. a\n2. b\n   1. in\n   2. in\n3. c\n\ntext\n\n5. d\n6. e\n\n- f";
        let blocks_ = doc::load(body, &mut doc::Ids::default());
        assert_eq!(
            markers(&blocks_),
            ["1.", "2.", "1.", "2.", "3.", "", "5.", "6.", "\u{2022}"]
        );
    }

    #[test]
    fn a_table_carries_spans_alignment_and_fills() {
        let table = blocks(
            "| wide || c |\n| :-- | --- | --: |\n| 1 | 2 | 3 |\n<!-- sealbook:table bg=1.2:amber -->",
        )
        .remove(0);
        assert_eq!((table.kind, table.columns), (Kind::Table, 3));
        assert_eq!(table.cells[0].columns, 2);
        assert_eq!(table.cells[1].align, Some(Align::Right));
        assert_eq!(table.cells[4].fill, Some(TableFill::Amber));
    }

    #[test]
    fn a_cell_below_a_taller_one_keeps_its_column() {
        let table = blocks(
            "| a | b |\n| --- | --- |\n| up | 2 |\n|  | 4 |\n<!-- sealbook:table h=1:48 rs=1.0:2 -->",
        )
        .remove(0);
        let places: Vec<_> = table
            .cells
            .iter()
            .map(|cell| (cell.row, cell.column, cell.rows, cell.height))
            .collect();
        assert_eq!(
            places,
            [
                (0, 0, 1, None),
                (0, 1, 1, None),
                (1, 0, 2, None),
                (1, 1, 1, Some(48)),
                (2, 1, 1, None),
            ]
        );
    }
}
