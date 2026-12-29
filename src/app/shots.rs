//! `sealbook-desktop --shots <dir>` writes one screenshot per mode and accent, then exits.
//! It renders through the window's own snapshot, so it works off-screen and on any Space.

use std::path::{Path, PathBuf};
use std::time::Duration;

use slint::{ComponentHandle, Model};

use super::accents::ACCENTS_DARK;
use super::controller::Shared;
use super::models::strings;
use super::theme;
use crate::AppWindow;

pub(super) fn save(ui: &AppWindow, dir: &Path, name: &str) -> Result<(), String> {
    let buffer = ui
        .window()
        .take_snapshot()
        .map_err(|error| format!("take_snapshot: {error}"))?;
    let image =
        image::RgbaImage::from_raw(buffer.width(), buffer.height(), buffer.as_bytes().to_vec())
            .ok_or("snapshot buffer has the wrong length")?;
    let path = dir.join(format!("{name}.png"));
    image
        .save(&path)
        .map_err(|error| format!("save {}: {error}", path.display()))?;
    println!("wrote {}", path.display());
    Ok(())
}

/// How long most views take to draw after a change.
const BEAT: Duration = Duration::from_millis(300);

/// Every view in dark, then every view in light.
fn both_themes<T: Copy>(views: &[T]) -> Vec<(bool, T)> {
    [true, false]
        .into_iter()
        .flat_map(|dark| views.iter().map(move |view| (dark, *view)))
        .collect()
}

fn shot_name(dark: bool, view: &str) -> String {
    format!("{}-{view}", if dark { "dark" } else { "light" })
}

/// Applies each state in turn and writes what it drew under the name `apply`
/// answers, then quits. A change gets `settle` extra beats before its shot, for
/// layout and the timers a new view starts.
fn shoot_each<S: 'static>(
    ui: &AppWindow,
    dir: PathBuf,
    states: Vec<S>,
    beat: Duration,
    settle: u32,
    apply: impl Fn(&AppWindow, S) -> String + 'static,
) -> Result<(), slint::PlatformError> {
    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let weak = ui.as_weak();
    let mut states = states.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = 0;
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, beat, move || {
        let Some(ui) = weak.upgrade() else { return };
        if pending.is_some() && settled < settle {
            slint::platform::update_timers_and_animations();
            let _ = ui.window().take_snapshot();
            settled += 1;
            return;
        }
        settled = 0;
        if let Some(name) = pending.take() {
            // An off-screen window draws no frames, so its animation clock stands still until moved on by hand.
            slint::platform::update_timers_and_animations();
            if let Err(error) = save(&ui, &dir, &name) {
                eprintln!("{error}");
            }
        }
        let Some(state) = states.next() else {
            let _ = slint::quit_event_loop();
            return;
        };
        let name = apply(&ui, state);
        // Conditional elements are built on the first render, which starts their entrance; the next snapshot then shows it finished.
        let _ = ui.window().take_snapshot();
        pending = Some(name);
    });
    ui.run()
}

/// The window must be shown for a snapshot, so each step waits a beat for a frame to render.
pub fn run(ui: &AppWindow, dir: PathBuf, controller: &Shared) -> Result<(), slint::PlatformError> {
    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| ACCENTS_DARK.iter().map(move |(accent, _)| (dark, *accent)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.global::<crate::ShellBridge>()
                .set_route(crate::Route::Contacts);
            match steps.next() {
                Some((dark, accent)) => {
                    theme::apply(&ui, dark, accent);
                    controller.borrow_mut().set_dark(dark);
                    // The change renders on the next frame, so the snapshot of it is the next tick's.
                    ui.window().request_redraw();
                    if let Err(error) = save(
                        &ui,
                        &dir,
                        &format!("{}-{accent}", if dark { "dark" } else { "light" }),
                    ) {
                        eprintln!("{error}");
                    }
                }
                None => {
                    let _ = slint::quit_event_loop();
                }
            }
        },
    );
    ui.run()
}

