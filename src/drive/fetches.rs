//! Which thumbnails are being fetched and which could not be. A failure brings on
//! a redraw that asks for every missing thumbnail again, so one that is not
//! remembered is fetched forever and keeps its place from the rest.

use std::collections::HashSet;

const AT_ONCE: usize = 4;

#[derive(Default)]
pub struct Fetches {
    running: HashSet<String>,
    failed: HashSet<String>,
    went_offline: bool,
}

impl Fetches {
    /// Whether `id` may be fetched now.
    pub fn may_start(&self, id: &str) -> bool {
        self.running.len() < AT_ONCE && !self.running.contains(id) && !self.failed.contains(id)
    }

    pub fn start(&mut self, id: &str) {
        self.running.insert(id.to_string());
    }

    /// Records how a fetch ended. False when it was started before a lock, so its
    /// result belongs to a session that is over.
    pub fn finish(&mut self, id: &str, fetched: bool) -> bool {
        if !self.running.remove(id) {
            return false;
        }
        if !fetched {
            self.failed.insert(id.to_string());
        }
        true
    }

    /// Lets what failed be fetched again.
    pub fn forget_failures(&mut self) {
        self.failed.clear();
    }

    pub fn offline(&mut self) {
        self.went_offline = true;
    }

    /// Takes in a completed sync, and says whether failures can now be retried.
    /// Only one that ends a spell offline counts, or a damaged thumbnail would be
    /// fetched again after every sync.
    pub fn synced(&mut self) -> bool {
        if !std::mem::take(&mut self.went_offline) || self.failed.is_empty() {
            return false;
        }
        self.forget_failures();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Starts what a redraw asking for `ids` would.
    fn redraw(fetches: &mut Fetches, ids: &[&str]) -> Vec<String> {
        let mut started = Vec::new();
        for id in ids {
            if fetches.may_start(id) {
                fetches.start(id);
                started.push(id.to_string());
            }
        }
        started
    }

    #[test]
    fn failed_thumbnails_make_way_for_the_rest_and_are_not_fetched_again() {
        let ids = ["a", "b", "c", "d", "e", "f"];
        let mut fetches = Fetches::default();
        assert_eq!(redraw(&mut fetches, &ids), ["a", "b", "c", "d"]);
        for id in ["a", "b", "c", "d"] {
            assert!(fetches.finish(id, false));
        }
        assert_eq!(redraw(&mut fetches, &ids), ["e", "f"]);
        for id in ["e", "f"] {
            assert!(fetches.finish(id, false));
        }
        assert!(redraw(&mut fetches, &ids).is_empty());

        fetches.forget_failures();
        assert_eq!(redraw(&mut fetches, &ids), ["a", "b", "c", "d"]);
    }

    #[test]
    fn only_a_sync_that_ends_a_spell_offline_retries_failures() {
        let mut fetches = Fetches::default();
        fetches.start("a");
        fetches.finish("a", false);
        assert!(!fetches.synced());
        assert!(!fetches.may_start("a"));

        fetches.offline();
        assert!(fetches.synced());
        assert!(fetches.may_start("a"));
        assert!(!fetches.synced());
    }

    #[test]
    fn a_fetch_from_before_a_lock_leaves_no_trace() {
        let mut fetches = Fetches::default();
        fetches.start("a");
        fetches = Fetches::default();
        assert!(!fetches.finish("a", false));
        assert!(fetches.may_start("a"));
    }
}
