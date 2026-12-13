//! Inline content as a flat list of styled runs, so a selection can be cut,
//! joined and marked at any character without splitting a formatting mark.

use std::ops::Range;

use sealbook_core::markdown::Inline;

use super::marks::Mark;

#[derive(Clone, Debug, PartialEq)]
enum Content {
    Text(String),
    Code(String),
    Break,
    Photo { id: String, alt: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Run {
    content: Content,
    style: Style,
}

impl Run {
    /// How many bytes of the shown text it is. A photo is drawn apart from the text.
    fn len(&self) -> usize {
        match &self.content {
            Content::Text(text) | Content::Code(text) => text.len(),
            Content::Break => 1,
            Content::Photo { .. } => 0,
        }
    }

    fn piece(&self, range: Range<usize>) -> Self {
        let content = match &self.content {
            Content::Text(text) => Content::Text(text[range].to_string()),
            Content::Code(text) => Content::Code(text[range].to_string()),
            whole => whole.clone(),
        };
        Self {
            content,
            style: self.style.clone(),
        }
    }

    fn has(&self, mark: Mark) -> bool {
        match mark {
            Mark::Bold => self.style.bold,
            Mark::Italic => self.style.italic,
            Mark::Strike => self.style.strike,
            Mark::Code => matches!(self.content, Content::Code(_)),
        }
    }

    fn set(&mut self, mark: Mark, on: bool) {
        match mark {
            Mark::Bold => self.style.bold = on,
            Mark::Italic => self.style.italic = on,
            Mark::Strike => self.style.strike = on,
            Mark::Code => {
                if let Content::Text(text) | Content::Code(text) = &mut self.content {
                    let text = std::mem::take(text);
                    self.content = if on {
                        Content::Code(text)
                    } else {
                        Content::Text(text)
                    };
                }
            }
        }
    }

    /// Whether a mark can show on it. One on a break or only spaces cannot, and
    /// must not decide whether the rest of a selection is marked.
    fn takes_marks(&self) -> bool {
        match &self.content {
            Content::Text(text) | Content::Code(text) => !text.trim().is_empty(),
            Content::Break | Content::Photo { .. } => false,
        }
    }
}

/// Offsets are bytes into the shown text: [`Runs::text`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Runs(Vec<Run>);

impl Runs {
    pub fn new(nodes: &[Inline]) -> Self {
        fn walk(nodes: &[Inline], style: &Style, out: &mut Vec<Run>) {
            for node in nodes {
                let mut inner = style.clone();
                let (content, children) = match node {
                    Inline::Text { text } => (Some(Content::Text(text.clone())), None),
                    Inline::Code { text } => (Some(Content::Code(text.clone())), None),
                    Inline::Break => (Some(Content::Break), None),
                    Inline::Image { attachment_id, alt } => {
                        let photo = Content::Photo {
                            id: attachment_id.clone(),
                            alt: alt.clone(),
                        };
                        (Some(photo), None)
                    }
                    Inline::Strong { children } => {
                        inner.bold = true;
                        (None, Some(children))
                    }
                    Inline::Em { children } => {
                        inner.italic = true;
                        (None, Some(children))
                    }
                    Inline::Strike { children } => {
                        inner.strike = true;
                        (None, Some(children))
                    }
                    Inline::Link { href, children } => {
                        inner.link = Some(href.clone());
                        (None, Some(children))
                    }
                };
                if let Some(children) = children {
                    walk(children, &inner, out);
                }
                if let Some(content) = content {
                    out.push(Run {
                        content,
                        style: inner,
                    });
                }
            }
        }
        let mut out = Vec::new();
        walk(nodes, &Style::default(), &mut out);
        Self(out)
    }

    pub fn len(&self) -> usize {
        self.0.iter().map(Run::len).sum()
    }

    /// The text as it reads, with every mark left out.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.len());
        for run in &self.0 {
            match &run.content {
                Content::Text(text) | Content::Code(text) => out.push_str(text),
                Content::Break => out.push('\n'),
                Content::Photo { .. } => {}
            }
        }
        out
    }

    /// The runs within `range`. A photo at either end is kept only with `edges`,
    /// so cutting text out never takes a photo that merely touches it.
    fn cut(&self, range: Range<usize>, edges: bool) -> Self {
        let mut out = Vec::new();
        let mut at = 0;
        for run in &self.0 {
            let span = at..at + run.len();
            at = span.end;
            if matches!(run.content, Content::Photo { .. }) {
                let inside = range.start < span.start && span.start < range.end;
                let touching = range.start <= span.start && span.start <= range.end;
                if inside || (edges && touching) {
                    out.push(run.clone());
                }
                continue;
            }
            let from = span.start.max(range.start);
            let to = span.end.min(range.end);
            if from < to {
                out.push(run.piece(from - span.start..to - span.start));
            }
        }
        Self(out)
    }

    pub fn slice(&self, range: Range<usize>) -> Self {
        let whole = range.start == 0 && range.end >= self.len();
        self.cut(range, whole)
    }

    /// What is left before and after `range` once it is taken out.
    pub fn without(&self, range: Range<usize>) -> (Self, Self) {
        if range.start == 0 && range.end >= self.len() && !range.is_empty() {
            return Default::default();
        }
        let before = self.cut(0..range.start, true);
        (before, self.cut(range.end..self.len(), !range.is_empty()))
    }

    pub fn append(&mut self, mut other: Self) {
        self.0.append(&mut other.0);
    }

    /// Whether everything in `range` that can carry `mark` does.
    pub fn marked(&self, range: Range<usize>, mark: Mark) -> bool {
        let inside = self.cut(range, false);
        let mut taking = inside.0.iter().filter(|run| run.takes_marks()).peekable();
        taking.peek().is_some() && taking.all(|run| run.has(mark))
    }

    /// Whether `range` holds anything a mark can show on.
    pub fn takes_marks(&self, range: Range<usize>) -> bool {
        self.cut(range, false).0.iter().any(Run::takes_marks)
    }

    pub fn with_mark(&self, range: Range<usize>, mark: Mark, on: bool) -> Self {
        let text = self.text();
        // A marker has to hug its text to count, so edge spaces stay outside it.
        let inside = &text[range.clone()];
        let from = range.start + (inside.len() - inside.trim_start().len());
        let to = range.end - (inside.len() - inside.trim_end().len());
        if from >= to {
            return self.clone();
        }
        let (mut out, after) = self.split_around(from..to);
        let mut middle = self.cut(from..to, false);
        middle.0.iter_mut().for_each(|run| run.set(mark, on));
        out.append(middle);
        out.append(after);
        out
    }

    /// The runs either side of `range`, photos at its edges included.
    fn split_around(&self, range: Range<usize>) -> (Self, Self) {
        (
            self.cut(0..range.start, true),
            self.cut(range.end..self.len(), true),
        )
    }

    /// The link at a character, as a click on it finds.
    pub fn link_at(&self, at: usize) -> Option<&str> {
        let mut end = 0;
        self.0
            .iter()
            .find(|run| {
                end += run.len();
                at < end
            })
            .and_then(|run| run.style.link.as_deref())
    }

    /// The stretches of shown text that are bold, italic or code, for laying out.
    pub fn stretches(&self) -> Vec<(Range<usize>, Vec<Mark>)> {
        let mut at = 0;
        self.0
            .iter()
            .filter_map(|run| {
                let range = at..at + run.len();
                at = range.end;
                let marks: Vec<Mark> = [Mark::Bold, Mark::Italic, Mark::Code]
                    .into_iter()
                    .filter(|mark| run.has(*mark))
                    .collect();
                (!marks.is_empty() && !range.is_empty()).then_some((range, marks))
            })
            .collect()
    }

    /// The tree for these runs, with neighbours that share a mark under one node.
    pub fn inline(&self) -> Vec<Inline> {
        fn same(runs: &[Run], alike: impl Fn(&Run) -> bool) -> (&[Run], &[Run]) {
            let length = runs.iter().take_while(|run| alike(run)).count();
            runs.split_at(length)
        }
        fn leaf(run: &Run) -> Inline {
            match &run.content {
                Content::Text(text) => Inline::Text { text: text.clone() },
                Content::Code(text) => Inline::Code { text: text.clone() },
                Content::Break => Inline::Break,
                Content::Photo { id, alt } => Inline::Image {
                    attachment_id: id.clone(),
                    alt: alt.clone(),
                },
            }
        }
        /// Peels one kind of mark off at a time, the link outermost.
        fn build(mut runs: &[Run], level: usize) -> Vec<Inline> {
            let mut out = Vec::new();
            while let Some(first) = runs.first() {
                if level == 4 {
                    out.push(leaf(first));
                    runs = &runs[1..];
                    continue;
                }
                let has = |run: &Run| match level {
                    0 => run.style.link.is_some(),
                    1 => run.style.bold,
                    2 => run.style.italic,
                    _ => run.style.strike,
                };
                let on = has(first);
                let (group, rest) = same(runs, |run| {
                    has(run) == on && (level > 0 || run.style.link == first.style.link)
                });
                runs = rest;
                let children = build(group, level + 1);
                match (on, level) {
                    (false, _) => out.extend(children),
                    (true, 0) => out.push(Inline::Link {
                        href: first.style.link.clone().unwrap_or_default(),
                        children,
                    }),
                    (true, 1) => out.push(Inline::Strong { children }),
                    (true, 2) => out.push(Inline::Em { children }),
                    (true, _) => out.push(Inline::Strike { children }),
                }
            }
            out
        }
        build(&self.joined(), 0)
    }

    /// Neighbouring runs of the same style as one, so cutting and joining text
    /// does not leave `**a****b**` behind.
    fn joined(&self) -> Vec<Run> {
        let mut out: Vec<Run> = Vec::new();
        for run in self
            .0
            .iter()
            .filter(|run| run.len() > 0 || matches!(run.content, Content::Photo { .. }))
        {
            if let Some(last) = out.last_mut().filter(|last| last.style == run.style) {
                match (&mut last.content, &run.content) {
                    (Content::Text(a), Content::Text(b)) | (Content::Code(a), Content::Code(b)) => {
                        a.push_str(b);
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(run.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::editor::doc::{parse_source, to_source};

    fn runs(source: &str) -> Runs {
        Runs::new(&parse_source(source))
    }

    fn spelled(runs: &Runs) -> String {
        to_source(&runs.inline())
    }

    #[test]
    fn runs_rebuild_the_text_they_came_from() {
        for source in [
            "plain",
            "a **b** c",
            "***x*** and ~~y~~",
            "**[a](https://e.com/)** `co*de` end",
            "one\ntwo",
            "a ![p](attachment:1) b",
        ] {
            // As core spells it, which puts a link outside its marks.
            assert_eq!(
                spelled(&runs(source)),
                to_source(&parse_source(source)),
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_slice_keeps_the_marks_it_cuts_through() {
        let all = runs("one **two three** four");
        assert_eq!(all.text(), "one two three four");
        assert_eq!(spelled(&all.slice(2..7)), "e **two**");
        let (mut left, right) = all.without(2..10);
        assert_eq!(
            (spelled(&left), spelled(&right)),
            ("on".into(), "**ree** four".into())
        );
        left.append(right);
        assert_eq!(spelled(&left), "on**ree** four");
    }

    #[test]
    fn joining_text_of_one_style_leaves_one_mark() {
        let all = runs("**a long word**");
        let (mut left, right) = all.without(1..6);
        left.append(right);
        assert_eq!(spelled(&left), "**a word**");
    }

    #[test]
    fn a_mark_goes_over_mixed_text_and_comes_off_all_of_it() {
        let all = runs("one **two** three");
        assert!(!all.marked(0..13, Mark::Bold));
        assert!(all.marked(4..7, Mark::Bold));
        let on = all.with_mark(0..13, Mark::Bold, true);
        assert_eq!(spelled(&on), "**one two three**");
        assert_eq!(
            spelled(&on.with_mark(0..13, Mark::Bold, false)),
            "one two three"
        );
        assert_eq!(
            spelled(&all.with_mark(5..6, Mark::Bold, false)),
            "one **t**w**o** three"
        );
    }

    #[test]
    fn edge_spaces_stay_outside_a_mark_and_spaces_alone_take_none() {
        let all = runs("a word here");
        assert_eq!(
            spelled(&all.with_mark(1..7, Mark::Strike, true)),
            "a ~~word~~ here"
        );
        assert_eq!(all.with_mark(1..2, Mark::Bold, true), all);
        assert!(!all.takes_marks(1..2));
    }

    #[test]
    fn text_beside_a_photo_can_go_without_taking_it() {
        let all = runs("ab![p](attachment:1)cd");
        let (mut left, right) = all.without(2..4);
        left.append(right);
        assert_eq!(spelled(&left), "ab![p](attachment:1)");
        let (left, right) = all.without(1..3);
        assert_eq!((spelled(&left), spelled(&right)), ("a".into(), "d".into()));
    }

    #[test]
    fn a_link_is_found_by_the_character_under_the_pointer() {
        let all = runs("see [docs](https://e.com/) now");
        assert_eq!(all.link_at(3), None);
        assert_eq!(all.link_at(4), Some("https://e.com/"));
        assert_eq!(all.link_at(7), Some("https://e.com/"));
        assert_eq!(all.link_at(8), None);
    }
}
