//! The Notes screen's half of the controller: what it shows and the writes its
//! actions make.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use sealbook_core::markdown::{note_link_id, safe_href};
use sealbook_core::{
    default_notebook_id, CoreError, CoreNote, CoreNoteAttachment, CoreNoteDraft, CoreNotebook,
    CorePayloadKind, PendingWrite, UNTITLED_NOTE_TITLE,
};
use sealbook_vault::edits::{new_id, NotebookEdit};
use sealbook_vault::{trash, EditContext};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

mod editing;

use editing::Draft;
#[cfg(debug_assertions)]
pub use editing::{drive_attach_photo, drive_note_markdown};

use super::{report, toast, with_controller, Controller, Shared, Source};
use crate::app::menu::sectioned;
use crate::contacts::attachments;
use crate::contacts::books;
use crate::images;
use crate::notes::bridge::{colour, menu, Photo};
use crate::notes::editor::ops::Focus;
use crate::notes::model::{self, Inputs, NotebookAction, NotesView, TrashItem, SORTS};
use crate::{AccentOption, AppWindow, MenuItem, NoteCrumb, NotesBridge, NotesDialog};

/// What a confirmation is about to do.
#[derive(Clone, Debug)]
enum Pending {
    TrashNotes(Vec<String>),
    TrashNotebook(String),
    Purge(String),
}

#[derive(Clone, Debug, Default)]
enum Dialog {
    #[default]
    None,
    RenameNote(String),
    Notebook {
        /// None while a new notebook is being made.
        id: Option<String>,
        parent: Option<String>,
    },
    Confirm(Pending),
    /// A link being added to the text that had this selection.
    Link(Focus),
}

/// What the Notes screen is looking at, kept on the controller.
#[derive(Default)]
pub struct NoteState {
    pub(super) view: NotesView,
    query: String,
    picked: HashSet<String>,
    /// Where a Shift-click selects from.
    anchor: Option<String>,
    /// The ids listed, in order.
    listed: Vec<String>,
    open: Option<String>,
    /// A note just made, opened once the vault reports it.
    opening: Option<String>,
    /// The note the title field was last loaded for.
    shown: Option<String>,
    /// The open note's editor. None while there is none, or it can only be read.
    draft: Option<Draft>,
    timer: slint::Timer,
    find: Option<editing::Find>,
    /// Set by any link clicked, for the editor to tell a link from other text.
    link_followed: bool,
    dialog: Dialog,
    parent_choices: Vec<Option<String>>,
    /// Where "Move to" can send a note, matching the menu's rows.
    move_targets: Vec<String>,
    photos: HashMap<String, Photo>,
    /// Photos whose full picture has been asked for.
    requested: HashSet<String>,
}

/// The vault's notes, wherever the data on screen comes from.
struct NoteData<'a> {
    notes: Vec<&'a CoreNote>,
    notebooks: Vec<&'a CoreNotebook>,
    hidden: HashSet<String>,
    trash: Vec<TrashItem>,
}

impl Source {
    fn note_data(&self) -> NoteData<'_> {
        match self {
            Source::Demo(data) => NoteData {
                notes: data.notes.iter().collect(),
                notebooks: data.notebooks.iter().collect(),
                hidden: HashSet::new(),
                trash: Vec::new(),
            },
            Source::Live(vault) => NoteData {
                notes: vault.notes().collect(),
                notebooks: vault.notebooks().collect(),
                hidden: trash::hidden(vault),
                trash: trash::roots(vault, jiff::Timestamp::now().as_second())
                    .into_iter()
                    .filter(|root| {
                        matches!(root.kind, CorePayloadKind::Note | CorePayloadKind::Notebook)
                    })
                    .map(|root| TrashItem {
                        id: root.id,
                        days_left: root.days_left,
                        contained: root.contained,
                    })
                    .collect(),
            },
        }
    }

    fn note(&self, id: &str) -> Option<&CoreNote> {
        match self {
            Source::Demo(data) => data.notes.iter().find(|note| note.id == id),
            Source::Live(vault) => vault.notes().find(|note| note.id == id),
        }
    }

    fn notebook(&self, id: &str) -> Option<&CoreNotebook> {
        match self {
            Source::Demo(data) => data.notebooks.iter().find(|book| book.id == id),
            Source::Live(vault) => vault.notebooks().find(|book| book.id == id),
        }
    }
}

/// A note's write, refused if it would not fit a vault object.
fn note_write(
    ctx: &EditContext<'_>,
    id: &str,
    draft: &CoreNoteDraft,
) -> Result<PendingWrite, CoreError> {
    let write = ctx.editor.note(id, draft)?;
    if !model::payload_fits(&write.payload) {
        return Err(CoreError::malformed(
            "This note is too large to store (the limit is 8 MB).",
        ));
    }
    Ok(write)
}

