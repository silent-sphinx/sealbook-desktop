//! What the sync banner and the outbox summary say, worked out from the vault's
//! events. Pure, so the wording and the order of precedence are tested without a
//! window.

use sealbook_vault::{SyncStatus, VaultEvent};

use crate::BannerKind;

/// Whether the session began with nothing saved here, so every tab would look
/// emptied until the first round brings the vault down.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstRead {
    /// No snapshot yet this session.
    Unknown,
    Waiting,
    Done,
}

pub struct Status {
    sync: SyncStatus,
    first_read: FirstRead,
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
            first_read: FirstRead::Unknown,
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
                model,
                pending,
                failed,
                ..
            } => {
                let mut changed = (self.pending, self.failed) != (*pending, *failed);
                (self.pending, self.failed) = (*pending, *failed);
                if self.first_read == FirstRead::Unknown {
                    if model.is_empty() {
                        self.first_read = FirstRead::Waiting;
                        changed = true;
                    } else {
                        self.first_read = FirstRead::Done;
                    }
                }
                changed
            }
            VaultEvent::Sync(status) => {
                // Offline, halted or done: the round is over either way, and
                // the banner says why the tabs are still empty.
                let round_over = !matches!(status, SyncStatus::Starting | SyncStatus::Syncing);
                let read = round_over && self.end_first_read();
                // A round that completes proves the session is good again.
                if matches!(status, SyncStatus::Synced) {
                    self.sign_in_needed = false;
                    self.rotation_owed = None;
                }
                let changed = &self.sync != status;
                self.sync = status.clone();
                changed || read
            }
            // Neither lets a round run, so the first one is not coming.
            VaultEvent::SignInNeeded => {
                let read = self.end_first_read();
                !std::mem::replace(&mut self.sign_in_needed, true) || read
            }
            VaultEvent::RotationOwed { upgrade } => {
                let read = self.end_first_read();
                self.rotation_owed.replace(*upgrade) != Some(*upgrade) || read
            }
            VaultEvent::Locked => {
                *self = Self::default();
                true
            }
            VaultEvent::DeviceSettings(_) | VaultEvent::Notice(_) | VaultEvent::Transfer(_) => {
                false
            }
        }
    }

    /// Says whether a wait for the first read was ended.
    fn end_first_read(&mut self) -> bool {
        std::mem::replace(&mut self.first_read, FirstRead::Done) == FirstRead::Waiting
    }

    /// The session began with nothing saved here and the first round is
    /// still bringing the vault down.
    pub fn first_read(&self) -> bool {
        self.first_read == FirstRead::Waiting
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
            (0, 0) if self.banner().0 != BannerKind::None => "Not syncing".into(),
            (0, 0) => "Everything is synced".into(),
            (pending, 0) => waiting(pending),
            (0, failed) => format!("{failed} refused by the server"),
            (pending, failed) => format!("{}, {failed} refused by the server", waiting(pending)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use sealbook_core::{LocalObject, LocalVault, Outbox};
    use sealbook_vault::{ChangeSet, VaultModel};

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

    fn snapshot(model: VaultModel) -> VaultEvent {
        VaultEvent::Snapshot {
            model: Arc::new(model),
            changes: ChangeSet {
                changes: Vec::new(),
                everything: true,
            },
            pending: 0,
            failed: 0,
        }
    }

    fn filled() -> VaultModel {
        let note = LocalObject {
            id: "n1".into(),
            content_type: "application/sealbook.note+json".into(),
            revision: 1,
            tombstone: false,
            payload: r#"{"@type":"Note","version":1,"title":"t","body":""}"#.into(),
        };
        let vault = LocalVault {
            version: 1,
            latest_revision: 1,
            key_epoch: 1,
            objects: vec![note],
        };
        let model = VaultModel::rebuild(&vault, &Outbox::default());
        assert!(!model.is_empty());
        model
    }

    #[test]
    fn an_empty_start_waits_for_the_first_round_to_end() {
        let mut status = Status::default();
        assert!(status.apply(&snapshot(VaultModel::default())));
        assert!(status.first_read());
        status.apply(&VaultEvent::Sync(SyncStatus::Syncing));
        assert!(status.first_read());
        assert!(status.apply(&VaultEvent::Sync(SyncStatus::Synced)));
        assert!(!status.first_read());
        // Emptied later, it is not the first read again.
        status.apply(&snapshot(VaultModel::default()));
        assert!(!status.first_read());
    }

    #[test]
    fn a_vault_saved_here_opens_without_a_wait() {
        let mut status = Status::default();
        status.apply(&snapshot(filled()));
        assert!(!status.first_read());
        status.apply(&snapshot(VaultModel::default()));
        assert!(!status.first_read());
    }

    #[test]
    fn a_round_that_cannot_run_ends_the_wait() {
        for event in [
            VaultEvent::Sync(SyncStatus::Offline),
            VaultEvent::Sync(SyncStatus::Untrusted),
            VaultEvent::Sync(SyncStatus::Halted("x".into())),
            VaultEvent::SignInNeeded,
            VaultEvent::RotationOwed { upgrade: false },
        ] {
            let mut status = Status::default();
            status.apply(&snapshot(VaultModel::default()));
            assert!(status.apply(&event));
            assert!(!status.first_read());
        }
    }

    #[test]
    fn locking_starts_the_next_session_unknown() {
        let mut status = Status::default();
        status.apply(&snapshot(filled()));
        status.apply(&VaultEvent::Locked);
        status.apply(&snapshot(VaultModel::default()));
        assert!(status.first_read());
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
        status.sync = SyncStatus::Offline;
        assert_eq!(status.outbox_text(), "Not syncing");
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
