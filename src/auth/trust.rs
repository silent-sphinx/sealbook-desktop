//! Servers whose certificate a person has chosen to trust, kept next to the
//! accounts. A server with a certificate from a public authority never lands
//! here, and one that moves to such a certificate leaves. This is trust on first use, as with SSH: the first connection asks, and
//! a later change of certificate is flagged instead of accepted quietly.

use std::collections::BTreeMap;
use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rustls_pki_types::CertificateDer;
use sealbook_vault::store::{create_private_dir, write_private};

const FILE: &str = "trusted-servers.json";

/// What the saved pins say about a server's certificate.
#[derive(Debug, PartialEq, Eq)]
pub enum Standing {
    /// Nothing saved: ask the first time.
    Unknown,
    Pinned(CertificateDer<'static>),
}

fn read(root: &Path) -> BTreeMap<String, String> {
    std::fs::read(root.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn standing(root: &Path, server: &str) -> Standing {
    read(root)
        .get(server)
        .and_then(|text| STANDARD.decode(text).ok())
        .map_or(Standing::Unknown, |der| {
            Standing::Pinned(CertificateDer::from(der))
        })
}

pub fn save(root: &Path, server: &str, cert: &CertificateDer<'_>) -> Result<(), String> {
    let mut all = read(root);
    all.insert(server.to_string(), STANDARD.encode(cert.as_ref()));
    write(root, &all)
}

/// Drops the pin for `server`, which then goes back to the public roots. For a
/// server that moved to a publicly trusted certificate: pinning that one's leaf
/// would refuse it again at every renewal.
pub fn forget(root: &Path, server: &str) -> Result<(), String> {
    let mut all = read(root);
    if all.remove(server).is_none() {
        return Ok(());
    }
    write(root, &all)
}

/// Records a person's yes to the certificate `server` presented, and answers
/// the pin to trust from now on. One that chains to a public root was refused
/// only because a pin stood in its way, so the pin goes and the public roots
/// take over: pinning its leaf would refuse it again at every renewal.
pub fn accept(
    root: &Path,
    server: &str,
    cert: CertificateDer<'static>,
    public: bool,
) -> Result<Option<CertificateDer<'static>>, String> {
    if public {
        forget(root, server)?;
        Ok(None)
    } else {
        save(root, server, &cert)?;
        Ok(Some(cert))
    }
}

/// Writes a temporary file and renames it, so a crash cannot leave half a file
/// that would forget every other server.
fn write(root: &Path, all: &BTreeMap<String, String>) -> Result<(), String> {
    create_private_dir(root).map_err(|error| error.to_string())?;
    let temp = root.join(format!("{FILE}.tmp"));
    let bytes = serde_json::to_vec_pretty(all).map_err(|error| error.to_string())?;
    write_private(&temp, &bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&temp, root.join(FILE)).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sealbook-trust-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_server_is_unknown_until_trusted() {
        let dir = scratch("unknown");
        assert_eq!(standing(&dir, "https://a.example"), Standing::Unknown);
    }

    #[test]
    fn a_saved_pin_comes_back_for_that_server_only() {
        let dir = scratch("saved");
        let cert = CertificateDer::from(vec![1, 2, 3, 4]);
        save(&dir, "https://a.example", &cert).unwrap();
        assert_eq!(standing(&dir, "https://a.example"), Standing::Pinned(cert));
        assert_eq!(standing(&dir, "https://b.example"), Standing::Unknown);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_pins_are_closed_to_other_users() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("private");
        let cert = CertificateDer::from(vec![1]);
        save(&dir, "https://a.example", &cert).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(FILE)), 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_a_second_server_keeps_the_first_and_a_new_cert_replaces_the_old() {
        let dir = scratch("two");
        let first = CertificateDer::from(vec![1]);
        let second = CertificateDer::from(vec![2]);
        let newer = CertificateDer::from(vec![3]);
        save(&dir, "https://a.example", &first).unwrap();
        save(&dir, "https://b.example", &second).unwrap();
        save(&dir, "https://a.example", &newer).unwrap();
        assert_eq!(standing(&dir, "https://a.example"), Standing::Pinned(newer));
        assert_eq!(
            standing(&dir, "https://b.example"),
            Standing::Pinned(second)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forgetting_a_server_keeps_the_others() {
        let dir = scratch("forget");
        let first = CertificateDer::from(vec![1]);
        let second = CertificateDer::from(vec![2]);
        save(&dir, "https://a.example", &first).unwrap();
        save(&dir, "https://b.example", &second).unwrap();
        forget(&dir, "https://a.example").unwrap();
        forget(&dir, "https://never.example").unwrap();
        assert_eq!(standing(&dir, "https://a.example"), Standing::Unknown);
        assert_eq!(
            standing(&dir, "https://b.example"),
            Standing::Pinned(second)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accepting_a_public_certificate_drops_the_pin_and_a_private_one_replaces_it() {
        let dir = scratch("accept");
        let old = CertificateDer::from(vec![1]);
        let new = CertificateDer::from(vec![2]);
        save(&dir, "https://a.example", &old).unwrap();
        assert_eq!(
            accept(&dir, "https://a.example", new.clone(), false).unwrap(),
            Some(new.clone())
        );
        assert_eq!(
            standing(&dir, "https://a.example"),
            Standing::Pinned(new.clone())
        );
        assert_eq!(accept(&dir, "https://a.example", new, true).unwrap(), None);
        assert_eq!(standing(&dir, "https://a.example"), Standing::Unknown);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_file_means_unknown_not_a_crash() {
        let dir = scratch("damaged");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), b"{not json").unwrap();
        assert_eq!(standing(&dir, "https://a.example"), Standing::Unknown);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
