//! A block's text as it is drawn, and where each character of it was written.

use std::ops::Range;

use super::doc::{self, Block, BlockKind};
use super::marks::boundary;
use super::runs::Runs;

/// The parts of `source` that name a link's target or a photo.
fn targets(source: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = source[from..].find("](") {
        let middle = from + found;
        let Some(close) = source[middle..].find(')') else {
            break;
        };
        let end = middle + close + 1;
        let image = source[..middle]
            .rfind('[')
            .filter(|&open| source[..open].ends_with('!'));
        out.push(image.map_or(middle, |open| open - 1)..end);
        from = end;
    }
    out
}

/// Where in `source` each character of `shown` was written, in order.
fn align(source: &str, shown: &str, skip: &[Range<usize>]) -> Option<Vec<Range<usize>>> {
    let mut from = 0;
    shown
        .chars()
        .map(|wanted| {
            let at = source[from..]
                .char_indices()
                .map(|(at, c)| (from + at, c))
                .find(|&(at, c)| c == wanted && !skip.iter().any(|range| range.contains(&at)))?
                .0;
            let escaped =
                wanted.is_ascii_punctuation() && at > from && source[..at].ends_with('\\');
            from = at + wanted.len_utf8();
            Some(if escaped { at - 1 } else { at }..from)
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub text: String,
    /// The source of each character, or `None` if the two could not be lined up.
    spans: Option<Vec<Range<usize>>>,
    source_len: usize,
}

impl Shown {
    /// Inline markdown as it reads, without its marks.
    pub fn prose(source: &str) -> Self {
        let text = Runs::new(&doc::parse_source(source)).text();
        let spans = align(source, &text, &targets(source)).or_else(|| align(source, &text, &[]));
        Self {
            text,
            spans,
            source_len: source.len(),
        }
    }

    /// Code as `highlight` draws it: tabs widened, and a space on each empty
    /// line to keep its height.
    pub fn code(source: &str) -> Self {
        let mut text = String::with_capacity(source.len());
        let mut spans = Vec::with_capacity(source.len());
        let body = source.trim_end_matches('\n');
        let mut at = 0;
        for (index, line) in body.split('\n').enumerate() {
            if index > 0 {
                text.push('\n');
                spans.push(at - 1..at);
            }
            if line.is_empty() {
                text.push(' ');
                spans.push(at..at);
            }
            for (offset, c) in line.char_indices() {
                let from = at + offset;
                let span = from..from + c.len_utf8();
                if c == '\t' {
                    text.push_str("    ");
                    spans.extend(std::iter::repeat_n(span, 4));
                } else {
                    text.push(c);
                    spans.push(span);
                }
            }
            at += line.len() + 1;
        }
        Self {
            text,
            spans: Some(spans),
            source_len: source.len(),
        }
    }

    pub fn of(block: &Block) -> Self {
        match block.kind {
            BlockKind::Code { .. } => Self::code(&block.text),
            _ if block.kind.is_text() => Self::prose(&block.text),
            _ => Self::default(),
        }
    }

    pub fn spans(&self) -> Option<&[Range<usize>]> {
        self.spans.as_deref()
    }

    /// Which character starts at `at`, and which comes after the last.
    pub fn index_of(&self, at: usize) -> usize {
        self.text[..boundary(&self.text, at)].chars().count()
    }

    fn offset_of(&self, index: usize) -> usize {
        self.text
            .char_indices()
            .nth(index)
            .map_or(self.text.len(), |(at, _)| at)
    }

    /// The caret's place in the source for one after the character before `at`.
    pub fn source_at(&self, at: usize) -> usize {
        let index = self.index_of(at);
        let Some(spans) = &self.spans else {
            return self.source_len;
        };
        match index.checked_sub(1) {
            Some(before) => spans[before].end,
            None => 0,
        }
    }

    /// The source that shows as `range`, with no mark around it.
    pub fn source_range(&self, range: Range<usize>) -> Range<usize> {
        let (from, to) = (self.index_of(range.start), self.index_of(range.end));
        match &self.spans {
            Some(spans) if from < to => spans[from].start..spans[to - 1].end,
            _ => {
                let at = self.source_at(range.start);
                at..at
            }
        }
    }

    /// The place in the shown text of a caret at `at` in the source.
    pub fn shown_at(&self, at: usize) -> usize {
        let Some(spans) = &self.spans else {
            return self.text.len();
        };
        self.offset_of(spans.partition_point(|span| span.end <= at && span.start < at.max(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carets_go_between_what_is_shown_and_what_is_written() {
        let shown = Shown::prose("a **bold** [link](https://e.com/) \\*z");
        assert_eq!(shown.text, "a bold link *z");
        // Before the b, and after the d.
        assert_eq!(shown.source_range(2..6), 4..8);
        assert_eq!(shown.source_at(6), 8);
        assert_eq!(shown.source_at(0), 0);
        assert_eq!(shown.shown_at(4), 2);
        assert_eq!(shown.shown_at(3), 2, "inside the opening mark");
        assert_eq!(shown.shown_at(8), 6);
        assert_eq!(shown.shown_at(10), 6, "past the closing mark");
        assert_eq!(shown.shown_at(0), 0);
        assert_eq!(shown.shown_at(999), shown.text.len());
    }

    #[test]
    fn text_of_more_than_one_byte_keeps_its_places() {
        let shown = Shown::prose("é **ü** 🦭");
        assert_eq!(shown.text, "é ü 🦭");
        for (at, _) in shown.text.char_indices() {
            assert_eq!(shown.shown_at(shown.source_at(at)), at);
        }
    }

    #[test]
    fn code_shows_its_tabs_and_empty_lines() {
        let shown = Shown::code("a\n\n\tb\n");
        assert_eq!(shown.text, "a\n \n    b");
        let b = shown.text.len() - 1;
        assert_eq!(shown.source_range(b..b + 1), 4..5);
        assert_eq!(shown.source_at(b), 4);
        assert_eq!(shown.shown_at(4), b);
        assert_eq!(Shown::code("").text, " ");
    }
}
