//! Unlocking with Touch ID, on a Mac that has it.
//!
//! Signing in is OPAQUE over the password and the saved copy is sealed under it,
//! so a fingerprint has to give back the password itself. It is kept in the
//! account's folder, sealed to a Secure Enclave key that needs an enrolled finger
//! for every use. Removing the folder, as signing out does, removes it too.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use sealbook_vault::store::Store;
use sealbook_vault::AccountEntry;
use zeroize::Zeroizing;

const FILE_NAME: &str = "touch-id.bin";

#[derive(Debug, PartialEq, Eq)]
// Only the Mac half reports most of these.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Error {
    /// No sensor, no enrolled finger, or the lid is closed.
    Unavailable,
    /// The person dismissed the prompt, or the system did.
    Cancelled,
    /// A finger was added or removed since this was turned on.
    FingerprintsChanged,
    /// Too many wrong fingers; macOS wants the login password first.
    LockedOut,
    Failed,
    Storage(String),
}

impl Error {
    /// What to tell the person, or `None` when they chose to stop.
    pub fn message(&self) -> Option<String> {
        let message = match self {
            Self::Cancelled => return None,
            Self::Unavailable => "Touch ID is not available right now.",
            Self::FingerprintsChanged => "The fingerprints on this Mac have changed.",
            Self::LockedOut => {
                "Touch ID is locked after too many tries. Unlock your Mac with its password to reset it."
            }
            Self::Failed => "Touch ID did not work.",
            Self::Storage(message) => return Some(message.clone()),
        };
        Some(message.into())
    }

    /// Whether what is saved can never open again.
    pub fn is_permanent(&self) -> bool {
        matches!(self, Self::FingerprintsChanged)
    }
}

pub fn available() -> bool {
    sys::available()
}

fn path(root: &Path, account: &AccountEntry) -> PathBuf {
    Store::account_dir(root, account.account_id).join(FILE_NAME)
}

pub fn is_on(root: &Path, account: &AccountEntry) -> bool {
    path(root, account).is_file()
}

