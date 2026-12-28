//! Copying out of a note and pasting into one.

use super::*;
use crate::notes::copied;
use crate::notes::editor::doc;
use crate::NoticeTone;

pub(super) trait Board {
    fn put(&mut self, html: &str, plain: &str) -> Result<(), String>;
}

impl Board for arboard::Clipboard {
    fn put(&mut self, html: &str, plain: &str) -> Result<(), String> {
        self.set_html(html, Some(plain))
            .map_err(|error| error.to_string())
    }
}

/// The system clipboard with formatted text. Opened on first use and kept, as on
/// X11 and Wayland a copy lasts only as long as its owner does.
#[derive(Default)]
pub struct RichClipboard(Option<Box<dyn Board>>);

impl RichClipboard {
    #[cfg(test)]
    pub(super) fn with_board(board: Box<dyn Board>) -> Self {
        Self(Some(board))
    }

    fn put(&mut self, html: &str, plain: &str) -> Result<(), String> {
        if self.0.is_none() {
            // A test must not write over the clipboard of whoever runs it.
            if cfg!(test) {
                return Err("no clipboard in tests".into());
            }
            let opened = arboard::Clipboard::new().map_err(|error| error.to_string())?;
            self.0 = Some(Box::new(opened));
        }
        self.0
            .as_mut()
            .map_or(Ok(()), |board| board.put(html, plain))
    }
}

/// What was last copied from a note. Pasting it back finds its formatting here,
/// as an input reads only plain text off the clipboard.
pub(super) struct Copied {
    plain: String,
    markdown: String,
}

impl Controller {
    /// Copies or cuts whatever is selected. Returns whether anything was.
    pub(super) fn copy_text(&mut self, cut: bool) -> bool {
        if self.copy_cells(cut) {
            return true;
        }
        let Some(editor) = self.body_editor() else {
            return false;
        };
        let picked = editor.picked();
        if picked.is_empty() {
            return false;
        }
        let (plain, html) = (copied::plain(&picked), copied::html(&picked));
        let remembered = (!editor.part_of_code()).then(|| Copied {
            plain: plain.clone(),
            markdown: doc::to_markdown(&picked).trim_end().to_string(),
        });
        if let Err(error) = self.text_clipboard.put(&html, &plain) {
            eprintln!("could not copy with formatting: {error}");
            self.copy_plain(plain);
        }
        self.note_state.text.copied = remembered;
        if cut {
            if let Some(draft) = self.draft_mut() {
                draft.editor.cut_selected(Instant::now());
                self.edited();
            }
        }
        true
    }

    /// All of a code block's text, from its copy button.
    pub(super) fn copy_code(&mut self, id: i32) {
        let code = self
            .body_editor()
            .and_then(|editor| editor.blocks().iter().find(|block| block.id as i32 == id))
            .map(|block| block.text.clone());
        if let Some(code) = code {
            self.copy_plain(code);
            toast(&self.ui, "Code copied", NoticeTone::Success);
        }
    }

    pub(super) fn copy_markdown(&mut self) {
        let Some(editor) = self.body_editor() else {
            return;
        };
        let picked = editor.picked();
        if !picked.is_empty() {
            self.copy_plain(doc::to_markdown(&picked).trim_end().to_string());
        }
    }

    /// Through Slint's own copy, which the page makes.
    pub(super) fn copy_plain(&self, text: String) {
        self.with_notes(|bridge| {
            bridge.set_copy_text(text.into());
            bridge.set_copy_request(bridge.get_copy_request() + 1);
        });
    }

    /// Has the page read the clipboard, which comes back through `pasted`.
    pub(super) fn ask_to_paste(&self, plain: bool) {
        self.with_notes(|bridge| {
            bridge.set_paste_plain(plain);
            bridge.set_paste_request(bridge.get_paste_request() + 1);
        });
    }

    pub(super) fn pasted(&mut self, text: &str, plain: bool) {
        self.release_find_focus();
        let text = text.replace("\r\n", "\n");
        let Some(draft) = self.note_state.draft.as_mut() else {
            return;
        };
        let source = self
            .note_state
            .text
            .copied
            .as_ref()
            .filter(|copied| !plain && !draft.editor.in_code() && copied.plain == text)
            .map_or(text.as_str(), |copied| &copied.markdown);
        draft.editor.paste_over(source, plain, Instant::now());
        self.edited();
    }
}
