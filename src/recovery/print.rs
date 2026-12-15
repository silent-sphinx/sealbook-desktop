//! Printing the recovery sheet. Slint has no print API, so on macOS the PDF is
//! handed to PDFKit straight from memory and the system print sheet opens over
//! the window: the words never touch the disk or a browser. Elsewhere the PDF
//! is written privately and opened in the default viewer to print from, then
//! removed soon after.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Long enough for a cold viewer to start and load the file.
const KEEP: Duration = Duration::from_secs(120);

const PREFIX: &str = "sealbook-recovery-";
/// `.html` is what earlier versions wrote; their leftovers are swept too.
const SUFFIXES: [&str; 2] = [".pdf", ".html"];

/// What happened, for the line under the buttons.
pub enum Printed {
    /// The print sheet is open.
    Dialog,
    /// The PDF is open in another app, to print from there.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Viewer,
}

pub fn print(words: &[&str], date: jiff::civil::Date) -> Result<Printed, String> {
    let pdf = super::pdf::document(words, date);
    #[cfg(target_os = "macos")]
    {
        macos::print(&pdf)?;
        Ok(Printed::Dialog)
    }
    #[cfg(not(target_os = "macos"))]
    {
        open_in_viewer(&pdf)?;
        Ok(Printed::Viewer)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSPrintInfo};
    use objc2_foundation::{NSData, NSString};
    use objc2_pdf_kit::{PDFDocument, PDFPrintScalingMode};

    pub fn print(pdf: &[u8]) -> Result<(), String> {
        let main_thread =
            MainThreadMarker::new().ok_or("printing must start on the main thread")?;
        let data = NSData::with_bytes(pdf);
        // SAFETY: `data` is a valid NSData that outlives the call.
        let document = unsafe { PDFDocument::initWithData(PDFDocument::alloc(), &data) }
            .ok_or("the sheet could not be read back")?;
        // A null print info is accepted but leaves the operation without a
        // print session, and AppKit then crashes opening the sheet.
        let print_info = NSPrintInfo::sharedPrintInfo();
        // SAFETY: called on the main thread with a loaded document.
        let operation = unsafe {
            document.printOperationForPrintInfo_scalingMode_autoRotate(
                Some(&*print_info),
                PDFPrintScalingMode::PageScaleDownToFit,
                true,
                main_thread,
            )
        }
        .ok_or("the system could not prepare the print")?;
        operation.setJobTitle(Some(&NSString::from_str(super::super::sheet::TITLE)));
        operation.setShowsPrintPanel(true);
        operation.setShowsProgressPanel(true);
        let app = NSApplication::sharedApplication(main_thread);
        match app.keyWindow().or_else(|| app.mainWindow()) {
            // SAFETY: no delegate and no selector, so AppKit calls nothing back;
            // it keeps the operation, and the document with it, until the sheet closes.
            Some(window) => unsafe {
                operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                    &window,
                    None,
                    None,
                    std::ptr::null_mut(),
                );
            },
            None => {
                operation.runOperation();
            }
        }
        Ok(())
    }
}

/// The files this run wrote. The timer that removes each one dies with the
/// process, so quitting inside `KEEP` would otherwise leave the words on disk.
struct Written(Mutex<Vec<PathBuf>>);

impl Written {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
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

/// Removes the files this run wrote that are still there, for a quit.
pub fn remove_written() {
    WRITTEN.remove_all();
}

/// Removes files left in `dir` by a run that ended before it could. One newer
/// than `KEEP` may belong to another copy of the app that is still running.
pub fn remove_stale(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_sheet = name.to_str().is_some_and(|name| {
            name.starts_with(PREFIX) && SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
        });
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age > KEEP));
        if is_sheet && stale {
            remove(&entry.path());
        }
    }
}

/// Writes the PDF and opens it. The file goes after `KEEP`, whether or not it was printed.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn open_in_viewer(pdf: &[u8]) -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("{PREFIX}{}.pdf", uuid::Uuid::new_v4()));
    super::write_private(&path, pdf).map_err(|error| error.to_string())?;
    WRITTEN.add(path.clone());
    if let Err(error) = open::that_detached(&path) {
        remove(&path);
        return Err(error.to_string());
    }
    std::thread::spawn(move || {
        std::thread::sleep(KEEP);
        remove(&path);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quit_removes_the_files_this_run_wrote() {
        let written = Written::new();
        let path = std::env::temp_dir().join(format!("{PREFIX}quit-{}.pdf", std::process::id()));
        super::super::write_private(&path, b"words").unwrap();
        written.add(path.clone());

        written.remove_all();

        assert!(!path.exists());
    }

    #[test]
    fn startup_removes_old_sheets_and_leaves_new_ones_and_other_files() {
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
        let old = make("sealbook-recovery-a.pdf", KEEP * 2);
        let old_page = make("sealbook-recovery-b.html", KEEP * 2);
        let fresh = make("sealbook-recovery-c.pdf", Duration::from_secs(5));
        let other = make("someone-else.pdf", KEEP * 2);
        let not_a_sheet = make("sealbook-recovery-d.txt", KEEP * 2);

        remove_stale(&dir, now);

        assert!(!old.exists());
        assert!(!old_page.exists(), "left by an earlier version");
        assert!(
            fresh.exists(),
            "another running copy may still be printing it"
        );
        assert!(other.exists());
        assert!(not_a_sheet.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
