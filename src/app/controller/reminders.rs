//! Runs the reminder scheduler: fills its queue from the unlocked model and
//! raises what falls due, locked or not.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use slint::ComponentHandle;

use super::{Controller, Shared, Source};
use crate::calendar::reminders::{
    clear_shown, date_alerts, notify, Scheduler, CONTACT_TARGET, HORIZON,
};
use crate::contacts::model::{hidden_books, ViewState};
use crate::{Route, ShellBridge};

/// How often due reminders are looked for.
const TICK: Duration = Duration::from_secs(10);

/// How long a click made on the lock screen stays good for. A later unlock is
/// not the person coming back for that reminder.
const CLICK_LIFE: Duration = Duration::from_secs(10 * 60);

pub struct Reminders {
    scheduler: Scheduler,
    /// False while locked, when the model is empty and must not refill the queue.
    unlocked: bool,
    timer: slint::Timer,
    /// The event of a reminder clicked while locked, and when.
    pub(super) clicked: Option<(String, Instant)>,
}

impl Reminders {
    pub fn new() -> Self {
        Self {
            scheduler: Scheduler::new(Timestamp::now()),
            unlocked: false,
            clicked: None,
            timer: slint::Timer::default(),
        }
    }

    pub fn unlocked(&mut self) {
        self.unlocked = true;
    }

    pub fn locked(&mut self) {
        self.unlocked = false;
        self.scheduler.forget_titles();
        clear_shown();
    }

    pub fn clear(&mut self) {
        self.scheduler.clear();
        self.clicked = None;
    }
}

impl Controller {
    pub(super) fn reminder_clicked(&mut self, event_id: String) {
        if let Some(ui) = self.ui.upgrade() {
            raise(&ui);
        }
        if self.reminders.unlocked {
            self.show_reminder_event(&event_id);
        } else {
            self.reminders.clicked = Some((event_id, Instant::now()));
        }
    }

    /// Opens the event of a reminder clicked while locked, now that the model is back.
    pub(super) fn open_pending_reminder(&mut self) {
        if !self.reminders.unlocked {
            return;
        }
        let Some((event_id, at)) = self.reminders.clicked.take() else {
            return;
        };
        if at.elapsed() <= CLICK_LIFE {
            self.show_reminder_event(&event_id);
        }
    }

    fn show_reminder_event(&mut self, target: &str) {
        match target.strip_prefix(CONTACT_TARGET) {
            Some(contact) => self.open_overview_contact(contact),
            None => {
                self.with_shell(|shell| shell.set_route(Route::Calendar));
                self.focus_event(target);
            }
        }
    }

    pub(super) fn refill_reminders(&mut self) {
        if !self.reminders.unlocked {
            return;
        }
        let Source::Live(vault) = &self.source else {
            return;
        };
        let hidden = vault.hidden();
        let calendars: Vec<_> = vault
            .calendars()
            .filter(|c| !hidden.contains(&c.id))
            .collect();
        let events = vault.events().filter(|e| !hidden.contains(&e.id));
        let timezone = self.calendar.prefs.zone();
        let now = Timestamp::now();
        self.reminders
            .scheduler
            .refill(events, &calendars, now, &timezone);
        let prefs = &self.calendar.prefs;
        if prefs.date_reminders {
            // Cards in an archived or hidden address book stay quiet, as they
            // are left out of the Overview's dates.
            let books: Vec<_> = vault.address_books().collect();
            let away = hidden_books(&books, &ViewState::default());
            let alerts = date_alerts(
                vault
                    .contacts()
                    .filter(|card| !hidden.contains(&card.id))
                    .filter(|card| !away.contains(&card.address_book_id)),
                self.reminders.scheduler.checked(),
                now.checked_add(HORIZON).unwrap_or(now),
                &timezone,
                prefs.date_lead_days,
                prefs.date_minutes,
            );
            self.reminders.scheduler.add(alerts);
        }
    }

