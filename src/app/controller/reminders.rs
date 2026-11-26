//! Runs the reminder scheduler: fills its queue from the unlocked model and
//! raises what falls due, locked or not.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use jiff::Timestamp;
use slint::ComponentHandle;

use super::{Controller, Shared, Source};
use crate::calendar::reminders::{notify, Scheduler};
use crate::{Route, ShellBridge};

/// How often due reminders are looked for.
const TICK: Duration = Duration::from_secs(10);

pub struct Reminders {
    scheduler: Scheduler,
    /// False while locked, when the model is empty and must not refill the queue.
    unlocked: bool,
    timer: slint::Timer,
}

impl Reminders {
    pub fn new() -> Self {
        Self {
            scheduler: Scheduler::new(Timestamp::now()),
            unlocked: false,
            timer: slint::Timer::default(),
        }
    }

    pub fn unlocked(&mut self) {
        self.unlocked = true;
    }

    pub fn locked(&mut self) {
        self.unlocked = false;
    }

    pub fn clear(&mut self) {
        self.scheduler.clear();
    }
}

impl Controller {
    pub(super) fn refill_reminders(&mut self) {
        if !self.reminders.unlocked {
            return;
        }
        let Source::Live(vault) = &self.source else {
            return;
        };
        let vault = vault.clone();
        let hidden = sealbook_vault::trash::hidden(&vault);
        let calendars: Vec<_> = vault
            .calendars()
            .filter(|c| !hidden.contains(&c.id))
            .collect();
        let events = vault.events().filter(|e| !hidden.contains(&e.id));
        let timezone = self.calendar.prefs.zone();
        self.reminders
            .scheduler
            .refill(events, &calendars, Timestamp::now(), &timezone);
    }

    fn reminder_tick(&mut self) {
        let due = self.reminders.scheduler.poll(Timestamp::now());
        if self.calendar.prefs.notifications {
            for alert in due {
                #[cfg(debug_assertions)]
                println!(
                    "reminder: {} ({}){}",
                    alert.title,
                    alert.body,
                    if self.reminders.unlocked {
                        ""
                    } else {
                        " while locked"
                    }
                );
                notify(alert.title, alert.body);
            }
        }
        // The queue reaches a week ahead, so it rolls forward as time passes.
        self.refill_reminders();
        // The now line and "today" follow the clock.
        let on_calendar = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<ShellBridge>().get_route() == Route::Calendar);
        if on_calendar {
            self.refresh_calendar();
        }
    }
}

pub(super) fn wire(controller: &Shared) {
    let weak = Rc::downgrade(controller);
    controller
        .borrow()
        .reminders
        .timer
        .start(slint::TimerMode::Repeated, TICK, move || {
            let Some(shared) = weak.upgrade() else { return };
            let shared: Rc<RefCell<Controller>> = shared;
            // A tick that lands while the controller is busy waits for the next.
            let borrowed = shared.try_borrow_mut();
            if let Ok(mut controller) = borrowed {
                controller.reminder_tick();
            }
        });
}
