//! A printable page for the recovery phrase, opened in the browser because Slint has no print API.
//! The page holds the words, so it is private to this user and removed soon after it opens.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use uuid::Uuid;

/// Long enough for a cold browser to start and load the page.
const KEEP: Duration = Duration::from_secs(120);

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
    let path = std::env::temp_dir().join(format!("sealbook-recovery-{}.html", Uuid::new_v4()));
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
}
