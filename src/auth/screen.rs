//! Drives the sign-in and create-account screens: reads what the form asked
//! for, runs the flow, and moves the screen to its next step.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rustls_pki_types::CertificateDer;
use sealbook_client::{certificate_fingerprint, fetch_server_certificate, ClientError, LocalState};
use sealbook_core::{
    normalize_username, phrase_check_positions, phrase_word_matches, PHRASE_CHECK_ATTEMPTS,
};
use sealbook_vault::store::{self, Store, StoreError};
use sealbook_vault::{AccountEntry, ServerTrust, VaultError, VaultHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use zeroize::Zeroizing;

use super::flows::{
    self, normalise_server, validate_new_account, validate_recovery, JoinOutcome, Registered,
    ServerCheck, ServerReport,
};
use super::qr;
use super::{hand_over, lock_name, secret, touch_id};
use crate::app::models::strings;
use crate::recovery::print::Printed;
use crate::{AppWindow, AuthBridge, AuthStep, ServerFact};

/// A registered account that has not yet proved its phrase was written down.
/// The account exists on the server already; the device adopts it afterwards.
struct Pending {
    state: LocalState,
    password: Zeroizing<String>,
    phrase: Zeroizing<String>,
    positions: Vec<usize>,
    wrong: u32,
    purpose: PhraseFor,
}

/// Why a phrase is being shown. Only a new account goes on to the first-run setup.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PhraseFor {
    NewAccount,
    Recovery,
}

/// A request to join an account that another device has yet to approve.
struct Joining {
    cancel: Arc<AtomicBool>,
    /// Set once approved; the account password is asked for only then.
    approved: Option<Box<LocalState>>,
}

/// What to run again once the server's certificate is trusted.
type Retry = Box<dyn FnOnce(&Shared)>;

/// A certificate waiting for a yes or a no, and the action it interrupted.
struct TrustPrompt {
    server: String,
    cert: CertificateDer<'static>,
    /// The certificate chains to a public root, so accepting drops the pin
    /// instead of pinning a leaf that is replaced at every renewal.
    public: bool,
    back: AuthStep,
    retry: Retry,
}

const REGISTER_INTRO: &str = "Write these 24 words down, in order. They are the only way back into your account if you forget your password, and they are shown once.";
const RECOVER_INTRO: &str = "Your account is recovered. The phrase you used no longer works, and this new one replaces it. Write these 24 words down, in order. They are shown once.";

/// The lock screen's sign-out button is the way on, and it says what is lost.
const OTHER_DEVICE: &str = "This saved copy was made on another device, or this one's security chip has been reset or replaced, so it cannot be opened here. Sign out of this device, then add the account again by pairing or with your recovery phrase.";

/// A plain http server waiting for a yes or a no.
struct CleartextPrompt {
    server: String,
    back: AuthStep,
}

