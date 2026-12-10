//! When event reminders are due. The scheduler keeps its own queue of the
//! coming week's alerts, so they still fire after the vault locks and drops its
//! model. That queue is the only calendar data kept through a lock; it lives in
//! memory and is never written to disk.

use std::collections::HashSet;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use sealbook_core::{CoreCalendar, CoreCalendarEvent};
use sealbook_vault::calendar::{expand_events, is_calendar_visible, local_input_to_utc};

use zeroize::Zeroize;

use super::layout::{day_key, parse_day, shift_days};

/// How far ahead the queue reaches, which is how long a locked app keeps firing.
pub const HORIZON: SignedDuration = SignedDuration::from_hours(7 * 24);

/// The longest lead core stores, in days, and the longest an alert can trail
/// the start of the day it belongs to.
const MAX_LEAD_DAYS: i64 = 29;
const MAX_TRAIL_DAYS: i64 = 2;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub at: Timestamp,
    /// The occurrence and how long before it, so each fires once.
    pub key: (String, i32),
    pub title: String,
    /// When the event is, for the notification's second line.
    pub body: String,
}

/// Shown in place of the title while locked.
const LOCKED_TITLE: &str = "Sealbook reminder";

impl Alert {
    /// The notification's two lines. While locked, the lock screen and
    /// Notification Center are open to anyone at the computer, so only the time shows.
    pub fn notice(&self, unlocked: bool) -> (String, String) {
        let title = if unlocked {
            self.title.clone()
        } else {
            LOCKED_TITLE.to_string()
        };
        (title, self.body.clone())
    }
}

fn when(day: &str, time: Option<&str>) -> String {
    let date = parse_day(day).map(|d| {
        format!(
            "{} {} {}",
            WEEKDAYS[d.weekday().to_sunday_zero_offset() as usize],
            d.day(),
            MONTHS[d.month() as usize - 1]
        )
    });
    let date = date.unwrap_or_else(|| day.to_string());
    match time {
        Some(time) => format!("{date}, {time}"),
        None => format!("{date}, all day"),
    }
}

/// The alerts that fall after `from` and no later than `to`, soonest first.
/// Events of calendars the grid hides raise none.
pub fn due_alerts<'a>(
    events: impl IntoIterator<Item = &'a CoreCalendarEvent>,
    calendars: &[&CoreCalendar],
    from: Timestamp,
    to: Timestamp,
    timezone: &str,
) -> Vec<Alert> {
    let hidden: HashSet<&str> = calendars
        .iter()
        .filter(|c| !is_calendar_visible(c))
        .map(|c| c.id.as_str())
        .collect();
    let zone = TimeZone::get(timezone).unwrap_or(TimeZone::UTC);
    let first = shift_days(from.to_zoned(zone.clone()).date(), -MAX_TRAIL_DAYS);
    let last = shift_days(to.to_zoned(zone).date(), MAX_LEAD_DAYS);
    let wanted = events.into_iter().filter(|event| {
        !event.alerts.is_empty()
            && !event
                .calendar_id
                .as_deref()
                .is_some_and(|id| hidden.contains(id))
    });
    let mut alerts = Vec::new();
    for occurrence in expand_events(wanted, &day_key(first), &day_key(last), timezone) {
        let event = &occurrence.event;
        let all_day = !event.start.contains('T');
        // An all-day event's reminders count from local midnight on its first day.
        let start: Option<Timestamp> = if all_day {
            local_input_to_utc(&occurrence.day, timezone).and_then(|text| text.parse().ok())
        } else {
            event.start.parse().ok()
        };
        let Some(start) = start else { continue };
        let time = (!all_day)
            .then(|| sealbook_vault::calendar::utc_to_local_input(&event.start, timezone))
            .flatten()
            .and_then(|local| local.get(11..16).map(str::to_string));
        for alert in &event.alerts {
            let lead = SignedDuration::from_mins(i64::from(alert.minutes_before));
            let Ok(at) = start.checked_sub(lead) else {
                continue;
            };
            if at > from && at <= to {
                alerts.push(Alert {
                    at,
                    key: (event.id.clone(), alert.minutes_before),
                    title: event.title.clone(),
                    body: when(&occurrence.day, time.as_deref()),
                });
            }
        }
    }
    alerts.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.title.cmp(&b.title)));
    alerts
}