/// The writes that move `picked`, and everything inside them, to `target`.
fn move_writes(
    ctx: &EditContext<'_>,
    picked: &[String],
    target: &str,
) -> Result<Vec<PendingWrite>, CoreError> {
    let hidden = trash::hidden(ctx.model);
    let notes: Vec<&CoreNote> = ctx
        .model
        .notes()
        .filter(|note| !hidden.contains(&note.id))
        .collect();
    let moving: HashSet<String> = model::with_subtrees(&notes, picked).into_iter().collect();
    notes
        .iter()
        // A note from a newer build is left where it is rather than rewritten.
        .filter(|note| moving.contains(&note.id) && note.readable && note.notebook_id != target)
        .map(|note| {
            let mut draft = model::draft_of(note);
            draft.notebook_id = target.to_string();
            note_write(ctx, &note.id, &draft)
        })
        .collect()
}

fn trash_writes(ctx: &EditContext<'_>, ids: &[String]) -> Result<Vec<PendingWrite>, CoreError> {
    let mut writes = Vec::new();
    for id in ids {
        writes.extend(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?);
    }
    Ok(writes)
}

fn counted(count: usize) -> String {
    match count {
        1 => "1 note".into(),
        count => format!("{count} notes"),
    }
}

fn word_meta(body: &str, updated_at: Option<&str>) -> String {
    let words = model::word_count(body);
    let mut meta = match words {
        1 => "1 word".to_string(),
        words => format!("{words} words"),
    };
    let updated = model::day_label(updated_at);
    if !updated.is_empty() {
        meta.push_str(&format!("  ·  Edited {updated}"));
    }
    meta
}

/// The notebooks a note can be filed in, `(id, name indented by depth)` in sidebar order.
fn notebook_targets(data: &NoteData<'_>) -> Vec<(String, String)> {
    let books: Vec<&CoreNotebook> = data
        .notebooks
        .iter()
        .copied()
        .filter(|book| !data.hidden.contains(&book.id))
        .collect();
    let mut targets: Vec<(String, String)> = model::tree_order(&books)
        .into_iter()
        .filter(|(id, _, _)| !books.iter().any(|b| b.id == *id && b.archived))
        .map(|(id, name, depth)| (id, format!("{}{name}", "  ".repeat(depth as usize))))
        .collect();
    if !targets.iter().any(|(id, _)| *id == default_notebook_id()) {
        targets.insert(
            0,
            (
                default_notebook_id(),
                sealbook_core::DEFAULT_NOTEBOOK_NAME.into(),
            ),
        );
    }
    targets
}