pub fn turn_off(root: &Path, account: &AccountEntry) -> Result<(), String> {
    match fs::remove_file(path(root, account)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

/// Ties a record to its account. The username is left out because it can change
/// while the password stays.
fn binding(account: &AccountEntry) -> Vec<u8> {
    format!("{}\n{}", account.account_id, account.server).into_bytes()
}

/// Saves `password`, which the caller has already checked. It is read back before
/// it is kept, so a fingerprint that does not work is found now and not on the
/// lock screen. Blocks while the Touch ID prompt is up.
pub fn turn_on(root: &Path, account: &AccountEntry, password: &str) -> Result<(), Error> {
    let binding = binding(account);
    let record = sys::seal(password.as_bytes(), &binding)?;
    let back = sys::open(&record, &binding, "turn on Touch ID unlock")?;
    if back.as_slice() != password.as_bytes() {
        return Err(Error::Failed);
    }
    save(&path(root, account), &record)
        .map_err(|error| Error::Storage(format!("Could not save Touch ID unlock: {error}")))
}

/// The saved password. Blocks while the Touch ID prompt is up.
pub fn password(root: &Path, account: &AccountEntry) -> Result<Zeroizing<String>, Error> {
    let record = fs::read(path(root, account))
        .map_err(|error| Error::Storage(format!("Could not read Touch ID unlock: {error}")))?;
    let bytes = sys::open(&record, &binding(account), "unlock your vault")?;
    std::str::from_utf8(&bytes)
        .map(|text| Zeroizing::new(text.to_owned()))
        .map_err(|_| Error::Failed)
}

/// Does not create the folder: if the account has just been removed, nothing of
/// it should come back.
fn save(target: &Path, record: &[u8]) -> io::Result<()> {
    let staged = target.with_extension("bin.tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&staged)?;
    file.write_all(record)?;
    file.sync_all()?;
    fs::rename(staged, target)
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_char, CString};
    use std::ptr;

    use zeroize::Zeroizing;

    use super::Error;

    extern "C" {
        fn sealbook_touch_id_available() -> bool;
        fn sealbook_touch_id_seal(
            secret: *const u8,
            secret_len: usize,
            binding: *const u8,
            binding_len: usize,
            out: *mut *mut u8,
            out_len: *mut usize,
        ) -> i32;
        fn sealbook_touch_id_open(
            record: *const u8,
            record_len: usize,
            binding: *const u8,
            binding_len: usize,
            reason: *const c_char,
            out: *mut *mut u8,
            out_len: *mut usize,
        ) -> i32;
        fn sealbook_touch_id_free(buffer: *mut u8, len: usize);
    }

    /// Copies out what a call returned and has the Swift side wipe and free it.
    fn take(
        call: impl FnOnce(*mut *mut u8, *mut usize) -> i32,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let mut buffer = ptr::null_mut();
        let mut len = 0;
        match call(&mut buffer, &mut len) {
            0 => {}
            1 => return Err(Error::Unavailable),
            2 => return Err(Error::Cancelled),
            3 => return Err(Error::FingerprintsChanged),
            4 => return Err(Error::LockedOut),
            _ => return Err(Error::Failed),
        }
        // SAFETY: on success the buffer holds `len` bytes, and it is freed once, here.
        unsafe {
            let bytes = Zeroizing::new(std::slice::from_raw_parts(buffer, len).to_vec());
            sealbook_touch_id_free(buffer, len);
            Ok(bytes)
        }
    }

    pub fn available() -> bool {
        // SAFETY: takes nothing and only asks the system.
        unsafe { sealbook_touch_id_available() }
    }

    pub fn seal(secret: &[u8], binding: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        // SAFETY: each pointer is valid for its length for the whole call.
        take(|out, out_len| unsafe {
            sealbook_touch_id_seal(
                secret.as_ptr(),
                secret.len(),
                binding.as_ptr(),
                binding.len(),
                out,
                out_len,
            )
        })
    }

    pub fn open(record: &[u8], binding: &[u8], reason: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
        let reason = CString::new(reason).map_err(|_| Error::Failed)?;
        // SAFETY: each pointer is valid for its length, and `reason` ends in a nul.
        take(|out, out_len| unsafe {
            sealbook_touch_id_open(
                record.as_ptr(),
                record.len(),
                binding.as_ptr(),
                binding.len(),
                reason.as_ptr(),
                out,
                out_len,
            )
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    use zeroize::Zeroizing;

    use super::Error;

    pub fn available() -> bool {
        false
    }

    pub fn seal(_: &[u8], _: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        Err(Error::Unavailable)
    }

    pub fn open(_: &[u8], _: &[u8], _: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
        Err(Error::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountEntry {
        serde_json::from_value(serde_json::json!({
            "account_id": "6f1c2b7e-3a4d-4e5f-8a9b-0c1d2e3f4a5b",
            "server": "https://example.com",
            "username": "ada",
        }))
        .unwrap()
    }

    #[test]
    fn turning_off_removes_the_record_and_can_be_repeated() {
        let root = std::env::temp_dir().join(format!("sealbook-touch-id-{}", std::process::id()));
        let account = account();
        fs::create_dir_all(Store::account_dir(&root, account.account_id)).unwrap();
        assert!(!is_on(&root, &account));

        save(&path(&root, &account), b"sealed").unwrap();
        assert!(is_on(&root, &account));

        turn_off(&root, &account).unwrap();
        turn_off(&root, &account).unwrap();
        assert!(!is_on(&root, &account));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn saving_does_not_bring_back_a_removed_account() {
        let root =
            std::env::temp_dir().join(format!("sealbook-touch-id-gone-{}", std::process::id()));
        assert!(save(&path(&root, &account()), b"sealed").is_err());
        assert!(!root.exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_record() {
        use std::os::unix::fs::PermissionsExt;

        let file =
            std::env::temp_dir().join(format!("sealbook-touch-id-mode-{}.bin", std::process::id()));
        save(&file, b"sealed").unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::remove_file(file).unwrap();
    }

    /// Sealing uses only the public key, so it runs without a finger. Machines
    /// without Touch ID, such as the CI runners, have nothing to check.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_enclave_seals_without_keeping_the_password_readable() {
        if !available() {
            return;
        }
        let record = sys::seal(b"correct horse battery", b"binding").unwrap();
        assert!(!record
            .windows(b"correct horse battery".len())
            .any(|window| window == b"correct horse battery"));
        assert_eq!(
            sys::open(b"not a record", b"binding", "test").unwrap_err(),
            Error::Failed
        );
    }
}
