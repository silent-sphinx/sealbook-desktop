//! The network side of auth. The client's futures are not `Send`, and reqwest
//! needs a tokio runtime that Slint's loop does not have, so each flow runs on a
//! thread of its own and hands its result back through a oneshot, which the UI
//! awaits inside `slint::spawn_local`.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustls_pki_types::CertificateDer;
use sealbook_client::{
    evaluate_crypto_profile, ClientError, CryptoProfile, LocalState, SealbookClient, Severity,
    PAIR_POLL_INTERVAL_MS,
};
use sealbook_core::strength::password_strength;
use sealbook_core::PairJoinPoll;
use sealbook_vault::AccountEntry;
use tokio::sync::oneshot;
use url::{Host, Url};
use zeroize::Zeroizing;

use super::secret;

/// Runs `make()`'s future to completion on its own thread.
pub fn run<T, Fut>(make: impl FnOnce() -> Fut + Send + 'static) -> oneshot::Receiver<T>
where
    T: Send + 'static,
    Fut: Future<Output = T> + 'static,
{
    let (sender, receiver) = oneshot::channel();
    std::thread::Builder::new()
        .name("sealbook-auth".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a tokio runtime");
            let local = tokio::task::LocalSet::new();
            let result = runtime.block_on(local.run_until(make()));
            let _ = sender.send(result);
        })
        .expect("the auth thread starts");
    receiver
}

/// The address as the client wants it: a scheme, no trailing slash. A bare host
/// is taken to be https, and plain http is allowed so a server on the local
/// network can be tried. See [`is_exposed`] for when that needs a yes first.
pub fn normalise_server(input: &str) -> Result<String, &'static str> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter the server address.");
    }
    if input.contains(char::is_whitespace) {
        return Err("The server address cannot contain spaces.");
    }
    let with_scheme = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let rest = with_scheme
        .strip_prefix("https://")
        .or_else(|| with_scheme.strip_prefix("http://"))
        .ok_or("The server address must start with https:// or http://.")?;
    if rest.trim_matches('/').is_empty() {
        return Err("Enter the server address.");
    }
    Ok(with_scheme.trim_end_matches('/').to_string())
}

/// Whether others on a network could read the session token sent to `server`:
/// plain http to anywhere but this computer. The address is parsed as the HTTP
/// client parses it, so a look-alike cannot pass as local.
pub fn is_exposed(server: &str) -> bool {
    let Ok(url) = Url::parse(server) else {
        return true;
    };
    let local = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    url.scheme() == "http" && !local
}

/// `pinned` is the certificate a self-hosted server presents, trusted instead of
/// the web's roots.
fn client_for(
    server: &str,
    pinned: Option<CertificateDer<'static>>,
) -> Result<SealbookClient, ClientError> {
    if server.starts_with("http://") {
        Ok(SealbookClient::plaintext_http())
    } else {
        SealbookClient::https(pinned)
    }
}

/// How long a server has to answer the check.
const SERVER_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// The longest version worth showing; anything longer is not one.
const MAX_VERSION_LEN: usize = 32;

/// What a server that this app can use says about itself.
#[derive(Debug)]
pub struct ServerReport {
    /// `None` from a server too old to report it.
    pub version: Option<String>,
    pub protocol: String,
    /// What is unusual about the server but does not stop it being used.
    pub warnings: Vec<String>,
}

pub enum ServerCheck {
    Usable(ServerReport),
    /// A Sealbook server that this app must not use, and why.
    Refused(String),
    TimedOut,
}

/// Asks `server` what it is. Nothing about the person is sent.
pub async fn check_server(
    server: String,
    pinned: Option<CertificateDer<'static>>,
) -> Result<ServerCheck, ClientError> {
    let client = client_for(&server, pinned)?;
    match tokio::time::timeout(SERVER_CHECK_TIMEOUT, client.server_profile(&server)).await {
        Ok(profile) => Ok(judge_server(profile?)),
        Err(_) => Ok(ServerCheck::TimedOut),
    }
}

