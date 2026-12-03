//! The open note's editor: what it is told, what it draws, and when it writes.

use std::collections::HashMap;
use std::time::{Duration, Instant};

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
use crate::notes::bridge::{column_edges, menu, Photo};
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
        } else if self.editor.markdown() == self.saved_body {
            self.editor.reload(&note.body);
            self.saved_body = self.editor.markdown();
            self.held_body = note.body.clone();
            self.held_raw = note.raw.clone();
        }
        // Otherwise both sides changed the text. What is held stays, so the
        // next write is merged against it.

        let renamed = title != self.held_title;
        self.held_title = title.clone();
        let reload = renamed && self.title.trim() == self.saved_title && title != self.saved_title;
        if reload {
            self.title = title.clone();
            self.saved_title = title;
        }
        reload
    }
}

fn press_for(key: NoteKey, shift: bool, command: bool) -> Option<Press> {
    Some(match key {
        NoteKey::Enter => Press::Enter { shift, command },
        NoteKey::Backspace => Press::Backspace,
        NoteKey::Delete => Press::Delete,
        NoteKey::Up => Press::Up,
        NoteKey::Down => Press::Down,
        NoteKey::Tab => Press::Tab { shift },
        NoteKey::MoveUp => Press::MoveUp,
        NoteKey::MoveDown => Press::MoveDown,
        NoteKey::Bold => Press::Mark(Mark::Bold),
        NoteKey::Italic => Press::Mark(Mark::Italic),
        NoteKey::Strike => Press::Mark(Mark::Strike),
        NoteKey::Code => Press::Mark(Mark::Code),
        NoteKey::Undo => Press::Undo,
        NoteKey::Redo => Press::Redo,
        NoteKey::Escape => Press::Escape,
        NoteKey::SelectUp => Press::Extend(Side::Up),
        NoteKey::SelectDown => Press::Extend(Side::Down),
        NoteKey::SelectLeft => Press::Extend(Side::Left),
        NoteKey::SelectRight => Press::Extend(Side::Right),
        NoteKey::SelectAll => Press::SelectAll,
        NoteKey::DocStart => Press::DocStart { shift },
        NoteKey::DocEnd => Press::DocEnd { shift },
        NoteKey::Copy | NoteKey::Cut => return None,
    })
}

/// `choice` is the menu row, which for colour, height and alignment starts
/// with "none".
fn table_action_for(action: NoteTableAction, choice: usize) -> Option<TableAction> {
    let pick = choice.checked_sub(1);
    // A row past the menu's end names nothing, and must not read as "none".
    fn chosen<T: Copy>(pick: Option<usize>, from: &[T]) -> Option<Option<T>> {
        match pick {
            None => Some(None),
            Some(at) => from.get(at).copied().map(Some),
        }
    }
    Some(match action {
        NoteTableAction::InsertRow => TableAction::InsertRow,
        NoteTableAction::DeleteRow => TableAction::DeleteRow,
        NoteTableAction::InsertColumn => TableAction::InsertColumn,
        NoteTableAction::DeleteColumn => TableAction::DeleteColumn,
        NoteTableAction::Merge => TableAction::Merge,
        NoteTableAction::Split => TableAction::Split,
        NoteTableAction::Fill => {
            let fills: [TableFill; 6] = TABLE_FILLS;
            TableAction::Fill(chosen(pick, &fills)?)
        }
        NoteTableAction::Height => TableAction::Height(chosen(pick, &ROW_HEIGHTS)?),
        NoteTableAction::Align => {
            TableAction::Align(chosen(pick, &[Align::Left, Align::Center, Align::Right])?)
        }
        NoteTableAction::Delete => TableAction::Delete,
    })
}

/// Saves what a dragged column line left on screen.
fn resize_columns(editor: &mut NoteEditor, id: u64, line: usize, moved: f32, room: f32) {
    let Some(shares) = editor.column_shares(id) else {
        return;
    };
    let mut widths = fit_columns(&shares, room);
    let before = widths.clone();
    move_line(&mut widths, line, moved);
    // A click on the line, or a drag the minimum held back, changes nothing.
    if widths != before {
        editor.set_column_shares(id, Some(&shares_of(&widths)));
    }
}

