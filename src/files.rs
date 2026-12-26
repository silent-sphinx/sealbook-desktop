//! Reading files the person chose, and replacing the app's own.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use sealbook_vault::store::{create_private_dir, write_private};

/// The whole file, or `None` when it holds more than `limit` bytes. The read
/// itself stops there, since a file can grow after its size was looked at.
pub fn read_capped(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let meta = fs::metadata(path)?;
    // Opening a pipe blocks and a device can go on for ever.
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    if meta.len() > limit {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// Writes beside the target and renames over it, so a crash never leaves half a
/// file. The file, and a folder made for it, are closed to other users.
pub fn write_atomically(target: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(folder) = target.parent() {
        create_private_dir(folder)?;
    }
    let mut staged = target.as_os_str().to_owned();
    staged.push(".tmp");
    write_private(Path::new(&staged), contents)?;
    fs::rename(staged, target)
}

/// Saves a file that came from outside the machine where the person chose, and
/// marks it as such. One cut short is marked too, as it stays where it is.
pub fn save_from_outside(target: &Path, contents: &[u8]) -> io::Result<()> {
    let written = fs::write(target, contents);
    quarantine(target);
    written
}

/// Marks a file that came from outside the machine, or a folder and everything in
/// it, so macOS asks before it runs a program or opens a document from one. Best effort: a volume without
/// extended attributes just goes without.
#[cfg(target_os = "macos")]
pub fn quarantine(path: &Path) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let value = format!("0081;{stamp:x};Sealbook;");
    let _ = std::process::Command::new("/usr/bin/xattr")
        .args(["-r", "-w", "com.apple.quarantine", &value])
        .arg(path)
        .output();
}

/// Marks a file from outside the machine, or every file in a folder, as from the
/// internet, so Windows asks before it runs a program. Best effort: the mark is
/// a second stream of the file, which only NTFS keeps.
#[cfg(windows)]
pub fn quarantine(path: &Path) {
    if path.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            // A link could lead out of the folder.
            if entry.file_type().is_ok_and(|kind| !kind.is_symlink()) {
                quarantine(&entry.path());
            }
        }
        return;
    }
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    let _ = fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn quarantine(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("sealbook-read-{name}-{}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_file_up_to_the_limit_is_read_and_a_larger_one_is_not() {
        let path = temp("limit", b"1234");
        assert_eq!(read_capped(&path, 4).unwrap(), Some(b"1234".to_vec()));
        assert_eq!(read_capped(&path, 3).unwrap(), None);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn what_is_not_a_regular_file_is_refused() {
        assert!(read_capped(&std::env::temp_dir(), 4).is_err());
        // A device reports no length and never ends.
        #[cfg(unix)]
        assert!(read_capped(Path::new("/dev/zero"), 4).is_err());
        assert!(read_capped(Path::new("/no/such/file"), 4).is_err());
    }

    #[test]
    fn a_replaced_file_holds_the_new_bytes_and_leaves_nothing_staged() {
        let dir = std::env::temp_dir().join(format!("sealbook-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("some.json");
        write_atomically(&target, b"first").unwrap();
        write_atomically(&target, b"2").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"2");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&target), 0o600);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_quarantined_file_carries_the_mark() {
        let path = temp("quarantine", b"x");
        quarantine(&path);
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("Sealbook"));
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_saved_from_outside_carries_the_mark() {
        let path = temp("saved", b"what was there before");
        save_from_outside(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("Sealbook"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_save_that_fails_says_so() {
        assert!(save_from_outside(Path::new("/no/such/folder/file"), b"x").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_quarantined_folder_marks_every_file_in_it() {
        let dir = std::env::temp_dir().join(format!("sealbook-marked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let files = [dir.join("messages.txt"), dir.join("media/run me.command")];
        for file in &files {
            std::fs::write(file, b"x").unwrap();
        }
        quarantine(&dir);
        for file in &files {
            let out = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(file)
                .output()
                .unwrap();
            assert!(String::from_utf8_lossy(&out.stdout).contains("Sealbook"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_from_outside_is_marked_as_from_the_internet() {
        let dir = std::env::temp_dir().join(format!("sealbook-marked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let file = dir.join("media").join("run me.cmd");
        std::fs::write(&file, b"x").unwrap();
        quarantine(&dir);
        let mut mark = file.clone().into_os_string();
        mark.push(":Zone.Identifier");
        assert!(std::fs::read_to_string(mark).unwrap().contains("ZoneId=3"));
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
