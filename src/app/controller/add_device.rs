//! Approving a new device from this one: answer its code, wait for its reply,
//! then ask before giving it the key. The pairing and its secrets stay in the
//! vault; this tracks where the attempt has got to.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sealbook_client::ClientError;
use sealbook_core::{PairRefusal, PAIR_POLL_INTERVAL_MS};
use sealbook_vault::{PairRequest, VaultError};
use slint::{ComponentHandle, Image};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::settings::{describe, DEMO};
use super::{toast, with_controller, Controller, Shared};
use crate::auth::camera::{self, Problem, Scan, Scanner};
use crate::auth::{flows, hand_over, qr, secret};
use crate::{AddDeviceBridge, AddDeviceStage, AppWindow, AuthBridge, AuthStep, NoticeTone};

const ADDED: &str = "Device added. Sign in on it with your password to finish.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Code,
    /// The camera is looking for the QR code.
    Scanning,
    /// Reading a picture, or answering the code.
    Connecting,
    Waiting(Uuid),
    Approve(Uuid),
    Approving(Uuid),
}

/// Where an attempt has got to. Each reply carries the number it was asked
/// under, so one that lands after Back, Close or a lock changes nothing.
#[derive(Debug, Default)]
pub(super) struct Flow {
    attempt: u64,
    step: Step,
}

impl Flow {
    fn restart(&mut self) {
        self.attempt += 1;
        self.step = Step::Code;
    }

    fn at(&self, attempt: u64, step: Step) -> bool {
        self.attempt == attempt && self.step == step
    }

    fn connect(&mut self) -> Option<u64> {
        (self.step == Step::Code).then(|| {
            self.step = Step::Connecting;
            self.attempt
        })
    }

    fn scan(&mut self) -> Option<u64> {
        (self.step == Step::Code).then(|| {
            self.step = Step::Scanning;
            self.attempt
        })
    }

    /// The camera is done with, whatever it saw. False for a stale report.
    fn scanned(&mut self, attempt: u64) -> bool {
        let current = self.at(attempt, Step::Scanning);
        if current {
            self.step = Step::Code;
        }
        current
    }

    /// `pair_id` is `None` when connecting failed. False for a stale reply.
    fn connected(&mut self, attempt: u64, pair_id: Option<Uuid>) -> bool {
        let current = self.at(attempt, Step::Connecting);
        if current {
            self.step = pair_id.map_or(Step::Code, Step::Waiting);
        }
        current
    }

    fn waiting_for(&self, attempt: u64) -> Option<Uuid> {
        match self.step {
            Step::Waiting(pair_id) if self.attempt == attempt => Some(pair_id),
            _ => None,
        }
    }

    fn replied(&mut self, pair_id: Uuid) {
        self.step = Step::Approve(pair_id);
    }

    fn approve(&mut self) -> Option<(u64, Uuid)> {
        let Step::Approve(pair_id) = self.step else {
            return None;
        };
        self.step = Step::Approving(pair_id);
        Some((self.attempt, pair_id))
    }

    /// A failed approval goes back to the question, so it can be tried again.
    fn approval_failed(&mut self, attempt: u64, pair_id: Uuid) -> bool {
        let current = self.at(attempt, Step::Approving(pair_id));
        if current {
            self.step = Step::Approve(pair_id);
        }
        current
    }

    fn stage(&self) -> AddDeviceStage {
        match self.step {
            Step::Code | Step::Connecting => AddDeviceStage::Code,
            Step::Scanning => AddDeviceStage::Scan,
            Step::Waiting(_) => AddDeviceStage::Waiting,
            Step::Approve(_) | Step::Approving(_) => AddDeviceStage::Approve,
        }
    }

    fn busy(&self) -> bool {
        matches!(self.step, Step::Connecting | Step::Approving(_))
    }
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

fn refusal_text(refusal: &PairRefusal) -> String {
    match refusal {
        PairRefusal::Expired => "That pairing code expired. Start again on the new device.".into(),
        PairRefusal::CodeMismatch => {
            "That code does not match the new device. Start again there for a new code.".into()
        }
        PairRefusal::KeyRotated { .. } => {
            "Your vault key changed on another device. Try again in a moment.".into()
        }
        PairRefusal::AlreadyEnrolled { .. } => "That device is already on your account.".into(),
        PairRefusal::Code { .. } | PairRefusal::Unverified => sentence(&refusal.to_string()),
    }
}

fn failure_text(error: &VaultError) -> String {
    match error {
        VaultError::Client(ClientError::Pair(refusal)) => refusal_text(refusal),
        VaultError::SyncStopped | VaultError::PairingGone | VaultError::NotSynced => {
            sentence(&error.to_string())
        }
        other => describe(other),
    }
}

impl Controller {
    fn with_add_device(&self, apply: impl FnOnce(&AddDeviceBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<AddDeviceBridge>());
        }
    }

