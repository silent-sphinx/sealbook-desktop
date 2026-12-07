//! The open note's editor: what it is told, what it draws, and when it writes.

mod keys;
mod links;
mod photos;
mod pointer;
mod save;
mod table;

#[cfg(debug_assertions)]
pub use photos::drive_attach_photo;

#[cfg(test)]
use photos::alt_for;
use pointer::unless_link;
#[cfg(test)]
use save::merge_from;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::app::menu::{sectioned, Section, Tone};
#[cfg(test)]
use table::resize_columns;
use table::{exact_height, table_action_for, table_menu, MenuAction};

use sealbook_core::markdown::{
    self, attachment_ids_in, note_link_id, Align, TableFill, NOTE_LINK_PREFIX, TABLE_FILLS,
};
use sealbook_core::{CoreNote, CoreNoteAttachment, PendingWrite};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, TimerMode, VecModel};

use super::{note_write, word_meta, Dialog};

mod find;
use crate::app::controller::{toast, with_controller, Controller, Shared};
use crate::contacts::attachments;
use crate::contacts::bridge::decode_photo;
use crate::notes::bridge::{column_edges, Photo};
use crate::notes::editor::autosave::Autosave;
use crate::notes::editor::doc::BlockKind;
use crate::notes::editor::marks::{self, Mark};
use crate::notes::editor::ops::{NoteEditor, Press, Side, TableAction, TableState};
use crate::notes::editor::rules::Command;
use crate::notes::editor::table::{fit_columns, move_line, shares_of, ROW_HEIGHTS};
use crate::notes::model;
use crate::notes::render;
use crate::{
    AppWindow, Choice, MenuItem, NoteHeading, NoteKey, NoteTableAction, NotesBridge, NotesDialog,
    Theme,
};
pub(super) use find::Find;

/// The open note while it can be changed.
pub(super) struct Draft {
    pub id: String,
    pub editor: NoteEditor,
    /// The title field's text.
    pub title: String,
    /// The title and markdown as last written, or as first read. An edit is
    /// whatever differs from these, so opening a note writes nothing.
    saved_title: String,
    saved_body: String,
    /// The stored note the editor's text descends from. A write goes against
    /// this, so a change made elsewhere meanwhile is merged and not overwritten.
    held_title: String,
    held_body: String,
    held_raw: String,
    /// Titles and bodies written that the vault has not shown back yet.
    sent: Vec<(String, String)>,
    /// Photos uploaded and widths dragged since the last write.
    added: Vec<CoreNoteAttachment>,
    widths: HashMap<String, u32>,
    /// The last write was refused, so the note differs from what is stored.
    unwritten: bool,
    /// Writes the vault has not answered yet.
    in_flight: u32,
    /// A refusal has been reported and no write has succeeded since.
    refused: bool,
    pub autosave: Autosave,
}

/// The title as the field shows it: an untitled note's is empty.
pub(super) fn field_title(note: &CoreNote) -> String {
    if note.title == sealbook_core::UNTITLED_NOTE_TITLE {
        String::new()
    } else {
        note.title.clone()
    }
}

impl Draft {
    pub fn new(note: &CoreNote) -> Self {
        let editor = NoteEditor::load(&note.body);
        let title = field_title(note);
        Self {
            id: note.id.clone(),
            saved_body: editor.markdown(),
            editor,
            saved_title: title.clone(),
            held_title: title.clone(),
            held_body: note.body.clone(),
            held_raw: note.raw.clone(),
            title,
            sent: Vec::new(),
            added: Vec::new(),
            widths: HashMap::new(),
            unwritten: false,
            in_flight: 0,
            refused: false,
            autosave: Autosave::default(),
        }
    }

    fn dirty(&self) -> bool {
        self.unwritten
            || !self.added.is_empty()
            || !self.widths.is_empty()
            || self.title.trim() != self.saved_title
            || self.editor.markdown() != self.saved_body
    }

