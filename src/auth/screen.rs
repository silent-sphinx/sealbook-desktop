//! Drives the sign-in and create-account screens: reads what the form asked
//! for, runs the flow, and moves the screen to its next step.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rustls_pki_types::CertificateDer;
use sealbook_client::LocalState;
use sealbook_core::{
    normalize_username, phrase_check_positions, phrase_word_matches, PHRASE_CHECK_ATTEMPTS,
};
use sealbook_vault::store;
use sealbook_vault::{AccountEntry, VaultError, VaultHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::flows::{
    self, normalise_server, validate_new_account, validate_recovery, JoinOutcome, Registered,
};
use super::qr;
use crate::{AppWindow, AuthBridge, AuthStep};

/// A registered account that has not yet proved its phrase was written down.
/// The account exists on the server already; the device adopts it afterwards.
struct Pending {
    state: LocalState,
    password: String,
    phrase: String,
    positions: Vec<usize>,
    wrong: u32,
}

/// A request to join an account that another device has yet to approve.
struct Joining {
    cancel: Arc<AtomicBool>,
    password: String,
}

const REGISTER_INTRO: &str = "Write these 24 words down, in order. They are the only way back into your account if you forget your password, and they are shown once.";
const RECOVER_INTRO: &str = "Your account is recovered. The phrase you used no longer works, and this new one replaces it. Write these 24 words down, in order. They are shown once.";

pub struct Auth {
    ui: slint::Weak<AppWindow>,
    vault: VaultHandle,
    data_root: PathBuf,
    pinned: Option<CertificateDer<'static>>,
    pending: Option<Pending>,
    joining: Option<Joining>,
}

pub type Shared = Rc<RefCell<Auth>>;

fn strings(items: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.into_iter().map(Into::into).collect();
    ModelRc::new(VecModel::from(items))
}

impl Auth {
    pub fn new(
        ui: &AppWindow,
        vault: VaultHandle,
        data_root: PathBuf,
        pinned: Option<CertificateDer<'static>>,
    ) -> Self {
        let bridge = ui.global::<AuthBridge>();
        if let Some(latest) = store::read_accounts(&data_root).first() {
            bridge.set_server_hint(latest.server.as_str().into());
            bridge.set_username_hint(latest.username.as_str().into());
        }
        Self {
            ui: ui.as_weak(),
            vault,
            data_root,
            pinned,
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

    fn start(&self) {
        self.with_bridge(|bridge| {
            bridge.set_error("".into());
            bridge.set_busy(true);
        });
    }

    fn enter_app(&mut self, entry: AccountEntry) {
        crate::app::controller::signed_in(entry);
        self.pending = None;
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error("".into());
            bridge.set_phrase_words(strings([]));
            bridge.set_step(AuthStep::Main);
        });
    }

    fn show_phrase(&mut self, registered: Registered, password: String, intro: &str) {
        let positions = phrase_check_positions(registered.phrase.split_whitespace().count());
        let words = registered
            .phrase
            .split_whitespace()
            .enumerate()
            .map(|(index, word)| format!("{}. {word}", index + 1))
            .collect::<Vec<_>>();
        self.pending = Some(Pending {
            state: registered.state,
            password,
            phrase: registered.phrase,
            positions,
            wrong: 0,
        });
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error("".into());
            bridge.set_phrase_words(strings(words));
            bridge.set_phrase_intro(intro.into());
            bridge.set_step(AuthStep::Phrase);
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
            bridge.set_step(AuthStep::Join);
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
    error.to_string()
}

fn sign_in(auth: &Shared, server: &str, username: &str, password: String) {
    let server = match normalise_server(server) {
        Ok(server) => server,
        Err(message) => return auth.borrow().fail(message),
    };
    let username = normalize_username(username);
    let account = store::read_accounts(&auth.borrow().data_root)
        .into_iter()
        .find(|account| account.server == server && account.username == username);
    let Some(account) = account else {
        return auth.borrow().fail(
            "This device is not set up for that account yet. Create an account, or join this \
             device from one that is signed in.",
        );
    };
    auth.borrow().start();
    let reply = auth.borrow().vault.unlock(account, password);
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(entry)) => auth.borrow_mut().enter_app(entry),
            Ok(Err(error)) => auth.borrow().fail(&describe(&error)),
            Err(_) => auth
                .borrow()
                .fail("The vault stopped before it could open."),
        }
    });
}

