//! The settings kept for this device, as one record the vault seals. Only the
//! theme stays in a plain file, because the lock screen needs it.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::{json, Value};

use super::idle::DEFAULT_MINUTES;
use super::prefs::{self, DevicePrefs};
use super::theme::ThemeMode;
use crate::calendar::prefs::CalendarPrefs;

/// Where older versions kept the calendar settings, open to any program.
const OLD_CALENDAR_FILE: &str = "calendar-prefs.json";

/// Closes the app's own files in `data_root` to other users. Older versions left
/// them open, and the folder itself may be one the person chose, which is not
/// the app's to change. Best effort: not every volume keeps permissions.
#[cfg(unix)]
pub fn restrict_old_files(data_root: &Path) {
    use std::os::unix::fs::PermissionsExt;

    for path in [
        data_root.join("accounts.json"),
        data_root.join("trusted-servers.json"),
        data_root.join(OLD_CALENDAR_FILE),
        prefs::path(data_root),
    ] {
        // Following a link would change a file somewhere else.
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
    }
}

/// Windows has no mode to set: the files take the folder's permissions.
#[cfg(not(unix))]
pub fn restrict_old_files(_data_root: &Path) {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceSettings {
    pub device: DevicePrefs,
    pub calendar: CalendarPrefs,
}

impl DeviceSettings {
    /// Damage reads as the default for that field.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let value: Value = serde_json::from_slice(bytes).unwrap_or_default();
        Self {
            device: DevicePrefs::from_value(&value["device"]),
            calendar: CalendarPrefs::from_value(&value["calendar"]),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        json!({
            "device": self.device.to_value(),
            "calendar": self.calendar.to_value(),
        })
        .to_string()
        .into_bytes()
    }

    /// Takes over what an older version kept in plain files. Any program could
    /// have changed those, so they may shorten the auto-lock but not lengthen it.
    pub fn from_old_files(data_root: &Path) -> Self {
        let read = |path: &Path| -> Value {
            fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        };
        let mut device = DevicePrefs::from_value(&read(&prefs::path(data_root)));
        device.auto_lock_minutes = Some(
            device
                .auto_lock_minutes
                .map_or(DEFAULT_MINUTES, |minutes| minutes.min(DEFAULT_MINUTES)),
        );
        Self {
            device,
            calendar: CalendarPrefs::from_value(&read(&data_root.join(OLD_CALENDAR_FILE))),
        }
    }
}

/// Clears the plain copies an older version left, once the vault holds them.
pub fn remove_old_files(data_root: &Path, theme: ThemeMode) -> io::Result<()> {
    let old_calendar = data_root.join(OLD_CALENDAR_FILE);
    match fs::remove_file(&old_calendar) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    match fs::read_to_string(prefs::path(data_root)) {
        Ok(text) if text != prefs::theme_json(theme) => prefs::save_theme(data_root, theme),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_files(name: &str, device: &str, calendar: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("sealbook-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(prefs::path(&root), device).unwrap();
        fs::write(root.join(OLD_CALENDAR_FILE), calendar).unwrap();
        root
    }

    #[test]
    fn round_trips_and_reads_damage_as_defaults() {
        let settings = DeviceSettings {
            device: DevicePrefs {
                auto_lock_minutes: None,
                note_table: true,
                ..Default::default()
            },
            calendar: CalendarPrefs {
                week_start: 1,
                ..Default::default()
            },
        };
        assert_eq!(DeviceSettings::from_bytes(&settings.to_bytes()), settings);
        for damaged in [&b""[..], b"[1]", b"{\"device\":3}"] {
            assert_eq!(
                DeviceSettings::from_bytes(damaged),
                DeviceSettings::default()
            );
        }
    }

    #[test]
    fn old_files_carry_over_but_cannot_lengthen_the_auto_lock() {
        for (old, taken) in [
            ("null", 15),
            ("240", 15),
            ("30", 15),
            ("15", 15),
            ("5", 5),
            ("1", 1),
            ("7", 15),
        ] {
            let root = old_files(
                "old-settings",
                &format!(r#"{{"theme":"dark","autoLockMinutes":{old},"noteTable":true}}"#),
                r#"{"weekStart":1}"#,
            );
            let settings = DeviceSettings::from_old_files(&root);
            assert_eq!(settings.device.auto_lock_minutes, Some(taken), "{old}");
            assert!(settings.device.note_table);
            assert_eq!(settings.calendar.week_start, 1);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn only_the_theme_is_left_in_the_open() {
        let root = old_files(
            "clear-settings",
            r#"{"theme":"dark","autoLockMinutes":5}"#,
            "{}",
        );
        remove_old_files(&root, ThemeMode::Dark).unwrap();
        assert_eq!(
            fs::read_to_string(prefs::path(&root)).unwrap(),
            r#"{"theme":"dark"}"#
        );
        assert!(!root.join(OLD_CALENDAR_FILE).exists());

        fs::remove_file(prefs::path(&root)).unwrap();
        remove_old_files(&root, ThemeMode::Dark).unwrap();
        assert!(!prefs::path(&root).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn files_an_older_version_left_open_are_closed_and_others_left_alone() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("sealbook-open-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let open = |name: &str| {
            let path = root.join(name);
            fs::write(&path, "{}").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            path
        };
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let ours = ["accounts.json", "device-prefs.json", OLD_CALENDAR_FILE].map(open);
        let theirs = ["notes.txt", "elsewhere.json"].map(open);
        std::os::unix::fs::symlink(&theirs[1], root.join("trusted-servers.json")).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();

        restrict_old_files(&root);

        assert_eq!(ours.map(|path| mode(&path)), [0o600; 3]);
        assert_eq!(theirs.map(|path| mode(&path)), [0o644; 2]);
        assert_eq!(mode(&root), 0o755);
        fs::remove_dir_all(root).unwrap();
    }
}
