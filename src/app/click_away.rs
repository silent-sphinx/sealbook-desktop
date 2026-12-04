//! Reports where each click started, so a search box can close when one lands
//! elsewhere. Slint tells an element nothing about clicks outside it, so this
//! reads winit's events.

use std::rc::Rc;

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;

use super::controller::Shared;
use super::input_drag;
use super::shortcuts::Shortcuts;
use crate::{AppWindow, ShellBridge};

/// A click is reported on release: closing the box moves its neighbours, and doing
/// that on the press would slide a button out from under the pointer.
#[derive(Default)]
pub struct Clicks {
    cursor: (f32, f32),
    pressed_at: Option<(f32, f32)>,
}

impl Clicks {
    fn moved(&mut self, x: f32, y: f32) {
        self.cursor = (x, y);
    }

    fn pressed(&mut self) {
        self.pressed_at = Some(self.cursor);
    }

    /// Where the finished click started, so a drag out of a box still counts as inside it.
    fn released(&mut self) -> Option<(f32, f32)> {
        self.pressed_at.take()
    }

    pub fn observe(
        &mut self,
        ui: &slint::Weak<AppWindow>,
        window: &slint::Window,
        event: &winit::event::WindowEvent,
    ) {
        use winit::event::{ElementState, WindowEvent as E};
        match event {
            E::CursorMoved { position, .. } => {
                let scale = window.scale_factor();
                self.moved(position.x as f32 / scale, position.y as f32 / scale);
                if let Some(ui) = ui.upgrade() {
                    input_drag::moved(&ui, self.cursor.0, self.cursor.1);
                }
            }
            E::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                self.pressed();
                if let (winit::event::MouseButton::Left, Some(ui)) = (button, ui.upgrade()) {
                    input_drag::pressed(&ui, self.cursor.0, self.cursor.1);
                }
            }
            E::MouseInput {
                state: ElementState::Released,
                ..
            } => {
                if let Some(ui) = ui.upgrade() {
                    input_drag::released(&ui);
                }
                if let (Some((x, y)), Some(ui)) = (self.released(), ui.upgrade()) {
                    let shell = ui.global::<ShellBridge>();
                    shell.set_click_x(x);
                    shell.set_click_y(y);
                    // Last, as this is the one watched.
                    shell.set_click_count(shell.get_click_count().wrapping_add(1));
                }
            }
            _ => {}
        }
    }
}

/// For a session with no idle lock. The window has one hook slot, so with an idle
/// lock `idle::install` takes it and feeds [`Clicks`] and [`Shortcuts`] itself.
pub fn install(ui: &AppWindow, controller: &Shared) {
    let weak = ui.as_weak();
    let controller = Rc::clone(controller);
    let (mut clicks, mut shortcuts) = (Clicks::default(), Shortcuts::default());
    ui.window().on_winit_window_event(move |window, event| {
        clicks.observe(&weak, window, event);
        shortcuts.observe(&controller, event)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_is_reported_once_from_where_it_started() {
        let mut clicks = Clicks::default();
        clicks.moved(10.0, 20.0);
        clicks.pressed();
        clicks.moved(300.0, 20.0);
        assert_eq!(clicks.released(), Some((10.0, 20.0)));
        assert_eq!(clicks.released(), None);
    }
}
