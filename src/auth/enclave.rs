//! The Mac's Secure Enclave, as the vault uses it: a saved account then opens
//! only on this Mac, so a copy of its folder cannot be used to guess the password.

use sealbook_vault::hardware::Hardware;

/// `None` where there is no Enclave: other systems, and Macs without a T2 or
/// Apple chip.
#[cfg(not(target_os = "macos"))]
pub fn hardware() -> Hardware {
    None
}

#[cfg(target_os = "macos")]
pub fn hardware() -> Hardware {
    // SAFETY: takes nothing and only asks the system.
    unsafe { mac::sealbook_enclave_available() }.then(|| std::sync::Arc::new(mac::Enclave) as _)
}

#[cfg(target_os = "macos")]
mod mac {
    use sealbook_vault::hardware::{HardwareKey, HARDWARE_POINT_LEN, HARDWARE_SECRET_LEN};
    use zeroize::Zeroizing;

    /// Well over what CryptoKit returns, which is under 300 bytes.
    const KEY_CAPACITY: usize = 4096;

    extern "C" {
        pub fn sealbook_enclave_available() -> bool;
        fn sealbook_enclave_create(out: *mut u8, len: *mut usize) -> isize;
        fn sealbook_enclave_agree(
            key: *const u8,
            key_len: usize,
            point: *const u8,
            point_len: usize,
            out: *mut u8,
        ) -> isize;
    }

    pub struct Enclave;

    fn check(code: isize) -> Result<(), String> {
        match code {
            0 => Ok(()),
            code => Err(format!("the Secure Enclave reported error {code}")),
        }
    }

    impl HardwareKey for Enclave {
        fn create(&self) -> Result<Vec<u8>, String> {
            let mut key = vec![0; KEY_CAPACITY];
            let mut len = key.len();
            // SAFETY: `key` holds `len` bytes, and the call writes no more than that.
            check(unsafe { sealbook_enclave_create(key.as_mut_ptr(), &mut len) })?;
            key.truncate(len);
            Ok(key)
        }

        fn agree(
            &self,
            key: &[u8],
            point: &[u8; HARDWARE_POINT_LEN],
        ) -> Result<Zeroizing<[u8; HARDWARE_SECRET_LEN]>, String> {
            let mut secret = Zeroizing::new([0; HARDWARE_SECRET_LEN]);
            // SAFETY: each pointer is valid for its length, and `secret` holds the
            // 32 bytes the call writes.
            check(unsafe {
                sealbook_enclave_agree(
                    key.as_ptr(),
                    key.len(),
                    point.as_ptr(),
                    point.len(),
                    secret.as_mut_ptr(),
                )
            })?;
            Ok(secret)
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::fs;

    use sealbook_vault::store::{Identity, Store, StoreError};
    use sealbook_vault::AccountEntry;

    use super::*;

    /// Skipped where the Enclave will not make a key: CI's virtual machines, and
    /// a Mac whose screen is locked.
    #[test]
    fn an_account_saved_with_the_enclave_opens_only_with_its_key() {
        let Some(enclave) = hardware() else { return };
        let Ok(other_key) = enclave.create() else {
            eprintln!("skipped: the Secure Enclave is not usable here");
            return;
        };
        let root = std::env::temp_dir().join(format!("sealbook-enclave-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let id = || sealbook_vault::edits::new_id().parse().unwrap();
        let identity = Identity {
            server: "https://example.com".into(),
            username: "ada".into(),
            account_id: id(),
            collection_id: id(),
            device_id: id(),
        };
        let account = AccountEntry {
            account_id: identity.account_id,
            server: identity.server.clone(),
            username: identity.username.clone(),
        };
        let open = |password: &str, hardware| {
            Store::open(&root, &account, password, hardware).map(|(_, device)| device)
        };
        drop(Store::create(&root, identity, "pw", b"device", Some(enclave)).unwrap());

        assert_eq!(open("pw", hardware()).unwrap(), b"device");
        assert!(matches!(
            open("nope", hardware()),
            Err(StoreError::WrongPassword)
        ));
        assert!(matches!(open("pw", None), Err(StoreError::OtherDevice)));

        let key = Store::account_dir(&root, account.account_id)
            .join("g0")
            .join("hardware.key");
        let good = fs::read(&key).unwrap();
        // Another Mac's Enclave cannot load the key, as this one cannot load a damaged one.
        let mut damaged = good.clone();
        let middle = damaged.len() / 2;
        damaged[middle] ^= 1;
        fs::write(&key, damaged).unwrap();
        assert!(matches!(
            open("pw", hardware()),
            Err(StoreError::OtherDevice)
        ));
        fs::write(&key, other_key).unwrap();
        assert!(open("pw", hardware()).is_err());
        fs::write(&key, good).unwrap();
        assert_eq!(open("pw", hardware()).unwrap(), b"device");
        fs::remove_dir_all(root).unwrap();
    }
}
