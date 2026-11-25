//! The network side of auth. The client's futures are not `Send`, and reqwest
//! needs a tokio runtime that Slint's loop does not have, so each flow runs on a
//! thread of its own and hands its result back through a oneshot, which the UI
//! awaits inside `slint::spawn_local`.

use std::future::Future;

use sealbook_client::{ClientError, LocalState, SealbookClient};
use rustls_pki_types::CertificateDer;
use sealbook_core::strength::password_strength;
use tokio::sync::oneshot;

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
/// network can be tried.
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

/// What a new account's form asks for, checked before anything is sent.
pub struct NewAccount {
    pub server: String,
    pub username: String,
    pub password: String,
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
        password: password.to_string(),
    })
}

pub struct Registered {
    pub state: LocalState,
    pub phrase: String,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_address_is_tidied() {
        assert_eq!(normalise_server(" example.com/ ").unwrap(), "https://example.com");
        assert_eq!(normalise_server("http://127.0.0.1:8443").unwrap(), "http://127.0.0.1:8443");
        assert_eq!(normalise_server("https://a.example/x//").unwrap(), "https://a.example/x");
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
        assert_eq!((ok.server.as_str(), ok.username.as_str()), ("https://example.com", "ada"));
        assert!(validate_new_account("example.com", "ada", strong, "other").err().unwrap().contains("not the same"));
        assert!(validate_new_account("example.com", "ada", "password1", "password1").err().unwrap().contains("too easy"));
        assert!(validate_new_account("example.com", " ", strong, strong).is_err());
        assert!(validate_new_account("", "ada", strong, strong).is_err());
    }

    #[test]
    fn a_password_built_from_the_username_is_weak() {
        assert!(validate_new_account("example.com", "adalovelace", "adalovelace1", "adalovelace1").is_err());
    }
}
