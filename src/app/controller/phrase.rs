//! The check between a new recovery phrase and the rotation that installs it.
//! The rotation retires the old phrase, so the new one is shown first and three
//! of its words are typed back before the vault is allowed to post anything.
//! Cancelling at any point leaves the account as it was.

use sealbook_client::ClientError;
use sealbook_core::{phrase_check_positions, phrase_word_matches, PHRASE_CHECK_ATTEMPTS};
use sealbook_vault::{KeyChange, PhraseGate, VaultError};
use slint::{ModelRc, SharedString, VecModel};
use tokio::sync::oneshot;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::settings::describe;
use super::{secret_clipboard, toast, with_controller, Controller};
use crate::recovery::print::Printed;
use crate::{DialogKind, NoticeTone, ShellBridge};

pub(super) struct PhraseCheck {
    phrase: Zeroizing<String>,
    positions: Vec<usize>,
    wrong: u32,
    /// Answers the vault, which is waiting on it. Dropping it declines.
    verdict: Option<oneshot::Sender<bool>>,
    /// The words are on screen, so the rotation is no longer a quiet failure.
    shown: bool,
}

impl Controller {
    /// A rotation that signs in with `password` and waits for the person to
    /// confirm the new phrase.
    pub(super) fn confirmed_rotation(
        &mut self,
        password: Zeroizing<String>,
        revoke: Vec<Uuid>,
    ) -> KeyChange {
        let (verdict, receiver) = oneshot::channel();
        self.phrase_check = Some(PhraseCheck {
            phrase: Zeroizing::default(),
            positions: Vec::new(),
            wrong: 0,
            verdict: Some(verdict),
            shown: false,
        });
        let gate = PhraseGate {
            // Runs on the vault's thread, so it only hands the phrase over.
            show: Box::new(|phrase| {
                let _ = slint::invoke_from_event_loop(move || {
                    with_controller(|controller| controller.show_phrase_to_check(phrase));
                });
            }),
            verdict: receiver,
        };
        KeyChange::Confirmed {
            revoke,
            password,
            gate,
        }
    }

    fn show_phrase_to_check(&mut self, phrase: Zeroizing<String>) {
        let Some(check) = &mut self.phrase_check else {
            return;
        };
        check.positions = phrase_check_positions(phrase.split_whitespace().count());
        check.wrong = 0;
        check.shown = true;
        let words = crate::recovery::numbered_words(&phrase);
        check.phrase = phrase;
        // A password dialog that asked for this has done its part.
        self.set_settings_busy(false);
        self.close_settings_modal();
        self.with_shell(|shell| {
            shell.set_dialog_busy(false);
            shell.set_dialog_error("".into());
            shell.set_phrase_checking(false);
            shell.set_new_phrase_words(ModelRc::new(VecModel::from(words)));
            shell.set_dialog(DialogKind::Phrase);
        });
    }

    fn print_phrase(&mut self) {
        let Some(check) = &self.phrase_check else {
            return;
        };
        let words: Vec<&str> = check.phrase.split_whitespace().collect();
        match crate::recovery::print::print(&words, crate::recovery::today()) {
            Ok(Printed::Dialog) => {}
            Ok(Printed::Viewer) => {
                toast(&self.ui, crate::recovery::PRINT_IN_VIEWER, NoticeTone::Info)
            }
            Err(error) => self.with_shell(|shell| {
                shell.set_dialog_error(format!("Could not print the words: {error}").into());
            }),
        }
    }

