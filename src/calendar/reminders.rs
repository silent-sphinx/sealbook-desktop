//! When event reminders are due. The scheduler keeps its own queue of the
//! coming week's alerts, so they still fire after the vault locks and drops its
//! model. That queue is the only calendar data kept through a lock; it lives in
//! memory and is never written to disk.

use std::collections::HashSet;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use sealbook_core::{
    contact_dates_between, CoreCalendar, CoreCalendarEvent, CoreContact, CoreContactDateKind,
    CoreContactDateOccurrence,
};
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
    /// The card a contact date's reminder is for, which opens when it is clicked.
    /// `None` for an event's.
    pub contact: Option<String>,
}

/// Shown in place of the title while locked.
const LOCKED_TITLE: &str = "Sealbook reminder";

/// Shown in place of a contact date's text while locked: unlike an event's time,
/// what it says is who the person knows.
const LOCKED_DATE_BODY: &str = "Unlock to see the details";

impl Alert {
    /// The notification's two lines. While locked, the lock screen and
    /// Notification Center are open to anyone at the computer, so only the time shows.
    pub fn notice(&self, unlocked: bool) -> (String, String) {
        if !unlocked && self.contact.is_some() {
            return (LOCKED_TITLE.to_string(), LOCKED_DATE_BODY.to_string());
        }
        let title = if unlocked {
            self.title.clone()
        } else {
            LOCKED_TITLE.to_string()
        };
        (title, self.body.clone())
    }
}

impl Alert {
    /// What a click on the notification names: the event, or `contact:` and the card.
    pub fn target(&self) -> String {
        match &self.contact {
            Some(id) => format!("{CONTACT_TARGET}{id}"),
            None => self.key.0.clone(),
        }
    }
}

/// What a contact date's click target starts with, to tell it from an event's id.
pub const CONTACT_TARGET: &str = "contact:";

fn short_day(day: &str) -> String {
    parse_day(day)
        .map(|d| {
            format!(
                "{} {} {}",
                WEEKDAYS[d.weekday().to_sunday_zero_offset() as usize],
                d.day(),
                MONTHS[d.month() as usize - 1]
            )
        })
        .unwrap_or_else(|| day.to_string())
}

fn when(day: &str, time: Option<&str>) -> String {
    let date = short_day(day);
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
    let first = shift_days(from.to_zoned_datetime(zone.clone()).date(), -MAX_TRAIL_DAYS);
    let last = shift_days(to.to_zoned_datetime(zone).date(), MAX_LEAD_DAYS);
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
                    contact: None,
                });
            }
        }
    }
    alerts.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.title.cmp(&b.title)));
    alerts
}

/// The second line of a contact date's reminder: what it is, when, and for a
/// birthday how old they turn.
fn date_body(date: &CoreContactDateOccurrence, lead_days: u8) -> String {
    let when = match lead_days {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        _ => format!("on {}", short_day(&date.day)),
    };
    let years = date.years.map(|years| match date.kind {
        CoreContactDateKind::Birthday => format!(" · turns {years}"),
        _ if years == 1 => " · 1 year".to_string(),
        _ => format!(" · {years} years"),
    });
    format!("{} {when}{}", date.label, years.unwrap_or_default())
}

