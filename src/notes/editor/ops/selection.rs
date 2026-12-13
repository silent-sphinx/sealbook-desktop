//! A selection that can run across blocks, which the text input of one block
//! cannot hold. While it exists nothing is being typed in, so the keys go here
//! instead.

use std::ops::Range;

use super::{doc, Block, BlockKind, Focus, Mark, NoteEditor, Press, Side};
use crate::notes::editor::runs::Runs;
use crate::notes::editor::shown::Shown;

/// A place between two characters of a block's text as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub block: u64,
    pub at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The end that stays where the selection began.
    anchor: Point,
    head: Point,
    /// Takes in all of each block it reaches, as the keys for blocks select.
    whole: bool,
}

impl Span {
    pub(super) fn blocks(anchor: u64, head: u64) -> Self {
        let edge = |block| Point { block, at: 0 };
        Self {
            anchor: edge(anchor),
            head: edge(head),
            whole: true,
        }
    }

    pub(super) fn start_block(self) -> u64 {
        self.anchor.block
    }
}

/// The selected blocks, by place in the note, and how far into the first and
/// last the selection goes.
struct Reach {
    first: usize,
    from: usize,
    last: usize,
    to: usize,
}

/// The shown text of a block that takes text, and one character for any other.
fn length(block: &Block) -> usize {
    if block.kind.is_text() {
        Shown::of(block).text.len()
    } else {
        1
    }
}

fn runs_of(block: &Block) -> Runs {
    Runs::new(&block.inline())
}

impl NoteEditor {
    pub fn blocks_selected(&self) -> bool {
        self.span
            .is_some_and(|span| span.whole || span.anchor != span.head)
    }

    fn reach_of_span(&self) -> Option<Reach> {
        let span = self.span.filter(|_| self.blocks_selected())?;
        let place = |point: Point| Some((self.index(point.block)?, point.at));
        let (anchor, head) = (place(span.anchor)?, place(span.head)?);
        let (start, end) = (anchor.min(head), anchor.max(head));
        Some(if span.whole {
            Reach {
                first: start.0,
                from: 0,
                last: end.0,
                to: length(&self.blocks[end.0]),
            }
        } else {
            Reach {
                first: start.0,
                from: start.1,
                last: end.0,
                to: end.1,
            }
        })
    }

    /// Which part of the block at `index` is selected. A photo, table or divider
    /// that is reached at all is selected whole.
    fn part(&self, reach: &Reach, index: usize) -> Option<Range<usize>> {
        if !(reach.first..=reach.last).contains(&index) {
            return None;
        }
        let length = length(&self.blocks[index]);
        if !self.blocks[index].kind.is_text() {
            return Some(0..length);
        }
        let from = if index == reach.first { reach.from } else { 0 };
        let to = if index == reach.last {
            reach.to
        } else {
            length
        };
        Some(from.min(length)..to.min(length))
    }

    /// The selected part of each block, by id.
    pub fn selected_parts(&self) -> Vec<(u64, Range<usize>)> {
        let Some(reach) = self.reach_of_span() else {
            return Vec::new();
        };
        (reach.first..=reach.last)
            .filter_map(|index| Some((self.blocks[index].id, self.part(&reach, index)?)))
            .collect()
    }

    /// Selects from one place in the text to another. The two may be the same,
    /// which is a drag that has yet to select anything.
    pub fn select_text(&mut self, anchor: Point, head: Point) {
        if self.index(anchor.block).is_none() || self.index(head.block).is_none() {
            return;
        }
        // First, as leaving the block being typed in respells it.
        self.blur();
        self.span = Some(Span {
            anchor,
            head,
            whole: false,
        });
    }

    /// Where a selection going on from here starts: the end that stays put, or
    /// the caret.
    pub fn anchor_point(&self) -> Option<Point> {
        if let Some(span) = self.span {
            return Some(self.as_text(span).anchor);
        }
        let focus = self.focus.filter(|focus| focus.cell.is_none())?;
        let block = &self.blocks[self.index(focus.block)?];
        Some(Point {
            block: focus.block,
            at: Shown::of(block).shown_at(focus.anchor),
        })
    }