    fn save_phrase(&mut self) {
        let Some(check) = &self.phrase_check else {
            return;
        };
        let words = crate::recovery::owned_words(&check.phrase);
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            match crate::recovery::save(words).await {
                Ok(Some(name)) => toast(
                    &ui,
                    &crate::recovery::saved_message(&name),
                    NoticeTone::Success,
                ),
                Ok(None) => {}
                Err(error) => {
                    if let Some(ui) = ui.upgrade() {
                        slint::ComponentHandle::global::<ShellBridge>(&ui)
                            .set_dialog_error(error.into());
                    }
                }
            }
        });
    }

    /// Whether the words went onto the clipboard. They come off again after
    /// `secret_clipboard::KEEP`.
    fn copy_phrase(&mut self) -> bool {
        let Some(check) = &self.phrase_check else {
            return false;
        };
        let plain = Zeroizing::new(
            check
                .phrase
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
        if let Err(error) = self.copy_secret_phrase(&plain) {
            self.with_shell(|shell| {
                shell.set_dialog_error(format!("Could not copy the words: {error}").into());
            });
            return false;
        }
        true
    }

    /// Puts a phrase on the clipboard, out of history, until `secret_clipboard::KEEP`
    /// has passed or the app locks or quits.
    pub(super) fn copy_secret_phrase(&mut self, plain: &str) -> Result<(), String> {
        self.phrase_clipboard.copy(plain)?;
        self.phrase_clipboard_timer.start(
            slint::TimerMode::SingleShot,
            secret_clipboard::KEEP,
            || with_controller(|controller| controller.forget_copied_phrase()),
        );
        Ok(())
    }

    /// Takes a copied phrase off the clipboard, unless something else has been copied since.
    pub(crate) fn forget_copied_phrase(&mut self) {
        self.phrase_clipboard_timer.stop();
        self.phrase_clipboard.forget();
    }

    fn phrase_written(&mut self) {
        let Some(check) = &self.phrase_check else {
            return;
        };
        let labels: Vec<SharedString> = check
            .positions
            .iter()
            .map(|position| format!("Word {}", position + 1).into())
            .collect();
        self.with_shell(|shell| {
            shell.set_dialog_error("".into());
            shell.set_phrase_check_labels(ModelRc::new(VecModel::from(labels)));
            shell.set_phrase_checking(true);
        });
    }

    fn confirm_phrase(&mut self, typed: [SharedString; 3]) {
        let Some(check) = &mut self.phrase_check else {
            return;
        };
        let right = check
            .positions
            .iter()
            .zip(&typed)
            .all(|(position, word)| phrase_word_matches(&check.phrase, *position, word));
        if right && typed.len() == check.positions.len() {
            if let Some(verdict) = check.verdict.take() {
                let _ = verdict.send(true);
            }
            self.dialog_working();
            return;
        }
        check.wrong += 1;
        if check.wrong < PHRASE_CHECK_ATTEMPTS {
            self.dialog_failed("Those words do not match. Check your list and try again.");
            return;
        }
        // A fresh choice, so typing the last three from memory gets nowhere.
        check.positions = phrase_check_positions(check.phrase.split_whitespace().count());
        check.wrong = 0;
        self.with_shell(|shell| {
            shell.set_phrase_checking(false);
            shell.set_dialog_error("Those words did not match. Look at the list again.".into());
        });
    }

    /// Closes the phrase without confirming it. Nothing has been changed.
    fn abandon_phrase(&mut self) {
        if let Some(check) = &mut self.phrase_check {
            if let Some(verdict) = check.verdict.take() {
                let _ = verdict.send(false);
            }
        }
        self.dialog_working();
    }

    /// Takes the phrase off screen once the vault has answered.
    pub(super) fn finish_phrase(&mut self) {
        self.phrase_check = None;
        self.with_shell(|shell| {
            shell.set_dialog_busy(false);
            shell.set_dialog_error("".into());
            shell.set_phrase_checking(false);
            shell.set_new_phrase_words(ModelRc::default());
            shell.set_dialog(DialogKind::None);
        });
    }

    /// What a rotation that did not happen leaves on screen. Whether the error
    /// was shown to the person, as opposed to left for the caller.
    pub(super) fn rotation_refused(&mut self, error: &VaultError) -> bool {
        let shown = self.phrase_check.as_ref().is_some_and(|check| check.shown);
        let declined = matches!(error, VaultError::Client(ClientError::Declined));
        if !shown && !declined {
            self.phrase_check = None;
            return false;
        }
        self.finish_phrase();
        let (message, tone) = if declined {
            (
                "Nothing was changed. Your old recovery phrase still works.".to_string(),
                NoticeTone::Info,
            )
        } else {
            (
                format!("The key was not rotated: {}", describe(error)),
                NoticeTone::Error,
            )
        };
        toast(&self.ui, &message, tone);
        true
    }
}

