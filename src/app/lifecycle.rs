//! Closing and quitting. On macOS the close button leaves Sealbook running in
//! the Dock, and Quit is what ends it.

use sealbook_vault::VaultHandle;

use super::controller::{phrase_print, Shared};

/// Saves what is still in the editor, takes the recovery phrase off the
/// clipboard and the disk, and stops the vault. Safe to call twice.
pub fn finish(controller: &Shared, vault: Option<&VaultHandle>) {
    phrase_print::remove_written();
    match controller.try_borrow_mut() {
        Ok(mut controller) => {
            controller.forget_copied_phrase();
            if vault.is_some() {
                controller.save_open_note();
                controller.keep_drafts();
            }
        }
        Err(_) => {
            eprintln!("could not save the open note or clear the clipboard: the app was busy")
        }
    }
    if let Some(vault) = vault {
        vault.shutdown();
    }
}

#[cfg(target_os = "macos")]
pub use macos::install;

#[cfg(not(target_os = "macos"))]
pub fn install(_ui: &crate::AppWindow, _controller: &Shared, _vault: Option<VaultHandle>) {}

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationWillTerminateNotification};
    use objc2_foundation::{NSNotification, NSNotificationCenter};
    use sealbook_vault::VaultHandle;
    use slint::winit_030::{winit, WinitWindowAccessor};
    use slint::{CloseRequestResponse, ComponentHandle};

    use super::Shared;
    use crate::AppWindow;

    /// Long enough for the window to finish leaving full screen.
    const FULLSCREEN_EXIT: Duration = Duration::from_secs(1);

    pub fn install(ui: &AppWindow, controller: &Shared, vault: Option<VaultHandle>) {
        hide_on_close(ui, controller);
        finish_on_quit(controller, vault);
    }

    /// Hides the whole app, as Command-H does, because macOS then brings the
    /// window back on a Dock click without a delegate of our own (winit owns it).
    fn hide_on_close(ui: &AppWindow, controller: &Shared) {
        let (weak, controller) = (ui.as_weak(), Rc::clone(controller));
        ui.window().on_close_requested(move || {
            {
                let mut controller = controller.borrow_mut();
                controller.save_open_note();
                controller.stop_scanning();
            }
            let was_fullscreen = weak.upgrade().and_then(|ui| {
                ui.window().with_winit_window(|window| {
                    let fullscreen = window.fullscreen().is_some();
                    if fullscreen {
                        window.set_fullscreen(None::<winit::window::Fullscreen>);
                    }
                    fullscreen
                })
            });
            // AppKit will not hide an app whose window is still full screen.
            if was_fullscreen == Some(true) {
                slint::Timer::single_shot(FULLSCREEN_EXIT, hide_app);
            } else {
                hide_app();
            }
            CloseRequestResponse::KeepWindowShown
        });
    }

    fn hide_app() {
        if let Some(main_thread) = MainThreadMarker::new() {
            NSApplication::sharedApplication(main_thread).hide(None);
        }
    }

    /// Quit ends the process without returning from the event loop, so the
    /// clean-up that follows the loop in `main` would never run.
    fn finish_on_quit(controller: &Shared, vault: Option<VaultHandle>) {
        let controller = Rc::clone(controller);
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            super::finish(&controller, vault.as_ref());
        });
        // SAFETY: with no queue the block runs on the posting thread, and AppKit
        // posts this notification on the main thread, where the controller lives.
        // The centre keeps the observer for the life of the process.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSApplicationWillTerminateNotification),
                None,
                None,
                &block,
            );
        }
    }
}
