//! Drives the sign-in and create-account screens: reads what the form asked
//! for, runs the flow, and moves the screen to its next step.

use std::cell::RefCell;
use std::rc::Rc;

use rustls_pki_types::CertificateDer;
use sealbook_client::LocalState;
use sealbook_core::{
    normalize_username, phrase_check_positions, phrase_word_matches, PHRASE_CHECK_ATTEMPTS,
};
use sealbook_vault::{AccountEntry, VaultError, VaultHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::flows::{self, normalise_server, validate_new_account, Registered};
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

pub struct Auth {
    ui: slint::Weak<AppWindow>,
    vault: VaultHandle,
    accounts: Vec<AccountEntry>,
    pinned: Option<CertificateDer<'static>>,
    pending: Option<Pending>,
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
        accounts: Vec<AccountEntry>,
        pinned: Option<CertificateDer<'static>>,
    ) -> Self {
        let bridge = ui.global::<AuthBridge>();
        if let Some(latest) = accounts.first() {
            bridge.set_server_hint(latest.server.as_str().into());
            bridge.set_username_hint(latest.username.as_str().into());
        }
        Self {
            ui: ui.as_weak(),
            vault,
            accounts,
            pinned,
            pending: None,
        }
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

    fn enter_app(&mut self) {
        self.pending = None;
        self.with_bridge(|bridge| {
            bridge.set_busy(false);
            bridge.set_error("".into());
            bridge.set_phrase_words(strings([]));
            bridge.set_step(AuthStep::Main);
        });
    }

    fn show_phrase(&mut self, registered: Registered, password: String) {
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
            bridge.set_step(AuthStep::Phrase);
        });
    }

    fn ask_for_words(&mut self) {
        let Some(pending) = &mut self.pending else { return };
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
    let account = auth
        .borrow()
        .accounts
        .iter()
        .find(|account| account.server == server && account.username == username)
        .cloned();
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
            Ok(Ok(_)) => auth.borrow_mut().enter_app(),
            Ok(Err(error)) => auth.borrow().fail(&describe(&error)),
            Err(_) => auth.borrow().fail("The vault stopped before it could open."),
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
            Ok(Ok(registered)) => auth.borrow_mut().show_phrase(registered, password),
            Ok(Err(error)) => auth.borrow().fail(&error.to_string()),
            Err(_) => auth.borrow().fail("Creating the account stopped unexpectedly."),
        }
    });
}

fn confirm_words(auth: &Shared, typed: [String; 3]) {
    let adoption = {
        let mut guard = auth.borrow_mut();
        let Some(pending) = &mut guard.pending else { return };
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
            Ok(Ok(_)) => auth.borrow_mut().enter_app(),
            Ok(Err(error)) => auth.borrow().fail(&describe(&error)),
            Err(_) => auth.borrow().fail("The vault stopped before it could open."),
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
    bridge.on_phrase_saved(move || shared.borrow_mut().ask_for_words());
    let shared = Rc::clone(auth);
    bridge.on_confirm_words(move |a, b, c| {
        confirm_words(&shared, [a.into(), b.into(), c.into()]);
    });
    let shared = Rc::clone(auth);
    bridge.on_show_phrase_again(move || shared.borrow_mut().look_again(""));
}