fn judge_server(profile: CryptoProfile) -> ServerCheck {
    let (fatal, warnings): (Vec<_>, Vec<_>) = evaluate_crypto_profile(&profile, None)
        .into_iter()
        .partition(|finding| finding.severity == Severity::Fatal);
    if let Some(finding) = fatal.into_iter().next() {
        return ServerCheck::Refused(finding.message);
    }
    ServerCheck::Usable(ServerReport {
        version: profile.server_version.filter(|version| {
            (1..=MAX_VERSION_LEN).contains(&version.len())
                && version.chars().all(|c| c.is_ascii_graphic())
        }),
        protocol: profile.protocol.unwrap_or_default(),
        warnings: warnings
            .into_iter()
            .map(|finding| finding.message)
            .collect(),
    })
}

/// Why the check of `server` failed, in words that say what to look at.
pub fn server_check_failure(error: &ClientError, server: &str) -> String {
    if matches!(error, ClientError::NotSealbook) {
        return format!(
            "Something answered at {server}, but it is not a Sealbook server. Check the address and port."
        );
    }
    if error.is_refused_handshake() {
        return format!(
            "{server} does not offer the post-quantum encryption that Sealbook needs. If the server is behind a proxy, the proxy must pass the connection through untouched."
        );
    }
    match error.http_status() {
        Some(0) => format!(
            "{server} could not be reached. Check the address, and that the server is running."
        ),
        Some(status) => {
            format!("{server} answered with an error ({status}). Try again in a moment.")
        }
        None => error.to_string(),
    }
}

/// What a new account's form asks for, checked before anything is sent.
pub struct NewAccount {
    pub server: String,
    pub username: String,
    pub password: Zeroizing<String>,
}

pub fn validate_new_account(
    server: &str,
    username: &str,
    password: &str,
    confirm: &str,
) -> Result<NewAccount, String> {
    let server = normalise_server(server).map_err(str::to_string)?;
    let username = sealbook_core::normalize_username(username);
    if username.is_empty() {
        return Err("Choose a username.".into());
    }
    if password != confirm {
        return Err("The two passwords are not the same.".into());
    }
    let strength = password_strength(password, &username);
    if !strength.acceptable {
        let detail = strength
            .warning
            .or_else(|| strength.suggestions.first().cloned())
            .unwrap_or_else(|| "Try a longer password.".into());
        return Err(format!("That password is too easy to guess. {detail}"));
    }
    Ok(NewAccount {
        server,
        username,
        password: secret(password),
    })
}

/// This install holds one account at a time. Refuses adding `username` on
/// `server` when a different account is already here; the same account may be
/// recovered or rejoined.
pub fn check_one_account(
    accounts: &[AccountEntry],
    server: &str,
    username: &str,
) -> Result<(), String> {
    match accounts
        .iter()
        .find(|account| account.server != server || account.username != username)
    {
        Some(other) => Err(format!(
            "This device is already signed in as {} on {}. Sign out of that account first.",
            other.username, other.server
        )),
        None => Ok(()),
    }
}

pub struct Registered {
    pub state: LocalState,
    pub phrase: Zeroizing<String>,
}

pub async fn register(
    account: NewAccount,
    pinned: Option<CertificateDer<'static>>,
) -> Result<Registered, ClientError> {
    let mut client = client_for(&account.server, pinned)?;
    let phrase = client
        .register(&account.server, &account.username, &account.password)
        .await?;
    let state = client.state.clone().ok_or(ClientError::NoState)?;
    Ok(Registered { state, phrase })
}