    fn reminder_tick(&mut self) {
        let due = self.reminders.scheduler.poll(Timestamp::now());
        let prefs = &self.calendar.prefs;
        for alert in due {
            let wanted = if alert.contact.is_some() {
                prefs.date_reminders
            } else {
                prefs.notifications
            };
            if !wanted {
                continue;
            }
            #[cfg(debug_assertions)]
            println!(
                "reminder: {} ({}){}",
                alert.notice(self.reminders.unlocked).0,
                alert.body,
                if self.reminders.unlocked {
                    ""
                } else {
                    " while locked"
                }
            );
            let (title, body) = alert.notice(self.reminders.unlocked);
            notify(title, body, alert.target(), alert.key.1);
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

/// Un-minimises the window and asks for the keyboard focus.
fn raise(ui: &crate::AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().with_winit_window(|window| {
        window.set_minimized(false);
        window.focus_window();
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sealbook_core::{CorePayloadKind, LocalObject, LocalVault, Outbox};
    use sealbook_vault::{Change, ChangeKind, ChangeSet, VaultEvent, VaultModel};

    use super::*;
    use crate::app::controller::lock_tests::headless_window;
    use crate::contacts::model::ViewState;

    fn with_an_event_in_an_hour() -> VaultModel {
        let start = Timestamp::now() + jiff::SignedDuration::from_hours(1);
        let event = LocalObject {
            id: "e".into(),
            content_type: "application/json".into(),
            revision: 1,
            tombstone: false,
            payload: serde_json::json!({"@type": "CalendarEvent", "title": "Dentist",
                "start": start.to_string(), "alerts": [{"minutesBefore": 0}]})
            .to_string(),
        };
        let vault = LocalVault {
            version: 1,
            latest_revision: 1,
            key_epoch: 1,
            objects: vec![event],
        };
        VaultModel::rebuild(&vault, &Outbox::default())
    }

    fn with_a_birthday_in_two_days() -> VaultModel {
        with_a_birthday_in_a_book(None)
    }

    /// A card with a birthday in two days, filed in `book` when it is given, which
    /// is a book as the store holds it: its id and the fields it is stored with.
    fn with_a_birthday_in_a_book(book: Option<(&str, serde_json::Value)>) -> VaultModel {
        let day = jiff::ZonedDateTime::now()
            .date()
            .checked_add(jiff::Span::new().days(2))
            .unwrap();
        let draft = sealbook_core::CoreContactDraft {
            name: "Ada Lovelace".into(),
            dates: vec![sealbook_core::CoreContactDate {
                kind: sealbook_core::CoreContactDateKind::Birthday,
                label: None,
                date: format!("--{:02}-{:02}", day.month(), day.day()),
                extra: None,
            }],
            address_book_id: book
                .as_ref()
                .map_or_else(String::new, |(id, _)| (*id).into()),
            ..Default::default()
        };
        let card = LocalObject {
            id: "c".into(),
            content_type: "application/jscontact+json".into(),
            revision: 1,
            tombstone: false,
            payload: sealbook_core::contact_write(&draft, "2026-01-01T00:00:00Z").unwrap(),
        };
        let mut objects = vec![card];
        if let Some((id, fields)) = book {
            let mut payload = serde_json::json!({"@type": "AddressBook", "version": 1, "name": id});
            payload
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            objects.push(LocalObject {
                id: id.into(),
                content_type: "application/json".into(),
                revision: 1,
                tombstone: false,
                payload: payload.to_string(),
            });
        }
        let vault = LocalVault {
            version: 1,
            latest_revision: 1,
            key_epoch: 1,
            objects,
        };
        VaultModel::rebuild(&vault, &Outbox::default())
    }

    fn snapshot(model: VaultModel, changed: Option<CorePayloadKind>) -> VaultEvent {
        VaultEvent::Snapshot {
            model: Arc::new(model),
            changes: ChangeSet {
                everything: changed.is_none(),
                changes: changed
                    .into_iter()
                    .map(|kind| Change {
                        id: "e".into(),
                        kind,
                        change: ChangeKind::Removed,
                    })
                    .collect(),
            },
            pending: 0,
            failed: 0,
        }
    }

    #[test]
    fn the_queue_is_refilled_only_when_events_or_calendars_change() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Live(Default::default()),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.on_vault_event(snapshot(with_an_event_in_an_hour(), None));
        assert_eq!(controller.reminders.scheduler.queued(), 1);

        let note = Some(CorePayloadKind::Note);
        controller.on_vault_event(snapshot(VaultModel::default(), note));
        assert_eq!(controller.reminders.scheduler.queued(), 1);

        let event = Some(CorePayloadKind::CalendarEvent);
        controller.on_vault_event(snapshot(VaultModel::default(), event));
        assert_eq!(controller.reminders.scheduler.queued(), 0);
    }

    #[test]
    fn a_birthday_is_queued_only_while_date_reminders_are_on() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Live(Default::default()),
            None,
            None,
            ViewState::default(),
            false,
        );
        let contact = Some(CorePayloadKind::Contact);
        controller.on_vault_event(snapshot(with_a_birthday_in_two_days(), contact));
        assert_eq!(controller.reminders.scheduler.queued(), 0, "off by default");

        controller.calendar.prefs.date_reminders = true;
        controller.set_date_lead(1);
        assert_eq!(controller.reminders.scheduler.queued(), 1);

        controller.set_date_reminders(false);
        assert_eq!(controller.reminders.scheduler.queued(), 0);
    }

    #[test]
    fn a_birthday_in_an_archived_or_hidden_address_book_stays_quiet() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Live(Default::default()),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.calendar.prefs.date_reminders = true;
        let contact = Some(CorePayloadKind::Contact);
        for (fields, queued) in [
            (serde_json::json!({}), 1),
            (serde_json::json!({"archived": true}), 0),
            (serde_json::json!({"hideFromAll": true}), 0),
        ] {
            let model = with_a_birthday_in_a_book(Some(("book", fields.clone())));
            controller.on_vault_event(snapshot(model, contact));
            assert_eq!(controller.reminders.scheduler.queued(), queued, "{fields}");
        }
    }

    #[test]
    fn a_lock_drops_the_titles_from_the_queue() {
        let started: Timestamp = "2026-11-05T08:00:00Z".parse().unwrap();
        let event = sealbook_core::event_parse(
            "e",
            &serde_json::json!({"title": "divorce lawyer", "start": "2026-11-05T09:00:00Z",
                "alerts": [{"minutesBefore": 0}]})
            .to_string(),
        );
        let mut reminders = Reminders::new();
        reminders.scheduler = Scheduler::new(started);
        reminders.unlocked();
        reminders.scheduler.refill([&event], &[], started, "UTC");

        reminders.locked();

        let due = reminders
            .scheduler
            .poll("2026-11-05T09:00:05Z".parse().unwrap());
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].title, "");
    }
}
