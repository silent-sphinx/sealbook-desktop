//! Keeps other programs from reading the keys while a password, recovery phrase
//! or pairing code is typed, through macOS's secure event input.
//!
//! It covers the whole system for as long as it is on, so it is held only while
//! this window has the keyboard, and only on a short lease that the focused field
//! renews. A field that is removed, by a lock or a closing dialog, just stops
//! renewing.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

use crate::{AppWindow, SecretInputBridge};

/// Several times the interval in secret-focus.slint, so a busy moment does not end it.
const LEASE: Duration = Duration::from_secs(1);

trait Switch {
    /// Whether it took effect.
    fn enable(&self) -> bool;
    fn disable(&self);
}

struct State {
    switch: Box<dyn Switch>,
    window_focused: bool,
    leased: bool,
    /// macOS counts the calls, so each enable needs exactly one disable.
    on: bool,
}

impl State {
    fn update(&mut self) {
        let wanted = self.window_focused && self.leased;
        if wanted && !self.on {
            self.on = self.switch.enable();
        } else if !wanted && self.on {
            self.switch.disable();
            self.on = false;
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.leased = false;
        self.update();
    }
}

#[derive(Clone)]
pub struct SecureInput(Rc<RefCell<State>>);

impl SecureInput {
    pub fn window_focused(&self, focused: bool) {
        let mut state = self.0.borrow_mut();
        state.window_focused = focused;
        state.update();
    }

    fn set_leased(&self, leased: bool) {
        let mut state = self.0.borrow_mut();
        state.leased = leased;
        state.update();
    }
}

pub fn install(ui: &AppWindow) -> SecureInput {
    install_with(ui, Box::new(System))
}

fn install_with(ui: &AppWindow, switch: Box<dyn Switch>) -> SecureInput {
    let secure = SecureInput(Rc::new(RefCell::new(State {
        switch,
        window_focused: false,
        leased: false,
        on: false,
    })));
    let (held, lease) = (secure.clone(), slint::Timer::default());
    ui.global::<SecretInputBridge>().on_typing(move || {
        held.set_leased(true);
        let held = held.clone();
        lease.start(slint::TimerMode::SingleShot, LEASE, move || {
            held.set_leased(false);
        });
    });
    secure
}

struct System;

#[cfg(target_os = "macos")]
impl Switch for System {
    fn enable(&self) -> bool {
        // SAFETY: takes nothing, and is called on the main thread.
        unsafe { EnableSecureEventInput() == 0 }
    }

    fn disable(&self) {
        // SAFETY: as above, and only after an enable that worked.
        unsafe {
            DisableSecureEventInput();
        }
    }
}

#[cfg(target_os = "macos")]
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

#[cfg(not(target_os = "macos"))]
impl Switch for System {
    fn enable(&self) -> bool {
        false
    }

    fn disable(&self) {}
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use slint::platform::software_renderer::MinimalSoftwareWindow;
    use slint::platform::WindowEvent;

    use super::*;
    use crate::app::controller::lock_tests::{advance_time, draw, headless_window};
    use crate::{AuthBridge, AuthStep};

    /// Counts as macOS does: enables less disables.
    struct Counter(Rc<Cell<i32>>);

    impl Switch for Counter {
        fn enable(&self) -> bool {
            self.0.set(self.0.get() + 1);
            true
        }

        fn disable(&self) {
            self.0.set(self.0.get() - 1);
        }
    }

    struct Screen {
        window: Rc<MinimalSoftwareWindow>,
        ui: AppWindow,
        secure: SecureInput,
        count: Rc<Cell<i32>>,
    }

    fn at(step: AuthStep) -> Screen {
        let (window, ui) = headless_window();
        let count = Rc::new(Cell::new(0));
        let secure = install_with(&ui, Box::new(Counter(Rc::clone(&count))));
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(1200, 800));
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        secure.window_focused(true);
        let screen = Screen {
            window,
            ui,
            secure,
            count,
        };
        screen.go(step);
        screen
    }

    impl Screen {
        fn go(&self, step: AuthStep) {
            self.ui.global::<AuthBridge>().set_step(step);
            draw(&self.window);
            self.wait(Duration::from_millis(50));
        }

        /// In small steps, as a real event loop would.
        fn wait(&self, time: Duration) {
            let step = Duration::from_millis(50);
            for _ in 0..time.as_millis().div_ceil(step.as_millis()) {
                advance_time(step);
            }
        }
    }

    #[test]
    fn it_is_held_once_for_as_long_as_a_password_field_has_the_keyboard() {
        let screen = at(AuthStep::Unlock);
        screen.wait(Duration::from_millis(100));
        assert_eq!(screen.count.get(), 1);
        screen.wait(LEASE * 5);
        assert_eq!(screen.count.get(), 1);
    }

    #[test]
    fn a_field_removed_while_it_has_the_keyboard_lets_go() {
        let screen = at(AuthStep::Unlock);
        screen.wait(LEASE);
        assert_eq!(screen.count.get(), 1);
        screen.go(AuthStep::Main);
        screen.wait(LEASE + Duration::from_millis(100));
        assert_eq!(screen.count.get(), 0);
    }

    #[test]
    fn another_window_taking_the_keyboard_ends_it_at_once() {
        let screen = at(AuthStep::Unlock);
        screen.wait(LEASE);
        screen.secure.window_focused(false);
        assert_eq!(screen.count.get(), 0);
        screen.wait(LEASE);
        assert_eq!(screen.count.get(), 0);
        screen.secure.window_focused(true);
        screen.wait(LEASE);
        assert_eq!(screen.count.get(), 1);
    }

    #[test]
    fn typing_back_words_of_the_phrase_is_covered() {
        let screen = at(AuthStep::Check);
        screen.wait(LEASE);
        assert_eq!(screen.count.get(), 1);
    }

    #[test]
    fn a_field_that_is_no_secret_leaves_it_off() {
        let screen = at(AuthStep::Server);
        screen.wait(LEASE);
        assert_eq!(screen.count.get(), 0);
    }

    #[test]
    fn dropping_it_lets_go() {
        let count = Rc::new(Cell::new(0));
        let mut state = State {
            switch: Box::new(Counter(Rc::clone(&count))),
            window_focused: true,
            leased: true,
            on: false,
        };
        state.update();
        state.update();
        assert_eq!(count.get(), 1);
        drop(state);
        assert_eq!(count.get(), 0);
    }
}
