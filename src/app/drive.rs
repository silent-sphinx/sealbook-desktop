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
use crate::{
    AppWindow, AuthBridge, AuthStep, ContactForm, ContactsBridge, DialogKind, ShellBridge,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Register,
    SignIn,
    Join,
    Recover,
    /// Signs in, locks, signs in again, then signs out.
    Lifecycle,
    /// Signs in, then creates, edits, archives, trashes, restores and deletes a card.
    Contacts,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Start,
    Submitted,
    Phrase,
    Check,
    Entering,
    Locking,
    SigningOut,
    Holding,
    Scripting,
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
    let mut cycle = 0;
    let mut script = 0;
    let hold: Option<u64> = std::env::var("SEALBOOK_DRIVE_HOLD")
        .ok()
        .and_then(|text| text.parse().ok());
    let mut held_since = None::<Instant>;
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
                Phase::Locking => {
                    if auth.get_step() == AuthStep::Signin {
                        let _ = save(&ui, &plan.dir, "5-locked");
                        auth.invoke_sign_in(server, user, password);
                        settled = 0;
                        phase = Phase::Entering;
                    }
                }
                Phase::SigningOut => {
                    let shell = ui.global::<ShellBridge>();
                    if auth.get_step() == AuthStep::Signin && shell.get_dialog() == DialogKind::None
                    {
                        println!("drive: signed out");
                        let _ = save(&ui, &plan.dir, "7-signed-out");
                        let _ = slint::quit_event_loop();
                    }
                }
                Phase::Holding => {
                    let shell = ui.global::<ShellBridge>();
                    let waited = held_since
                        .map(|since| since.elapsed().as_secs())
                        .unwrap_or(0);
                    if waited >= hold.unwrap_or(0) {
                        println!(
                            "drive: banner {:?} text {:?}; outbox {:?}",
                            shell.get_banner_kind() as i32,
                            shell.get_banner_text(),
                            shell.get_outbox_text()
                        );
                        let _ = save(&ui, &plan.dir, "6-held");
                        let _ = slint::quit_event_loop();
                    }
                }
                Phase::Scripting => {
                    if script_step(&ui, &plan.dir, script) {
                        let _ = slint::quit_event_loop();
                    }
                    script += 1;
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
                        let shell = ui.global::<ShellBridge>();
                        if plan.mode == Mode::Contacts {
                            phase = Phase::Scripting;
                        } else if plan.mode == Mode::Lifecycle && cycle == 0 {
                            cycle = 1;
                            shell.invoke_lock();
                            phase = Phase::Locking;
                        } else if plan.mode == Mode::Lifecycle {
                            shell.invoke_open_dialog(DialogKind::SignOut);
                            let _ = save(&ui, &plan.dir, "6-signout-dialog");
                            shell.invoke_sign_out();
                            phase = Phase::SigningOut;
                        } else if hold.is_some() {
                            held_since = Some(Instant::now());
                            shell.invoke_sync_now();
                            phase = Phase::Holding;
                        } else {
                            let _ = slint::quit_event_loop();
                        }
                    }
                }
            }
        },
    );
    ui.run()
}

fn form(name: &str, email: &str, job: &str, book: &str) -> ContactForm {
    ContactForm {
        name: name.into(),
        nickname: "".into(),
        email: email.into(),
        phone: "".into(),
        organisation: "Analytical Engines".into(),
        job_title: job.into(),
        book_id: book.into(),
    }
}

fn report(ui: &AppWindow, label: &str) {
    let contacts = ui.global::<ContactsBridge>();
    let names: Vec<String> = contacts
        .get_contacts()
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    println!(
        "drive: {label}: view {:?} rows {names:?} archived {} detail {:?} editor-open {} error {:?}",
        contacts.get_list_title(),
        contacts.get_archived_contacts_count(),
        contacts.get_detail().name,
        contacts.get_editor_open(),
        contacts.get_form_error(),
    );
}

fn first_row(ui: &AppWindow) -> Option<slint::SharedString> {
    ui.global::<ContactsBridge>()
        .get_contacts()
        .row_data(0)
        .map(|row| row.id)
}

/// One step of the contacts script; true when it has finished. Each step is a
/// tick apart so the vault's snapshot lands before the next one looks.
fn script_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let book = contacts
        .get_books()
        .row_data(0)
        .map(|book| book.id)
        .unwrap_or_default();
    match step {
        0 => report(ui, "start"),
        1 => {
            contacts.invoke_new_contact();
            contacts.invoke_save_form(form("", "", "", &book));
        }
        2 => {
            report(ui, "empty name refused");
            let _ = save(ui, dir, "c1-new-refused");
            contacts.invoke_save_form(form("Ada Driver", "ada@example.com", "Engineer", &book));
        }
        3 => report(ui, "created"),
        4 => {
            let _ = save(ui, dir, "c2-created");
            contacts.invoke_edit_contact();
        }
        5 => {
            let _ = save(ui, dir, "c3-edit");
            contacts.invoke_save_form(form("Ada Driver", "ada@new.example", "Director", &book));
        }
        6 => {
            report(ui, "edited");
            let _ = save(ui, dir, "c4-edited");
            contacts.invoke_archive_contact();
        }
        7 => {
            report(ui, "archived");
            contacts.invoke_select_archived_contacts();
        }
        8 => {
            report(ui, "archive view");
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        9 => {
            let _ = save(ui, dir, "c5-archived");
            contacts.invoke_archive_contact();
        }
        10 => {
            report(ui, "unarchived");
            contacts.invoke_select_book(book.clone());
        }
        11 => {
            report(ui, "book view");
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        12 => contacts.invoke_trash_contact(),
        13 => {
            report(ui, "trashed");
            contacts.invoke_select_trash();
        }
        14 => {
            report(ui, "trash view");
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        15 => {
            let _ = save(ui, dir, "c6-trash");
            contacts.invoke_restore_contact();
        }
        16 => {
            report(ui, "restored");
            contacts.invoke_select_book(book.clone());
        }
        17 => {
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        18 => contacts.invoke_trash_contact(),
        19 => contacts.invoke_select_trash(),
        20 => {
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        21 => {
            contacts.invoke_purge_contact();
            let _ = save(ui, dir, "c7-purge-dialog");
        }
        22 => ui.global::<ShellBridge>().invoke_confirm_purge(),
        _ => {
            report(ui, "purged");
            return true;
        }
    }
    false
}