    /// A selection of whole blocks as one between two places in the text.
    fn as_text(&self, span: Span) -> Span {
        let (Some(anchor), Some(head)) =
            (self.index(span.anchor.block), self.index(span.head.block))
        else {
            return span;
        };
        if !span.whole {
            return span;
        }
        let end = |index: usize| length(&self.blocks[index]);
        let (from, to) = if anchor <= head {
            (0, end(head))
        } else {
            (end(anchor), 0)
        };
        Span {
            anchor: Point {
                at: from,
                ..span.anchor
            },
            head: Point {
                at: to,
                ..span.head
            },
            whole: false,
        }
    }

    /// Selects every block, as the second select-all in a block does.
    pub fn select_all_blocks(&mut self) {
        let (Some(first), Some(last)) = (self.blocks.first(), self.blocks.last()) else {
            return;
        };
        self.span = Some(Span::blocks(first.id, last.id));
        self.blur();
    }

    /// Selects all of one block.
    pub fn select_block(&mut self, id: u64) {
        if self.index(id).is_some() {
            self.span = Some(Span::blocks(id, id));
            self.blur();
        }
    }

    /// Takes the block being typed in, and the one beside it, into the selection,
    /// or moves the selection's far end one block.
    pub fn extend_blocks(&mut self, down: bool) {
        let Some(span) = self.span.or_else(|| {
            let block = self.focus?.block;
            Some(Span::blocks(block, block))
        }) else {
            return;
        };
        let Some(at) = self.index(span.head.block) else {
            return;
        };
        let last = self.blocks.len() - 1;
        let mut next = span;
        if span.whole {
            let to = if down {
                (at + 1).min(last)
            } else {
                at.saturating_sub(1)
            };
            next.head.block = self.blocks[to].id;
        } else {
            // To the edge of this block first, and then of the one beyond.
            let edge = |index: usize| if down { length(&self.blocks[index]) } else { 0 };
            let to = match (span.head.at == edge(at), down) {
                (false, _) => at,
                (true, true) => (at + 1).min(last),
                (true, false) => at.saturating_sub(1),
            };
            next.head = Point {
                block: self.blocks[to].id,
                at: edge(to),
            };
        }
        self.span = Some(next);
        self.blur();
    }

    /// Moves the selection's far end one character or word, over into the next
    /// block at the end of one.
    fn extend_text(&mut self, forward: bool, word: bool) {
        let Some(mut span) = self.span.map(|span| self.as_text(span)) else {
            return;
        };
        let Some(index) = self.index(span.head.block) else {
            return;
        };
        let text = if self.blocks[index].kind.is_text() {
            Shown::of(&self.blocks[index]).text
        } else {
            "\u{fffc}".to_string()
        };
        let at = super::boundary(&text, span.head.at);
        let step = if forward {
            step_over(text[at..].chars(), word)
        } else {
            step_over(text[..at].chars().rev(), word)
        };
        if step > 0 {
            span.head.at = if forward { at + step } else { at - step };
        } else {
            let beyond = if forward {
                index
                    .checked_add(1)
                    .filter(|next| *next < self.blocks.len())
            } else {
                index.checked_sub(1)
            };
            let Some(beyond) = beyond else { return };
            span.head = Point {
                block: self.blocks[beyond].id,
                at: if forward {
                    0
                } else {
                    length(&self.blocks[beyond])
                },
            };
        }
        self.span = Some(span);
    }

    pub fn clear_block_selection(&mut self) {
        self.span = None;
    }

    /// What is selected, as blocks of its own: across blocks, within the one
    /// being typed in, or within a cell.
    pub fn picked(&self) -> Vec<Block> {
        let paragraph = |runs: &Runs| {
            let text = doc::to_source(&runs.inline());
            Block::new(0, BlockKind::Paragraph, text)
        };
        if let Some(reach) = self.reach_of_span() {
            let whole = self.span.is_some_and(|span| span.whole);
            let several = reach.first != reach.last;
            let mut out = Vec::new();
            for index in reach.first..=reach.last {
                let block = &self.blocks[index];
                let Some(part) = self.part(&reach, index) else {
                    continue;
                };
                if whole || !block.kind.is_text() {
                    out.push(block.clone());
                } else if part.is_empty() {
                    // Only just reached, or an empty line among the rest.
                    if index != reach.first && index != reach.last {
                        out.push(block.clone());
                    }
                } else if block.kind.is_prose() {
                    let mut piece = paragraph(&runs_of(block).slice(part));
                    // Part of one line is text to go into another.
                    if several {
                        let text = piece.text;
                        piece = block.clone();
                        piece.text = text;
                    }
                    out.push(piece);
                } else {
                    let mut piece = block.clone();
                    piece.text = block.text[Shown::of(block).source_range(part)].to_string();
                    out.push(piece);
                }
            }
            return out;
        }
        let Some((focus, index)) = self.focus.zip(self.focused_index()) else {
            return Vec::new();
        };
        let block = &self.blocks[index];
        let source = block.field(focus.cell);
        let (from, to) = focus.range();
        let (from, to) = (super::boundary(source, from), super::boundary(source, to));
        if from == to {
            return Vec::new();
        }
        if matches!(block.kind, BlockKind::Code { .. }) {
            let mut piece = block.clone();
            piece.text = source[from..to].to_string();
            return vec![piece];
        }
        let shown = Shown::prose(source);
        let runs = Runs::new(&doc::parse_source(source));
        let part = shown.shown_at(from)..shown.shown_at(to);
        if part.is_empty() {
            return Vec::new();
        }
        vec![paragraph(&runs.slice(part))]
    }

