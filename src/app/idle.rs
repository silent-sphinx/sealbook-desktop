//! Auto-lock: locks the vault after a stretch with no keyboard, pointer or touch
//! input, warning first. The clock is a plain state machine so it can be tested
//! without a window; `install` feeds it from winit's event hook.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;

use super::click_away::Clicks;
use super::controller::Shared;
use super::secure_input;
use super::shortcuts::Shortcuts;
use crate::{AppWindow, AuthBridge, AuthStep, ShellBridge};

/// The warning starts this long before the lock, or at half the timeout if that is shorter.
const WARNING_LEAD: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_secs(1);

/// Minutes offered in settings; `None` is never.
pub const CHOICES_MINUTES: [Option<u64>; 7] = [
    Some(1),
    Some(5),
    Some(15),
    Some(30),
    Some(60),
    Some(240),
    None,
];
pub const DEFAULT_MINUTES: u64 = 15;

pub fn choice_label(minutes: Option<u64>) -> String {
    match minutes {
        None => "Never".into(),
        Some(minutes) if minutes < 60 => format!("{minutes} min"),
        Some(60) => "1 hour".into(),
        Some(minutes) => format!("{} hours", minutes / 60),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleStatus {
    Active,
    Warning { seconds_left: u64 },
    Expired,
}

pub struct IdleClock {
    timeout: Option<Duration>,
    last: Instant,
    last_wall: SystemTime,
}

impl IdleClock {
    pub fn new(timeout: Option<Duration>, now: Instant, wall: SystemTime) -> Self {
        Self {
            timeout,
            last: now,
            last_wall: wall,
        }
    }

    pub fn set_timeout(&mut self, timeout: Option<Duration>) {
        self.timeout = timeout;
    }

    /// `Instant` stops while a laptop sleeps, so the wall clock is read too: a
    /// machine that slept past the timeout is idle on wake.
    fn idle_for(&self, now: Instant, wall: SystemTime) -> Duration {
        let monotonic = now.saturating_duration_since(self.last);
        let wall = wall.duration_since(self.last_wall).unwrap_or_default();
        monotonic.max(wall)
    }

    pub fn status(&self, now: Instant, wall: SystemTime) -> IdleStatus {
        let Some(timeout) = self.timeout else {
            return IdleStatus::Active;
        };
        let idle = self.idle_for(now, wall);
        if idle >= timeout {
            return IdleStatus::Expired;
        }
        let lead = WARNING_LEAD.min(timeout / 2);
        let left = timeout - idle;
        if left <= lead {
            // Round up so the last second reads 1, never 0.
            IdleStatus::Warning {
                seconds_left: left.as_millis().div_ceil(1000) as u64,
            }
        } else {
            IdleStatus::Active
        }
    }

    /// Input arrived. Once the timeout has passed it no longer counts: the focus
    /// event that follows a wake from sleep must not rescue the session.
    pub fn activity(&mut self, now: Instant, wall: SystemTime) {
        if self.status(now, wall) != IdleStatus::Expired {
            self.reset(now, wall);
        }
    }

    pub fn reset(&mut self, now: Instant, wall: SystemTime) {
        self.last = now;
        self.last_wall = wall;
    }
}

pub fn timeout_from_minutes(minutes: Option<u64>) -> Option<Duration> {
    minutes.map(|minutes| Duration::from_secs(minutes * 60))
}

fn is_activity(event: &winit::event::WindowEvent) -> bool {
    use winit::event::WindowEvent as E;
    matches!(
        event,
        E::KeyboardInput { .. }
            | E::Ime(_)
            | E::ModifiersChanged(_)
            | E::CursorMoved { .. }
            | E::MouseInput { .. }
            | E::MouseWheel { .. }
            | E::Touch(_)
            | E::Focused(true)
    )
}

/// Keeps the clock running for the life of the window. Owns the window's single
/// winit hook slot, so anything else that needs raw events has to go through here.
pub struct Idle {
    clock: Rc<RefCell<IdleClock>>,
    /// The timeout was given at start, for testing, and outranks the setting.
    fixed: bool,
    _ticker: slint::Timer,
}

impl Idle {
    pub fn timeout_changed(&self, timeout: Option<Duration>) {
        if !self.fixed {
            self.clock.borrow_mut().set_timeout(timeout);
        }
    }
}

pub fn install(ui: &AppWindow, controller: &Shared, fixed: Option<Duration>) -> Idle {
    let clock = Rc::new(RefCell::new(IdleClock::new(
        fixed.or_else(|| timeout_from_minutes(Some(DEFAULT_MINUTES))),
        Instant::now(),
        SystemTime::now(),
    )));

    // The hook only records the OS theme; the timer applies it, so a window event
    // never reaches into the controller while the controller is borrowed.
    let os_theme = Rc::new(Cell::new(None));
    let (hook_clock, hook_theme) = (Rc::clone(&clock), Rc::clone(&os_theme));
    let (weak, mut clicks) = (ui.as_weak(), Clicks::default());
    let (mut shortcuts, hook_controller) = (Shortcuts::default(), Rc::clone(controller));
    let secure = secure_input::install(ui);
    ui.window().on_winit_window_event(move |window, event| {
        clicks.observe(&weak, window, event);
        if is_activity(event) {
            hook_clock
                .borrow_mut()
                .activity(Instant::now(), SystemTime::now());
        }
        if let winit::event::WindowEvent::Focused(focused) = event {
            secure.window_focused(*focused);
        }
        if let winit::event::WindowEvent::ThemeChanged(theme) = event {
            hook_theme.set(Some(*theme == winit::window::Theme::Dark));
        }
        shortcuts.observe(&hook_controller, event)
    });

    let ticker = slint::Timer::default();
    let (weak, controller, tick_clock) = (ui.as_weak(), Rc::clone(controller), Rc::clone(&clock));
    ticker.start(slint::TimerMode::Repeated, TICK, move || {
        let Some(ui) = weak.upgrade() else { return };
        if let Some(dark) = os_theme.take() {
            controller.borrow_mut().system_theme_changed(dark);
        }
        let (now, wall) = (Instant::now(), SystemTime::now());
        let shell = ui.global::<ShellBridge>();
        // Only a signed-in session can time out. Starting the count fresh on sign-in
        // stops a long wait on the sign-in screen from locking the vault at once.
        if ui.global::<AuthBridge>().get_step() != AuthStep::Main {
            tick_clock.borrow_mut().reset(now, wall);
            shell.set_idle_warning("".into());
            return;
        }
        let status = tick_clock.borrow().status(now, wall);
        match status {
            IdleStatus::Active => shell.set_idle_warning("".into()),
            IdleStatus::Warning { seconds_left } => {
                shell.set_idle_warning(warning_text(seconds_left).into());
            }
            IdleStatus::Expired => {
                shell.set_idle_warning("".into());
                tick_clock.borrow_mut().reset(now, wall);
                controller.borrow_mut().lock();
            }
        }
    });

    Idle {
        clock,
        fixed: fixed.is_some(),
        _ticker: ticker,
    }
}

fn warning_text(seconds_left: u64) -> String {
    let unit = if seconds_left == 1 {
        "second"
    } else {
        "seconds"
    };
    format!("Locking in {seconds_left} {unit}. Move the mouse or press a key to stay signed in.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(timeout_secs: u64) -> (IdleClock, Instant, SystemTime) {
        let (now, wall) = (Instant::now(), SystemTime::now());
        (
            IdleClock::new(Some(Duration::from_secs(timeout_secs)), now, wall),
            now,
            wall,
        )
    }

    fn after(now: Instant, wall: SystemTime, secs: u64) -> (Instant, SystemTime) {
        let by = Duration::from_secs(secs);
        (now + by, wall + by)
    }

    #[test]
    fn labels_read_naturally() {
        let labels: Vec<String> = CHOICES_MINUTES.iter().map(|m| choice_label(*m)).collect();
        assert_eq!(
            labels,
            ["1 min", "5 min", "15 min", "30 min", "1 hour", "4 hours", "Never"]
        );
    }

    #[test]
    fn warns_then_expires() {
        let (clock, now, wall) = clock(300);
        let at = |secs| {
            let (now, wall) = after(now, wall, secs);
            clock.status(now, wall)
        };
        assert_eq!(at(0), IdleStatus::Active);
        assert_eq!(at(269), IdleStatus::Active);
        assert_eq!(at(270), IdleStatus::Warning { seconds_left: 30 });
        assert_eq!(at(299), IdleStatus::Warning { seconds_left: 1 });
        assert_eq!(at(300), IdleStatus::Expired);
    }

    #[test]
    fn short_timeouts_warn_for_half_their_length() {
        let (clock, now, wall) = clock(10);
        let (n, w) = after(now, wall, 4);
        assert_eq!(clock.status(n, w), IdleStatus::Active);
        let (n, w) = after(now, wall, 5);
        assert_eq!(clock.status(n, w), IdleStatus::Warning { seconds_left: 5 });
    }

    #[test]
    fn activity_restarts_the_count_and_clears_the_warning() {
        let (mut clock, now, wall) = clock(300);
        let (n, w) = after(now, wall, 280);
        assert!(matches!(clock.status(n, w), IdleStatus::Warning { .. }));
        clock.activity(n, w);
        assert_eq!(clock.status(n, w), IdleStatus::Active);
        let (n, w) = after(n, w, 100);
        assert_eq!(clock.status(n, w), IdleStatus::Active);
    }

    #[test]
    fn activity_after_the_timeout_does_not_rescue_the_session() {
        let (mut clock, now, wall) = clock(300);
        let (n, w) = after(now, wall, 400);
        clock.activity(n, w);
        assert_eq!(clock.status(n, w), IdleStatus::Expired);
    }

    #[test]
    fn sleep_counts_through_the_wall_clock() {
        let (clock, now, wall) = clock(300);
        // The monotonic clock barely moved, the wall clock jumped an hour.
        let status = clock.status(
            now + Duration::from_secs(2),
            wall + Duration::from_secs(3600),
        );
        assert_eq!(status, IdleStatus::Expired);
    }

    #[test]
    fn a_wall_clock_set_backwards_is_ignored() {
        let (clock, now, wall) = clock(300);
        let status = clock.status(
            now + Duration::from_secs(10),
            wall - Duration::from_secs(600),
        );
        assert_eq!(status, IdleStatus::Active);
    }

    #[test]
    fn never_does_not_expire() {
        let (mut clock, now, wall) = clock(300);
        clock.set_timeout(None);
        let (n, w) = after(now, wall, 100_000);
        assert_eq!(clock.status(n, w), IdleStatus::Active);
    }
}
