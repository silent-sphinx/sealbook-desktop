//! The first-run setup shown after registering: its rules and wording, and the
//! file that brings it back if the app closes part way through.

pub mod model;

use std::io;
use std::path::{Path, PathBuf};

use sealbook_vault::store::{write_private, Store};
use sealbook_vault::AccountEntry;

const MARKER: &str = "onboarding";

/// In the account's folder, so signing out takes it too.
fn marker(root: &Path, account: &AccountEntry) -> PathBuf {
    Store::account_dir(root, account.account_id).join(MARKER)
}

pub fn mark(root: &Path, account: &AccountEntry) -> io::Result<()> {
    write_private(&marker(root, account), b"")
}

pub fn is_pending(root: &Path, account: &AccountEntry) -> bool {
    marker(root, account).exists()
}

pub fn clear(root: &Path, account: &AccountEntry) -> io::Result<()> {
    match std::fs::remove_file(marker(root, account)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_lasts_until_it_is_cleared() {
        let root = std::env::temp_dir().join(format!("sealbook-welcome-{}", std::process::id()));
        let account = AccountEntry {
            account_id: sealbook_vault::edits::new_id().parse().unwrap(),
            server: "https://vault.example".into(),
            username: "ada".into(),
        };
        std::fs::create_dir_all(Store::account_dir(&root, account.account_id)).unwrap();

        assert!(!is_pending(&root, &account));
        mark(&root, &account).unwrap();
        assert!(is_pending(&root, &account));
        clear(&root, &account).unwrap();
        clear(&root, &account).unwrap();
        assert!(!is_pending(&root, &account));

        std::fs::remove_dir_all(root).unwrap();
    }
}
