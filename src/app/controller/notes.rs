//! The Notes screen's half of the controller: what it shows and the writes its
//! actions make.

mod confirm;
mod export;
mod import;
mod links;
mod list;
mod notebooks;
mod writes;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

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
pub(super) use editing::RichClipboard;
#[cfg(debug_assertions)]
pub use editing::{drive_attach_photo, drive_note_markdown};
#[cfg(debug_assertions)]
pub use import::drive_import_files;
use writes::{duplicate_writes, move_writes, note_write, tag_writes, trash_writes};

use super::{report, slint_index, toast, with_controller, Controller, Shared, Source};
use crate::app::menu::{actions, plain, ticked};
use crate::app::selection::Selection;
use crate::bookmarks::bridge::tag_choices;
use crate::bookmarks::model::tag_counts;
use crate::contacts::attachments;
use crate::contacts::books;
use crate::display::counted;
use crate::images;
use crate::notes::bridge::{colour, Photo, PHOTO_WIDTH};
use crate::notes::editor::ops::Focus;
use crate::notes::model::{self, Inputs, NotebookAction, NotesView, TagEdit, TrashItem, SORTS};
use crate::{
    AccentOption, AppWindow, Choice, MenuItem, NoteCrumb, NotesBridge, NotesDialog, NoticeTone,
};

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
    /// A search from a notebook looks in every notebook.
    search_everywhere: bool,
    /// The tag the list is filtered by.
    tag: Option<String>,
    selection: Selection,
    /// The ids listed, in order.
    listed: Vec<String>,
    /// The notes being dragged to a notebook.
    dragged: Vec<String>,
    /// The notebook being dragged into another, in place of notes.
    dragged_notebook: Option<String>,
    open: Option<String>,
    /// The note last opened from the list, which stays where a Shift-click starts
    /// after it is closed.
    last_opened: Option<String>,
    /// A note just made, opened once the vault reports it.
    opening: Option<String>,
    /// The note the title field was last loaded for.
    shown: Option<String>,
    /// The open note's editor. None while there is none, or it can only be read.
    draft: Option<Draft>,
    /// The open note when it can only be read, for its text to be selected.
    viewer: Option<editing::Viewer>,
    text: editing::TextState,
    /// Drafts of notes no longer open whose last write may not have landed.
    parked: Vec<Draft>,
    /// The notebooks whose children the sidebar lists.
    expanded: HashSet<String>,
    /// The notebook last opened up to in the sidebar, so one closed by hand
    /// stays closed.
    revealed: Option<String>,
    timer: slint::Timer,
    retry: slint::Timer,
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

impl NoteState {
    fn draft_for(&mut self, id: &str) -> Option<&mut Draft> {
        self.draft
            .iter_mut()
            .chain(&mut self.parked)
            .find(|draft| draft.id == id)
    }

    fn unpark(&mut self, note: &CoreNote) -> Option<Draft> {
        let at = self.parked.iter().position(|draft| draft.id == note.id)?;
        let mut draft = self.parked.remove(at);
        draft.follow(note);
        Some(draft)
    }
}

/// The vault's notes, wherever the data on screen comes from.
struct NoteData<'a> {
    notes: Vec<&'a CoreNote>,
    notebooks: Vec<&'a CoreNotebook>,
    hidden: Cow<'a, HashSet<String>>,
    trash: Vec<TrashItem>,
}

impl<'a> NoteData<'a> {
    /// The notebooks that are not in the trash.
    fn live_notebooks(&self) -> Vec<&'a CoreNotebook> {
        self.notebooks
            .iter()
            .copied()
            .filter(|book| !self.hidden.contains(&book.id))
            .collect()
    }
}