    /// The selection as the markdown it would be saved as.
    #[cfg(test)]
    pub fn selected_markdown(&self) -> Option<String> {
        self.blocks_selected()
            .then(|| doc::to_markdown(&self.picked()))
    }

    /// Takes the selection out, leaving the caret where it was.
    pub fn delete_selected_blocks(&mut self) {
        if self.blocks_selected() {
            self.record();
            self.take_out();
        }
    }

    /// As [`Self::delete_selected_blocks`], as part of a larger step.
    fn take_out(&mut self) {
        let Some(reach) = self.reach_of_span() else {
            return;
        };
        let whole = self.span.is_some_and(|span| span.whole);
        self.span = None;
        self.slash = None;
        let (first, last) = (reach.first, reach.last);
        let typed = |index: usize| self.blocks[index].kind.is_text();
        if whole || (!typed(first) && !typed(last)) {
            self.blocks.drain(first..=last);
            self.normalise();
            let near = first.min(self.blocks.len() - 1);
            self.caret_near(near);
            self.generation += 1;
            return;
        }
        let from = reach.from;
        let caret = if self.blocks[first].kind.is_prose() && self.blocks[last].kind.is_prose() {
            let (mut kept, rest) = if first == last {
                runs_of(&self.blocks[first]).without(from..reach.to)
            } else {
                let opening = runs_of(&self.blocks[first]);
                let (kept, _) = opening.without(from..opening.len());
                (kept, runs_of(&self.blocks[last]).without(0..reach.to).1)
            };
            kept.append(rest);
            self.blocks[first].text = doc::to_source(&kept.inline());
            self.blocks.drain(first + 1..=last);
            Some((self.blocks[first].id, from))
        } else {
            // Code and prose do not run together, so each keeps what is left of it.
            let opening = typed(first).then_some((self.blocks[first].id, from));
            let closing = typed(last).then_some((self.blocks[last].id, 0));
            if first == last {
                self.cut_shown(first, from..reach.to);
            } else {
                self.cut_shown(first, from..usize::MAX);
                self.cut_shown(last, 0..reach.to);
                let start = first + usize::from(opening.is_some());
                let end = last + usize::from(closing.is_none());
                self.blocks.drain(start..end);
            }
            opening.or(closing)
        };
        self.normalise();
        if let Some((id, at)) = caret {
            self.focus_shown(id, at);
        }
        self.generation += 1;
    }

    /// Removes part of one block's text. Does nothing to a block without any.
    fn cut_shown(&mut self, index: usize, part: Range<usize>) {
        let block = &mut self.blocks[index];
        if block.kind.is_prose() {
            let (mut kept, rest) = runs_of(block).without(part);
            kept.append(rest);
            block.text = doc::to_source(&kept.inline());
        } else if block.kind.is_text() {
            let shown = Shown::of(block);
            let end = part.end.min(shown.text.len());
            let range = shown.source_range(part.start.min(end)..end);
            block.text.replace_range(range, "");
        }
    }

    /// Puts the caret in a block by its place in the text as it is drawn.
    pub fn focus_shown(&mut self, id: u64, at: usize) {
        let Some(index) = self.index(id) else { return };
        let caret = Shown::of(&self.blocks[index]).source_at(at);
        self.focus_block(id, Some(caret));
    }

    /// Replaces the selection with `text`, as typing over one in a text field does.
    pub fn type_over_blocks(&mut self, text: &str) {
        if !self.blocks_selected() {
            return;
        }
        self.record();
        self.clear_for_text();
        self.insert_at_caret(text);
        self.generation += 1;
    }

