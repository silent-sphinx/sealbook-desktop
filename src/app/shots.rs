//! `sealbook-desktop --shots <dir>` writes one screenshot per mode and accent, then exits.
//! It renders through the window's own snapshot, so it works off-screen and on any Space.

use std::path::{Path, PathBuf};
use std::time::Duration;

use slint::ComponentHandle;

use super::accents::ACCENTS_DARK;
use super::controller::Shared;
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

/// `sealbook-desktop --auth-shots <dir>` fills each auth step with sample text and
/// writes it in light and dark, then exits. Nothing reaches a vault or a server.
pub fn auth(ui: &AppWindow, dir: PathBuf) -> Result<(), slint::PlatformError> {
    use crate::{AuthBridge, AuthStep};
    use slint::{ModelRc, SharedString, VecModel};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let auth = ui.global::<AuthBridge>();
    let strings = |items: Vec<String>| {
        ModelRc::new(VecModel::from(
            items
                .into_iter()
                .map(SharedString::from)
                .collect::<Vec<_>>(),
        ))
    };
    const WORDS: [&str; 24] = [
        "amber", "orbit", "velvet", "canyon", "lantern", "maple", "quartz", "harbor", "pilot",
        "meadow", "ember", "falcon", "tundra", "violet", "cobalt", "summit", "willow", "copper",
        "glacier", "saffron", "beacon", "thistle", "marble", "raven",
    ];
    auth.set_server_hint("https://sealbook.example.com".into());
    auth.set_username_hint("alex".into());
    auth.set_has_accounts(true);
    auth.set_phrase_words(strings(
        WORDS
            .iter()
            .enumerate()
            .map(|(index, word)| format!("{}. {word}", index + 1))
            .collect(),
    ));
    auth.set_phrase_intro(
        "Write these 24 words down and keep them somewhere safe. They are the only way back in if you forget your password.".into(),
    );
    auth.set_check_labels(strings(vec![
        "Word 3".into(),
        "Word 11".into(),
        "Word 20".into(),
    ]));
    auth.set_join_code("amber orbit velvet canyon".into());
    if let Some(qr) = crate::auth::qr::image("sealbook-join:amber-orbit-velvet-canyon") {
        auth.set_join_qr(qr);
    }
    auth.set_trust_server("sealbook.example.com:8443".into());
    auth.set_cleartext_server("http://sealbook.example.com:8443".into());
    auth.set_trust_fingerprint(
        "4F:2A:9C:11:E0:7B:3D:58:C6:90:AB:12:7E:44:D1:0F:66:B8:2C:93:5A:E7:01:CD:48:F3:9E:20:BB:71:0A:D5".into(),
    );

    let steps: Vec<(&'static str, AuthStep, bool)> = vec![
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
    ];
    let shots: Vec<_> = [true, false]
        .into_iter()
        .flat_map(|dark| steps.iter().map(move |step| (dark, *step)))
        .collect();
    let weak = ui.as_weak();
    let mut pending: Option<String> = None;
    let mut shots = shots.into_iter();
    let timer = slint::Timer::default();
    // Long enough for each step's entrance animation to finish before the snapshot.
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(1200),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(name) = pending.take() {
                // An off-screen window draws no frames, so its animation clock stands still until moved on by hand.
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, (name, step, error))) = shots.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            let auth = ui.global::<AuthBridge>();
            auth.set_error(if error {
                "Could not reach the server. Check the address and try again.".into()
            } else {
                "".into()
            });
            auth.set_touch_id_ready(name == "unlock-touch-id");
            auth.set_step(step);
            // Conditional elements are built on the first render, which starts their entrance; the next snapshot then shows it finished.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{name}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --overview-shots <dir>` writes the Overview on the demo
