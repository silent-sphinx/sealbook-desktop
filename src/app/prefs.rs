//! Choices that belong to this device, not the account: light or dark, how long
//! the app may sit idle before it locks, and how lists are laid out. The accent
//! is an account setting and lives in the vault.

use crate::chats::model::SORTS as CHAT_SORTS;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sealbook_core::CoreBookmarkSort;
use serde_json::{json, Value};

use super::idle::{CHOICES_MINUTES, DEFAULT_MINUTES};
use super::theme::ThemeMode;
use crate::bookmarks::model::{sort_from_key, sort_key};
use crate::drive::model::SORTS as DRIVE_SORTS;
use crate::files;
use crate::notes::model::NoteSort;

const FILE_NAME: &str = "device-prefs.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevicePrefs {
    /// Minutes of no input before locking; `None` never locks.
    pub auto_lock_minutes: Option<u64>,
    pub bookmark_sort: CoreBookmarkSort,
    pub note_sort: NoteSort,
    /// Notes shown as a table rather than cards.
    pub note_table: bool,
    /// The open note's headings listed beside it.
    pub note_outline: bool,
    /// An open note takes the whole width, with the list put away.
    pub note_expanded: bool,
    /// How Drive orders a folder: one of `drive::model::SORTS`.
    pub drive_sort: &'static str,
    /// Drive shows files as tiles rather than rows.
    pub drive_grid: bool,
    /// The properties pane beside Drive's list is open.
    pub drive_info: bool,
    /// How Messages orders conversations: one of `chats::model::SORTS`.
    pub chat_sort: &'static str,
    /// The details pane beside a conversation is open.
    pub chat_info: bool,
    /// Message history is fetched ahead, so search covers all of it.
    pub chat_keep_downloaded: bool,
}

impl Default for DevicePrefs {
    fn default() -> Self {
        Self {
            auto_lock_minutes: Some(DEFAULT_MINUTES),
            bookmark_sort: CoreBookmarkSort::default(),
            note_sort: NoteSort::default(),
            note_table: false,
            note_outline: false,
            note_expanded: false,
            drive_sort: DRIVE_SORTS[0].0,
            drive_grid: false,
            drive_info: false,
            chat_sort: CHAT_SORTS[0].0,
            chat_info: false,
            chat_keep_downloaded: true,
        }
    }
}

impl DevicePrefs {
    /// A missing value, or one this build does not offer, reads as the default for that field.
    pub fn from_value(object: &Value) -> Self {
        let defaults = Self::default();
        let auto_lock_minutes = match object.get("autoLockMinutes") {
            Some(Value::Null) => None,
            Some(value) => value
                .as_u64()
                .filter(|minutes| CHOICES_MINUTES.contains(&Some(*minutes)))
                .map(Some)
                .unwrap_or(defaults.auto_lock_minutes),
            None => defaults.auto_lock_minutes,
        };
        let bookmark_sort = object
            .get("bookmarkSort")
            .and_then(Value::as_str)
            .map_or(defaults.bookmark_sort, sort_from_key);
        let note_sort = object
            .get("noteSort")
            .and_then(Value::as_str)
            .map_or(defaults.note_sort, NoteSort::from_key);
        let note_table = object
            .get("noteTable")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.note_table);
        Self {
            auto_lock_minutes,
            bookmark_sort,
            note_sort,
            note_table,
            note_outline: object
                .get("noteOutline")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.note_outline),
            note_expanded: object
                .get("noteExpanded")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.note_expanded),
            drive_sort: object
                .get("driveSort")
                .and_then(Value::as_str)
                .and_then(|key| DRIVE_SORTS.iter().find(|(each, _)| *each == key))
                .map_or(defaults.drive_sort, |(key, _)| *key),
            drive_grid: object
                .get("driveGrid")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.drive_grid),
            drive_info: object
                .get("driveInfo")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.drive_info),
            chat_sort: object
                .get("chatSort")
                .and_then(Value::as_str)
                .and_then(|key| CHAT_SORTS.iter().find(|(each, _)| *each == key))
                .map_or(defaults.chat_sort, |(key, _)| *key),
            chat_info: object
                .get("chatInfo")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.chat_info),
            chat_keep_downloaded: object
                .get("chatKeepDownloaded")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.chat_keep_downloaded),
        }
    }

    pub fn to_value(self) -> Value {
        json!({
            "autoLockMinutes": self.auto_lock_minutes,
            "bookmarkSort": sort_key(self.bookmark_sort),
            "noteSort": self.note_sort.key(),
            "noteTable": self.note_table,
            "noteOutline": self.note_outline,
            "noteExpanded": self.note_expanded,
            "driveSort": self.drive_sort,
            "driveGrid": self.drive_grid,
            "driveInfo": self.drive_info,
            "chatSort": self.chat_sort,
            "chatInfo": self.chat_info,
            "chatKeepDownloaded": self.chat_keep_downloaded,
        })
    }
}