/// What the recover form asks for, checked before anything is sent.
pub struct Recovery {
    pub server: String,
    pub username: String,
    pub phrase: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

/// The phrase in what was typed. Text pasted from a recovery file holds the
/// numbered words among the rest.
fn phrase_in(text: &str) -> Zeroizing<String> {
    crate::recovery::sheet::words_from(text)
        .unwrap_or_else(|_| Zeroizing::new(text.split_whitespace().collect::<Vec<_>>().join(" ")))
}

/// How many words of a phrase have been typed so far.
pub fn count_phrase_words(text: &str) -> usize {
    phrase_in(text).split_whitespace().count()
}

pub fn validate_recovery(
    server: &str,
    username: &str,
    phrase: &str,
    password: &str,
    confirm: &str,
) -> Result<Recovery, String> {
    let new_password = validate_new_account(server, username, password, confirm)?;
    let phrase = phrase_in(phrase);
    if phrase.is_empty() {
        return Err("Enter your recovery phrase.".into());
    }
    Ok(Recovery {
        server: new_password.server,
        username: new_password.username,
        phrase,
        password: new_password.password,
    })
}

/// Recovering issues a fresh phrase, which the caller must show.
pub async fn recover(
    recovery: Recovery,
    pinned: Option<CertificateDer<'static>>,
) -> Result<Registered, ClientError> {
    let mut client = client_for(&recovery.server, pinned)?;
    let phrase = client
        .recover(
            &recovery.server,
            &recovery.username,
            &recovery.phrase,
            &recovery.password,
        )
        .await?;
    let state = client.state.clone().ok_or(ClientError::NoState)?;
    Ok(Registered { state, phrase })
}

/// What an approving device is shown, as words and as a QR code's text.
pub struct JoinCode {
    pub words: String,
    pub qr_text: String,
}

pub enum JoinOutcome {
    Approved(Box<LocalState>),
    Expired,
    Cancelled,
}

/// Asks to join an account and waits for another device to approve. The code is
/// sent on `code` as soon as it exists; `cancel` ends the wait.
pub async fn join(
    server: String,
    username: String,
    pinned: Option<CertificateDer<'static>>,
    description: String,
    cancel: Arc<AtomicBool>,
    code: oneshot::Sender<Result<JoinCode, ClientError>>,
) -> Result<JoinOutcome, ClientError> {
    let mut client = match client_for(&server, pinned) {
        Ok(client) => client,
        Err(error) => {
            let _ = code.send(Err(error));
            return Ok(JoinOutcome::Cancelled);
        }
    };
    let pairing = match client.pair_join(&server, &username).await {
        Ok(pairing) => pairing,
        Err(error) => {
            let _ = code.send(Err(error));
            return Ok(JoinOutcome::Cancelled);
        }
    };
    let _ = code.send(Ok(JoinCode {
        words: pairing.code.clone(),
        qr_text: pairing.qr_text.clone(),
    }));
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(JoinOutcome::Cancelled);
        }
        let wait = match client.pair_join_step(&pairing, &description).await? {
            PairJoinPoll::Ready => {
                // Persisting before the approval would leave a device with no
                // roster pin, so the state is handed over only now.
                let state = client.state.clone().ok_or(ClientError::NoState)?;
                return Ok(JoinOutcome::Approved(Box::new(state)));
            }
            PairJoinPoll::Expired => return Ok(JoinOutcome::Expired),
            PairJoinPoll::Confirm => PAIR_POLL_INTERVAL_MS,
            PairJoinPoll::Wait { after_ms } => after_ms,
        };
        tokio::time::sleep(Duration::from_millis(wait.into())).await;
    }
}