pub struct Auth {
    ui: slint::Weak<AppWindow>,
    vault: VaultHandle,
    data_root: PathBuf,
    /// What the network flows and the vault trust; set per server before each use.
    trust: ServerTrust,
    /// A certificate given on the command line, trusted for every server.
    flag_pin: Option<CertificateDer<'static>>,
    /// The server and pin of a yes that no account has saved yet.
    accepted: Option<(String, Option<CertificateDer<'static>>)>,
    prompt: Option<TrustPrompt>,
    cleartext_prompt: Option<CleartextPrompt>,
    /// The plain http server accepted since launch.
    cleartext_accepted: Option<String>,
    pending: Option<Pending>,
    joining: Option<Joining>,
}

pub type Shared = Rc<RefCell<Auth>>;

/// Deletes the saved copy of an account and drops it from the list. Its data
/// stays on the server, so it can be added again by pairing or recovery.
pub fn remove_saved_account(root: &Path, account: &AccountEntry) -> Result<(), String> {
    match std::fs::remove_dir_all(Store::account_dir(root, account.account_id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => store::forget_account(root, account.account_id).map_err(|error| error.to_string()),
    }
}

/// The server as the screens name it. Plain http stays in view.
fn server_label(server: &str) -> &str {
    server.strip_prefix("https://").unwrap_or(server)
}

/// Shows what the check of `server` found and lets the forms use it. `pinned` is
/// whether its certificate is trusted here rather than by a public authority.
pub(crate) fn show_server(
    bridge: &AuthBridge<'_>,
    server: &str,
    report: &ServerReport,
    pinned: bool,
) {
    let fact = |label: &str, value: &str, warning: bool| ServerFact {
        label: label.into(),
        value: value.into(),
        warning,
    };
    let version = report.version.as_deref();
    let mut facts = vec![
        fact("Version", version.unwrap_or("Not reported"), false),
        fact("Protocol", &report.protocol, false),
    ];
    if server.starts_with("https://") {
        facts.push(fact("Encryption", "TLS 1.3, post-quantum", false));
        let vouched = if pinned {
            "Trusted by you"
        } else {
            "Public authority"
        };
        facts.push(fact("Certificate", vouched, false));
    } else {
        facts.push(fact("Encryption", "None (plain http)", true));
    }
    bridge.set_server(server.into());
    bridge.set_server_label(server_label(server).into());
    bridge.set_server_facts(ModelRc::new(VecModel::from(facts)));
    bridge.set_server_warnings(strings(&report.warnings));
    bridge.set_checked_server(server.into());
}

/// `name` is shown in place of the username, if the person asked for that.
pub(crate) fn show_account(
    bridge: &AuthBridge<'_>,
    server: &str,
    username: &str,
    name: Option<&str>,
) {
    let shown = name.unwrap_or(username);
    bridge.set_server_hint(server.into());
    bridge.set_server(server.into());
    bridge.set_server_label(server_label(server).into());
    bridge.set_checked_server("".into());
    bridge.set_username_hint(username.into());
    bridge.set_shown_name(shown.into());
    bridge.set_initial(crate::display::initials(shown).into());
}

/// The first screen: unlocking the account already on this device, or adding
/// one when there is none. `prefer` picks the account to unlock.
pub fn show_home(ui: &AppWindow, data_root: &std::path::Path, prefer: Option<&AccountEntry>) {
    let bridge = ui.global::<AuthBridge>();
    let accounts = store::read_accounts(data_root);
    let chosen = prefer
        .and_then(|wanted| accounts.iter().find(|a| a.account_id == wanted.account_id))
        .or_else(|| accounts.first());
    if let Some(account) = chosen {
        let name = lock_name::load(data_root, account);
        show_account(&bridge, &account.server, &account.username, name.as_deref());
    }
    bridge.set_has_accounts(chosen.is_some());
    bridge.set_touch_id_ready(chosen.is_some_and(|account| touch_id_ready(data_root, account)));
    bridge.set_error("".into());
    bridge.set_step(if chosen.is_some() {
        AuthStep::Unlock
    } else {
        AuthStep::Server
    });
}

fn touch_id_ready(data_root: &Path, account: &AccountEntry) -> bool {
    touch_id::is_on(data_root, account) && touch_id::available()
}

fn saved_account(root: &Path, server: &str, username: &str) -> Option<AccountEntry> {
    store::read_accounts(root)
        .into_iter()
        .find(|account| account.server == server && account.username == username)
}

impl Auth {
    pub fn new(ui: &AppWindow, vault: VaultHandle, data_root: PathBuf, trust: ServerTrust) -> Self {
        let flag_pin = trust.get();
        show_home(ui, &data_root, None);
        Self {
            ui: ui.as_weak(),
            vault,
            data_root,
            trust,
            flag_pin,
            accepted: None,
            prompt: None,
            cleartext_prompt: None,
            cleartext_accepted: None,
            pending: None,
            joining: None,
        }
    }

    fn show_step(&mut self, step: AuthStep) {
        self.with_bridge(|bridge| {
            bridge.set_error("".into());
            bridge.set_step(step);
        });
    }

    fn with_bridge(&self, apply: impl FnOnce(&AuthBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<AuthBridge>());
        }
    }

    fn fail(&self, message: &str) {
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error(message.into());
        });
    }

    /// Points the network flows and the vault at the certificate the person
    /// just accepted for `server`, or else at the command-line one. A pin saved
    /// with an account is sealed, so the vault takes that up itself at unlock.
    fn use_server(&self, server: &str) {
        match &self.accepted {
            Some((accepted_for, pin)) if accepted_for == server => self.trust.accept(pin.clone()),
            _ => self.trust.set(self.flag_pin.clone()),
        }
    }

    /// Asks before an unencrypted connection leaves this computer. True while
    /// the answer is awaited, so the caller must send nothing yet.
    fn asks_about_cleartext(&mut self, server: &str) -> bool {
        if !flows::is_exposed(server) || self.cleartext_accepted.as_deref() == Some(server) {
            return false;
        }
        let Some(ui) = self.ui.upgrade() else {
            return true;
        };
        let bridge = ui.global::<AuthBridge>();
        self.cleartext_prompt = Some(CleartextPrompt {
            server: server.to_string(),
            back: bridge.get_step(),
        });
        bridge.set_error("".into());
        bridge.set_cleartext_server(server.into());
        bridge.set_step(AuthStep::Cleartext);
        true
    }

    /// Goes back to the form. After a yes the screen submits it again.
    fn answer_cleartext(&mut self, accepted: bool) {
        let Some(prompt) = self.cleartext_prompt.take() else {
            return;
        };
        if accepted {
            self.cleartext_accepted = Some(prompt.server);
        }
        self.show_step(prompt.back);
    }

    /// Shows why when another account already holds this install.
    fn refuses_another_account(&self, server: &str, username: &str) -> bool {
        let accounts = store::read_accounts(&self.data_root);
        match flows::check_one_account(&accounts, server, username) {
            Ok(()) => false,
            Err(message) => {
                self.fail(&message);
                true
            }
        }
    }

    /// Removes a Touch ID unlock that can no longer work, and says why.
    fn drop_touch_id(&self, account: &AccountEntry, reason: &str) {
        let message = match touch_id::turn_off(&self.data_root, account) {
            Ok(()) => format!(
                "{reason} Touch ID unlock is now off. Unlock with your password, then turn it on again in Settings."
            ),
            Err(error) => format!("{reason} Touch ID unlock could not be removed: {error}"),
        };
        self.with_bridge(|bridge| bridge.set_touch_id_ready(false));
        self.fail(&message);
    }

    fn start(&self) {
        self.with_bridge(|bridge| {
            bridge.set_error("".into());
            bridge.set_busy(true);
        });
    }

    fn enter_app(&mut self, entry: AccountEntry) {
        crate::app::controller::signed_in(entry);
        self.pending = None;
        // The account holds it now.
        self.accepted = None;
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error("".into());
            bridge.set_phrase_words(ModelRc::default());
            bridge.set_phrase_note("".into());
            bridge.set_recover_phrase("".into());
            bridge.set_step(AuthStep::Main);
        });
    }

    fn show_phrase(
        &mut self,
        registered: Registered,
        password: Zeroizing<String>,
        purpose: PhraseFor,
    ) {
        let intro = match purpose {
            PhraseFor::NewAccount => REGISTER_INTRO,
            PhraseFor::Recovery => RECOVER_INTRO,
        };
        let positions = phrase_check_positions(registered.phrase.split_whitespace().count());
        let words = crate::recovery::bare_words(&registered.phrase);
        self.pending = Some(Pending {
            state: registered.state,
            password,
            phrase: registered.phrase,
            positions,
            wrong: 0,
            purpose,
        });
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error("".into());
            bridge.set_phrase_words(strings(words));
            bridge.set_phrase_intro(intro.into());
            bridge.set_phrase_note("".into());
            // The phrase it was recovered with has stopped working.
            bridge.set_recover_phrase("".into());
            bridge.set_step(AuthStep::Phrase);
        });
    }

    /// Whether the new phrase went onto the clipboard.
    fn copy_phrase(&self) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        match crate::app::controller::copy_recovery_phrase(&pending.phrase) {
            Ok(()) => true,
            Err(error) => {
                self.with_bridge(|bridge| {
                    bridge.set_error(format!("Could not copy the words: {error}").into());
                });
                false
            }
        }
    }

    fn print_phrase(&self) {
        let Some(pending) = &self.pending else {
            return;
        };
        let words: Vec<&str> = pending.phrase.split_whitespace().collect();
        let result = crate::recovery::print::print(&words, crate::recovery::today());
        self.with_bridge(|bridge| match result {
            Ok(Printed::Dialog) => {}
            Ok(Printed::Viewer) => bridge.set_phrase_note(crate::recovery::PRINT_IN_VIEWER.into()),
            Err(error) => bridge.set_error(format!("Could not print the words: {error}").into()),
        });
    }

    fn show_join_code(&self, words: &str, qr_text: &str) {
        let image = qr::image(qr_text).unwrap_or_default();
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_join_code(words.into());
            bridge.set_join_qr(image);
            bridge.set_step(AuthStep::Joinwait);
        });
    }

    /// Stops waiting for approval and goes back to the form, saying why if it
    /// was not the user's own choice.
    fn end_join(&mut self, message: &str) {
        if let Some(joining) = self.joining.take() {
            joining.cancel.store(true, Ordering::Relaxed);
        }
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error(message.into());
            bridge.set_join_code("".into());
            bridge.set_step(AuthStep::Signin);
        });
    }

    fn ask_for_words(&mut self) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        pending.wrong = 0;
        let labels = pending
            .positions
            .iter()
            .map(|position| format!("Word {}", position + 1))
            .collect::<Vec<_>>();
        self.with_bridge(|bridge| {
            bridge.set_error("".into());
            bridge.set_check_labels(strings(labels));
            bridge.set_step(AuthStep::Check);
        });
    }

    /// Back to the phrase with a fresh choice of words, so retyping from memory
    /// of the last three gets nowhere.
    fn look_again(&mut self, message: &str) {
        if let Some(pending) = &mut self.pending {
            pending.positions = phrase_check_positions(pending.phrase.split_whitespace().count());
            pending.wrong = 0;
        }
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error(message.into());
            bridge.set_step(AuthStep::Phrase);
        });
    }
}

