//! Find and replace over the text as it reads: each block and table cell with
//! its formatting marks left out, and a code block's code as it is.

use super::{BlockKind, NoteEditor, Spot};
use crate::notes::editor::shown::Shown;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub block: u64,
    pub cell: Option<Spot>,
    /// Bytes into the block's or cell's text.
    pub start: usize,
    pub end: usize,
    /// No formatting mark falls inside, so the text can be replaced.
    pub whole: bool,
}

/// Where `query` occurs in `text`, ignoring case, without overlaps.
pub fn hits(text: &str, query: &str) -> Vec<(usize, usize)> {
    let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    let mut from = 0;
    for (start, _) in text.char_indices() {
        if start < from {
            continue;
        }
        // Compared as lowercased, but measured in the text itself, since the two
        // can differ in length.
        let mut wanted = query.iter();
        for (at, c) in text[start..].char_indices() {
            if !c.to_lowercase().all(|low| wanted.next() == Some(&low)) {
                break;
            }
            if wanted.len() == 0 {
                from = start + at + c.len_utf8();
                out.push((start, from));
                break;
            }
        }
    }
    out
}

/// Where `query` occurs in what inline markdown shows, as ranges of the source
/// and whether each is unbroken there.
fn hits_shown(source: &str, query: &str) -> Vec<(usize, usize, bool)> {
    let shown = Shown::prose(source);
    // Better to search the source than to miss what cannot be lined up.
    let Some(spans) = shown.spans() else {
        return hits(source, query)
            .into_iter()
            .map(|(start, end)| (start, end, true))
            .collect();
    };
    hits(&shown.text, query)
        .into_iter()
        .map(|(start, end)| {
            let covered = &spans[shown.index_of(start)..shown.index_of(end)];
            let whole = covered.windows(2).all(|pair| pair[0].end == pair[1].start);
            (covered[0].start, covered[covered.len() - 1].end, whole)
        })
        .collect()
}

impl NoteEditor {
    /// Every match, in note order.
    pub fn find(&self, query: &str) -> Vec<Match> {
        let mut out = Vec::new();
        for block in &self.blocks {
            let mut search = |cell: Option<Spot>| {
                let text = block.field(cell);
                let ranges = if matches!(block.kind, BlockKind::Code { .. }) {
                    hits(text, query)
                        .into_iter()
                        .map(|(start, end)| (start, end, true))
                        .collect()
                } else {
                    hits_shown(text, query)
                };
                out.extend(ranges.into_iter().map(|(start, end, whole)| Match {
                    block: block.id,
                    cell,
                    start,
                    end,
                    whole,
                }));
            };
            match &block.kind {
                BlockKind::Table(grid) => {
                    grid.cells()
                        .iter()
                        .for_each(|cell| search(Some(cell.spot())));
                }
                kind if kind.is_text() => search(None),
                _ => {}
            }
        }
        out
    }

    /// Puts the caret in the match's block with the match selected.
    pub fn select_match(&mut self, found: Match) {
        if self.index(found.block).is_none() {
            return;
        }
        match found.cell {
            Some(cell) => self.move_cell(found.block, cell, found.end),
            None => self.move_focus(found.block, found.end),
        }
        self.selected(found.end, found.start);
    }

    /// Makes the input again, with the caret and selection as they are.
    pub fn refocus(&mut self) {
        if self.focus.is_some() {
            self.generation += 1;
        }
    }

    /// Replaces one match, as a step of its own. Returns false for one that
    /// formatting runs through, which is left alone.
    pub fn replace(&mut self, found: Match, with: &str) -> bool {
        if !found.whole || self.matched(found).is_none() {
            return false;
        }
        self.record();
        self.splice(found, &one_line(with));
        true
    }

    /// Replaces every unbroken match as one step, and returns how many there were.
    pub fn replace_all(&mut self, query: &str, with: &str) -> usize {
        let mut found = self.find(query);
        found.retain(|each| each.whole);
        if found.is_empty() {
            return 0;
        }
        self.record();
        let with = one_line(with);
        // From the end, so the matches still to do stay where they were.
        for each in found.iter().rev() {
            self.splice(*each, &with);
        }
        found.len()
    }

    /// The text a match covers, if it still names some.
    fn matched(&self, found: Match) -> Option<&str> {
        let block = &self.blocks[self.index(found.block)?];
        block.field(found.cell).get(found.start..found.end)
    }

    fn splice(&mut self, found: Match, with: &str) {
        let Some(index) = self.index(found.block) else {
            return;
        };
        let mut text = self.blocks[index].field(found.cell).to_string();
        text.replace_range(found.start..found.end, with);
        let length = text.len();
        self.blocks[index].set_field(found.cell, text);
        if let Some(focus) = &mut self.focus {
            if focus.block == found.block && focus.cell == found.cell {
                focus.caret = (found.start + with.len()).min(length);
                focus.anchor = focus.caret;
            }
        }
        self.reach = None;
        self.slash = None;
        self.generation += 1;
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}
