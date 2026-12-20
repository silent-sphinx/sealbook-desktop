//! Jumping to a row by typing the start of its name.

use std::time::{Duration, Instant};

/// How long after a key the next one still adds to the same name.
const PAUSE: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct TypeAhead {
    typed: String,
    at: Option<Instant>,
}

impl TypeAhead {
    /// Whether a name is part way through being typed.
    pub fn is_active(&self, now: Instant) -> bool {
        self.at.is_some_and(|at| now.duration_since(at) < PAUSE)
    }

    /// Adds a key to the name, or starts a new one after a pause. False for a
    /// key that types nothing, such as an arrow.
    pub fn press(&mut self, text: &str, now: Instant) -> bool {
        // Slint gives keys without a character one from the private use area.
        let types = |c: char| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c);
        if text.is_empty() || !text.chars().all(types) {
            return false;
        }
        if !self.is_active(now) {
            self.typed.clear();
        }
        self.typed.push_str(&text.to_lowercase());
        self.at = Some(now);
        true
    }

    /// The row to go to from `current`. The same letter again steps through the
    /// names that start with it.
    pub fn find(&self, names: &[String], current: Option<usize>) -> Option<usize> {
        let first = self.typed.chars().next()?;
        let repeated = self.typed.chars().all(|c| c == first);
        let start = current.map_or(0, |at| if repeated { at + 1 } else { at });
        let search = |wanted: &str| {
            (0..names.len())
                .map(|step| (start + step) % names.len())
                .find(|at| names[*at].to_lowercase().starts_with(wanted))
        };
        search(&self.typed).or_else(|| search(first.encode_utf8(&mut [0; 4])).filter(|_| repeated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        ["Apple", "Banana", "berry", "Blue moon", "cherry"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn typing_narrows_to_a_name_and_a_pause_starts_again() {
        let now = Instant::now();
        let mut typed = TypeAhead::default();
        typed.press("b", now);
        assert_eq!(typed.find(&names(), None), Some(1));
        typed.press("L", now);
        assert_eq!(typed.find(&names(), Some(1)), Some(3));
        typed.press("x", now);
        assert_eq!(typed.find(&names(), Some(3)), None);
        assert!(!typed.is_active(now + PAUSE));
        typed.press("c", now + PAUSE);
        assert_eq!(typed.find(&names(), Some(3)), Some(4));
    }

    #[test]
    fn the_same_letter_steps_through_its_names_and_round_again() {
        let now = Instant::now();
        let mut typed = TypeAhead::default();
        let mut at = None;
        for expected in [1, 2, 3, 1] {
            typed.press("b", now);
            at = typed.find(&names(), at);
            assert_eq!(at, Some(expected));
        }
    }

    #[test]
    fn a_key_that_types_nothing_is_left_alone() {
        let mut typed = TypeAhead::default();
        for key in [
            slint::platform::Key::PageDown,
            slint::platform::Key::F5,
            slint::platform::Key::Shift,
            slint::platform::Key::Tab,
        ] {
            let key: slint::SharedString = key.into();
            assert!(!typed.press(&key, Instant::now()));
        }
        assert_eq!(typed.find(&names(), None), None);
    }
}