/// data, in dark and light, at the default and the narrowest window width.
pub fn overview(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let steps: Vec<(bool, &'static str, f32, f32)> = [true, false]
        .into_iter()
        .flat_map(|dark| {
            [("wide", 1470.0, 812.0), ("narrow", 1100.0, 640.0)]
                .map(|(name, width, height)| (dark, name, width, height))
        })
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut scrolled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(500),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
                // The cards below the fold, once each size has been shot from the top.
                scrolled = !scrolled;
                if scrolled {
                    ui.window()
                        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                            position: slint::LogicalPosition::new(500.0, 400.0),
                            delta_x: 0.0,
                            delta_y: -3000.0,
                        });
                    pending = Some(format!("{name}-scrolled"));
                    return;
                }
            }
            let Some((dark, name, width, height)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            // Back to the top: the last shot left the page scrolled.
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(500.0, 400.0),
                    delta_x: 0.0,
                    delta_y: 3000.0,
                });
            ui.window().set_size(slint::LogicalSize::new(width, height));
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{name}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --calendar-shots <dir>` writes each calendar view, the
/// hover card and the event dialog on the demo data, in dark and light.
pub fn calendar(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{CalendarBridge, DialogKind, Route, ShellBridge};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    const VIEWS: [&str; 9] = [
        "editor", "month", "week", "day", "year", "hover", "dialog", "settings", "data",
    ];
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| VIEWS.into_iter().map(move |view| (dark, view)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(300),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // One beat between a change and its shot, so timers a new view starts have fired.
            if pending.is_some() && !settled {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled = true;
                return;
            }
            settled = false;
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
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
                    let today = jiff::Zoned::now().date().to_string();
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
            // Conditional views are built on the first render.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{view}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --bookmarks-shots <dir>` writes each bookmarks view and
/// dialog on the demo account, in both themes.
pub fn bookmarks(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{BookmarksBridge, Route, ShellBridge};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    const VIEWS: [&str; 12] = [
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
    ];
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| VIEWS.into_iter().map(move |view| (dark, view)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(300),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // One beat between a change and its shot, so a new view has laid out.
            if pending.is_some() && !settled {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled = true;
                return;
            }
            settled = false;
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Bookmarks);
            let bridge = ui.global::<BookmarksBridge>();
            let dialogs = ui.global::<crate::DialogBridge>();
            dialogs.invoke_cancel_confirm();
            dialogs.invoke_close_colour();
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
                _ => {}
            }
            // Conditional views are built on the first render.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{view}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --drive-shots <dir>` writes each Drive view on the demo
