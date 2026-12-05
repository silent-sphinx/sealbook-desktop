//! How often to ask the vault for a sweep: deleting for good what has been in
//! the trash past the retention period, or stored photos nothing names. The
//! vault does the deleting.

use std::time::{Duration, Instant};

use sealbook_vault::VaultError;

/// After a sweep, or one refused for a reason that will not pass soon.
const AFTER_SWEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// After finding nothing due, or failing in a way that may pass.
const RETRY: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Default)]
pub struct SweepSchedule {
    not_before: Option<Instant>,
}

impl SweepSchedule {
    pub fn due(&self, now: Instant) -> bool {
        self.not_before.is_none_or(|at| now >= at)
    }

    pub fn nothing_expired(&mut self, now: Instant) {
        self.not_before = Some(now + RETRY);
    }

    /// Holds further sweeps back while one runs, since every sync round asks.
    pub fn started(&mut self, now: Instant) {
        self.not_before = Some(now + AFTER_SWEEP);
    }

    pub fn finished<T>(&mut self, result: &Result<T, VaultError>, now: Instant) {
        let wait = match result {
            Ok(_) | Err(VaultError::Unopened(_) | VaultError::UnreadReferences(_)) => AFTER_SWEEP,
            Err(_) => RETRY,
        };
        self.not_before = Some(now + wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sweep_is_not_repeated_while_running_or_for_a_day_after() {
        let now = Instant::now();
        let mut schedule = SweepSchedule::default();
        assert!(schedule.due(now));
        schedule.started(now);
        assert!(!schedule.due(now + RETRY));
        schedule.finished(&Ok(2), now);
        assert!(!schedule.due(now + RETRY));
        assert!(schedule.due(now + AFTER_SWEEP));
    }

    #[test]
    fn a_passing_failure_is_retried_sooner_than_an_unopened_item() {
        let now = Instant::now();
        let mut schedule = SweepSchedule::default();
        schedule.finished::<usize>(&Err(VaultError::NotSynced), now);
        assert!(schedule.due(now + RETRY));
        schedule.finished::<usize>(&Err(VaultError::Unopened(1)), now);
        assert!(!schedule.due(now + RETRY));
        schedule.finished::<usize>(&Err(VaultError::UnreadReferences(1)), now);
        assert!(!schedule.due(now + RETRY));
    }
}