impl Controller {
    fn with_notes(&self, apply: impl FnOnce(&NotesBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<NotesBridge>());
        }
    }

    pub(super) fn refresh_notes(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = self.source.note_data();
        let state = &mut self.note_state;

        // The notebook being viewed may have been trashed on another device.
        if let NotesView::Notebook(id) = &state.view {
            if data.hidden.contains(id) {
                state.view = NotesView::Overview;
            }
        }
        let snapshot = model::build(&Inputs {
            notes: &data.notes,
            notebooks: &data.notebooks,
            hidden: &data.hidden,
            trash: &data.trash,
            view: &state.view,
            query: &state.query,
            sort: self.prefs.note_sort,
        });
        state.listed = snapshot.rows.iter().map(|row| row.id.clone()).collect();
        let listed: HashSet<&String> = state.listed.iter().collect();
        state.picked.retain(|id| listed.contains(id));

        let live = |id: &String| {
            data.notes
                .iter()
                .any(|note| note.id == *id && !data.hidden.contains(id))
        };
        if state.opening.as_ref().is_some_and(live) {
            state.open = state.opening.take();
        }
        // A note trashed or purged elsewhere closes its page.
        if !state.open.as_ref().is_some_and(live) {
            state.open = None;
        }

        let books: Vec<&CoreNotebook> = data
            .notebooks
            .iter()
            .copied()
            .filter(|book| !data.hidden.contains(&book.id))
            .collect();
        let targets = notebook_targets(&data);
        state.move_targets = targets.iter().map(|(id, _)| id.clone()).collect();

        self.notes
            .show(&ui, &state.view.key(), &snapshot, &state.picked);
        let bridge = ui.global::<NotesBridge>();
        bridge.set_query(state.query.as_str().into());
        bridge.set_table_view(self.prefs.note_table);
        bridge.set_outline_open(self.prefs.note_outline);
        let current = SORTS
            .iter()
            .position(|(sort, _)| *sort == self.prefs.note_sort)
            .unwrap_or(0);
        bridge.set_sort_label(SORTS[current].1.into());
        bridge.set_sort_items(menu(SORTS.iter().enumerate().map(|(index, (_, label))| {
            let tick = if index == current { "\u{2713} " } else { "" };
            (format!("{tick}{label}"), false)
        })));
        bridge.set_move_items(menu(targets.iter().map(|(_, name)| (name.clone(), false))));

        let open = state
            .open
            .as_ref()
            .and_then(|id| data.notes.iter().find(|note| note.id == *id))
            .map(|note| (*note).clone());
        let notebook_name = open.as_ref().map(|note| {
            let id = model::filed_in(note, &books);
            books.iter().find(|book| book.id == id).map_or_else(
                || sealbook_core::DEFAULT_NOTEBOOK_NAME.to_string(),
                |book| book.name.clone(),
            )
        });
        let backlinks: Vec<NoteCrumb> = open.as_ref().map_or_else(Vec::new, |open| {
            model::backlinks(&data.notes, &data.hidden, &open.id)
                .into_iter()
                .map(|note| NoteCrumb {
                    id: note.id.as_str().into(),
                    name: note.title.as_str().into(),
                })
                .collect()
        });
        drop(books);
        drop(data);
        if !bridge.get_backlinks().iter().eq(backlinks.iter().cloned()) {
            bridge.set_backlinks(ModelRc::new(VecModel::from(backlinks)));
        }

        let Some(note) = open else {
            bridge.set_open_id("".into());
            // The note may have gone to the trash elsewhere with text unwritten.
            self.save_open_note();
            self.note_state.draft = None;
            self.note_state.shown = None;
            self.notes.clear_body();
            self.end_find();
            return;
        };
        if self
            .note_state
            .draft
            .as_ref()
            .is_some_and(|draft| draft.id != note.id || !note.readable)
        {
            self.save_open_note();
            self.note_state.draft = None;
        }
        let mut reload = self.note_state.shown.as_ref() != Some(&note.id);
        if reload {
            self.end_find();
        }
        match &mut self.note_state.draft {
            Some(draft) => reload |= draft.follow(&note),
            None if note.readable => self.note_state.draft = Some(Draft::new(&note)),
            // Read-only, so the field only ever shows what is stored.
            None => reload = true,
        }
        let title = self
            .note_state
            .draft
            .as_ref()
            .map_or_else(|| editing::field_title(&note), |draft| draft.title.clone());
        bridge.set_note_notebook(notebook_name.unwrap_or_default().into());
        bridge.set_note_read_only(!note.readable);
        if reload {
            bridge.set_note_title(title.into());
            self.note_state.shown = Some(note.id.clone());
        }
        bridge.set_open_id(note.id.as_str().into());
        if reload {
            bridge.set_note_revision(bridge.get_note_revision() + 1);
        }
        self.show_open_note();
    }

    /// Replaces a photo's preview with the whole picture, once per unlock.
    fn fetch_photo(&mut self, entry: CoreNoteAttachment) {
        let (Some(vault), Some(reference)) =
            (self.vault.clone(), attachments::reference_of(&entry))
        else {
            if let Some(photo) = self.note_state.photos.get_mut(&entry.id) {
                photo.failed = photo.image.is_none();
            }
            return;
        };
        if !self.note_state.requested.insert(entry.id.clone()) {
            return;
        }
        let _ = slint::spawn_local(async move {
            let bytes = match vault.attachment(reference).await {
                Ok(Ok(bytes)) => Some(bytes),
                Ok(Err(error)) => {
                    eprintln!("load note photo: {error}");
                    None
                }
                Err(_) => None,
            };
            let downloaded = bytes.is_some();
            let pixels = match bytes {
                Some(bytes) => images::off_thread(move || {
                    images::decode(&bytes, images::FULL)
                        .ok()
                        .map(images::to_pixels)
                })
                .await
                .flatten(),
                None => None,
            };
            let image = pixels.map(slint::Image::from_rgba8);
            with_controller(|controller| {
                // A lock since the request has dropped the entry.
                let Some(photo) = controller.note_state.photos.get_mut(&entry.id) else {
                    return;
                };
                match image {
                    Some(image) => photo.image = Some(image),
                    None => photo.failed = photo.image.is_none(),
                }
                // This asks for every photo not marked as requested, so a
                // failed one must stay marked until the redraw is over.
                controller.show_open_note();
                // A later redraw may try the download again, for instance once
                // back online. A refused picture would only be refused again.
                if !downloaded {
                    controller.note_state.requested.remove(&entry.id);
                }
            });
        });
    }

    fn rename_note(&mut self, id: String, typed: String) {
        let Some(note) = self.source.note(&id) else {
            return;
        };
        let typed = typed.trim().to_string();
        let unchanged =
            typed == note.title || (typed.is_empty() && note.title == UNTITLED_NOTE_TITLE);
        if unchanged || !note.readable {
            return;
        }
        self.write(
            "rename note",
            move |ctx| {
                let Some(note) = ctx.model.notes().find(|note| note.id == id) else {
                    return Ok(Vec::new());
                };
                let mut draft = model::draft_of(note);
                draft.title = typed;
                Ok(vec![note_write(ctx, &id, &draft)?])
            },
            report(&self.ui, "rename the note"),
        );
    }

    fn select_notes_view(&mut self, key: &str) {
        self.save_open_note();
        let state = &mut self.note_state;
        state.view = NotesView::from_key(key);
        state.query.clear();
        state.picked.clear();
        state.open = None;
        state.opening = None;
        self.refresh_notes();
    }

    fn set_note_search(&mut self, query: String) {
        self.note_state.query = query;
        self.refresh_notes();
    }

    fn toggle_note_outline(&mut self) {
        self.prefs.note_outline = !self.prefs.note_outline;
        self.save_prefs();
        let open = self.prefs.note_outline;
        self.with_notes(|bridge| bridge.set_outline_open(open));
        self.show_open_note();
    }

    fn pick_note_sort(&mut self, index: usize) {
        if let Some((sort, _)) = SORTS.get(index) {
            self.prefs.note_sort = *sort;
            self.save_prefs();
            self.refresh_notes();
        }
    }

    fn set_note_table_view(&mut self, table: bool) {
        self.prefs.note_table = table;
        self.save_prefs();
        self.refresh_notes();
    }

    /// Opens a note from search, over the unfiltered overview.
    pub(super) fn focus_note(&mut self, id: String) {
        if self.source.note(&id).is_none() {
            return;
        }
        self.note_state.view = NotesView::Overview;
        self.note_state.query.clear();
        self.note_state.opening = None;
        // The page is rebuilt on arrival, and the title it would load predates any typing.
        self.note_state.shown = None;
        self.open_note(id);
    }

    pub(super) fn open_note(&mut self, id: String) {
        self.save_open_note();
        self.note_state.picked.clear();
        self.note_state.open = Some(id);
        self.refresh_notes();
    }

    fn close_note(&mut self) {
        self.save_open_note();
        self.note_state.open = None;
        self.refresh_notes();
    }

    fn new_note(&mut self) {
        self.save_open_note();
        let notebook_id = match &self.note_state.view {
            NotesView::Notebook(id) => id.clone(),
            _ => default_notebook_id(),
        };
        let id = new_id();
        self.note_state.opening = Some(id.clone());
        self.write(
            "add note",
            move |ctx| {
                let draft = CoreNoteDraft {
                    notebook_id,
                    ..Default::default()
                };
                Ok(vec![note_write(ctx, &id, &draft)?])
            },
            report(&self.ui, "add the note"),
        );
    }

    fn press_note(&mut self, id: String, command: bool, shift: bool) {
        if shift || command || !self.note_state.picked.is_empty() {
            self.pick_note(id, shift);
        } else {
            self.open_note(id);
        }
    }

    fn pick_note(&mut self, id: String, shift: bool) {
        let state = &mut self.note_state;
        let at = |wanted: &str| state.listed.iter().position(|each| each == wanted);
        let range = state
            .anchor
            .as_deref()
            .filter(|_| shift)
            .and_then(|anchor| Some((at(anchor)?, at(&id)?)));
        match range {
            Some((from, to)) => {
                let span = from.min(to)..=from.max(to);
                state.picked.extend(state.listed[span].iter().cloned());
            }
            None => {
                if !state.picked.remove(&id) {
                    state.picked.insert(id.clone());
                }
                state.anchor = Some(id);
            }
        }
        self.refresh_notes();
    }

    fn select_all_notes(&mut self) {
        let state = &mut self.note_state;
        if state.picked.len() == state.listed.len() {
            state.picked.clear();
        } else {
            state.picked = state.listed.iter().cloned().collect();
        }
        self.refresh_notes();
    }

    fn clear_note_selection(&mut self) {
        self.note_state.picked.clear();
        self.refresh_notes();
    }

    /// The picked ids in the order they are listed.
    fn picked_notes(&self) -> Vec<String> {
        self.note_state
            .listed
            .iter()
            .filter(|id| self.note_state.picked.contains(*id))
            .cloned()
            .collect()
    }

    fn move_notes(&mut self, picked: Vec<String>, target: String) {
        if picked.is_empty() {
            return;
        }
        self.note_state.picked.clear();
        self.write(
            "move notes",
            move |ctx| move_writes(ctx, &picked, &target),
            report(&self.ui, "move the notes"),
        );
        self.refresh_notes();
    }

    fn move_selected(&mut self, index: usize) {
        if let Some(target) = self.note_state.move_targets.get(index).cloned() {
            self.move_notes(self.picked_notes(), target);
        }
    }

    fn move_selected_to_new(&mut self, name: String) {
        let name = name.trim().to_string();
        let picked = self.picked_notes();
        if name.is_empty() || picked.is_empty() {
            return;
        }
        self.note_state.picked.clear();
        self.write(
            "move notes",
            move |ctx| {
                let id = new_id();
                let mut writes = vec![ctx.editor.notebook(&id, &NotebookEdit::named(&name))?];
                writes.extend(move_writes(ctx, &picked, &id)?);
                Ok(writes)
            },
            report(&self.ui, "move the notes"),
        );
        self.refresh_notes();
    }

    fn move_open_note(&mut self, index: usize) {
        self.save_open_note();
        let (Some(id), Some(target)) = (
            self.note_state.open.clone(),
            self.note_state.move_targets.get(index).cloned(),
        ) else {
            return;
        };
        self.move_notes(vec![id], target);
    }

    fn note_menu(&mut self, id: &str) -> ModelRc<MenuItem> {
        let picked = self.note_state.picked.len();
        if self.note_state.picked.contains(id) && picked > 1 {
            let moves: Vec<(String, bool)> = self.with_move_names(|names| {
                names
                    .map(|name| (format!("Move {picked} to {}", name.trim_start()), false))
                    .collect()
            });
            let delete = (format!("Delete {}", counted(picked)), true);
            return menu(moves.into_iter().chain([delete]));
        }
        menu([
            ("Open note".to_string(), false),
            ("Rename note".to_string(), false),
            ("Delete note".to_string(), true),
        ])
    }

    fn with_move_names<T>(&self, apply: impl FnOnce(&mut dyn Iterator<Item = String>) -> T) -> T {
        let mut names = self.note_state.move_targets.iter().map(|id| {
            self.source.notebook(id).map_or_else(
                || sealbook_core::DEFAULT_NOTEBOOK_NAME.to_string(),
                |book| book.name.clone(),
            )
        });
        apply(&mut names)
    }

    fn note_menu_chosen(&mut self, id: String, index: usize) {
        let state = &self.note_state;
        if state.picked.contains(&id) && state.picked.len() > 1 {
            if index < state.move_targets.len() {
                self.move_selected(index);
            } else {
                self.ask_trash_notes(self.picked_notes());
            }
            return;
        }
        match index {
            0 => self.open_note(id),
            1 => self.open_rename(id),
            _ => self.ask_trash_notes(vec![id]),
        }
    }

    fn notebook_actions(&self, id: &str) -> Vec<(NotebookAction, &'static str)> {
        let book = self.source.notebook(id);
        model::notebook_actions(
            id,
            book.is_some_and(|book| book.archived),
            book.is_some_and(|book| book.hide_from_all),
        )
    }

    fn notebook_menu(&self, id: &str) -> ModelRc<MenuItem> {
        sectioned(
            self.notebook_actions(id)
                .into_iter()
                .map(|(action, label)| (label, action.tone(), action.section())),
        )
    }

    fn notebook_menu_chosen(&mut self, id: String, index: usize) {
        let Some((action, _)) = self.notebook_actions(&id).get(index).copied() else {
            return;
        };
        match action {
            NotebookAction::Open => self.select_notes_view(&id),
            NotebookAction::NewNote => {
                self.select_notes_view(&id);
                self.new_note();
            }
            NotebookAction::AddSub => self.add_subnotebook(id),
            NotebookAction::Edit => self.open_notebook_editor(Some(id)),
            NotebookAction::ToggleHidden => {
                let hide = !self
                    .source
                    .notebook(&id)
                    .is_some_and(|book| book.hide_from_all);
                self.rewrite_notebook(id, "change the notebook", None, Some(hide));
            }
            NotebookAction::Archive => self.set_notebook_archived(id, true),
            NotebookAction::Unarchive => self.set_notebook_archived(id, false),
            NotebookAction::Delete => self.ask_trash_notebook(id),
        }
    }

    fn add_subnotebook(&mut self, id: String) {
        // The sidebar lists a notebook's children only while it is viewed.
        self.select_notes_view(&id);
        self.open_notebook_editor(None);
        if let Dialog::Notebook { parent, .. } = &mut self.note_state.dialog {
            *parent = Some(id);
        }
        self.show_parent_choices();
    }

    fn open_rename(&mut self, id: String) {
        self.save_open_note();
        let Some(note) = self.source.note(&id) else {
            return;
        };
        let title = if note.title == UNTITLED_NOTE_TITLE {
            String::new()
        } else {
            note.title.clone()
        };
        self.note_state.dialog = Dialog::RenameNote(id);
        self.with_notes(|bridge| {
            bridge.set_dialog_title("Rename note".into());
            bridge.set_dialog_name(title.into());
            bridge.set_dialog_error("".into());
            bridge.set_dialog(NotesDialog::RenameNote);
        });
    }

    fn open_notebook_editor(&mut self, id: Option<String>) {
        let book = id.as_deref().and_then(|id| self.source.notebook(id));
        let name = book.map(|book| book.name.clone()).unwrap_or_else(|| {
            if id.is_some() {
                sealbook_core::DEFAULT_NOTEBOOK_NAME.into()
            } else {
                String::new()
            }
        });
        let parent = book.and_then(|book| book.parent_id.clone());
        let archived = book.is_some_and(|book| book.archived);
        let hidden = book.is_some_and(|book| book.hide_from_all);
        let chosen = book
            .and_then(|book| book.color.clone())
            .unwrap_or_default()
            .to_lowercase();
        let swatches: Vec<ModelRc<AccentOption>> = books::PALETTE
            .iter()
            .map(|shade| {
                ModelRc::new(VecModel::from(
                    shade
                        .iter()
                        .map(|hex| AccentOption {
                            key: (*hex).into(),
                            label: "".into(),
                            color: colour(hex),
                        })
                        .collect::<Vec<_>>(),
                ))
            })
            .collect();
        let protected = id.as_deref() == Some(default_notebook_id().as_str());
        let title = if id.is_some() {
            "Notebook"
        } else {
            "New notebook"
        };
        let dialog_id = id.clone().unwrap_or_default();
        self.note_state.dialog = Dialog::Notebook { id, parent };
        self.with_notes(|bridge| {
            bridge.set_dialog_title(title.into());
            bridge.set_dialog_name(name.into());
            bridge.set_dialog_error("".into());
            bridge.set_dialog_id(dialog_id.into());
            bridge.set_dialog_protected(protected);
            bridge.set_dialog_archived(archived);
            bridge.set_dialog_hidden(hidden);
            bridge.set_dialog_color(chosen.into());
            bridge.set_palette(ModelRc::new(VecModel::from(swatches)));
        });
        self.show_parent_choices();
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::Notebook));
    }

    fn show_parent_choices(&mut self) {
        let Dialog::Notebook { id, parent } = &self.note_state.dialog else {
            return;
        };
        let data = self.source.note_data();
        let books: Vec<&CoreNotebook> = data
            .notebooks
            .iter()
            .copied()
            .filter(|book| !data.hidden.contains(&book.id))
            .collect();
        let choices = model::parent_choices(&books, id.as_deref().unwrap_or_default());
        let label = parent
            .as_deref()
            .and_then(|parent| books.iter().find(|book| book.id == parent))
            .map_or_else(
                || "No parent notebook".to_string(),
                |book| format!("Inside {}", book.name),
            );
        let mut rows = vec![("No parent notebook".to_string(), false)];
        rows.extend(
            choices
                .iter()
                .map(|(_, name, depth)| (format!("{}{name}", "  ".repeat(*depth as usize)), false)),
        );
        let mut ids = vec![None];
        ids.extend(choices.into_iter().map(|(id, _, _)| Some(id)));
        drop(books);
        drop(data);
        self.note_state.parent_choices = ids;
        self.with_notes(|bridge| {
            bridge.set_parent_label(label.into());
            bridge.set_parent_items(menu(rows));
        });
    }

    fn pick_parent_notebook(&mut self, index: usize) {
        let Some(choice) = self.note_state.parent_choices.get(index).cloned() else {
            return;
        };
        if let Dialog::Notebook { parent, .. } = &mut self.note_state.dialog {
            *parent = choice;
        }
        self.show_parent_choices();
    }

    fn close_note_dialog(&mut self) {
        let closed = std::mem::take(&mut self.note_state.dialog);
        self.with_notes(|bridge| bridge.set_dialog(NotesDialog::None));
        // The link box took the keyboard, so the caret goes back where it was.
        if let (Dialog::Link(focus), Some(draft)) = (closed, &mut self.note_state.draft) {
            draft.editor.focus_block(focus.block, Some(focus.caret));
            draft.editor.selected(focus.caret, focus.anchor);
            self.show_open_note();
        }
    }

    fn save_note_dialog(&mut self, name: String) {
        match self.note_state.dialog.clone() {
            Dialog::RenameNote(id) => {
                self.close_note_dialog();
                self.rename_note(id, name);
            }
            Dialog::Notebook { id, parent } => self.save_notebook(id, parent, name),
            Dialog::Link(_) => self.save_link(&name),
            Dialog::None | Dialog::Confirm(_) => {}
        }
    }

    fn save_notebook(&mut self, id: Option<String>, parent: Option<String>, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            self.with_notes(|bridge| bridge.set_dialog_error("Give the notebook a name.".into()));
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<NotesBridge>();
        let color = Some(bridge.get_dialog_color().to_string()).filter(|c| !c.is_empty());
        let hidden = bridge.get_dialog_hidden();
        self.close_note_dialog();
        let id = id.unwrap_or_else(new_id);
        self.write(
            "save notebook",
            move |ctx| {
                let previous = ctx.model.notebooks().find(|book| book.id == id);
                let edit = NotebookEdit {
                    name: &name,
                    parent_id: parent.as_deref(),
                    color: color.as_deref(),
                    archived: previous.is_some_and(|book| book.archived),
                    hide_from_all: hidden,
                    previous_raw: previous.map(|book| book.raw.as_str()),
                };
                Ok(vec![ctx.editor.notebook(&id, &edit)?])
            },
            report(&self.ui, "save the notebook"),
        );
    }

    fn toggle_notebook_archive(&mut self) {
        let Dialog::Notebook { id: Some(id), .. } = self.note_state.dialog.clone() else {
            return;
        };
        let Some(archived) = self.source.notebook(&id).map(|book| book.archived) else {
            return;
        };
        self.close_note_dialog();
        self.set_notebook_archived(id, !archived);
    }

    fn set_notebook_archived(&mut self, id: String, archived: bool) {
        if archived && self.note_state.view == NotesView::Notebook(id.clone()) {
            self.note_state.view = NotesView::Overview;
        }
        let failure = if archived {
            "archive the notebook"
        } else {
            "restore the notebook"
        };
        self.rewrite_notebook(id, failure, Some(archived), None);
        self.refresh_notes();
    }

    /// Writes a stored notebook again with the named flags changed.
    fn rewrite_notebook(
        &self,
        id: String,
        failure: &'static str,
        archived: Option<bool>,
        hidden: Option<bool>,
    ) {
        self.write(
            "edit notebook",
            move |ctx| {
                let stored = ctx.model.notebooks().find(|book| book.id == id);
                // The default notebook is shown before it is ever written.
                if stored.is_none() && id != default_notebook_id() {
                    return Ok(Vec::new());
                }
                let edit = NotebookEdit {
                    name: stored.map_or(sealbook_core::DEFAULT_NOTEBOOK_NAME, |book| &book.name),
                    parent_id: stored.and_then(|book| book.parent_id.as_deref()),
                    color: stored.and_then(|book| book.color.as_deref()),
                    archived: archived.unwrap_or_else(|| stored.is_some_and(|book| book.archived)),
                    hide_from_all: hidden
                        .unwrap_or_else(|| stored.is_some_and(|book| book.hide_from_all)),
                    previous_raw: stored.map(|book| book.raw.as_str()),
                };
                Ok(vec![ctx.editor.notebook(&id, &edit)?])
            },
            report(&self.ui, failure),
        );
    }

    fn confirm_notes(&mut self, pending: Pending, title: &str, body: String, confirm: &str) {
        self.note_state.dialog = Dialog::Confirm(pending);
        self.with_notes(|bridge| {
            bridge.set_dialog_title(title.into());
            bridge.set_dialog_body(body.into());
            bridge.set_dialog_confirm(confirm.into());
            bridge.set_dialog(NotesDialog::Confirm);
        });
    }

    fn ask_trash_notes(&mut self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let title = if ids.len() == 1 {
            "Delete this note?".to_string()
        } else {
            format!("Delete {}?", counted(ids.len()))
        };
        self.confirm_notes(
            Pending::TrashNotes(ids),
            &title,
            "Anything nested inside goes with it. It stays in the trash for 30 days.".into(),
            "Move to trash",
        );
    }

    fn ask_trash_notebook(&mut self, id: String) {
        if id == default_notebook_id() {
            return;
        }
        let name = self
            .source
            .notebook(&id)
            .map(|book| book.name.clone())
            .unwrap_or_default();
        self.confirm_notes(
            Pending::TrashNotebook(id),
            &format!("Delete \"{name}\"?"),
            "The notebook and the notes in it go to the trash, where they stay for 30 days.".into(),
            "Move to trash",
        );
    }

    fn delete_dialog_notebook(&mut self) {
        if let Dialog::Notebook { id: Some(id), .. } = self.note_state.dialog.clone() {
            self.close_note_dialog();
            self.ask_trash_notebook(id);
        }
    }

    fn ask_purge_note(&mut self, id: String) {
        self.confirm_notes(
            Pending::Purge(id),
            "Delete for good?",
            "This cannot be undone. Anything inside it is deleted too.".into(),
            "Delete for good",
        );
    }

    fn confirm_note_dialog(&mut self) {
        let Dialog::Confirm(pending) = self.note_state.dialog.clone() else {
            return;
        };
        self.close_note_dialog();
        match pending {
            Pending::TrashNotes(ids) => {
                // A waiting title must land before the trash stamp does.
                self.save_open_note();
                self.note_state.picked.clear();
                self.write(
                    "trash notes",
                    move |ctx| {
                        let notes: Vec<&CoreNote> = ctx.model.notes().collect();
                        trash_writes(ctx, &model::outermost(&notes, &ids))
                    },
                    report(&self.ui, "delete the note"),
                );
            }
            Pending::TrashNotebook(id) => {
                if self.note_state.view == NotesView::Notebook(id.clone()) {
                    self.note_state.view = NotesView::Overview;
                }
                self.write(
                    "trash notebook",
                    move |ctx| trash_writes(ctx, std::slice::from_ref(&id)),
                    report(&self.ui, "delete the notebook"),
                );
            }
            Pending::Purge(id) => self.write(
                "purge note",
                move |ctx| {
                    Ok(trash::purge(
                        &ctx.editor,
                        ctx.model,
                        std::slice::from_ref(&id),
                    ))
                },
                report(&self.ui, "delete it"),
            ),
        }
        self.refresh_notes();
    }

    fn restore_note(&self, id: String) {
        self.write(
            "restore note",
            move |ctx| {
                Ok(trash::restore(&ctx.editor, ctx.model, &id)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "restore it"),
        );
    }

    /// The note with this id, if it is one that can be opened.
    pub(super) fn linked_note(&self, id: &str) -> Option<&CoreNote> {
        let data = self.source.note_data();
        if data.hidden.contains(id) {
            return None;
        }
        self.source.note(id)
    }

    /// Goes to a note from a link or a backlink, at its top.
    fn follow_note_link(&mut self, id: &str) {
        if self.linked_note(id).is_none() {
            toast(&self.ui, "That note is no longer there.", true);
            return;
        }
        self.focus_note(id.to_string());
        self.with_notes(|bridge| bridge.invoke_jump(false));
    }

    fn open_note_link(&mut self, url: &str) {
        self.note_state.link_followed = true;
        // Within the app, so never handed to the system.
        if let Some(id) = note_link_id(url) {
            self.follow_note_link(id);
            return;
        }
        // Checked again here: the markup is the first guard, not the only one.
        let Some(url) = safe_href(url) else {
            toast(&self.ui, "Only web and mail links can be opened.", true);
            return;
        };
        if let Err(error) = open::that_detached(url) {
            toast(&self.ui, &format!("Could not open the link: {error}"), true);
        }
    }

    fn export_open_note(&mut self) {
        self.save_open_note();
        let Some(note) = self
            .note_state
            .open
            .as_deref()
            .and_then(|id| self.source.note(id))
        else {
            return;
        };
        let mut note = note.clone();
        // What is on screen may be ahead of the vault.
        if let Some(draft) = &self.note_state.draft {
            note.body = draft.editor.markdown();
            if !draft.title.trim().is_empty() {
                note.title = draft.title.trim().to_string();
            }
        }
        let name = model::file_name_for(&note.title);
        let text = model::single_export(&note);
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Export note")
                .set_file_name(&name)
                .save_file()
                .await
            else {
                return;
            };
            match file.write(text.as_bytes()).await {
                Ok(()) => toast(&ui, &format!("Exported \"{}\".", file.file_name()), false),
                Err(error) => toast(&ui, &format!("Export failed: {error}"), true),
            }
        });
    }

    /// The notebook an import lands in: the one open on the Notes screen.
    pub(super) fn note_import_targets(&self) -> Vec<(String, String)> {
        notebook_targets(&self.source.note_data())
    }

    pub(super) fn note_import_target(&self) -> (String, String) {
        let id = match &self.note_state.view {
            NotesView::Notebook(id) => id.clone(),
            _ => default_notebook_id(),
        };
        let name = self.source.notebook(&id).map_or_else(
            || sealbook_core::DEFAULT_NOTEBOOK_NAME.to_string(),
            |book| book.name.clone(),
        );
        (id, name)
    }

    pub(super) fn lock_notes(&mut self) {
        self.note_state = NoteState::default();
        self.notes.clear_body();
        self.with_notes(|bridge| {
            bridge.set_dialog(NotesDialog::None);
            bridge.set_open_id("".into());
            bridge.set_note_title("".into());
            bridge.set_dialog_name("".into());
        });
    }
}