fn press_key(ui: &AppWindow, key: slint::platform::Key) {
    use slint::platform::WindowEvent;
    let text = slint::SharedString::from(key);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

pub(crate) fn click(ui: &AppWindow, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// `sealbook-desktop --auth-shots <dir>` fills each auth step with sample text and
/// writes it in light and dark, then exits. Nothing reaches a vault or a server.
pub fn auth(ui: &AppWindow, dir: PathBuf) -> Result<(), slint::PlatformError> {
    use crate::{AuthBridge, AuthStep};

    let auth = ui.global::<AuthBridge>();
    const WORDS: [&str; 24] = [
        "amber", "orbit", "velvet", "canyon", "lantern", "maple", "quartz", "harbor", "pilot",
        "meadow", "ember", "falcon", "tundra", "violet", "cobalt", "summit", "willow", "copper",
        "glacier", "saffron", "beacon", "thistle", "marble", "raven",
    ];
    crate::auth::screen::show_account(&auth, "https://sealbook.example.com", "alex", None);
    auth.set_phrase_words(strings(WORDS));
    auth.set_phrase_intro(
        "Write these 24 words down and keep them somewhere safe. They are the only way back in if you forget your password.".into(),
    );
    auth.set_check_labels(strings(["Word 3", "Word 11", "Word 20"]));
    auth.set_join_code("amber orbit velvet canyon".into());
    if let Some(qr) = crate::auth::qr::image("sealbook-join:amber-orbit-velvet-canyon") {
        auth.set_join_qr(qr);
    }
    auth.set_trust_server("sealbook.example.com:8443".into());
    auth.set_cleartext_server("http://sealbook.example.com:8443".into());
    auth.set_trust_fingerprint(strings(
            "4F:2A:9C:11:E0:7B:3D:58:C6:90:AB:12:7E:44:D1:0F:66:B8:2C:93:5A:E7:01:CD:48:F3:9E:20:BB:71:0A:D5"
                .split(':'),
    ));

    crate::auth::screen::show_server(
        &auth,
        "https://sealbook.example.com",
        &crate::auth::flows::ServerReport {
            version: Some("3.0.0".into()),
            protocol: "sealbook-v2".into(),
            warnings: Vec::new(),
        },
        false,
    );

    let steps: Vec<(&'static str, AuthStep, bool)> = vec![
        ("server", AuthStep::Server, false),
        ("server-found", AuthStep::Server, false),
        ("server-error", AuthStep::Server, true),
        ("unlock", AuthStep::Unlock, false),
        ("unlock-touch-id", AuthStep::Unlock, false),
        ("signin", AuthStep::Signin, false),
        ("signin-error", AuthStep::Signin, true),
        ("register", AuthStep::Register, false),
        ("recover", AuthStep::Recover, false),
        ("joinwait", AuthStep::Joinwait, false),
        ("joinpassword", AuthStep::Joinpassword, false),
        ("trust", AuthStep::Trust, false),
        ("cleartext", AuthStep::Cleartext, false),
        ("phrase", AuthStep::Phrase, false),
        ("check", AuthStep::Check, false),
        ("trust-changed", AuthStep::Trust, false),
        ("unlock-wrong-password", AuthStep::Unlock, true),
        ("unlock-sign-out", AuthStep::Unlock, false),
        ("signin-small", AuthStep::Signin, true),
        ("recover-small", AuthStep::Recover, true),
        ("phrase-small", AuthStep::Phrase, false),
        ("trust-changed-small", AuthStep::Trust, false),
    ];
    let full_size = ui.window().size().to_logical(ui.window().scale_factor());
    // Long enough for each step's entrance animation to finish before the snapshot.
    let beat = Duration::from_millis(1200);
    shoot_each(
        ui,
        dir,
        both_themes(&steps),
        beat,
        0,
        move |ui, (dark, (name, step, error))| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            let auth = ui.global::<AuthBridge>();
            ui.window().set_size(if name.ends_with("-small") {
                slint::LogicalSize::new(1100.0, 640.0)
            } else {
                full_size
            });
            auth.set_trust_changed(name.starts_with("trust-changed"));
            // Recovery is reached both from the lock screen and with nothing saved here.
            auth.set_has_accounts(name.starts_with("unlock") || name == "recover-small");
            auth.set_error(if name == "unlock-wrong-password" {
                "That password is not right. Try again.".into()
            } else if error {
                "Could not reach the server. Check the address and try again.".into()
            } else {
                "".into()
            });
            // The report shows only while the field still holds the address it is about.
            auth.set_server(match name {
                "server" => "".into(),
                "server-error" => "sealbook.example.org".into(),
                _ => auth.get_checked_server(),
            });
            auth.set_touch_id_ready(name == "unlock-touch-id");
            auth.set_step(step);
            // The question is the screen's own state, so it is opened and closed as a person would.
            match name {
                "unlock" => press_key(ui, slint::platform::Key::Escape),
                "unlock-sign-out" => {
                    let _ = ui.window().take_snapshot();
                    click(ui, full_size.width - 80.0, full_size.height - 28.0);
                }
                _ => {}
            }
            shot_name(dark, name)
        },
    )
}

/// `sealbook-desktop --overview-shots <dir>` writes the Overview on the demo
/// data, in dark and light, at the default and the narrowest window size: as it
/// opens, scrolled to its end, and with its search bar in use.
pub fn overview(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{SearchBridge, SearchKind, ShellBridge};

    const VIEWS: [&str; 5] = ["", "-scrolled", "-search", "-search-tasks", "-search-none"];
    let mut list = Vec::new();
    for dark in [true, false] {
        for (size, width, height) in [("wide", 1470.0, 812.0), ("narrow", 1100.0, 640.0)] {
            for view in VIEWS {
                list.push((dark, size, width, height, view));
            }
        }
    }
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        list,
        BEAT,
        1,
        move |ui, (dark, size, width, height, view)| {
            ui.global::<ShellBridge>().set_route(crate::Route::Overview);
            ui.window().set_size(slint::LogicalSize::new(width, height));
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            let search = ui.global::<SearchBridge>();
            search.invoke_close();
            let _ = ui.window().take_snapshot();
            let scroll = |by: f32| {
                ui.window()
                    .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                        position: slint::LogicalPosition::new(500.0, 400.0),
                        delta_x: 0.0,
                        delta_y: by,
                    });
            };
            scroll(3000.0);
            let query = match view {
                "-search" | "-search-tasks" => "se",
                "-search-none" => "zzzz",
                _ => "",
            };
            if view == "-scrolled" {
                scroll(-3000.0);
            }
            if !query.is_empty() {
                search.invoke_show();
                search.set_query(query.into());
                search.invoke_edited(query.into());
            }
            if view == "-search-tasks" {
                search.invoke_scope_to(true, SearchKind::Task);
            }
            shot_name(dark, &format!("{size}{view}"))
        },
    )
}