    /// Records a write about to be queued.
    fn begin_write(&mut self, title: &str, body: &str) {
        let title_changed = self.unwritten || title != self.saved_title;
        let body_changed = self.unwritten || body != self.saved_body;
        let sent_title = if title_changed {
            title
        } else {
            &self.held_title
        };
        let sent_body = if body_changed { body } else { &self.held_body };
        self.sent
            .push((sent_title.to_string(), sent_body.to_string()));
        self.saved_title = title.to_string();
        self.saved_body = body.to_string();
        self.unwritten = false;
        self.in_flight += 1;
    }

    fn write_saved(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.refused = false;
    }

    /// Returns whether an earlier refusal is still standing.
    fn write_refused(
        &mut self,
        added: Vec<CoreNoteAttachment>,
        widths: HashMap<String, u32>,
    ) -> bool {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.unwritten = true;
        self.added.extend(added);
        for (id, width) in widths {
            self.widths.entry(id).or_insert(width);
        }
        std::mem::replace(&mut self.refused, true)
    }

    /// Whether the text may still not be in the vault, so the draft must be kept.
    fn unsettled(&self) -> bool {
        self.unwritten || self.in_flight > 0
    }

    /// Takes in the stored note as it now is. Returns whether the title field
    /// has to be loaded again.
    pub fn follow(&mut self, note: &CoreNote) -> bool {
        if note.raw == self.held_raw {
            return false;
        }
        let title = field_title(note);
        if let Some(at) = self
            .sent
            .iter()
            .position(|(sent_title, body)| *sent_title == title && *body == note.body)
        {
            self.sent.drain(..=at);
            self.held_title = title;
            self.held_body = note.body.clone();
            self.held_raw = note.raw.clone();
            return false;
        }

        if note.body == self.held_body {
            self.held_raw = note.raw.clone();
        } else if !self.unsettled() && self.editor.markdown() == self.saved_body {
            self.editor.reload(&note.body);
            self.saved_body = self.editor.markdown();
            self.held_body = note.body.clone();
            self.held_raw = note.raw.clone();
        }
        // Otherwise both sides changed the text. What is held stays, so the
        // next write is merged against it.

        let renamed = title != self.held_title;
        // After a failed write `saved_title` holds a title that was never stored.
        let retitled = self.title.trim() != self.saved_title
            || (self.unwritten && self.title.trim() != self.held_title);
        self.held_title = title.clone();
        let reload = renamed && !retitled && self.in_flight == 0 && title != self.saved_title;
        if reload {
            self.title = title.clone();
            self.saved_title = title;
        }
        reload
    }
}

/// The note's headings, as the outline lists them.
fn outline_of(editor: &NoteEditor) -> Vec<NoteHeading> {
    editor
        .blocks()
        .iter()
        .filter_map(|block| {
            let BlockKind::Heading(level) = block.kind else {
                return None;
            };
            let heading = markdown::Block::Heading {
                level,
                children: block.inline(),
            };
            let text = markdown::plain_text(&[heading]);
            (!text.is_empty()).then(|| NoteHeading {
                id: block.id as i32,
                level: i32::from(level),
                text: text.into(),
            })
        })
        .collect()
}

impl Controller {
    fn draft_mut(&mut self) -> Option<&mut Draft> {
        self.note_state.draft.as_mut()
    }

    /// The editor, if `id` and `generation` still name the input on screen.
    fn speaking(&mut self, id: i32, generation: i32) -> Option<&mut NoteEditor> {
        let editor = &mut self.draft_mut()?.editor;
        let current = editor.generation() as i32 == generation
            && editor.focus().is_some_and(|f| f.block as i32 == id);
        current.then_some(editor)
    }

    /// Draws the open note: the editor, or the stored text if it is read-only.
    pub(super) fn show_open_note(&mut self) {
        self.draw_open_note();
        self.show_note_meta();
    }

