//! The row the keyboard is on in a list, shared by the screens with arrow-key navigation.

/// The keyboard's row. It is an id, so it follows its row when the list changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    id: Option<String>,
}

impl Cursor {
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub fn set(&mut self, id: &str) {
        self.id = Some(id.to_string());
    }

    pub fn take(&mut self) -> Option<String> {
        self.id.take()
    }

    pub fn clear(&mut self) {
        self.id = None;
    }

    /// Moves up or down, stopping at either end. With no row yet, either
    /// direction starts at the top. Does nothing on an empty list.
    pub fn step(&mut self, listed: &[String], delta: i32) {
        let Some(last) = listed.len().checked_sub(1) else {
            return;
        };
        let next = self
            .id()
            .and_then(|id| listed.iter().position(|each| each == id))
            .map_or(0, |at| at.saturating_add_signed(delta as isize).min(last));
        self.id = Some(listed[next].clone());
    }

    pub fn jump_to_first(&mut self, listed: &[String]) {
        self.id = listed.first().cloned();
    }

    pub fn jump_to_last(&mut self, listed: &[String]) {
        self.id = listed.last().cloned();
    }

    /// Lets go of a row that has left the list.
    pub fn keep(&mut self, listed: &[String]) {
        if self
            .id()
            .is_some_and(|id| !listed.iter().any(|row| row == id))
        {
            self.id = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn the_first_move_starts_at_the_top_whichever_way() {
        let listed = ids(&["a", "b", "c"]);
        let mut cursor = Cursor::default();
        cursor.step(&listed, -1);
        assert_eq!(cursor.id(), Some("a"));
        let mut cursor = Cursor::default();
        cursor.step(&listed, 1);
        assert_eq!(cursor.id(), Some("a"));
    }

    #[test]
    fn moving_stops_at_either_end() {
        let listed = ids(&["a", "b", "c"]);
        let mut cursor = Cursor::default();
        cursor.jump_to_first(&listed);
        cursor.step(&listed, -1);
        assert_eq!(cursor.id(), Some("a"));
        cursor.step(&listed, 1);
        cursor.step(&listed, 1);
        cursor.step(&listed, 1);
        assert_eq!(cursor.id(), Some("c"));
    }

    #[test]
    fn an_empty_list_leaves_the_cursor_alone() {
        let mut cursor = Cursor::default();
        cursor.step(&[], 1);
        assert_eq!(cursor.id(), None);
    }

    #[test]
    fn a_row_that_left_the_list_is_let_go() {
        let mut cursor = Cursor::default();
        cursor.set("b");
        cursor.keep(&ids(&["a", "b"]));
        assert_eq!(cursor.id(), Some("b"));
        cursor.keep(&ids(&["a"]));
        assert_eq!(cursor.id(), None);
    }
}