fn describe(error: &VaultError) -> String {
    match error {
        VaultError::Store(StoreError::OtherDevice) => OTHER_DEVICE.into(),
        error => error.to_string(),
    }
}

/// Why the server did not let a device in.
fn sign_in_refusal(error: &ClientError) -> String {
    if error.http_status() == Some(0) {
        return "The server could not be reached. Check the connection and try again.".into();
    }
    if error.is_wrong_password() {
        return "That password is not right.".into();
    }
    error.to_string()
}

/// Where the password for an unlock came from.
#[derive(Clone, Copy, PartialEq)]
enum PasswordSource {
    Typed,
    TouchId,
}

fn sign_in(
    auth: &Shared,
    server: &str,
    username: &str,
    password: Zeroizing<String>,
    source: PasswordSource,
) {
    let server = match normalise_server(server) {
        Ok(server) => server,
        Err(message) => return auth.borrow().fail(message),
    };
    let username = normalize_username(username);
    let account = saved_account(&auth.borrow().data_root, &server, &username);
    let Some(account) = account else {
        return auth.borrow().fail("That account is not on this device.");
    };
    if auth.borrow_mut().asks_about_cleartext(&account.server) {
        return;
    }
    auth.borrow().start();
    auth.borrow().use_server(&account.server);
    let reply = auth
        .borrow()
        .vault
        .unlock(account.clone(), hand_over(password.clone()));
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(entry)) => auth.borrow_mut().enter_app(entry),
            // Only an unlock with nothing saved waits for the server, so this
            // is the one place the lock screen hears of a changed certificate.
            Ok(Err(VaultError::UntrustedCertificate)) => {
                let server = account.server.clone();
                offer_trust(
                    &auth,
                    &server,
                    Box::new(move |auth| {
                        sign_in(auth, &account.server, &account.username, password, source)
                    }),
                );
            }
            Ok(Err(VaultError::Store(StoreError::WrongPassword)))
                if source == PasswordSource::TouchId =>
            {
                auth.borrow()
                    .drop_touch_id(&account, "The saved password no longer works.");
            }
            Ok(Err(VaultError::Store(StoreError::WrongPassword))) => {
                auth.borrow().fail("That password is not right. Try again.")
            }
            Ok(Err(error)) => auth.borrow().fail(&describe(&error)),
            Err(_) => auth
                .borrow()
                .fail("The vault stopped before it could open."),
        }
    });
}