    /// The word count and date. Counting means writing out the whole note, so a
    /// keystroke leaves this to the autosave.
    fn show_note_meta(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(note) = self
            .note_state
            .open
            .as_deref()
            .and_then(|id| self.source.note(id))
        else {
            return;
        };
        let body = match &self.note_state.draft {
            Some(draft) => draft.editor.markdown(),
            None => note.body.clone(),
        };
        ui.global::<NotesBridge>()
            .set_note_meta(word_meta(&body, note.updated_at.as_deref()).into());
    }

    fn draw_open_note(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(note) = self
            .note_state
            .open
            .as_deref()
            .and_then(|id| self.source.note(id))
            .cloned()
        else {
            return;
        };
        let dark = ui.global::<Theme>().get_dark();
        self.notes.set_found(self.found_blocks());
        let outline = match &self.note_state.draft {
            Some(draft) if self.prefs.note_outline => outline_of(&draft.editor),
            _ => Vec::new(),
        };
        self.notes.show_outline(outline);
        let draft = self.note_state.draft.as_ref();
        let shown = match draft {
            Some(draft) => self.notes.prepare_editor(&draft.editor, dark),
            None => attachment_ids_in(&note.body),
        };
        let wanted: Vec<(CoreNoteAttachment, Option<u32>)> = note
            .attachments
            .iter()
            .chain(draft.iter().flat_map(|draft| &draft.added))
            .filter(|entry| shown.contains(&entry.id))
            .map(|entry| {
                // A width just dragged is ahead of the stored one.
                let dragged = draft.and_then(|draft| draft.widths.get(&entry.id).copied());
                (entry.clone(), dragged.or(entry.display_width))
            })
            .collect();
        for (entry, width) in wanted {
            self.note_state
                .photos
                .entry(entry.id.clone())
                .or_insert_with(|| Photo {
                    image: entry.thumbnail.as_deref().and_then(decode_photo),
                    ..Default::default()
                })
                .width = width;
            self.fetch_photo(entry);
        }

        match &self.note_state.draft {
            Some(draft) => {
                self.notes
                    .show_editor(&ui, &draft.editor, &self.note_state.photos, dark)
            }
            None => {
                self.notes
                    .show_body(&render::blocks(&note.body), &self.note_state.photos, dark)
            }
        }
    }

    /// After anything that may have changed the note: redraws it and arranges
    /// for the change to be written.
    fn edited(&mut self) {
        self.draw_open_note();
        // Whether anything changed is found out when the write comes due.
        self.touch_note();
    }
}

