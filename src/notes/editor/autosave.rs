//! When the open note is written, after the web's autosaver: once typing
//! pauses, and every few seconds while it does not. The vault takes writes in
//! order and keeps them until they are sent, so this only decides when.

use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_millis(600);
const LONGEST: Duration = Duration::from_millis(3000);

#[derive(Debug, Default)]
pub struct Autosave {
    /// When the oldest and newest unwritten edits were made.
    waiting: Option<(Instant, Instant)>,
}

impl Autosave {
    pub fn touch(&mut self, now: Instant) {
        let first = self.waiting.map_or(now, |(first, _)| first);
        self.waiting = Some((first, now));
    }

    /// How long until the write is due, or `None` with nothing waiting.
    pub fn due_in(&self, now: Instant) -> Option<Duration> {
        let (first, last) = self.waiting?;
        Some(
            (last + IDLE)
                .min(first + LONGEST)
                .saturating_duration_since(now),
        )
    }

    pub fn clear(&mut self) {
        self.waiting = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    #[test]
    fn nothing_waits_until_something_changes() {
        assert_eq!(Autosave::default().due_in(Instant::now()), None);
    }

    #[test]
    fn a_write_waits_for_typing_to_stop() {
        let start = Instant::now();
        let mut save = Autosave::default();
        save.touch(start);
        assert_eq!(save.due_in(start + ms(500)), Some(ms(100)));
        save.touch(start + ms(500));
        assert_eq!(save.due_in(start + ms(600)), Some(ms(500)));
        assert_eq!(save.due_in(start + ms(1100)), Some(Duration::ZERO));
    }

    #[test]
    fn continuous_typing_is_still_written() {
        let start = Instant::now();
        let mut save = Autosave::default();
        for step in 0..10 {
            save.touch(start + ms(step * 300));
        }
        assert_eq!(save.due_in(start + ms(2900)), Some(ms(100)));
        save.clear();
        assert_eq!(save.due_in(start), None);
    }
}
