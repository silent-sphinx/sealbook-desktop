//! A printable page for the recovery phrase, opened in the browser because Slint has no print API.
//! The page holds the words, so it is private to this user and removed soon after it opens.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use uuid::Uuid;

/// Long enough for a cold browser to start and load the page.
const KEEP: Duration = Duration::from_secs(120);

const PREFIX: &str = "sealbook-recovery-";
const SUFFIX: &str = ".html";

/// The pages this run wrote. The timer that removes each one dies with the
/// process, so quitting inside `KEEP` would otherwise leave the words on disk.
struct Written(Mutex<Vec<PathBuf>>);

impl Written {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn add(&self, path: PathBuf) {
        if let Ok(mut paths) = self.0.lock() {
            paths.push(path);
        }
    }

    fn remove_all(&self) {
        let paths = match self.0.lock() {
            Ok(mut paths) => std::mem::take(&mut *paths),
            Err(_) => return,
        };
        for path in paths {
            remove(&path);
        }
    }
}

static WRITTEN: Written = Written::new();

fn remove(path: &Path) {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("could not remove {}: {error}", path.display());
        }
        _ => {}
    }
}

/// Removes the pages this run wrote that are still there, for a quit.
pub(crate) fn remove_written() {
    WRITTEN.remove_all();
}

/// Removes pages left in `dir` by a run that ended before it could. One newer
/// than `KEEP` may belong to another copy of the app that is still running.
pub(crate) fn remove_stale(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_page = name
            .to_str()
            .is_some_and(|name| name.starts_with(PREFIX) && name.ends_with(SUFFIX));
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age > KEEP));
        if is_page && stale {
            remove(&entry.path());
        }
    }
}

pub(super) fn page(words: &[&str]) -> String {
    let rows: String = words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            format!(
                "<tr><td class=n>{}</td><td class=w>{}</td></tr>",
                index + 1,
                escape(word)
            )
        })
        .collect();
    format!(
        "<!doctype html><html><head><meta charset=utf-8><title>Sealbook Recovery Words</title>\
<style>body{{font-family:system-ui,sans-serif;padding:40px;max-width:480px;margin:0 auto}}\
h2{{margin:0 0 4px}}p{{color:#666;margin:0 0 24px;font-size:14px}}\
table{{border-collapse:collapse;font-size:15px}}\
.n{{text-align:right;padding-right:12px;color:#888}}.w{{font-family:monospace}}</style></head>\
<body onload=\"window.print()\"><h2>Sealbook Recovery Words</h2>\
<p>Keep these 24 words somewhere safe and private. They are the only way back into your account if you forget your password.</p>\
<table>{rows}</table></body></html>"
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Writes the page and opens it. The file goes after `KEEP`, whether or not it was printed.
pub(super) fn open_for_printing(words: &[&str]) -> Result<(), String> {
    let path = write_private(&page(words)).map_err(|error| error.to_string())?;
    WRITTEN.add(path.clone());
    if let Err(error) = open::that_detached(&path) {
        let _ = std::fs::remove_file(&path);
        return Err(error.to_string());
    }
    std::thread::spawn(move || {
        std::thread::sleep(KEEP);
        let _ = std::fs::remove_file(path);
    });
    Ok(())
}

fn write_private(html: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("{PREFIX}{}{SUFFIX}", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    file.write_all(html.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_numbers_every_word_and_prints_itself() {
        let html = page(&["alpha", "bravo"]);
        assert!(html.contains("<td class=n>1</td><td class=w>alpha</td>"));
        assert!(html.contains("<td class=n>2</td><td class=w>bravo</td>"));
        assert!(html.contains("window.print()"));
    }

    #[test]
    fn markup_in_a_word_is_not_run() {
        assert!(!page(&["<script>"]).contains("<script>"));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_only_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let path = write_private("x").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_quit_removes_the_pages_this_run_wrote() {
        let written = Written::new();
        let path = write_private("words").unwrap();
        written.add(path.clone());

        written.remove_all();

        assert!(!path.exists());
    }

    #[test]
    fn startup_removes_old_pages_and_leaves_new_ones_and_other_files() {
        let dir = std::env::temp_dir().join(format!("sealbook-print-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        let make = |name: &str, age: Duration| {
            let path = dir.join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(now - age).unwrap();
            path
        };
        let old = make("sealbook-recovery-a.html", KEEP * 2);
        let fresh = make("sealbook-recovery-b.html", Duration::from_secs(5));
        let other = make("someone-else.html", KEEP * 2);
        let not_a_page = make("sealbook-recovery-c.txt", KEEP * 2);

        remove_stale(&dir, now);

        assert!(!old.exists());
        assert!(
            fresh.exists(),
            "another running copy may still be printing it"
        );
        assert!(other.exists());
        assert!(not_a_page.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