fn unlock_with_touch_id(auth: &Shared, server: &str, username: &str) {
    let root = auth.borrow().data_root.clone();
    let Some(account) = saved_account(&root, server, username) else {
        return auth.borrow().fail("That account is not on this device.");
    };
    // Asked first, so the finger is not wanted twice.
    if auth.borrow_mut().asks_about_cleartext(&account.server) {
        return;
    }
    auth.borrow().start();
    // The prompt blocks its thread until it is answered.
    let reply = flows::run({
        let account = account.clone();
        move || async move { touch_id::password(&root, &account) }
    });
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(password)) => sign_in(
                &auth,
                &account.server,
                &account.username,
                password,
                PasswordSource::TouchId,
            ),
            Ok(Err(error)) => {
                let auth = auth.borrow();
                match error.message() {
                    Some(message) if error.is_permanent() => auth.drop_touch_id(&account, &message),
                    Some(message) => auth.fail(&format!("{message} Unlock with your password.")),
                    None => auth.fail(""),
                }
            }
            Err(_) => auth.borrow().fail("Touch ID stopped unexpectedly."),
        }
    });
}

/// Finds out whether a usable Sealbook server is at `server`, before any form asks
/// for an account on it.
fn check_server(auth: &Shared, server: &str) {
    let server = match normalise_server(server) {
        Ok(server) => server,
        Err(message) => return auth.borrow().fail(message),
    };
    if auth.borrow_mut().asks_about_cleartext(&server) {
        return;
    }
    auth.borrow().start();
    auth.borrow()
        .with_bridge(|bridge| bridge.set_checked_server("".into()));
    auth.borrow().use_server(&server);
    let pinned = auth.borrow().trust.get();
    let was_pinned = pinned.is_some();
    let reply = flows::run({
        let server = server.clone();
        move || flows::check_server(server, pinned)
    });
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(ServerCheck::Usable(report))) => auth.borrow().with_bridge(|bridge| {
                bridge.set_busy(false);
                show_server(bridge, &server, &report, was_pinned);
            }),
            Ok(Ok(ServerCheck::Refused(message))) => auth.borrow().fail(&message),
            Ok(Ok(ServerCheck::TimedOut)) => auth.borrow().fail(&format!(
                "{server} took too long to answer. Check the address, and that the server is running."
            )),
            Ok(Err(error)) if needs_trust(&error, &server) => offer_trust(
                &auth,
                &server.clone(),
                Box::new(move |auth| check_server(auth, &server)),
            ),
            Ok(Err(error)) => auth
                .borrow()
                .fail(&flows::server_check_failure(&error, &server)),
            Err(_) => auth
                .borrow()
                .fail("Checking the server stopped unexpectedly."),
        }
    });
}

fn register(auth: &Shared, server: &str, username: &str, password: &str, confirm: &str) {
    let account = match validate_new_account(server, username, password, confirm) {
        Ok(account) => account,
        Err(message) => return auth.borrow().fail(&message),
    };
    if auth
        .borrow()
        .refuses_another_account(&account.server, &account.username)
    {
        return;
    }
    if auth.borrow_mut().asks_about_cleartext(&account.server) {
        return;
    }
    auth.borrow().start();
    auth.borrow().use_server(&account.server);
    let password = account.password.clone();
    let pinned = auth.borrow().trust.get();
    let (server, username, retry_password, retry_confirm) = (
        account.server.clone(),
        account.username.clone(),
        password.clone(),
        secret(confirm),
    );
    let reply = flows::run(move || flows::register(account, pinned));
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(registered)) => {
                auth.borrow_mut()
                    .show_phrase(registered, password, PhraseFor::NewAccount)
            }
            Ok(Err(error)) => failed(
                &auth,
                error,
                &server.clone(),
                Box::new(move |auth| {
                    register(auth, &server, &username, &retry_password, &retry_confirm)
                }),
            ),
            Err(_) => auth
                .borrow()
                .fail("Creating the account stopped unexpectedly."),
        }
    });
}

