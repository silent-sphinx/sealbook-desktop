//! A debug-only driver that fills in the auth screens by calling the same Slint
//! callbacks a click would, against a real server, and screenshots each step.
//!
//! `--drive register <server> <user> <password> <dir>` creates an account and
//! gets through the phrase check; `--drive signin ...` signs in to one this
//! device already holds; `--drive join ...` asks to join an account and waits for
//! another device to approve it; `--drive recover ...` recovers an account with
//! the phrase in `SEALBOOK_DRIVE_PHRASE`, taking the password as the new one.
//! With `SEALBOOK_DRIVE_WRONG_PASSWORD` set, `join` first offers that password.
//! `--drive add-device ...` is the other end of `join`: it approves the code in
//! `SEALBOOK_DRIVE_CODE`, with `SEALBOOK_DRIVE_WRONG_PASSWORD` first when that
//! is set. `--drive onboarding ...` registers, then works the first-run setup,
//! including a lock part way through. Every other run skips the setup.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};

use super::shots::save;
use crate::{
    AddDeviceBridge, AddDeviceStage, AppWindow, AuthBridge, AuthStep, BookmarksBridge,
    CalendarBridge, ContactsBridge, DialogBridge, DialogKind, DialogOwner, DragBridge, DragSource,
    NotesBridge, OnboardingBridge, Route, SettingsBridge, SettingsPage, ShellBridge, TasksBridge,
    Theme,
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
    /// Signs in, creates two cards and links, then unlinks them from the other side.
    Linking,
    /// Signs in, then works every Settings page and the account actions on them.
    Settings,
    /// Signs in, trashes an address book with a card in it, finds it in the trash and restores it.
    Books,
    /// Signs in, creates a card named by `SEALBOOK_DRIVE_NAME`, then exits at once
    /// (without a clean shutdown when `SEALBOOK_DRIVE_KILL` is set).
    Write,
    /// Signs in, adds a few cards, then screenshots light and dark in every accent.
    Shots,
    /// Signs in, opens Tasks, adds a list and tasks, then completes and trashes some.
    Tasks,
    /// Signs in, then restores, deletes forever and empties the Tasks and Calendar trash.
    Trash,
    /// Signs in, creates a card, then edits it in place: text, entries, kinds, removals.
    Inline,
    /// Signs in, opens Bookmarks, adds collections and bookmarks, then edits, filters, hides, archives and trashes.
    Bookmarks,
    /// Signs in, then checks the Contacts behaviour matched to the web: row badges,
    /// the row menu, the discard prompt, select all, moving to a new book, empty
    /// states, the trash prompt and detailed mode.
    Parity,
    /// Signs in, links a few cards in two clusters, then works the network map:
    /// hover, drag, zoom, every contact, and opening a card from it.
    Network,
    /// Signs in, then works the calendar: events (typing a title with real key
    /// events), a series edit, hide, archive, delete, import, bulk edit, a wrong
    /// export password, and reminders firing before and after a lock.
    Calendar,
    /// Signs in, then works the Notes screen: notebooks, new notes, titles typed
    /// with real key events, moving, the trash, a photo, import and export. With
    /// `SEALBOOK_DRIVE_NOTES_CHECK` set it only lists what a run left behind.
    Notes,
    /// Signs in, then writes a note in the block editor with real key and
    /// pointer events. With `SEALBOOK_DRIVE_NOTES_CHECK` set to a note's title
    /// it only prints that note's stored body.
    NotesEdit,
    /// Signs in, makes one record of each kind, then reads the Overview and
    /// follows its rows to the screens they belong to.
    Overview,
    /// Signs in, makes one record of each kind, then finds each in the search
    /// palette and opens it, typing and pressing real keys.
    Search,
    /// Signs in, then approves the device showing the code in
    /// `SEALBOOK_DRIVE_CODE`, or turns it away when `SEALBOOK_DRIVE_REFUSE` is set.
    AddDevice,
    /// Signs in and leaves a contact form and a task form half filled. With
    /// `SEALBOOK_DRIVE_DRAFTS` unset it then locks, signs in again and reports
    /// what came back; `leave` quits with the forms open, and `check` only
    /// reports, for a run after that.
    Drafts,
    /// Registers, then works the first-run setup.
    Onboarding,
    /// Signs in, then works Drive: uploads a picture, a text file, a multi-chunk
    /// file and a folder tree, then views, renames, moves, trashes and restores.
    /// With `SEALBOOK_DRIVE_OFFLINE` set it then says when to stop the server, and
    /// opens what is still on the device.
    Files,
    /// Signs in, then works Messages: imports a WhatsApp export with a picture,
    /// reads it back, imports a longer one over it, searches, copies the picture
    /// out of Drive's Messages folder, then trashes, restores and deletes.
    Chats,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Server,
    CheckingServer,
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
        .and_then(|numbered| numbered.split_whitespace().last())
        .unwrap_or_default()
        .to_owned()
}