/// The exact-height box: blank for automatic, otherwise whole pixels.
fn exact_height(typed: &str) -> Option<Option<u32>> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Some(None);
    }
    typed.parse().ok().filter(|height| *height > 0).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    Act(TableAction),
    SelectRows,
    SelectColumns,
}

/// What a cell's or a grip's menu offers for the selected cells. Only what can
/// be done is listed.
fn table_menu(state: TableState) -> Vec<(&'static str, MenuAction)> {
    use MenuAction::{Act, SelectColumns, SelectRows};
    let several_rows = state.area.bottom - state.area.top > 1;
    let several_columns = state.area.right - state.area.left > 1;
    [
        (true, "Insert row above", Act(TableAction::InsertRowAbove)),
        (true, "Insert row below", Act(TableAction::InsertRow)),
        (
            true,
            "Insert column left",
            Act(TableAction::InsertColumnLeft),
        ),
        (true, "Insert column right", Act(TableAction::InsertColumn)),
        (
            state.area.top > 0,
            "Move row up",
            Act(TableAction::MoveRowUp),
        ),
        (
            state.area.bottom < state.rows,
            "Move row down",
            Act(TableAction::MoveRowDown),
        ),
        (
            state.area.left > 0,
            "Move column left",
            Act(TableAction::MoveColumnLeft),
        ),
        (
            state.area.right < state.columns,
            "Move column right",
            Act(TableAction::MoveColumnRight),
        ),
        (state.can_merge, "Merge cells", Act(TableAction::Merge)),
        (state.can_split, "Split cell", Act(TableAction::Split)),
        (
            true,
            if several_rows {
                "Select rows"
            } else {
                "Select row"
            },
            SelectRows,
        ),
        (
            true,
            if several_columns {
                "Select columns"
            } else {
                "Select column"
            },
            SelectColumns,
        ),
        (
            state.can_delete_row,
            if several_rows {
                "Delete rows"
            } else {
                "Delete row"
            },
            Act(TableAction::DeleteRow),
        ),
        (
            state.can_delete_column,
            if several_columns {
                "Delete columns"
            } else {
                "Delete column"
            },
            Act(TableAction::DeleteColumn),
        ),
        (
            state.sized,
            "Even column widths",
            Act(TableAction::EvenColumns),
        ),
        (true, "Delete table", Act(TableAction::Delete)),
    ]
    .into_iter()
    .filter_map(|(offered, label, action)| offered.then_some((label, action)))
    .collect()
}