pub(super) fn wire(ui: &crate::AppWindow, controller: &super::Shared) {
    use slint::ComponentHandle;
    let shell = ui.global::<ShellBridge>();
    let shared = std::rc::Rc::clone(controller);
    shell.on_phrase_written(move || shared.borrow_mut().phrase_written());
    let shared = std::rc::Rc::clone(controller);
    shell.on_confirm_phrase(move |a, b, c| {
        shared.borrow_mut().confirm_phrase([a, b, c]);
    });
    let shared = std::rc::Rc::clone(controller);
    shell.on_abandon_phrase(move || shared.borrow_mut().abandon_phrase());
    let shared = std::rc::Rc::clone(controller);
    shell.on_print_phrase(move || shared.borrow_mut().print_phrase());
    let shared = std::rc::Rc::clone(controller);
    shell.on_copy_phrase(move || shared.borrow_mut().copy_phrase());
    let shared = std::rc::Rc::clone(controller);
    shell.on_save_phrase(move || shared.borrow_mut().save_phrase());
}

#[cfg(test)]
mod tests {
    use sealbook_vault::VaultEvent;
    use slint::ComponentHandle;

    use std::time::Duration;

    use super::super::lock_tests::{advance_time, bare_controller, headless_window};
    use super::*;

    const PHRASE: &str = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima \
                      mike november oscar papa quebec romeo sierra tango uniform victor whiskey xray";

    fn rotation_waiting(controller: &mut Controller) -> tokio::sync::oneshot::Receiver<bool> {
        let KeyChange::Confirmed { gate, .. } =
            controller.confirmed_rotation(Zeroizing::default(), Vec::new())
        else {
            unreachable!("a confirmed rotation");
        };
        controller.show_phrase_to_check(Zeroizing::new(PHRASE.into()));
        gate.verdict
    }

    fn right_words(controller: &Controller) -> [SharedString; 3] {
        let positions = &controller.phrase_check.as_ref().unwrap().positions;
        let word = |position: usize| PHRASE.split_whitespace().nth(position).unwrap().into();
        [word(positions[0]), word(positions[1]), word(positions[2])]
    }

    #[test]
    fn a_new_phrase_is_shown_then_checked_before_the_vault_may_go_on() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let shell = ui.global::<ShellBridge>();
        let mut verdict = rotation_waiting(&mut controller);

        assert_eq!(shell.get_dialog(), DialogKind::Phrase);
        assert!(!shell.get_phrase_checking());
        assert_eq!(slint::Model::row_count(&shell.get_new_phrase_words()), 24);
        assert!(verdict.try_recv().is_err(), "nothing is decided yet");

        controller.phrase_written();
        assert!(shell.get_phrase_checking());
        assert_eq!(slint::Model::row_count(&shell.get_phrase_check_labels()), 3);

        controller.confirm_phrase(["no".into(), "no".into(), "no".into()]);
        assert!(shell.get_dialog_error().contains("do not match"));
        assert!(verdict.try_recv().is_err(), "a wrong word decides nothing");