fn recover(
    auth: &Shared,
    server: &str,
    username: &str,
    phrase: &str,
    password: &str,
    confirm: &str,
) {
    let recovery = match validate_recovery(server, username, phrase, password, confirm) {
        Ok(recovery) => recovery,
        Err(message) => return auth.borrow().fail(&message),
    };
    if auth
        .borrow()
        .refuses_another_account(&recovery.server, &recovery.username)
    {
        return;
    }
    if auth.borrow_mut().asks_about_cleartext(&recovery.server) {
        return;
    }
    auth.borrow().start();
    auth.borrow().use_server(&recovery.server);
    let password = recovery.password.clone();
    let pinned = auth.borrow().trust.get();
    let (server, username, phrase, retry_password) = (
        recovery.server.clone(),
        recovery.username.clone(),
        recovery.phrase.clone(),
        password.clone(),
    );
    let reply = flows::run(move || flows::recover(recovery, pinned));
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(recovered)) => {
                auth.borrow_mut()
                    .show_phrase(recovered, password, PhraseFor::Recovery)
            }
            Ok(Err(error)) => failed(
                &auth,
                error,
                &server.clone(),
                Box::new(move |auth| {
                    recover(
                        auth,
                        &server,
                        &username,
                        &phrase,
                        &retry_password,
                        &retry_password,
                    )
                }),
            ),
            Err(_) => auth
                .borrow()
                .fail("Recovering the account stopped unexpectedly."),
        }
    });
}

fn join(auth: &Shared, server: &str, username: &str) {
    let server = match normalise_server(server) {
        Ok(server) => server,
        Err(message) => return auth.borrow().fail(message),
    };
    let username = normalize_username(username);
    if username.is_empty() {
        return auth.borrow().fail("Enter your username.");
    }
    // Already paired here: that is a plain unlock, not a new pairing.
    let known = store::read_accounts(&auth.borrow().data_root)
        .into_iter()
        .find(|account| account.server == server && account.username == username);
    if let Some(known) = known {
        let ui = auth.borrow().ui.upgrade();
        if let Some(ui) = ui {
            show_home(&ui, &auth.borrow().data_root, Some(&known));
        }
        return;
    }
    if auth.borrow().refuses_another_account(&server, &username) {
        return;
    }
    if auth.borrow_mut().asks_about_cleartext(&server) {
        return;
    }
    auth.borrow().start();
    let cancel = Arc::new(AtomicBool::new(false));
    auth.borrow_mut().joining = Some(Joining {
        cancel: Arc::clone(&cancel),
        approved: None,
    });
    auth.borrow().use_server(&server);
    let pinned = auth.borrow().trust.get();
    let retry_target = (server.clone(), username.clone());
    let description = format!("Sealbook for desktop on {}", std::env::consts::OS);
    let (code_sender, code_receiver) = tokio::sync::oneshot::channel();
    let outcome = flows::run({
        let cancel = Arc::clone(&cancel);
        move || flows::join(server, username, pinned, description, cancel, code_sender)
    });

    let shown = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match code_receiver.await {
            Ok(Ok(code)) => shown.borrow().show_join_code(&code.words, &code.qr_text),
            Ok(Err(error)) => {
                shown.borrow_mut().end_join("");
                let (server, username) = retry_target;
                failed(
                    &shown,
                    error,
                    &server.clone(),
                    Box::new(move |auth| join(auth, &server, &username)),
                );
            }
            Err(_) => {}
        }
    });

    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        let outcome = outcome.await;
        let current = auth
            .borrow()
            .joining
            .as_ref()
            .is_some_and(|joining| Arc::ptr_eq(&joining.cancel, &cancel));
        if !current || cancel.load(Ordering::Relaxed) {
            return;
        }
        match outcome {
            Ok(Ok(JoinOutcome::Approved(state))) => {
                let mut guard = auth.borrow_mut();
                if let Some(joining) = &mut guard.joining {
                    joining.approved = Some(state);
                }
                guard.with_bridge(|bridge| {
                    bridge.set_busy(false);
                    bridge.set_error("".into());
                    bridge.set_step(AuthStep::Joinpassword);
                });
            }
            Ok(Ok(JoinOutcome::Expired)) => auth
                .borrow_mut()
                .end_join("That request expired or was refused. Ask again."),
            Ok(Ok(JoinOutcome::Cancelled)) => {}
            Ok(Err(error)) => auth.borrow_mut().end_join(&error.to_string()),
            Err(_) => auth.borrow_mut().end_join("Joining stopped unexpectedly."),
        }
    });
}

fn finish_join(auth: &Shared, password: &str) {
    if password.is_empty() {
        return auth.borrow().fail("Enter your password.");
    }
    // Kept until the password is proved, so a mistyped one can be tried again
    // without pairing afresh.
    let state = auth
        .borrow()
        .joining
        .as_ref()
        .and_then(|joining| joining.approved.clone());
    let Some(state) = state else { return };
    auth.borrow().start();
    let pinned = auth.borrow().trust.get();
    let checked = flows::run({
        let password = secret(password);
        move || flows::sign_in_paired(*state, pinned, password)
    });
    let password = secret(password);
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        let state = match checked.await {
            Ok(Ok(state)) => state,
            Ok(Err(error)) => return auth.borrow().fail(&sign_in_refusal(&error)),
            Err(_) => return auth.borrow().fail("Signing in stopped unexpectedly."),
        };
        if auth.borrow().joining.is_none() {
            return;
        }
        let reply = auth.borrow().vault.adopt(state, hand_over(password));
        match reply.await {
            Ok(Ok(entry)) => {
                auth.borrow_mut().joining = None;
                auth.borrow_mut().enter_app(entry);
            }
            Ok(Err(error)) => auth.borrow_mut().end_join(&describe(&error)),
            Err(_) => auth
                .borrow_mut()
                .end_join("The vault stopped before it could open."),
        }
    });
}

