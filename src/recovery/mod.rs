//! Getting the recovery phrase out of the app safely and back in again: the
//! recovery file, the printed sheet, and importing a file at recovery.

pub mod pdf;
pub mod print;
pub mod sheet;

use std::io::Write;
use std::path::Path;

use slint::SharedString;
use zeroize::Zeroizing;

/// For printing through another app, where the file waits on disk.
pub const PRINT_IN_VIEWER: &str =
    "The sheet opened in your PDF viewer. Print it from there; the file is deleted in two minutes.";

/// What to say once the recovery file is saved, with a nudge to move it somewhere safe.
pub fn saved_message(name: &str) -> String {
    format!("Saved {name}. Print it or move it somewhere private, then delete it from this folder.")
}

/// Today's date, for the sheet's "Created" line.
pub fn today() -> jiff::civil::Date {
    jiff::ZonedDateTime::now().date()
}

/// Asks where to save the recovery file and writes it there, readable only by
/// this user. The name saved to, or `None` if the person cancelled.
pub async fn save(words: Zeroizing<Vec<String>>) -> Result<Option<String>, String> {
    let Some(target) = rfd::AsyncFileDialog::new()
        .set_title("Save recovery phrase")
        .set_file_name(sheet::FILE_NAME)
        .add_filter("Text", &["txt"])
        .save_file()
        .await
    else {
        return Ok(None);
    };
    let path = target.path().to_path_buf();
    let borrowed: Vec<&str> = words.iter().map(String::as_str).collect();
    let text = sheet::text(&borrowed, today());
    write_replacing(&path, text.as_bytes())
        .map_err(|error| format!("Could not save the recovery file: {error}"))?;
    Ok(Some(
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| sheet::FILE_NAME.into()),
    ))
}

/// Asks for a recovery file and reads the phrase out of it, or `None` if the person cancelled.
pub async fn import() -> Result<Option<Zeroizing<String>>, String> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Import recovery file")
        .add_filter("Text", &["txt"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    sheet::read_file(file.path()).map(Some)
}

/// Creates `path`, which must not exist yet, so a link planted in a shared
/// temporary folder is not followed.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Writes `path`, replacing a file the person chose to overwrite, and makes
/// it readable only by its owner whichever way it came to exist.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()
}

/// The phrase as "1. word" entries for the screen. Built straight into Slint's
/// strings, which cannot be wiped, so no further copy is made on the way.
pub fn numbered_words(phrase: &str) -> Vec<SharedString> {
    phrase
        .split_whitespace()
        .enumerate()
        .map(|(index, word)| slint::format!("{}. {word}", index + 1))
        .collect()
}

/// The words alone, for a screen that numbers them itself.
pub fn bare_words(phrase: &str) -> Vec<SharedString> {
    phrase.split_whitespace().map(SharedString::from).collect()
}

/// The words of a phrase, for handing to `save` on another task.
pub fn owned_words(phrase: &str) -> Zeroizing<Vec<String>> {
    Zeroizing::new(phrase.split_whitespace().map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn saved_files_are_readable_only_by_their_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sealbook-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fresh = dir.join("new.txt");
        let replaced = dir.join("old.txt");
        std::fs::write(&replaced, "a much longer thing that was here before").unwrap();
        std::fs::set_permissions(&replaced, std::fs::Permissions::from_mode(0o644)).unwrap();
        let temporary = dir.join("print.pdf");

        write_replacing(&fresh, b"words").unwrap();
        write_replacing(&replaced, b"words").unwrap();
        write_private(&temporary, b"words").unwrap();

        for path in [&fresh, &replaced, &temporary] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", path.display());
            assert_eq!(std::fs::read(path).unwrap(), b"words");
        }
        assert!(
            write_private(&temporary, b"again").is_err(),
            "never reuses a path"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_file_imports_back() {
        let dir = std::env::temp_dir().join(format!("sealbook-round-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(sheet::FILE_NAME);
        let words = sheet::tests::words();

        write_replacing(&path, sheet::text(&words, today()).as_bytes()).unwrap();

        assert_eq!(sheet::read_file(&path).unwrap().as_str(), words.join(" "));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