/// Signs a just-approved device in, which is the only check of the password:
/// pairing hands over device keys alone, and the account key comes with the
/// login. Saving the device before this would seal it under whatever was typed.
pub async fn sign_in_paired(
    state: LocalState,
    pinned: Option<CertificateDer<'static>>,
    password: Zeroizing<String>,
) -> Result<LocalState, ClientError> {
    let mut client = SealbookClient::with_state_and_tls(state, pinned)?;
    match client.login(&password).await {
        // The password was right; the vault offers the owed rotation once open.
        Ok(())
        | Err(ClientError::RecoveryRotationPending | ClientError::UpgradeRotationPending) => {}
        Err(error) => return Err(error),
    }
    client.state.ok_or(ClientError::NoState)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_address_is_tidied() {
        assert_eq!(
            normalise_server(" example.com/ ").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalise_server("http://127.0.0.1:8443").unwrap(),
            "http://127.0.0.1:8443"
        );
        assert_eq!(
            normalise_server("https://a.example/x//").unwrap(),
            "https://a.example/x"
        );
    }

    fn entry(server: &str, username: &str) -> AccountEntry {
        serde_json::from_value(serde_json::json!({
            "account_id": "6f1c2b7e-3a4d-4e5f-8a9b-0c1d2e3f4a5b",
            "server": server,
            "username": username,
        }))
        .unwrap()
    }

    fn profile(changes: serde_json::Value) -> CryptoProfile {
        let mut profile = serde_json::json!({
            "protocol": "sealbook-v2",
            "server_version": "3.0.0",
            "tls_version": "TLS1.3",
            "tls_kx_pq_required": true,
            "hpke_ciphersuite": "hpke-xwing-draft06-sha256-chacha20poly1305",
            "signature_algorithms": ["ML-DSA-65", "Ed25519"],
            "object_aead": "XChaCha20-Poly1305-256",
            "phrase_recovery_scheme": "hybrid-mldsa65-ed25519-v1",
            "opaque_ksf": "argon2id-m65536-t3-p1",
            "opaque_requires_device_proof": true,
        });
        for (key, value) in changes.as_object().unwrap() {
            profile[key] = value.clone();
        }
        serde_json::from_value(profile).unwrap()
    }

    fn usable(changes: serde_json::Value) -> ServerReport {
        match judge_server(profile(changes)) {
            ServerCheck::Usable(report) => report,
            ServerCheck::Refused(why) => panic!("refused: {why}"),
            ServerCheck::TimedOut => panic!("timed out"),
        }
    }

    #[test]
    fn a_standard_server_is_usable_and_reports_its_version() {
        let report = usable(serde_json::json!({}));
        assert_eq!(report.version.as_deref(), Some("3.0.0"));
        assert_eq!(report.protocol, "sealbook-v2");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn a_server_without_a_sensible_version_is_still_usable() {
        for version in [
            serde_json::Value::Null,
            "".into(),
            "3.0\n0".into(),
            "9".repeat(33).into(),
        ] {
            let report = usable(serde_json::json!({ "server_version": version }));
            assert_eq!(report.version, None);
            assert!(report.warnings.is_empty());
        }
    }

    #[test]
    fn a_server_speaking_another_protocol_is_refused_with_both_versions() {
        let checked = judge_server(profile(serde_json::json!({ "protocol": "sealbook-v9" })));
        let ServerCheck::Refused(why) = checked else {
            panic!("not refused");
        };
        assert!(why.contains("sealbook-v9") && why.contains("sealbook-v2"));
    }

    #[test]
    fn a_looser_server_is_usable_with_a_warning() {
        let report = usable(serde_json::json!({ "opaque_requires_device_proof": false }));
        assert_eq!(report.warnings.len(), 1);
    }

    #[test]
    fn a_failed_check_says_what_kind_of_failure_it_was() {
        let server = "https://example.com";
        let message = server_check_failure(&ClientError::NotSealbook, server);
        assert!(message.contains("not a Sealbook server"));
        let down = ClientError::Status {
            status: 502,
            message: "<html></html>".into(),
        };
        let message = server_check_failure(&down, server);
        assert!(message.contains("502") && !message.contains("<html>"));
    }

    #[test]
    fn any_account_may_be_added_to_an_empty_install() {
        assert!(check_one_account(&[], "https://example.com", "ada").is_ok());
    }

    #[test]
    fn the_account_already_here_may_be_added_again() {
        let here = [entry("https://example.com", "ada")];
        assert!(check_one_account(&here, "https://example.com", "ada").is_ok());
    }

    #[test]
    fn a_second_account_is_refused() {
        let here = [entry("https://example.com", "ada")];
        let refused = check_one_account(&here, "https://example.com", "grace").unwrap_err();
        assert!(refused.contains("ada on https://example.com"));
        assert!(check_one_account(&here, "https://other.example", "ada").is_err());
    }

    #[test]
    fn plain_http_to_this_computer_is_not_exposed() {
        for server in [
            "https://sealbook.example.com",
            "http://localhost",
            "http://LOCALHOST:8443/sealbook",
            "http://127.0.0.1:8443",
            "http://127.8.9.10",
            "http://[::1]:8443",
        ] {
            assert!(!is_exposed(server), "{server}");
        }
    }

    #[test]
    fn plain_http_to_anywhere_else_is_exposed() {
        for server in [
            "http://sealbook.example.com",
            "http://192.168.1.20:8443",
            "http://10.0.0.1",
            "http://0.0.0.0:8443",
            "http://nas.local",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://localhost@example.com",
            "http://127.0.0.1:80@example.com",
            "http://example.com\\@localhost",
            "http://example.com#@localhost",
            "http://[::ffff:192.168.1.20]",
            "http://[not an address",
        ] {
            assert!(is_exposed(server), "{server}");
        }
    }

    #[test]
    fn a_bad_server_address_is_refused() {
        assert!(normalise_server("").is_err());
        assert!(normalise_server("   ").is_err());
        assert!(normalise_server("https://").is_err());
        assert!(normalise_server("ftp://example.com").is_err());
        assert!(normalise_server("exa mple.com").is_err());
    }

    #[test]
    fn a_new_account_needs_matching_strong_password() {
        let strong = "correct horse battery staple 7Gz";
        let ok = validate_new_account("example.com", " ada ", strong, strong).unwrap();
        assert_eq!(
            (ok.server.as_str(), ok.username.as_str()),
            ("https://example.com", "ada")
        );
        assert!(validate_new_account("example.com", "ada", strong, "other")
            .err()
            .unwrap()
            .contains("not the same"));
        assert!(
            validate_new_account("example.com", "ada", "password1", "password1")
                .err()
                .unwrap()
                .contains("too easy")
        );
        assert!(validate_new_account("example.com", " ", strong, strong).is_err());
        assert!(validate_new_account("", "ada", strong, strong).is_err());
    }

    #[test]
    fn typed_and_pasted_phrase_words_are_counted() {
        assert_eq!(count_phrase_words(" "), 0);
        assert_eq!(count_phrase_words("  one two\n three "), 3);
        let words = crate::recovery::sheet::tests::words();
        let file = crate::recovery::sheet::text(&words, crate::recovery::sheet::tests::date());
        assert_eq!(count_phrase_words(&file), 24);
    }

    #[test]
    fn a_recovery_needs_a_phrase_and_a_strong_new_password() {
        let strong = "correct horse battery staple 7Gz";
        let ok =
            validate_recovery("example.com", "ada", "  one two\n three ", strong, strong).unwrap();
        assert_eq!(ok.phrase.as_str(), "one two three");
        assert!(validate_recovery("example.com", "ada", "  ", strong, strong).is_err());
        let words = crate::recovery::sheet::tests::words();
        let pasted = crate::recovery::sheet::text(&words, crate::recovery::sheet::tests::date());
        let from_file = validate_recovery("example.com", "ada", &pasted, strong, strong).unwrap();
        assert_eq!(from_file.phrase.as_str(), words.join(" "));
        assert!(validate_recovery("example.com", "ada", "one", "weak", "weak").is_err());
    }

    #[test]
    fn a_password_built_from_the_username_is_weak() {
        assert!(
            validate_new_account("example.com", "adalovelace", "adalovelace1", "adalovelace1")
                .is_err()
        );
    }
}