/// account, in both themes.
pub fn drive(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{DragBridge, DriveBridge, Route, ShellBridge};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    const VIEWS: [&str; 15] = [
        "top",
        "folder",
        "nested",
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
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| VIEWS.into_iter().map(move |view| (dark, view)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(300),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // One beat between a change and its shot, so a new view has laid out.
            if pending.is_some() && !settled {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled = true;
                return;
            }
            settled = false;
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Drive);
            let bridge = ui.global::<DriveBridge>();
            ui.global::<crate::DialogBridge>().invoke_close_colour();
            // Let go of the last view's drag without dropping it.
            let drag = ui.global::<DragBridge>();
            if !drag.get_id().is_empty() {
                drag.set_id("".into());
                drag.set_target("".into());
                release_pointer(&ui);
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
                "cursor" => bridge.invoke_move_cursor(1),
                // Real pointer events, from the last file onto the Travel folder.
                "drag" => drag_pointer(&ui, (400.0, 276.0), (400.0, 228.0)),
                "grid-drag" => drag_pointer(&ui, (888.0, 163.0), (729.0, 163.0)),
                "info-file" => bridge.invoke_press_row("handbook".into(), false, false),
                "info-folder" => {
                    bridge.invoke_select_view("projects".into());
                    bridge.invoke_move_cursor(1);
                }
                "info-selection" => {
                    bridge.invoke_pick_row("receipts".into(), false);
                    bridge.invoke_pick_row("handbook".into(), false);
                }
                "trash" => bridge.invoke_select_view("trash".into()),
                _ => {}
            }
            // Conditional views are built on the first render.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{view}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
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
    const VIEWS: [&str; 9] = [
        "list",
        "collection",
        "thread",
        "info",
        "find-date",
        "import",
        "import-review",
        "import-instagram",
        "trash",
    ];
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| VIEWS.into_iter().map(move |view| (dark, view)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(300),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // One beat between a change and its shot, so a new view has laid out.
            if pending.is_some() && !settled {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled = true;
                return;
            }
            settled = false;
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Chats);
            let bridge = ui.global::<ChatsBridge>();
            bridge.invoke_close_import();
            bridge.invoke_select_collection("".into());
            bridge.invoke_show_trash(view == "trash");
            if view != "list" && view != "trash" {
                bridge.invoke_select("demo-chat".into());
            }
            if bridge.get_info_open() != (view == "info") {
                bridge.invoke_toggle_info();
            }
            match view {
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
                        .read_chat_export(dir.join("instagram"));
                }
                _ => {}
            }
            // Conditional views are built on the first render.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{view}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --tasks-shots <dir>` writes each tasks view, pane and
/// dialog on the demo account, in both themes.
pub fn tasks(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{Route, ShellBridge, TasksBridge};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    const VIEWS: [&str; 14] = [
        "upnext", "all", "list", "tree", "search", "tag", "read", "new", "edit", "bulk", "due",
        "colour", "confirm", "archived",
    ];
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| VIEWS.into_iter().map(move |view| (dark, view)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(300),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // One beat between a change and its shot, so a new view has laid out.
            if pending.is_some() && !settled {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled = true;
                return;
            }
            settled = false;
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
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
            // Conditional views are built on the first render.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{view}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --notes-shots <dir>` writes each notes view and dialog on
/// the demo data, in dark and light.
pub fn notes(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::{NotesBridge, Route, ShellBridge};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    const VIEWS: [&str; 10] = [
        "overview",
        "search",
        "grid",
        "table",
        "selection",
        "note",
        "rename",
        "notebook",
        "trash",
        "settings",
    ];
    let steps: Vec<(bool, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|dark| VIEWS.into_iter().map(move |view| (dark, view)))
        .collect();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = steps.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = false;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(300),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // One beat between a change and its shot, so a new view has laid out.
            if pending.is_some() && !settled {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled = true;
                return;
            }
            settled = false;
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
            ui.global::<ShellBridge>().set_route(Route::Notes);
            let notes = ui.global::<NotesBridge>();
            notes.invoke_close_dialog();
            notes.invoke_select_view("overview".into());
            match view {
                "search" => notes.invoke_set_search("seminar".into()),
                "grid" => notes.invoke_select_view("teaching".into()),
                "table" | "selection" => {
                    notes.invoke_select_view("teaching".into());
                    notes.invoke_set_table_view(true);
                    if view == "selection" {
                        notes.invoke_pick_note("reading-list".into(), false);
                    } else {
                        notes.invoke_clear_selection();
                    }
                }
                "note" => {
                    notes.invoke_press_note(crate::demo::DEMO_NOTE.into(), false, false);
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
            // Conditional views are built on the first render.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{view}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}

/// `sealbook-desktop --search-shots <dir>` writes the search palette on the
/// demo account in both themes at two sizes.
pub fn search(
    ui: &AppWindow,
    dir: PathBuf,
    controller: &Shared,
) -> Result<(), slint::PlatformError> {
    use crate::SearchBridge;

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    const VIEWS: [&str; 5] = ["empty", "results", "last", "snippet", "none"];
    let mut list = Vec::new();
    for dark in [true, false] {
        for (size, width, height) in [("wide", 1470.0, 812.0), ("narrow", 1100.0, 640.0)] {
            for view in VIEWS {
                list.push((dark, size, width, height, view));
            }
        }
    }
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut steps = list.into_iter();
    let mut pending: Option<String> = None;
    let mut settled = 0;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(200),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            // A few beats between a change and its shot, for layout and the scroll to follow.
            if pending.is_some() && settled < 2 {
                slint::platform::update_timers_and_animations();
                let _ = ui.window().take_snapshot();
                settled += 1;
                return;
            }
            settled = 0;
            if let Some(name) = pending.take() {
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, size, width, height, view)) = steps.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            ui.window().set_size(slint::LogicalSize::new(width, height));
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
            controller.borrow_mut().set_dark(dark);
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
            let _ = ui.window().take_snapshot();
            if view == "last" {
                // The rows have to exist before the highlight moves onto the last.
                slint::platform::update_timers_and_animations();
                bridge.invoke_move_cursor(-1);
            }
            pending = Some(format!(
                "{}-{size}-{view}",
                if dark { "dark" } else { "light" }
            ));
        },
    );
    ui.run()
}

/// `sealbook-desktop --add-device-shots <dir>` writes each stage of the Add
/// device dialog, in dark and light. Nothing reaches a vault or a server.
pub fn add_device(ui: &AppWindow, dir: PathBuf) -> Result<(), slint::PlatformError> {
    use crate::{AddDeviceBridge, AddDeviceStage};

    std::fs::create_dir_all(&dir)
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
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
    let shots: Vec<_> = [true, false]
        .into_iter()
        .flat_map(|dark| steps.iter().map(move |step| (dark, *step)))
        .collect();
    let weak = ui.as_weak();
    let mut pending: Option<String> = None;
    let mut shots = shots.into_iter();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(600),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(name) = pending.take() {
                slint::platform::update_timers_and_animations();
                if let Err(error) = save(&ui, &dir, &name) {
                    eprintln!("{error}");
                }
            }
            let Some((dark, (name, stage, text, error))) = shots.next() else {
                let _ = slint::quit_event_loop();
                return;
            };
            theme::apply(&ui, dark, super::accents::DEFAULT_ACCENT);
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
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{name}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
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
