//! A debug-only driver that fills in the auth screens by calling the same Slint
//! callbacks a click would, against a real server, and screenshots each step.
//!
//! `--drive register <server> <user> <password> <dir>` creates an account and
//! gets through the phrase check; `--drive signin ...` signs in to one this
//! device already holds; `--drive join ...` asks to join an account and waits for
//! another device to approve it; `--drive recover ...` recovers an account with
//! the phrase in `SEALBOOK_DRIVE_PHRASE`, taking the password as the new one.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};

use super::shots::save;
use crate::{AppWindow, AuthBridge, AuthStep, ContactsBridge};

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Register,
    SignIn,
    Join,
    Recover,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Start,
    Submitted,
    Phrase,
    Check,
    Entering,
    Done,
}

pub struct Plan {
    pub mode: Mode,
    pub server: String,
    pub username: String,
    pub password: String,
    pub dir: PathBuf,
}

fn word_at(words: &[String], label: &str) -> String {
    let number: usize = label.trim_start_matches("Word ").parse().unwrap_or(0);
    words
        .get(number.wrapping_sub(1))
        .and_then(|entry| entry.split_once(". "))
        .map(|(_, word)| word.to_string())
        .unwrap_or_default()
}

pub fn run(ui: &AppWindow, plan: Plan) -> Result<(), slint::PlatformError> {
    std::fs::create_dir_all(&plan.dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let weak = ui.as_weak();
    let started = Instant::now();
    let mut phase = Phase::Start;
    let mut settled = 0;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(400),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let auth = ui.global::<AuthBridge>();
            if started.elapsed() > Duration::from_secs(60) {
                eprintln!(
                    "drive: timed out in step {:?}, error: {:?}",
                    auth.get_step() as i32,
                    auth.get_error()
                );
                let _ = save(&ui, &plan.dir, "timeout");
                let _ = slint::quit_event_loop();
                return;
            }
            if !auth.get_error().is_empty() {
                eprintln!("drive: the screen reports: {}", auth.get_error());
                let _ = save(&ui, &plan.dir, "error");
                let _ = slint::quit_event_loop();
                return;
            }
            let (server, user, password) = (
                plan.server.as_str().into(),
                plan.username.as_str().into(),
                plan.password.as_str().into(),
            );
            match phase {
                Phase::Start if plan.mode == Mode::Join => {
                    auth.set_step(AuthStep::Join);
                    let _ = save(&ui, &plan.dir, "1-join");
                    auth.invoke_join(server, user, password);
                    phase = Phase::Submitted;
                }
                Phase::Start if plan.mode == Mode::Recover => {
                    auth.set_step(AuthStep::Recover);
                    let _ = save(&ui, &plan.dir, "1-recover");
                    let phrase = std::env::var("SEALBOOK_DRIVE_PHRASE").unwrap_or_default();
                    auth.invoke_recover(
                        server,
                        user,
                        phrase.as_str().into(),
                        password,
                        plan.password.as_str().into(),
                    );
                    phase = Phase::Submitted;
                }
                Phase::Start if plan.mode == Mode::Register => {
                    auth.set_step(AuthStep::Register);
                    let _ = save(&ui, &plan.dir, "1-register");
                    auth.invoke_register(server, user, password, plan.password.as_str().into());
                    phase = Phase::Submitted;
                }
                Phase::Start => {
                    let _ = save(&ui, &plan.dir, "1-signin");
                    auth.invoke_sign_in(server, user, password);
                    phase = Phase::Submitted;
                }
                Phase::Submitted => match auth.get_step() {
                    AuthStep::Phrase => phase = Phase::Phrase,
                    AuthStep::Joinwait => {
                        println!("drive: join code: {}", auth.get_join_code());
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                        let _ = save(&ui, &plan.dir, "2-joinwait");
                        phase = Phase::Entering;
                    }
                    AuthStep::Main => phase = Phase::Done,
                    _ => {}
                },
                Phase::Phrase => {
                    let _ = save(&ui, &plan.dir, "2-phrase");
                    auth.invoke_phrase_saved();
                    phase = Phase::Check;
                }
                Phase::Check => {
                    let _ = save(&ui, &plan.dir, "3-check");
                    let words: Vec<String> =
                        auth.get_phrase_words().iter().map(Into::into).collect();
                    let labels: Vec<String> =
                        auth.get_check_labels().iter().map(Into::into).collect();
                    let typed: Vec<slint::SharedString> = labels
                        .iter()
                        .map(|label| word_at(&words, label).into())
                        .collect();
                    auth.invoke_confirm_words(typed[0].clone(), typed[1].clone(), typed[2].clone());
                    phase = Phase::Entering;
                }
                Phase::Entering => {
                    if auth.get_step() == AuthStep::Main {
                        phase = Phase::Done;
                    }
                }
                Phase::Done => {
                    // Let the first snapshot arrive and draw before looking.
                    settled += 1;
                    if settled >= 4 {
                        let contacts = ui.global::<ContactsBridge>();
                        println!(
                            "drive: in the app; title {:?}, {} rows",
                            contacts.get_list_title(),
                            contacts.get_contacts().row_count()
                        );
                        let _ = save(&ui, &plan.dir, "4-main");
                        let _ = slint::quit_event_loop();
                    }
                }
            }
        },
    );
    ui.run()
}