/// The reminders for birthdays, anniversaries and other dates on cards that fall
/// after `from` and no later than `to`, soonest first. Each comes `lead_days`
/// before its day, at `minutes` past midnight in `timezone`.
pub fn date_alerts<'a>(
    contacts: impl IntoIterator<Item = &'a CoreContact>,
    from: Timestamp,
    to: Timestamp,
    timezone: &str,
    lead_days: u8,
    minutes: u16,
) -> Vec<Alert> {
    let zone = TimeZone::get(timezone).unwrap_or(TimeZone::UTC);
    let lead = i64::from(lead_days);
    // A reminder in the window is for a date `lead` days after the day it fires on.
    let first = shift_days(from.to_zoned_datetime(zone.clone()).date(), lead);
    let last = shift_days(to.to_zoned_datetime(zone.clone()).date(), lead);
    let minutes = minutes.min(24 * 60 - 1);
    let (hour, minute) = ((minutes / 60) as i8, (minutes % 60) as i8);
    let mut alerts = Vec::new();
    for date in contact_dates_between(contacts, &day_key(first), &day_key(last)) {
        let Some(day) = parse_day(&date.day) else {
            continue;
        };
        let fires = shift_days(day, -lead).at(hour, minute, 0, 0);
        let Ok(at) = fires
            .to_zoned_datetime(zone.clone())
            .map(|zoned| zoned.timestamp())
        else {
            continue;
        };
        if at <= from || at > to {
            continue;
        }
        alerts.push(Alert {
            at,
            key: (
                format!("date:{}:{}:{}", date.contact_id, date.stored, date.day),
                i32::from(lead_days),
            ),
            body: date_body(&date, lead_days),
            title: date.contact_name,
            contact: Some(date.contact_id),
        });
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

    /// The time everything up to has been dealt with: where a queue is rebuilt from.
    pub fn checked(&self) -> Timestamp {
        self.checked
    }

    /// Adds `alerts` to the queue, for what comes from somewhere other than events.
    pub fn add(&mut self, alerts: Vec<Alert>) {
        self.queue.extend(alerts);
        self.queue.sort_by_key(|alert| alert.at);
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
            // A contact date's second line says what the date is, and is as
            // private as the name; an event's is only its time.
            if alert.contact.is_some() {
                alert.body.zeroize();
            }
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
            contact: None,
        };
        assert_eq!(
            alert.notice(true),
            ("divorce lawyer".into(), "Thu 5 Nov, 09:00".into())
        );
        let (title, body) = alert.notice(false);
        assert!(!title.contains("divorce") && !body.contains("divorce"));
        assert_eq!(body, "Thu 5 Nov, 09:00");
    }

    fn person(id: &str, name: &str, dates: &[(CoreContactDateKind, &str)]) -> CoreContact {
        let draft = sealbook_core::CoreContactDraft {
            name: name.into(),
            dates: dates
                .iter()
                .map(|(kind, date)| sealbook_core::CoreContactDate {
                    kind: *kind,
                    label: None,
                    date: (*date).into(),
                    extra: None,
                })
                .collect(),
            ..Default::default()
        };
        sealbook_core::contact_parse(
            id,
            &sealbook_core::contact_write(&draft, "2026-01-01T00:00:00Z").unwrap(),
        )
    }

    fn birthday(id: &str, name: &str, date: &str) -> CoreContact {
        person(id, name, &[(CoreContactDateKind::Birthday, date)])
    }

    #[test]
    fn a_birthday_reminds_at_the_chosen_time_on_the_day_in_the_zone() {
        let cards = [birthday("a", "Ada Lovelace", "1990-11-07")];
        let alerts = date_alerts(
            &cards,
            at("2026-11-05T08:00:00Z"),
            at("2026-11-12T08:00:00Z"),
            "Europe/London",
            0,
            9 * 60,
        );
        assert_eq!(times(&alerts), ["2026-11-07T09:00:00Z"]);
        assert_eq!(alerts[0].title, "Ada Lovelace");
        assert_eq!(alerts[0].body, "Birthday today · turns 36");
        assert_eq!(alerts[0].contact.as_deref(), Some("a"));
        assert_eq!(alerts[0].target(), "contact:a");

        let summer = [birthday("a", "Ada", "1990-07-07")];
        let alerts = date_alerts(
            &summer,
            at("2026-07-05T00:00:00Z"),
            at("2026-07-12T00:00:00Z"),
            "Europe/London",
            0,
            9 * 60,
        );
        assert_eq!(times(&alerts), ["2026-07-07T08:00:00Z"]);
    }

    #[test]
    fn a_lead_moves_the_reminder_back_and_the_words_with_it() {
        let cards = [birthday("a", "Ada", "--11-14")];
        let window = (at("2026-11-05T08:00:00Z"), at("2026-11-12T08:00:00Z"));
        let week = date_alerts(&cards, window.0, window.1, "UTC", 7, 8 * 60);
        assert_eq!(times(&week), ["2026-11-07T08:00:00Z"]);
        assert_eq!(week[0].body, "Birthday on Sat 14 Nov");

        let cards = [birthday("a", "Ada", "1990-11-08")];
        let day = date_alerts(&cards, window.0, window.1, "UTC", 1, 8 * 60);
        assert_eq!(times(&day), ["2026-11-07T08:00:00Z"]);
        assert_eq!(day[0].body, "Birthday tomorrow · turns 36");
    }

    #[test]
    fn nothing_before_the_window_after_it_or_for_cards_put_away() {
        let mut archived = birthday("b", "Bea", "1990-11-07");
        archived.archived = true;
        let cards = [
            birthday("a", "Ada", "1990-11-05"),
            birthday("c", "Cy", "1990-11-20"),
            archived,
        ];
        let alerts = date_alerts(
            &cards,
            at("2026-11-05T10:00:00Z"),
            at("2026-11-12T08:00:00Z"),
            "UTC",
            0,
            9 * 60,
        );
        assert!(alerts.is_empty(), "{alerts:?}");
    }

    #[test]
    fn a_29_february_reminds_on_the_28th_and_other_dates_say_how_many_years() {
        let cards = [person(
            "a",
            "Leap",
            &[
                (CoreContactDateKind::Birthday, "2000-02-29"),
                (CoreContactDateKind::Anniversary, "2025-02-28"),
            ],
        )];
        let alerts = date_alerts(
            &cards,
            at("2027-02-25T00:00:00Z"),
            at("2027-03-02T00:00:00Z"),
            "UTC",
            0,
            9 * 60,
        );
        assert_eq!(
            alerts.iter().map(|a| a.body.as_str()).collect::<Vec<_>>(),
            ["Birthday today · turns 27", "Anniversary today · 2 years"]
        );
        assert_eq!(times(&alerts), ["2027-02-28T09:00:00Z"; 2]);
    }

    #[test]
    fn a_locked_date_reminder_says_nothing_of_who_or_what() {
        let cards = [birthday("a", "Ada Lovelace", "1990-11-07")];
        let mut scheduler = Scheduler::new(at("2026-11-05T08:00:00Z"));
        scheduler.add(date_alerts(
            &cards,
            at("2026-11-05T08:00:00Z"),
            at("2026-11-12T08:00:00Z"),
            "UTC",
            0,
            9 * 60,
        ));
        let alert = scheduler.queue[0].clone();
        assert_eq!(
            alert.notice(true),
            ("Ada Lovelace".into(), "Birthday today · turns 36".into())
        );
        assert_eq!(
            alert.notice(false),
            (
                "Sealbook reminder".into(),
                "Unlock to see the details".into()
            )
        );

        scheduler.forget_titles();
        let due = scheduler.poll(at("2026-11-07T09:00:05Z"));
        assert_eq!(due.len(), 1, "it still fires");
        assert_eq!((due[0].title.as_str(), due[0].body.as_str()), ("", ""));
        assert_eq!(
            due[0].notice(false),
            (
                "Sealbook reminder".into(),
                "Unlock to see the details".into()
            )
        );
    }

    #[test]
    fn a_date_reminder_fires_once_however_often_the_queue_is_rebuilt() {
        let cards = [birthday("a", "Ada", "1990-11-07")];
        let started = at("2026-11-05T08:00:00Z");
        let mut scheduler = Scheduler::new(started);
        let fill = |scheduler: &mut Scheduler, now: Timestamp| {
            scheduler.refill(Vec::<&CoreCalendarEvent>::new(), &[], now, "UTC");
            scheduler.add(date_alerts(
                &cards,
                scheduler.checked,
                now.checked_add(HORIZON).unwrap(),
                "UTC",
                0,
                9 * 60,
            ));
        };
        fill(&mut scheduler, started);
        assert_eq!(scheduler.poll(at("2026-11-07T09:00:10Z")).len(), 1);
        fill(&mut scheduler, at("2026-11-07T09:00:20Z"));
        assert!(scheduler.poll(at("2026-11-07T09:01:00Z")).is_empty());
    }
}