    /// Takes the selection out, leaving the caret in a block that takes text.
    fn clear_for_text(&mut self) {
        let whole = self.span.filter(|span| span.whole);
        let Some(reach) = self.reach_of_span().filter(|_| whole.is_some()) else {
            self.take_out();
            return;
        };
        let id = self.ids.next();
        self.blocks.splice(
            reach.first..=reach.last,
            [Block::new(id, BlockKind::Paragraph, String::new())],
        );
        self.span = None;
        self.slash = None;
        self.normalise();
        self.move_focus(id, 0);
    }

    fn insert_at_caret(&mut self, text: &str) {
        let Some((focus, index)) = self.focus.zip(self.focused_index()) else {
            return;
        };
        if focus.cell.is_none() {
            self.blocks[index].text.insert_str(focus.caret, text);
            self.place(focus.block, focus.caret + text.len());
        }
    }

    /// Puts pasted text where the caret or the selection is, as one step. With
    /// `plain` it is kept as it reads, and not as markdown.
    pub fn paste_over(&mut self, text: &str, plain: bool, now: std::time::Instant) {
        if !text.is_empty() {
            self.put(text, plain, now);
        }
    }

    /// Takes out what is selected, wherever it is.
    pub fn cut_selected(&mut self, now: std::time::Instant) {
        if self.blocks_selected() {
            self.delete_selected_blocks();
        } else {
            self.put("", false, now);
        }
    }

    /// Whether the caret is in code, where markdown is only text.
    pub fn in_code(&self) -> bool {
        !self.blocks_selected()
            && self
                .focused_index()
                .is_some_and(|index| matches!(self.blocks[index].kind, BlockKind::Code { .. }))
    }

    /// Whether what is selected is part of a block of code, and so not markdown.
    pub fn part_of_code(&self) -> bool {
        let whole = self.span.is_some_and(|span| span.whole);
        self.in_code()
            || (!whole
                && matches!(self.picked().as_slice(), [only] if !only.kind.is_prose() && only.kind.is_text()))
    }

    fn put(&mut self, text: &str, plain: bool, now: std::time::Instant) {
        let steps = self.history.steps();
        if self.blocks_selected() {
            self.record();
            self.clear_for_text();
        }
        let Some((focus, index)) = self.focus.zip(self.focused_index()) else {
            return;
        };
        self.history.pause();
        let field = self.blocks[index].field(focus.cell);
        let (from, to) = focus.range();
        let (from, to) = (super::boundary(field, from), super::boundary(field, to));
        let mut next = field.to_string();
        next.replace_range(from..to, text);
        self.plain = plain;
        self.typed(focus.block, &next, from + text.len(), now);
        self.plain = false;
        self.history.pause();
        self.history.join_since(steps);
        self.generation += 1;
    }

    /// Adds or removes a mark over the selection: off if all of it has the mark,
    /// and otherwise on.
    pub(super) fn mark_selected(&mut self, mark: Mark) {
        let parts = self.prose_parts();
        if parts.is_empty() {
            return;
        }
        let on = !self.has_mark(mark);
        self.record();
        for (index, part) in parts {
            let marked = runs_of(&self.blocks[index]).with_mark(part, mark, on);
            self.blocks[index].text = doc::to_source(&marked.inline());
        }
        self.generation += 1;
    }

    /// The selected prose that a mark can show on.
    fn prose_parts(&self) -> Vec<(usize, Range<usize>)> {
        let Some(reach) = self.reach_of_span() else {
            return Vec::new();
        };
        (reach.first..=reach.last)
            .filter(|index| self.blocks[*index].kind.is_prose())
            .filter_map(|index| Some((index, self.part(&reach, index)?)))
            .filter(|(index, part)| runs_of(&self.blocks[*index]).takes_marks(part.clone()))
            .collect()
    }

    /// The text being typed in and what of it is selected, if a mark can go there.
    pub(super) fn typed_part(&self) -> Option<(Runs, Range<usize>)> {
        let focus = self.focus?;
        let block = &self.blocks[self.focused_index()?];
        if focus.cell.is_none() && !block.kind.is_prose() {
            return None;
        }
        let source = block.field(focus.cell);
        let shown = Shown::prose(source);
        let (from, to) = focus.range();
        let part = shown.shown_at(from)..shown.shown_at(to);
        let runs = Runs::new(&doc::parse_source(source));
        runs.takes_marks(part.clone()).then_some((runs, part))
    }