    fn show_add_device(&self, error: &str) {
        let (stage, busy) = (self.add_device.stage(), self.add_device.busy());
        self.with_add_device(|bridge| {
            bridge.set_stage(stage);
            bridge.set_busy(busy);
            bridge.set_error(error.into());
        });
    }

    /// Does nothing before sign-in, over a dialog, or when already open.
    fn open_add_device(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.global::<AuthBridge>().get_step() != AuthStep::Main || ui.get_dialog_showing() {
            return;
        }
        self.add_device.restart();
        self.show_add_device("");
        let bridge = ui.global::<AddDeviceBridge>();
        bridge.set_code("".into());
        bridge.set_description("".into());
        bridge.set_open(true);
    }

    fn connect_device(&mut self, code: String) {
        if code.trim().is_empty() {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return self.show_add_device(DEMO);
        };
        let Some(attempt) = self.add_device.connect() else {
            return;
        };
        self.show_add_device("");
        let reply = vault.pair_respond(code);
        let _ = slint::spawn_local(async move {
            let result = reply.await.unwrap_or(Err(VaultError::Gone));
            with_controller(|c| match result {
                Ok(pair_id) => {
                    if c.add_device.connected(attempt, Some(pair_id)) {
                        c.show_add_device("");
                        poll_later(attempt);
                    }
                }
                Err(error) => {
                    if c.add_device.connected(attempt, None) {
                        c.show_add_device(&failure_text(&error));
                    }
                }
            });
        });
    }

    fn poll_device(&mut self, attempt: u64) {
        let (Some(vault), Some(pair_id)) = (&self.vault, self.add_device.waiting_for(attempt))
        else {
            return;
        };
        let reply = vault.pair_poll(pair_id);
        let _ = slint::spawn_local(async move {
            let result = reply.await.unwrap_or(Err(VaultError::Gone));
            with_controller(|c| c.device_polled(attempt, result));
        });
    }

    fn device_polled(&mut self, attempt: u64, result: Result<Option<PairRequest>, VaultError>) {
        let Some(pair_id) = self.add_device.waiting_for(attempt) else {
            return;
        };
        match result {
            Ok(None) => poll_later(attempt),
            Ok(Some(request)) => {
                self.add_device.replied(pair_id);
                self.with_add_device(|bridge| {
                    bridge.set_description(request.description.into());
                });
                self.show_add_device("");
            }
            // The vault has dropped the pairing, and its code is spent.
            Err(error) => {
                self.add_device.restart();
                self.with_add_device(|bridge| bridge.set_code("".into()));
                self.show_add_device(&failure_text(&error));
            }
        }
    }