/// Whether the server's certificate was refused, which a person can overrule.
fn needs_trust(error: &ClientError, server: &str) -> bool {
    error.is_untrusted_certificate() && server.starts_with("https://")
}

/// Shows a failure, or, when the server's certificate was refused, offers to
/// trust it and then runs `retry`.
fn failed(auth: &Shared, error: ClientError, server: &str, retry: Retry) {
    if !needs_trust(&error, server) {
        return auth.borrow().fail(&error.to_string());
    }
    offer_trust(auth, server, retry);
}

/// Shows the certificate `server` presents, for a yes that runs `retry`.
fn offer_trust(auth: &Shared, server: &str, retry: Retry) {
    let back = auth
        .borrow()
        .ui
        .upgrade()
        .map_or(AuthStep::Signin, |ui| ui.global::<AuthBridge>().get_step());
    let owned = server.to_string();
    let probe = flows::run(move || async move { fetch_server_certificate(&owned).await });
    let auth = Rc::clone(auth);
    let server = server.to_string();
    let _ = slint::spawn_local(async move {
        match probe.await {
            Ok(Ok(presented)) => {
                // A pin was in force and the server presented something else.
                let changed = {
                    let auth = auth.borrow();
                    auth.trust
                        .get()
                        .is_some_and(|pin| auth.flag_pin.as_ref() != Some(&pin))
                };
                let print = certificate_fingerprint(&presented.certificate);
                let public = presented.publicly_trusted;
                auth.borrow_mut().prompt = Some(TrustPrompt {
                    server: server.clone(),
                    cert: presented.certificate,
                    public,
                    back,
                    retry,
                });
                auth.borrow().with_bridge(|bridge| {
                    bridge.set_busy(false);
                    bridge.set_error("".into());
                    bridge.set_trust_server(server.as_str().into());
                    bridge.set_trust_fingerprint(strings(print.split(':')));
                    bridge.set_trust_changed(changed);
                    bridge.set_trust_public(public);
                    bridge.set_step(AuthStep::Trust);
                });
            }
            Ok(Err(error)) => auth
                .borrow()
                .fail(&format!("Could not reach {server}: {error}")),
            Err(_) => auth
                .borrow()
                .fail("Checking the server stopped unexpectedly."),
        }
    });
}

fn trust_server(auth: &Shared) {
    let Some(prompt) = auth.borrow_mut().prompt.take() else {
        return;
    };
    // One that chains to a public root was refused only because a pin stood in
    // its way. Pinning its leaf would refuse it again at every renewal.
    let pin = (!prompt.public).then_some(prompt.cert);
    auth.borrow_mut().accepted = Some((prompt.server, pin));
    auth.borrow().with_bridge(|bridge| {
        bridge.set_error("".into());
        bridge.set_step(prompt.back);
    });
    (prompt.retry)(auth);
}

fn cancel_trust(auth: &Shared) {
    let back = auth.borrow_mut().prompt.take().map(|prompt| prompt.back);
    auth.borrow().with_bridge(|bridge| {
        bridge.set_busy(false);
        bridge.set_step(back.unwrap_or(AuthStep::Signin));
    });
}

fn cancel_join(auth: &Shared) {
    auth.borrow_mut().end_join("");
}

fn confirm_words(auth: &Shared, typed: [SharedString; 3]) {
    let adoption = {
        let mut guard = auth.borrow_mut();
        let Some(pending) = &mut guard.pending else {
            return;
        };
        let right = pending
            .positions
            .iter()
            .zip(&typed)
            .all(|(&position, word)| phrase_word_matches(&pending.phrase, position, word));
        if !right {
            pending.wrong += 1;
            if pending.wrong >= PHRASE_CHECK_ATTEMPTS {
                guard.look_again("That was not right. Look at your phrase once more.");
            } else {
                guard.fail("One of those words is not right. Check what you wrote down.");
            }
            return;
        }
        (
            pending.state.clone(),
            pending.password.clone(),
            pending.purpose,
        )
    };
    auth.borrow().start();
    let reply = auth.borrow().vault.adopt(adoption.0, hand_over(adoption.1));
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(entry)) => {
                // Before the app opens, which is when the controller looks for it.
                let marked = (adoption.2 == PhraseFor::NewAccount)
                    .then(|| crate::onboarding::mark(&auth.borrow().data_root, &entry));
                // Not worth refusing a new account its vault over.
                if let Some(Err(error)) = marked {
                    eprintln!("remember the first-run setup: {error}");
                }
                auth.borrow_mut().enter_app(entry);
            }
            Ok(Err(error)) => auth.borrow().fail(&describe(&error)),
            Err(_) => auth
                .borrow()
                .fail("The vault stopped before it could open."),
        }
    });
}

