//! Ticking several rows of a list, shared by the screens that act on them at once.

use std::collections::HashSet;

/// The ticked rows, and the one a Shift click extends from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub picked: HashSet<String>,
    anchor: Option<String>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Where the next Shift click starts when nothing is ticked and no row is
    /// open, such as the row last opened.
    pub fn start_from(&mut self, id: &str) {
        self.anchor = Some(id.to_string());
    }

    /// A press that ticks. With nothing ticked, the open row is where the
    /// selection starts: Shift takes the run to the pressed row, Ctrl/Cmd the two.
    pub fn press(&mut self, listed: &[String], open: Option<&str>, id: &str, shift: bool) {
        if self.picked.is_empty() {
            let open = open
                .filter(|open| *open != id && listed.iter().any(|row| row == open))
                .map(str::to_string);
            if let Some(open) = open {
                self.picked.insert(open.clone());
                self.anchor = Some(open);
            }
        }
        let at = |wanted: &str| listed.iter().position(|row| row == wanted);
        let range = self
            .anchor
            .as_deref()
            .filter(|_| shift)
            .and_then(|anchor| Some((at(anchor)?, at(id)?)));
        match range {
            Some((from, to)) => {
                let run = from.min(to)..=from.max(to);
                self.picked.extend(listed[run].iter().cloned());
            }
            None => {
                if !self.picked.remove(id) {
                    self.picked.insert(id.to_string());
                }
                self.anchor = Some(id.to_string());
            }
        }
    }

    /// Moves the end of the run a Shift arrow is making from one row to another,
    /// so going back shortens it. Other ticked rows stay ticked.
    pub fn stretch(&mut self, listed: &[String], from: &str, to: &str) {
        let at = |wanted: &str| listed.iter().position(|row| row == wanted);
        let anchor = match self.anchor.take() {
            Some(anchor) if !self.picked.is_empty() && at(&anchor).is_some() => anchor,
            _ => from.to_string(),
        };
        if let (Some(start), Some(old), Some(new)) = (at(&anchor), at(from), at(to)) {
            for id in &listed[start.min(old)..=start.max(old)] {
                self.picked.remove(id);
            }
            self.picked
                .extend(listed[start.min(new)..=start.max(new)].iter().cloned());
        }
        self.anchor = Some(anchor);
    }

    /// Ticks every row, or unticks them when they all are.
    pub fn toggle_all(&mut self, listed: &[String]) {
        if !listed.is_empty() && listed.iter().all(|id| self.picked.contains(id)) {
            self.clear();
        } else {
            self.picked = listed.iter().cloned().collect();
        }
    }

    /// Unticks rows that have left the view.
    pub fn keep(&mut self, listed: &[String]) {
        let present: HashSet<&String> = listed.iter().collect();
        self.picked.retain(|id| present.contains(id));
        if self.picked.is_empty() {
            self.anchor = None;
        }
    }

    /// The ticked ids in the order they are listed.
    pub fn ordered(&self, listed: &[String]) -> Vec<String> {
        listed
            .iter()
            .filter(|id| self.picked.contains(*id))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_selection_starts_from_the_open_row() {
        let listed = ids(&["a", "b", "c", "d"]);
        let mut run = Selection::default();
        run.press(&listed, Some("a"), "c", true);
        assert_eq!(run.ordered(&listed), ids(&["a", "b", "c"]));
        let mut pair = Selection::default();
        pair.press(&listed, Some("a"), "c", false);
        assert_eq!(pair.ordered(&listed), ids(&["a", "c"]));
        pair.press(&listed, Some("a"), "d", true);
        assert_eq!(pair.ordered(&listed), ids(&["a", "c", "d"]));
    }

    #[test]
    fn a_shift_click_starts_from_the_row_last_opened() {
        let listed = ids(&["a", "b", "c", "d"]);
        let mut selection = Selection::default();
        selection.start_from("d");
        selection.press(&listed, None, "b", true);
        assert_eq!(selection.ordered(&listed), ids(&["b", "c", "d"]));
    }

    #[test]
    fn a_stretched_run_grows_shrinks_and_turns_round() {
        let listed = ids(&["a", "b", "c", "d", "e"]);
        let mut selection = Selection::default();
        selection.stretch(&listed, "b", "c");
        selection.stretch(&listed, "c", "d");
        assert_eq!(selection.ordered(&listed), ids(&["b", "c", "d"]));
        selection.stretch(&listed, "d", "c");
        assert_eq!(selection.ordered(&listed), ids(&["b", "c"]));
        selection.stretch(&listed, "c", "a");
        assert_eq!(selection.ordered(&listed), ids(&["a", "b"]));
    }

    #[test]
    fn select_all_toggles_and_hidden_rows_drop_out() {
        let listed = ids(&["a", "b"]);
        let mut selection = Selection::default();
        selection.toggle_all(&listed);
        assert_eq!(selection.picked.len(), 2);
        selection.keep(&ids(&["b"]));
        assert_eq!(selection.ordered(&listed), ids(&["b"]));
        selection.toggle_all(&ids(&["b"]));
        assert!(selection.is_empty());
    }
}