        let typed = right_words(&controller);
        controller.confirm_phrase(typed);
        assert_eq!(verdict.try_recv(), Ok(true));
        assert!(shell.get_dialog_busy());
    }

    #[test]
    fn too_many_wrong_tries_go_back_to_the_list() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let shell = ui.global::<ShellBridge>();
        let mut verdict = rotation_waiting(&mut controller);
        controller.phrase_written();

        for _ in 0..PHRASE_CHECK_ATTEMPTS {
            controller.confirm_phrase(["no".into(), "no".into(), "no".into()]);
        }

        assert!(!shell.get_phrase_checking());
        assert!(shell.get_dialog_error().contains("Look at the list"));
        assert!(verdict.try_recv().is_err());
    }

    #[test]
    fn cancelling_the_phrase_declines_the_rotation() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let mut verdict = rotation_waiting(&mut controller);

        controller.abandon_phrase();

        assert_eq!(verdict.try_recv(), Ok(false));
    }

    #[test]
    fn a_lock_while_the_phrase_is_open_declines_it_and_closes_it() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let mut verdict = rotation_waiting(&mut controller);

        controller.on_vault_event(VaultEvent::Locked);

        assert!(controller.phrase_check.is_none());
        assert!(
            verdict.try_recv().is_err(),
            "the sender is gone, which declines"
        );
        assert_eq!(ui.global::<ShellBridge>().get_dialog(), DialogKind::None);
    }

    #[test]
    fn copying_puts_the_words_on_one_line_out_of_history() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let (board, contents) = secret_clipboard::fake::board();
        controller.phrase_clipboard = secret_clipboard::SecretClipboard::with_board(board);
        let _verdict = rotation_waiting(&mut controller);

        assert!(controller.copy_phrase());

        assert_eq!(contents.borrow().text.as_deref(), Some(PHRASE));
        assert!(contents.borrow().secret);
        assert!(controller.phrase_clipboard_timer.running());
    }

    #[test]
    fn nothing_is_copied_without_a_phrase() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let (board, contents) = secret_clipboard::fake::board();
        controller.phrase_clipboard = secret_clipboard::SecretClipboard::with_board(board);

        assert!(!controller.copy_phrase());
        assert_eq!(contents.borrow().text, None);
    }

    #[test]
    fn a_lock_takes_a_copied_phrase_off_the_clipboard() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let (board, contents) = secret_clipboard::fake::board();
        controller.phrase_clipboard = secret_clipboard::SecretClipboard::with_board(board);
        let _verdict = rotation_waiting(&mut controller);
        controller.copy_phrase();

        controller.on_vault_event(VaultEvent::Locked);

        assert_eq!(contents.borrow().text, None);
        assert!(!controller.phrase_clipboard_timer.running());
    }

    #[test]
    fn the_copy_comes_off_after_a_minute() {
        let (_screen, ui) = headless_window();
        let controller = std::rc::Rc::new(std::cell::RefCell::new(bare_controller(&ui)));
        super::super::install(&controller);
        let (board, contents) = secret_clipboard::fake::board();
        controller.borrow_mut().phrase_clipboard =
            secret_clipboard::SecretClipboard::with_board(board);
        let _verdict = rotation_waiting(&mut controller.borrow_mut());
        controller.borrow_mut().copy_phrase();

        advance_time(secret_clipboard::KEEP - Duration::from_secs(1));
        assert_eq!(contents.borrow().text.as_deref(), Some(PHRASE));

        advance_time(Duration::from_secs(2));
        assert_eq!(contents.borrow().text, None);
    }

    #[test]
    fn quitting_takes_a_copied_phrase_off_the_clipboard() {
        let (_screen, ui) = headless_window();
        let controller = std::rc::Rc::new(std::cell::RefCell::new(bare_controller(&ui)));
        let (board, contents) = secret_clipboard::fake::board();
        controller.borrow_mut().phrase_clipboard =
            secret_clipboard::SecretClipboard::with_board(board);
        let _verdict = rotation_waiting(&mut controller.borrow_mut());
        controller.borrow_mut().copy_phrase();

        crate::app::lifecycle::finish(&controller, None);

        assert_eq!(contents.borrow().text, None);
    }
}