/// Fires each queued alert once, when its time passes while the app runs.
#[derive(Debug)]
pub struct Scheduler {
    queue: Vec<Alert>,
    /// Everything up to here has been dealt with. Starting at the app's start
    /// means nothing from before it ever fires.
    checked: Timestamp,
    fired: HashSet<(String, i32)>,
}

impl Scheduler {
    pub fn new(now: Timestamp) -> Self {
        Self {
            queue: Vec::new(),
            checked: now,
            fired: HashSet::new(),
        }
    }

    /// Replaces the queue with what the model now says is coming, from the last
    /// check on, so an alert that falls due between checks is not lost.
    pub fn refill<'a>(
        &mut self,
        events: impl IntoIterator<Item = &'a CoreCalendarEvent>,
        calendars: &[&CoreCalendar],
        now: Timestamp,
        timezone: &str,
    ) {
        let to = now.checked_add(HORIZON).unwrap_or(now);
        self.queue = due_alerts(events, calendars, self.checked, to, timezone);
    }

    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// The alerts that have fallen due since the last poll.
    pub fn poll(&mut self, now: Timestamp) -> Vec<Alert> {
        let mut due = Vec::new();
        for alert in &self.queue {
            if alert.at > self.checked && alert.at <= now && self.fired.insert(alert.key.clone()) {
                due.push(alert.clone());
            }
        }
        // A clock set back must not rearm what has been dealt with.
        self.checked = self.checked.max(now);
        due
    }

    /// Keeps firing after a lock without holding what the events are called.
    pub fn forget_titles(&mut self) {
        for alert in &mut self.queue {
            alert.title.zeroize();
        }
    }

    /// Forgets the account's alerts, for sign-out.
    pub fn clear(&mut self) {
        self.queue.clear();
        self.fired.clear();
    }
}

#[cfg(target_os = "windows")]
const APP_ID: &str = "app.sealbook.desktop";

