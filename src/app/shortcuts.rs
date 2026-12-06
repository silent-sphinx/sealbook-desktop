//! Window-wide shortcuts. Slint delivers a key only to the focused item and
//! often nothing has focus, so Cmd/Ctrl+K is read from winit's events.

use std::rc::Rc;
use std::time::Duration;

use slint::winit_030::{winit, EventResult};
use winit::keyboard::{Key, ModifiersState};

use super::controller::{Controller, Shared};

/// Cmd on macOS and Ctrl elsewhere, with `letter` and nothing else held.
fn command(letter: &str, key: &str, held: ModifiersState) -> bool {
    let command = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    held == command && key.eq_ignore_ascii_case(letter)
}

#[derive(Default)]
pub struct Shortcuts {
    held: ModifiersState,
}

impl Shortcuts {
    /// A shortcut is kept from Slint, so the focused field does not act on it too.
    pub fn observe(
        &mut self,
        controller: &Shared,
        event: &winit::event::WindowEvent,
    ) -> EventResult {
        use winit::event::WindowEvent as E;
        match event {
            E::ModifiersChanged(modifiers) => self.held = modifiers.state(),
            E::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state.is_pressed() => {
                if let Key::Character(key) = &event.logical_key {
                    if command("f", key, self.held) {
                        if !event.repeat {
                            soon(controller, Controller::find_in_note);
                        }
                        return EventResult::PreventDefault;
                    }
                    if command("k", key, self.held) {
                        if !event.repeat {
                            soon(controller, Controller::open_search);
                        }
                        return EventResult::PreventDefault;
                    }
                }
            }
            // Dropped files carry no position, so they go to the open folder.
            E::DroppedFile(path) => {
                let path = path.clone();
                soon_with(controller, move |controller| controller.dropped_file(path));
            }
            _ => {}
        }
        EventResult::Propagate
    }
}

/// Deferred, so the window's event hook never reaches into a busy controller.
fn soon(controller: &Shared, act: fn(&mut Controller)) {
    let controller = Rc::downgrade(controller);
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(controller) = controller.upgrade() {
            if let Ok(mut controller) = controller.try_borrow_mut() {
                act(&mut controller);
            }
        }
    });
}

fn soon_with(controller: &Shared, act: impl FnOnce(&mut Controller) + 'static) {
    let controller = Rc::downgrade(controller);
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(controller) = controller.upgrade() {
            if let Ok(mut controller) = controller.try_borrow_mut() {
                act(&mut controller);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMAND: ModifiersState = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };

    #[test]
    fn command_k_opens_search_in_either_case() {
        assert!(command("k", "k", COMMAND));
        assert!(command("k", "K", COMMAND));
    }

    #[test]
    fn another_key_or_extra_modifier_does_not() {
        assert!(!command("k", "j", COMMAND));
        assert!(!command("k", "k", ModifiersState::empty()));
        assert!(!command("k", "k", COMMAND | ModifiersState::SHIFT));
        assert!(!command("k", "k", COMMAND | ModifiersState::ALT));
        assert!(!command(
            "k",
            "k",
            ModifiersState::SUPER | ModifiersState::CONTROL
        ));
    }
}
