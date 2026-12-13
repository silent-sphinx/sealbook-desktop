//! Selecting a note's text with the pointer, and the menu a right click opens.

use std::ops::Range;

use super::*;
use crate::notes::editor::doc::Block;
use crate::notes::editor::ops::selection::Point;
use crate::notes::editor::runs::Runs;
use crate::notes::editor::shown::Shown;
use crate::notes::layout::{self, lay_out, Laid, Place, Setting};
use crate::NoteSpot;

/// The open note when it can only be read. Its editor is never told to change it.
pub struct Viewer {
    id: String,
    body: String,
    editor: NoteEditor,
}

/// What the pointer and the clipboard are in the middle of.
#[derive(Default)]
pub struct TextState {
    press: Option<Pressed>,
    /// The rows the selection starts and ends in.
    pub(super) starts: Option<NoteSpot>,
    pub(super) ends: Option<NoteSpot>,
    /// Escape put the toolbar away for this selection.
    pub(super) dismissed: bool,
    pub(super) copied: Option<clipboard::Copied>,
    menu: Vec<TextAction>,
}

struct Pressed {
    at: Point,
    link: Option<String>,
    /// Let go where it began, which is a click and not a drag.
    click: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum TextAction {
    OpenLink(String),
    CopyLink(String),
    Cut,
    Copy,
    CopyMarkdown,
    Paste,
    PastePlain,
    Mark(Mark),
    Link,
    SelectAll,
}

impl TextAction {
    fn label(&self) -> &'static str {
        match self {
            Self::OpenLink(_) => "Open link",
            Self::CopyLink(_) => "Copy link",
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::CopyMarkdown => "Copy as Markdown",
            Self::Paste => "Paste",
            Self::PastePlain => "Paste as plain text",
            Self::Mark(Mark::Bold) => "Bold",
            Self::Mark(Mark::Italic) => "Italic",
            Self::Mark(Mark::Strike) => "Strikethrough",
            Self::Mark(Mark::Code) => "Code",
            Self::Link => "Link...",
            Self::SelectAll => "Select all",
        }
    }

    /// The keys for it, and whether Shift is one of them.
    fn keys(&self) -> Option<(char, bool)> {
        Some(match self {
            Self::Cut => ('X', false),
            Self::Copy => ('C', false),
            Self::Paste => ('V', false),
            Self::PastePlain => ('V', true),
            Self::Mark(Mark::Bold) => ('B', false),
            Self::Mark(Mark::Italic) => ('I', false),
            Self::Mark(Mark::Strike) => ('X', true),
            Self::Mark(Mark::Code) => ('E', false),
            Self::SelectAll => ('A', false),
            _ => return None,
        })
    }

    fn hint(&self) -> String {
        let Some((key, shift)) = self.keys() else {
            return String::new();
        };
        let modifiers = match (cfg!(target_os = "macos"), shift) {
            (true, false) => "\u{2318}",
            (true, true) => "\u{21e7}\u{2318}",
            (false, false) => "Ctrl+",
            (false, true) => "Ctrl+Shift+",
        };
        format!("{modifiers}{key}")
    }

    /// Entries of one group have no divider between them.
    fn group(&self) -> u8 {
        match self {
            Self::OpenLink(_) | Self::CopyLink(_) => 0,
            Self::Cut | Self::Copy | Self::CopyMarkdown => 1,
            Self::Paste | Self::PastePlain => 2,
            Self::Mark(_) | Self::Link => 3,
            Self::SelectAll => 4,
        }
    }
}