/// Makes sending `write` a merge from `held`, the stored note its text started
/// from. The vault merges a write whose base is not the server's revision, so
/// the base is given an older one. A note the server never had has no base.
fn merge_from(write: &mut PendingWrite, held: String) {
    if let Some(base) = &mut write.base {
        base.revision = base.revision.saturating_sub(1);
        base.payload = held;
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

/// A photo's name as its alt text, without what would end the markdown early.
fn alt_for(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '[' | ']' | '(' | ')') && !c.is_control())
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

    fn touch_note(&mut self) {
        let now = Instant::now();
        let Some(draft) = self.note_state.draft.as_mut() else {
            return;
        };
        draft.autosave.touch(now);
        if let Some(wait) = draft.autosave.due_in(now) {
            self.arm_autosave(wait);
        }
    }

    fn arm_autosave(&self, wait: Duration) {
        self.note_state
            .timer
            .start(TimerMode::SingleShot, wait, || {
                with_controller(|controller| controller.autosave_due());
            });
    }

    fn autosave_due(&mut self) {
        let Some(draft) = self.note_state.draft.as_ref() else {
            return;
        };
        match draft.autosave.due_in(Instant::now()) {
            Some(wait) if wait.is_zero() => {
                self.show_note_meta();
                self.save_open_note();
            }
            Some(wait) => self.arm_autosave(wait),
            None => {}
        }
    }

    /// Writes whatever of the open note is waiting. Called wherever the page can
    /// be left, before anything else writes the note, and before a lock. The
    /// vault takes writes in order, so one queued here lands first.
    pub(crate) fn save_open_note(&mut self) {
        let live = self.vault.is_some();
        let Some(draft) = self.note_state.draft.as_mut() else {
            return;
        };
        draft.autosave.clear();
        // Demo data is edited on screen only.
        if !live || !draft.dirty() {
            return;
        }
        let title = draft.title.trim().to_string();
        let body = draft.editor.markdown();
        let title_changed = draft.unwritten || title != draft.saved_title;
        let body_changed = draft.unwritten || body != draft.saved_body;
        let added = std::mem::take(&mut draft.added);
        let widths = std::mem::take(&mut draft.widths);
        let held_body = draft.held_body.clone();
        let held_raw = draft.held_raw.clone();
        let earlier: Vec<String> = draft.sent.iter().map(|(_, body)| body.clone()).collect();
        draft.sent.push((
            if title_changed {
                title.clone()
            } else {
                draft.held_title.clone()
            },
            if body_changed {
                body.clone()
            } else {
                held_body.clone()
            },
        ));
        draft.saved_title = title.clone();
        draft.saved_body = body.clone();
        draft.unwritten = false;

        let id = draft.id.clone();
        let written_id = id.clone();
        let retry = (added.clone(), widths.clone());
        self.write(
            "save note",
            move |ctx| {
                let Some(note) = ctx.model.notes().find(|note| note.id == written_id) else {
                    return Ok(Vec::new());
                };
                if !note.readable {
                    return Ok(Vec::new());
                }
                let mut next = model::draft_of(note);
                if title_changed {
                    next.title = title;
                }
                // The text moved on without the editor seeing it.
                let diverged = body_changed
                    && note.body != held_body
                    && note.body != body
                    && !earlier.contains(&note.body);
                if body_changed {
                    next.body = body;
                }
                for entry in added {
                    if !next.attachments.iter().any(|each| each.id == entry.id) {
                        next.attachments.push(entry);
                    }
                }
                for entry in &mut next.attachments {
                    if let Some(width) = widths.get(&entry.id) {
                        entry.display_width = Some(*width);
                    }
                }
                let mut write = note_write(ctx, &written_id, &next)?;
                if diverged {
                    merge_from(&mut write, held_raw);
                }
                Ok(vec![write])
            },
            move |error| {
                let Some(error) = error else { return };
                with_controller(|controller| {
                    toast(
                        &controller.ui,
                        &format!("Could not save the note: {error}"),
                        true,
                    );
                    // Kept, to go with the next edit or when the page is left.
                    if let Some(draft) = controller.draft_mut().filter(|draft| draft.id == id) {
                        draft.unwritten = true;
                        draft.added.extend(retry.0);
                        draft.widths.extend(retry.1);
                    }
                });
            },
        );
    }

    fn block_key(
        &mut self,
        id: i32,
        generation: i32,
        key: NoteKey,
        (shift, command): (bool, bool),
        (caret, anchor): (usize, usize),
    ) -> bool {
        self.release_find_focus();
        let Some(editor) = self.speaking(id, generation) else {
            // From an input already replaced, which must not act on the text.
            return true;
        };
        editor.selected(caret, anchor);
        if matches!(key, NoteKey::Copy | NoteKey::Cut) {
            return self.copy_cells(key == NoteKey::Cut);
        }
        let Some(press) = press_for(key, shift, command) else {
            return false;
        };
        let after = editor.focus().map(|focus| focus.block);
        if let Some(chosen) = editor.accept_command(press) {
            self.edited();
            self.after_command(chosen, after);
            return true;
        }
        let handled = editor.press(press, caret, anchor);
        if handled {
            self.edited();
        }
        handled
    }

    /// Copies the selected table cells as spreadsheet text. With fewer than two
    /// cells selected the key is left to the text input.
    fn copy_cells(&mut self, cut: bool) -> bool {
        let Some(editor) = self.draft_mut().map(|draft| &mut draft.editor) else {
            return false;
        };
        let Some(text) = editor.cell_range_text() else {
            return false;
        };
        if cut {
            editor.press(Press::Delete, 0, 0);
        }
        self.with_notes(|bridge| {
            bridge.set_copy_text(text.into());
            bridge.set_copy_request(bridge.get_copy_request() + 1);
        });
        if cut {
            self.edited();
        }
        true
    }

    /// A key pressed with whole blocks selected, when no block has the caret.
    fn selection_key(&mut self, key: NoteKey, shift: bool, command: bool) -> bool {
        let Some(editor) = self.draft_mut().map(|draft| &mut draft.editor) else {
            return false;
        };
        if !editor.blocks_selected() {
            return false;
        }
        if matches!(key, NoteKey::Copy | NoteKey::Cut) {
            let Some(text) = editor.selected_markdown() else {
                return false;
            };
            if key == NoteKey::Cut {
                editor.delete_selected_blocks();
            }
            self.with_notes(|bridge| {
                bridge.set_copy_text(text.into());
                bridge.set_copy_request(bridge.get_copy_request() + 1);
            });
            self.edited();
            return true;
        }
        let Some(press) = press_for(key, shift, command) else {
            return false;
        };
        let handled = editor.press(press, 0, 0);
        if handled {
            self.edited();
        }
        handled
    }

    fn selection_typed(&mut self, text: &str) -> bool {
        let Some(editor) = self.draft_mut().map(|draft| &mut draft.editor) else {
            return false;
        };
        if !editor.blocks_selected() || text.is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        editor.type_over_blocks(text);
        self.edited();
        true
    }

    fn block_edited(&mut self, id: i32, generation: i32, text: &str, caret: usize) {
        self.release_find_focus();
        if let Some(editor) = self.speaking(id, generation) {
            let block = editor.focus().map_or(0, |focus| focus.block);
            editor.typed(block, text, caret, Instant::now());
            self.edited();
        }
    }

    fn caret_moved(&mut self, id: i32, generation: i32, caret: usize, anchor: usize) {
        if let Some(editor) = self.speaking(id, generation) {
            editor.selected(caret, anchor);
        }
    }

    fn change_note(&mut self, change: impl FnOnce(&mut NoteEditor)) {
        if let Some(draft) = self.draft_mut() {
            change(&mut draft.editor);
            self.edited();
        }
    }

    /// A click on a block's drawn text.
    fn click_block(&mut self, id: i32, x: f32, y: f32) {
        self.release_find_focus();
        self.change_note(|editor| editor.focus_block(id as u64, None));
        self.click_again(x, y);
    }

    /// The menu for the selected cells, which a right click or a grip has just set.
    fn selection_menu(&self) -> ModelRc<MenuItem> {
        let state = self
            .note_state
            .draft
            .as_ref()
            .and_then(|draft| draft.editor.table_state());
        menu(
            state
                .map(table_menu)
                .unwrap_or_default()
                .into_iter()
                .map(|(label, action)| {
                    let danger = matches!(
                        action,
                        MenuAction::Act(
                            TableAction::DeleteRow
                                | TableAction::DeleteColumn
                                | TableAction::Delete
                        )
                    );
                    (label.to_string(), danger)
                }),
        )
    }

    /// A right click keeps a selection it lands in, and otherwise moves to the cell.
    fn cell_menu(&mut self, id: i32, (row, column): (usize, usize)) -> ModelRc<MenuItem> {
        self.change_note(|editor| editor.context_cell(id as u64, (row, column)));
        self.selection_menu()
    }

    fn grip_menu(&mut self, id: i32, rows: bool, index: usize) -> ModelRc<MenuItem> {
        self.change_note(|editor| {
            if rows {
                editor.select_row(id as u64, index);
            } else {
                editor.select_column(id as u64, index);
            }
        });
        self.selection_menu()
    }

    fn selection_menu_chosen(&mut self, index: usize) {
        self.change_note(|editor| {
            let Some(state) = editor.table_state() else {
                return;
            };
            match table_menu(state).get(index) {
                Some((_, MenuAction::Act(action))) => editor.table_action(*action),
                Some((_, MenuAction::SelectRows)) => editor.select_lines(true),
                Some((_, MenuAction::SelectColumns)) => editor.select_lines(false),
                None => {}
            }
        });
    }

    fn click_cell(&mut self, id: i32, (row, column): (usize, usize), extend: bool, at: (f32, f32)) {
        self.release_find_focus();
        let before = self.draft_mut().map(|draft| draft.editor.generation());
        self.change_note(|editor| editor.focus_cell(id as u64, (row, column), extend));
        // Only a cell that has just become the input needs the caret placed.
        if self.draft_mut().map(|draft| draft.editor.generation()) != before {
            self.click_again(at.0, at.1);
        }
    }

    /// Clicks the input that has just replaced the clicked text, in the same
    /// place, which puts the caret about where it was aimed.
    fn click_again(&mut self, x: f32, y: f32) {
        let ui = self.ui.clone();
        slint::Timer::single_shot(Duration::from_millis(20), move || {
            let Some(ui) = ui.upgrade() else { return };
            click_window(&ui, x, y);
        });
    }

    fn type_title(&mut self, id: &str, text: String) {
        if let Some(draft) = self.draft_mut().filter(|draft| draft.id == id) {
            draft.title = text.clone();
            // The title field reloads from the bridge when the screen comes
            // back, so it has to follow what was typed.
            self.with_notes(|bridge| bridge.set_note_title(text.into()));
            self.touch_note();
        }
    }

    fn leave_body(&mut self) {
        if let Some(draft) = self.draft_mut() {
            let selected = draft.editor.blocks_selected();
            if draft.editor.focus().is_some() || selected {
                draft.editor.clear_block_selection();
                draft.editor.blur();
                self.show_open_note();
            }
        }
    }

    fn open_link_box(&mut self) {
        let Some(draft) = self.note_state.draft.as_ref() else {
            return;
        };
        let Some(focus) = draft.editor.focus() else {
            return;
        };
        let current = draft.editor.link_here();
        self.note_state.dialog = Dialog::Link(focus);
        let choices = self.note_link_choices();
        self.with_notes(|bridge| {
            bridge.set_link_choices(ModelRc::new(VecModel::from(choices)));
            bridge.set_dialog_title("Link".into());
            bridge.set_dialog_name(current.into());
            bridge.set_dialog_error("".into());
            bridge.set_dialog(NotesDialog::Link);
        });
    }

    pub(super) fn save_link(&mut self, typed: &str) {
        let Dialog::Link(focus) = self.note_state.dialog else {
            return;
        };
        let href = if typed.trim().is_empty() {
            String::new()
        } else {
            match marks::address(typed) {
                Some(href) => href,
                None => {
                    self.with_notes(|bridge| {
                        bridge.set_dialog_error("Only web and mail addresses can be linked.".into())
                    });
                    return;
                }
            }
        };
        // Not through `close_note_dialog`, which would put the caret back first.
        self.note_state.dialog = Dialog::None;
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::None));
        self.change_note(|editor| editor.set_link(focus, &href));
    }

    /// The notes the link box offers, each with its notebook.
    fn note_link_choices(&self) -> Vec<Choice> {
        let data = self.source.note_data();
        let open = self.note_state.open.as_deref().unwrap_or_default();
        let books: Vec<_> = data
            .notebooks
            .iter()
            .copied()
            .filter(|book| !data.hidden.contains(&book.id))
            .collect();
        model::linkable(&data.notes, &data.hidden, open)
            .into_iter()
            // An id a link cannot spell would be saved as plain text.
            .filter(|note| note_link_id(&format!("{NOTE_LINK_PREFIX}{}", note.id)).is_some())
            .map(|note| {
                let filed = model::filed_in(note, &books);
                let book = books.iter().find(|book| book.id == filed);
                Choice {
                    key: note.id.as_str().into(),
                    label: note.title.as_str().into(),
                    detail: book
                        .map_or(sealbook_core::DEFAULT_NOTEBOOK_NAME, |book| &book.name)
                        .into(),
                    ..Default::default()
                }
            })
            .collect()
    }

    /// A note picked in the link box.
    fn link_note(&mut self, id: &str) {
        let Dialog::Link(focus) = self.note_state.dialog else {
            return;
        };
        let Some(title) = self.linked_note(id).map(|note| note.title.clone()) else {
            return;
        };
        self.note_state.dialog = Dialog::None;
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::None));
        self.change_note(|editor| editor.set_note_link(focus, id, &title));
    }

    fn pick_command(&mut self, index: usize) {
        let Some(draft) = self.draft_mut() else {
            return;
        };
        let Some(command) = draft
            .editor
            .slash_menu()
            .and_then(|(entries, _)| entries.get(index).map(|entry| entry.command))
        else {
            return;
        };
        let after = draft.editor.focus().map(|focus| focus.block);
        self.change_note(|editor| editor.run_command(command));
        self.after_command(command, after);
    }

    /// What a menu command needs beyond changing the text.
    fn after_command(&mut self, command: Command, block: Option<u64>) {
        match command {
            Command::Photo => self.pick_photo(block),
            Command::Link => self.open_link_box(),
            _ => {}
        }
    }

    fn block_links(&self, id: i32) -> Vec<String> {
        self.note_state
            .draft
            .iter()
            .flat_map(|draft| draft.editor.blocks())
            .find(|block| block.id as i32 == id)
            .map(|block| block.links())
            .unwrap_or_default()
    }

    fn block_menu(&self, id: i32) -> ModelRc<MenuItem> {
        let links = self.block_links(id).into_iter().map(|href| {
            let short = match note_link_id(&href) {
                Some(id) => self
                    .linked_note(id)
                    .map_or("a missing note", |note| &note.title),
                None => href.trim_start_matches("https://").trim_end_matches('/'),
            };
            (format!("Open {short}"), false)
        });
        menu(
            [
                ("Move up".to_string(), false),
                ("Move down".to_string(), false),
                ("Delete block".to_string(), true),
            ]
            .into_iter()
            .chain(links),
        )
    }

    fn block_menu_chosen(&mut self, id: i32, index: usize) {
        if let Some(link) = index.checked_sub(3) {
            if let Some(href) = self.block_links(id).get(link) {
                self.open_note_link(href);
            }
            return;
        }
        self.change_note(|editor| match index {
            0 => editor.move_up(id as u64),
            1 => editor.move_down(id as u64),
            _ => editor.remove_block(id as u64),
        });
    }

    fn drop_block(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<NotesBridge>();
        let (dragged, target) = (bridge.get_dragging(), bridge.get_drag_target());
        bridge.set_dragging(0);
        bridge.set_drag_target(0);
        if dragged > 0 && target > 0 && dragged != target {
            self.change_note(|editor| editor.drag_to(dragged as u64, target as u64));
        }
    }

    /// The line before column `line` was dragged `moved` pixels, in a table
    /// drawn `room` pixels wide.
    fn resize_columns(&mut self, id: i32, line: usize, moved: f32, room: f32) {
        self.change_note(|editor| resize_columns(editor, id as u64, line, moved, room));
    }

    fn resize_photo(&mut self, photo: String, width: i32) {
        let Ok(width) = u32::try_from(width) else {
            return;
        };
        if let Some(draft) = self.draft_mut() {
            draft.widths.insert(photo, width.max(1));
            self.edited();
        }
    }

    /// Asks for a picture and puts it after the block `after`, or at the end.
    fn pick_photo(&mut self, after: Option<u64>) {
        let Some(note) = self.draft_mut().map(|draft| draft.id.clone()) else {
            return;
        };
        if self.vault.is_none() {
            toast(
                &self.ui,
                "This is demo data, so photos can't be added.",
                true,
            );
            return;
        }
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Add a photo")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let name = file.file_name();
            // Checked before reading, so a huge file is never taken into memory.
            let size = std::fs::metadata(file.path()).map(|metadata| metadata.len());
            match size {
                Ok(size) if size <= attachments::max_size() => {}
                Ok(_) => {
                    let message = attachments::oversized_message(&[name]).unwrap_or_default();
                    toast(&ui, &message, true);
                    return;
                }
                Err(error) => {
                    toast(&ui, &format!("Could not read \"{name}\": {error}"), true);
                    return;
                }
            }
            let bytes = file.read().await;
            with_controller(|controller| controller.attach_photo(note, after, name, bytes));
        });
    }

    /// Uploads a picture and shows it in the note, if that is still open.
    fn attach_photo(&mut self, note: String, after: Option<u64>, name: String, bytes: Vec<u8>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let mime = attachments::mime_for(std::path::Path::new(&name));
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let prepared =
                crate::images::off_thread(move || (attachments::preview(&bytes), bytes)).await;
            let Some((Some(preview), bytes)) = prepared else {
                toast(
                    &ui,
                    &format!("\"{name}\" is too large, or is not a picture this app can read."),
                    true,
                );
                return;
            };
            toast(&ui, &format!("Uploading \"{name}\"..."), false);
            let uploaded = match vault.upload_attachment(bytes).await {
                Ok(Ok(uploaded)) => uploaded,
                Ok(Err(error)) => {
                    toast(&ui, &format!("Could not upload \"{name}\": {error}"), true);
                    return;
                }
                Err(_) => return,
            };
            let entry = attachments::entry(&name, mime, &uploaded, Some(preview));
            with_controller(|controller| {
                let Some(draft) = controller.draft_mut().filter(|draft| draft.id == note) else {
                    toast(
                        &controller.ui,
                        "The note was closed before its photo arrived.",
                        true,
                    );
                    return;
                };
                let photo = entry.id.clone();
                draft.added.push(entry);
                draft.editor.insert_image(after, photo, alt_for(&name));
                controller.edited();
            });
        });
    }

    fn insert_photo_here(&mut self) {
        let after = self
            .draft_mut()
            .and_then(|draft| draft.editor.focus())
            .map(|focus| focus.block);
        self.pick_photo(after);
    }
}