/// `sealbook-desktop --calendar-shots <dir>` writes each calendar view, the
/// hover card and the event dialog on the demo data, in dark and light.
pub fn calendar(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{CalendarBridge, DialogKind, Route, ShellBridge};

    const VIEWS: [&str; 9] = [
        "editor", "month", "week", "day", "year", "hover", "dialog", "settings", "data",
    ];
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        both_themes(&VIEWS),
        BEAT,
        1,
        move |ui, (dark, view)| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Calendar);
            let calendar = ui.global::<CalendarBridge>();
            calendar.invoke_close_dialog();
            calendar.invoke_hover_day("".into());
            calendar.invoke_close_data();
            calendar.invoke_close_editor();
            ui.global::<ShellBridge>().set_dialog(DialogKind::None);
            calendar.invoke_go_home();
            match view {
                "editor" => calendar
                    .invoke_edit_calendar(sealbook_core::default_calendar_id().as_str().into()),
                "week" => calendar.invoke_select_mode(1),
                "day" => calendar.invoke_select_mode(0),
                "year" => calendar.invoke_select_mode(3),
                "hover" => {
                    let today = jiff::ZonedDateTime::now().date().to_string();
                    calendar.invoke_hover_day(today.as_str().into());
                }
                "dialog" => calendar.invoke_open_event("standup".into()),
                "settings" => {
                    ui.global::<ShellBridge>().set_route(Route::Settings);
                    ui.global::<crate::SettingsBridge>()
                        .invoke_open_page(crate::SettingsPage::Calendar);
                }
                "data" => {
                    calendar.invoke_open_data();
                    calendar.invoke_bulk_text("text".into(), "s".into());
                    calendar.invoke_bulk_choose("title".into(), 3);
                    calendar.invoke_bulk_text("title-text".into(), "Team: ".into());
                }
                _ => {}
            }
            shot_name(dark, view)
        },
    )
}