    fn approve_device(&mut self, password: Zeroizing<String>) {
        if password.is_empty() {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let Some((attempt, pair_id)) = self.add_device.approve() else {
            return;
        };
        self.show_add_device("");
        let check = vault.check_password(hand_over(password.clone()));
        let _ = slint::spawn_local(async move {
            let right = check.await.unwrap_or(false);
            let mut go_ahead = false;
            with_controller(|c| {
                // Closed or locked while the password was being checked.
                if !c.add_device.at(attempt, Step::Approving(pair_id)) {
                    return;
                }
                go_ahead = right;
                if !right && c.add_device.approval_failed(attempt, pair_id) {
                    c.show_add_device("Wrong password.");
                }
            });
            if !go_ahead {
                return;
            }
            // The server only takes an approval from a recent login.
            let signed_in = vault
                .reconnect(hand_over(password))
                .await
                .unwrap_or(Err(VaultError::Gone));
            let result = match signed_in {
                Ok(()) => vault
                    .pair_approve(pair_id)
                    .await
                    .unwrap_or(Err(VaultError::Gone)),
                Err(error) => Err(error),
            };
            with_controller(|c| match result {
                Ok(()) => {
                    if c.add_device.at(attempt, Step::Approving(pair_id)) {
                        c.reset_add_device();
                        toast(&c.ui, ADDED, NoticeTone::Success);
                        c.load_devices();
                    }
                }
                Err(error) => {
                    if c.add_device.approval_failed(attempt, pair_id) {
                        c.show_add_device(&failure_text(&error));
                    }
                }
            });
        });
    }

    fn scan_device(&mut self) {
        if self.vault.is_none() {
            return self.show_add_device(DEMO);
        }
        let Some(attempt) = self.add_device.scan() else {
            return;
        };
        self.show_add_device("");
        // One preview in flight at a time, so a busy UI drops frames and does not queue them.
        let drawing = Arc::new(AtomicBool::new(false));
        let started = Scanner::start(move |scan| {
            let preview = matches!(scan, Scan::Preview(_));
            if preview && drawing.swap(true, Ordering::AcqRel) {
                return;
            }
            let drawn = Arc::clone(&drawing);
            let _ = slint::invoke_from_event_loop(move || {
                if preview {
                    drawn.store(false, Ordering::Release);
                }
                with_controller(|c| c.camera_reported(attempt, scan));
            });
        });
        match started {
            Ok(scanner) => self.camera = Some(scanner),
            Err(_) => {
                self.add_device.scanned(attempt);
                self.show_add_device(Problem::Failed.message());
            }
        }
    }

    fn camera_reported(&mut self, attempt: u64, scan: Scan) {
        if !self.add_device.at(attempt, Step::Scanning) {
            return;
        }
        match scan {
            Scan::Preview(frame) => {
                self.with_add_device(|bridge| bridge.set_preview(Image::from_rgb8(frame)));
            }
            Scan::Found(code) => {
                self.stop_camera();
                self.add_device.scanned(attempt);
                self.connect_device(code);
            }
            Scan::Failed(problem) => {
                self.stop_camera();
                self.add_device.scanned(attempt);
                self.show_add_device(problem.message());
            }
        }
    }

    /// Also lets go of the last frame.
    fn stop_camera(&mut self) {
        self.camera = None;
        self.with_add_device(|bridge| bridge.set_preview(Image::default()));
    }

    /// For when the window goes out of sight: the camera must not stay on behind it.
    #[cfg(target_os = "macos")]
    pub(crate) fn stop_scanning(&mut self) {
        if self.add_device.scanned(self.add_device.attempt) {
            self.stop_camera();
            self.show_add_device("");
        }
    }

    fn cancel_pairing(&self) {
        if let Some(vault) = &self.vault {
            vault.pair_cancel();
        }
    }

    /// Don't approve, or Back while scanning or waiting.
    fn restart_add_device(&mut self) {
        self.stop_camera();
        self.cancel_pairing();
        self.add_device.restart();
        self.with_add_device(|bridge| bridge.set_code("".into()));
        self.show_add_device("");
    }

    fn close_add_device(&mut self) {
        self.cancel_pairing();
        self.reset_add_device();
    }

    pub(super) fn reset_add_device(&mut self) {
        self.stop_camera();
        self.add_device.restart();
        self.show_add_device("");
        self.with_add_device(|bridge| {
            bridge.set_open(false);
            bridge.set_code("".into());
            bridge.set_description("".into());
        });
    }

    /// A picture of the QR code stands in for scanning it, so what it holds is
    /// sent straight away.
    fn pick_pairing_image(&mut self) {
        let attempt = self.add_device.attempt;
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Choose a picture of the QR code")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let mut current = false;
            with_controller(|c| {
                current = c.add_device.at(attempt, Step::Code) && c.add_device.connect().is_some();
                if current {
                    c.show_add_device("");
                }
            });
            if !current {
                return;
            }
            let path = file.path().to_path_buf();
            let found = flows::run(move || async move { qr::read_file(&path) })
                .await
                .unwrap_or_else(|_| Err("That picture could not be read.".into()));
            with_controller(|c| {
                if !c.add_device.connected(attempt, None) {
                    return;
                }
                match found {
                    Ok(code) => c.connect_device(code),
                    Err(message) => c.show_add_device(&message),
                }
            });
        });
    }
}