pub fn run(ui: &AppWindow, plan: Plan) -> Result<(), slint::PlatformError> {
    std::fs::create_dir_all(&plan.dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let weak = ui.as_weak();
    let started = Instant::now();
    let mut phase = match plan.mode {
        Mode::Join | Mode::Recover | Mode::Register | Mode::Onboarding => Phase::Server,
        _ => Phase::Start,
    };
    let mut settled = 0;
    let mut cycle = 0;
    let mut script = 0;
    let hold: Option<u64> = std::env::var("SEALBOOK_DRIVE_HOLD")
        .ok()
        .and_then(|text| text.parse().ok());
    let mut held_since = None::<Instant>;
    // Tried first at the join password step, to show it is refused.
    let mut wrong_password = std::env::var("SEALBOOK_DRIVE_WRONG_PASSWORD").ok();
    let mut wrong_sent = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(400),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let auth = ui.global::<AuthBridge>();
            // The calendar run waits for two reminders to fall due.
            let limit = match plan.mode {
                Mode::Calendar => 300,
                Mode::Settings => 240,
                // Long enough to see a pairing expire.
                Mode::AddDevice => 240,
                Mode::Notes | Mode::NotesEdit => 220,
                Mode::Tasks => 120,
                Mode::Chats => 180,
                _ => 60,
            };
            if started.elapsed() > Duration::from_secs(limit) {
                eprintln!(
                    "drive: timed out in step {:?}, error: {:?}",
                    auth.get_step() as i32,
                    auth.get_error()
                );
                let _ = save(&ui, &plan.dir, "timeout");
                let _ = slint::quit_event_loop();
                return;
            }
            if wrong_sent && !auth.get_busy() && auth.get_step() == AuthStep::Joinpassword {
                println!("drive: wrong password refused: {}", auth.get_error());
                let _ = save(&ui, &plan.dir, "3-joinpassword-wrong");
                auth.set_error("".into());
                wrong_sent = false;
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
                Phase::Server => {
                    let _ = save(&ui, &plan.dir, "0-server");
                    auth.invoke_check_server(server);
                    phase = Phase::CheckingServer;
                }
                Phase::CheckingServer if auth.get_server_ready() => {
                    for fact in auth.get_server_facts().iter() {
                        println!("drive: server {}: {}", fact.label, fact.value);
                    }
                    let _ = save(&ui, &plan.dir, "0c-server-found");
                    phase = Phase::Start;
                }
                Phase::Start if plan.mode == Mode::Join => {
                    auth.set_step(AuthStep::Signin);
                    let _ = save(&ui, &plan.dir, "1-join");
                    auth.invoke_join(server, user);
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
                Phase::Start if matches!(plan.mode, Mode::Register | Mode::Onboarding) => {
                    auth.set_step(AuthStep::Register);
                    let _ = save(&ui, &plan.dir, "1-register");
                    auth.invoke_register(server, user, password, plan.password.as_str().into());
                    phase = Phase::Submitted;
                }
                Phase::Start => {
                    let _ = save(&ui, &plan.dir, "1-signin");
                    auth.invoke_unlock(server, user, password);
                    phase = Phase::Submitted;
                }
                Phase::CheckingServer | Phase::Submitted if auth.get_step() == AuthStep::Trust => {
                    println!(
                        "drive: trust prompt for {} fingerprint {} changed {}",
                        auth.get_trust_server(),
                        auth.get_trust_fingerprint()
                            .iter()
                            .collect::<Vec<_>>()
                            .join(":"),
                        auth.get_trust_changed()
                    );
                    let _ = save(&ui, &plan.dir, "1b-trust");
                    auth.invoke_accept_trust();
                }
                Phase::CheckingServer => {}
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
                    } else if auth.get_step() == AuthStep::Joinpassword && !auth.get_busy() {
                        let _ = save(&ui, &plan.dir, "3-joinpassword");
                        match wrong_password.take() {
                            Some(wrong) => {
                                auth.invoke_finish_join(wrong.into());
                                wrong_sent = true;
                            }
                            None => auth.invoke_finish_join(password),
                        }
                    }
                }
                Phase::Locking => {
                    if auth.get_step() == AuthStep::Unlock {
                        let _ = save(&ui, &plan.dir, "5-locked");
                        auth.invoke_unlock(server, user, password);
                        settled = 0;
                        phase = Phase::Entering;
                    }
                }
                Phase::SigningOut => {
                    let shell = ui.global::<ShellBridge>();
                    if auth.get_step() != AuthStep::Main && shell.get_dialog() == DialogKind::None {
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
                        report(&ui, "held");
                        let _ = save(&ui, &plan.dir, "6-held");
                        let _ = slint::quit_event_loop();
                    }
                }
                Phase::Scripting => {
                    let finished = if plan.mode == Mode::Onboarding {
                        onboarding_step(&ui, &plan, script)
                    } else if plan.mode == Mode::AddDevice {
                        add_device_step(&ui, &plan, &mut wrong_password, script)
                    } else if plan.mode == Mode::Search {
                        search_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Overview {
                        overview_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::NotesEdit {
                        notes_edit_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Notes {
                        notes_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Calendar {
                        calendar_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Bookmarks {
                        bookmarks_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Files {
                        files_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Chats {
                        chats_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Trash {
                        trash_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Tasks {
                        tasks_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Shots {
                        shots_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Write {
                        write_step(&ui, script)
                    } else if plan.mode == Mode::Inline {
                        inline_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Parity {
                        parity_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Network {
                        network_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Books {
                        books_step(&ui, &plan.dir, script)
                    } else if plan.mode == Mode::Settings {
                        settings_step(&ui, &plan, script)
                    } else if plan.mode == Mode::Linking {
                        linking_step(&ui, &plan.dir, script)
                    } else {
                        script_step(&ui, &plan.dir, script)
                    };
                    if finished {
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
                        let setup = ui.global::<OnboardingBridge>();
                        println!("drive: first-run setup open {}", setup.get_open());
                        if plan.mode == Mode::Onboarding {
                            phase = Phase::Scripting;
                            return;
                        }
                        if setup.get_open() {
                            setup.invoke_skip();
                        }
                        // The app lands on the Overview; the other runs look at their screens
                        // from Contacts.
                        if plan.mode != Mode::Overview {
                            shell.set_route(Route::Contacts);
                        }
                        if plan.mode == Mode::Drafts {
                            let step = std::env::var("SEALBOOK_DRIVE_DRAFTS").unwrap_or_default();
                            if step != "check" && cycle == 0 {
                                cycle = 1;
                                leave_forms_open(&ui);
                                let _ = save(&ui, &plan.dir, "d1-forms");
                                if step == "leave" {
                                    let _ = slint::quit_event_loop();
                                } else {
                                    shell.invoke_lock();
                                    phase = Phase::Locking;
                                }
                            } else {
                                report_forms(&ui);
                                if std::env::var("SEALBOOK_DRIVE_DISCARD").is_ok() {
                                    ui.global::<ContactsBridge>().invoke_cancel_edit();
                                    ui.global::<TasksBridge>().invoke_cancel_form();
                                }
                                let _ = save(&ui, &plan.dir, "d2-back");
                                let _ = slint::quit_event_loop();
                            }
                        } else if matches!(
                            plan.mode,
                            Mode::Contacts
                                | Mode::Linking
                                | Mode::Settings
                                | Mode::Books
                                | Mode::Inline
                                | Mode::Parity
                                | Mode::Network
                                | Mode::Write
                                | Mode::Shots
                                | Mode::Tasks
                                | Mode::Trash
                                | Mode::Bookmarks
                                | Mode::Files
                                | Mode::Chats
                                | Mode::Calendar
                                | Mode::Notes
                                | Mode::NotesEdit
                                | Mode::Overview
                                | Mode::Search
                                | Mode::AddDevice
                        ) {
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

fn onboarding_names(ui: &AppWindow) {
    let setup = ui.global::<OnboardingBridge>();
    for (key, name) in [
        ("contacts", "Family"),
        ("calendar", "Personal"),
        ("notes", "Journal"),
        ("bookmarks", "Reading list"),
    ] {
        setup.invoke_add_name(key.into());
        setup.invoke_edit_name(key.into(), 0, name.into());
    }
}

/// Makes the choices a run checks: a name, tasks off, detailed contacts, a
/// container each.
fn onboarding_choose(ui: &AppWindow) {
    let setup = ui.global::<OnboardingBridge>();
    setup.invoke_set_display_name("Ada".into());
    setup.invoke_next();
    setup.invoke_set_feature("tasks".into(), false);
    setup.invoke_next();
    setup.invoke_set_detailed(true);
    setup.invoke_next();
    onboarding_names(ui);
}

fn onboarding_report(ui: &AppWindow, label: &str) {
    let setup = ui.global::<OnboardingBridge>();
    println!(
        "drive: {label}: auth {} open {} title {:?} position {:?} error {:?}",
        ui.global::<AuthBridge>().get_step() as i32,
        setup.get_open(),
        setup.get_title(),
        setup.get_position(),
        setup.get_error(),
    );
}

fn onboarding_step(ui: &AppWindow, plan: &Plan, step: usize) -> bool {
    use crate::OverviewBridge;

    let setup = ui.global::<OnboardingBridge>();
    let shell = ui.global::<ShellBridge>();
    let unlock = || {
        ui.global::<AuthBridge>().invoke_unlock(
            plan.server.as_str().into(),
            plan.username.as_str().into(),
            plan.password.as_str().into(),
        );
    };
    let shot = |name: &str| {
        let _ = save(ui, &plan.dir, name);
    };
    let greeting = |label: &str| {
        let text = ui.global::<OverviewBridge>().get_greeting();
        println!("drive: {label}: greeting {text:?}");
    };
    match step {
        0 => {
            onboarding_report(ui, "start");
            onboarding_choose(ui);
        }
        2 => {
            shot("o1-containers");
            shell.invoke_lock();
        }
        6 => {
            onboarding_report(ui, "locked part way");
            unlock();
        }
        16 => {
            onboarding_report(ui, "unlocked again");
            onboarding_choose(ui);
        }
        18 => {
            setup.invoke_next();
            shot("o2-import");
            setup.invoke_finish_and_import("contacts".into());
        }
        28 => {
            let settings = ui.global::<SettingsBridge>();
            onboarding_report(ui, "finished");
            println!(
                "drive: route settings {} on contacts page {} tasks shown {} detailed {}",
                shell.get_route() == Route::Settings,
                settings.get_page() == SettingsPage::Contacts,
                settings.get_show_tasks(),
                shell.get_contacts_detailed(),
            );
            let books: Vec<String> = ui
                .global::<ContactsBridge>()
                .get_books()
                .iter()
                .map(|item| item.name.to_string())
                .collect();
            let calendars: Vec<String> = ui
                .global::<CalendarBridge>()
                .get_calendars()
                .iter()
                .map(|item| item.name.to_string())
                .collect();
            let notebooks: Vec<String> = ui
                .global::<NotesBridge>()
                .get_notebooks()
                .iter()
                .map(|item| item.name.to_string())
                .collect();
            let collections: Vec<String> = ui
                .global::<BookmarksBridge>()
                .get_collections()
                .iter()
                .map(|item| item.name.to_string())
                .collect();
            println!("drive: books {books:?} calendars {calendars:?}");
            println!("drive: notebooks {notebooks:?} collections {collections:?}");
            shot("o3-finished");
            shell.invoke_lock();
        }
        32 => unlock(),
        42 => {
            onboarding_report(ui, "unlocked after finishing");
            shell.set_route(Route::Overview);
            ui.global::<OverviewBridge>().invoke_shown();
        }
        44 => {
            greeting("with a name");
            println!("drive: avatar {:?}", ui.get_account_initial());
            shot("o4-greeting");
            shell.set_route(Route::Settings);
            let settings = ui.global::<SettingsBridge>();
            settings.invoke_open_page(SettingsPage::Lock);
        }
        46 => {
            ui.global::<SettingsBridge>().invoke_set_lock_name(true);
            shot("o5-lock-name");
            shell.invoke_lock();
        }
        49 => {
            let auth = ui.global::<AuthBridge>();
            println!(
                "drive: lock screen shows {:?} avatar {:?}",
                auth.get_shown_name(),
                auth.get_initial()
            );
            shot("o7-lock-name");
            unlock();
        }
        59 => {
            ui.global::<SettingsBridge>()
                .invoke_set_display_name("".into());
        }
        63 => {
            shot("o6-name-removed");
            shell.set_route(Route::Overview);
            ui.global::<OverviewBridge>().invoke_shown();
        }
        65 => {
            greeting("name removed");
            shell.invoke_lock();
        }
        68 => {
            let shown = ui.global::<AuthBridge>().get_shown_name();
            println!("drive: name removed: lock screen shows {shown:?}");
            return true;
        }
        _ => {}
    }
    false
}

/// Starts a new contact and a new task and types into each without saving.
fn leave_forms_open(ui: &AppWindow) {
    let shell = ui.global::<ShellBridge>();
    shell.set_route(Route::Tasks);
    let tasks = ui.global::<TasksBridge>();
    tasks.invoke_new_task();
    let mut form = tasks.get_form();
    form.title = "Draft task".into();
    tasks.set_form(form);
    tasks.invoke_form_changed();
    shell.set_route(Route::Contacts);
    let contacts = ui.global::<ContactsBridge>();
    contacts.invoke_new_contact();
    contacts.invoke_edit_text("name".into(), "Draft Dora".into());
    println!("drive: forms left open");
}

fn report_forms(ui: &AppWindow) {
    let contacts = ui.global::<ContactsBridge>();
    let tasks = ui.global::<TasksBridge>();
    println!(
        "drive: back: route {:?}; contact editing {} new {} name {:?}; task form title {:?}; toast {:?}",
        ui.global::<ShellBridge>().get_route() as i32,
        contacts.get_editing(),
        contacts.get_editing_new(),
        contacts.get_detail().name,
        tasks.get_form().title,
        ui.global::<ShellBridge>().get_toast_text(),
    );
}

fn report_inline(ui: &AppWindow, label: &str) {
    let contacts = ui.global::<ContactsBridge>();
    let detail = contacts.get_detail();
    let values = |model: slint::ModelRc<crate::ChannelRow>| -> Vec<String> {
        model
            .iter()
            .map(|row| format!("{} ({})", row.value, row.label))
            .collect()
    };
    println!(
        "drive: {label}: name {:?} nickname {:?} notes {:?} emails {:?} phones {:?} work {} addresses {} dates {:?} socials {}",
        detail.full_name,
        detail.nickname,
        detail.notes,
        values(contacts.get_emails()),
        values(contacts.get_phones()),
        contacts.get_work().row_count(),
        contacts.get_addresses().row_count(),
        contacts
            .get_dates()
            .iter()
            .map(|row| format!("{} {}", row.label, row.value))
            .collect::<Vec<_>>(),
        contacts.get_socials().row_count(),
    );
}

/// One in-place edit per tick, so each write has landed before the next looks.
fn inline_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let book = contacts
        .get_books()
        .row_data(0)
        .map(|book| book.id)
        .unwrap_or_default();
    match step {
        0 => {
            create_card(
                &contacts,
                "Ada Driver",
                "ada@example.com",
                "Engineer",
                &book,
            );
        }
        1 => {
            report_inline(ui, "created");
            contacts.invoke_begin_edit();
        }
        2 => {
            contacts.invoke_edit_text("nickname".into(), "Ada D".into());
            contacts.invoke_add_entry("email".into(), "ada@work.example".into(), "".into());
            contacts.invoke_add_entry("phone".into(), "07700 900123".into(), "".into());
        }
        3 => {
            contacts.invoke_add_entry("address".into(), "1 Analytical Way".into(), "".into());
            contacts.invoke_add_entry("date".into(), "Birthday".into(), "1815-12-10".into());
            contacts.invoke_add_entry("social".into(), "Mastodon".into(), "@ada".into());
            contacts.invoke_add_entry("work".into(), "Babbage & Co".into(), "Analyst".into());
        }
        4 => {
            contacts.invoke_edit_entry("address".into(), 0, "locality".into(), "London".into());
            contacts.invoke_edit_entry("address".into(), 0, "postcode".into(), "N1 1AA".into());
            contacts.invoke_edit_text(
                "notes".into(),
                "Met at the engine demo.\n\nLikes poetry.".into(),
            );
            contacts.invoke_set_kind("email".into(), 1, "work".into());
            contacts.invoke_edit_text("how_we_met".into(), "At the engine demo.".into());
            contacts.invoke_add_entry("interest".into(), "Poetry".into(), "".into());
            contacts.invoke_add_entry("music".into(), "Baroque".into(), "".into());
            contacts.invoke_add_entry("food".into(), "Olives".into(), "dislike".into());
            contacts.invoke_add_entry("pet".into(), "Pythagoras".into(), "Cat".into());
            contacts.invoke_add_entry("relationship".into(), "William".into(), "Husband".into());
            contacts.invoke_add_entry(
                "event".into(),
                "Wrote the first program".into(),
                "1843".into(),
            );
            contacts.invoke_add_entry("custom".into(), "Allergies".into(), "None known".into());
        }
        5 => {
            report_inline(ui, "filled");
            let _ = save(ui, dir, "i1-filled");
            // The profile sits below the fold, so look at it in a window tall enough to hold it.
            ui.window()
                .set_size(slint::LogicalSize::new(1000.0, 1900.0));
            contacts.invoke_add_entry("phone".into(), "".into(), "".into());
            contacts.invoke_edit_entry("email".into(), 1, "value".into(), "not-an-email".into());
            contacts.invoke_save_edit();
        }
        6 => {
            report_inline(ui, "save refused a bad email");
            println!(
                "drive: form error {:?}, still editing {}",
                contacts.get_form_error(),
                contacts.get_editing()
            );
            let _ = save(ui, dir, "i1b-profile");
            let contacts = ui.global::<ContactsBridge>();
            println!(
                "drive: profile: how {:?} interests {} music {} food {:?} pets {} relationships {} events {} custom {}",
                contacts.get_detail().how_we_met,
                contacts.get_interests().row_count(),
                contacts.get_music().row_count(),
                contacts.get_food().iter().map(|r| r.label).collect::<Vec<_>>(),
                contacts.get_pets().row_count(),
                contacts.get_relationships().row_count(),
                contacts.get_events().row_count(),
                contacts.get_custom().row_count(),
            );
            contacts.invoke_edit_text("name".into(), "Ada Lovelace".into());
            contacts.invoke_edit_entry(
                "email".into(),
                1,
                "value".into(),
                "ada@lovelace.example".into(),
            );
            contacts.invoke_edit_entry("email".into(), 0, "value".into(), "".into());
            contacts.invoke_remove_entry("phone".into(), 0);
            contacts.invoke_remove_entry("social".into(), 0);
        }
        7 => {
            report_inline(ui, "renamed, one email cleared");
            let _ = save(ui, dir, "i2-edited");
            contacts.invoke_save_edit();
        }
        // The vault answers the write a tick or two later.
        8 | 9 => {}
        10 => {
            report_inline(ui, "saved");
            println!("drive: editing after save: {}", contacts.get_editing());
            let _ = save(ui, dir, "i2b-saved-read-only");
            // A real wheel turn over the detail pane, to prove the card scrolls.
            let size = ui.window().size().to_logical(ui.window().scale_factor());
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(size.width * 0.75, size.height * 0.6),
                    delta_x: 0.0,
                    delta_y: -700.0,
                });
        }
        11 => {
            let _ = save(ui, dir, "i2c-scrolled");
            trash_open_card(ui);
        }
        12 => {
            contacts.invoke_select_trash();
        }
        13 => {
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        14 => {
            let _ = save(ui, dir, "i3-trashed-read-only");
            return true;
        }
        _ => return true,
    }
    false
}

/// Makes a card the way a person does: opens the new-contact pane, fills it in and saves.
/// Empty fields are skipped, so an empty name is refused by Save.
fn create_card(contacts: &ContactsBridge, name: &str, email: &str, job: &str, book: &str) {
    contacts.invoke_new_contact();
    contacts.invoke_choose_book(book.into());
    contacts.invoke_edit_text("name".into(), name.into());
    contacts.invoke_add_entry("email".into(), email.into(), "".into());
    contacts.invoke_add_entry("work".into(), "Analytical Engines".into(), job.into());
    contacts.invoke_save_edit();
}

fn report(ui: &AppWindow, label: &str) {
    let contacts = ui.global::<ContactsBridge>();
    let names: Vec<String> = contacts
        .get_contacts()
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    println!(
        "drive: {label}: view {:?} rows {names:?} archived {} detail {:?} editing {}",
        contacts.get_list_title(),
        contacts.get_archived_contacts_count(),
        contacts.get_detail().name,
        contacts.get_editing(),
    );
}

fn report_books(ui: &AppWindow) {
    let contacts = ui.global::<ContactsBridge>();
    let names = |model: slint::ModelRc<crate::AddressBookItem>| -> Vec<String> {
        model.iter().map(|book| book.name.to_string()).collect()
    };
    println!(
        "drive: books {:?} archived {:?} view {:?} editor-open {}",
        names(contacts.get_books()),
        names(contacts.get_archived_books()),
        contacts.get_list_title(),
        contacts.get_book_editor_open(),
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
            create_card(&contacts, "", "", "", &book);
        }
        2 => {
            report(ui, "empty name refused (still editing)");
            let _ = save(ui, dir, "c1-new-refused");
            contacts.invoke_edit_text("name".into(), "Ada Driver".into());
            contacts.invoke_add_entry("email".into(), "ada@example.com".into(), "".into());
            contacts.invoke_save_edit();
        }
        3 => report(ui, "created"),
        4 => {
            let _ = save(ui, dir, "c2-created");
            contacts.invoke_begin_edit();
        }
        5 => {
            let _ = save(ui, dir, "c3-edit");
            contacts.invoke_edit_entry("email".into(), 0, "value".into(), "ada@new.example".into());
            contacts.invoke_save_edit();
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
        12 => trash_open_card(ui),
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
        18 => trash_open_card(ui),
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
        23 => {
            report(ui, "purged");
            contacts.invoke_new_book();
            contacts.invoke_save_book("".into(), " ".into(), "".into());
        }
        24 => {
            println!("drive: book error {:?}", contacts.get_book_error());
            contacts.invoke_save_book("".into(), "Work".into(), "".into());
        }
        25 => {
            report_books(ui);
            let _ = save(ui, dir, "c8-books");
            if let Some(book) = contacts.get_books().iter().last() {
                contacts.invoke_edit_book(book.id);
            }
        }
        26 => {
            let _ = save(ui, dir, "c9-book-editor");
            let id = contacts.get_book_editor_id();
            contacts.invoke_save_book(id, "Work (renamed)".into(), "".into());
        }
        27 => {
            report_books(ui);
            if let Some(book) = contacts.get_books().iter().last() {
                contacts.invoke_edit_book(book.id.clone());
                contacts.invoke_toggle_book_archive(book.id);
            }
        }
        28 => {
            report_books(ui);
            if let Some(book) = contacts.get_archived_books().iter().last() {
                contacts.invoke_trash_book(book.id);
            }
        }
        _ => {
            report_books(ui);
            return true;
        }
    }
    false
}

/// Fills the New task form and presses Add.
fn drive_new_task(tasks: &TasksBridge<'_>, title: &str) {
    tasks.invoke_new_task();
    let mut form = tasks.get_form();
    form.title = title.into();
    tasks.set_form(form);
    tasks.invoke_save_form();
}

fn drive_task_row(tasks: &TasksBridge<'_>, title: &str) -> slint::SharedString {
    tasks
        .get_rows()
        .iter()
        .find(|row| row.title == title)
        .map(|row| row.id)
        .unwrap_or_default()
}

fn drive_task_list(tasks: &TasksBridge<'_>, name: &str) -> slint::SharedString {
    tasks
        .get_lists()
        .iter()
        .chain(tasks.get_archived_lists().iter())
        .find(|list| list.name == name)
        .map(|list| list.id)
        .unwrap_or_default()
}

/// Right-clicks a list and picks the entry labelled `label`.
fn drive_list_menu(tasks: &TasksBridge<'_>, name: &str, label: &str) {
    let id = drive_task_list(tasks, name);
    let menu = tasks.invoke_list_menu(id.clone());
    match menu.iter().position(|item| item.label == label) {
        Some(at) => tasks.invoke_list_menu_chosen(id, at as i32),
        None => println!("drive: no {label:?} in the menu of {name:?}"),
    }
}

fn trash_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let tasks = ui.global::<TasksBridge>();
    let calendar = ui.global::<CalendarBridge>();
    let shell = ui.global::<ShellBridge>();
    let named = |rows: slint::ModelRc<crate::TrashRow>| -> Vec<String> {
        rows.iter()
            .map(|row| format!("{} [{}]", row.title, row.detail))
            .collect()
    };
    let in_trash = |rows: slint::ModelRc<crate::TrashRow>, title: &str| {
        rows.iter()
            .find(|row| row.title.starts_with(title))
            .map(|row| row.id)
            .unwrap_or_default()
    };
    let report = |label: &str| {
        let live: Vec<String> = tasks
            .get_rows()
            .iter()
            .map(|row| row.title.to_string())
            .collect();
        println!(
            "drive: {label}: tasks view {:?} rows {live:?} trash {} {:?}",
            tasks.get_view_key(),
            tasks.get_trash_count(),
            named(tasks.get_trash())
        );
    };
    let report_calendar = |label: &str| {
        println!(
            "drive: {label}: calendar trash open {} count {} {:?}",
            calendar.get_trash_open(),
            calendar.get_trash_count(),
            named(calendar.get_trash())
        );
    };
    let search_event = |title: &str| {
        calendar.invoke_search(title.into());
        let found = calendar.get_search_results().row_data(0);
        calendar.invoke_search("".into());
        found.map(|entry| entry.source_id).unwrap_or_default()
    };
    match step {
        0 => {
            shell.set_route(Route::Tasks);
            tasks.invoke_add_list("Work".into());
        }
        2 => {
            tasks.invoke_select_view("all".into());
            drive_new_task(&tasks, "Buy milk");
        }
        3 => drive_new_task(&tasks, "Call Sam"),
        4 => tasks.invoke_select_view(drive_task_list(&tasks, "Work")),
        5 => drive_new_task(&tasks, "Write report"),
        6 => {
            drive_list_menu(&tasks, "Work", "Delete list");
            println!(
                "drive: asks {:?}",
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_confirm();
            tasks.invoke_select_view("all".into());
        }
        7 => {
            tasks.invoke_trash_task(drive_task_row(&tasks, "Buy milk"));
            ui.global::<DialogBridge>().invoke_confirm();
        }
        8 => {
            tasks.invoke_trash_task(drive_task_row(&tasks, "Call Sam"));
            ui.global::<DialogBridge>().invoke_confirm();
        }
        9 => tasks.invoke_select_view("trash".into()),
        10 => {
            report("trashed");
            let _ = save(ui, dir, "x1-tasks-trash");
            tasks.invoke_restore(in_trash(tasks.get_trash(), "Buy milk"));
        }
        12 => {
            report("milk restored");
            tasks.invoke_ask_purge(in_trash(tasks.get_trash(), "Work"));
            println!(
                "drive: asks {} {:?}",
                ui.global::<DialogBridge>().get_confirm_owner() != DialogOwner::None,
                ui.global::<DialogBridge>().get_confirm_title()
            );
        }
        13 => {
            let _ = save(ui, dir, "x2-tasks-confirm");
            ui.global::<DialogBridge>().invoke_cancel_confirm();
        }
        15 => {
            report("cancelled");
            tasks.invoke_ask_purge(in_trash(tasks.get_trash(), "Work"));
            ui.global::<DialogBridge>().invoke_confirm();
        }
        17 => {
            report("list purged");
            tasks.invoke_ask_empty_trash();
            println!(
                "drive: asks {:?}",
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_confirm();
        }
        19 => {
            report("emptied");
            tasks.invoke_select_view("all".into());
        }
        20 => {
            report("all tasks");
            shell.set_route(Route::Calendar);
            calendar.invoke_opened();
            calendar.invoke_save_calendar("".into(), "Side".into(), "#7aa2f7".into(), false);
        }
        22 => {
            calendar.invoke_new_event("".into(), -1);
            calendar.invoke_edit_field("title".into(), "Lunch".into());
            calendar.invoke_save_event();
        }
        26 => {
            calendar.invoke_open_event(search_event("Lunch"));
            calendar.invoke_delete_event();
        }
        28 => {
            let side = calendar
                .get_calendars()
                .iter()
                .find(|item| item.name == "Side")
                .map(|item| item.id)
                .unwrap_or_default();
            calendar.invoke_delete_calendar(side);
            ui.global::<DialogBridge>().invoke_confirm();
        }
        30 => calendar.invoke_toggle_trash(),
        31 => {
            report_calendar("trashed");
            let _ = save(ui, dir, "x3-calendar-trash");
            calendar.invoke_restore(in_trash(calendar.get_trash(), "Lunch"));
        }
        33 => {
            report_calendar("event restored");
            calendar.invoke_ask_purge(in_trash(calendar.get_trash(), "Side"));
            println!(
                "drive: asks {} {:?}",
                ui.global::<DialogBridge>().get_confirm_owner() != DialogOwner::None,
                ui.global::<DialogBridge>().get_confirm_title()
            );
        }
        34 => {
            let _ = save(ui, dir, "x4-calendar-confirm");
            ui.global::<DialogBridge>().invoke_confirm();
        }
        36 => {
            report_calendar("calendar purged");
            calendar.invoke_toggle_trash();
        }
        37 => {
            println!(
                "drive: lunch is back: {}",
                !search_event("Lunch").is_empty()
            );
            let _ = save(ui, dir, "x5-calendar-back");
            calendar.invoke_open_event(search_event("Lunch"));
            calendar.invoke_delete_event();
        }
        39 => {
            calendar.invoke_toggle_trash();
            report_calendar("deleted again");
            calendar.invoke_ask_empty_trash();
            println!(
                "drive: asks {:?}",
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_confirm();
        }
        41 => {
            report_calendar("emptied");
            let _ = save(ui, dir, "x6-calendar-empty");
            shell.set_route(Route::Tasks);
            tasks.invoke_select_view("all".into());
            drive_new_task(&tasks, "Last one");
        }
        43 => {
            tasks.invoke_trash_task(drive_task_row(&tasks, "Last one"));
            ui.global::<DialogBridge>().invoke_confirm();
        }
        45 => {
            tasks.invoke_select_view("trash".into());
            tasks.invoke_ask_empty_trash();
            shell.invoke_lock();
        }
        47 => {
            println!(
                "drive: after lock: confirm open {} trash rows {}",
                ui.global::<DialogBridge>().get_confirm_owner() != DialogOwner::None,
                tasks.get_trash().row_count()
            );
            return true;
        }
        _ => {}
    }
    false
}

fn tasks_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let tasks = ui.global::<TasksBridge>();
    let shell = ui.global::<ShellBridge>();
    let settings = ui.global::<SettingsBridge>();
    let report = |label: &str| {
        let rows: Vec<String> = tasks
            .get_rows()
            .iter()
            .map(|row| match row.kind {
                0 => format!(
                    "{}{}{} [{}]{}",
                    "  ".repeat(row.depth as usize),
                    if row.done { "x " } else { "" },
                    row.title,
                    row.due,
                    if row.picked { " *" } else { "" }
                ),
                _ => format!("-- {}", row.title),
            })
            .collect();
        let lists: Vec<String> = tasks
            .get_lists()
            .iter()
            .map(|list| {
                format!(
                    "{}{} ({})",
                    "  ".repeat(list.depth as usize),
                    list.name,
                    list.open_count
                )
            })
            .collect();
        println!(
            "drive: {label}: view {:?} title {:?} count {} open {} done {} overdue {} pane {} rows {rows:?} lists {lists:?}",
            tasks.get_view_key(),
            tasks.get_title(),
            tasks.get_shown_count(),
            tasks.get_open_count(),
            tasks.get_completed_count(),
            tasks.get_overdue_count(),
            tasks.get_pane()
        );
    };
    let row = |title: &str| drive_task_row(&tasks, title);
    let list = |name: &str| drive_task_list(&tasks, name);
    let today = jiff::ZonedDateTime::now().date().to_string();
    let edit_form = |change: &dyn Fn(&mut crate::TaskForm)| {
        let mut form = tasks.get_form();
        change(&mut form);
        tasks.set_form(form);
        tasks.invoke_form_changed();
    };
    match step {
        0 => {
            shell.set_route(Route::Tasks);
            report("start");
            tasks.invoke_add_list("Work".into());
        }
        2 => drive_new_task(&tasks, "Write report"),
        4 => {
            report("work list");
            tasks.invoke_select_view("all".into());
            drive_new_task(&tasks, "Buy milk");
        }
        6 => {
            report("all");
            tasks.invoke_toggle(row("Buy milk"));
        }
        8 => {
            report("milk done");
            tasks.invoke_select_view("completed".into());
        }
        9 => {
            report("completed");
            tasks.invoke_toggle(row("Buy milk"));
        }
        11 => {
            tasks.invoke_select_view("all".into());
            tasks.invoke_press_row(row("Buy milk"), false, false);
            println!(
                "drive: read pane {} title {:?}",
                tasks.get_pane(),
                tasks.get_detail().title
            );
            tasks.invoke_edit_task();
            edit_form(&|form| {
                form.title = "Buy oat milk".into();
                form.notes = "Two cartons".into();
                form.date = "2026-12-24".into();
                form.time = "17:30".into();
                form.priority = 3;
                form.tags = slint::ModelRc::new(slint::VecModel::from(vec![
                    "home".into(),
                    "errands".into(),
                ]));
            });
            tasks.invoke_form_pick_list(list("Work"));
            tasks.invoke_save_form();
        }
        13 => {
            report("saved");
            let detail = tasks.get_detail();
            println!(
                "drive: detail list {:?} due {:?} priority {} error {:?}",
                detail.list_name,
                detail.due_long,
                detail.priority,
                tasks.get_form_error()
            );
            let _ = save(ui, dir, "t1-read");
            tasks.invoke_edit_task();
            edit_form(&|form| form.date = "2026-12".into());
            tasks.invoke_save_form();
            println!("drive: bad due error {:?}", tasks.get_form_error());
            let _ = save(ui, dir, "t2-form-error");
            tasks.invoke_select_view("completed".into());
            println!(
                "drive: leaving a changed form asks {} {:?}",
                ui.global::<DialogBridge>().get_confirm_owner() != DialogOwner::None,
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_cancel_confirm();
            println!("drive: kept: pane {}", tasks.get_pane());
            tasks.invoke_cancel_form();
            tasks.invoke_add_subtask(tasks.get_selected_id());
            edit_form(&|form| form.title = "Check the fridge".into());
            tasks.invoke_save_form();
        }
        15 => {
            report("subtask");
            tasks.invoke_select_view(list("Work"));
            tasks.invoke_new_task();
            let day = today.clone();
            edit_form(&move |form| {
                form.title = "Standup".into();
                form.date = day.as_str().into();
                form.time = "09:30".into();
                form.repeat = 1;
            });
            tasks.invoke_save_form();
        }
        17 => {
            report("repeating added");
            tasks.invoke_toggle(row("Standup"));
        }
        19 => {
            report("rolled");
            println!(
                "drive: toast {:?} action {:?}",
                shell.get_toast_text(),
                shell.get_toast_action_label()
            );
            let _ = save(ui, dir, "t3-rolled");
            shell.invoke_toast_action();
        }
        21 => {
            report("undone");
            tasks.invoke_select_view("upnext".into());
        }
        22 => {
            report("up next");
            let _ = save(ui, dir, "t4-upnext");
            tasks.invoke_new_in_section("header:tomorrow".into());
            println!(
                "drive: tomorrow form date {:?} list {:?}",
                tasks.get_form().date,
                tasks.get_form_list_label()
            );
            tasks.invoke_cancel_form();
            crate::app::controller::drive_open_overview_task(&row("Standup"));
        }
        23 => {
            report("opened from overview");
            tasks.invoke_select_view(list("Work"));
            tasks.invoke_select_all();
            println!(
                "drive: selected {} more {:?}",
                tasks.get_selected_count(),
                tasks
                    .get_bulk_more()
                    .iter()
                    .map(|item| item.label.to_string())
                    .collect::<Vec<_>>()
            );
            let _ = save(ui, dir, "t5-bulk");
            tasks.invoke_apply_due("2026-12-31".into());
        }
        25 => {
            report("bulk due");
            tasks.invoke_select_all();
            tasks.invoke_bulk_more_chosen(0);
        }
        27 => {
            report("bulk completed");
            tasks.invoke_select_all();
            tasks.invoke_bulk_move_new("Errands".into());
        }
        29 => {
            tasks.invoke_select_view(list("Errands"));
            report("bulk moved");
            drive_list_menu(&tasks, "Errands", "Change colour");
            println!(
                "drive: colour dialog {} current {:?}",
                ui.global::<DialogBridge>().get_colour_owner() != DialogOwner::None,
                ui.global::<DialogBridge>().get_colour_current()
            );
            ui.global::<DialogBridge>()
                .invoke_pick_colour("#f7768e".into());
            let drag = ui.global::<DragBridge>();
            drag.set_container(true);
            drag.set_id(list("Errands"));
            let target = format!("into:{}", list("Work"));
            println!(
                "drive: list can drop {}",
                drag.invoke_can_drop(DragSource::Tasks, target.as_str().into())
            );
            drag.invoke_dropped(DragSource::Tasks, target.into());
            drag.set_id("".into());
        }
        31 => {
            report("list nested");
            tasks.invoke_select_view("all".into());
            drive_new_task(&tasks, "Loose end");
        }
        33 => {
            tasks.invoke_select_view("all".into());
            let target = format!("into:{}", row("Loose end"));
            let drag = ui.global::<DragBridge>();
            drag.set_container(false);
            drag.set_id(row("Standup"));
            println!(
                "drive: task can drop {}",
                drag.invoke_can_drop(DragSource::Tasks, target.as_str().into())
            );
            drag.invoke_dropped(DragSource::Tasks, target.into());
            drag.set_id("".into());
        }
        35 => {
            report("task nested");
            tasks.invoke_row_menu_chosen(row("Loose end"), 3);
            println!(
                "drive: row delete asks {:?}",
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_confirm();
        }
        37 => {
            report("deleted");
            let text = crate::app::controller::settings::drive_task_export();
            println!("drive: export {} bytes", text.len());
            shell.set_route(Route::Settings);
            settings.invoke_open_page(SettingsPage::Tasks);
            crate::app::controller::settings::drive_task_file("drive.json", text.as_bytes());
            println!(
                "drive: import review {:?} {:?} into {:?}",
                settings.get_task_import_summary(),
                settings
                    .get_task_import_preview()
                    .iter()
                    .map(|title| title.to_string())
                    .collect::<Vec<_>>(),
                settings.get_task_import_label()
            );
            let _ = save(ui, dir, "t6-import");
            settings.invoke_run_task_import("".into());
        }
        40 => {
            println!("drive: import notice {:?}", settings.get_notice_text());
            shell.set_route(Route::Tasks);
            tasks.invoke_select_view("all".into());
            report("imported");
            drive_list_menu(&tasks, "Work", "Archive list");
        }
        42 => {
            println!(
                "drive: archived lists {:?}",
                tasks
                    .get_archived_lists()
                    .iter()
                    .map(|list| list.name.to_string())
                    .collect::<Vec<_>>()
            );
            tasks.invoke_select_view(list("Work"));
        }
        43 => {
            println!(
                "drive: viewing archived: archived {} rows {}",
                tasks.get_list_archived(),
                tasks.get_rows().row_count()
            );
            let _ = save(ui, dir, "t7-archived");
            drive_list_menu(&tasks, "Work", "Restore list");
        }
        45 => {
            report("restored");
            println!(
                "drive: archived left {}",
                tasks.get_archived_lists().row_count()
            );
            return true;
        }
        _ => {}
    }
    false
}

fn shots_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    const CARDS: [(&str, &str, &str); 3] = [
        ("Grace Hopper", "grace@example.com", "Rear Admiral"),
        ("Alan Turing", "alan@example.com", "Mathematician"),
        ("Katherine Johnson", "kj@example.com", "Mathematician"),
    ];
    let contacts = ui.global::<ContactsBridge>();
    let shell = ui.global::<ShellBridge>();
    let book = contacts
        .get_books()
        .row_data(0)
        .map(|book| book.id)
        .unwrap_or_default();
    let accents = super::accents::ACCENTS_DARK;
    if step < CARDS.len() {
        let (name, email, job) = CARDS[step];
        create_card(&contacts, name, email, job, &book);
        return false;
    }
    // Two ticks per shot: the first applies the choice, the second draws and saves it.
    let shot = (step - CARDS.len()) / 2;
    if shot >= accents.len() * 2 {
        return true;
    }
    let (dark, (accent, _)) = (shot < accents.len(), accents[shot % accents.len()]);
    if (step - CARDS.len()).is_multiple_of(2) {
        shell.invoke_set_theme_index(if dark { 2 } else { 1 });
        shell.invoke_set_accent(accent.into());
        if let Some(id) = first_row(ui) {
            contacts.invoke_select_contact(id);
        }
    } else {
        let _ = save(
            ui,
            dir,
            &format!("{}-{accent}", if dark { "dark" } else { "light" }),
        );
    }
    false
}

fn write_step(ui: &AppWindow, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let shell = ui.global::<ShellBridge>();
    match step {
        0 => {
            let book = contacts
                .get_books()
                .row_data(0)
                .map(|book| book.id)
                .unwrap_or_default();
            let name =
                std::env::var("SEALBOOK_DRIVE_NAME").unwrap_or_else(|_| "Drive Write".into());
            create_card(&contacts, &name, "", "", &book);
        }
        // The vault write lands a tick or two later, then the outbox counts it.
        3 => {
            report(ui, "written");
            println!("drive: outbox {:?}", shell.get_outbox_text());
            if std::env::var_os("SEALBOOK_DRIVE_KILL").is_some() {
                std::process::exit(9);
            }
            return true;
        }
        _ => {}
    }
    false
}

fn friends_of(ui: &AppWindow) -> Vec<String> {
    ui.global::<ContactsBridge>()
        .get_detail()
        .friends
        .iter()
        .map(|person| person.name.to_string())
        .collect()
}

fn names(people: &slint::ModelRc<crate::LinkedPerson>) -> Vec<String> {
    people
        .iter()
        .map(|person| person.name.to_string())
        .collect()
}

fn select_named(ui: &AppWindow, name: &str) {
    let contacts = ui.global::<ContactsBridge>();
    if let Some(row) = contacts.get_contacts().iter().find(|row| row.name == name) {
        contacts.invoke_select_contact(row.id);
    }
}

/// Makes a book with one card, trashes the book, then finds and restores it from the trash.
fn books_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let club = || {
        contacts
            .get_books()
            .iter()
            .find(|book| book.name == "Book Club")
            .map(|book| book.id)
            .unwrap_or_default()
    };
    match step {
        0 => contacts.invoke_save_book("".into(), "Book Club".into(), "".into()),
        1 => {
            report(ui, "book made");
            create_card(
                &contacts,
                "Ada Driver",
                "ada@example.com",
                "Engineer",
                &club(),
            );
        }
        2 => report(ui, "card made"),
        3 => contacts.invoke_trash_book(club()),
        4 => {
            report(ui, "book trashed (its card must be gone from here)");
            contacts.invoke_select_trash();
        }
        5 => {
            report(ui, "trash view");
            if let Some(id) = first_row(ui) {
                contacts.invoke_select_contact(id);
            }
        }
        6 => {
            report(ui, "book selected");
            let _ = save(ui, dir, "b1-trashed-book");
            contacts.invoke_restore_contact();
        }
        7 => report(ui, "restore sent"),
        8 => {
            report(ui, "restored (trash must be empty)");
            contacts.invoke_select_book(club());
        }
        9 => {
            report(ui, "restored book (the card must be back)");
            contacts.invoke_select_book(club());
        }
        10 => {
            report(
                ui,
                "club switched off (its card must be gone, title the other book)",
            );
            let _ = save(ui, dir, "b2-club-off");
        }
        11 => contacts.invoke_show_all_books(),
        12 => {
            report(ui, "show all (the card must be back, title All contacts)");
            let _ = save(ui, dir, "b3-all");
        }
        _ => return true,
    }
    false
}

/// Opens Settings, visits every page, then runs the account actions for real:
/// rename a device, switch a feature, import files, change the password and the
/// username, rotate the recovery phrase and delete the account.
fn settings_step(ui: &AppWindow, plan: &Plan, step: usize) -> bool {
    let dir = plan.dir.as_path();
    let shell = ui.global::<ShellBridge>();
    let settings = ui.global::<SettingsBridge>();
    let shot = |name: &str| {
        let _ = save(ui, dir, name);
    };
    let report = |label: &str| {
        println!(
            "drive: {label}: busy {} notice {:?} modal error {:?} user {}",
            settings.get_busy(),
            settings.get_notice_text(),
            settings.get_modal_error(),
            settings.get_username()
        );
    };
    let next_password = format!("{} then some more words", plan.password);
    let next_username = format!("{}two", plan.username);
    match step {
        0 => {
            shell.set_route(Route::Settings);
            settings.invoke_opened();
        }
        2 => {
            shot("s01-profile");
            shell.invoke_set_theme_index(2);
            shell.invoke_set_accent("rose".into());
            shell.invoke_set_auto_lock_index(1);
            settings.invoke_open_page(SettingsPage::Appearance);
        }
        5 => {
            println!(
                "drive: theme {} dark {} accent {} auto-lock {}",
                shell.get_theme_index(),
                ui.global::<Theme>().get_dark(),
                shell.get_accent_key(),
                shell.get_auto_lock_index()
            );
            shot("s02-appearance");
            settings.invoke_open_page(SettingsPage::Devices);
        }
        12 => {
            let devices = settings.get_devices();
            println!("drive: {} device(s)", devices.row_count());
            shot("s03-devices");
            if let Some(device) = devices.row_data(0) {
                settings.invoke_rename_device(device.id, "Writing desk".into());
            }
        }
        17 => {
            if let Some(device) = settings.get_devices().row_data(0) {
                println!("drive: renamed to {}", device.name);
            }
            shot("s04-renamed");
            settings.invoke_open_page(SettingsPage::Features);
        }
        19 => settings.invoke_set_feature("notes".into(), false),
        23 => {
            report("notes off");
            println!("drive: rail shows notes {}", settings.get_show_notes());
            shot("s05-features");
            settings.invoke_open_page(SettingsPage::Contacts);
        }
        25 => {
            shot("s06-contacts");
            crate::app::controller::settings::drive_imports(
                "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Imported Person\r\nEND:VCARD\r\n",
            );
        }
        26 => {
            shot("s06b-contact-review");
            let books = settings.get_import_books().row_count();
            settings.invoke_choose_import_book(books as i32 - 1);
        }
        27 => {
            shot("s06c-contact-new-book");
            settings.invoke_run_contact_import("Imported people".into());
        }
        30 => {
            let rows = ui.global::<ContactsBridge>().get_contacts().row_count();
            println!("drive: contacts after import {rows}");
            report_books(ui);
            shot("s06d-contact-done");
            report("imports");
            settings.invoke_open_page(SettingsPage::Lock);
        }
        32 => {
            shot("s07-lock");
            settings.invoke_open_page(SettingsPage::Calendar);
        }
        34 => {
            shot("s08-calendar");
            settings.invoke_open_page(SettingsPage::Bookmarks);
        }
        35 => {
            crate::app::controller::settings::drive_bookmark_review(
                "<DL><DT><H3>News</H3><DL><DT><A HREF=\"https://example.org\">Imported page</A></DL></DL>",
            );
            let targets = settings.get_bookmark_import_targets().row_count();
            settings.invoke_choose_bookmark_import_target(targets as i32 - 1);
        }
        36 => {
            shot("s09-bookmarks");
            settings.invoke_run_bookmark_import("Imported set".into());
            settings.invoke_open_page(SettingsPage::Notes);
        }
        37 => {
            crate::app::controller::settings::drive_notes_review(
                "brought.md",
                "# Brought in\n\nWith **text**.",
            );
            let targets = settings.get_notes_import_targets().row_count();
            settings.invoke_choose_notes_import_target(targets as i32 - 1);
        }
        38 => {
            shot("s09b-notes-review");
            settings.invoke_run_notes_import("Imported notebook".into());
            println!(
                "drive: bookmark rows after import {}, collections {}",
                ui.global::<crate::BookmarksBridge>().get_rows().row_count(),
                ui.global::<crate::BookmarksBridge>()
                    .get_targets()
                    .iter()
                    .map(|target| target.label.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        39 => {
            report("notes import");
            settings.invoke_open_page(SettingsPage::Tasks);
        }
        40 => {
            shot("s10-tasks");
            settings.invoke_open_page(SettingsPage::Data);
        }
        41 => {
            shot("s11-data");
            settings.invoke_open_page(SettingsPage::Password);
        }
        42 => {
            shot("s12-password");
            settings
                .invoke_ask_password(next_password.as_str().into(), next_password.as_str().into());
        }
        43 => {
            shot("s12b-password-prompt");
            settings.invoke_confirm(plan.password.as_str().into());
        }
        58 => {
            report("password");
            shot("s13-password-done");
            settings.invoke_open_page(SettingsPage::Server);
        }
        60 => {
            println!(
                "drive: server {} pinned {}",
                settings.get_server_address(),
                settings.get_server_pinned()
            );
            shot("s13b-server");
            shell.invoke_set_theme_index(1);
        }
        62 => {
            shot("s13c-server-light");
            settings.invoke_open_page(SettingsPage::Leave);
        }
        64 => {
            shot("s13d-leave-light");
            settings.invoke_open_page(SettingsPage::Server);
            settings.invoke_forget_pinned_certificate();
        }
        66 => {
            report("certificate forgotten");
            println!("drive: pinned {}", settings.get_server_pinned());
            shot("s13e-forgotten-light");
            settings.invoke_open_page(SettingsPage::Data);
            settings.invoke_ask_account_export();
        }
        68 => {
            shot("s13f-export-prompt-light");
            settings.invoke_confirm("not the password".into());
        }
        78 => {
            report("wrong export password");
            shot("s13g-export-refused-light");
            settings.invoke_close_modal();
            shell.invoke_set_theme_index(2);
            settings.invoke_open_page(SettingsPage::Lock);
        }
        80 => {
            shot("s13h-touch-id");
            settings.invoke_ask_touch_id();
        }
        82 => {
            shot("s13i-touch-id-prompt");
            settings.invoke_close_modal();
            settings.invoke_open_page(SettingsPage::Profile);
        }
        // The server allows only a few sign-ins a minute for one username.
        230 => settings.invoke_ask_username(next_username.as_str().into()),
        231 => settings.invoke_confirm(next_password.as_str().into()),
        246 => {
            report("username");
            shot("s14-username-done");
            settings.invoke_open_page(SettingsPage::Recovery);
        }
        248 => {
            shot("s15-recovery");
            settings.invoke_ask_phrase();
        }
        249 => settings.invoke_generate_phrase("not the password".into()),
        254 => {
            report("wrong password");
            shot("s16-wrong-password");
            settings.invoke_generate_phrase(next_password.as_str().into());
        }
        274 => {
            report("phrase");
            println!(
                "drive: phrase dialog {} with {} words",
                shell.get_dialog() == DialogKind::Phrase,
                shell.get_new_phrase_words().row_count()
            );
            shot("s17-phrase");
            // Nothing has been posted yet: the phrase waits for three of its words.
            shell.invoke_phrase_written();
            let labels: Vec<String> = shell
                .get_phrase_check_labels()
                .iter()
                .map(Into::into)
                .collect();
            println!("drive: asked for {labels:?}");
            shell.invoke_confirm_phrase("wrong".into(), "wrong".into(), "wrong".into());
            println!("drive: after wrong words: {:?}", shell.get_dialog_error());
            let words: Vec<String> = shell
                .get_new_phrase_words()
                .iter()
                .map(Into::into)
                .collect();
            let typed: Vec<slint::SharedString> = labels
                .iter()
                .map(|label| word_at(&words, label).into())
                .collect();
            shot("s17b-phrase-check");
            shell.invoke_confirm_phrase(typed[0].clone(), typed[1].clone(), typed[2].clone());
        }
        278 => {
            println!(
                "drive: after the right words: dialog closed {} busy {}",
                shell.get_dialog() == DialogKind::None,
                shell.get_dialog_busy()
            );
            report("phrase confirmed");
        }
        276 => settings.invoke_open_page(SettingsPage::Leave),
        280 => {
            shot("s18-signout");
            shell.invoke_open_dialog(DialogKind::SignOut);
        }
        282 => {
            println!("drive: sign-out adds{:?}", shell.get_sign_out_text());
            shot("s19-signout-dialog");
            shell.invoke_close_dialog();
        }
        284 => {
            settings.invoke_ask_delete();
        }
        286 => {
            shot("s21-delete-modal");
            settings.invoke_delete_account(
                next_username.as_str().into(),
                next_password.as_str().into(),
            );
        }
        306 => {
            let auth = ui.global::<AuthBridge>();
            report("deleted");
            println!(
                "drive: auth step {} has accounts {}",
                auth.get_step() as i32,
                auth.get_has_accounts()
            );
            shot("s22-deleted");
            return true;
        }
        _ => {}
    }
    false
}

fn linking_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let book = contacts
        .get_books()
        .row_data(0)
        .map(|book| book.id)
        .unwrap_or_default();
    let picker_names = || -> Vec<String> {
        contacts
            .get_picker_rows()
            .iter()
            .map(|row| row.name.to_string())
            .collect()
    };
    match step {
        0 => {
            create_card(&contacts, "Ada Linker", "", "", &book);
        }
        1 => {
            create_card(&contacts, "Grace Linker", "", "", &book);
        }
        2 => {
            report(ui, "two cards");
            select_named(ui, "Ada Linker");
        }
        3 => contacts.invoke_open_link("friends".into()),
        4 => {
            println!(
                "drive: picker {:?} title {:?}",
                picker_names(),
                contacts.get_picker_title()
            );
            contacts.invoke_link_search("gra".into());
        }
        5 => {
            println!("drive: picker after search {:?}", picker_names());
            let _ = save(ui, dir, "l1-picker");
            if let Some(row) = contacts.get_picker_rows().row_data(0) {
                contacts.invoke_link_to(row.id);
            }
        }
        6 => {}
        7 => {
            println!(
                "drive: Ada's friends {:?}, picker open {}",
                friends_of(ui),
                contacts.get_picker_open()
            );
            let _ = save(ui, dir, "l2-linked");
            // Clicking the linked name opens that card.
            if let Some(person) = contacts.get_detail().friends.row_data(0) {
                contacts.invoke_open_linked(person.id);
            }
        }
        8 => {
            println!(
                "drive: opened from the link: {:?}; Grace's friends {:?}",
                contacts.get_detail().name,
                friends_of(ui)
            );
            if let Some(person) = contacts.get_detail().friends.row_data(0) {
                contacts.invoke_unlink("friends".into(), person.id);
            }
        }
        9 => {
            println!("drive: Grace's friends after unlink {:?}", friends_of(ui));
            select_named(ui, "Ada Linker");
        }
        10 => {
            println!(
                "drive: Ada's friends after Grace unlinked {:?}",
                friends_of(ui)
            );
            let mut png = Vec::new();
            let wide = image::RgbaImage::from_fn(600, 300, |x, _| {
                image::Rgba([(x / 3) as u8, 90, 200 - (x / 4) as u8, 255])
            });
            let _ = wide.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png);
            super::controller::drive_photo(&png);
        }
        11 => {}
        12 => {
            select_named(ui, "Ada Linker");
            contacts.invoke_open_link("family".into());
        }
        13 => contacts.invoke_link_search("gra".into()),
        14 => {
            if let Some(row) = contacts.get_picker_rows().row_data(0) {
                contacts.invoke_link_to(row.id);
            }
        }
        15 => {}
        16 => {
            let detail = contacts.get_detail();
            println!(
                "drive: Ada's family {:?}, colleagues {:?}",
                names(&detail.family),
                names(&detail.colleagues)
            );
            contacts.invoke_open_link("colleagues".into());
        }
        17 => contacts.invoke_link_search("gra".into()),
        18 => {
            if let Some(row) = contacts.get_picker_rows().row_data(0) {
                contacts.invoke_link_to(row.id);
            }
        }
        19 => {}
        20 => {
            let detail = contacts.get_detail();
            println!(
                "drive: Ada's family {:?}, colleagues {:?}",
                names(&detail.family),
                names(&detail.colleagues)
            );
            let _ = save(ui, dir, "l3-family-colleagues");
            select_named(ui, "Grace Linker");
        }
        21 => {
            let detail = contacts.get_detail();
            println!(
                "drive: Grace's family {:?}, colleagues {:?}",
                names(&detail.family),
                names(&detail.colleagues)
            );
        }
        _ => {
            let photo = ui.global::<ContactsBridge>().get_detail().avatar;
            println!(
                "drive: has photo {}, size {:?}",
                photo.has_photo,
                photo.photo.size()
            );
            let _ = save(ui, dir, "p1-photo");
            return true;
        }
    }
    false
}

fn notes_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    use crate::app::controller::{notes, settings};
    use crate::NotesBridge;
    use slint::platform::{PointerEventButton, WindowEvent};

    let bridge = ui.global::<NotesBridge>();
    let report = |label: &str| {
        let rows: Vec<String> = bridge
            .get_rows()
            .iter()
            .map(|row| format!("{} [{}]", row.title, row.notebook_name))
            .collect();
        let books: Vec<String> = bridge
            .get_notebooks()
            .iter()
            .map(|book| {
                format!(
                    "{}{}:{}",
                    "> ".repeat(book.depth as usize),
                    book.name,
                    book.count
                )
            })
            .collect();
        let archived: Vec<String> = bridge
            .get_archived_notebooks()
            .iter()
            .map(|book| book.name.to_string())
            .collect();
        let trash: Vec<String> = bridge
            .get_trash()
            .iter()
            .map(|item| format!("{} ({})", item.title, item.detail))
            .collect();
        println!(
            "drive: {label}: view {:?} total {} rows {rows:?} notebooks {books:?} archived {archived:?} trash {trash:?}",
            bridge.get_title(),
            bridge.get_total()
        );
    };
    let book_id = |name: &str| {
        bridge
            .get_notebooks()
            .iter()
            .chain(bridge.get_archived_notebooks().iter())
            .find(|book| book.name == name)
            .map(|book| book.id)
            .unwrap_or_default()
    };
    let row_id = |title: &str| {
        bridge
            .get_rows()
            .iter()
            .find(|row| row.title == title)
            .map(|row| row.id)
            .unwrap_or_default()
    };
    let trash_id = |title: &str| {
        bridge
            .get_trash()
            .iter()
            .find(|item| item.title == title)
            .map(|item| item.id)
            .unwrap_or_default()
    };
    // A real click in the title field, past the end of any text in it.
    let click_title = || {
        let size = ui.window().size().to_logical(ui.window().scale_factor());
        let position = slint::LogicalPosition::new(size.width * 0.62, 87.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    };

    ui.global::<ShellBridge>().set_route(Route::Notes);
    if std::env::var_os("SEALBOOK_DRIVE_NOTES_CHECK").is_some() {
        if step == 4 {
            bridge.invoke_select_view("overview".into());
            report("check");
            return true;
        }
        return false;
    }
    // Vault writes can take a few ticks to come back, so each step waits three.
    if !step.is_multiple_of(4) {
        return false;
    }
    match step / 4 {
        0 => {
            report("start");
            bridge.invoke_new_notebook();
            bridge.invoke_save_dialog("Work".into());
        }
        1 => {
            report("notebook");
            bridge.invoke_select_view(book_id("Work"));
            bridge.invoke_new_note();
        }
        2 => {
            println!("drive: new note open: {}", !bridge.get_open_id().is_empty());
            click_title();
        }
        3 => {
            type_text(ui, "Typed title");
            type_text(
                ui,
                &String::from(slint::SharedString::from(slint::platform::Key::Return)),
            );
        }
        4 => {
            let _ = save(ui, dir, "n1-typed");
            bridge.invoke_close_note();
        }
        5 => {
            report("after Enter");
            bridge.invoke_press_note(row_id("Typed title"), false, false);
        }
        6 => click_title(),
        7 => {
            type_text(ui, " again");
            // Leaving without Enter has to keep what was typed.
            bridge.invoke_close_note();
        }
        8 => {
            report("after leaving");
            bridge.invoke_new_note();
        }
        9 => {
            bridge.invoke_title_edited(bridge.get_open_id(), "Second".into());
            // Switching screens alone has to save it.
            ui.global::<ShellBridge>().set_route(Route::Tasks);
        }
        10 => {
            report("two notes, saved by leaving the screen");
            bridge.invoke_close_note();
            bridge.invoke_new_notebook();
            bridge.invoke_pick_parent(
                bridge
                    .get_parent_items()
                    .iter()
                    .position(|item| item.label.trim() == "Work")
                    .map_or(0, |at| at as i32),
            );
            bridge.invoke_save_dialog("Nested".into());
        }
        11 => {
            report("nested notebook");
            bridge.invoke_pick_note(row_id("Second"), false);
            bridge.invoke_move_selected_new("Moved".into());
        }
        12 => {
            report("moved to a new notebook");
            bridge.invoke_select_view("overview".into());
            bridge.invoke_select_all();
            println!("drive: selected {}", bridge.get_selected_count());
            bridge.invoke_delete_selected();
            ui.global::<DialogBridge>().invoke_confirm();
        }
        13 => {
            report("all deleted");
            bridge.invoke_select_view("trash".into());
        }
        14 => {
            report("trash");
            bridge.invoke_restore(trash_id("Second"));
            bridge.invoke_purge(trash_id("Typed title again"));
            ui.global::<DialogBridge>().invoke_confirm();
        }
        15 => {
            report("restored and purged");
            bridge.invoke_edit_notebook(book_id("Moved"));
            bridge.invoke_toggle_notebook_archive();
        }
        16 => {
            bridge.invoke_select_view("overview".into());
            report("archived");
            bridge.invoke_edit_notebook(book_id("Moved"));
            bridge.invoke_toggle_notebook_archive();
        }
        17 => {
            report("unarchived");
            bridge.invoke_edit_notebook(book_id("Work"));
            bridge.invoke_delete_notebook();
            ui.global::<DialogBridge>().invoke_confirm();
        }
        18 => {
            report("notebook trashed");
            bridge.invoke_select_view("trash".into());
        }
        19 => {
            bridge.invoke_restore(trash_id("Work"));
        }
        20 => {
            bridge.invoke_select_view("overview".into());
            report("notebook restored");
            bridge.invoke_select_view(book_id("Work"));
            settings::drive_note_import("brought.md", "# Brought in\n\nWith **text**.");
        }
        21 => {
            report("imported");
            for json in [false, true] {
                match settings::drive_note_export(json) {
                    Ok(text) => {
                        println!("drive: export json={json}: {} bytes", text.len());
                        if json {
                            settings::drive_note_import("again.json", &text);
                        }
                    }
                    Err(error) => println!("drive: export json={json} failed: {error}"),
                }
            }
        }
        22 => {
            report("export imported back");
            println!("drive: notes table {}", bridge.get_table_view());
            bridge.invoke_pick_sort(3);
            bridge.invoke_set_table_view(true);
            bridge.invoke_select_view("overview".into());
            // A refused scheme only raises a toast; nothing is opened.
            bridge.invoke_link_clicked("javascript:alert(1)".into());
            println!(
                "drive: toast {:?}",
                ui.global::<ShellBridge>().get_toast_text()
            );
            notes::drive_photo_note();
            let folder = dir.join("notes-folder");
            let _ = std::fs::remove_dir_all(&folder);
            let made = std::fs::create_dir_all(folder.join("Projects/Garden"))
                .and_then(|()| std::fs::write(folder.join("Loose.md"), "# Loose\n\nAt the top."))
                .and_then(|()| std::fs::write(folder.join("Projects/Plan.md"), "# Plan\n\nSteps."))
                .and_then(|()| {
                    std::fs::write(folder.join("Projects/Garden/Beds.txt"), "Raised beds.")
                });
            match made {
                Ok(()) => settings::drive_notes_folder(&folder),
                Err(error) => println!("drive: notes folder not made: {error}"),
            }
        }
        23 => {
            report("folder imported");
            bridge.invoke_select_view(book_id("Work"));
            notes::drive_import_files(&[dir.join("notes-folder/Projects/Garden/Beds.txt")]);
        }
        24 => {
            println!(
                "drive: picked file opened {:?} in {:?}, toast {:?}",
                bridge.get_note_title(),
                bridge.get_note_notebook(),
                ui.global::<ShellBridge>().get_toast_text()
            );
            notes::drive_import_files(&[
                dir.join("notes-folder/Loose.md"),
                dir.join("notes-folder/Projects/Plan.md"),
            ]);
        }
        25 => {
            report("picked files imported");
            println!(
                "drive: toast {:?}",
                ui.global::<ShellBridge>().get_toast_text()
            );
            bridge.invoke_select_view("overview".into());
            bridge.invoke_press_note(row_id("Photo note"), false, false);
        }
        26 => {
            let photo = bridge
                .get_note_blocks()
                .iter()
                .find(|block| block.has_photo)
                .map(|block| block.photo.size());
            println!("drive: photo block size {photo:?} (320x200 is the whole picture)");
            let _ = save(ui, dir, "n2-photo");
            // A title typed and not committed has to survive the lock.
            bridge.invoke_title_edited(bridge.get_open_id(), "Kept through lock".into());
            ui.global::<ShellBridge>().invoke_lock();
        }
        28 => {
            println!(
                "drive: locked: rows {} open {:?} blocks {}",
                bridge.get_rows().row_count(),
                bridge.get_open_id(),
                bridge.get_note_blocks().row_count()
            );
            return true;
        }
        _ => {}
    }
    false
}

/// Sends one key, with `held` modifiers down around it.
fn press_key(ui: &AppWindow, held: &[slint::platform::Key], text: impl Into<slint::SharedString>) {
    use slint::platform::WindowEvent;
    let text = text.into();
    for key in held {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: (*key).into(),
        });
    }
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    for key in held.iter().rev() {
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: (*key).into(),
        });
    }
}

/// Types `text` in one go, newlines as Enter, as fast as events can arrive.
fn type_keys(ui: &AppWindow, text: &str) {
    for c in text.chars() {
        if c == '\n' {
            press_key(ui, &[], slint::platform::Key::Return);
        } else {
            press_key(ui, &[], c.to_string().as_str());
        }
    }
}

fn click_at(ui: &AppWindow, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// Each table toolbar button's middle, from the middle of the toolbar.
mod table_tool {
    pub const ADD_ROW: f32 = -151.5;
    pub const DELETE_ROW: f32 = -121.5;
    pub const MERGE: f32 = -20.5;
    pub const SPLIT: f32 = 9.5;
    pub const COLOUR: f32 = 50.5;
    pub const HEIGHT: f32 = 80.5;
    pub const ALIGN: f32 = 110.5;
}

/// Where a toolbar button is while the bar is above the selected cells, which
/// it is in a note too short to scroll.
fn table_tool_at(ui: &AppWindow, tool: f32) -> (f32, f32) {
    let bridge = ui.global::<crate::NotesBridge>();
    let x = bridge.get_table_cells_x() + bridge.get_table_cells_width() / 2.0;
    // It sits higher over the first row, to clear the column grips.
    let lift = if bridge.get_table_top() == 0 {
        34.0
    } else {
        22.0
    };
    (x + tool, bridge.get_table_cells_top() - lift)
}

fn click_table_tool(ui: &AppWindow, tool: f32) {
    let (x, y) = table_tool_at(ui, tool);
    click_at(ui, x, y);
}

/// A row of the list a toolbar button has open.
fn click_table_choice(ui: &AppWindow, tool: f32, row: u8) {
    let (x, y) = table_tool_at(ui, tool);
    click_at(ui, x + 40.0, y + 36.0 + 30.0 * f32::from(row));
}

fn notes_edit_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    use crate::app::controller::notes;
    use crate::NotesBridge;
    use slint::platform::Key;

    let bridge = ui.global::<NotesBridge>();
    let stored = |label: &str| {
        println!(
            "drive: {label}: {:?}",
            notes::drive_note_markdown().unwrap_or_else(|| "(no editor)".into())
        );
    };
    let row_id = |title: &str| {
        bridge
            .get_rows()
            .iter()
            .find(|row| row.title == title)
            .map(|row| row.id)
            .unwrap_or_default()
    };
    ui.global::<ShellBridge>().set_route(Route::Notes);
    if let Some(title) = std::env::var_os("SEALBOOK_DRIVE_NOTES_CHECK") {
        match step {
            4 => bridge.invoke_press_note(row_id(&title.to_string_lossy()), false, false),
            6 => {
                stored("stored body");
                return true;
            }
            _ => {}
        }
        return false;
    }
    if !step.is_multiple_of(3) {
        return false;
    }
    // Pointer positions are for the layout this script itself builds, in the
    // default window size.
    match step / 3 {
        0 => bridge.invoke_new_note(),
        1 => {
            bridge.invoke_title_edited(bridge.get_open_id(), "Edited".into());
            bridge.invoke_title_accepted();
        }
        2 => {
            type_keys(ui, "# Heading\nSome **bold** text\n- one\ntwo\n\n");
            stored("typed");
        }
        3 => {
            type_keys(ui, "[ ] task\nnext\n\n```rust\nfn main() {\n}");
            stored("task and code");
        }
        4 => {
            // Down from the last line of the code block leaves it.
            press_key(ui, &[], Key::DownArrow);
        }
        5 => {
            type_keys(ui, "/quo\nquoted words");
            stored("slash quote");
            type_keys(ui, "\n\n");
        }
        6 => {
            type_keys(ui, "make me bold");
            press_key(ui, &[Key::Shift], Key::LeftArrow);
            for _ in 0..3 {
                press_key(ui, &[Key::Shift], Key::LeftArrow);
            }
            press_key(ui, &[Key::Control], "b");
            stored("bold shortcut");
        }
        7 => {
            press_key(ui, &[Key::Control], "z");
            stored("undo");
            press_key(ui, &[Key::Control, Key::Shift], "Z");
            stored("redo");
            // Collapses the selection to its end, past the closing markers.
            press_key(ui, &[], Key::RightArrow);
            press_key(ui, &[], Key::RightArrow);
            press_key(ui, &[], Key::RightArrow);
        }
        8 => {
            let _ = save(ui, dir, "e1-focused");
            type_keys(ui, " /");
        }
        9 => {
            println!(
                "drive: menu rows {} input at {},{} to {}",
                bridge.get_commands().row_count(),
                bridge.get_input_left(),
                bridge.get_input_top(),
                bridge.get_input_bottom()
            );
            let _ = save(ui, dir, "e2-menu");
            press_key(ui, &[], Key::Escape);
            press_key(ui, &[], Key::Backspace);
            press_key(ui, &[], Key::Backspace);
            press_key(ui, &[], Key::Escape);
        }
        10 => {
            let _ = save(ui, dir, "e3-rendered");
            stored("after escape");
        }
        11 => {
            // A real click on the drawn heading, well past the end of its text.
            click_at(ui, 900.0, 140.0);
        }
        13 => {
            type_keys(ui, " clicked");
            stored("after click and typing");
            let _ = save(ui, dir, "e4-clicked");
        }
        14 => {
            // Up and Down cross blocks from their edge lines.
            press_key(ui, &[], Key::DownArrow);
            type_keys(ui, "X");
            stored("down then type");
        }
        15 => {
            press_key(ui, &[Key::Control, Key::Shift], "K");
            println!(
                "drive: dialog {:?}",
                bridge.get_dialog() == crate::NotesDialog::Link
            );
            bridge.invoke_save_dialog("javascript:alert(1)".into());
            println!("drive: refused link: {:?}", bridge.get_dialog_error());
            bridge.invoke_save_dialog("example.com".into());
        }
        16 => {
            type_keys(ui, "!");
            stored("linked");
            notes::drive_attach_photo();
        }
        17 => {
            // The first task's tick box, then a drag of the heading's handle
            // down to the second bullet.
            click_at(ui, 535.0, 267.0);
            stored("ticked");
        }
        18 => {
            use slint::platform::{PointerEventButton, WindowEvent};
            let button = PointerEventButton::Left;
            let at = |y: f32| slint::LogicalPosition::new(510.0, y);
            let window = ui.window();
            window.dispatch_event(WindowEvent::PointerMoved {
                position: at(126.0),
            });
            window.dispatch_event(WindowEvent::PointerPressed {
                position: at(126.0),
                button,
            });
            for y in [150.0, 175.0, 205.0, 235.0] {
                window.dispatch_event(WindowEvent::PointerMoved { position: at(y) });
                slint::platform::update_timers_and_animations();
            }
            let _ = save(ui, dir, "e6-dragging");
            window.dispatch_event(WindowEvent::PointerReleased {
                position: at(235.0),
                button,
            });
            stored("dragged");
        }
        19 => {
            stored("photo");
            let _ = save(ui, dir, "e5-photo");
            // Typed and locked at once: the lock has to write it first.
            bridge.invoke_focus_end();
        }
        20 => {
            type_keys(ui, &"a long line that has to wrap ".repeat(8));
            type_keys(ui, "last words");
            let _ = save(ui, dir, "e7-wrapping");
        }
        21 => {
            let _ = save(ui, dir, "e8-wrapped-focused");
            // Moving the focus away draws it as text, which must wrap too.
            bridge.invoke_title_focused();
        }
        23 => {
            let _ = save(ui, dir, "e9-wrapped-drawn");
            // The photo's corner, dragged 150px to the left.
            use slint::platform::{PointerEventButton, WindowEvent};
            let button = PointerEventButton::Left;
            let at = |x: f32| slint::LogicalPosition::new(x, 664.0);
            let window = ui.window();
            window.dispatch_event(WindowEvent::PointerMoved {
                position: at(834.0),
            });
            window.dispatch_event(WindowEvent::PointerPressed {
                position: at(834.0),
                button,
            });
            for x in [800.0, 750.0, 700.0, 684.0] {
                window.dispatch_event(WindowEvent::PointerMoved { position: at(x) });
                slint::platform::update_timers_and_animations();
            }
            window.dispatch_event(WindowEvent::PointerReleased {
                position: at(684.0),
                button,
            });
            let width = bridge
                .get_note_blocks()
                .iter()
                .find(|block| block.has_photo)
                .map(|block| block.photo_width);
            println!("drive: photo width after dragging its corner {width:?}");
        }
        24 => {
            let _ = save(ui, dir, "e10-resized");
            // A click on a handle, without dragging, opens the block's menu.
            click_at(ui, 510.0, 226.0);
        }
        25 => {
            let _ = save(ui, dir, "e11-handle-menu");
            press_key(ui, &[], slint::platform::Key::Escape);
            bridge.invoke_focus_end();
        }
        26 => {
            type_keys(ui, " kept");
            stored("before tables");
            bridge.invoke_close_note();
            bridge.invoke_new_note();
        }
        27 => {
            bridge.invoke_title_edited(bridge.get_open_id(), "Tables".into());
            bridge.invoke_title_accepted();
        }
        28 => {
            type_keys(ui, "/table\n");
            // Tab walks the cells, and adds a row after the last one.
            for cell in [
                "Room", "Seats", "Booked", "North", "40", "yes", "Annex", "12", "no",
            ] {
                type_keys(ui, cell);
                press_key(ui, &[], Key::Tab);
            }
            type_keys(ui, "extra");
            stored("table typed");
        }
        29 => {
            let _ = save(ui, dir, "t1-typed");
        }
        30 => {
            // A real click on the drawn "North" cell, past the end of its text.
            click_at(ui, 651.0, 164.0);
        }
        31 => {
            type_keys(ui, "ern");
            stored("cell clicked and typed");
        }
        32 => {
            use slint::platform::WindowEvent;
            let shift = || slint::SharedString::from(Key::Shift);
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: shift() });
            click_at(ui, 904.0, 196.0);
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text: shift() });
        }
        33 => {
            let _ = save(ui, dir, "t2-selected");
            println!(
                "drive: can merge {} can split {}",
                bridge.get_table_can_merge(),
                bridge.get_table_can_split()
            );
            click_table_tool(ui, table_tool::MERGE);
        }
        34 => {
            type_keys(ui, " merged");
            stored("merged then typed");
            let _ = save(ui, dir, "t3-merged");
        }
        35 => {
            click_table_tool(ui, table_tool::COLOUR);
        }
        36 => {
            let _ = save(ui, dir, "t4-colours");
            // "Amber" in the open menu.
            click_table_choice(ui, table_tool::COLOUR, 3);
        }
        37 => {
            type_keys(ui, "?");
            stored("coloured then typed");
            click_table_tool(ui, table_tool::ALIGN);
        }
        // "Right" in the alignment menu.
        38 => click_table_choice(ui, table_tool::ALIGN, 3),
        39 => {
            type_keys(ui, ".");
            stored("aligned then typed");
            click_table_tool(ui, table_tool::SPLIT);
        }
        40 => {
            type_keys(ui, "s");
            stored("split then typed");
            click_table_tool(ui, table_tool::ADD_ROW);
        }
        41 => {
            type_keys(ui, "r");
            stored("row added then typed");
            click_table_tool(ui, table_tool::DELETE_ROW);
        }
        42 => {
            type_keys(ui, "d");
            stored("row deleted then typed");
            click_table_tool(ui, table_tool::HEIGHT);
        }
        // "Tall" in the height menu.
        43 => click_table_choice(ui, table_tool::HEIGHT, 3),
        44 => {
            type_keys(ui, "h");
            stored("height then typed");
            let _ = save(ui, dir, "t5-finished");
            press_key(ui, &[], Key::Escape);
        }
        45 => {
            let _ = save(ui, dir, "t6-drawn");
            stored("table final");
            bridge.invoke_close_note();
            bridge.invoke_new_note();
        }
        46 => {
            bridge.invoke_title_edited(bridge.get_open_id(), "Blocks".into());
            bridge.invoke_title_accepted();
        }
        47 => {
            type_keys(ui, "alpha\nbeta\ngamma");
            // The first select-all is the input's own; the second takes every block.
            press_key(ui, &[Key::Control], "a");
            println!(
                "drive: after one select-all: blocks selected {}",
                bridge.get_blocks_selected()
            );
            press_key(ui, &[Key::Control], "a");
            println!(
                "drive: after two: blocks selected {}, rows lit {}",
                bridge.get_blocks_selected(),
                bridge
                    .get_note_blocks()
                    .iter()
                    .filter(|block| block.selected || block.selected_to > block.selected_from)
                    .count()
            );
        }
        48 => {
            let _ = save(ui, dir, "b1-blocks-selected");
            press_key(ui, &[Key::Control], "c");
            println!(
                "drive: copy request {} text {:?}",
                bridge.get_copy_request(),
                bridge.get_copy_text()
            );
            press_key(ui, &[], Key::Backspace);
            stored("after delete");
            println!("drive: blocks selected {}", bridge.get_blocks_selected());
        }
        49 => {
            press_key(ui, &[Key::Control], "z");
            stored("after undo");
            let _ = save(ui, dir, "b2-undone");
            ui.global::<ShellBridge>().invoke_lock();
        }
        51 => {
            println!(
                "drive: locked: open {:?} blocks {} commands {}",
                bridge.get_open_id(),
                bridge.get_note_blocks().row_count(),
                bridge.get_commands().row_count()
            );
            return true;
        }
        _ => {}
    }
    false
}

fn tone_text(has_tone: bool, tone: slint::Color) -> String {
    if has_tone {
        format!(
            " #{:02x}{:02x}{:02x}",
            tone.red(),
            tone.green(),
            tone.blue()
        )
    } else {
        String::new()
    }
}

fn chats_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    use crate::{ChatsBridge, DriveBridge};
    let chats = ui.global::<ChatsBridge>();
    let drive = ui.global::<DriveBridge>();
    let export = dir.join("export").join("WhatsApp Chat with Walkers.txt");
    let first = "13/01/2024, 10:00 - Ada: Shall we walk on Sunday?\n\
        13/01/2024, 10:05 - Me: Yes, here is the route\n\
        13/01/2024, 10:06 - Me: IMG-20240113-WA0001.png (file attached)\n";
    let report = |label: &str| {
        let rows: Vec<String> = chats
            .get_rows()
            .iter()
            .map(|row| format!("{} | {} | {}", row.title, row.preview, row.when))
            .collect();
        let messages: Vec<String> = chats
            .get_messages()
            .iter()
            .map(|message| {
                let files: Vec<String> = message
                    .files
                    .iter()
                    .map(|file| format!("{} thumb {}", file.name, file.has_thumbnail))
                    .collect();
                format!(
                    "{}{}: {} {files:?}",
                    if message.own { "(own) " } else { "" },
                    message.sender,
                    message.text
                )
            })
            .collect();
        println!(
            "chats: {label}: rows {rows:?} detail {:?} messages {messages:?} trash {} error {:?} transfers {}",
            chats.get_open_detail(),
            chats.get_trash_count(),
            chats.get_thread_error(),
            chats.get_transfers().row_count()
        );
    };
    let files = |label: &str| {
        let rows: Vec<String> = drive
            .get_rows()
            .iter()
            .map(|row| row.name.to_string())
            .collect();
        println!("chats: drive {label}: {:?} {rows:?}", drive.get_title());
    };
    let organised = |label: &str| {
        let collections: Vec<String> = chats
            .get_collections()
            .iter()
            .map(|row| format!("{} ({})", row.name, row.count))
            .collect();
        let rows: Vec<String> = chats
            .get_rows()
            .iter()
            .map(|row| format!("{} [{}]", row.title, row.platform))
            .collect();
        let people: Vec<String> = chats
            .get_people()
            .iter()
            .map(|person| format!("{} <{}>", person.name, person.original))
            .collect();
        println!(
            "chats: {label}: view {:?} collections {collections:?} rows {rows:?} people {people:?} filed {:?} trash {}",
            chats.get_view_title(),
            chats.get_open_collection(),
            chats.get_trash_count()
        );
    };
    let first_row = || chats.get_rows().row_data(0).map(|row| row.id);
    let outdoors = || {
        chats
            .get_collections()
            .iter()
            .find(|row| row.name == "Outdoors")
    };
    let drive_row = |name: &str| {
        drive
            .get_rows()
            .iter()
            .find(|row| row.name.contains(name))
            .map(|row| row.id)
    };
    let shot = |name: &str| {
        let _ = save(ui, dir, name);
    };
    let own_me = || {
        let me = chats
            .get_import_people()
            .iter()
            .position(|person| person.name == "Me");
        if let Some(me) = me {
            chats.invoke_toggle_own(me as i32);
        }
    };
    let row_titled = |title: &str| {
        chats
            .get_rows()
            .iter()
            .find(|row| row.title.contains(title))
            .map(|row| row.id)
    };
    let merged_from = |label: &str| {
        let sources: Vec<String> = chats
            .get_merged()
            .iter()
            .map(|source| format!("{} | {} kept {}", source.title, source.detail, source.kept))
            .collect();
        println!("chats: {label}: merged from {sources:?}");
    };
    match step {
        0 => {
            ui.global::<ShellBridge>().set_route(Route::Chats);
            let folder = dir.join("export");
            std::fs::create_dir_all(&folder).unwrap();
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_fn(600, 400, |x, y| {
                image::Rgba([(x / 3) as u8, 140, (y / 2) as u8, 255])
            })
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
            std::fs::write(folder.join("IMG-20240113-WA0001.png"), png.get_ref()).unwrap();
            std::fs::write(&export, first).unwrap();
            chats.invoke_open_import();
            super::controller::drive_chat_export(export);
        }
        4 => {
            println!(
                "chats: review {:?} error {:?}",
                chats.get_import_summary(),
                chats.get_import_error()
            );
            own_me();
            shot("c1-review");
            chats.invoke_run_import();
        }
        16 => {
            if let Some(id) = first_row() {
                chats.invoke_select(id);
            }
        }
        26 => {
            report("imported");
            shot("c2-thread");
            let longer = format!("{first}14/01/2024, 09:00 - Ada: Meet at nine\n");
            std::fs::write(&export, longer).unwrap();
            chats.invoke_open_import();
            super::controller::drive_chat_export(export);
        }
        30 => {
            let rows: Vec<String> = chats
                .get_import_chats()
                .iter()
                .map(|row| {
                    format!(
                        "{} into {:?} of {}",
                        row.title,
                        row.into,
                        row.targets.row_count()
                    )
                })
                .collect();
            println!("chats: second review {rows:?}");
            shot("c2-review-again");
            chats.invoke_run_import();
        }
        44 => {
            report("appended");
            chats.invoke_find("route".into());
        }
        50 => {
            println!("chats: find {:?}", chats.get_find_status());
            chats.invoke_set_search("nine".into());
            chats.invoke_search_messages();
        }
        56 => {
            let found: Vec<String> = chats
                .get_found()
                .iter()
                .map(|hit| hit.snippet.to_string())
                .collect();
            println!("chats: search {found:?} note {:?}", chats.get_found_note());
            ui.global::<ShellBridge>().set_route(Route::Drive);
            files("root");
            if let Some(id) = drive_row("Messages") {
                drive.invoke_select_view(id);
            }
        }
        58 => {
            files("Messages");
            if let Some(id) = drive_row("Walkers") {
                drive.invoke_select_view(id);
            }
        }
        62 => {
            files("conversation folder");
            shot("c3-drive");
            if let Some(id) = drive_row("IMG") {
                let labels: Vec<String> = drive
                    .invoke_row_menu(id.clone())
                    .iter()
                    .map(|item| item.label.to_string())
                    .collect();
                println!("chats: drive menu {labels:?}");
                if let Some(index) = labels.iter().position(|label| label == "Copy to Drive") {
                    drive.invoke_row_menu_chosen(id, index as i32);
                }
            }
        }
        68 => {
            drive.invoke_go_home();
            files("root after copy");
            ui.global::<ShellBridge>().set_route(Route::Chats);
            chats.invoke_set_search("".into());
            chats.invoke_ask_trash();
            ui.global::<DialogBridge>().invoke_confirm();
        }
        76 => {
            report("trashed");
            if let Some(row) = chats.get_trash().row_data(0) {
                chats.invoke_restore(row.id);
            }
        }
        84 => {
            report("restored");
            if let Some(id) = first_row() {
                chats.invoke_select(id);
            }
        }
        92 => {
            report("reopened");
            if let Some(row) = chats.get_collections().row_data(0) {
                let menu: Vec<_> = chats
                    .invoke_collection_menu(row.id.clone())
                    .iter()
                    .map(|item| item.label)
                    .collect();
                println!("chats: default collection {:?} menu {menu:?}", row.name);
                chats.invoke_collection_menu_chosen(row.id, 3);
                ui.global::<DialogBridge>().invoke_confirm();
            }
            chats.invoke_start_add("top".into());
            chats.invoke_commit_add("Outdoors".into());
        }
        96 => {
            organised("before filing");
            if let Some(row) = outdoors() {
                chats.invoke_move_to_collection(row.id);
            }
            chats.invoke_set_platform("  Matrix ".into());
        }
        100 => {
            if let Some(person) = chats.get_people().iter().find(|person| !person.own) {
                chats.invoke_rename_person(person.id, "Auntie Ada".into());
            }
        }
        104 => {
            if let Some(row) = outdoors() {
                chats.invoke_select_collection(row.id);
            }
        }
        106 => {
            organised("filed");
            shot("c4-collection");
            if let Some(row) = outdoors() {
                chats.invoke_collection_menu_chosen(row.id, 3);
                ui.global::<DialogBridge>().invoke_confirm();
            }
        }
        112 => {
            organised("collection trashed");
            if let Some(row) = chats.get_trash().row_data(0) {
                chats.invoke_restore(row.id);
            }
        }
        118 => {
            organised("collection restored");
            if let Some(id) = first_row() {
                chats.invoke_select(id);
            }
            chats.invoke_ask_trash();
            ui.global::<DialogBridge>().invoke_confirm();
        }
        126 => {
            if let Some(row) = chats.get_trash().row_data(0) {
                chats.invoke_ask_purge(row.id);
                ui.global::<DialogBridge>().invoke_confirm();
            }
        }
        136 => {
            report("deleted");
            ui.global::<ShellBridge>().set_route(Route::Drive);
            drive.invoke_go_home();
            files("root after delete");
            ui.global::<ShellBridge>().set_route(Route::Chats);
            let hikers = export.with_file_name("WhatsApp Chat with Hikers.txt");
            std::fs::write(&hikers, first).unwrap();
            chats.invoke_open_import();
            super::controller::drive_chat_export(hikers);
        }
        140 => {
            own_me();
            chats.invoke_run_import();
        }
        152 => {
            // A second copy of the same chat that has gone a message further.
            let again = export.with_file_name("WhatsApp Chat with Ada.txt");
            let copy: String = first
                .lines()
                .take(2)
                .map(|line| format!("{line}\n"))
                .collect();
            std::fs::write(
                &again,
                format!("{copy}14/01/2024, 09:00 - Ada: Meet at nine\n"),
            )
            .unwrap();
            chats.invoke_open_import();
            super::controller::drive_chat_export(again);
        }
        156 => {
            chats.invoke_set_target(0, "".into());
            own_me();
            chats.invoke_run_import();
        }
        170 => {
            organised("two threads");
            if let Some(id) = row_titled("Hikers") {
                chats.invoke_select(id);
            }
        }
        174 => {
            report("before merge");
            if let Some(id) = row_titled("Ada") {
                chats.invoke_pick_row(id, false);
            }
            chats.invoke_bulk_merge();
            if let Some(id) = row_titled("Hikers") {
                chats.invoke_set_merge_kept(id);
            }
        }
        176 => {
            let people: Vec<String> = chats
                .get_merge_people()
                .iter()
                .map(|person| {
                    format!(
                        "{} ({}) same as {:?}",
                        person.name, person.from, person.same_as
                    )
                })
                .collect();
            println!(
                "chats: merge open {} people {people:?}",
                chats.get_merge_open()
            );
            shot("c5-merge");
            chats.invoke_run_merge();
        }
        182 => {
            if !chats.get_info_open() {
                chats.invoke_toggle_info();
            }
        }
        186 => {
            report("merged");
            merged_from("merged");
            shot("c6-merged");
            ui.global::<ShellBridge>().set_route(Route::Drive);
            drive.invoke_go_home();
            if let Some(id) = drive_row("Messages") {
                drive.invoke_select_view(id);
            }
        }
        188 => {
            files("Messages while merged");
            ui.global::<ShellBridge>().set_route(Route::Chats);
            if let Some(source) = chats.get_merged().iter().find(|source| !source.kept) {
                chats.invoke_unmerge(source.id);
            }
        }
        196 => {
            organised("unmerged");
            report("unmerged");
            merged_from("unmerged");
            return true;
        }
        _ => {}
    }
    false
}

fn files_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    use crate::DriveBridge;
    let bridge = ui.global::<DriveBridge>();
    let report = |label: &str| {
        let rows: Vec<String> = bridge
            .get_rows()
            .iter()
            .map(|row| {
                format!(
                    "{}{} [{}] {} thumb {}{}",
                    row.name,
                    if row.is_folder { "/" } else { "" },
                    row.kind,
                    row.size,
                    row.has_thumbnail,
                    tone_text(row.has_tone, row.tone)
                )
            })
            .collect();
        let transfers: Vec<String> = bridge
            .get_transfers()
            .iter()
            .map(|each| {
                format!(
                    "{} {:.2} {} failed {}",
                    each.name, each.fraction, each.status, each.failed
                )
            })
            .collect();
        let folders: Vec<String> = bridge
            .get_folders()
            .iter()
            .map(|each| {
                format!(
                    "{}{} ({}){}",
                    "> ".repeat(each.depth as usize),
                    each.name,
                    each.count,
                    tone_text(each.has_tone, each.tone)
                )
            })
            .collect();
        println!(
            "drive: {label}: title {:?} files {} trash {} rows {rows:?} folders {folders:?} transfers {transfers:?} usage {:?} notice {:?}",
            bridge.get_title(),
            bridge.get_root_file_count(),
            bridge.get_trash_count(),
            bridge.get_usage_text(),
            bridge.get_notice()
        );
    };
    let row_id = |part: &str| {
        bridge
            .get_rows()
            .iter()
            .find(|row| row.name.contains(part))
            .map(|row| row.id)
            .unwrap_or_default()
    };
    let folder_id = |name: &str| {
        bridge
            .get_folders()
            .iter()
            .find(|each| each.name == name)
            .map(|each| each.id)
            .unwrap_or_default()
    };
    let choose_folder = |id: slint::SharedString, label: &str| {
        let labels: Vec<String> = bridge
            .invoke_folder_menu(id.clone())
            .iter()
            .map(|item| item.label.to_string())
            .collect();
        println!("drive: folder menu {labels:?}");
        if let Some(index) = labels.iter().position(|each| each == label) {
            bridge.invoke_folder_menu_chosen(id, index as i32);
        }
    };
    // Chooses a row's menu entry by its label.
    let choose = |id: slint::SharedString, label: &str| {
        let labels: Vec<String> = bridge
            .invoke_row_menu(id.clone())
            .iter()
            .map(|item| item.label.to_string())
            .collect();
        println!("drive: menu {labels:?}");
        if let Some(index) = labels.iter().position(|each| each == label) {
            bridge.invoke_row_menu_chosen(id, index as i32);
        }
    };
    let facts = |label: &str| {
        let facts: Vec<String> = bridge
            .get_info_facts()
            .iter()
            .map(|fact| format!("{}: {}", fact.label, fact.value))
            .collect();
        println!("drive: info {label} {} {facts:?}", bridge.get_info().title);
    };
    match step {
        0 => {
            ui.global::<ShellBridge>().set_route(Route::Drive);
            report("start");
            let picture = dir.join("sunset.png");
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_fn(900, 600, |x, y| {
                image::Rgba([(x / 4) as u8, (y / 3) as u8, 160, 255])
            })
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
            std::fs::write(&picture, png.get_ref()).unwrap();
            let text = dir.join("notes.txt");
            std::fs::write(&text, "met at the engine works").unwrap();
            let dated = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_562_232_600);
            std::fs::File::options()
                .write(true)
                .open(&text)
                .and_then(|file| file.set_modified(dated))
                .unwrap();
            let big = dir.join("big.bin");
            std::fs::write(
                &big,
                (0..9_500_000u32)
                    .map(|n| (n * 31) as u8)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let tree = dir.join("Holiday");
            std::fs::create_dir_all(tree.join("Day 2")).unwrap();
            std::fs::write(tree.join("plan.md"), "# plan").unwrap();
            std::fs::write(tree.join("Day 2/map.txt"), "turn left").unwrap();
            crate::app::controller::drive_files_upload(vec![picture, text, big], false);
            crate::app::controller::drive_files_upload(vec![tree], true);
        }
        1..=5 => report("uploading"),
        6 => {
            report("uploaded");
            let _ = save(ui, dir, "files-1-list");
            bridge.invoke_set_grid(true);
        }
        7 => {
            choose_folder(folder_id("Holiday"), "Change colour");
            ui.global::<DialogBridge>()
                .invoke_pick_colour("#ff9e64".into());
        }
        8 => {
            report("grid");
            let _ = save(ui, dir, "files-2-grid");
            bridge.invoke_select_view(folder_id("Holiday"));
        }
        9 => {
            report("holiday");
            let _ = save(ui, dir, "files-3-folder");
            bridge.invoke_go_home();
        }
        10 => {
            bridge.invoke_start_rename(row_id("notes"));
            let _ = save(ui, dir, "files-4-renaming");
            bridge.invoke_commit_rename(row_id("notes"), "journal.txt".into());
        }
        11 => {
            report("renamed");
            bridge.invoke_move_to(row_id("journal"), folder_id("Holiday"));
        }
        12 => {
            report("moved");
            choose(row_id("sunset"), "Move to trash");
        }
        13 => {
            ui.global::<DialogBridge>().invoke_confirm();
        }
        14 => {
            report("trashed");
            choose_folder(folder_id("Holiday"), "Remove colour");
            bridge.invoke_select_view("trash".into());
        }
        15 => {
            report("trash");
            let _ = save(ui, dir, "files-5-trash");
            let id = bridge
                .get_trash()
                .row_data(0)
                .map(|row| row.id)
                .unwrap_or_default();
            bridge.invoke_restore(id);
        }
        16 => {
            bridge.invoke_go_home();
            report("restored");
            let _ = save(ui, dir, "files-6-restored");
            bridge.invoke_open_row(row_id("sunset"));
        }
        17..=22 => {
            // Saved on the step the picture is up, and closed on the next.
            println!(
                "drive: viewer open {} loading {} failed {} image {}",
                bridge.get_viewer_open(),
                bridge.get_viewer_loading(),
                bridge.get_viewer_failed(),
                bridge.get_viewer_has_image()
            );
            if !bridge.get_viewer_loading() || step == 22 {
                let _ = save(ui, dir, "files-7-image");
            }
        }
        23 => {
            bridge.invoke_close_viewer();
            bridge.invoke_select_view(folder_id("Holiday"));
        }
        24 => {
            bridge.invoke_open_row(row_id("plan"));
        }
        25..=31 => {
            println!(
                "drive: viewer open {} loading {} failed {} note {:?} text {:?}",
                bridge.get_viewer_open(),
                bridge.get_viewer_loading(),
                bridge.get_viewer_failed(),
                bridge.get_viewer_note(),
                bridge
                    .get_viewer_text()
                    .chars()
                    .take(40)
                    .collect::<String>()
            );
            if !bridge.get_viewer_loading() || step == 31 {
                let _ = save(ui, dir, "files-8-text");
                bridge.invoke_close_viewer();
                bridge.invoke_go_home();
                return false;
            }
        }
        32 => {
            // Two files ticked and moved into a folder made for them.
            bridge.invoke_pick_row(row_id("big"), false);
            bridge.invoke_pick_row(row_id("sunset"), false);
            println!("drive: ticked {}", bridge.get_selected_count());
            let _ = save(ui, dir, "files-9-ticked");
            bridge.invoke_bulk_move_new("Bundle".into());
        }
        34 => {
            report("bundled");
            bridge.invoke_select_view(folder_id("Bundle"));
        }
        35 => {
            report("bundle");
            bridge.invoke_select_all();
            bridge.invoke_bulk_move(sealbook_core::default_drive_folder_id().into());
        }
        37 => {
            bridge.invoke_go_home();
            report("moved back");
            bridge.invoke_pick_row(row_id("Bundle"), false);
            bridge.invoke_pick_row(row_id("big"), false);
            bridge.invoke_trash_picked();
        }
        39 => {
            report("two trashed");
            bridge.invoke_move_to(row_id("journal"), folder_id("Holiday"));
        }
        42 => {
            let drag = ui.global::<DragBridge>();
            report("one moved");
            // A file dragged onto a folder, then a folder made inside that one.
            let label = drag.invoke_started(DragSource::Drive, row_id("sunset"), true);
            let target = folder_id("Holiday");
            println!(
                "drive: dragging {label} can drop {}",
                drag.invoke_can_drop(DragSource::Drive, target.clone())
            );
            drag.invoke_dropped(DragSource::Drive, target);
            bridge.invoke_start_add(folder_id("Holiday"));
            bridge.invoke_commit_add("Inner".into());
        }
        45 => {
            report("dropped on folder");
            bridge.invoke_select_view(folder_id("Holiday"));
        }
        46 => {
            let drag = ui.global::<DragBridge>();
            report("holiday after drop");
            let holiday = folder_id("Holiday");
            let inner = row_id("Inner");
            drag.invoke_started(DragSource::Drive, holiday.clone(), false);
            println!(
                "drive: folder into its own subfolder {}",
                drag.invoke_can_drop(DragSource::Drive, inner.clone())
            );
            drag.invoke_started(DragSource::Drive, inner, false);
            println!(
                "drive: inner onto its parent {} onto top {}",
                drag.invoke_can_drop(DragSource::Drive, holiday),
                drag.invoke_can_drop(DragSource::Drive, "top".into())
            );
            drag.invoke_dropped(DragSource::Drive, "top".into());
        }
        49 => {
            bridge.invoke_go_home();
            report("dropped on top");
            // Properties from a folder's menu, then of a file inside it.
            choose_folder(folder_id("Holiday"), "Properties");
            facts("folder");
            bridge.invoke_select_view(folder_id("Holiday"));
            bridge.invoke_press_row(row_id("sunset"), false, false);
        }
        50 => {
            facts("picture");
            println!("drive: info thumbnail {}", bridge.get_info().has_thumbnail);
            let _ = save(ui, dir, "files-10-info");
            bridge.invoke_toggle_info();
            println!("drive: info open {}", bridge.get_info_open());
        }
        51 => {
            report("before undo");
            bridge.invoke_select_all();
            bridge.invoke_bulk_move_new("Taken back".into());
        }
        53 | 57 => {
            let shell = ui.global::<ShellBridge>();
            report("to undo");
            println!(
                "drive: toast {:?} action {:?}",
                shell.get_toast_text(),
                shell.get_toast_action_label()
            );
            let _ = save(ui, dir, &format!("files-11-undo-{step}"));
            shell.invoke_toast_action();
        }
        55 => {
            report("move undone");
            bridge.invoke_select_all();
            bridge.invoke_trash_picked();
        }
        59 => {
            report("trash undone");
            bridge.invoke_open_row(row_id("sunset"));
        }
        62 | 65 | 68 => {
            println!(
                "drive: viewing {:?} {} of {} image {} text {:?} loading {}",
                bridge.get_viewer_name(),
                bridge.get_viewer_index() + 1,
                bridge.get_viewer_count(),
                bridge.get_viewer_has_image(),
                bridge.get_viewer_text(),
                bridge.get_viewer_loading()
            );
            let _ = save(ui, dir, &format!("files-12-step-{step}"));
            match step {
                62 => bridge.invoke_step_viewer(1),
                65 => {
                    bridge.invoke_step_viewer(1);
                    bridge.invoke_step_viewer(1);
                }
                _ => {
                    bridge.invoke_close_viewer();
                    let current = bridge.get_rows().iter().find(|row| row.current);
                    println!("drive: list is at {:?}", current.map(|row| row.name));
                    let picture = dir.join("sunset.png");
                    let mut png = std::fs::read(&picture).unwrap();
                    png.push(0);
                    std::fs::write(&picture, png).unwrap();
                    crate::app::controller::drive_files_upload(vec![picture], false);
                }
            }
        }
        71 => {
            bridge.invoke_pick_filter("kind".into(), 2);
            bridge.invoke_pick_filter("date".into(), 1);
            bridge.invoke_set_grid(false);
            report("images from today");
        }
        72 => {
            let _ = save(ui, dir, "files-16-filters");
            bridge.invoke_set_grid(true);
            bridge.invoke_pick_filter("size".into(), 5);
            report("images from today over 1 GB");
        }
        73 => {
            bridge.invoke_clear_filters();
            report("filters cleared");
        }
        74 => {
            report("same name uploaded");
            bridge.invoke_commit_rename(row_id("sunset (2)"), "sunset.png".into());
            println!(
                "drive: toast {:?}",
                ui.global::<ShellBridge>().get_toast_text()
            );
            // A file where the folder should be makes the save fail.
            let saved = dir.join("saved");
            let _ = std::fs::remove_dir_all(&saved);
            let _ = std::fs::remove_file(&saved);
            std::fs::write(&saved, b"in the way").unwrap();
            let id = row_id("sunset.png");
            crate::app::controller::drive_files_save(&id, saved);
        }
        76 => {
            report("save failed");
            println!("drive: transfers {:?}", bridge.get_transfer_summary());
            let _ = save(ui, dir, "files-13-download-failed");
            std::fs::remove_file(dir.join("saved")).unwrap();
            bridge.invoke_retry_transfers();
        }
        78 => {
            println!(
                "drive: retried, transfers {:?} toast {:?} saved {}",
                bridge.get_transfer_summary(),
                ui.global::<ShellBridge>().get_toast_text(),
                dir.join("saved/sunset.png").is_file()
            );
            if std::env::var_os("SEALBOOK_DRIVE_OFFLINE").is_none() {
                return true;
            }
            println!("drive: stop the server now");
        }
        // A change to send is what finds the server gone.
        80 => bridge.invoke_commit_rename(row_id("sunset (2)"), "elsewhere.png".into()),
        90 => {
            let marked: Vec<_> = bridge
                .get_rows()
                .iter()
                .filter(|row| row.offline)
                .map(|row| row.name)
                .collect();
            println!(
                "drive: offline {} marked {marked:?}",
                ui.global::<ShellBridge>().get_banner_kind() == crate::BannerKind::Offline
            );
            bridge.invoke_toggle_info();
            bridge.invoke_open_row(row_id("sunset.png"));
        }
        93 => {
            println!(
                "drive: offline viewing {:?} {} of {} image {}",
                bridge.get_viewer_name(),
                bridge.get_viewer_index() + 1,
                bridge.get_viewer_count(),
                bridge.get_viewer_has_image()
            );
            bridge.invoke_close_viewer();
            bridge.invoke_open_row(row_id("elsewhere"));
            println!(
                "drive: offline toast {:?} viewer open {}",
                ui.global::<ShellBridge>().get_toast_text(),
                bridge.get_viewer_open()
            );
            bridge.invoke_press_row(row_id("sunset.png"), false, false);
            facts("offline");
            bridge.invoke_set_grid(false);
        }
        95 => {
            let _ = save(ui, dir, "files-14-offline-table");
            bridge.invoke_set_grid(true);
        }
        97 => {
            let _ = save(ui, dir, "files-15-offline-grid");
            return true;
        }
        _ => {}
    }
    false
}

fn bookmarks_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let bridge = ui.global::<crate::BookmarksBridge>();
    let report = |label: &str| {
        let rows: Vec<String> = bridge
            .get_rows()
            .iter()
            .map(|row| format!("{} <{}>", row.title, row.detail))
            .collect();
        let collections: Vec<String> = bridge
            .get_collections()
            .iter()
            .map(|entry| {
                let hidden = if entry.hidden { " hidden" } else { "" };
                let indent = "> ".repeat(entry.depth as usize);
                format!("{indent}{} ({}){hidden}", entry.name, entry.count)
            })
            .collect();
        let archived: Vec<String> = bridge
            .get_archived_collections()
            .iter()
            .map(|entry| entry.name.to_string())
            .collect();
        let trash: Vec<String> = bridge
            .get_trash()
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        println!(
            "drive: {label}: view {:?} title {:?} all {} cards {} picked {} trash {} {trash:?} rows {rows:?} collections {collections:?} archived {archived:?} notice {:?}",
            bridge.get_view_key(),
            bridge.get_title(),
            bridge.get_all_count(),
            bridge.get_cards().row_count(),
            bridge.get_selected_count(),
            bridge.get_trash_count(),
            bridge.get_notice()
        );
    };
    let collection_id = |name: &str| {
        bridge
            .get_collections()
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.id)
            .unwrap_or_default()
    };
    let row_id = |part: &str| {
        bridge
            .get_rows()
            .iter()
            .find(|row| row.title.contains(part))
            .map(|row| row.id)
            .unwrap_or_default()
    };
    let add_collection = |under: &str, name: &str| {
        bridge.invoke_start_add(under.into());
        bridge.invoke_commit_add(name.into());
    };
    let add_bookmark = |url: &str| {
        bridge.invoke_new_bookmark();
        let blank = bridge.get_detail();
        bridge.invoke_save_bookmark(crate::BookmarkForm {
            url: url.into(),
            ..blank
        });
    };
    // Chooses a collection's menu entry by its label.
    let choose = |name: &str, label: &str| {
        let id = collection_id(name);
        let labels: Vec<String> = bridge
            .invoke_collection_menu(id.clone())
            .iter()
            .map(|item| item.label.to_string())
            .collect();
        println!("drive: {name} menu {labels:?}");
        if let Some(index) = labels.iter().position(|each| each == label) {
            bridge.invoke_collection_menu_chosen(id, index as i32);
        }
    };
    let words = |tags: &[&str]| {
        slint::ModelRc::new(slint::VecModel::from(
            tags.iter()
                .map(|tag| slint::SharedString::from(*tag))
                .collect::<Vec<_>>(),
        ))
    };
    match step {
        0 => {
            ui.global::<ShellBridge>().set_route(Route::Bookmarks);
            report("start");
            add_collection("top", "Reading");
            add_bookmark("example.com/start");
        }
        2 => {
            report("added");
            add_collection(&collection_id("Reading"), "Papers");
            bridge.invoke_select_view(collection_id("Reading"));
            add_bookmark("https://www.rust-lang.org/learn");
        }
        4 => {
            report("reading");
            add_bookmark("javascript:alert(1)");
            println!("drive: bad address error {:?}", bridge.get_detail_error());
            bridge.invoke_close_detail();
            add_bookmark("https://docs.rs/serde");
        }
        6 => {
            report("two");
            bridge.invoke_open_detail(row_id("rust-lang"));
        }
        7 => {
            let form = bridge.get_detail();
            println!(
                "drive: detail: title {:?} url {:?} openable {}",
                form.title,
                form.url,
                bridge.get_detail_openable()
            );
            bridge.invoke_save_bookmark(crate::BookmarkForm {
                title: "The Rust book".into(),
                notes: "Start here".into(),
                tags: words(&["rust", "learning"]),
                ..form
            });
        }
        9 => {
            report("saved");
            let _ = save(ui, dir, "b1-detail");
            bridge.invoke_close_detail();
            bridge.invoke_pick_tag("rust".into());
        }
        10 => {
            report("tag rust");
            bridge.invoke_pick_tag("rust".into());
            bridge.invoke_select_view("all".into());
            bridge.invoke_set_search_scope(true);
            bridge.invoke_set_search("serde".into());
        }
        11 => {
            report("search serde everywhere");
            bridge.invoke_set_search("".into());
            bridge.invoke_pick_sort(3);
        }
        12 => {
            report("title a-z");
            bridge.invoke_pick_row(row_id("Rust"), false);
            bridge.invoke_pick_row(row_id("serde"), true);
            bridge.invoke_bulk_add_tag("later".into());
        }
        14 => {
            report("tagged later");
            let _ = save(ui, dir, "b2-bulk");
            bridge.invoke_bulk_remove_tag("LATER".into());
        }
        16 => {
            report("untagged");
            bridge.invoke_bulk_move_new("Shelf".into());
        }
        18 => {
            report("moved to a new collection");
            choose("Reading", "Change colour");
            ui.global::<DialogBridge>()
                .invoke_pick_colour("#f7768e".into());
        }
        20 => {
            let tone = bridge
                .get_collections()
                .iter()
                .find(|entry| entry.name == "Reading")
                .map(|entry| entry.tone);
            println!("drive: Reading tone {tone:?}");
            choose("Shelf", "Hide from overview");
        }
        22 => {
            report("shelf hidden");
            choose("Shelf", "Show in overview");
            bridge.invoke_select_view(collection_id("Reading"));
        }
        24 => {
            let drag = ui.global::<DragBridge>();
            report("reading open");
            drag.invoke_started(DragSource::Bookmarks, collection_id("Papers"), true);
            println!(
                "drive: Papers can drop top {} on itself {}",
                drag.invoke_can_drop(DragSource::Bookmarks, "top".into()),
                drag.invoke_can_drop(DragSource::Bookmarks, collection_id("Papers"))
            );
            drag.invoke_dropped(DragSource::Bookmarks, "top".into());
        }
        26 => {
            let drag = ui.global::<DragBridge>();
            report("papers at the top");
            bridge.invoke_select_view("all".into());
            drag.invoke_started(DragSource::Bookmarks, row_id("example.com"), false);
            drag.invoke_dropped(DragSource::Bookmarks, collection_id("Papers"));
        }
        28 => {
            report("dropped on papers");
            let _ = save(ui, dir, "b3-all");
            bridge.invoke_select_view(collection_id("Reading"));
            choose("Reading", "Archive collection");
        }
        30 => {
            report("archived");
            let id = bridge
                .get_archived_collections()
                .row_data(0)
                .map(|entry| entry.id)
                .unwrap_or_default();
            bridge.invoke_select_view(id.clone());
            println!(
                "drive: viewing archived: {}",
                bridge.get_collection_archived()
            );
            bridge.invoke_restore_collection(id);
        }
        32 => {
            report("restored");
            bridge.invoke_select_view("all".into());
            bridge.invoke_trash_bookmark(row_id("serde"));
            println!(
                "drive: asks {:?}",
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_confirm();
        }
        34 => {
            report("serde trashed");
            bridge.invoke_select_view("trash".into());
        }
        35 => {
            report("in the trash");
            let _ = save(ui, dir, "b4-trash");
            if let Some(item) = bridge.get_trash().row_data(0) {
                bridge.invoke_restore(item.id);
            }
        }
        37 => {
            report("restored from the trash");
            bridge.invoke_select_view("all".into());
            choose("Papers", "Delete collection");
            println!(
                "drive: asks {:?}",
                ui.global::<DialogBridge>().get_confirm_title()
            );
            ui.global::<DialogBridge>().invoke_confirm();
        }
        39 => {
            report("collection trashed");
            bridge.invoke_select_view("trash".into());
            bridge.invoke_ask_empty_trash();
            ui.global::<DialogBridge>().invoke_confirm();
        }
        41 => {
            report("trash emptied");
            return true;
        }
        _ => {}
    }
    false
}

/// Presses the open card's trash button and agrees to the prompt it raises.
fn trash_open_card(ui: &AppWindow) {
    ui.global::<ContactsBridge>().invoke_trash_contact();
    let shell = ui.global::<ShellBridge>();
    if shell.get_dialog() == DialogKind::TrashContact {
        shell.invoke_confirm_trash();
    }
}

fn parity_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let shell = ui.global::<ShellBridge>();
    let rows = || -> Vec<String> {
        contacts
            .get_contacts()
            .iter()
            .map(|row| format!("{} \"{}\" [{}]", row.name, row.nickname, row.book_name))
            .collect()
    };
    let id_of = |name: &str| -> String {
        contacts
            .get_contacts()
            .iter()
            .find(|row| row.name == name)
            .map(|row| row.id.to_string())
            .unwrap_or_default()
    };
    let menu = |id: &str| -> Vec<String> {
        contacts
            .invoke_row_menu(id.into())
            .iter()
            .map(|item| item.label.to_string())
            .collect()
    };
    let book = contacts
        .get_books()
        .row_data(0)
        .map(|book| book.id)
        .unwrap_or_default();
    match step {
        0 => {
            shell.invoke_set_contacts_detailed(false);
            create_card(
                &contacts,
                "Ada Parity",
                "ada@example.com",
                "Engineer",
                &book,
            );
        }
        1 => create_card(
            &contacts,
            "Grace Parity",
            "grace@example.com",
            "Admiral",
            &book,
        ),
        2 => {}
        3 => {
            println!(
                "drive: rows {:?} empty {:?}",
                rows(),
                contacts.get_empty_title()
            );
            contacts.invoke_select_contact(id_of("Ada Parity").into());
            contacts.invoke_begin_edit();
            contacts.invoke_edit_text("nickname".into(), "Countess".into());
            contacts.invoke_add_entry("address".into(), "1 Analytical Row".into(), "".into());
            // Leaving with a draft open asks first.
            contacts.invoke_select_contact(id_of("Grace Parity").into());
            println!(
                "drive: leaving while editing: dialog {:?} still editing {}",
                shell.get_dialog(),
                contacts.get_editing()
            );
            let _ = save(ui, dir, "p1-discard-prompt");
            shell.invoke_close_dialog();
            println!(
                "drive: kept: editing {} detail {:?}",
                contacts.get_editing(),
                contacts.get_detail().name
            );
            contacts.invoke_save_edit();
        }
        4 => {}
        5 => {
            println!("drive: after save rows {:?}", rows());
            contacts.invoke_begin_edit();
            contacts.invoke_edit_text("notes".into(), "Typed, then dropped".into());
            contacts.invoke_select_contact(id_of("Grace Parity").into());
            shell.invoke_discard_edit();
            println!(
                "drive: discarded: dialog {:?} editing {} detail {:?}",
                shell.get_dialog(),
                contacts.get_editing(),
                contacts.get_detail().name
            );
            let ada = id_of("Ada Parity");
            println!("drive: row menu {:?}", menu(&ada));
            contacts.invoke_row_chosen(ada.into(), 1);
        }
        6 => {}
        7 => {
            println!(
                "drive: archived from menu: rows {:?} archived {}",
                rows(),
                contacts.get_archived_contacts_count()
            );
            contacts.invoke_select_archived_contacts();
            let ada = id_of("Ada Parity");
            println!("drive: archive row menu {:?}", menu(&ada));
            contacts.invoke_row_chosen(ada.into(), 1);
        }
        8 => {}
        9 => {
            println!(
                "drive: archive after restore: rows {:?} empty {:?} action {:?}",
                rows(),
                contacts.get_empty_title(),
                contacts.get_empty_action_label()
            );
            let _ = save(ui, dir, "p2-archive-empty");
            contacts.invoke_run_empty_action(contacts.get_empty_action());
            contacts.invoke_check_all();
            println!("drive: ctrl+a ticks {}", contacts.get_checked_count());
            let ada = id_of("Ada Parity");
            println!("drive: menu on a ticked row {:?}", menu(&ada));
            let _ = save(ui, dir, "p3-all-ticked");
            contacts.invoke_toggle_check(ada.clone().into(), false);
            let _ = save(ui, dir, "p3-some-ticked");
            contacts.invoke_check_all();
            contacts.invoke_bulk_move_new("Parity Book".into());
        }
        10 | 11 => {}
        12 => {
            println!(
                "drive: moved to a new book: rows {:?} ticks {}",
                rows(),
                contacts.get_checked_count()
            );
            contacts.invoke_search_edited("zzz".into());
            println!(
                "drive: search empty {:?} action {:?}",
                contacts.get_empty_title(),
                contacts.get_empty_action_label()
            );
            contacts.invoke_run_empty_action(contacts.get_empty_action());
            println!(
                "drive: cleared search: rows {}",
                contacts.get_contacts().row_count()
            );
            let grace = id_of("Grace Parity");
            contacts.invoke_row_chosen(grace.into(), 2);
            println!(
                "drive: delete from menu asks: dialog {:?}",
                shell.get_dialog()
            );
            let _ = save(ui, dir, "p5-trash-prompt");
            shell.invoke_confirm_trash();
        }
        13 | 14 => {}
        15 => {
            println!("drive: after trash rows {:?}", rows());
            contacts.invoke_select_contact(id_of("Ada Parity").into());
            let _ = save(ui, dir, "p6-basic-detail");
            shell.invoke_set_contacts_detailed(true);
        }
        16 | 17 => {}
        18 => {
            println!("drive: detailed {}", contacts.get_detailed());
            contacts.invoke_begin_edit();
            contacts.invoke_add_entry("work".into(), "Old Mill".into(), "Clerk".into());
            let index = contacts.get_work().row_count() as i32 - 1;
            contacts.invoke_edit_entry("work".into(), index, "start".into(), "2010-04".into());
            contacts.invoke_edit_entry("work".into(), index, "end".into(), "2014".into());
            contacts.invoke_edit_entry("work".into(), 0, "start".into(), "2019".into());
            contacts.invoke_toggle_current("work".into(), 0);
            contacts.invoke_edit_entry("address".into(), 0, "start".into(), "2021-06".into());
            let _ = save(ui, dir, "p7-detailed-form");
            contacts.invoke_save_edit();
        }
        19 | 20 => {}
        21 => {
            let work: Vec<String> = contacts
                .get_work()
                .iter()
                .map(|row| format!("{} ({})", row.organisation, row.period))
                .collect();
            let addresses: Vec<String> = contacts
                .get_addresses()
                .iter()
                .map(|row| format!("{} ({})", row.street1, row.period))
                .collect();
            println!("drive: detailed read: work {work:?} addresses {addresses:?}");
            let _ = save(ui, dir, "p8-detailed-read");
            shell.invoke_set_contacts_detailed(false);
        }
        22 | 23 => {}
        24 => {
            let work: Vec<String> = contacts
                .get_work()
                .iter()
                .map(|row| row.organisation.to_string())
                .collect();
            println!(
                "drive: basic again: detailed {} work {work:?}",
                contacts.get_detailed()
            );
            let parity = contacts
                .get_books()
                .iter()
                .find(|book| book.name == "Parity Book")
                .map(|book| book.id)
                .unwrap_or_default();
            contacts.invoke_edit_book(parity.clone());
            println!(
                "drive: editor colour {:?}",
                contacts.get_book_editor_color()
            );
            contacts.set_book_editor_color("#c95a6e".into());
            let _ = save(ui, dir, "p9-book-colour");
            contacts.invoke_save_book(parity, "Parity Book".into(), "#c95a6e".into());
        }
        25 | 26 => {}
        27 => {
            let tones: Vec<String> = contacts
                .get_books()
                .iter()
                .map(|book| format!("{} {:?}", book.name, book.tone))
                .collect();
            println!("drive: book tones {tones:?}");
            contacts.invoke_go_home();
            let ada = id_of("Ada Parity");
            contacts.invoke_select_contact(ada.into());
            let picture = dir.join("sunset.png");
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_fn(900, 600, |x, y| {
                image::Rgba([(x / 4) as u8, (y / 3) as u8, 160, 255])
            })
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
            std::fs::write(&picture, png.get_ref()).unwrap();
            let text = dir.join("notes.txt");
            std::fs::write(&text, "met at the engine works").unwrap();
            crate::app::controller::drive_upload(vec![picture, text]);
        }
        28..=33 => {}
        34 => {
            let files: Vec<String> = contacts
                .get_attachments()
                .iter()
                .map(|file| {
                    format!(
                        "{} image {} thumb {}",
                        file.name, file.is_image, file.has_thumb
                    )
                })
                .collect();
            println!(
                "drive: attachments {files:?} busy {} error {:?} readonly {}",
                contacts.get_attachments_busy(),
                contacts.get_attachments_error(),
                contacts.get_attachments_readonly()
            );
            let _ = save(ui, dir, "p10-attachments");
            contacts.invoke_open_attachment(0);
        }
        35 | 36 => {}
        37 => {
            println!(
                "drive: viewer open {} name {:?} loading {} image {} failed {}",
                contacts.get_viewer_open(),
                contacts.get_viewer_name(),
                contacts.get_viewer_loading(),
                contacts.get_viewer_has_image(),
                contacts.get_viewer_failed()
            );
            let _ = save(ui, dir, "p11-viewer");
            contacts.invoke_viewer_step(1);
        }
        38 | 39 => {
            println!(
                "drive: stepped: name {:?} loading {} image {}",
                contacts.get_viewer_name(),
                contacts.get_viewer_loading(),
                contacts.get_viewer_has_image()
            );
            if step == 39 {
                contacts.invoke_delete_attachment();
                println!("drive: delete asks: dialog {:?}", shell.get_dialog());
                shell.invoke_confirm_delete_attachment();
            }
        }
        40..=42 => {}
        43 => {
            let files: Vec<String> = contacts
                .get_attachments()
                .iter()
                .map(|file| file.name.to_string())
                .collect();
            println!(
                "drive: after delete: attachments {files:?} dialog {:?} viewer {} on {:?}",
                shell.get_dialog(),
                contacts.get_viewer_open(),
                contacts.get_viewer_name()
            );
            contacts.invoke_close_viewer();
            return true;
        }
        _ => return true,
    }
    false
}

fn network_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let contacts = ui.global::<ContactsBridge>();
    let shell = ui.global::<ShellBridge>();
    let book = contacts
        .get_books()
        .row_data(0)
        .map(|book| book.id)
        .unwrap_or_default();
    let names = [
        "Hub Net",
        "Kim Net",
        "Lee Net",
        "Max Net",
        "Pat Net",
        "Quinn Net",
        "Solo Net",
    ];
    // (from, kind, to): Hub links three people, Lee in two kinds; Pat and Quinn are a cluster of their own.
    let links = [
        ("Hub Net", "family", "Kim Net"),
        ("Hub Net", "friends", "Lee Net"),
        ("Hub Net", "colleagues", "Lee Net"),
        ("Hub Net", "colleagues", "Max Net"),
        ("Pat Net", "family", "Quinn Net"),
    ];
    let node = |name: &str| {
        contacts
            .get_network_nodes()
            .iter()
            .find(|node| node.name == name)
    };
    let report = |label: &str| {
        let lines: Vec<usize> = contacts
            .get_network_paths()
            .iter()
            .map(|path| path.commands.matches('M').count())
            .collect();
        let legend: Vec<String> = contacts
            .get_network_legend()
            .iter()
            .map(|entry| entry.label.to_string())
            .collect();
        let named: Vec<String> = contacts
            .get_network_nodes()
            .iter()
            .filter(|node| node.named)
            .map(|node| node.name.to_string())
            .collect();
        println!(
            "drive: {label}: shown {} nodes {} path pieces {lines:?} legend {legend:?} named {named:?} empty {:?}",
            contacts.get_network_shown(),
            contacts.get_network_nodes().row_count(),
            contacts.get_network_empty(),
        );
    };
    let made = names.len();
    match step {
        0 => {
            shell.invoke_set_contacts_detailed(true);
            create_card(&contacts, names[0], "", "", &book);
        }
        step if step < made => create_card(&contacts, names[step], "", "", &book),
        step if step < made + links.len() * 2 => {
            let at = step - made;
            if at % 2 == 1 {
                return false;
            }
            let (from, kind, to) = links[at / 2];
            select_named(ui, from);
            contacts.invoke_open_link(kind.into());
            contacts.invoke_link_search(to.into());
            match contacts.get_picker_rows().row_data(0) {
                Some(row) => contacts.invoke_link_to(row.id),
                None => println!("drive: no one to link {from} to {to}"),
            }
        }
        step if step == made + links.len() * 2 => {
            contacts.invoke_close_detail();
        }
        step if step == made + links.len() * 2 + 3 => {
            report("map");
            let _ = save(ui, dir, "n1-map");
            if let Some(hub) = node("Hub Net") {
                contacts.invoke_network_hover(hub.id, true);
            }
        }
        step if step == made + links.len() * 2 + 4 => {
            let dimmed: Vec<String> = contacts
                .get_network_nodes()
                .iter()
                .filter(|node| node.dim)
                .map(|node| node.name.to_string())
                .collect();
            report("hover hub");
            println!("drive: dimmed {dimmed:?}");
            let _ = save(ui, dir, "n2-hover");
            if let Some(hub) = node("Hub Net") {
                contacts.invoke_network_hover(hub.id.clone(), false);
                println!("drive: hub before drag at {:.0},{:.0}", hub.x, hub.y);
                contacts.invoke_network_node_down(hub.id, hub.x, hub.y);
                contacts.invoke_network_move(hub.x + 60.0, hub.y + 20.0);
                contacts.invoke_network_move(hub.x + 120.0, hub.y + 40.0);
            }
        }
        step if step == made + links.len() * 2 + 8 => {
            if let Some(hub) = node("Hub Net") {
                println!("drive: hub held at {:.0},{:.0}", hub.x, hub.y);
            }
            contacts.invoke_network_up();
        }
        step if step == made + links.len() * 2 + 14 => {
            let _ = save(ui, dir, "n3-dragged");
            contacts.invoke_network_zoom(1.3);
            println!(
                "drive: zoomed: can reset {} zoom in {}",
                contacts.get_network_can_reset(),
                contacts.get_network_can_zoom_in()
            );
            contacts.invoke_network_reset();
            println!(
                "drive: reset: can reset {}",
                contacts.get_network_can_reset()
            );
            contacts.invoke_network_every_contact(true);
        }
        step if step == made + links.len() * 2 + 18 => {
            report("every contact");
            let _ = save(ui, dir, "n4-every");
            if let Some(kim) = node("Kim Net") {
                contacts.invoke_network_node_down(kim.id, kim.x, kim.y);
                contacts.invoke_network_up();
            }
        }
        step if step == made + links.len() * 2 + 19 => {
            println!(
                "drive: clicked an avatar: detail {:?} map shown {}",
                contacts.get_detail().name,
                contacts.get_network_shown()
            );
            shell.invoke_set_contacts_detailed(false);
        }
        step if step == made + links.len() * 2 + 21 => {
            contacts.invoke_close_detail();
            println!(
                "drive: basic mode: map shown {}",
                contacts.get_network_shown()
            );
            return true;
        }
        _ => {}
    }
    false
}

/// Types into whatever has focus, as a keyboard would.
fn type_text(ui: &AppWindow, text: &str) {
    use slint::platform::WindowEvent;
    for c in text.chars() {
        let text: slint::SharedString = c.to_string().into();
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// A local day and `HH:MM`, `minutes` from now.
fn minutes_ahead(minutes: i64) -> (String, String) {
    let at = jiff::ZonedDateTime::now()
        .checked_add(jiff::Span::new().minutes(minutes))
        .unwrap_or_else(|_| jiff::ZonedDateTime::now());
    (
        at.date().to_string(),
        format!("{:02}:{:02}", at.hour(), at.minute()),
    )
}

fn calendar_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    let calendar = ui.global::<CalendarBridge>();
    let today = jiff::ZonedDateTime::now().date();
    let key = |offset: i64| {
        today
            .checked_add(jiff::Span::new().days(offset))
            .unwrap_or(today)
            .to_string()
    };
    let cell = |day: &str| calendar.get_month().iter().find(|c| c.key == day);
    let titles = |day: &str| -> Vec<String> {
        cell(day)
            .map(|c| {
                c.rows
                    .iter()
                    .filter(|r| !r.id.is_empty())
                    .map(|r| format!("{} {}", r.time, r.title).trim().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let report = |label: &str| {
        let list = |m: slint::ModelRc<crate::CalendarItem>| -> Vec<String> {
            m.iter()
                .map(|c| {
                    format!(
                        "{}{} ({})",
                        if c.shown { "" } else { "hidden " },
                        c.name,
                        c.count
                    )
                })
                .collect()
        };
        println!(
            "drive: {label}: today {:?} tomorrow {:?} calendars {:?} archived {:?} error {:?} notice {:?}",
            titles(&key(0)),
            titles(&key(1)),
            list(calendar.get_calendars()),
            list(calendar.get_archived()),
            calendar.get_form_error(),
            calendar.get_data_notice()
        );
    };
    let work = || {
        calendar
            .get_calendars()
            .iter()
            .chain(calendar.get_archived().iter())
            .find(|c| c.name == "Work")
            .map(|c| c.id)
            .unwrap_or_default()
    };
    let chip_id = |day: &str, title: &str| {
        cell(day)
            .and_then(|c| c.rows.iter().find(|r| r.title == title).map(|r| r.id))
            .unwrap_or_default()
    };
    let pick_calendar = |name: &str| {
        if let Some(index) = calendar
            .get_calendar_choices()
            .iter()
            .position(|c| c.label == name)
        {
            calendar.invoke_choose("calendar".into(), index as i32);
        }
    };
    // A new event starting `minutes` from now that reminds at its start.
    let reminding = |title: &str, minutes: i64| {
        let (day, time) = minutes_ahead(minutes);
        calendar.invoke_new_event(day.as_str().into(), -1);
        calendar.invoke_edit_field("title".into(), title.into());
        calendar.invoke_edit_field("start-time".into(), time.as_str().into());
        // "At time of event" is the last preset.
        let last = calendar.get_alert_choices().row_count() as i32 - 1;
        calendar.invoke_add_alert(last);
        println!(
            "drive: {title} at {day} {time}, reminders {:?}",
            calendar.get_alerts().iter().collect::<Vec<_>>()
        );
        calendar.invoke_save_event();
    };

    match step {
        0 => {
            ui.global::<ShellBridge>().set_route(Route::Calendar);
        }
        3 => {
            report("start");
            calendar.invoke_save_calendar("".into(), "Work".into(), "".into(), false);
        }
        // The title is typed with real key events, into the field that has focus.
        6 => calendar.invoke_new_event(key(0).as_str().into(), 9),
        8 => {
            type_text(ui, "Planning");
            pick_calendar("Work");
        }
        9 => {
            let _ = save(ui, dir, "c1-dialog");
            type_text(ui, " day");
        }
        10 => calendar.invoke_save_event(),
        14 => {
            report("typed event");
            calendar.invoke_new_event(key(0).as_str().into(), 11);
            calendar.invoke_edit_field("title".into(), "Standup".into());
            calendar.invoke_choose("repeat".into(), 1);
            pick_calendar("Work");
            calendar.invoke_save_event();
        }
        18 => {
            calendar.invoke_new_event(key(0).as_str().into(), -1);
            calendar.invoke_edit_field("title".into(), "Offsite".into());
            calendar.invoke_set_all_day(true);
            calendar.invoke_edit_field("end-date".into(), key(2).as_str().into());
            calendar.invoke_save_event();
        }
        22 => {
            report("three events");
            let _ = save(ui, dir, "c2-month");
            // Tomorrow's occurrence: saving it must change the whole series.
            calendar.invoke_open_event(chip_id(&key(1), "Standup"));
            calendar.invoke_edit_field("title".into(), "Daily standup".into());
            calendar.invoke_save_event();
        }
        26 => {
            report("series edited");
            calendar.invoke_toggle_calendar(work());
        }
        30 => {
            report("work hidden");
            calendar.invoke_show_all();
        }
        34 => {
            report("shown again");
            calendar.invoke_toggle_calendar_archive(work());
        }
        38 => {
            report("work archived");
            calendar.invoke_toggle_calendar_archive(work());
        }
        42 => {
            report("restored");
            calendar.invoke_open_event(chip_id(&key(0), "Planning day"));
            calendar.invoke_delete_event();
        }
        46 => {
            report("planning deleted");
            calendar.invoke_select_mode(1);
        }
        48 => {
            let _ = save(ui, dir, "c3-week");
            calendar.invoke_select_mode(0);
        }
        50 => {
            let _ = save(ui, dir, "c4-day");
            calendar.invoke_select_mode(3);
        }
        52 => {
            let _ = save(ui, dir, "c5-year");
            calendar.invoke_select_mode(2);
            calendar.invoke_search("standup".into());
        }
        54 => {
            println!(
                "drive: search results {:?}",
                calendar
                    .get_search_results()
                    .iter()
                    .map(|r| format!("{} {}", r.title, r.time))
                    .collect::<Vec<_>>()
            );
            calendar.invoke_search("".into());
            calendar.invoke_open_data();
            calendar.invoke_select_data_tab(1);
            super::controller::drive_calendar_import(
                "calendar.ics",
                include_bytes!(
                    "../../../sealbook/crates/sealbook-protocol/fixtures/imports/calendar.ics"
                ),
            );
            println!("drive: import {}", calendar.get_import_summary());
            let new = calendar.get_import_target_choices().row_count() as i32 - 1;
            calendar.invoke_choose_import_target(new);
            calendar.invoke_name_import_calendar("Imported".into());
            let _ = save(ui, dir, "c6-import");
            calendar.invoke_run_import();
        }
        59 => {
            report("imported");
            calendar.invoke_select_data_tab(0);
            calendar.invoke_bulk_text("text".into(), "Daily ".into());
            calendar.invoke_bulk_choose("title".into(), 1);
            println!("drive: bulk {}", calendar.get_bulk_summary());
            calendar.invoke_bulk_apply();
        }
        64 => {
            report("bulk stripped");
            calendar.invoke_select_data_tab(2);
            calendar.invoke_ask_export();
            ui.global::<SettingsBridge>()
                .invoke_confirm("not the password".into());
        }
        72 => {
            let settings = ui.global::<SettingsBridge>();
            println!(
                "drive: wrong export password: {:?}",
                settings.get_modal_error()
            );
            let _ = save(ui, dir, "c6b-export-prompt");
            settings.invoke_close_modal();
            let (text, name) = super::controller::drive_calendar_export();
            println!(
                "drive: export {name}: {} events",
                text.matches("BEGIN:VEVENT").count()
            );
            calendar.invoke_close_data();
        }
        74 => reminding("Reminder unlocked", 2),
        78 => reminding("Reminder locked", 4),
        // Steps are 400 ms apart: lock after the first reminder, before the second.
        400 => {
            println!("drive: locking");
            ui.global::<ShellBridge>().invoke_lock();
        }
        // Past the second reminder.
        660 => {
            let _ = save(ui, dir, "c7-locked");
            return true;
        }
        _ => {}
    }
    false
}

fn overview_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    use crate::{NotesBridge, OverviewBridge, SearchBridge};

    let overview = ui.global::<OverviewBridge>();
    let shell = ui.global::<ShellBridge>();
    let contacts = ui.global::<ContactsBridge>();
    let calendar = ui.global::<CalendarBridge>();
    let tasks = ui.global::<TasksBridge>();
    let notes = ui.global::<NotesBridge>();
    let today = jiff::ZonedDateTime::now().date();
    let day = |offset: i64| {
        today
            .checked_add(jiff::Span::new().days(offset))
            .unwrap_or(today)
    };
    let report = |label: &str| {
        let scopes: Vec<String> = overview
            .get_scopes()
            .iter()
            .map(|scope| format!("{} {}", scope.label, scope.count))
            .collect();
        let events: Vec<String> = overview
            .get_days()
            .iter()
            .flat_map(|group| {
                group
                    .rows
                    .iter()
                    .map(move |row| format!("{}: {} {}", group.heading, row.time, row.title))
                    .collect::<Vec<_>>()
            })
            .collect();
        let due: Vec<String> = overview
            .get_task_groups()
            .iter()
            .flat_map(|group| {
                group
                    .rows
                    .iter()
                    .map(move |row| format!("{}: {} {}", group.label, row.title, row.due))
                    .collect::<Vec<_>>()
            })
            .collect();
        let dates: Vec<String> = overview
            .get_dates()
            .iter()
            .map(|date| format!("{} {} {}", date.name, date.detail, date.when))
            .collect();
        let recent: Vec<String> = overview
            .get_recent()
            .iter()
            .map(|row| format!("{:?} {} [{}]", row.kind, row.title, row.detail))
            .collect();
        println!(
            "drive: {label}: {:?} / {:?} / {:?} {:?}\n  scopes {scopes:?}\n  events {events:?}\n  due {due:?}\n  dates {dates:?}\n  recent {recent:?}",
            overview.get_greeting(),
            overview.get_date_line(),
            overview.get_summary(),
            overview.get_summary_warn(),
        );
    };
    let task_id = |title: &str| drive_task_row(&tasks, title);
    // Opens a listed task, gives it a due date and saves.
    let set_due = |title: &str, offset: i64| {
        tasks.invoke_open_task(task_id(title));
        tasks.invoke_edit_task();
        let mut form = tasks.get_form();
        form.date = day(offset).to_string().into();
        tasks.set_form(form);
        tasks.invoke_save_form();
    };
    let overview_task = |title: &str| {
        overview
            .get_task_groups()
            .iter()
            .flat_map(|group| group.rows.iter().collect::<Vec<_>>())
            .find(|row| row.title == title)
            .map(|row| row.id)
            .unwrap_or_default()
    };
    let back = || shell.set_route(Route::Overview);

    // Vault writes can take a few ticks to come back, so each step waits four.
    if !step.is_multiple_of(4) {
        return false;
    }
    match step / 4 {
        0 => {
            println!(
                "drive: landed on the overview: {}",
                shell.get_route() == Route::Overview
            );
            report("empty");
            let _ = save(ui, dir, "o1-empty");
            tasks.invoke_select_view("all".into());
            drive_new_task(&tasks, "Water the plants");
            let bookmarks = ui.global::<crate::BookmarksBridge>();
            bookmarks.invoke_new_bookmark();
            bookmarks.invoke_save_bookmark(crate::BookmarkForm {
                url: "example.com/start".into(),
                ..bookmarks.get_detail()
            });
            let birthday = day(3);
            contacts.invoke_new_contact();
            contacts.invoke_edit_text("name".into(), "Ada Lovelace".into());
            contacts.invoke_add_entry(
                "date".into(),
                "birthday".into(),
                format!("1815-{:02}-{:02}", birthday.month(), birthday.day()).into(),
            );
            contacts.invoke_save_edit();
            calendar.invoke_new_event(day(1).to_string().into(), 12);
            calendar.invoke_edit_field("title".into(), "Lunch with Ada".into());
            calendar.invoke_save_event();
            notes.invoke_new_note();
        }
        1 => {
            let id = notes.get_open_id();
            notes.invoke_title_edited(id, "Engine notes".into());
            notes.invoke_commit_title();
            shell.set_route(Route::Tasks);
            drive_new_task(&tasks, "File taxes");
        }
        2 => set_due("Water the plants", 0),
        3 => set_due("File taxes", -2),
        4 => {
            tasks.invoke_close_detail();
            contacts.invoke_close_detail();
            back();
        }
        5 => {
            report("filled");
            let _ = save(ui, dir, "o2-filled");
            // Real pointer presses from here, at the default window size. First the bar itself.
            click_at(ui, 765.0, 210.0);
        }
        6 => {
            let search = ui.global::<SearchBridge>();
            let bar = |label: &str| {
                println!(
                    "drive: {label}: {:?} in the bar {} palette {} rows {}",
                    search.get_query(),
                    search.get_in_bar(),
                    search.get_open(),
                    search.get_rows().row_count()
                );
            };
            type_keys(ui, "taxes");
            let _ = save(ui, dir, "o2-search");
            bar("typed after a click on the bar");
            click_at(ui, 683.0, 272.0);
            let _ = save(ui, dir, "o2-search-notes");
            bar("only notes");
            click_at(ui, 837.0, 272.0);
            let _ = save(ui, dir, "o2-search-tasks");
            bar("only tasks");
            type_keys(ui, "z");
            bar("typed after picking a scope");
            press_key(ui, &[], slint::platform::Key::Escape);
            let _ = save(ui, dir, "o2-search-escaped");
            bar("escape");
            click_at(ui, 765.0, 210.0);
            type_keys(ui, "taxes");
            let _ = save(ui, dir, "o2-search-again");
            bar("typed again");
            click_at(ui, 180.0, 300.0);
            let _ = save(ui, dir, "o2-search-away");
            bar("a press on the page");
            click_at(ui, 765.0, 210.0);
            type_keys(ui, "taxes");
            let _ = save(ui, dir, "o2-search-row");
            click_at(ui, 600.0, 356.0);
            println!(
                "drive: result click: on Tasks {} detail {:?} still searching {}",
                shell.get_route() == Route::Tasks,
                tasks.get_detail().title,
                search.get_in_bar()
            );
            tasks.invoke_close_detail();
            back();
        }
        7 => overview.invoke_open_task(overview_task("File taxes")),
        8 => {
            println!(
                "drive: task row: on Tasks {} detail {:?}",
                shell.get_route() == Route::Tasks,
                tasks.get_detail().title
            );
            let _ = save(ui, dir, "o3-task");
            tasks.invoke_close_detail();
            back();
        }
        9 => {
            let id = overview.get_dates().row_data(0).map(|date| date.contact_id);
            overview.invoke_open_contact(id.unwrap_or_default());
        }
        10 => {
            println!(
                "drive: date row: on Contacts {} detail {:?}",
                shell.get_route() == Route::Contacts,
                contacts.get_detail().name
            );
            let _ = save(ui, dir, "o4-contact");
            back();
        }
        11 => {
            let row = overview
                .get_days()
                .iter()
                .flat_map(|group| group.rows.iter().collect::<Vec<_>>())
                .next();
            if let Some(row) = row {
                overview.invoke_open_event(row.id, row.day);
            }
        }
        12 => {
            println!(
                "drive: event row: on Calendar {} dialog open {} editing {}",
                shell.get_route() == Route::Calendar,
                calendar.get_dialog_open(),
                calendar.get_dialog_editing()
            );
            let _ = save(ui, dir, "o5-event");
            calendar.invoke_close_dialog();
            back();
        }
        13 => {
            let id = overview
                .get_recent()
                .iter()
                .find(|row| row.kind == crate::SearchKind::Note)
                .map(|note| note.id);
            overview.invoke_open_note(id.unwrap_or_default());
        }
        14 => {
            println!(
                "drive: note row: on Notes {} a note is open {}",
                shell.get_route() == Route::Notes,
                !notes.get_open_id().is_empty()
            );
            let _ = save(ui, dir, "o6-note");
            back();
        }
        15 => {
            // The lower cards are below the fold.
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(700.0, 500.0),
                    delta_x: 0.0,
                    delta_y: -900.0,
                });
        }
        16 => {
            let _ = save(ui, dir, "o7-scrolled");
            ui.global::<SettingsBridge>()
                .invoke_set_feature("tasks".into(), false);
        }
        18 => {
            report("tasks off");
            let _ = save(ui, dir, "o8-tasks-off");
            shell.set_route(Route::Contacts);
            shell.invoke_lock();
        }
        19 => {
            println!(
                "drive: after lock the next screen is the overview: {}",
                shell.get_route() == Route::Overview
            );
            return true;
        }
        _ => {}
    }
    false
}

fn search_step(ui: &AppWindow, dir: &std::path::Path, step: usize) -> bool {
    use crate::{BookmarksBridge, NotesBridge, SearchBridge};
    use slint::platform::Key;

    let shell = ui.global::<ShellBridge>();
    let search = ui.global::<SearchBridge>();
    let contacts = ui.global::<ContactsBridge>();
    let calendar = ui.global::<CalendarBridge>();
    let tasks = ui.global::<TasksBridge>();
    let notes = ui.global::<NotesBridge>();
    let bookmarks = ui.global::<BookmarksBridge>();
    let today = jiff::ZonedDateTime::now().date().to_string();
    let listed = || -> Vec<String> {
        search
            .get_rows()
            .iter()
            .map(|row| format!("{:?} {} [{}]", row.kind, row.title, row.detail))
            .collect()
    };
    // Opens the palette, from a screen with no search bar of its own, and types into it.
    let find = |text: &str| {
        shell.set_route(Route::Settings);
        search.invoke_show();
        type_keys(ui, text);
    };

    // Vault writes, and the palette taking focus, can take a few ticks.
    if !step.is_multiple_of(2) {
        return false;
    }
    match step / 2 {
        0 => {
            contacts.invoke_new_contact();
            contacts.invoke_edit_text("name".into(), "Quartz Contact".into());
            contacts.invoke_save_edit();
        }
        2 => {
            calendar.invoke_new_event(today.as_str().into(), 12);
            calendar.invoke_edit_field("title".into(), "Quartz meeting".into());
            calendar.invoke_save_event();
        }
        4 => notes.invoke_new_note(),
        6 => {
            let id = notes.get_open_id();
            notes.invoke_title_edited(id, "Quartz note".into());
            notes.invoke_commit_title();
        }
        8 => {
            bookmarks.invoke_new_bookmark();
            bookmarks.invoke_save_bookmark(crate::BookmarkForm {
                url: "example.com/quartz".into(),
                title: "Quartz page".into(),
                ..bookmarks.get_detail()
            });
        }
        10 => {
            shell.set_route(Route::Tasks);
            tasks.invoke_select_view("all".into());
            drive_new_task(&tasks, "Quartz errand");
        }
        12 => {
            tasks.invoke_close_detail();
            bookmarks.invoke_close_detail();
            contacts.invoke_close_detail();
            // Search has to clear this to show the card it opens.
            ui.set_search_text("nobody".into());
            contacts.invoke_search_edited("nobody".into());
        }
        // The field takes focus a moment after the palette appears.
        14 => {
            shell.set_route(Route::Settings);
            search.invoke_show();
        }
        15 => {}
        16 => type_keys(ui, "quartz"),
        17 => {
            println!(
                "drive: typed {:?}, cursor {}: {:?}",
                search.get_query(),
                search.get_cursor(),
                listed()
            );
            let _ = save(ui, dir, "s1-results");
            press_key(ui, &[], Key::UpArrow);
            println!("drive: up from the top: cursor {}", search.get_cursor());
            press_key(ui, &[], Key::DownArrow);
            println!("drive: down wraps: cursor {}", search.get_cursor());
            press_key(ui, &[], Key::Escape);
        }
        18 => {
            println!(
                "drive: escape closed it: {} rows left {}",
                !search.get_open(),
                search.get_rows().row_count()
            );
            search.invoke_show();
        }
        20 => type_keys(ui, "quartz"),
        // Enter opens the first result, the contact.
        21 => press_key(ui, &[], Key::Return),
        22 => {
            println!(
                "drive: contact: closed {} on Contacts {} detail {:?} list search {:?}",
                !search.get_open(),
                shell.get_route() == Route::Contacts,
                contacts.get_detail().name,
                ui.get_search_text()
            );
            let _ = save(ui, dir, "s2-contact");
            find("");
        }
        24 => type_keys(ui, "quartz meeting"),
        25 => press_key(ui, &[], Key::Return),
        26 => {
            println!(
                "drive: event: on Calendar {} dialog open {} editing {}",
                shell.get_route() == Route::Calendar,
                calendar.get_dialog_open(),
                calendar.get_dialog_editing()
            );
            let _ = save(ui, dir, "s3-event");
            search.invoke_show();
            println!("drive: refused over a dialog: {}", !search.get_open());
            calendar.invoke_close_dialog();
        }
        28 => find(""),
        30 => type_keys(ui, "quartz note"),
        31 => press_key(ui, &[], Key::Return),
        32 => {
            println!(
                "drive: note: on Notes {} title {:?}",
                shell.get_route() == Route::Notes,
                notes.get_note_title()
            );
            let _ = save(ui, dir, "s4-note");
            find("");
        }
        34 => type_keys(ui, "quartz page"),
        35 => press_key(ui, &[], Key::Return),
        36 => {
            println!(
                "drive: bookmark: on Bookmarks {} detail {:?}",
                shell.get_route() == Route::Bookmarks,
                bookmarks.get_detail().title
            );
            let _ = save(ui, dir, "s5-bookmark");
            find("");
        }
        38 => type_keys(ui, "quartz errand"),
        39 => press_key(ui, &[], Key::Return),
        40 => {
            println!(
                "drive: task: on Tasks {} detail {:?}",
                shell.get_route() == Route::Tasks,
                tasks.get_detail().title
            );
            let _ = save(ui, dir, "s6-task");
            // A contact draft is open when search picks a contact.
            shell.set_route(Route::Contacts);
            contacts.invoke_new_contact();
            contacts.invoke_edit_text("name".into(), "Unsaved draft".into());
            search.invoke_show();
        }
        42 => type_keys(ui, "quartz contact"),
        43 => press_key(ui, &[], Key::Return),
        44 => {
            println!(
                "drive: over a draft: asks to discard {}",
                shell.get_dialog() == DialogKind::DiscardEdit
            );
            shell.invoke_discard_edit();
        }
        46 => {
            println!(
                "drive: after discard: detail {:?}",
                contacts.get_detail().name
            );
            find("");
        }
        48 => type_keys(ui, "quartz"),
        49 => {
            // A change arriving while the palette is open is searched too.
            // On the last row, which the new task pushes down.
            press_key(ui, &[], Key::UpArrow);
            drive_new_task(&tasks, "Quartz later");
        }
        52 => {
            let at = usize::try_from(search.get_cursor()).unwrap_or(0);
            println!(
                "drive: after a write: highlight on {:?} of {:?}",
                listed().get(at),
                listed()
            );
            shell.invoke_lock();
        }
        54 => {
            println!(
                "drive: after lock: open {} query {:?} rows {}",
                search.get_open(),
                search.get_query(),
                search.get_rows().row_count()
            );
            search.invoke_show();
            println!("drive: refused while locked: {}", !search.get_open());
            return true;
        }
        _ => {}
    }
    false
}

/// Follows the dialog's own state, since how long the new device takes to
/// answer is not up to this one.
fn add_device_step(
    ui: &AppWindow,
    plan: &Plan,
    wrong_password: &mut Option<String>,
    step: usize,
) -> bool {
    let bridge = ui.global::<AddDeviceBridge>();
    let settings = ui.global::<SettingsBridge>();
    let shot = |name: &str| {
        let _ = save(ui, &plan.dir, name);
    };
    match step {
        // The first sync has to finish before the dialog can be asked for.
        0..=4 => {}
        5 => bridge.invoke_show(),
        6 => {
            shot("a1-code");
            let code = std::env::var("SEALBOOK_DRIVE_CODE").unwrap_or_default();
            bridge.set_code(code.as_str().into());
            bridge.invoke_submit(code.into());
        }
        _ if !bridge.get_open() => {
            // Closed by an approval, which reloads the device list.
            let devices = settings.get_devices().row_count();
            if devices == 0 {
                return false;
            }
            println!(
                "drive: toast {:?}; {devices} devices",
                ui.global::<ShellBridge>().get_toast_text()
            );
            shot("a4-added");
            return true;
        }
        _ if bridge.get_busy() => {}
        _ if bridge.get_error() == "Wrong password." && wrong_password.is_none() => {
            println!(
                "drive: wrong password refused at stage {}; {} devices listed",
                bridge.get_stage() as i32,
                settings.get_devices().row_count()
            );
            shot("a3-wrong-password");
            bridge.invoke_approve(plan.password.as_str().into());
        }
        _ if !bridge.get_error().is_empty() => {
            println!(
                "drive: add device refused at stage {}: {}",
                bridge.get_stage() as i32,
                bridge.get_error()
            );
            shot("a-error");
            return true;
        }
        _ => match bridge.get_stage() {
            AddDeviceStage::Waiting if step == 7 => shot("a2-waiting"),
            AddDeviceStage::Approve => {
                println!("drive: the new device says {:?}", bridge.get_description());
                shot("a3-approve");
                if std::env::var_os("SEALBOOK_DRIVE_REFUSE").is_some() {
                    bridge.invoke_back();
                    println!(
                        "drive: turned away; stage {} code {:?}",
                        bridge.get_stage() as i32,
                        bridge.get_code()
                    );
                    shot("a4-turned-away");
                    bridge.invoke_close();
                    // Left running a moment so the cancel reaches the server.
                    std::thread::sleep(Duration::from_secs(2));
                    return true;
                }
                let password = wrong_password
                    .take()
                    .unwrap_or_else(|| plan.password.clone());
                bridge.invoke_approve(password.into());
            }
            _ => {}
        },
    }
    false
}
