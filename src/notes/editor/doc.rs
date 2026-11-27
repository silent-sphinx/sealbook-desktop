//! The note being edited, as a flat list of blocks. Nesting (lists and quotes)
//! is kept as marks on each block, so splitting, merging and moving a block are
//! plain list operations. Core's tree is rebuilt only to be written.

use sealbook_core::markdown::{self, Inline, ListItem};

use super::table::{Grid, Spot};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Whether the list this item is in counts.
    pub ordered: bool,
    /// The number its list starts from.
    pub start: u32,
    /// Ticked or not, for a task item.
    pub task: Option<bool>,
    /// Set on a list written directly after another of the same sort, which
    /// would otherwise be rebuilt as one list.
    pub boundary: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BlockKind {
    Paragraph,
    Heading(u8),
    Item(Item),
    Code {
        language: Option<String>,
    },
    Rule,
    /// A paragraph that holds one photo and nothing else.
    Image {
        id: String,
        alt: String,
    },
    Table(Grid),
}

impl BlockKind {
    /// Whether the block's text can be typed into.
    pub fn is_text(&self) -> bool {
        matches!(
            self,
            Self::Paragraph | Self::Heading(_) | Self::Item(_) | Self::Code { .. }
        )
    }

    /// Whether the text is inline markdown, as opposed to code.
    pub fn is_prose(&self) -> bool {
        self.is_text() && !matches!(self, Self::Code { .. })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Stable while the note is open, so the screen can follow a block that moves.
    pub id: u64,
    pub kind: BlockKind,
    /// Inline markdown with a hard break as a plain newline, or a code block's text.
    pub text: String,
    /// The quotes around the block, outermost first. Blocks sharing an id are in
    /// the same quote.
    pub quotes: Vec<u64>,
    /// How many list items this block is nested under.
    pub depth: u8,
    /// The text as loaded and the tree it came from. Reusing the tree while the
    /// text is untouched means opening a note can never rewrite it.
    loaded: Option<(String, Vec<Inline>)>,
}

impl Block {
    pub fn new(id: u64, kind: BlockKind, text: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            text: text.into(),
            quotes: Vec::new(),
            depth: 0,
            loaded: None,
        }
    }

    pub fn inline(&self) -> Vec<Inline> {
        match &self.loaded {
            Some((text, tree)) if *text == self.text => tree.clone(),
            _ => parse_source(&self.text),
        }
    }