/// For the debug driver: uploads a picture and writes a new note showing it, as
/// another client would, so the photo arrives from outside the open editor.
#[cfg(debug_assertions)]
pub fn drive_photo_note() {
    with_controller(|controller| {
        let Some(vault) = controller.vault.clone() else {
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
        let png = png.into_inner();
        let preview = attachments::preview(&png);
        let reply = vault.upload_attachment(png);
        let _ = slint::spawn_local(async move {
            let Ok(Ok(uploaded)) = reply.await else {
                eprintln!("drive photo: the upload failed");
                return;
            };
            let entry = attachments::entry("drive.png", "image/png", &uploaded, preview);
            with_controller(|controller| {
                controller.write(
                    "drive photo note",
                    move |ctx| {
                        let draft = CoreNoteDraft {
                            title: "Photo note".into(),
                            body: format!("A picture\n\n![shot](attachment:{})", entry.id),
                            attachments: vec![entry],
                            ..Default::default()
                        };
                        Ok(vec![note_write(ctx, &new_id(), &draft)?])
                    },
                    |error| println!("drive: photo note written, error {error:?}"),
                );
            });
        });
    });
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<NotesBridge>();
    macro_rules! on {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }
    let index = |value: i32| usize::try_from(value).unwrap_or(usize::MAX);
    on!(on_select_view, |c, key| c.select_notes_view(&key));
    on!(on_set_search, |c, query| c.set_note_search(query.into()));
    on!(on_pick_sort, |c, at| c.pick_note_sort(index(at)));
    on!(on_set_table_view, |c, table| c.set_note_table_view(table));
    on!(on_toggle_outline, |c| c.toggle_note_outline());
    on!(on_new_note, |c| c.new_note());
    on!(on_press_note, |c, id, command, shift| c.press_note(
        id.into(),
        command,
        shift
    ));
    on!(on_pick_note, |c, id, shift| c.pick_note(id.into(), shift));
    on!(on_select_all, |c| c.select_all_notes());
    on!(on_clear_selection, |c| c.clear_note_selection());
    on!(on_move_selected, |c, at| c.move_selected(index(at)));
    on!(on_move_selected_new, |c, name| c
        .move_selected_to_new(name.into()));
    on!(on_delete_selected, |c| {
        let picked = c.picked_notes();
        c.ask_trash_notes(picked)
    });
    on!(on_note_menu, |c, id| c.note_menu(&id));
    on!(on_note_menu_chosen, |c, id, at| c
        .note_menu_chosen(id.into(), index(at)));
    on!(on_notebook_menu, |c, id| c.notebook_menu(&id));
    on!(on_notebook_menu_chosen, |c, id, at| c
        .notebook_menu_chosen(id.into(), index(at)));
    on!(on_close_note, |c| c.close_note());
    on!(on_move_open_note, |c, at| c.move_open_note(index(at)));
    on!(on_delete_open_note, |c| {
        if let Some(id) = c.note_state.open.clone() {
            c.ask_trash_notes(vec![id]);
        }
    });
    on!(on_export_open_note, |c| c.export_open_note());
    on!(on_link_clicked, |c, url| c.open_note_link(&url));
    on!(on_open_backlink, |c, id| c.follow_note_link(&id));
    on!(on_new_notebook, |c| c.open_notebook_editor(None));
    on!(on_edit_notebook, |c, id| c
        .open_notebook_editor(Some(id.into())));
    on!(on_pick_parent, |c, at| c.pick_parent_notebook(index(at)));
    on!(on_save_dialog, |c, name| c.save_note_dialog(name.into()));
    on!(on_toggle_notebook_archive, |c| c.toggle_notebook_archive());
    on!(on_delete_notebook, |c| c.delete_dialog_notebook());
    on!(on_confirm_dialog, |c| c.confirm_note_dialog());
    on!(on_close_dialog, |c| c.close_note_dialog());
    on!(on_restore, |c, id| c.restore_note(id.into()));
    on!(on_purge, |c, id| c.ask_purge_note(id.into()));
    editing::wire(ui, controller);
}