fn save_phrase(auth: &Shared) {
    let Some(words) = auth
        .borrow()
        .pending
        .as_ref()
        .map(|pending| crate::recovery::owned_words(&pending.phrase))
    else {
        return;
    };
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        let result = crate::recovery::save(words).await;
        auth.borrow().with_bridge(|bridge| match result {
            Ok(Some(name)) => {
                bridge.set_error("".into());
                bridge.set_phrase_note(crate::recovery::saved_message(&name).into());
            }
            Ok(None) => {}
            Err(error) => bridge.set_error(error.into()),
        });
    });
}

/// Fills the recover form's phrase from a file the person picks.
fn import_phrase(auth: &Shared) {
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        let result = crate::recovery::import().await;
        auth.borrow().with_bridge(|bridge| match result {
            Ok(Some(phrase)) => {
                bridge.set_error("".into());
                bridge.set_recover_phrase(phrase.as_str().into());
            }
            Ok(None) => {}
            Err(error) => bridge.set_error(error.into()),
        });
    });
}

/// Signs out from the lock screen, for someone who cannot unlock: a forgotten
/// password, or handing the device on. Nothing is open, so there is nothing to
/// save first.
fn sign_out(auth: &Shared) {
    let Some(ui) = auth.borrow().ui.upgrade() else {
        return;
    };
    let bridge = ui.global::<AuthBridge>();
    let (server, username) = (bridge.get_server_hint(), bridge.get_username_hint());
    let root = auth.borrow().data_root.clone();
    let Some(account) = store::read_accounts(&root)
        .into_iter()
        .find(|account| account.server == server.as_str() && account.username == username.as_str())
    else {
        return show_home(&ui, &root, None);
    };
    auth.borrow().start();
    // The vault should already be locked; this makes sure before its folder goes.
    drop(auth.borrow().vault.lock());
    let reply = auth.borrow().vault.end_saved_sessions(account.account_id);
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        // Failing leaves the sessions to expire, which must not keep the
        // account on this device.
        let _ = reply.await;
        let removed = remove_saved_account(&root, &account);
        crate::app::controller::forget_reminders();
        let Some(ui) = auth.borrow().ui.upgrade() else {
            return;
        };
        ui.global::<AuthBridge>().set_busy(false);
        show_home(&ui, &root, None);
        if let Err(message) = removed {
            ui.global::<AuthBridge>().set_error(
                format!("Signed out, but not everything saved here was removed: {message}").into(),
            );
        }
    });
}

