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

use super::{phrase_print, toast, with_controller, Controller};
use crate::{DialogKind, ShellBridge};

pub(super) struct PhraseCheck {
    phrase: String,
    positions: Vec<usize>,
    wrong: u32,
    /// Answers the vault, which is waiting on it. Dropping it declines.
    verdict: Option<oneshot::Sender<bool>>,
    /// The words are on screen, so the rotation is no longer a quiet failure.
    shown: bool,
}

impl Controller {
    /// A rotation that waits for the person to confirm the new phrase.
    pub(super) fn confirmed_rotation(&mut self, revoke: Vec<Uuid>) -> KeyChange {
        let (verdict, receiver) = oneshot::channel();
        self.phrase_check = Some(PhraseCheck {
            phrase: String::new(),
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
        KeyChange::Confirmed { revoke, gate }
    }

    fn show_phrase_to_check(&mut self, phrase: String) {
        let Some(check) = &mut self.phrase_check else {
            return;
        };
        check.positions = phrase_check_positions(phrase.split_whitespace().count());
        check.wrong = 0;
        check.shown = true;
        let words: Vec<SharedString> = phrase
            .split_whitespace()
            .enumerate()
            .map(|(index, word)| format!("{}. {word}", index + 1).into())
            .collect();
        let plain = phrase.split_whitespace().collect::<Vec<_>>().join(" ");
        check.phrase = phrase;
        // A password dialog that asked for this has done its part.
        self.set_settings_busy(false);
        self.close_settings_modal();
        self.with_shell(|shell| {
            shell.set_dialog_busy(false);
            shell.set_dialog_error("".into());
            shell.set_phrase_checking(false);
            shell.set_new_phrase_words(ModelRc::new(VecModel::from(words)));
            shell.set_new_phrase_plain(plain.into());
            shell.set_dialog(DialogKind::Phrase);
        });
    }

    fn print_phrase(&mut self) {
        let Some(check) = &self.phrase_check else {
            return;
        };
        let words: Vec<&str> = check.phrase.split_whitespace().collect();
        if let Err(error) = phrase_print::open_for_printing(&words) {
            self.with_shell(|shell| {
                shell.set_dialog_error(format!("Could not open the print page: {error}").into());
            });
        }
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

    fn confirm_phrase(&mut self, typed: [String; 3]) {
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
            shell.set_new_phrase_plain("".into());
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
        let message = if declined {
            "Nothing was changed. Your old recovery phrase still works.".to_string()
        } else {
            format!("The key was not rotated: {error}")
        };
        toast(&self.ui, &message, !declined);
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
        shared
            .borrow_mut()
            .confirm_phrase([a.into(), b.into(), c.into()]);
    });
    let shared = std::rc::Rc::clone(controller);
    shell.on_abandon_phrase(move || shared.borrow_mut().abandon_phrase());
    let shared = std::rc::Rc::clone(controller);
    shell.on_print_phrase(move || shared.borrow_mut().print_phrase());
}

#[cfg(test)]
mod tests {
    use sealbook_vault::VaultEvent;
    use slint::ComponentHandle;

    use super::super::lock_tests::{bare_controller, headless_window};
    use super::*;

    const PHRASE: &str = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima \
                      mike november oscar papa quebec romeo sierra tango uniform victor whiskey xray";

    fn rotation_waiting(controller: &mut Controller) -> tokio::sync::oneshot::Receiver<bool> {
        let KeyChange::Confirmed { gate, .. } = controller.confirmed_rotation(Vec::new()) else {
            unreachable!("a confirmed rotation");
        };
        controller.show_phrase_to_check(PHRASE.into());
        gate.verdict
    }

    fn right_words(controller: &Controller) -> [String; 3] {
        let positions = &controller.phrase_check.as_ref().unwrap().positions;
        let word = |position: usize| PHRASE.split_whitespace().nth(position).unwrap().to_string();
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
}