/// `sealbook-desktop --bookmarks-shots <dir>` writes each bookmarks view and
/// dialog on the demo account, in both themes.
pub fn bookmarks(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{BookmarksBridge, Route, ShellBridge};

    const VIEWS: [&str; 14] = [
        "all",
        "collection",
        "nested",
        "search",
        "tag",
        "selection",
        "pane",
        "new",
        "rename",
        "colour",
        "confirm",
        "trash",
        "link",
        "link-lookalike",
    ];
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        both_themes(&VIEWS),
        BEAT,
        1,
        move |ui, (dark, view)| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Bookmarks);
            let bridge = ui.global::<BookmarksBridge>();
            let dialogs = ui.global::<crate::DialogBridge>();
            dialogs.invoke_cancel_confirm();
            dialogs.invoke_close_colour();
            dialogs.invoke_cancel_link();
            bridge.invoke_cancel_naming();
            bridge.invoke_close_detail();
            bridge.invoke_go_home();
            match view {
                "collection" => bridge.invoke_select_view("teaching".into()),
                "nested" => bridge.invoke_select_view("assessment".into()),
                "search" => {
                    bridge.invoke_set_search("work".into());
                    bridge.invoke_set_search_scope(true);
                }
                "tag" => bridge.invoke_pick_tag("reference".into()),
                "selection" => {
                    bridge.invoke_pick_row("handbook".into(), false);
                    bridge.invoke_pick_row("garden".into(), false);
                }
                "pane" => bridge.invoke_open_detail("handbook".into()),
                "new" => bridge.invoke_new_bookmark(),
                "rename" => bridge.invoke_start_rename("teaching".into()),
                // The third row of a top-level collection's menu is Change colour.
                "colour" => bridge.invoke_collection_menu_chosen("teaching".into(), 2),
                "confirm" => bridge.invoke_trash_bookmark("handbook".into()),
                "trash" => bridge.invoke_select_view("trash".into()),
                "link" => bridge.invoke_open_link("handbook".into()),
                // Any screen's link takes the same way out; a chat's takes any address.
                "link-lookalike" => ui
                    .global::<crate::ChatsBridge>()
                    .invoke_open_link("https://\u{430}\u{440}\u{440}\u{4CF}\u{435}.com/account/verify?session=8f2a61c0d94b7e35a1c6f0b28d47e93a&return=%2Fsettings%2Fbilling%2Fpayment-methods%3Fupdate%3Dcard&lang=en-GB".into()),
                _ => {}
            }
            shot_name(dark, view)
        },
    )
}

/// `sealbook-desktop --drive-shots <dir>` writes each Drive view on the demo
/// account, in both themes.
pub fn drive(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{DragBridge, DriveBridge, Route, ShellBridge};

    const VIEWS: [&str; 16] = [
        "top",
        "folder",
        "nested",
        "new-folder",
        "grid",
        "search",
        "colour",
        "selection",
        "grid-selection",
        "cursor",
        "drag",
        "grid-drag",
        "info-file",
        "info-folder",
        "info-selection",
        "trash",
    ];
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        both_themes(&VIEWS),
        BEAT,
        1,
        move |ui, (dark, view)| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Drive);
            let bridge = ui.global::<DriveBridge>();
            ui.global::<crate::DialogBridge>().invoke_close_colour();
            // Let go of the last view's drag without dropping it.
            let drag = ui.global::<DragBridge>();
            if !drag.get_id().is_empty() {
                drag.set_id("".into());
                drag.set_target("".into());
                release_pointer(ui);
            }
            bridge.invoke_set_search("".into());
            if bridge.get_info_open() != view.starts_with("info") {
                bridge.invoke_toggle_info();
            }
            bridge.invoke_set_grid(view.starts_with("grid"));
            bridge.invoke_go_home();
            match view {
                "folder" => bridge.invoke_select_view("projects".into()),
                "nested" => bridge.invoke_select_view("seminars".into()),
                "new-folder" => {
                    bridge.invoke_select_view("seminars".into());
                    bridge.invoke_start_add("here".into());
                }
                "grid" => bridge.invoke_select_view("travel".into()),
                "search" => bridge.invoke_set_search("pdf".into()),
                // The seventh entry of a top-level folder's menu is Change colour.
                "colour" => bridge.invoke_folder_menu_chosen("projects".into(), 6),
                "selection" => {
                    bridge.invoke_pick_row("receipts".into(), false);
                    bridge.invoke_pick_row("handbook".into(), false);
                }
                "grid-selection" => {
                    bridge.invoke_select_view("travel".into());
                    bridge.invoke_pick_row("photo".into(), false);
                }
                "cursor" => bridge.invoke_move_cursor(1, false),
                // Real pointer events, from the last file onto the Travel folder.
                "drag" => drag_pointer(ui, (400.0, 276.0), (400.0, 228.0)),
                "grid-drag" => drag_pointer(ui, (888.0, 163.0), (729.0, 163.0)),
                "info-file" => bridge.invoke_press_row("handbook".into(), false, false),
                "info-folder" => {
                    bridge.invoke_select_view("projects".into());
                    bridge.invoke_move_cursor(1, false);
                }
                "info-selection" => {
                    bridge.invoke_pick_row("receipts".into(), false);
                    bridge.invoke_pick_row("handbook".into(), false);
                }
                "trash" => bridge.invoke_select_view("trash".into()),
                _ => {}
            }
            shot_name(dark, view)
        },
    )
}