pub fn wire(ui: &AppWindow, auth: &Shared) {
    let bridge = ui.global::<AuthBridge>();

    let shared = Rc::clone(auth);
    bridge.on_unlock(move |server, username, password| {
        sign_in(
            &shared,
            &server,
            &username,
            secret(&password),
            PasswordSource::Typed,
        );
    });
    let shared = Rc::clone(auth);
    bridge.on_unlock_with_touch_id(move |server, username| {
        unlock_with_touch_id(&shared, &server, &username);
    });
    let shared = Rc::clone(auth);
    bridge.on_check_server(move |server| check_server(&shared, &server));
    let shared = Rc::clone(auth);
    bridge.on_register(move |server, username, password, confirm| {
        register(&shared, &server, &username, &password, &confirm);
    });
    let shared = Rc::clone(auth);
    bridge.on_recover(move |server, username, phrase, password, confirm| {
        recover(&shared, &server, &username, &phrase, &password, &confirm);
    });
    let shared = Rc::clone(auth);
    bridge.on_join(move |server, username| join(&shared, &server, &username));
    let shared = Rc::clone(auth);
    bridge.on_finish_join(move |password| finish_join(&shared, &password));
    let shared = Rc::clone(auth);
    bridge.on_accept_trust(move || trust_server(&shared));
    let shared = Rc::clone(auth);
    bridge.on_cancel_trust(move || cancel_trust(&shared));
    let shared = Rc::clone(auth);
    bridge.on_answer_cleartext(move |accepted| shared.borrow_mut().answer_cleartext(accepted));
    let shared = Rc::clone(auth);
    bridge.on_cancel_join(move || cancel_join(&shared));
    let shared = Rc::clone(auth);
    bridge.on_show_step(move |step| shared.borrow_mut().show_step(step));
    let shared = Rc::clone(auth);
    bridge.on_phrase_saved(move || shared.borrow_mut().ask_for_words());
    let shared = Rc::clone(auth);
    bridge.on_confirm_words(move |a, b, c| {
        confirm_words(&shared, [a, b, c]);
    });
    let shared = Rc::clone(auth);
    bridge.on_show_phrase_again(move || shared.borrow_mut().look_again(""));
    let shared = Rc::clone(auth);
    bridge.on_copy_phrase(move || shared.borrow().copy_phrase());
    let shared = Rc::clone(auth);
    bridge.on_save_phrase(move || save_phrase(&shared));
    let shared = Rc::clone(auth);
    bridge.on_print_phrase(move || shared.borrow().print_phrase());
    let shared = Rc::clone(auth);
    bridge.on_import_phrase(move || import_phrase(&shared));
    let shared = Rc::clone(auth);
    bridge.on_sign_out(move || sign_out(&shared));
    bridge.on_count_words(|text| flows::count_phrase_words(&text) as i32);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(account_id: &str, username: &str) -> AccountEntry {
        serde_json::from_value(serde_json::json!({
            "account_id": account_id,
            "server": "https://example.com",
            "username": username,
        }))
        .unwrap()
    }

    #[test]
    fn the_lock_screen_hides_https_but_never_plain_http() {
        assert_eq!(server_label("https://example.com:8443"), "example.com:8443");
        assert_eq!(server_label("http://nas.local"), "http://nas.local");
    }

    #[test]
    fn a_checked_server_counts_only_while_the_address_is_unchanged() {
        let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
        let bridge = ui.global::<AuthBridge>();
        let root = std::env::temp_dir().join(format!("sealbook-server-{}", std::process::id()));
        show_home(&ui, &root, None);
        assert_eq!(bridge.get_step(), AuthStep::Server);
        assert!(!bridge.get_server_ready());

        let report = ServerReport {
            version: None,
            protocol: "sealbook-v2".into(),
            warnings: Vec::new(),
        };
        show_server(&bridge, "https://example.com", &report, false);
        assert!(bridge.get_server_ready());
        assert_eq!(bridge.get_server_label(), "example.com");

        bridge.set_server("https://example.org".into());
        assert!(!bridge.get_server_ready());
        bridge.set_server("https://example.com".into());
        assert!(bridge.get_server_ready());

        // The account's own server has not been checked by anyone.
        show_account(&bridge, "https://example.com", "ada", None);
        assert!(!bridge.get_server_ready());
    }

    #[test]
    fn every_form_leads_back_to_the_server_page_unless_an_account_is_here() {
        let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
        let bridge = ui.global::<AuthBridge>();
        let weak = ui.as_weak();
        bridge.on_show_step(move |step| {
            weak.unwrap().global::<AuthBridge>().set_step(step);
        });
        let (width, height) = (1100.0, 640.0);
        ui.window().set_size(slint::LogicalSize::new(width, height));
        let click_link = |step| {
            bridge.set_step(step);
            let _ = ui.window().take_snapshot();
            crate::app::shots::click(&ui, width - 60.0, height - 28.0);
            bridge.get_step()
        };

        bridge.set_has_accounts(false);
        for step in [AuthStep::Signin, AuthStep::Register, AuthStep::Recover] {
            assert_eq!(click_link(step), AuthStep::Server, "{step:?}");
        }
        bridge.set_has_accounts(true);
        assert_eq!(click_link(AuthStep::Recover), AuthStep::Recover);
    }

    #[test]
    fn removing_an_account_deletes_its_folder_and_entry() {
        let root = std::env::temp_dir().join(format!("sealbook-remove-{}", std::process::id()));
        let keep = entry("6f1c2b7e-3a4d-4e5f-8a9b-0c1d2e3f4a5b", "ada");
        let gone = entry("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d", "grace");
        for account in [&keep, &gone] {
            std::fs::create_dir_all(Store::account_dir(&root, account.account_id)).unwrap();
            store::remember_account(&root, account.clone()).unwrap();
        }

        remove_saved_account(&root, &gone).unwrap();

        assert!(!Store::account_dir(&root, gone.account_id).exists());
        assert!(Store::account_dir(&root, keep.account_id).exists());
        let left: Vec<_> = store::read_accounts(&root)
            .into_iter()
            .map(|a| a.account_id)
            .collect();
        assert_eq!(left, vec![keep.account_id]);
        // A folder already gone still drops the entry.
        remove_saved_account(&root, &keep).unwrap();
        remove_saved_account(&root, &keep).unwrap();
        assert!(store::read_accounts(&root).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unlocking_over_plain_http_asks_before_sending_anything() {
        let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
        let root = std::env::temp_dir().join(format!("sealbook-cleartext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut account = entry("6f1c2b7e-3a4d-4e5f-8a9b-0c1d2e3f4a5b", "ada");
        account.server = "http://nas.local".into();
        store::remember_account(&root, account.clone()).unwrap();
        let trust = ServerTrust::new(None);
        let vault = VaultHandle::spawn(
            sealbook_vault::VaultConfig {
                data_root: root.clone(),
                pinned_certificate: trust.clone(),
                device_kind: sealbook_core::CoreDeviceKind::Unknown,
                device_platform: "test".into(),
                hardware: None,
                timing: Default::default(),
            },
            std::sync::Arc::new(|_| {}),
        );
        let auth = Rc::new(RefCell::new(Auth::new(
            &ui,
            vault.clone(),
            root.clone(),
            trust,
        )));
        let bridge = ui.global::<AuthBridge>();

        sign_in(
            &auth,
            &account.server,
            &account.username,
            secret("a password"),
            PasswordSource::Typed,
        );
        assert_eq!(bridge.get_step(), AuthStep::Cleartext);
        assert!(!bridge.get_busy(), "nothing has started");

        auth.borrow_mut().answer_cleartext(false);
        assert_eq!(bridge.get_step(), AuthStep::Unlock);

        unlock_with_touch_id(&auth, &account.server, &account.username);
        assert_eq!(
            bridge.get_step(),
            AuthStep::Cleartext,
            "asked before the finger is"
        );

        vault.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }
}
