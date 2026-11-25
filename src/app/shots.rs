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
