//! Window-wide shortcuts. Slint delivers a key only to the focused item and
//! often nothing has focus, so Cmd/Ctrl+K is read from winit's events.

use std::rc::Rc;
use std::time::Duration;

use slint::winit_030::{winit, EventResult};
use winit::keyboard::{Key, ModifiersState};

use super::controller::Shared;

/// Cmd on macOS and Ctrl elsewhere, with K and nothing else held.
fn opens_search(key: &str, held: ModifiersState) -> bool {
    let command = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    held == command && key.eq_ignore_ascii_case("k")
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
                    if opens_search(key, self.held) {
                        if !event.repeat {
                            open_search_soon(controller);
                        }
                        return EventResult::PreventDefault;
                    }
                }
            }
            _ => {}
        }
        EventResult::Propagate
    }
}

/// Deferred, so the window's event hook never reaches into a busy controller.
fn open_search_soon(controller: &Shared) {
    let controller = Rc::downgrade(controller);
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(controller) = controller.upgrade() {
            if let Ok(mut controller) = controller.try_borrow_mut() {
                controller.open_search();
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
        assert!(opens_search("k", COMMAND));
        assert!(opens_search("K", COMMAND));
    }

    #[test]
    fn another_key_or_extra_modifier_does_not() {
        assert!(!opens_search("j", COMMAND));
        assert!(!opens_search("k", ModifiersState::empty()));
        assert!(!opens_search("k", COMMAND | ModifiersState::SHIFT));
        assert!(!opens_search("k", COMMAND | ModifiersState::ALT));
        assert!(!opens_search(
            "k",
            ModifiersState::SUPER | ModifiersState::CONTROL
        ));
    }
}