/// For the debug driver: the open note's markdown, as it would be written.
#[cfg(debug_assertions)]
pub fn drive_note_markdown() -> Option<String> {
    let mut body = None;
    with_controller(|controller| {
        body = controller.draft_mut().map(|draft| draft.editor.markdown());
    });
    body
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<NotesBridge>();
    macro_rules! on {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = std::rc::Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }
    // These can fire while the controller is busy, as an input is made or loses
    // focus, and are safe to miss then.
    macro_rules! when_free {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = std::rc::Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                if let Ok(mut $c) = shared.try_borrow_mut() {
                    $body
                }
            });
        }};
    }
    let at = |value: i32| usize::try_from(value).unwrap_or(0);

    let shared = std::rc::Rc::clone(controller);
    bridge.on_selection_key(move |key, shift, command| {
        shared.borrow_mut().selection_key(key, shift, command)
    });

    let shared = std::rc::Rc::clone(controller);
    bridge.on_selection_typed(move |text| shared.borrow_mut().selection_typed(&text));

    let shared = std::rc::Rc::clone(controller);
    bridge.on_block_key(move |id, generation, key, shift, command, caret, anchor| {
        shared.borrow_mut().block_key(
            id,
            generation,
            key,
            (shift, command),
            (at(caret), at(anchor)),
        )
    });
    on!(on_plain_paste, |c, on| c.plain_paste(on));
    on!(on_block_edited, |c, id, generation, text, caret| c
        .block_edited(id, generation, &text, at(caret)));
    when_free!(on_caret_moved, |c, id, generation, caret, anchor| c
        .caret_moved(id, generation, at(caret), at(anchor)));
    let shared = std::rc::Rc::clone(controller);
    bridge.on_focus_block(move |id, x, y| {
        unless_link(&shared, (x, y), move |c| c.click_block(id, x, y));
    });
    let shared = std::rc::Rc::clone(controller);
    bridge.on_focus_cell(move |id, row, column, extend, x, y| {
        let cell = (at(row), at(column));
        let click = move |c: &mut Controller| c.click_cell(id, cell, extend, (x, y));
        // Shift and a click selects cells, whatever is under it.
        if extend {
            click(&mut shared.borrow_mut());
        } else {
            unless_link(&shared, (x, y), click);
        }
    });
    on!(on_table_action, |c, action, choice| {
        if let Some(action) = table_action_for(action, at(choice)) {
            c.change_note(|editor| editor.table_action(action));
        }
    });
    on!(on_drag_blocks, |c, anchor, head| c.change_note(|editor| {
        editor.select_block_range(anchor as u64, head as u64)
    }));
    on!(on_drag_cells, |c,
                        id,
                        from_row,
                        from_column,
                        row,
                        column| c
        .change_note(|editor| editor.select_cells(
            id as u64,
            (at(from_row), at(from_column)),
            (at(row), at(column))
        )));
    let shared = std::rc::Rc::clone(controller);
    bridge.on_cell_menu(move |id, row, column| {
        shared.borrow_mut().cell_menu(id, (at(row), at(column)))
    });
    let shared = std::rc::Rc::clone(controller);
    bridge.on_grip_menu(move |id, rows, index| shared.borrow_mut().grip_menu(id, rows, at(index)));
    on!(on_table_menu_chosen, |c, index| c
        .selection_menu_chosen(at(index)));
    on!(on_table_exact_height, |c, typed| {
        if let Some(height) = exact_height(&typed) {
            c.change_note(|editor| editor.table_action(TableAction::Height(height)));
        }
    });
    on!(on_focus_end, |c| {
        c.release_find_focus();
        c.change_note(NoteEditor::focus_end)
    });
    on!(on_title_edited, |c, id, text| c
        .type_title(&id, text.into()));
    on!(on_title_accepted, |c| {
        c.save_open_note();
        c.release_find_focus();
        c.change_note(NoteEditor::focus_start)
    });
    when_free!(on_title_focused, |c| c.leave_body());
    // Also called when the screen changes, after which a redraw picks up a
    // theme changed in Settings.
    when_free!(on_commit_title, |c| {
        c.save_open_note();
        c.show_open_note()
    });
    on!(on_toggle_task, |c, id| c
        .change_note(|editor| editor.toggle_task(id as u64)));
    on!(on_pick_command, |c, index| c.pick_command(at(index)));
    on!(on_block_menu, |c, id| c.block_menu(id));
    on!(on_block_menu_chosen, |c, id, index| c
        .block_menu_chosen(id, at(index)));
    on!(on_drop_block, |c| c.drop_block());
    on!(on_insert_photo, |c| c.insert_photo_here());
    on!(on_resize_columns, |c, id, line, moved, room| c
        .resize_columns(id, at(line), moved, room));
    on!(on_even_columns, |c, id| c.change_note(
        |editor| editor.set_column_shares(id as u64, None)
    ));
    bridge.on_column_edges(|shares, room, line, moved| {
        column_edges(&shares, room, line.max(0) as usize, moved)
    });
    on!(on_resize_photo, |c, photo, width| c
        .resize_photo(photo.into(), width));
    on!(on_link_note, |c, id| c.link_note(&id));
    find::wire(ui, controller);
}

#[cfg(test)]
#[path = "editing_tests.rs"]
mod tests;