fn drag_pointer(ui: &AppWindow, from: (f32, f32), to: (f32, f32)) {
    use slint::platform::{PointerEventButton, WindowEvent};

    // The rows must exist before they can be pressed.
    let _ = ui.window().take_snapshot();
    let at = |(x, y): (f32, f32)| slint::LogicalPosition::new(x, y);
    let send = |event| ui.window().dispatch_event(event);
    send(WindowEvent::PointerMoved { position: at(from) });
    send(WindowEvent::PointerPressed {
        position: at(from),
        button: PointerEventButton::Left,
    });
    send(WindowEvent::PointerMoved {
        position: at((from.0, from.1 - 12.0)),
    });
    send(WindowEvent::PointerMoved { position: at(to) });
}

fn release_pointer(ui: &AppWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};

    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: slint::LogicalPosition::new(700.0, 600.0),
        button: PointerEventButton::Left,
    });
}

/// `sealbook-desktop --chats-shots <dir>` writes each Messages view on the
/// demo account, in both themes.
pub fn chats(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{ChatsBridge, Route, ShellBridge};

    let failed = |error: std::io::Error| slint::PlatformError::Other(error.to_string());
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let sample = dir.join("WhatsApp Chat with Walking group.txt");
    std::fs::write(
        &sample,
        "02/03/2026, 10:00 - Ada: Saturday?\n02/03/2026, 10:02 - +44 7700 900123: Yes\n",
    )
    .map_err(failed)?;
    let instagram = dir.join("instagram/your_instagram_activity/messages/inbox/hikers_1");
    std::fs::create_dir_all(&instagram).map_err(failed)?;
    std::fs::write(
        instagram.join("message_1.json"),
        r#"{"title":"Hikers","participants":[{"name":"Ada"},{"name":"Sam"}],"messages":[
            {"sender_name":"Sam","timestamp_ms":1772445720000,"content":"Yes"},
            {"sender_name":"Ada","timestamp_ms":1772445600000,"content":"Saturday?"}]}"#,
    )
    .map_err(failed)?;
    let csv_export = dir.join("csv");
    for (name, header) in [
        (
            "Anna",
            "Time,Sender,Text,Conversation,Direction,Media path,Has media",
        ),
        (
            "Hikers",
            "Time,Sender,Text,Conversation,Direction,Media path,Has media",
        ),
        ("Old phone", "When,Who"),
    ] {
        let folder = csv_export.join(name);
        std::fs::create_dir_all(folder.join("media")).map_err(failed)?;
        std::fs::write(folder.join("media/lighthouse.jpg"), b"picture").map_err(failed)?;
        std::fs::write(
            folder.join("messages.csv"),
            format!(
                "{header}\n\
                 02/03/2026 10:00,Ada,Saturday?,Hikers,received,,no\n\
                 02/03/2026 10:01,Ada,,Hikers,received,media/lighthouse.jpg,yes\n\
                 02/03/2026 10:02,Sam,,Hikers,received,media/gone.jpg,yes\n\
                 02/03/2026 10:03,,,Hikers,sent,,yes\n"
            ),
        )
        .map_err(failed)?;
    }
    const VIEWS: [&str; 22] = [
        "list",
        "selection",
        "messages-picked",
        "messages-delete",
        "merge",
        "sidebar-closed",
        "searching",
        "collection",
        "thread",
        "long",
        "long-info",
        "long-away",
        "long-back",
        "info",
        "find-date",
        "import",
        "import-review",
        "import-instagram",
        "import-csv",
        "import-csv-small",
        "import-csv-folder",
        "trash",
    ];
    let instagram_export = dir.join("instagram");
    let full_size = ui.window().size().to_logical(ui.window().scale_factor());
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        both_themes(&VIEWS),
        BEAT,
        1,
        move |ui, (dark, view)| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Chats);
            ui.window().set_size(if view.ends_with("-small") {
                slint::LogicalSize::new(1100.0, 640.0)
            } else {
                full_size
            });
            let bridge = ui.global::<ChatsBridge>();
            bridge.invoke_close_import();
            bridge.invoke_close_merge();
            bridge.invoke_clear_selection();
            bridge.invoke_clear_message_selection();
            ui.global::<crate::DialogBridge>().invoke_cancel_confirm();
            bridge.invoke_set_search("".into());
            ui.set_sidebar_open(view != "sidebar-closed");
            bridge.invoke_select_collection("".into());
            bridge.invoke_show_trash(view == "trash");
            // The thread is left as it was for these, to show where it comes back to.
            if !["list", "trash", "long-info", "long-away", "long-back"].contains(&view) {
                bridge.invoke_select("demo-chat".into());
            }
            if bridge.get_info_open() != ["info", "long-info"].contains(&view) {
                bridge.invoke_toggle_info();
            }
            match view {
                "selection" => bridge.invoke_pick_row("demo-chat-2".into(), false),
                "messages-picked" | "messages-delete" => {
                    bridge.invoke_pick_message("1".into(), false);
                    bridge.invoke_pick_message("3".into(), true);
                    if view == "messages-delete" {
                        bridge.invoke_ask_delete_messages();
                    }
                }
                "merge" => {
                    bridge.invoke_pick_row("demo-chat-2".into(), false);
                    bridge.invoke_bulk_merge();
                }
                "searching" => bridge.invoke_set_search("week".into()),
                "long" => controller.borrow_mut().show_long_demo_chat(300),
                "long-away" => {
                    bridge.invoke_earlier();
                    ui.global::<ShellBridge>().set_route(Route::Contacts);
                }
                "collection" => bridge.invoke_select_collection("demo-friends".into()),
                "find-date" => bridge.invoke_go_to_date("2026-11-27".into()),
                "import" => bridge.invoke_open_import(),
                "import-review" => {
                    bridge.invoke_open_import();
                    controller.borrow_mut().read_chat_export(sample.clone());
                }
                "import-instagram" => {
                    bridge.invoke_open_import();
                    controller
                        .borrow_mut()
                        .read_chat_export(instagram_export.clone());
                }
                "import-csv" | "import-csv-small" => {
                    bridge.invoke_open_import();
                    controller
                        .borrow_mut()
                        .read_chat_export(csv_export.join("Hikers/messages.csv"));
                }
                "import-csv-folder" => {
                    bridge.invoke_open_import();
                    controller.borrow_mut().read_chat_export(csv_export.clone());
                }
                _ => {}
            }
            shot_name(dark, view)
        },
    )
}