/// For the debug driver: adds a picture to the open note by the route a picked
/// file takes.
#[cfg(debug_assertions)]
pub fn drive_attach_photo() {
    with_controller(|controller| {
        let Some(note) = controller.draft_mut().map(|draft| draft.id.clone()) else {
            println!("drive: no open note to attach to");
            return;
        };
        let mut png = std::io::Cursor::new(Vec::new());
        let picture = image::RgbImage::from_fn(320, 200, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 160])
        });
        if let Err(error) = picture.write_to(&mut png, image::ImageFormat::Png) {
            eprintln!("drive photo: {error}");
            return;
        }
        controller.attach_photo(note, None, "drive.png".into(), png.into_inner());
    });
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

/// Clicks the window at a point.
fn click_window(ui: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        ui.window().dispatch_event(event);
    }
}

/// A click on the editor's text: follows the link under it, or else does
/// `otherwise`. Only the drawn text knows where its links are, so the click is
/// replayed to it with the layer over it stood aside.
fn unless_link(
    controller: &Shared,
    (x, y): (f32, f32),
    otherwise: impl FnOnce(&mut Controller) + 'static,
) {
    let controller = std::rc::Rc::downgrade(controller);
    // Deferred, as the click being replayed is still being delivered.
    slint::Timer::single_shot(Duration::ZERO, move || {
        let Some(controller) = controller.upgrade() else {
            return;
        };
        let ui = {
            let mut controller = controller.borrow_mut();
            controller.note_state.link_followed = false;
            controller.ui.upgrade()
        };
        let Some(ui) = ui else { return };
        let notes = ui.global::<NotesBridge>();
        notes.set_probing(true);
        // Not borrowed here: a link calls straight back into the controller.
        click_window(&ui, x, y);
        notes.set_probing(false);
        let mut controller = controller.borrow_mut();
        if !controller.note_state.link_followed {
            otherwise(&mut controller);
        }
    });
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