/// One request at a time: the next poll is only set once a reply is in.
fn poll_later(attempt: u64) {
    let wait = Duration::from_millis(PAIR_POLL_INTERVAL_MS.into());
    slint::Timer::single_shot(wait, move || {
        with_controller(|c| c.poll_device(attempt));
    });
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<AddDeviceBridge>();
    define_on!(bridge, controller);
    on!(on_show, |c| c.open_add_device());
    on!(on_submit, |c, code| c.connect_device(code.into()));
    bridge.set_camera_supported(camera::SUPPORTED);
    on!(on_scan, |c| c.scan_device());
    on!(on_pick_image, |c| c.pick_pairing_image());
    on!(on_approve, |c, password| c
        .approve_device(secret(&password)));
    on!(on_back, |c| c.restart_add_device());
    on!(on_close, |c| c.close_add_device());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attempt_goes_from_the_code_to_the_question() {
        let mut flow = Flow::default();
        let attempt = flow.connect().unwrap();
        assert!(flow.busy());
        assert_eq!(flow.connect(), None);
        let id = Uuid::new_v4();
        assert!(flow.connected(attempt, Some(id)));
        assert_eq!(flow.stage(), AddDeviceStage::Waiting);
        assert_eq!(flow.waiting_for(attempt), Some(id));
        assert_eq!(flow.approve(), None);
        flow.replied(id);
        assert_eq!(flow.stage(), AddDeviceStage::Approve);
        assert_eq!(flow.waiting_for(attempt), None);
        assert_eq!(flow.approve(), Some((attempt, id)));
        assert!(flow.busy());
        assert_eq!(flow.approve(), None);
        assert!(flow.approval_failed(attempt, id));
        assert!(!flow.busy());
        assert_eq!(flow.stage(), AddDeviceStage::Approve);
    }

    #[test]
    fn a_reply_from_an_abandoned_attempt_changes_nothing() {
        let mut flow = Flow::default();
        let old = flow.connect().unwrap();
        flow.restart();
        assert!(!flow.connected(old, Some(Uuid::new_v4())));
        assert_eq!(flow.stage(), AddDeviceStage::Code);

        // Even once a newer attempt is at the same step.
        let new = flow.connect().unwrap();
        assert!(!flow.connected(old, None));
        assert!(flow.connected(new, Some(Uuid::new_v4())));
        assert_eq!(flow.waiting_for(old), None);

        let id = flow.waiting_for(new).unwrap();
        flow.replied(id);
        flow.approve();
        flow.restart();
        assert!(!flow.approval_failed(new, id));
        assert!(!flow.at(new, Step::Approving(id)));
    }

    #[test]
    fn scanning_ends_back_at_the_code_once() {
        let mut flow = Flow::default();
        let attempt = flow.scan().unwrap();
        assert_eq!(flow.stage(), AddDeviceStage::Scan);
        assert!(!flow.busy());
        // Neither a typed code nor a second scan starts while the camera is on.
        assert_eq!(flow.connect(), None);
        assert_eq!(flow.scan(), None);
        assert!(flow.scanned(attempt));
        assert!(!flow.scanned(attempt));
        assert!(flow.connect().is_some());

        flow.restart();
        let old = flow.scan().unwrap();
        flow.restart();
        flow.scan();
        assert!(!flow.scanned(old));
        assert_eq!(flow.stage(), AddDeviceStage::Scan);
    }

    #[test]
    fn a_failed_connection_returns_to_the_code() {
        let mut flow = Flow::default();
        let attempt = flow.connect().unwrap();
        assert!(flow.connected(attempt, None));
        assert!(!flow.busy());
        assert!(flow.connect().is_some());
    }

    #[test]
    fn refusals_are_worded_for_the_person_adding_a_device() {
        let code = PairRefusal::Code {
            reason: "word 3 is not a pairing-code word".into(),
        };
        assert_eq!(refusal_text(&code), "Word 3 is not a pairing-code word");
        assert!(refusal_text(&PairRefusal::CodeMismatch).starts_with("That code does not match"));
        assert!(refusal_text(&PairRefusal::Expired).contains("expired"));
        let rotated = PairRefusal::KeyRotated { held: 1, roster: 2 };
        assert!(!refusal_text(&rotated).contains("epoch"));
        let enrolled = PairRefusal::AlreadyEnrolled {
            device: Uuid::new_v4(),
        };
        assert_eq!(
            refusal_text(&enrolled),
            "That device is already on your account."
        );
    }

    #[test]
    fn a_vault_failure_is_a_sentence() {
        let error = VaultError::Client(ClientError::Pair(PairRefusal::CodeMismatch));
        assert_eq!(
            failure_text(&error),
            refusal_text(&PairRefusal::CodeMismatch)
        );
        assert!(failure_text(&VaultError::PairingGone).starts_with("There is no pairing"));
    }
}