/// `sealbook-desktop --tasks-shots <dir>` writes each tasks view, pane and
/// dialog on the demo account, in both themes.
pub fn tasks(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{Route, ShellBridge, TasksBridge};

    const VIEWS: [&str; 14] = [
        "upnext", "all", "list", "tree", "search", "tag", "read", "new", "edit", "bulk", "due",
        "colour", "confirm", "archived",
    ];
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        both_themes(&VIEWS),
        BEAT,
        1,
        move |ui, (dark, view)| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Tasks);
            let bridge = ui.global::<TasksBridge>();
            let dialogs = ui.global::<crate::DialogBridge>();
            dialogs.invoke_cancel_confirm();
            dialogs.invoke_close_colour();
            bridge.invoke_close_due();
            bridge.invoke_cancel_form();
            bridge.invoke_close_detail();
            bridge.invoke_go_home();
            match view {
                "all" => bridge.invoke_select_view("all".into()),
                "list" => bridge.invoke_select_view("teaching".into()),
                "tree" => {
                    bridge.invoke_select_view("assessment".into());
                    bridge.invoke_expand("marking".into());
                }
                "search" => {
                    bridge.invoke_set_search("the".into());
                    bridge.set_query("the".into());
                }
                "tag" => bridge.invoke_pick_tag("admin".into()),
                "read" => bridge.invoke_open_task("marking".into()),
                "new" => bridge.invoke_new_task(),
                "edit" => {
                    bridge.invoke_open_task("office".into());
                    bridge.invoke_edit_task();
                }
                "bulk" => {
                    bridge.invoke_press_row("slides".into(), true, false);
                    bridge.invoke_press_row("room".into(), true, false);
                }
                "due" => {
                    bridge.invoke_press_row("slides".into(), true, false);
                    bridge.invoke_ask_due();
                }
                // The second row of a top-level list's menu, after Add sublist and Rename.
                "colour" => bridge.invoke_list_menu_chosen("teaching".into(), 2),
                "confirm" => bridge.invoke_trash_task("marking".into()),
                "archived" => bridge.invoke_select_view("last-year".into()),
                _ => {}
            }
            shot_name(dark, view)
        },
    )
}

