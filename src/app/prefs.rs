//! Choices that belong to this device, not the account: light or dark, and how
//! long the app may sit idle before it locks. The accent is an account setting
//! and lives in the vault.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sealbook_core::CoreBookmarkSort;
use sealbook_vault::store::{create_private_dir, write_private};
use serde_json::{json, Value};

use super::idle::{CHOICES_MINUTES, DEFAULT_MINUTES};
use super::theme::ThemeMode;
use crate::bookmarks::model::{sort_from_key, sort_key};

const FILE_NAME: &str = "device-prefs.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevicePrefs {
    pub theme: ThemeMode,
    /// Minutes of no input before locking; `None` never locks.
    pub auto_lock_minutes: Option<u64>,
    pub bookmark_sort: CoreBookmarkSort,
}

impl Default for DevicePrefs {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            auto_lock_minutes: Some(DEFAULT_MINUTES),
            bookmark_sort: CoreBookmarkSort::default(),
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
        Self {
            theme,
            auto_lock_minutes,
            bookmark_sort,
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
        })
        .to_string()
    }

    /// Writes beside the target and renames over it, so a crash never leaves half a file.
    pub fn save(self, data_root: &Path) -> io::Result<()> {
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
    fn round_trips_every_choice() {
        for theme in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            for auto_lock_minutes in CHOICES_MINUTES {
                let prefs = DevicePrefs {
                    theme,
                    auto_lock_minutes,
                    bookmark_sort: CoreBookmarkSort::Site,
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
