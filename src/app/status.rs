//! What the sync banner and the outbox summary say, worked out from the vault's
//! events. Pure, so the wording and the order of precedence are tested without a
//! window.

use sealbook_vault::{SyncStatus, VaultEvent};

use crate::BannerKind;

pub struct Status {
    sync: SyncStatus,
    sign_in_needed: bool,
    /// `Some(upgrade)` while the account owes a key rotation.
    rotation_owed: Option<bool>,
    pending: usize,
    failed: usize,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            sync: SyncStatus::Starting,
            sign_in_needed: false,
            rotation_owed: None,
            pending: 0,
            failed: 0,
        }
    }
}

impl Status {
    /// Takes in an event, and says whether anything on screen can have changed.
    pub fn apply(&mut self, event: &VaultEvent) -> bool {
        match event {
            VaultEvent::Snapshot {
                pending, failed, ..
            } => {
                let changed = (self.pending, self.failed) != (*pending, *failed);
                (self.pending, self.failed) = (*pending, *failed);
                changed
            }
            VaultEvent::Sync(status) => {
                // A round that completes proves the session is good again.
                if matches!(status, SyncStatus::Synced) {
                    self.sign_in_needed = false;
                    self.rotation_owed = None;
                }
                let changed = &self.sync != status;
                self.sync = status.clone();
                changed
            }
            VaultEvent::SignInNeeded => !std::mem::replace(&mut self.sign_in_needed, true),
            VaultEvent::RotationOwed { upgrade } => {
                self.rotation_owed.replace(*upgrade) != Some(*upgrade)
            }
            VaultEvent::Locked => {
                *self = Self::default();
                true
            }
            VaultEvent::Notice(_) => false,
        }
    }

    pub fn clear_sign_in_needed(&mut self) {
        self.sign_in_needed = false;
    }

    pub fn clear_rotation_owed(&mut self) {
        self.rotation_owed = None;
    }

    /// The one banner to show. A rotation blocks sync altogether, so it comes
    /// before a lost session, which comes before the weaker reasons.
    pub fn banner(&self) -> (BannerKind, String) {
        if let Some(upgrade) = self.rotation_owed {
            let text = if upgrade {
                "This account needs a security upgrade before it can sync."
            } else {
                "An account recovery was left unfinished. Rotate the key to carry on syncing."
            };
            return (BannerKind::Rotation, text.into());
        }
        if self.sign_in_needed {
            return (
                BannerKind::SignIn,
                "Your session ended. Sign in again to carry on syncing.".into(),
            );
        }
        match &self.sync {
            SyncStatus::Halted(reason) => (BannerKind::Halted, format!("Sync stopped: {reason}")),
            SyncStatus::Untrusted => (
                BannerKind::Untrusted,
                "Sync stopped: the server's certificate is not one this device trusts.".into(),
            ),
            SyncStatus::Offline => (
                BannerKind::Offline,
                "You are offline. Changes are saved here and will sync when the server is back."
                    .into(),
            ),
            _ => (BannerKind::None, String::new()),
        }
    }

    /// No server to reach, or no session to reach it with: attachments, which
    /// need the server, are read-only.
    pub fn offline(&self) -> bool {
        self.sign_in_needed || matches!(self.sync, SyncStatus::Offline)
    }

    pub fn syncing(&self) -> bool {
        matches!(self.sync, SyncStatus::Syncing)
    }

    pub fn pending(&self) -> usize {
        self.pending
    }

    pub fn failed(&self) -> usize {
        self.failed
    }

    pub fn outbox_text(&self) -> String {
        let waiting = |count: usize| match count {
            1 => "1 change waiting to sync".to_string(),
            n => format!("{n} changes waiting to sync"),
        };
        match (self.pending, self.failed) {
            (0, 0) => "Everything is synced".into(),
            (pending, 0) => waiting(pending),
            (0, failed) => format!("{failed} refused by the server"),
            (pending, failed) => format!("{}, {failed} refused by the server", waiting(pending)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(status: &Status) -> i32 {
        status.banner().0 as i32
    }

    #[test]
    fn offline_shows_a_banner_and_recovering_clears_it() {
        let mut status = Status::default();
        assert_eq!(kind(&status), BannerKind::None as i32);
        assert!(status.apply(&VaultEvent::Sync(SyncStatus::Offline)));
        assert_eq!(kind(&status), BannerKind::Offline as i32);
        assert!(!status.apply(&VaultEvent::Sync(SyncStatus::Offline)));
        status.apply(&VaultEvent::Sync(SyncStatus::Synced));
        assert_eq!(kind(&status), BannerKind::None as i32);
    }

    #[test]
    fn a_rotation_outranks_a_lost_session_which_outranks_offline() {
        let mut status = Status::default();
        status.apply(&VaultEvent::Sync(SyncStatus::Offline));
        status.apply(&VaultEvent::SignInNeeded);
        assert_eq!(kind(&status), BannerKind::SignIn as i32);
        status.apply(&VaultEvent::RotationOwed { upgrade: true });
        assert_eq!(kind(&status), BannerKind::Rotation as i32);
        status.clear_rotation_owed();
        assert_eq!(kind(&status), BannerKind::SignIn as i32);
        status.clear_sign_in_needed();
        assert_eq!(kind(&status), BannerKind::Offline as i32);
    }

    #[test]
    fn a_halt_says_why() {
        let mut status = Status::default();
        status.apply(&VaultEvent::Sync(SyncStatus::Halted("bad manifest".into())));
        let (banner, text) = status.banner();
        assert_eq!(banner as i32, BannerKind::Halted as i32);
        assert!(text.contains("bad manifest"));
    }

    #[test]
    fn an_untrusted_certificate_offers_a_review_until_sync_starts_again() {
        let mut status = Status::default();
        status.apply(&VaultEvent::Sync(SyncStatus::Untrusted));
        assert_eq!(kind(&status), BannerKind::Untrusted as i32);
        status.apply(&VaultEvent::Sync(SyncStatus::Syncing));
        assert_eq!(kind(&status), BannerKind::None as i32);
    }

    #[test]
    fn locking_forgets_everything() {
        let mut status = Status::default();
        status.apply(&VaultEvent::SignInNeeded);
        status.apply(&VaultEvent::Locked);
        assert_eq!(kind(&status), BannerKind::None as i32);
    }

    #[test]
    fn the_outbox_is_described_in_words() {
        let mut status = Status::default();
        assert_eq!(status.outbox_text(), "Everything is synced");
        status.pending = 1;
        assert_eq!(status.outbox_text(), "1 change waiting to sync");
        status.pending = 3;
        status.failed = 2;
        assert_eq!(
            status.outbox_text(),
            "3 changes waiting to sync, 2 refused by the server"
        );
        status.pending = 0;
        assert_eq!(status.outbox_text(), "2 refused by the server");
    }
}
