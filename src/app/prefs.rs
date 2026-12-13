//! Choices that belong to this device, not the account: light or dark, and how
//! long the app may sit idle before it locks. The accent is an account setting
//! and lives in the vault.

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
    pub theme: ThemeMode,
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
            theme: ThemeMode::default(),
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
    pub fn path(data_root: &Path) -> PathBuf {
        data_root.join(FILE_NAME)
    }

    /// A missing or unreadable file, or a value this build does not offer, reads as the default for that field.
    pub fn parse(text: &str) -> Self {
        let defaults = Self::default();
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(text) else {
            return defaults;
        };
        let theme = object
            .get("theme")
            .and_then(Value::as_str)
            .and_then(ThemeMode::parse)
            .unwrap_or(defaults.theme);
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
            theme,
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

    pub fn load(data_root: &Path) -> Self {
        fs::read_to_string(Self::path(data_root))
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn to_json(self) -> String {
        json!({
            "theme": self.theme.as_str(),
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
        .to_string()
    }

    pub fn save(self, data_root: &Path) -> io::Result<()> {
        files::write_atomically(&Self::path(data_root), self.to_json().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_choice() {
        for theme in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            for auto_lock_minutes in CHOICES_MINUTES {
                let prefs = DevicePrefs {
                    theme,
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
                assert_eq!(DevicePrefs::parse(&prefs.to_json()), prefs);
            }
        }
    }

    #[test]
    fn damage_and_unknown_values_fall_back_per_field() {
        let defaults = DevicePrefs::default();
        assert_eq!(DevicePrefs::parse(""), defaults);
        assert_eq!(DevicePrefs::parse("[1]"), defaults);
        let odd = DevicePrefs::parse(r#"{"theme":"sepia","autoLockMinutes":7}"#);
        assert_eq!(odd, defaults);
        let partly = DevicePrefs::parse(r#"{"theme":"dark","autoLockMinutes":"soon"}"#);
        assert_eq!(partly.theme, ThemeMode::Dark);
        assert_eq!(partly.auto_lock_minutes, defaults.auto_lock_minutes);
    }

    #[test]
    fn an_unknown_note_sort_or_view_reads_as_the_default() {
        let odd = DevicePrefs::parse(r#"{"noteSort":"sideways","noteTable":"yes"}"#);
        assert_eq!(odd.note_sort, NoteSort::Updated);
        assert!(!odd.note_table);
    }

    #[test]
    fn null_means_never_and_missing_means_default() {
        assert_eq!(
            DevicePrefs::parse(r#"{"autoLockMinutes":null}"#).auto_lock_minutes,
            None
        );
        assert_eq!(
            DevicePrefs::parse("{}").auto_lock_minutes,
            Some(DEFAULT_MINUTES)
        );
    }

    #[test]
    fn saves_and_loads_from_a_folder() {
        let dir = std::env::temp_dir().join(format!("sealbook-prefs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(DevicePrefs::load(&dir), DevicePrefs::default());
        let prefs = DevicePrefs {
            theme: ThemeMode::Light,
            auto_lock_minutes: None,
            bookmark_sort: CoreBookmarkSort::TitleAsc,
            note_sort: NoteSort::CreatedOldest,
            note_table: true,
            note_outline: false,
            note_expanded: true,
            drive_sort: "newest",
            drive_grid: false,
            drive_info: true,
            chat_sort: "recent",
            chat_info: false,
            chat_keep_downloaded: true,
        };
        prefs.save(&dir).unwrap();
        assert_eq!(DevicePrefs::load(&dir), prefs);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&DevicePrefs::path(&dir)), 0o600);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
