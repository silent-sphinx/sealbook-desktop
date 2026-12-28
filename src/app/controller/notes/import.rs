//! Bringing text and Markdown files in as notes.

use std::path::{Path, PathBuf};

use super::super::settings::{
    done_tone, imported_draft, PendingNotes, MAX_IMPORT_NOTES, MAX_NOTES_BYTES,
};
use super::*;

/// Reads the picked files. Blocks, so run it off the UI thread.
fn read_note_files(paths: &[PathBuf]) -> Result<PendingNotes, String> {
    let mut pending = PendingNotes::default();
    let mut budget = MAX_NOTES_BYTES;
    for path in paths {
        if !pending.add_file(path, Path::new(""), &mut budget)? {
            return Err(format!(
                "The files must come to {} MB or less.",
                MAX_NOTES_BYTES / (1024 * 1024)
            ));
        }
        if pending.notes.len() > MAX_IMPORT_NOTES {
            return Err(format!(
                "Those files hold more than {MAX_IMPORT_NOTES} notes. Import fewer at a time."
            ));
        }
    }
    Ok(pending)
}

/// What was left out, as sentences to follow others. Empty if nothing was.
fn left_out(pending: &PendingNotes) -> String {
    let mut text = pending.left_out();
    if pending.empty > 0 {
        text.push_str(&format!(
            " {} held no notes.",
            counted(pending.empty, "file")
        ));
    }
    text
}

impl Controller {
    pub(super) fn pick_note_files(&mut self) {
        let session = self.session();
        let _ = slint::spawn_local(async move {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_title("Import notes")
                .add_filter("Text and Markdown", &["txt", "md", "markdown"])
                .pick_files()
                .await
            else {
                return;
            };
            let paths: Vec<PathBuf> = files.iter().map(|file| file.path().to_path_buf()).collect();
            let read = images::off_thread(move || read_note_files(&paths))
                .await
                .unwrap_or_else(|| Err("The files could not be read.".into()));
            with_controller(|controller| {
                let read = if session.is_open() {
                    read
                } else {
                    Err("The app was locked before the files were read.".into())
                };
                controller.import_notes(read);
            });
        });
    }

    /// Adds the notes to the notebook on screen, and opens one that came alone.
    fn import_notes(&mut self, read: Result<PendingNotes, String>) {
        let read = read.and_then(|pending| {
            if pending.notes.is_empty() {
                Err(format!("Nothing was imported.{}", left_out(&pending)))
            } else {
                Ok(pending)
            }
        });
        let pending = match read {
            Ok(pending) => pending,
            Err(message) => return toast(&self.ui, &message, NoticeTone::Error),
        };
        self.save_open_note();
        let (notebook_id, notebook) = self.note_import_target();
        let left_out = left_out(&pending);
        let done = format!(
            "Imported {} into \"{notebook}\".{left_out}",
            counted(pending.notes.len(), "note")
        );
        let tone = done_tone(!left_out.is_empty());
        let notes: Vec<(String, CoreNoteDraft)> = pending
            .notes
            .into_iter()
            .map(|(_, entry)| (new_id(), imported_draft(entry, notebook_id.clone())))
            .collect();
        if let [(id, _)] = notes.as_slice() {
            self.note_state.opening = Some(id.clone());
        }
        let ui = self.ui.clone();
        self.write(
            "import notes",
            move |ctx| {
                notes
                    .iter()
                    .map(|(id, draft)| note_write(ctx, id, draft))
                    .collect()
            },
            move |error| match error {
                None => toast(&ui, &done, tone),
                Some(_) => report(&ui, "import the notes")(error),
            },
        );
    }
}

/// For the debug driver, which has no file picker to press.
#[cfg(debug_assertions)]
pub fn drive_import_files(paths: &[PathBuf]) {
    with_controller(|controller| controller.import_notes(read_note_files(paths)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What reading `files`, each a name and its bytes, gives.
    fn read(files: &[(&str, &[u8])]) -> PendingNotes {
        let root = std::env::temp_dir().join(format!("sealbook-import-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|(name, bytes)| {
                let path = root.join(name);
                std::fs::write(&path, bytes).unwrap();
                path
            })
            .collect();
        let pending = read_note_files(&paths);
        std::fs::remove_dir_all(&root).unwrap();
        pending.unwrap()
    }

    #[test]
    fn each_file_is_a_note_named_by_its_heading_or_else_the_file() {
        let pending = read(&[
            ("plan.md", b"# The plan\n\n- One"),
            ("Shopping list.txt", b"Milk\nEggs"),
        ]);
        let found: Vec<(&str, &str)> = pending
            .notes
            .iter()
            .map(|(_, note)| (note.title.as_str(), note.body.as_str()))
            .collect();
        assert_eq!(
            found,
            [("The plan", "- One"), ("Shopping list", "Milk\nEggs")]
        );
        assert_eq!(left_out(&pending), "");
    }

    #[test]
    fn files_that_give_no_note_are_counted_and_the_rest_still_come_in() {
        let pending = read(&[
            ("good.md", b"Text"),
            ("empty.txt", b" \n"),
            ("picture.txt", &[0xff, 0xfe]),
        ]);
        assert_eq!(pending.notes.len(), 1);
        assert_eq!(
            left_out(&pending),
            " 1 file could not be read as text and skipped. 1 file held no notes."
        );
    }

    #[test]
    fn more_notes_than_an_import_may_hold_are_refused() {
        let path = std::env::temp_dir().join(format!("sealbook-import-{}.md", new_id()));
        std::fs::write(&path, "Text").unwrap();
        let read = read_note_files(&vec![path.clone(); MAX_IMPORT_NOTES + 1]);
        std::fs::remove_file(path).unwrap();
        assert!(read.unwrap_err().contains("more than 500 notes"));
    }
}