/// `sealbook-desktop --notes-shots <dir>` writes each notes view and dialog on
/// the demo data, in dark and light.
pub fn notes(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{NotesBridge, Route, ShellBridge};

    const VIEWS: [&str; 23] = [
        "overview",
        "search",
        "search-notebook",
        "search-everywhere",
        "tag",
        "grid",
        "list",
        "selection",
        "note",
        "note-expanded",
        "note-search",
        "note-picked",
        "note-small-window",
        "note-typing",
        "note-selected",
        "note-selected-blocks",
        "note-menu",
        "note-dragging",
        "note-untitled",
        "rename",
        "notebook",
        "trash",
        "settings",
    ];
    let controller = controller.clone();
    shoot_each(
        ui,
        dir,
        both_themes(&VIEWS),
        BEAT,
        1,
        move |ui, (dark, view)| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Notes);
            // A click on an empty part of the rail closes a menu left open by the view before.
            let position = slint::LogicalPosition::new(30.0, 470.0);
            let button = slint::platform::PointerEventButton::Left;
            for event in [
                slint::platform::WindowEvent::PointerPressed { position, button },
                slint::platform::WindowEvent::PointerReleased { position, button },
            ] {
                ui.window().dispatch_event(event);
            }
            let notes = ui.global::<NotesBridge>();
            notes.invoke_close_dialog();
            notes.invoke_select_view("overview".into());
            notes.set_dragging(0);
            if notes.get_note_expanded() != (view == "note-expanded") {
                notes.invoke_toggle_note_expanded();
            }
            let (width, height) = match view {
                "note-small-window" => (1100.0, 640.0),
                _ => (1470.0, 812.0),
            };
            ui.window().set_size(slint::LogicalSize::new(width, height));
            match view {
                "search" => notes.invoke_set_search("seminar".into()),
                "search-notebook" | "search-everywhere" => {
                    notes.invoke_select_view("teaching".into());
                    notes.invoke_set_search_scope(view == "search-everywhere");
                    notes.invoke_set_search("the".into());
                }
                "tag" => notes.invoke_pick_tag("planning".into()),
                "grid" => notes.invoke_select_view("teaching".into()),
                "list" | "selection" => {
                    notes.invoke_select_view("teaching".into());
                    notes.invoke_set_table_view(true);
                    if view == "selection" {
                        notes.invoke_pick_note("reading-list".into(), false);
                    } else {
                        notes.invoke_clear_selection();
                    }
                }
                "note" | "note-expanded" | "note-small-window" => {
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
                }
                "note-search" => {
                    notes.invoke_select_view("teaching".into());
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
                    notes.invoke_set_search("a".into());
                }
                "note-picked" => {
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
                    notes.invoke_pick_note("reading-list".into(), false);
                }
                "note-typing" | "note-selected" | "note-selected-blocks" | "note-menu" => {
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
                    let _ = ui.window().take_snapshot();
                    select_in_note(&notes, view);
                }
                "note-dragging" => {
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
                    let _ = ui.window().take_snapshot();
                    let first = notes.get_note_blocks().row_data(0);
                    notes.set_dragging(first.map_or(0, |block| block.id));
                    notes.set_drag_y(400.0);
                }
                // The demo account cannot take a new note.
                "note-untitled" => {
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
                    notes.set_note_title("".into());
                    notes.set_note_revision(notes.get_note_revision() + 1);
                }
                // The second row of a note's menu is Rename.
                "rename" => notes.invoke_note_menu_chosen("reading-list".into(), 1),
                "notebook" => notes.invoke_edit_notebook("seminars".into()),
                "settings" => {
                    ui.global::<ShellBridge>().set_route(Route::Settings);
                    ui.global::<crate::SettingsBridge>()
                        .invoke_open_page(crate::SettingsPage::Notes);
                }
                "trash" => notes.invoke_select_view("trash".into()),
                _ => {}
            }
            if view == "grid" {
                notes.invoke_set_table_view(false);
            }
            shot_name(dark, view)
        },
    )
}

/// Puts the pointer on the open note's text as each view of it needs.
fn select_in_note(notes: &crate::NotesBridge, view: &str) {
    let rows: Vec<_> = notes
        .get_note_blocks()
        .iter()
        .filter(|row| row.kind == crate::NoteBlockKind::Text)
        .collect();
    let spot = |row: usize, x: f32| crate::NoteSpot {
        id: rows[row].id,
        piece: rows[row].piece,
        x,
        y: 4.0,
        width: 700.0,
        height: 24.0,
        size: 15.0,
    };
    notes.invoke_text_pressed(spot(0, 60.0), false);
    if view != "note-typing" {
        let last = rows.len() - 1;
        let row = if view == "note-selected-blocks" {
            last
        } else {
            0
        };
        notes.invoke_text_dragged(spot(row, 260.0));
    }
    notes.invoke_text_released();
    if view == "note-menu" {
        notes.invoke_text_menu(spot(0, 120.0), 620.0, 220.0);
    }
}