pub fn path(data_root: &Path) -> PathBuf {
    data_root.join(FILE_NAME)
}

/// The theme is kept in the open, since the lock screen is drawn in it. A
/// missing or unreadable file reads as the default.
pub fn load_theme(data_root: &Path) -> ThemeMode {
    fs::read_to_string(path(data_root))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| ThemeMode::parse(value.get("theme")?.as_str()?))
        .unwrap_or_default()
}

pub fn theme_json(theme: ThemeMode) -> String {
    json!({ "theme": theme.as_str() }).to_string()
}

pub fn save_theme(data_root: &Path, theme: ThemeMode) -> io::Result<()> {
    files::write_atomically(&path(data_root), theme_json(theme).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> DevicePrefs {
        DevicePrefs::from_value(&serde_json::from_str(text).unwrap())
    }

    #[test]
    fn round_trips_every_choice() {
        for auto_lock_minutes in CHOICES_MINUTES {
            let prefs = DevicePrefs {
                auto_lock_minutes,
                bookmark_sort: CoreBookmarkSort::Site,
                note_sort: NoteSort::TitleDescending,
                note_table: true,
                note_outline: true,
                note_expanded: true,
                drive_sort: "largest",
                drive_grid: true,
                drive_info: true,
                chat_sort: "title",
                chat_info: true,
                chat_keep_downloaded: false,
            };
            assert_eq!(DevicePrefs::from_value(&prefs.to_value()), prefs);
        }
    }

    #[test]
    fn damage_and_unknown_values_fall_back_per_field() {
        let defaults = DevicePrefs::default();
        assert_eq!(parse("null"), defaults);
        assert_eq!(parse("[1]"), defaults);
        assert_eq!(parse(r#"{"autoLockMinutes":7}"#), defaults);
        let partly = parse(r#"{"noteTable":true,"autoLockMinutes":"soon"}"#);
        assert!(partly.note_table);
        assert_eq!(partly.auto_lock_minutes, defaults.auto_lock_minutes);
    }

    #[test]
    fn an_unknown_note_sort_or_view_reads_as_the_default() {
        let odd = parse(r#"{"noteSort":"sideways","noteTable":"yes"}"#);
        assert_eq!(odd.note_sort, NoteSort::Updated);
        assert!(!odd.note_table);
    }

    #[test]
    fn null_means_never_and_missing_means_default() {
        assert_eq!(parse(r#"{"autoLockMinutes":null}"#).auto_lock_minutes, None);
        assert_eq!(parse("{}").auto_lock_minutes, Some(DEFAULT_MINUTES));
    }

    #[test]
    fn the_theme_saves_and_loads_from_a_folder() {
        let dir = std::env::temp_dir().join(format!("sealbook-prefs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(load_theme(&dir), ThemeMode::default());
        for theme in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            save_theme(&dir, theme).unwrap();
            assert_eq!(load_theme(&dir), theme);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&path(&dir)), 0o600);
        }
        for damaged in ["", "[1]", r#"{"theme":"sepia"}"#] {
            fs::write(path(&dir), damaged).unwrap();
            assert_eq!(load_theme(&dir), ThemeMode::default());
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
