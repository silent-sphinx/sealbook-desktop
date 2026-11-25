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
    auth.set_trust_fingerprint(
        "4F:2A:9C:11:E0:7B:3D:58:C6:90:AB:12:7E:44:D1:0F:66:B8:2C:93:5A:E7:01:CD:48:F3:9E:20:BB:71:0A:D5".into(),
    );

    let steps: Vec<(&'static str, AuthStep, bool)> = vec![
        ("unlock", AuthStep::Unlock, false),
        ("signin", AuthStep::Signin, false),
        ("signin-error", AuthStep::Signin, true),
        ("register", AuthStep::Register, false),
        ("recover", AuthStep::Recover, false),
        ("joinwait", AuthStep::Joinwait, false),
        ("joinpassword", AuthStep::Joinpassword, false),
        ("trust", AuthStep::Trust, false),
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
            auth.set_step(step);
            // Conditional elements are built on the first render, which starts their entrance; the next snapshot then shows it finished.
            let _ = ui.window().take_snapshot();
            pending = Some(format!("{}-{name}", if dark { "dark" } else { "light" }));
        },
    );
    ui.run()
}