    /// Whether a mark can be put on what is selected.
    pub fn takes_marks(&self) -> bool {
        !self.prose_parts().is_empty() || self.typed_part().is_some()
    }

    /// Whether all of the selection has `mark`.
    pub fn has_mark(&self, mark: Mark) -> bool {
        if let Some((runs, part)) = self.typed_part() {
            return runs.marked(part, mark);
        }
        let parts = self.prose_parts();
        !parts.is_empty()
            && parts
                .into_iter()
                .all(|(index, part)| runs_of(&self.blocks[index]).marked(part, mark))
    }

    /// The selection as one in the source of its block, for the link box. None
    /// if it runs over several blocks or none of it can be linked.
    pub fn link_focus(&self) -> Option<Focus> {
        let Some(reach) = self.reach_of_span() else {
            return self.focus;
        };
        let block = &self.blocks[reach.first];
        if reach.first != reach.last || !block.kind.is_prose() {
            return None;
        }
        let source = Shown::of(block).source_range(reach.from..reach.to);
        Some(Focus {
            caret: source.end,
            anchor: source.start,
            ..Focus::at(block.id, 0)
        })
    }

    /// Moves from the selection to a caret where `link_focus` says, so a link box
    /// has a block to come back to.
    pub fn take_caret(&mut self, focus: Focus) {
        if self.span.take().is_some() {
            self.move_focus(focus.block, focus.caret);
            self.selected(focus.caret, focus.anchor);
        }
    }

    /// Puts the caret in the text block at `index`, or the closest one before it
    /// and then after it.
    fn caret_near(&mut self, index: usize) {
        let takes = |block: &&Block| block.kind.is_text();
        let before = self.blocks[..=index].iter().rev().find(takes);
        let after = self.blocks[index..].iter().find(takes);
        let Some(block) = before.or(after) else {
            return;
        };
        let (id, end) = (block.id, block.text.len());
        self.move_focus(id, end);
    }

    /// Ends the selection with the caret at its start or end.
    fn collapse(&mut self, to_end: bool) {
        let Some(reach) = self.reach_of_span() else {
            return;
        };
        let whole = self.span.take().is_some_and(|span| span.whole);
        let (index, at) = if to_end {
            (reach.last, reach.to)
        } else {
            (reach.first, reach.from)
        };
        if whole || !self.blocks[index].kind.is_text() {
            self.caret_near(index);
        } else {
            self.focus_shown(self.blocks[index].id, at);
        }
    }

    /// The keys that mean something with a selection.
    pub(super) fn press_blocks(&mut self, press: Press) -> bool {
        if !self.blocks_selected() {
            self.span = None;
            return false;
        }
        let whole = self.span.is_some_and(|span| span.whole);
        match press {
            Press::Extend(Side::Up) => self.extend_blocks(false),
            Press::Extend(Side::Down) => self.extend_blocks(true),
            Press::Extend(Side::Left) => self.extend_text(false, false),
            Press::Extend(Side::Right) => self.extend_text(true, false),
            Press::ExtendWord { forward } => self.extend_text(forward, true),
            Press::SelectAll => self.select_all_blocks(),
            Press::DocStart { shift } => return self.jump(false, shift),
            Press::DocEnd { shift } => return self.jump(true, shift),
            Press::Mark(mark) => self.mark_selected(mark),
            Press::Backspace | Press::Delete => self.delete_selected_blocks(),
            Press::Up | Press::Left => self.collapse(false),
            Press::Enter { .. } if !whole => {
                let steps = self.history.steps();
                self.record();
                self.take_out();
                if let Some((focus, index)) = self.focus.zip(self.focused_index()) {
                    self.selected(focus.caret, focus.caret);
                    self.enter(index, false, false);
                    self.history.join_since(steps);
                }
            }
            Press::Down | Press::Right | Press::Escape | Press::Enter { .. } => self.collapse(true),
            _ => return false,
        }
        true
    }
}

/// How many bytes one character, or the rest of a word with any space before it,
/// takes up.
fn step_over(chars: impl Iterator<Item = char>, word: bool) -> usize {
    let mut length = 0;
    let mut in_word = false;
    for c in chars {
        if !word {
            return c.len_utf8();
        }
        let part = c.is_alphanumeric() || c == '_' || c == '\'';
        if in_word && !part {
            break;
        }
        in_word |= part;
        length += c.len_utf8();
    }
    length
}
