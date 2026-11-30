//! Calendar choices that belong to this device, as the web keeps them in
//! localStorage: the first day of the week, the time zone, whether due tasks are
//! drawn, which archived calendars are switched on for a look, and whether
//! reminders raise notifications.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sealbook_vault::store::{create_private_dir, write_private};
use serde_json::{json, Value};

use super::layout::WeekStart;

const FILE_NAME: &str = "calendar-prefs.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarPrefs {
    pub week_start: WeekStart,
    /// An IANA zone; `None` follows the system.
    pub timezone: Option<String>,
    pub task_overlay: bool,
    pub shown_archived: Vec<String>,
    pub notifications: bool,
}

impl Default for CalendarPrefs {
    fn default() -> Self {
        Self {
            week_start: 0,
            timezone: None,
            task_overlay: true,
            shown_archived: Vec::new(),
            notifications: true,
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
        })
        .to_string()
    }

    /// Writes beside the target and renames over it, so a crash never leaves half a file.
    pub fn save(&self, data_root: &Path) -> io::Result<()> {
        create_private_dir(data_root)?;
        let target = Self::path(data_root);
        let staged = target.with_extension("json.tmp");
        write_private(&staged, self.to_json().as_bytes())?;
        fs::rename(staged, target)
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
        };
        assert_eq!(CalendarPrefs::parse(&prefs.to_json()), prefs);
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
