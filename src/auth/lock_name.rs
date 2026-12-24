//! The name on the lock screen, for a person who asked for it.
//!
//! The name itself is sealed in the vault, which the lock screen cannot read, so
//! a copy is kept in the account's folder. The file being there is the choice:
//! it is empty while no name is set. Signing out removes the folder and so this.

use std::io;
use std::path::{Path, PathBuf};

use sealbook_core::normalize_display_name;
use sealbook_vault::store::{write_private, Store};
use sealbook_vault::AccountEntry;

const FILE_NAME: &str = "lock-name";

fn path(root: &Path, account: &AccountEntry) -> PathBuf {
    Store::account_dir(root, account.account_id).join(FILE_NAME)
}

pub fn is_on(root: &Path, account: &AccountEntry) -> bool {
    path(root, account).is_file()
}

/// The name to show, or `None` to show the username.
pub fn load(root: &Path, account: &AccountEntry) -> Option<String> {
    normalize_display_name(&std::fs::read_to_string(path(root, account)).ok()?)
}

pub fn turn_on(root: &Path, account: &AccountEntry, name: Option<&str>) -> io::Result<()> {
    write_private(&path(root, account), name.unwrap_or_default().as_bytes())
}

pub fn turn_off(root: &Path, account: &AccountEntry) -> io::Result<()> {
    match std::fs::remove_file(path(root, account)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Brings the copy up to date with the vault. Does nothing while this is off.
pub fn update(root: &Path, account: &AccountEntry, name: Option<&str>) -> io::Result<()> {
    if is_on(root, account) && load(root, account).as_deref() != name {
        turn_on(root, account, name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_kept_only_while_this_is_on() {
        let root = std::env::temp_dir().join(format!("sealbook-lock-name-{}", std::process::id()));
        let account = AccountEntry {
            account_id: sealbook_vault::edits::new_id().parse().unwrap(),
            server: "https://vault.example".into(),
            username: "ada".into(),
        };
        std::fs::create_dir_all(Store::account_dir(&root, account.account_id)).unwrap();

        update(&root, &account, Some("Ada")).unwrap();
        assert!(!is_on(&root, &account));
        assert_eq!(load(&root, &account), None);

        turn_on(&root, &account, Some("Ada")).unwrap();
        assert_eq!(load(&root, &account).as_deref(), Some("Ada"));
        update(&root, &account, Some("Grace")).unwrap();
        assert_eq!(load(&root, &account).as_deref(), Some("Grace"));

        update(&root, &account, None).unwrap();
        assert!(is_on(&root, &account));
        assert_eq!(load(&root, &account), None);

        turn_off(&root, &account).unwrap();
        turn_off(&root, &account).unwrap();
        assert!(!is_on(&root, &account));

        std::fs::remove_dir_all(root).unwrap();
    }
}