fn register(auth: &Shared, server: &str, username: &str, password: &str, confirm: &str) {
    let account = match validate_new_account(server, username, password, confirm) {
        Ok(account) => account,
        Err(message) => return auth.borrow().fail(&message),
    };
    auth.borrow().start();
    let password = account.password.clone();
    let pinned = auth.borrow().pinned.clone();
    let reply = flows::run(move || flows::register(account, pinned));
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(registered)) => {
                auth.borrow_mut()
                    .show_phrase(registered, password, REGISTER_INTRO)
            }
            Ok(Err(error)) => auth.borrow().fail(&error.to_string()),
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
    auth.borrow().start();
    let password = recovery.password.clone();
    let pinned = auth.borrow().pinned.clone();
    let reply = flows::run(move || flows::recover(recovery, pinned));
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(recovered)) => auth
                .borrow_mut()
                .show_phrase(recovered, password, RECOVER_INTRO),
            Ok(Err(error)) => auth.borrow().fail(&error.to_string()),
            Err(_) => auth
                .borrow()
                .fail("Recovering the account stopped unexpectedly."),
        }
    });
}

fn join(auth: &Shared, server: &str, username: &str, password: &str) {
    let server = match normalise_server(server) {
        Ok(server) => server,
        Err(message) => return auth.borrow().fail(message),
    };
    let username = normalize_username(username);
    if username.is_empty() || password.is_empty() {
        return auth.borrow().fail("Enter your username and password.");
    }
    auth.borrow().start();
    let cancel = Arc::new(AtomicBool::new(false));
    auth.borrow_mut().joining = Some(Joining {
        cancel: Arc::clone(&cancel),
        password: password.to_string(),
    });
    let pinned = auth.borrow().pinned.clone();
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
            Ok(Err(message)) => shown.borrow_mut().end_join(&message),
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
                let password = auth
                    .borrow_mut()
                    .joining
                    .take()
                    .map(|joining| joining.password);
                let Some(password) = password else { return };
                let reply = auth.borrow().vault.adopt(*state, password);
                match reply.await {
                    Ok(Ok(entry)) => auth.borrow_mut().enter_app(entry),
                    Ok(Err(error)) => auth.borrow_mut().end_join(&describe(&error)),
                    Err(_) => auth
                        .borrow_mut()
                        .end_join("The vault stopped before it could open."),
                }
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

fn cancel_join(auth: &Shared) {
    auth.borrow_mut().end_join("");
}

fn confirm_words(auth: &Shared, typed: [String; 3]) {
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
        (pending.state.clone(), pending.password.clone())
    };
    auth.borrow().start();
    let reply = auth.borrow().vault.adopt(adoption.0, adoption.1);
    let auth = Rc::clone(auth);
    let _ = slint::spawn_local(async move {
        match reply.await {
            Ok(Ok(entry)) => auth.borrow_mut().enter_app(entry),
            Ok(Err(error)) => auth.borrow().fail(&describe(&error)),
            Err(_) => auth
                .borrow()
                .fail("The vault stopped before it could open."),
        }
    });
}

pub fn wire(ui: &AppWindow, auth: &Shared) {
    let bridge = ui.global::<AuthBridge>();

    let shared = Rc::clone(auth);
    bridge.on_sign_in(move |server, username, password| {
        sign_in(&shared, &server, &username, password.into());
    });
    let shared = Rc::clone(auth);
    bridge.on_register(move |server, username, password, confirm| {
        register(&shared, &server, &username, &password, &confirm);
    });
    let shared = Rc::clone(auth);
    bridge.on_recover(move |server, username, phrase, password, confirm| {
        recover(&shared, &server, &username, &phrase, &password, &confirm);
    });
    let shared = Rc::clone(auth);
    bridge.on_join(move |server, username, password| join(&shared, &server, &username, &password));
    let shared = Rc::clone(auth);
    bridge.on_cancel_join(move || cancel_join(&shared));
    let shared = Rc::clone(auth);
    bridge.on_show_step(move |step| shared.borrow_mut().show_step(step));
    let shared = Rc::clone(auth);
    bridge.on_phrase_saved(move || shared.borrow_mut().ask_for_words());
    let shared = Rc::clone(auth);
    bridge.on_confirm_words(move |a, b, c| {
        confirm_words(&shared, [a.into(), b.into(), c.into()]);
    });
    let shared = Rc::clone(auth);
    bridge.on_show_phrase_again(move || shared.borrow_mut().look_again(""));
}