fn menu_items(actions: &[TextAction]) -> ModelRc<MenuItem> {
    let items: Vec<MenuItem> = actions
        .iter()
        .enumerate()
        .map(|(index, action)| MenuItem {
            label: action.label().into(),
            hint: action.hint().into(),
            starts_section: index > 0 && actions[index - 1].group() != action.group(),
            ..Default::default()
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

/// A row's text as it is laid out on the screen.
struct Drawn {
    laid: Laid,
    /// The piece of the block's shown text the row holds, or, for the block being
    /// typed in, all of its source.
    range: Range<usize>,
    source: bool,
    shown: Shown,
}

impl Drawn {
    /// The place in the block's shown text of one in the row's.
    fn shown_at(&self, at: usize) -> usize {
        let at = at.min(self.range.len());
        if self.source {
            self.shown.shown_at(at)
        } else {
            self.range.start + at
        }
    }
}

impl Controller {
    /// The open note's editor, which for one that can only be read is a viewer.
    pub(super) fn body_editor(&self) -> Option<&NoteEditor> {
        match &self.note_state.draft {
            Some(draft) => Some(&draft.editor),
            None => self.note_state.viewer.as_ref().map(|viewer| &viewer.editor),
        }
    }

    pub(super) fn body_editor_mut(&mut self) -> Option<&mut NoteEditor> {
        match &mut self.note_state.draft {
            Some(draft) => Some(&mut draft.editor),
            None => self
                .note_state
                .viewer
                .as_mut()
                .map(|viewer| &mut viewer.editor),
        }
    }

    /// Keeps a viewer on the stored text while the note has no draft.
    pub(super) fn follow_viewer(&mut self, note: &CoreNote) {
        if self.note_state.draft.is_some() {
            self.note_state.viewer = None;
            return;
        }
        let current = self
            .note_state
            .viewer
            .as_ref()
            .is_some_and(|viewer| viewer.id == note.id && viewer.body == note.body);
        if !current {
            self.note_state.viewer = Some(Viewer {
                id: note.id.clone(),
                body: note.body.clone(),
                editor: NoteEditor::load(&note.body),
            });
        }
    }

    fn block_at(&self, spot: &NoteSpot) -> Option<&Block> {
        self.body_editor()?
            .blocks()
            .iter()
            .find(|block| block.id as i32 == spot.id)
    }

    /// Lays out the text of the row a spot is in. None if it has none.
    fn drawn(&self, spot: &NoteSpot) -> Option<Drawn> {
        let block = self.block_at(spot).filter(|block| block.kind.is_text())?;
        let focus = self.body_editor()?.focus();
        let source = focus.is_some_and(|focus| focus.block == block.id && focus.cell.is_none());
        let shown = Shown::of(block);
        let code = matches!(block.kind, BlockKind::Code { .. });
        let heading = matches!(block.kind, BlockKind::Heading(_));
        let (range, marks) = if source {
            (0..block.text.len(), Vec::new())
        } else {
            let pieces = render::editor_pieces(block, "");
            let piece = pieces.get(usize::try_from(spot.piece).ok()?)?;
            let range = piece.start..piece.start + piece.length;
            let marks = if code {
                Vec::new()
            } else {
                Runs::new(&block.inline()).slice(range.clone()).stretches()
            };
            (range, marks)
        };
        let text = if source { &block.text } else { &shown.text };
        let setting = Setting {
            family: if code {
                layout::MONO_FAMILY
            } else {
                layout::NOTE_FAMILY
            },
            size: spot.size,
            weight: if heading { 700.0 } else { 400.0 },
            width: spot.width,
            scale: self.ui.upgrade()?.window().scale_factor(),
        };
        let laid = lay_out(&text[range.clone()], &marks, &setting);
        Some(Drawn {
            laid,
            range,
            source,
            shown,
        })
    }

    /// The place in the note nearest to a point.
    fn point(&self, spot: &NoteSpot) -> Option<Point> {
        let block = self.block_at(spot)?.id;
        let at = self.drawn(spot).map_or(0, |drawn| {
            drawn.shown_at(drawn.laid.offset_at(spot.x, spot.y))
        });
        Some(Point { block, at })
    }

    fn link_under(&self, spot: &NoteSpot) -> Option<String> {
        let block = self.block_at(spot).filter(|block| block.kind.is_prose())?;
        let drawn = self.drawn(spot)?;
        let at = drawn.shown_at(drawn.laid.character_at(spot.x, spot.y)?);
        Runs::new(&block.inline()).link_at(at).map(str::to_string)
    }

    /// Where the selected part of a row is drawn, from the top left of its text.
    pub(super) fn selected_lines(&self, spot: &NoteSpot) -> Option<Vec<Place>> {
        let editor = self.body_editor()?;
        let id = self.block_at(spot)?.id;
        let whole = || {
            vec![Place {
                x: 0.0,
                y: 0.0,
                width: spot.width,
                height: spot.height,
            }]
        };
        let Some(drawn) = self.drawn(spot) else {
            return Some(whole());
        };
        let part = if drawn.source {
            let (from, to) = editor.focus()?.range();
            from..to
        } else {
            let (_, part) = editor
                .selected_parts()
                .into_iter()
                .find(|(block, _)| *block == id)?;
            let within =
                |at: usize| at.clamp(drawn.range.start, drawn.range.end) - drawn.range.start;
            within(part.start)..within(part.end)
        };
        let lines = drawn.laid.places(part);
        // An empty line has nothing to measure.
        Some(if lines.is_empty() { whole() } else { lines })
    }

    /// Where a character of a row's drawn text is.
    #[cfg(test)]
    pub(super) fn drawn_place(&self, spot: &NoteSpot, at: usize) -> Place {
        let drawn = self.drawn(spot).unwrap();
        // Past the last character there is none to measure.
        let end = at >= drawn.range.len();
        let from = at - usize::from(end);
        let mut place = drawn.laid.places(from..from + 1)[0];
        if end {
            place.x += place.width - 2.0;
        }
        place
    }

    /// Gives the keyboard to the page where the selection is not in an input.
    pub(super) fn take_keys(&self) {
        let reading = self.note_state.draft.is_none();
        if reading || self.body_editor().is_some_and(NoteEditor::blocks_selected) {
            self.with_notes(|bridge| bridge.set_keys_request(bridge.get_keys_request() + 1));
        }
    }

    pub(super) fn text_pressed(&mut self, spot: NoteSpot, shift: bool) {
        self.release_find_focus();
        let Some(at) = self.point(&spot) else { return };
        let link = self.link_under(&spot);
        let Some(editor) = self.body_editor_mut() else {
            return;
        };
        let held = editor.anchor_point().filter(|_| shift);
        if let Some(anchor) = held {
            editor.select_text(anchor, at);
        } else if editor.blocks_selected() {
            editor.clear_block_selection();
        }
        self.note_state.text.dismissed = false;
        self.note_state.text.press = Some(Pressed {
            at: held.unwrap_or(at),
            link,
            click: held.is_none(),
        });
        self.draw_open_note();
        self.take_keys();
    }

    pub(super) fn text_dragged(&mut self, spot: NoteSpot) {
        let Some(head) = self.point(&spot) else {
            return;
        };
        let pressed = self.note_state.text.press.as_mut().map(|press| {
            press.click = false;
            press.at
        });
        self.note_state.text.dismissed = false;
        let Some(editor) = self.body_editor_mut() else {
            return;
        };
        // A drag out of an input was never pressed here, and goes on from there.
        let Some(anchor) = pressed.or_else(|| editor.anchor_point()) else {
            return;
        };
        let before = editor.blocks_selected();
        editor.select_text(anchor, head);
        self.draw_open_note();
        if !before {
            self.take_keys();
        }
    }

    pub(super) fn text_released(&mut self) {
        let Some(press) = self.note_state.text.press.take() else {
            return;
        };
        if !press.click {
            // Dragged back to where it began, which leaves a caret there.
            let nothing = self
                .body_editor()
                .is_some_and(|editor| !editor.blocks_selected());
            if nothing {
                self.place_caret(press.at);
            }
            self.take_keys();
            return;
        }
        match press.link {
            Some(link) => self.open_note_link(&link),
            None => self.place_caret(press.at),
        }
    }

    fn place_caret(&mut self, at: Point) {
        if let Some(draft) = self.draft_mut() {
            draft.editor.clear_block_selection();
            draft.editor.focus_shown(at.block, at.at);
        } else if let Some(editor) = self.body_editor_mut() {
            // Nothing is selected, but a Shift click goes on from here.
            editor.select_text(at, at);
        }
        self.draw_open_note();
        self.take_keys();
    }

    pub(super) fn text_double_clicked(&mut self, spot: NoteSpot) {
        let Some(drawn) = self.drawn(&spot) else {
            return;
        };
        let word = drawn.laid.word_at(spot.x, spot.y);
        let (from, to) = (drawn.shown_at(word.start), drawn.shown_at(word.end));
        let Some(editor) = self.body_editor_mut() else {
            return;
        };
        let block = spot.id as u64;
        editor.select_text(Point { block, at: from }, Point { block, at: to });
        self.note_state.text.press = None;
        self.draw_open_note();
        self.take_keys();
    }

    pub(super) fn select_all_text(&mut self) {
        if let Some(editor) = self.body_editor_mut() {
            editor.select_all_blocks();
            self.draw_open_note();
            self.take_keys();
        }
    }

    /// Whether a point is on the text that is selected.
    fn on_selection(&self, spot: &NoteSpot) -> bool {
        let (Some(editor), Some(at)) = (self.body_editor(), self.point(spot)) else {
            return false;
        };
        if let Some(drawn) = self.drawn(spot).filter(|drawn| drawn.source) {
            let (from, to) = editor.focus().map_or((0, 0), |focus| focus.range());
            let at = drawn.laid.offset_at(spot.x, spot.y);
            return from < to && (from..=to).contains(&at);
        }
        editor
            .selected_parts()
            .iter()
            .any(|(block, part)| *block == at.block && (part.start..=part.end).contains(&at.at))
    }

    /// What a right click offers. It keeps a selection it lands on, and otherwise
    /// moves to where it was.
    pub(super) fn text_menu(&mut self, spot: NoteSpot, (x, y): (f32, f32)) {
        self.release_find_focus();
        if self.block_at(&spot).is_none() {
            return;
        }
        let link = self.link_under(&spot);
        if !self.on_selection(&spot) {
            let caret = self
                .drawn(&spot)
                .filter(|drawn| drawn.source)
                .map(|drawn| drawn.laid.offset_at(spot.x, spot.y));
            let typed = self.block_at(&spot).is_some_and(|b| b.kind.is_text());
            let at = self.point(&spot);
            match (caret, at, self.draft_mut()) {
                (Some(caret), _, Some(draft)) => {
                    draft.editor.focus_block(spot.id as u64, Some(caret));
                    self.draw_open_note();
                }
                (_, Some(at), _) if typed => self.place_caret(at),
                // A photo, table or divider is selected instead.
                (_, Some(at), _) => {
                    if let Some(editor) = self.body_editor_mut() {
                        editor.select_block(at.block);
                    }
                    self.draw_open_note();
                    self.take_keys();
                }
                _ => return,
            }
        }
        let actions = self.text_actions(link);
        if actions.is_empty() {
            return;
        }
        self.with_notes(|bridge| {
            bridge.set_text_menu_items(menu_items(&actions));
            bridge.set_text_menu_x(x);
            bridge.set_text_menu_y(y);
            bridge.set_text_menu_request(bridge.get_text_menu_request() + 1);
        });
        self.note_state.text.menu = actions;
    }

    fn text_actions(&self, link: Option<String>) -> Vec<TextAction> {
        let Some(editor) = self.body_editor() else {
            return Vec::new();
        };
        let editable = self.note_state.draft.is_some();
        let selected = !editor.picked().is_empty();
        let mut out = Vec::new();
        if let Some(link) = link {
            out.push(TextAction::OpenLink(link.clone()));
            // A link to a note means nothing outside the app.
            if note_link_id(&link).is_none() {
                out.push(TextAction::CopyLink(link));
            }
        }
        if selected {
            if editable {
                out.push(TextAction::Cut);
            }
            out.extend([TextAction::Copy, TextAction::CopyMarkdown]);
        }
        if editable {
            out.extend([TextAction::Paste, TextAction::PastePlain]);
            if selected && editor.takes_marks() {
                out.extend(
                    [Mark::Bold, Mark::Italic, Mark::Strike, Mark::Code].map(TextAction::Mark),
                );
                if editor.link_focus().is_some() {
                    out.push(TextAction::Link);
                }
            }
        }
        out.push(TextAction::SelectAll);
        out
    }

    pub(super) fn text_menu_chosen(&mut self, index: usize) {
        let Some(action) = self.note_state.text.menu.get(index).cloned() else {
            return;
        };
        match action {
            TextAction::OpenLink(link) => return self.open_note_link(&link),
            TextAction::CopyLink(link) => self.copy_plain(link),
            TextAction::Cut | TextAction::Copy => {
                self.copy_text(action == TextAction::Cut);
            }
            TextAction::CopyMarkdown => self.copy_markdown(),
            TextAction::Paste | TextAction::PastePlain => {
                self.ask_to_paste(action == TextAction::PastePlain);
            }
            TextAction::Mark(mark) => return self.format(mark),
            TextAction::Link => return self.open_link_box(),
            TextAction::SelectAll => return self.select_all_text(),
        }
        self.take_keys();
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<NotesBridge>();
    define_on!(bridge, controller);
    on!(on_text_pressed, |c, spot, shift| c
        .text_pressed(spot, shift));
    on!(on_text_dragged, |c, spot| c.text_dragged(spot));
    on!(on_text_released, |c| c.text_released());
    on!(on_text_double_clicked, |c, spot| c
        .text_double_clicked(spot));
    on!(on_text_menu, |c, spot, x, y| c.text_menu(spot, (x, y)));
    on!(on_text_menu_chosen, |c, index| c.text_menu_chosen(
        usize::try_from(index).unwrap_or(usize::MAX)
    ));
}