/// `sealbook-desktop --search-shots <dir>` writes the search palette on the
/// demo account in both themes at two sizes.
pub fn search(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::SearchBridge;

    const VIEWS: [&str; 5] = ["empty", "results", "last", "snippet", "none"];
    let mut list = Vec::new();
    for dark in [true, false] {
        for (size, width, height) in [("wide", 1470.0, 812.0), ("narrow", 1100.0, 640.0)] {
            for view in VIEWS {
                list.push((dark, size, width, height, view));
            }
        }
    }
    let controller = controller.clone();
    let beat = Duration::from_millis(200);
    // A few beats between a change and its shot, for layout and the scroll to follow.
    shoot_each(
        ui,
        dir,
        list,
        beat,
        2,
        move |ui, (dark, size, width, height, view)| {
            ui.window().set_size(slint::LogicalSize::new(width, height));
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            // The Overview has a bar of its own in place of the palette.
            ui.global::<crate::ShellBridge>()
                .set_route(crate::Route::Contacts);
            let bridge = ui.global::<SearchBridge>();
            bridge.invoke_close();
            bridge.invoke_show();
            let query = match view {
                "results" | "last" => "e",
                "snippet" => "tea",
                "none" => "zzzz",
                _ => "",
            };
            bridge.set_query(query.into());
            bridge.invoke_edited(query.into());
            if view == "last" {
                // The rows have to exist before the highlight moves onto the last.
                let _ = ui.window().take_snapshot();
                slint::platform::update_timers_and_animations();
                bridge.invoke_move_cursor(-1);
            }
            shot_name(dark, &format!("{size}-{view}"))
        },
    )
}

/// `sealbook-desktop --add-device-shots <dir>` writes each stage of the Add
/// device dialog, in dark and light. Nothing reaches a vault or a server.
pub fn add_device(ui: &AppWindow, dir: PathBuf) -> Result<(), slint::PlatformError> {
    use crate::{AddDeviceBridge, AddDeviceStage};

    const CODE: &str = "amber orbit velvet canyon lantern maple quartz harbor";
    let steps: Vec<(&'static str, AddDeviceStage, &'static str, &'static str)> = vec![
        ("code", AddDeviceStage::Code, "", ""),
        (
            "code-error",
            AddDeviceStage::Code,
            CODE,
            "That code does not match the new device. Start again there for a new code.",
        ),
        ("scan-starting", AddDeviceStage::Scan, "", ""),
        ("scan", AddDeviceStage::Scan, "", ""),
        ("waiting", AddDeviceStage::Waiting, "", ""),
        ("approve", AddDeviceStage::Approve, "Firefox on macOS", ""),
        ("approve-unnamed", AddDeviceStage::Approve, "", ""),
    ];
    let beat = Duration::from_millis(600);
    shoot_each(
        ui,
        dir,
        both_themes(&steps),
        beat,
        0,
        |ui, (dark, (name, stage, text, error))| {
            theme::apply(ui, dark, super::accents::DEFAULT_ACCENT);
            let bridge = ui.global::<AddDeviceBridge>();
            // `text` is the typed code at the code stage, and the device's description after it.
            let typing = stage == AddDeviceStage::Code;
            bridge.set_code(if typing { text.into() } else { "".into() });
            bridge.set_description(if typing { "".into() } else { text.into() });
            bridge.set_error(error.into());
            bridge.set_stage(stage);
            // A drawn code stands in for what a camera would see.
            bridge.set_preview(match name {
                "scan" => crate::auth::qr::image("SEALBOOK-PAIR:EXAMPLE").unwrap_or_default(),
                _ => slint::Image::default(),
            });
            bridge.set_open(true);
            shot_name(dark, name)
        },
    )
}

/// `sealbook-desktop --onboarding-shots <dir>` writes each step of the first-run
/// setup, in dark and light, at the default and the smallest window height.
pub fn onboarding(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::OnboardingBridge;

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let weak = ui.as_weak();
    let controller = std::rc::Rc::clone(controller);
    let mut pending: Option<String> = None;
    let mut passes = [(true, false), (false, false), (false, true)].into_iter();
    let mut pass = None;
    let mut taken = 0;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(600),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let bridge = ui.global::<OnboardingBridge>();
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
                if bridge.get_last() {
                    pass = None;
                } else {
                    bridge.invoke_next();
                }
            }
            if pass.is_none() {
                let Some((dark, small)) = passes.next() else {
                    let _ = slint::quit_event_loop();
                    return;
                };
                pass = Some((dark, small));
                taken = 0;
                theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
                if small {
                    ui.window().set_size(slint::LogicalSize::new(1100.0, 640.0));
                }
                controller.borrow_mut().open_onboarding();
            }
            let Some((dark, small)) = pass else { return };
            // One typed name and one empty row on the containers step.
            if bridge.get_step() == crate::OnboardingStep::Containers {
                bridge.invoke_add_name("contacts".into());
                bridge.invoke_edit_name("contacts".into(), 0, "Family".into());
                bridge.invoke_add_name("contacts".into());
            }
            taken += 1;
            let mode = if dark { "dark" } else { "light" };
            let size = if small { "-small" } else { "" };
            pending = Some(format!("welcome-{mode}{size}-{taken}"));
        },
    );
    ui.run()
}
