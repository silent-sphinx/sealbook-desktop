//! Undo and redo, as copies of the whole note. A run of typing in one block
//! counts as one step until it pauses.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const TYPING_PAUSE: Duration = Duration::from_secs(1);
const LIMIT: usize = 200;

#[derive(Debug)]
pub struct History<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    /// The block being typed in, and when it last was.
    typing: Option<(u64, Instant)>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            typing: None,
        }
    }
}

impl<T> History<T> {
    /// Keeps `before` as a step to return to, ahead of a change.
    pub fn record(&mut self, before: T) {
        self.typing = None;
        self.push(before);
    }

    /// As [`Self::record`] for a keystroke, which joins the step before it if
    /// that was typing in the same block moments ago.
    pub fn record_typing(&mut self, block: u64, now: Instant, before: impl FnOnce() -> T) {
        let continues = self.typing.is_some_and(|(last, at)| {
            last == block && now.saturating_duration_since(at) < TYPING_PAUSE
        });
        if continues {
            self.redo.clear();
        } else {
            self.push(before());
        }
        self.typing = Some((block, now));
    }

    fn push(&mut self, before: T) {
        if self.undo.len() == LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
        self.redo.clear();
    }

    /// Ends a run of typing, so what comes next is a step of its own.
    pub fn pause(&mut self) {
        self.typing = None;
    }

    /// How many steps there are to undo, for [`Self::join_since`].
    pub fn steps(&self) -> usize {
        self.undo.len()
    }

    /// Makes one step of everything recorded since there were `steps`.
    pub fn join_since(&mut self, steps: usize) {
        self.undo.truncate(steps + 1);
    }

    pub fn undo(&mut self, current: T) -> Option<T> {
        let previous = self.undo.pop_back()?;
        self.typing = None;
        self.redo.push(current);
        Some(previous)
    }

    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        self.typing = None;
        self.undo.push_back(current);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_one_step_until_it_pauses_or_moves() {
        let mut history = History::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        history.record_typing(1, at(0), || "a");
        history.record_typing(1, at(500), || "ab");
        history.record_typing(1, at(900), || "abc");
        history.record_typing(1, at(2000), || "abcd");
        history.record_typing(2, at(2100), || "other");
        assert_eq!(history.undo("end"), Some("other"));
        assert_eq!(history.undo("other"), Some("abcd"));
        assert_eq!(history.undo("abcd"), Some("a"));
        assert_eq!(history.undo("a"), None);
        assert_eq!(history.redo("a"), Some("abcd"));
    }

    #[test]
    fn a_new_change_drops_what_was_undone() {
        let mut history = History::default();
        history.record(1);
        assert_eq!(history.undo(2), Some(1));
        history.record_typing(1, Instant::now(), || 3);
        assert_eq!(history.redo(4), None);
    }

    #[test]
    fn old_steps_fall_off_the_end() {
        let mut history = History::default();
        for step in 0..LIMIT + 5 {
            history.record(step);
        }
        let mut oldest = 0;
        while let Some(step) = history.undo(0) {
            oldest = step;
        }
        assert_eq!(oldest, 5);
    }
}