    /// The web and mail addresses the block links to, in order.
    pub fn links(&self) -> Vec<String> {
        fn collect(nodes: &[Inline], out: &mut Vec<String>) {
            for node in nodes {
                match node {
                    Inline::Link { href, children } => {
                        if let Some(href) = markdown::safe_href(href) {
                            if !out.contains(&href) {
                                out.push(href);
                            }
                        }
                        collect(children, out);
                    }
                    Inline::Strong { children }
                    | Inline::Em { children }
                    | Inline::Strike { children } => collect(children, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        if self.kind.is_prose() {
            collect(&self.inline(), &mut out);
        }
        if let BlockKind::Table(grid) = &self.kind {
            for cell in grid.cells() {
                collect(&cell.inline(), &mut out);
            }
        }
        out
    }

    /// The text an input on this block edits: a table's cell, or the block's own.
    pub fn field(&self, cell: Option<Spot>) -> &str {
        match (&self.kind, cell) {
            (BlockKind::Table(grid), Some(spot)) => {
                grid.cell(spot).map_or("", |cell| cell.text.as_str())
            }
            _ => &self.text,
        }
    }

    pub fn set_field(&mut self, cell: Option<Spot>, text: String) {
        match (&mut self.kind, cell) {
            (BlockKind::Table(grid), Some(spot)) => {
                if let Some(cell) = grid.cell_mut(spot) {
                    cell.text = text;
                }
            }
            _ => self.text = text,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// What the editor shows for inline content.
pub fn to_source(nodes: &[Inline]) -> String {
    markdown::serialize_inline(nodes).replace("\\\n", "\n")
}

pub fn parse_source(text: &str) -> Vec<Inline> {
    markdown::parse_inline(&text.replace('\n', "\\\n"))
}

/// The next unused block or quote id.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ids(u64);

impl Ids {
    pub fn next(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// A body's blocks. Always at least one, so there is somewhere to type.
pub fn load(body: &str, ids: &mut Ids) -> Vec<Block> {
    let mut out = from_tree(&markdown::parse(body), ids);
    if out.is_empty() {
        out.push(Block::new(ids.next(), BlockKind::Paragraph, ""));
    }
    out
}

pub fn from_tree(tree: &[markdown::Block], ids: &mut Ids) -> Vec<Block> {
    let mut out = Vec::new();
    flatten(tree, &mut Vec::new(), 0, ids, &mut out);
    out
}

fn text_block(
    kind: BlockKind,
    children: &[Inline],
    quotes: &[u64],
    depth: u8,
    ids: &mut Ids,
) -> Block {
    let text = to_source(children);
    Block {
        id: ids.next(),
        kind,
        loaded: Some((text.clone(), children.to_vec())),
        text,
        quotes: quotes.to_vec(),
        depth,
    }
}

fn flatten(
    tree: &[markdown::Block],
    quotes: &mut Vec<u64>,
    depth: u8,
    ids: &mut Ids,
    out: &mut Vec<Block>,
) {
    // The sort of the list just written at this level, if the last block was one.
    let mut previous_list = None;
    for block in tree {
        let mut listed = None;
        let plain = |kind: BlockKind, text: String, id: u64, quotes: &[u64]| {
            let mut block = Block::new(id, kind, text);
            block.quotes = quotes.to_vec();
            block.depth = depth;
            block
        };
        match block {
            markdown::Block::Paragraph { children } => out.push(match children.as_slice() {
                [Inline::Image { attachment_id, alt }] => {
                    let kind = BlockKind::Image {
                        id: attachment_id.clone(),
                        alt: alt.clone(),
                    };
                    plain(kind, String::new(), ids.next(), quotes)
                }
                _ => text_block(BlockKind::Paragraph, children, quotes, depth, ids),
            }),
            markdown::Block::Heading { level, children } => out.push(text_block(
                BlockKind::Heading(*level),
                children,
                quotes,
                depth,
                ids,
            )),
            markdown::Block::List {
                ordered,
                start,
                items,
            } => {
                for (index, item) in items.iter().enumerate() {
                    let kind = BlockKind::Item(Item {
                        ordered: *ordered,
                        start: *start,
                        task: item.task.then_some(item.checked),
                        boundary: index == 0 && previous_list == Some(*ordered),
                    });
                    out.push(text_block(kind, &item.children, quotes, depth, ids));
                    flatten(&item.blocks, quotes, depth + 1, ids, out);
                }
                listed = Some(*ordered);
            }
            markdown::Block::Quote { blocks } => {
                quotes.push(ids.next());
                let before = out.len();
                flatten(blocks, quotes, depth, ids, out);
                if out.len() == before {
                    out.push(plain(
                        BlockKind::Paragraph,
                        String::new(),
                        ids.next(),
                        quotes,
                    ));
                }
                quotes.pop();
            }
            markdown::Block::Code { language, text } => {
                let kind = BlockKind::Code {
                    language: language.clone(),
                };
                out.push(plain(kind, text.clone(), ids.next(), quotes));
            }
            markdown::Block::Table(table) => out.push(plain(
                BlockKind::Table(Grid::from_table(table)),
                String::new(),
                ids.next(),
                quotes,
            )),
            markdown::Block::Rule => {
                out.push(plain(BlockKind::Rule, String::new(), ids.next(), quotes))
            }
        }
        previous_list = listed;
    }
}

pub fn to_tree(blocks: &[Block]) -> Vec<markdown::Block> {
    rebuild(blocks, 0)
}

pub fn to_markdown(blocks: &[Block]) -> String {
    markdown::serialize(&to_tree(blocks))
}

/// The tree for blocks that all sit inside `level` quotes.
fn rebuild(blocks: &[Block], level: usize) -> Vec<markdown::Block> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < blocks.len() {
        let block = &blocks[at];
        if let Some(quote) = block.quotes.get(level) {
            let length = blocks[at..]
                .iter()
                .take_while(|each| each.quotes.get(level) == Some(quote))
                .count();
            out.push(markdown::Block::Quote {
                blocks: rebuild(&blocks[at..at + length], level + 1),
            });
            at += length;
            continue;
        }
        if matches!(block.kind, BlockKind::Item(_)) {
            let length = blocks[at..]
                .iter()
                .take_while(|each| {
                    each.quotes.len() == level && matches!(each.kind, BlockKind::Item(_))
                })
                .count();
            out.extend(lists(&blocks[at..at + length]));
            at += length;
            continue;
        }
        match &block.kind {
            // Empty ones have no markdown spelling that reads back as itself.
            BlockKind::Paragraph if block.text.is_empty() => {}
            BlockKind::Heading(_) if block.text.trim().is_empty() => {}
            BlockKind::Paragraph => out.push(markdown::Block::Paragraph {
                children: block.inline(),
            }),
            BlockKind::Heading(heading) => out.push(markdown::Block::Heading {
                level: *heading,
                children: block.inline(),
            }),
            BlockKind::Code { language } => out.push(markdown::Block::Code {
                language: language.clone(),
                text: block.text.clone(),
            }),
            BlockKind::Rule => out.push(markdown::Block::Rule),
            BlockKind::Image { id, alt } => out.push(markdown::Block::Paragraph {
                children: vec![Inline::Image {
                    attachment_id: id.clone(),
                    alt: alt.clone(),
                }],
            }),
            BlockKind::Table(grid) => out.push(markdown::Block::Table(grid.to_table())),
            BlockKind::Item(_) => {}
        }
        at += 1;
    }
    out
}

/// A run of items as lists, each item taking the deeper ones that follow it.
fn lists(blocks: &[Block]) -> Vec<markdown::Block> {
    let mut out: Vec<markdown::Block> = Vec::new();
    let Some(base) = blocks.first().map(|block| block.depth) else {
        return out;
    };
    let mut at = 0;
    while at < blocks.len() {
        let block = &blocks[at];
        let BlockKind::Item(item) = &block.kind else {
            break;
        };
        // Anything deeper than the item belongs to it.
        let nested = blocks[at + 1..]
            .iter()
            .take_while(|each| each.depth > block.depth.max(base))
            .count();
        let entry = ListItem {
            children: block.inline(),
            task: item.task.is_some(),
            checked: item.task == Some(true),
            blocks: lists(&blocks[at + 1..at + 1 + nested]),
        };
        match out.last_mut() {
            Some(markdown::Block::List { ordered, items, .. })
                if *ordered == item.ordered && !item.boundary =>
            {
                items.push(entry);
            }
            _ => out.push(markdown::Block::List {
                ordered: item.ordered,
                start: item.start,
                items: vec![entry],
            }),
        }
        at += 1 + nested;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewritten(body: &str) -> String {
        to_markdown(&load(body, &mut Ids::default()))
    }

    /// Every body both apps are tested against. An untouched note must be
    /// written exactly as core would write it.
    fn shared_bodies() -> Vec<String> {
        let text = std::fs::read_to_string(
            "../sealbook/crates/sealbook-protocol/fixtures/notes/markdown-roundtrip.json",
        )
        .unwrap();
        let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
        fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| case["input"].as_str().unwrap().to_string())
            .collect()
    }

    fn differences(rewrite: impl Fn(&str) -> String) -> Vec<String> {
        shared_bodies()
            .iter()
            .filter_map(|body| {
                let wanted = markdown::serialize(&markdown::parse(body));
                let got = rewrite(body);
                (got != wanted).then(|| format!("{body:?}\n  core   {wanted:?}\n  editor {got:?}"))
            })
            .collect()
    }

    #[test]
    fn an_untouched_note_is_written_as_core_writes_it() {
        let failures = differences(rewritten);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_block_read_again_from_its_text_is_written_as_core_would() {
        // Without the loaded trees, as after each block has been typed in. Core
        // respells a few bodies a second time (a refused link's address becomes
        // a link), so either of its spellings will do.
        let canonical = |body: &str| markdown::serialize(&markdown::parse(body));
        let failures: Vec<String> = shared_bodies()
            .iter()
            .filter_map(|body| {
                let mut blocks = load(body, &mut Ids::default());
                for block in &mut blocks {
                    block.loaded = None;
                }
                let got = to_markdown(&blocks);
                let first = canonical(body);
                (got != first && got != canonical(&first))
                    .then(|| format!("{body:?}\n  core   {first:?}\n  editor {got:?}"))
            })
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn nesting_survives_the_flat_form() {
        for body in [
            "- a\n  - b\n    - c\n- d",
            "3. a\n   1. b\n4. c",
            "> a\n>\n> - b\n>   - c\n\ntext\n\n> d",
            "> > deep\n>\n> shallow",
        ] {
            assert_eq!(rewritten(body), body);
        }
    }

    #[test]
    fn a_blocks_links_are_the_ones_that_may_be_opened() {
        let blocks = load(
            "**[a](https://e.com)** [b](javascript:x) https://f.com [a](https://e.com)",
            &mut Ids::default(),
        );
        assert_eq!(blocks[0].links(), ["https://e.com/", "https://f.com/"]);
    }

    #[test]
    fn two_quotes_stay_two() {
        let blocks = load("> a\n\n> b", &mut Ids::default());
        assert_ne!(blocks[0].quotes, blocks[1].quotes);
        assert_eq!(to_markdown(&blocks), "> a\n\n> b");
    }

    #[test]
    fn a_hard_break_is_a_newline_in_the_editor() {
        let blocks = load("one\\\ntwo", &mut Ids::default());
        assert_eq!(blocks[0].text, "one\ntwo");
        assert_eq!(to_markdown(&blocks), "one\\\ntwo");
    }

    #[test]
    fn an_empty_note_has_somewhere_to_type_and_writes_nothing() {
        let blocks = load("", &mut Ids::default());
        assert_eq!(blocks.len(), 1);
        assert_eq!(to_markdown(&blocks), "");
    }
}