impl Source {
    fn note_data(&self) -> NoteData<'_> {
        match self {
            Source::Demo(data) => NoteData {
                notes: data.notes.iter().collect(),
                notebooks: data.notebooks.iter().collect(),
                hidden: Cow::Owned(HashSet::new()),
                trash: Vec::new(),
            },
            Source::Live(vault) => NoteData {
                notes: vault.notes().collect(),
                notebooks: vault.notebooks().collect(),
                hidden: Cow::Borrowed(vault.hidden()),
                trash: vault
                    .trash_roots(jiff::Timestamp::now().as_second())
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

/// The notebooks a note can be filed in, in sidebar order.
fn notebook_targets(books: &[&CoreNotebook]) -> Vec<Choice> {
    let tone_of = model::tones(books);
    let choice = |id: &str, name: &str, depth| Choice {
        key: id.into(),
        label: name.into(),
        tone: colour(&tone_of(id)),
        has_tone: true,
        depth,
        ..Default::default()
    };
    let mut targets: Vec<Choice> = model::tree_order(books)
        .into_iter()
        .filter(|(id, _, _)| !books.iter().any(|b| b.id == *id && b.archived))
        .map(|(id, name, depth)| choice(&id, &name, depth))
        .collect();
    let default = default_notebook_id();
    if !targets.iter().any(|target| target.key == default) {
        let name = sealbook_core::DEFAULT_NOTEBOOK_NAME;
        targets.insert(0, choice(&default, name, 0));
    }
    targets
}

/// The same choices with a tick on `current`.
fn ticking(choices: &[Choice], current: &str) -> Vec<Choice> {
    choices
        .iter()
        .map(|choice| Choice {
            current: choice.key == current,
            ..choice.clone()
        })
        .collect()
}

fn tag_names<'a>(tags: impl IntoIterator<Item = &'a String>) -> Vec<Choice> {
    tags.into_iter()
        .map(|tag| Choice {
            key: tag.as_str().into(),
            label: tag.as_str().into(),
            ..Default::default()
        })
        .collect()
}

/// What "Remove tag" offers: the tags on the picked notes.
fn removable_tags(notes: &[&CoreNote], picked: &HashSet<String>) -> Vec<Choice> {
    let tags = tag_counts(
        notes
            .iter()
            .filter(|note| picked.contains(&note.id))
            .map(|note| note.tags.as_slice()),
    );
    tag_choices(&tags, None)
}

/// A new model only where the rows differ, as one replaced resets an open menu.
fn changed<T: Clone + PartialEq + 'static>(
    shown: &ModelRc<T>,
    wanted: Vec<T>,
) -> Option<ModelRc<T>> {
    (!shown.iter().eq(wanted.iter().cloned())).then(|| ModelRc::new(VecModel::from(wanted)))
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
        let books = data.live_notebooks();
        match &state.view {
            NotesView::Notebook(id) if state.revealed.as_ref() != Some(id) => {
                state.expanded.extend(model::path_to(&books, id));
                state.revealed = Some(id.clone());
            }
            NotesView::Notebook(_) => {}
            NotesView::Overview | NotesView::Trash => state.revealed = None,
        }
        let snapshot = model::build(&Inputs {
            notes: &data.notes,
            notebooks: &data.notebooks,
            hidden: &data.hidden,
            trash: &data.trash,
            view: &state.view,
            expanded: &state.expanded,
            query: &state.query,
            search_everywhere: state.search_everywhere,
            tag: state.tag.as_deref(),
            sort: self.prefs.note_sort,
        });
        // A filter whose last note lost its tag would come back with the tag.
        if snapshot.tag.is_empty() {
            state.tag = None;
        }
        state.listed = snapshot.rows.iter().map(|row| row.id.clone()).collect();
        state.selection.keep(&state.listed);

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

        let targets = notebook_targets(&books);
        state.move_targets = targets
            .iter()
            .map(|target| target.key.to_string())
            .collect();

        self.notes
            .show(&ui, &state.view.key(), &snapshot, &state.selection.picked);
        let bridge = ui.global::<NotesBridge>();
        bridge.set_query(state.query.as_str().into());
        bridge.set_search_everywhere(state.search_everywhere);
        bridge.set_tag(snapshot.tag.as_str().into());
        let tags = tag_choices(&snapshot.tags, state.tag.as_deref());
        if let Some(tags) = changed(&bridge.get_tag_choices(), tags) {
            bridge.set_tag_choices(tags);
        }
        let addable = tag_names(&snapshot.known_tags);
        if let Some(tags) = changed(&bridge.get_add_tag_choices(), addable) {
            bridge.set_add_tag_choices(tags);
        }
        let removable = removable_tags(&data.notes, &state.selection.picked);
        if let Some(tags) = changed(&bridge.get_remove_tag_choices(), removable) {
            bridge.set_remove_tag_choices(tags);
        }
        bridge.set_table_view(self.prefs.note_table);
        bridge.set_outline_open(self.prefs.note_outline);
        let current = SORTS
            .iter()
            .position(|(sort, _)| *sort == self.prefs.note_sort)
            .unwrap_or(0);
        bridge.set_sort_items(ticked(
            SORTS
                .iter()
                .enumerate()
                .map(|(index, (_, label))| (label, index == current)),
        ));
        bridge.set_note_expanded(self.prefs.note_expanded);
        let place = state
            .open
            .as_ref()
            .and_then(|open| state.listed.iter().position(|id| id == open));
        bridge.set_open_index(place.map_or(-1, |at| at as i32));

        let open = state
            .open
            .as_ref()
            .and_then(|id| data.notes.iter().find(|note| note.id == *id))
            .map(|note| (*note).clone());
        if let Some(note) = &open {
            let home = model::filed_in(note, &books);
            let name_of = |id: &str| {
                books.iter().find(|book| book.id == id).map_or_else(
                    || sealbook_core::DEFAULT_NOTEBOOK_NAME.into(),
                    |book| slint::SharedString::from(book.name.as_str()),
                )
            };
            let mut path = model::path_to(&books, &home);
            path.pop();
            let crumbs = path
                .iter()
                .map(|id| NoteCrumb {
                    id: id.as_str().into(),
                    name: name_of(id),
                })
                .collect();
            bridge.set_note_notebook(name_of(&home));
            bridge.set_note_tone(colour(&model::tones(&books)(&home)));
            if let Some(crumbs) = changed(&bridge.get_note_crumbs(), crumbs) {
                bridge.set_note_crumbs(crumbs);
            }
            let own = note.tags.iter().map(slint::SharedString::from).collect();
            if let Some(tags) = changed(&bridge.get_note_tags(), own) {
                bridge.set_note_tags(tags);
            }
            let others = tag_names(snapshot.known_tags.iter().filter(|known| {
                let known = known.to_lowercase();
                !note.tags.iter().any(|own| own.to_lowercase() == known)
            }));
            if let Some(tags) = changed(&bridge.get_note_tag_choices(), others) {
                bridge.set_note_tag_choices(tags);
            }
            let choices = ticking(&targets, &home);
            if let Some(choices) = changed(&bridge.get_note_move_choices(), choices) {
                bridge.set_note_move_choices(choices);
            }
        }
        if let Some(targets) = changed(&bridge.get_move_choices(), targets) {
            bridge.set_move_choices(targets);
        }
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
        if let Some(backlinks) = changed(&bridge.get_backlinks(), backlinks) {
            bridge.set_backlinks(backlinks);
        }

        let Some(note) = open else {
            bridge.set_open_id("".into());
            // The note may have gone to the trash elsewhere with text unwritten.
            self.close_draft();
            self.note_state.viewer = None;
            self.note_state.shown = None;
            self.note_state.photos.clear();
            self.note_state.requested.clear();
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
            self.close_draft();
        }
        let mut reload = self.note_state.shown.as_ref() != Some(&note.id);
        if reload {
            self.end_find();
        }
        match &mut self.note_state.draft {
            Some(draft) => reload |= draft.follow(&note),
            None if note.readable => {
                let kept = self.note_state.unpark(&note);
                self.note_state.draft = Some(kept.unwrap_or_else(|| Draft::new(&note)));
            }
            // Read-only, so the field only ever shows what is stored.
            None => reload = true,
        }
        let title = self
            .note_state
            .draft
            .as_ref()
            .map_or_else(|| editing::field_title(&note), |draft| draft.title.clone());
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

    /// Replaces a photo's preview with the picture itself, at up to `max_pixels`.
    fn fetch_photo(&mut self, entry: CoreNoteAttachment, max_pixels: u64) {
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
                    let picture = images::decode(&bytes, images::FULL).ok()?;
                    let natural = picture.width();
                    let shrunk = images::shrink(picture, PHOTO_WIDTH, max_pixels);
                    Some((images::to_pixels(shrunk), natural))
                })
                .await
                .flatten(),
                None => None,
            };
            with_controller(|controller| {
                // A lock or another note since the request has dropped the entry.
                let Some(photo) = controller.note_state.photos.get_mut(&entry.id) else {
                    return;
                };
                match pixels {
                    Some((pixels, natural)) => {
                        photo.image = Some(slint::Image::from_rgba8(pixels));
                        photo.natural = Some(natural);
                    }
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
    define_on!(bridge, controller);
    on!(on_select_view, |c, key| c.select_notes_view(&key));
    on!(on_set_search, |c, query| c.set_note_search(query.into()));
    on!(on_set_search_scope, |c, everywhere| c
        .set_note_search_scope(everywhere));
    on!(on_pick_tag, |c, tag| c.pick_note_tag(tag.into()));
    on!(on_bulk_add_tag, |c, tag| c
        .tag_selected(TagEdit::Add(tag.into())));
    on!(on_bulk_remove_tag, |c, tag| c
        .tag_selected(TagEdit::Remove(tag.into())));
    on!(on_add_note_tag, |c, tag| c
        .tag_open_note(TagEdit::Add(tag.into())));
    on!(on_remove_note_tag, |c, tag| c
        .tag_open_note(TagEdit::Remove(tag.into())));
    on!(on_pick_sort, |c, at| c.pick_note_sort(slint_index(at)));
    on!(on_set_table_view, |c, table| c.set_note_table_view(table));
    on!(on_toggle_outline, |c| c.toggle_note_outline());
    on!(on_new_note, |c| c.new_note());
    on!(on_import_files, |c| c.pick_note_files());
    on!(on_press_note, |c, id, command, shift| c.press_note(
        id.into(),
        command,
        shift
    ));
    on!(on_pick_note, |c, id, shift| c.pick_note(id.into(), shift));
    on!(on_select_all, |c| c.select_all_notes());
    on!(on_clear_selection, |c| c.clear_note_selection());
    on!(on_move_selected, |c, notebook| c
        .move_selected(notebook.into()));
    on!(on_move_selected_new, |c, name| c
        .move_selected_to_new(name.into()));
    on!(on_delete_selected, |c| {
        let picked = c.picked_notes();
        c.ask_trash_notes(picked)
    });
    on!(on_note_menu, |c, id| c.note_menu(&id));
    on!(on_note_menu_chosen, |c, id, at| c
        .note_menu_chosen(id.into(), slint_index(at)));
    on!(on_notebook_menu, |c, id| c.notebook_menu(&id));
    on!(on_notebook_menu_chosen, |c, id, at| c
        .notebook_menu_chosen(id.into(), slint_index(at)));
    on!(on_close_note, |c| c.close_note());
    on!(on_move_open_note, |c, notebook| c
        .move_open_note(notebook.into()));
    on!(on_toggle_note_expanded, |c| c.toggle_note_expanded());
    on!(on_toggle_notebook_expanded, |c, id| c
        .toggle_notebook_expanded(&id));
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
    on!(on_pick_parent, |c, at| c
        .pick_parent_notebook(slint_index(at)));
    on!(on_save_dialog, |c, name| c.save_note_dialog(name.into()));
    on!(on_toggle_notebook_archive, |c| c.toggle_notebook_archive());
    on!(on_delete_notebook, |c| c.delete_dialog_notebook());
    on!(on_close_dialog, |c| c.close_note_dialog());
    on!(on_restore, |c, id| c.restore_note(id.into()));
    on!(on_purge, |c, id| c.ask_purge_note(id.into()));
    editing::wire(ui, controller);
}