/// Raises a system notification, off the UI thread since the platform call
/// can block. Clicking it opens the event. On macOS the delegate in
/// `notification_clicks` sees the click; elsewhere the thread waits for it, or
/// for the notification to go away.
pub fn notify(title: String, body: String, event_id: String, lead: i32) {
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            if allowed_on_macos() {
                super::notification_clicks::post(&title, &body, &event_id, lead);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = lead;
            show_and_wait(&title, &body, event_id);
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn show_and_wait(title: &str, body: &str, event_id: String) {
    let mut notification = notify_rust::Notification::new();
    notification.appname("Sealbook").summary(title).body(body);
    // Windows shows a toast only for an id it knows, which a Start menu shortcut carries.
    #[cfg(target_os = "windows")]
    notification.app_id(APP_ID);
    // Linux takes the icon and name from the desktop entry.
    #[cfg(unix)]
    notification
        .icon("sealbook")
        .hint(notify_rust::Hint::DesktopEntry("sealbook".into()));
    let shown = notification.show();
    match shown {
        Ok(handle) => handle.wait_for_action(|action| {
            if action == "default" {
                let _ = slint::invoke_from_event_loop(move || {
                    crate::app::controller::reminder_clicked(event_id);
                });
            }
        }),
        Err(error) => eprintln!("could not show a reminder: {error}"),
    }
}

/// Takes Sealbook's reminders out of Notification Center, for a lock, since the
/// ones shown while unlocked name their events. Other systems keep no history we
/// can reach.
pub fn clear_shown() {
    #[cfg(target_os = "macos")]
    {
        // Without a bundle, as under `cargo run`, the notification centre crashes.
        if notify_rust::check_bundle().is_err() {
            return;
        }
        std::thread::spawn(|| {
            use mac_usernotifications::{
                block_on, close_delivered, get_delivered_notification_ids,
            };
            for id in block_on(get_delivered_notification_ids()) {
                block_on(close_delivered(&id));
            }
        });
    }
}

/// macOS shows a notification only for a bundled app that has been allowed to,
/// and asks the person the first time. Whether it may show this one.
#[cfg(target_os = "macos")]
fn allowed_on_macos() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| {
        if let Err(error) = notify_rust::check_bundle() {
            eprintln!("reminders need the packaged app: {error}");
            return false;
        }
        match notify_rust::request_auth_blocking() {
            Ok(allowed) => {
                if !allowed {
                    eprintln!("notifications are not allowed for Sealbook");
                }
                allowed
            }
            Err(error) => {
                eprintln!("could not ask to show notifications: {error}");
                false
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealbook_core::{calendar_parse, event_parse};

    fn event(id: &str, json: serde_json::Value) -> CoreCalendarEvent {
        event_parse(id, &json.to_string())
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn timed(id: &str, start: &str, lead: i32) -> CoreCalendarEvent {
        event(
            id,
            serde_json::json!({"title": id, "start": start, "alerts": [{"minutesBefore": lead}], "calendarId": "c"}),
        )
    }

    fn times(alerts: &[Alert]) -> Vec<String> {
        alerts.iter().map(|a| a.at.to_string()).collect()
    }

    #[test]
    fn counts_back_from_a_timed_start() {
        let events = [timed("call", "2026-11-05T09:00:00Z", 15)];
        let alerts = due_alerts(
            &events,
            &[],
            at("2026-11-05T00:00:00Z"),
            at("2026-11-06T00:00:00Z"),
            "UTC",
        );
        assert_eq!(times(&alerts), ["2026-11-05T08:45:00Z"]);
        assert_eq!(alerts[0].body, "Thu 5 Nov, 09:00");
    }

    #[test]
    fn all_day_leads_count_from_local_midnight_and_may_be_negative() {
        // -540 is 09:00 on the day; London is UTC+1 in July.
        let events = [event(
            "birthday",
            serde_json::json!({"title": "b", "start": "2026-07-10", "alerts": [{"minutesBefore": -540}, {"minutesBefore": 900}]}),
        )];
        let alerts = due_alerts(
            &events,
            &[],
            at("2026-07-08T00:00:00Z"),
            at("2026-07-12T00:00:00Z"),
            "Europe/London",
        );
        assert_eq!(
            times(&alerts),
            ["2026-07-09T08:00:00Z", "2026-07-10T08:00:00Z"]
        );
        assert_eq!(alerts[0].body, "Fri 10 Jul, all day");
    }

    #[test]
    fn a_repeating_event_keeps_local_time_across_a_clock_change() {
        let events = [event(
            "standup",
            serde_json::json!({
                "title": "s", "start": "2026-10-23T08:00:00Z", "timezone": "Europe/London",
                "recurrence": {"frequency": "daily"}, "alerts": [{"minutesBefore": 0}]
            }),
        )];
        let alerts = due_alerts(
            &events,
            &[],
            at("2026-10-24T00:00:00Z"),
            at("2026-10-26T23:00:00Z"),
            "Europe/London",
        );
        assert_eq!(
            times(&alerts),
            [
                "2026-10-24T08:00:00Z",
                "2026-10-25T09:00:00Z",
                "2026-10-26T09:00:00Z"
            ]
        );
    }

    #[test]
    fn the_longest_lead_is_found_weeks_ahead_of_its_event() {
        let events = [timed("far", "2026-12-20T12:00:00Z", 40_320)];
        let alerts = due_alerts(
            &events,
            &[],
            at("2026-11-22T00:00:00Z"),
            at("2026-11-23T00:00:00Z"),
            "UTC",
        );
        assert_eq!(times(&alerts), ["2026-11-22T12:00:00Z"]);
    }

    #[test]
    fn hidden_calendars_raise_nothing() {
        let hidden = calendar_parse("c", r#"{"name":"H","hideFromAll":true}"#);
        let events = [timed("call", "2026-11-05T09:00:00Z", 15)];
        assert!(due_alerts(
            &events,
            &[&hidden],
            at("2026-11-05T00:00:00Z"),
            at("2026-11-06T00:00:00Z"),
            "UTC"
        )
        .is_empty());
    }

    #[test]
    fn fires_once_and_never_backfills() {
        let events = [
            timed("past", "2026-11-05T08:00:00Z", 0),
            timed("next", "2026-11-05T09:00:00Z", 0),
        ];
        let started = at("2026-11-05T08:30:00Z");
        let mut scheduler = Scheduler::new(started);
        scheduler.refill(&events, &[], started, "UTC");
        assert!(scheduler.poll(at("2026-11-05T08:59:00Z")).is_empty());
        let due = scheduler.poll(at("2026-11-05T09:00:10Z"));
        assert_eq!(
            due.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
            ["next"]
        );
        // A refill and a clock set back must not fire it again.
        scheduler.refill(&events, &[], at("2026-11-05T08:50:00Z"), "UTC");
        assert!(scheduler.poll(at("2026-11-05T09:01:00Z")).is_empty());
    }

    #[test]
    fn an_alert_falling_due_between_polls_survives_a_refill() {
        let started = at("2026-11-05T08:00:00Z");
        let mut scheduler = Scheduler::new(started);
        let events = [timed("call", "2026-11-05T08:00:20Z", 0)];
        scheduler.refill(&events, &[], at("2026-11-05T08:00:25Z"), "UTC");
        assert_eq!(scheduler.poll(at("2026-11-05T08:00:30Z")).len(), 1);
    }

    #[test]
    fn the_queue_still_fires_without_the_model_until_cleared() {
        let started = at("2026-11-05T08:00:00Z");
        let mut scheduler = Scheduler::new(started);
        {
            // The model goes away at lock; only the queue is left.
            let events = vec![
                timed("one", "2026-11-05T09:00:00Z", 0),
                timed("two", "2026-11-05T10:00:00Z", 0),
            ];
            scheduler.refill(&events, &[], started, "UTC");
        }
        assert_eq!(scheduler.poll(at("2026-11-05T09:00:05Z")).len(), 1);
        scheduler.clear();
        assert!(scheduler.poll(at("2026-11-05T10:00:05Z")).is_empty());
    }

    #[test]
    fn a_lock_keeps_the_times_but_not_the_titles() {
        let started = at("2026-11-05T08:00:00Z");
        let mut scheduler = Scheduler::new(started);
        scheduler.refill(
            &[timed("divorce lawyer", "2026-11-05T09:00:00Z", 0)],
            &[],
            started,
            "UTC",
        );

        scheduler.forget_titles();

        let due = scheduler.poll(at("2026-11-05T09:00:05Z"));
        assert_eq!(due.len(), 1, "it still fires");
        assert_eq!(due[0].title, "");
    }

    #[test]
    fn a_locked_notification_says_when_but_not_what() {
        let alert = Alert {
            at: at("2026-11-05T09:00:00Z"),
            key: ("e".into(), 0),
            title: "divorce lawyer".into(),
            body: "Thu 5 Nov, 09:00".into(),
        };
        assert_eq!(
            alert.notice(true),
            ("divorce lawyer".into(), "Thu 5 Nov, 09:00".into())
        );
        let (title, body) = alert.notice(false);
        assert!(!title.contains("divorce") && !body.contains("divorce"));
        assert_eq!(body, "Thu 5 Nov, 09:00");
    }
}
