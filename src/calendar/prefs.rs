//! Calendar choices that belong to this device, as the web keeps them in
//! localStorage: the first day of the week, the time zone, whether due tasks are
//! drawn, which archived calendars are switched on for a look, whether
//! reminders raise notifications, and whether the dates on contact cards do.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::layout::WeekStart;
use crate::files;

const FILE_NAME: &str = "calendar-prefs.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarPrefs {
    pub week_start: WeekStart,
    /// An IANA zone; `None` follows the system.
    pub timezone: Option<String>,
    pub task_overlay: bool,
    pub shown_archived: Vec<String>,
    pub notifications: bool,
    /// Whether birthdays and other dates on contact cards raise reminders. Off
    /// until asked for: nobody has agreed to be told about their contacts.
    pub date_reminders: bool,
    /// How many days before a date its reminder comes.
    pub date_lead_days: u8,
    /// When in the day it comes, in minutes past midnight in the calendar's zone.
    pub date_minutes: u16,
}

/// The leads the settings offer, in days before the date.
pub const DATE_LEADS: [u8; 3] = [0, 1, 7];

/// The times of day the settings offer, in minutes past midnight.
pub const DATE_TIMES: [u16; 4] = [8 * 60, 9 * 60, 12 * 60, 18 * 60];

impl Default for CalendarPrefs {
    fn default() -> Self {
        Self {
            week_start: 0,
            timezone: None,
            task_overlay: true,
            shown_archived: Vec::new(),
            notifications: true,
            date_reminders: false,
            date_lead_days: 0,
            date_minutes: 9 * 60,
        }
    }
}

/// The system's zone name, or UTC when it has none.
pub fn system_timezone() -> String {
    jiff::tz::TimeZone::system()
        .iana_name()
        .unwrap_or("UTC")
        .to_string()
}

impl CalendarPrefs {
    pub fn path(data_root: &Path) -> PathBuf {
        data_root.join(FILE_NAME)
    }

    /// The zone the calendar reads and writes times in.
    pub fn zone(&self) -> String {
        self.timezone.clone().unwrap_or_else(system_timezone)
    }

    /// A damaged file or field reads as the default for that field.
    pub fn parse(text: &str) -> Self {
        let defaults = Self::default();
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(text) else {
            return defaults;
        };
        let week_start = match object.get("weekStart").and_then(Value::as_u64) {
            Some(1) => 1,
            _ => 0,
        };
        let timezone = object
            .get("timezone")
            .and_then(Value::as_str)
            .filter(|name| jiff::tz::TimeZone::get(name).is_ok())
            .map(str::to_string);
        let flag =
            |key: &str, default: bool| object.get(key).and_then(Value::as_bool).unwrap_or(default);
        let shown_archived = object
            .get("shownArchived")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            week_start,
            timezone,
            task_overlay: flag("taskOverlay", defaults.task_overlay),
            shown_archived,
            notifications: flag("notifications", defaults.notifications),
            date_reminders: flag("dateReminders", defaults.date_reminders),
            date_lead_days: object
                .get("dateLeadDays")
                .and_then(Value::as_u64)
                .and_then(|days| u8::try_from(days).ok())
                .filter(|days| DATE_LEADS.contains(days))
                .unwrap_or(defaults.date_lead_days),
            date_minutes: object
                .get("dateMinutes")
                .and_then(Value::as_u64)
                .and_then(|minutes| u16::try_from(minutes).ok())
                .filter(|minutes| *minutes < 24 * 60)
                .unwrap_or(defaults.date_minutes),
        }
    }

    pub fn load(data_root: &Path) -> Self {
        fs::read_to_string(Self::path(data_root))
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        json!({
            "weekStart": self.week_start,
            "timezone": self.timezone,
            "taskOverlay": self.task_overlay,
            "shownArchived": self.shown_archived,
            "notifications": self.notifications,
            "dateReminders": self.date_reminders,
            "dateLeadDays": self.date_lead_days,
            "dateMinutes": self.date_minutes,
        })
        .to_string()
    }

    pub fn save(&self, data_root: &Path) -> io::Result<()> {
        files::write_atomically(&Self::path(data_root), self.to_json().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let prefs = CalendarPrefs {
            week_start: 1,
            timezone: Some("Europe/London".into()),
            task_overlay: false,
            shown_archived: vec!["a".into()],
            notifications: false,
            date_reminders: true,
            date_lead_days: 7,
            date_minutes: 18 * 60,
        };
        assert_eq!(CalendarPrefs::parse(&prefs.to_json()), prefs);
    }

    #[test]
    fn date_reminders_are_off_by_default_and_a_damaged_field_falls_back() {
        assert!(!CalendarPrefs::default().date_reminders);
        let odd =
            CalendarPrefs::parse(r#"{"dateReminders":true,"dateLeadDays":3,"dateMinutes":99999}"#);
        assert!(odd.date_reminders);
        assert_eq!(odd.date_lead_days, 0);
        assert_eq!(odd.date_minutes, 9 * 60);
        assert!(!CalendarPrefs::parse(r#"{"notifications":false}"#).date_reminders);
    }

    #[cfg(unix)]
    #[test]
    fn the_saved_file_is_closed_to_other_users() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sealbook-calendar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        CalendarPrefs::default().save(&dir).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&CalendarPrefs::path(&dir)), 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damage_falls_back_per_field() {
        assert_eq!(CalendarPrefs::parse("nope"), CalendarPrefs::default());
        let odd =
            CalendarPrefs::parse(r#"{"weekStart":5,"timezone":"Mars/Base","taskOverlay":false}"#);
        assert_eq!(odd.week_start, 0);
        assert_eq!(odd.timezone, None);
        assert!(!odd.task_overlay);
    }
}
