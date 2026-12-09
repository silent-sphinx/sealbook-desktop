//! The Bookmarks screen's half of the controller: what it shows and the writes
//! its actions make.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use sealbook_core::{
    bookmark_collection_tone, default_bookmark_collection_id, is_web_url, normalize_url,
    resolve_collection_id, CoreBookmark, CoreBookmarkCollection, CoreBookmarkCollectionDraft,
    CoreBookmarkDraft, CoreError, CorePayloadKind, PendingWrite, DEFAULT_BOOKMARK_COLLECTION_NAME,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::{trash, EditContext};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{report, toast, with_controller, Controller, Shared, Source};
use crate::app::drafts::BookmarkDraft;
use crate::app::menu::sectioned;
use crate::bookmarks::bridge::{model as list, tag_choices, target_choice};
use crate::bookmarks::model::{
    self, BookmarkView, BulkEdit, CollectionAction, DetailData, SearchScope, TrashItem, SORTS,
};
use crate::contacts::books;
use crate::notes::bridge::colour;
use crate::notes::model::payload_fits;
use crate::{AccentOption, AppWindow, BookmarkForm, BookmarksBridge, Choice};

/// What the pane on the right is open on.
#[derive(Clone, Debug, Default, PartialEq)]
enum Pane {
    #[default]
    Closed,
    /// A bookmark not made yet, and the collection it starts in.
    New(String),
    Open(String),
}

/// What a confirmation is about to do.
#[derive(Clone, Debug)]
enum Pending {
    TrashBookmarks(Vec<String>),
    TrashCollection(String),
    Purge(Vec<String>),
    Discard(Leave),
}

/// Where the person was headed when the pane held something unsaved.
#[derive(Clone, Debug)]
enum Leave {
    Close,
    New,
    Open(String),
    Trash,
}

#[derive(Clone, Debug)]
struct Drag {
    collection: bool,
    ids: Vec<String>,
}

/// What the Bookmarks screen is looking at, kept on the controller.
#[derive(Default)]
pub struct BookmarkState {
    pub(super) view: BookmarkView,
    query: String,
    scope: SearchScope,
    tag: Option<String>,
    picked: HashSet<String>,
    /// The row the keyboard is on.
    cursor: Option<String>,
    /// Where a Shift-click selects from.
    anchor: Option<String>,
    /// The ids listed, in order.
    listed: Vec<String>,
    pane: Pane,
    reload_detail: bool,
    /// Fields kept from an earlier session, put in the pane the next time it reloads.
    restored: Option<model::Form>,
    /// Collections whose subcollections the sidebar shows.
    expanded: HashSet<String>,
    /// The collection last opened in the sidebar for being viewed, so the way
    /// to a newly viewed one opens once and can then be closed.
    revealed: Option<String>,
    renaming: String,
    adding_under: String,
    colouring: Option<String>,
    pending: Option<Pending>,
    notice: String,
    drag: Option<Drag>,
    /// Every tag in use, which the tag field suggests from. Shared with the
    /// field's callbacks, which must not borrow the controller.
    history: Rc<RefCell<Vec<String>>>,
}

/// The vault's bookmarks, wherever the data on screen comes from.
struct BookmarkData<'a> {
    bookmarks: Vec<&'a CoreBookmark>,
    collections: Vec<&'a CoreBookmarkCollection>,
    hidden: Cow<'a, HashSet<String>>,
    trash: Vec<TrashItem>,
}

impl<'a> BookmarkData<'a> {
    fn bookmark(&self, id: &str) -> Option<&'a CoreBookmark> {
        self.bookmarks
            .iter()
            .copied()
            .find(|entry| entry.id == id && !self.hidden.contains(id))
    }

    fn collection(&self, id: &str) -> Option<&'a CoreBookmarkCollection> {
        self.collections
            .iter()
            .copied()
            .find(|entry| entry.id == id && !self.hidden.contains(id))
    }

    fn live_collections(&self) -> Vec<&'a CoreBookmarkCollection> {
        self.collections
            .iter()
            .copied()
            .filter(|entry| !self.hidden.contains(&entry.id))
            .collect()
    }

    fn collection_name(&self, id: &str) -> String {
        self.collection(id).map_or_else(
            || DEFAULT_BOOKMARK_COLLECTION_NAME.to_string(),
            |entry| entry.name.clone(),
        )
    }
}

impl Source {
    fn bookmark_data(&self) -> BookmarkData<'_> {
        match self {
            Source::Demo(data) => BookmarkData {
                bookmarks: data.bookmarks.iter().collect(),
                collections: data.bookmark_collections.iter().collect(),
                hidden: Cow::Owned(HashSet::new()),
                trash: Vec::new(),
            },
            Source::Live(vault) => BookmarkData {
                bookmarks: vault.bookmarks().collect(),
                collections: vault.bookmark_collections().collect(),
                hidden: Cow::Borrowed(vault.hidden()),
                trash: vault
                    .trash_roots(jiff::Timestamp::now().as_second())
                    .into_iter()
                    .filter(|root| {
                        matches!(
                            root.kind,
                            CorePayloadKind::Bookmark | CorePayloadKind::BookmarkCollection
                        )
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
}

/// Like `report`, and a failure also puts `ids` back in the selection, which
/// the edit cleared when it started.
fn report_keeping(
    ui: &slint::Weak<AppWindow>,
    what: &'static str,
    ids: Vec<String>,
) -> impl FnOnce(Option<String>) + 'static {
    let ui = ui.clone();
    move |error| {
        let Some(error) = error else { return };
        toast(&ui, &format!("Could not {what}: {error}"), true);
        with_controller(|c| c.reselect_bookmarks(ids));
    }
}

/// A bookmark's write, refused if it would not fit a vault object.
fn bookmark_write(
    ctx: &EditContext<'_>,
    id: &str,
    draft: &CoreBookmarkDraft,
) -> Result<PendingWrite, CoreError> {
    let write = ctx.editor.bookmark(id, draft)?;
    if !payload_fits(&write.payload) {
        return Err(CoreError::malformed(
            "This bookmark is too large to store (the limit is 8 MB).",
        ));
    }
    Ok(write)
}

/// The writes that make `edit` to every one of `ids` it changes.
fn bulk_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
    edit: &BulkEdit,
) -> Result<Vec<PendingWrite>, CoreError> {
    let picked = ctx
        .model
        .bookmarks()
        .filter(|entry| ids.contains(&entry.id));
    model::plan_bulk(picked, edit)
        .0
        .iter()
        .map(|(id, draft)| bookmark_write(ctx, id, draft))
        .collect()
}

/// Collection `id` written back with `change` made. The default collection
/// exists for every account, so it is written if it never has been.
fn collection_write(
    ctx: &EditContext<'_>,
    id: &str,
    change: impl FnOnce(&mut CoreBookmarkCollectionDraft),
) -> Result<Vec<PendingWrite>, CoreError> {
    let stored = ctx
        .model
        .bookmark_collections()
        .find(|entry| entry.id == id);
    let mut draft = match stored {
        Some(collection) => collection.draft(),
        None if id == default_bookmark_collection_id() => CoreBookmarkCollectionDraft {
            name: DEFAULT_BOOKMARK_COLLECTION_NAME.to_string(),
            ..Default::default()
        },
        None => return Ok(Vec::new()),
    };
    change(&mut draft);
    Ok(vec![ctx.editor.bookmark_collection(id, &draft)?])
}

fn new_collection(
    ctx: &EditContext<'_>,
    id: &str,
    name: &str,
    parent: Option<String>,
) -> Result<PendingWrite, CoreError> {
    let draft = CoreBookmarkCollectionDraft {
        name: name.to_string(),
        parent_id: parent,
        ..Default::default()
    };
    ctx.editor.bookmark_collection(id, &draft)
}

fn counted(count: usize) -> String {
    match count {
        1 => "1 bookmark".into(),
        count => format!("{count} bookmarks"),
    }
}

const RESTORABLE: &str = "It can be restored from the trash for 30 days.";

impl Controller {
    fn with_bookmarks(&self, apply: impl FnOnce(&BookmarksBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<BookmarksBridge>());
        }
    }

    pub(super) fn refresh_bookmarks(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let dark = self.dark;
        let sort = self.prefs.bookmark_sort;
        let data = self.source.bookmark_data();
        let state = &mut self.bookmark_state;

        // The collection being viewed may have been trashed on another device.
        if let BookmarkView::Collection(id) = &state.view {
            if data.hidden.contains(id) {
                state.view = BookmarkView::All;
            }
        }
        match &state.view {
            BookmarkView::Collection(id) if state.revealed.as_ref() != Some(id) => {
                state.expanded.extend(model::path_to(&data.collections, id));
                state.revealed = Some(id.clone());
            }
            BookmarkView::Collection(_) => {}
            BookmarkView::All | BookmarkView::Trash => state.revealed = None,
        }
        let build = |state: &BookmarkState| {
            model::build(&model::Inputs {
                bookmarks: &data.bookmarks,
                collections: &data.collections,
                hidden: &data.hidden,
                trash: &data.trash,
                view: &state.view,
                expanded: &state.expanded,
                query: &state.query,
                scope: state.scope,
                tag: state.tag.as_deref(),
                sort,
            })
        };
        let mut snapshot = build(state);
        // A filter whose last bookmark lost its tag would show nothing forever.
        let gone = state.tag.as_ref().is_some_and(|tag| {
            !snapshot
                .tags
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(tag))
        });
        if gone {
            state.tag = None;
            snapshot = build(state);
        }
        state.listed = snapshot.rows.iter().map(|row| row.id.clone()).collect();
        let listed: HashSet<&String> = state.listed.iter().collect();
        state.picked.retain(|id| listed.contains(id));
        state.cursor = state.cursor.take().filter(|id| listed.contains(id));
        *state.history.borrow_mut() = snapshot.tags.iter().map(|(name, _)| name.clone()).collect();

        let mut detail = match &state.pane {
            Pane::Closed => None,
            Pane::New(collection_id) => Some(DetailData {
                collection_id: collection_id.clone(),
                ..Default::default()
            }),
            Pane::Open(id) => data.bookmark(id).map(model::detail),
        };
        // A bookmark trashed or purged elsewhere closes its pane.
        if detail.is_none() {
            state.pane = Pane::Closed;
        }
        let reload = std::mem::take(&mut state.reload_detail);
        if let (true, Some(form), Some(detail)) = (reload, state.restored.take(), detail.as_mut()) {
            detail.title = form.title;
            detail.url = form.url;
            detail.notes = form.notes;
            detail.tags = form.tags;
            detail.collection_id = form.collection_id;
        }

        let targets: Vec<Choice> = model::targets(&data.collections, &data.hidden)
            .iter()
            .map(|target| target_choice(target, None, dark))
            .collect();
        let add_tags: Vec<Choice> = snapshot
            .tags
            .iter()
            .map(|(name, _)| Choice {
                key: name.as_str().into(),
                label: name.as_str().into(),
                ..Default::default()
            })
            .collect();
        let on_picked = model::tags_on(
            data.bookmarks
                .iter()
                .copied()
                .filter(|entry| state.picked.contains(&entry.id)),
        );

        self.bookmarks.show(
            &ui,
            &state.view.key(),
            &snapshot,
            &state.picked,
            state.cursor.as_deref(),
            dark,
        );
        self.bookmarks.show_sorts(&ui, sort);
        let bridge = ui.global::<BookmarksBridge>();
        bridge.set_targets(list(targets));
        bridge.set_tag(state.tag.as_deref().unwrap_or_default().into());
        bridge.set_tag_choices(list(tag_choices(&snapshot.tags, state.tag.as_deref())));
        bridge.set_add_tag_choices(list(add_tags));
        bridge.set_remove_tag_choices(list(tag_choices(&on_picked, None)));
        bridge.set_query(state.query.as_str().into());
        bridge.set_search_everywhere(state.scope == SearchScope::All);
        bridge.set_notice(state.notice.as_str().into());
        bridge.set_renaming_id(state.renaming.as_str().into());
        bridge.set_adding_under(state.adding_under.as_str().into());
        self.bookmarks.show_detail(&ui, detail.as_ref(), reload);
        let typed = bridge.get_typing().url;
        self.show_duplicate_address(&typed);
    }

    fn select_bookmark_view(&mut self, key: &str) {
        let view = BookmarkView::from_key(key);
        // The trash has no pane, so going there closes it.
        if view == BookmarkView::Trash && !self.may_leave_bookmark_pane(Leave::Trash) {
            return;
        }
        let state = &mut self.bookmark_state;
        state.view = view;
        state.picked.clear();
        state.anchor = None;
        if state.view == BookmarkView::Trash {
            state.pane = Pane::Closed;
        }
        self.refresh_bookmarks();
    }

    fn toggle_collection_expanded(&mut self, id: &str) {
        let expanded = &mut self.bookmark_state.expanded;
        if !expanded.remove(id) {
            expanded.insert(id.to_string());
        }
        self.refresh_bookmarks();
    }

    fn bookmarks_home(&mut self) {
        let state = &mut self.bookmark_state;
        state.query.clear();
        state.scope = SearchScope::default();
        state.tag = None;
        self.select_bookmark_view("all");
    }

    fn set_bookmark_search(&mut self, query: String) {
        self.bookmark_state.query = query;
        self.refresh_bookmarks();
    }

    fn set_bookmark_search_scope(&mut self, everywhere: bool) {
        self.bookmark_state.scope = if everywhere {
            SearchScope::All
        } else {
            SearchScope::Collection
        };
        self.refresh_bookmarks();
    }

    fn pick_bookmark_sort(&mut self, index: usize) {
        if let Some((sort, _, _)) = SORTS.get(index) {
            self.prefs.bookmark_sort = *sort;
            self.save_prefs();
            self.refresh_bookmarks();
        }
    }

    fn pick_bookmark_tag(&mut self, tag: String) {
        let current = self.bookmark_state.tag.as_deref();
        let clears = tag.is_empty() || current.is_some_and(|now| now.eq_ignore_ascii_case(&tag));
        self.bookmark_state.tag = (!clears).then_some(tag);
        self.refresh_bookmarks();
    }

    /// The collections a bookmark can be filed in, in tree order.
    pub(super) fn bookmark_targets(&self) -> Vec<model::Target> {
        let data = self.source.bookmark_data();
        model::targets(&data.collections, &data.hidden)
    }

    /// The pane's fields, when they hold something typed that was not saved.
    pub(super) fn unsaved_bookmark_form(&self) -> Option<BookmarkDraft> {
        let ui = self.ui.upgrade()?;
        let bridge = ui.global::<BookmarksBridge>();
        if !bridge.get_pane_open() {
            return None;
        }
        let typing = bridge.get_typing();
        let form = model::Form {
            title: typing.title.into(),
            url: typing.url.into(),
            notes: typing.notes.into(),
            tags: typing.tags.iter().map(String::from).collect(),
            collection_id: typing.collection_id.into(),
        };
        let id = typing.id.to_string();
        let changed = match &self.bookmark_state.pane {
            Pane::Closed => return None,
            Pane::New(_) => {
                // Fields from the pane before this one, not yet replaced.
                if !id.is_empty() {
                    return None;
                }
                !form.title.trim().is_empty()
                    || !form.url.trim().is_empty()
                    || !form.notes.trim().is_empty()
                    || !form.tags.is_empty()
            }
            Pane::Open(open) => {
                if id != *open {
                    return None;
                }
                let data = self.source.bookmark_data();
                let saved = model::detail(data.bookmark(open)?);
                form != model::Form {
                    title: saved.title,
                    url: saved.url,
                    notes: saved.notes,
                    tags: saved.tags,
                    collection_id: saved.collection_id,
                }
            }
        };
        changed.then_some(BookmarkDraft { id, form })
    }

    /// Opens the pane on fields kept from an earlier session, unless the
    /// bookmark they edit is gone or the pane is in use. Whether it opened.
    pub(super) fn restore_bookmark_form(&mut self, kept: BookmarkDraft) -> bool {
        if self.bookmark_state.pane != Pane::Closed {
            return false;
        }
        self.bookmark_state.pane = if kept.id.is_empty() {
            Pane::New(kept.form.collection_id.clone())
        } else if self.source.bookmark_data().bookmark(&kept.id).is_some() {
            Pane::Open(kept.id)
        } else {
            return false;
        };
        self.bookmark_state.restored = Some(kept.form);
        self.bookmark_state.reload_detail = true;
        self.refresh_bookmarks();
        true
    }

    /// Whether the pane can be replaced now. One holding something unsaved
    /// asks first, and goes to `to` if the person lets it go.
    fn may_leave_bookmark_pane(&mut self, to: Leave) -> bool {
        if self.unsaved_bookmark_form().is_none() {
            return true;
        }
        self.confirm_bookmarks(
            Pending::Discard(to),
            "Discard your changes?",
            "What you typed in this bookmark has not been saved.",
            "Discard",
        );
        false
    }

    pub(super) fn new_bookmark(&mut self) {
        let already_new = matches!(self.bookmark_state.pane, Pane::New(_));
        if already_new && self.unsaved_bookmark_form().is_some() {
            return;
        }
        if !self.may_leave_bookmark_pane(Leave::New) {
            return;
        }
        let collection = match &self.bookmark_state.view {
            BookmarkView::Collection(id) => id.clone(),
            BookmarkView::All | BookmarkView::Trash => default_bookmark_collection_id(),
        };
        self.bookmark_state.pane = Pane::New(collection);
        self.bookmark_state.reload_detail = true;
        self.refresh_bookmarks();
    }

    pub(super) fn select_bookmark(&mut self, id: String) {
        self.bookmark_state.cursor = Some(id.clone());
        // Picking the bookmark being edited again must not reload its fields.
        let editing_it = matches!(&self.bookmark_state.pane, Pane::Open(open) if *open == id)
            && self.unsaved_bookmark_form().is_some();
        if !editing_it && self.may_leave_bookmark_pane(Leave::Open(id.clone())) {
            self.bookmark_state.pane = Pane::Open(id);
            self.bookmark_state.reload_detail = true;
        }
        self.refresh_bookmarks();
    }

    /// Opens a bookmark from search in its own collection, unfiltered.
    pub(super) fn focus_bookmark(&mut self, id: String) {
        let data = self.source.bookmark_data();
        let Some(bookmark) = data.bookmark(&id) else {
            return;
        };
        let home = resolve_collection_id(Some(bookmark.collection_id.clone()));
        // The default collection has a view whether or not it was ever written.
        let view = if home == default_bookmark_collection_id() || data.collection(&home).is_some() {
            BookmarkView::Collection(home)
        } else {
            BookmarkView::All
        };
        drop(data);
        let state = &mut self.bookmark_state;
        state.view = view;
        state.query.clear();
        state.scope = SearchScope::default();
        state.tag = None;
        state.picked.clear();
        state.anchor = None;
        self.select_bookmark(id);
    }

    /// Says in the pane when its address is saved on another bookmark.
    fn show_duplicate_address(&self, url: &str) {
        let data = self.source.bookmark_data();
        let own = match &self.bookmark_state.pane {
            Pane::Closed => None,
            Pane::New(_) => Some(""),
            Pane::Open(id) => Some(id.as_str()),
        };
        let found = own.and_then(|own| {
            let live = data
                .bookmarks
                .iter()
                .copied()
                .filter(|entry| !data.hidden.contains(&entry.id));
            model::same_address(live, url, own)
        });
        let (id, text) = found.map_or_else(Default::default, |bookmark| {
            let home = resolve_collection_id(Some(bookmark.collection_id.clone()));
            let text = format!("Already saved in {}.", data.collection_name(&home));
            (bookmark.id.clone(), text)
        });
        self.with_bookmarks(|bridge| {
            bridge.set_duplicate_id(id.into());
            bridge.set_duplicate_text(text.into());
        });
    }

    fn open_duplicate_address(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<BookmarksBridge>();
        let id = bridge.get_duplicate_id().to_string();
        if id.is_empty() {
            return;
        }
        // A new bookmark holding only the address has nothing worth asking about.
        let typing = bridge.get_typing();
        if matches!(self.bookmark_state.pane, Pane::New(_))
            && typing.title.trim().is_empty()
            && typing.notes.trim().is_empty()
            && typing.tags.row_count() == 0
        {
            self.bookmark_state.pane = Pane::Closed;
        }
        self.select_bookmark(id);
    }

    pub(super) fn close_bookmark_detail(&mut self) {
        if self.may_leave_bookmark_pane(Leave::Close) {
            self.discard_bookmark_pane();
        }
    }

    /// Closes the pane, dropping whatever it holds.
    pub(super) fn discard_bookmark_pane(&mut self) {
        self.bookmark_state.pane = Pane::Closed;
        self.refresh_bookmarks();
    }

    fn press_bookmark(&mut self, id: String, command: bool, shift: bool) {
        if shift || command || !self.bookmark_state.picked.is_empty() {
            self.pick_bookmark(id, shift);
        } else {
            self.select_bookmark(id);
        }
    }

    /// Moves the keyboard's row up or down, stopping at either end. With no row
    /// yet, either key starts at the top.
    fn move_bookmark_cursor(&mut self, delta: i32) {
        let state = &mut self.bookmark_state;
        let Some(last) = state.listed.len().checked_sub(1) else {
            return;
        };
        let next = state
            .cursor
            .as_ref()
            .and_then(|id| state.listed.iter().position(|each| each == id))
            .map_or(0, |at| at.saturating_add_signed(delta as isize).min(last));
        state.cursor = Some(state.listed[next].clone());
        self.refresh_bookmarks();
    }

    fn enter_bookmark_list(&mut self) {
        let state = &mut self.bookmark_state;
        state.cursor = state.listed.first().cloned();
        self.refresh_bookmarks();
    }

    fn open_cursor_bookmark(&self) {
        if let Some(id) = &self.bookmark_state.cursor {
            self.open_bookmark_link(id);
        }
    }

    /// Does what clicking the keyboard's row would.
    fn press_cursor_bookmark(&mut self) {
        if let Some(id) = self.bookmark_state.cursor.clone() {
            self.press_bookmark(id, false, false);
        }
    }

    fn pick_bookmark(&mut self, id: String, shift: bool) {
        let state = &mut self.bookmark_state;
        state.cursor = Some(id.clone());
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
        self.refresh_bookmarks();
    }

    fn select_all_bookmarks(&mut self) {
        let state = &mut self.bookmark_state;
        if state.picked.len() == state.listed.len() {
            state.picked.clear();
        } else {
            state.picked = state.listed.iter().cloned().collect();
        }
        self.refresh_bookmarks();
    }

    fn clear_bookmark_selection(&mut self) {
        self.bookmark_state.picked.clear();
        self.refresh_bookmarks();
    }

    /// The picked ids in the order they are listed.
    fn picked_bookmarks(&self) -> Vec<String> {
        self.bookmark_state
            .listed
            .iter()
            .filter(|id| self.bookmark_state.picked.contains(*id))
            .cloned()
            .collect()
    }

    fn set_bookmark_error(&self, text: &str) {
        self.with_bookmarks(|bridge| bridge.set_detail_error(text.into()));
    }

    fn save_bookmark(&mut self, form: BookmarkForm) {
        let id = form.id.to_string();
        let fields = model::Form {
            title: form.title.into(),
            url: form.url.into(),
            notes: form.notes.into(),
            tags: form.tags.iter().map(String::from).collect(),
            collection_id: form.collection_id.into(),
        };
        let draft = if id.is_empty() {
            model::new_draft(&fields)
        } else {
            let data = self.source.bookmark_data();
            let Some(bookmark) = data.bookmark(&id) else {
                return;
            };
            model::apply_form(bookmark, &fields)
        };
        let draft = match draft {
            Ok(draft) => draft,
            Err(sentence) => {
                self.set_bookmark_error(&sentence);
                return;
            }
        };
        self.set_bookmark_error("");
        let creating = id.is_empty();
        let id = if creating { new_id() } else { id };
        self.write(
            "save bookmark",
            move |ctx| Ok(vec![bookmark_write(ctx, &id, &draft)?]),
            report(&self.ui, "save the bookmark"),
        );
        if creating {
            self.discard_bookmark_pane();
        }
    }

    /// Opens a saved address in the system browser. Only http and https are
    /// opened, whatever the record holds.
    pub(super) fn open_bookmark_link(&self, id: &str) {
        let data = self.source.bookmark_data();
        let Some(bookmark) = data.bookmark(id) else {
            return;
        };
        if !is_web_url(&bookmark.url) {
            toast(
                &self.ui,
                "Only http and https addresses can be opened.",
                true,
            );
            return;
        }
        if let Err(error) = open::that_detached(normalize_url(&bookmark.url)) {
            toast(
                &self.ui,
                &format!("Could not open the address: {error}"),
                true,
            );
        }
    }

    fn copy_bookmark_url(&self, id: &str) {
        let data = self.source.bookmark_data();
        let Some(bookmark) = data.bookmark(id) else {
            return;
        };
        self.with_bookmarks(|bridge| {
            bridge.set_copy_text(bookmark.url.as_str().into());
            bridge.set_copy_request(bridge.get_copy_request() + 1);
        });
        toast(&self.ui, "URL copied", false);
    }

    /// Applies `edit` to `ids` in one vault edit, saying how many were left
    /// alone because a newer version saved them.
    fn edit_bookmarks(&mut self, ids: Vec<String>, edit: BulkEdit, failure: &'static str) {
        let data = self.source.bookmark_data();
        let (_, skipped) = model::plan_bulk(ids.iter().filter_map(|id| data.bookmark(id)), &edit);
        drop(data);
        self.bookmark_state.notice = match skipped {
            0 => String::new(),
            count => format!("{count} skipped: saved by a newer version of Sealbook"),
        };
        self.write(
            "edit bookmarks",
            {
                let ids = ids.clone();
                move |ctx| bulk_writes(ctx, &ids, &edit)
            },
            report_keeping(&self.ui, failure, ids),
        );
        self.refresh_bookmarks();
    }

    /// Makes a collection called `name` and files `ids` in it, in one edit.
    fn move_to_new_collection(&mut self, ids: Vec<String>, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() || ids.is_empty() {
            return;
        }
        let collection = new_id();
        let reselect = ids.clone();
        self.write(
            "move to a new collection",
            move |ctx| {
                let mut writes = vec![new_collection(ctx, &collection, &name, None)?];
                writes.extend(bulk_writes(
                    ctx,
                    &ids,
                    &BulkEdit::MoveTo(collection.clone()),
                )?);
                Ok(writes)
            },
            report_keeping(&self.ui, "move to the new collection", reselect),
        );
    }

    /// Puts `ids` back in the selection after an edit that cleared it failed.
    pub(super) fn reselect_bookmarks(&mut self, ids: Vec<String>) {
        self.bookmark_state.picked.extend(ids);
        self.refresh_bookmarks();
    }

    fn move_picked(&mut self, target: String) {
        let ids = self.picked_bookmarks();
        self.bookmark_state.picked.clear();
        self.edit_bookmarks(ids, BulkEdit::MoveTo(target), "move the bookmarks");
    }

    fn move_picked_to_new(&mut self, name: String) {
        let ids = self.picked_bookmarks();
        self.bookmark_state.picked.clear();
        self.move_to_new_collection(ids, name);
        self.refresh_bookmarks();
    }

    fn bulk_tag(&mut self, tag: String, adding: bool) {
        let tag = tag.trim().to_string();
        if tag.is_empty() {
            return;
        }
        let ids = self.picked_bookmarks();
        let edit = if adding {
            BulkEdit::AddTag(tag)
        } else {
            BulkEdit::RemoveTag(tag)
        };
        self.edit_bookmarks(ids, edit, "change the tags");
    }

    fn bookmark_row_menu(&self, id: &str) -> Vec<(model::RowAction, String)> {
        model::row_actions(self.row_menu_count(id))
    }

    /// How many bookmarks a row's menu covers: the selection when the row is in
    /// one of several, else just the row.
    fn row_menu_count(&self, id: &str) -> usize {
        let picked = &self.bookmark_state.picked;
        if picked.len() > 1 && picked.contains(id) {
            picked.len()
        } else {
            1
        }
    }

    fn bookmark_row_menu_chosen(&mut self, id: String, index: usize) {
        let Some((action, _)) = self.bookmark_row_menu(&id).into_iter().nth(index) else {
            return;
        };
        let whole_selection = self.row_menu_count(&id) > 1;
        match action {
            model::RowAction::AddTag => self.with_bookmarks(|bridge| {
                bridge.set_add_tag_request(bridge.get_add_tag_request() + 1);
            }),
            model::RowAction::RemoveTag => self.with_bookmarks(|bridge| {
                bridge.set_remove_tag_request(bridge.get_remove_tag_request() + 1);
            }),
            model::RowAction::Edit => self.select_bookmark(id),
            model::RowAction::Delete if whole_selection => {
                self.ask_trash_bookmarks(self.picked_bookmarks());
            }
            model::RowAction::Delete => self.ask_trash_bookmarks(vec![id]),
        }
    }

    fn confirm_bookmarks(&mut self, pending: Pending, title: &str, body: &str, confirm: &str) {
        self.bookmark_state.pending = Some(pending);
        self.with_bookmarks(|bridge| {
            bridge.set_confirm_title(title.into());
            bridge.set_confirm_body(body.into());
            bridge.set_confirm_text(confirm.into());
            bridge.set_confirm_open(true);
        });
    }

    fn ask_trash_bookmarks(&mut self, ids: Vec<String>) {
        let title = match ids.as_slice() {
            [] => return,
            [id] => {
                let data = self.source.bookmark_data();
                let Some(bookmark) = data.bookmark(id) else {
                    return;
                };
                format!("Move \u{201c}{}\u{201d} to the trash?", bookmark.title)
            }
            several => format!("Move {} to the trash?", counted(several.len())),
        };
        self.confirm_bookmarks(
            Pending::TrashBookmarks(ids),
            &title,
            RESTORABLE,
            "Move to trash",
        );
    }

    fn ask_trash_collection(&mut self, id: String) {
        if id == default_bookmark_collection_id() {
            return;
        }
        let name = self.source.bookmark_data().collection_name(&id);
        self.confirm_bookmarks(
            Pending::TrashCollection(id),
            &format!("Move \u{201c}{name}\u{201d} to the trash?"),
            "The collection and everything inside it can be restored from the trash for 30 days.",
            "Move to trash",
        );
    }

    fn ask_purge_bookmark(&mut self, id: String) {
        self.confirm_bookmarks(
            Pending::Purge(vec![id]),
            "Delete forever?",
            "This cannot be undone. Anything inside it is deleted too.",
            "Delete forever",
        );
    }

    fn ask_empty_bookmark_trash(&mut self) {
        let ids: Vec<String> = self
            .source
            .bookmark_data()
            .trash
            .into_iter()
            .map(|item| item.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        self.confirm_bookmarks(
            Pending::Purge(ids),
            "Empty the trash?",
            "Every bookmark and collection in it is deleted forever. This cannot be undone.",
            "Empty trash",
        );
    }

    fn cancel_bookmark_confirm(&mut self) {
        self.bookmark_state.pending = None;
        self.with_bookmarks(|bridge| bridge.set_confirm_open(false));
    }

    fn confirm_bookmark_dialog(&mut self) {
        let pending = self.bookmark_state.pending.take();
        self.cancel_bookmark_confirm();
        match pending {
            Some(Pending::Discard(to)) => {
                self.bookmark_state.pane = Pane::Closed;
                match to {
                    Leave::Close => self.refresh_bookmarks(),
                    Leave::New => self.new_bookmark(),
                    Leave::Open(id) => self.select_bookmark(id),
                    Leave::Trash => self.select_bookmark_view("trash"),
                }
            }
            Some(Pending::TrashBookmarks(ids)) => {
                self.bookmark_state.picked.retain(|id| !ids.contains(id));
                let reselect = ids.clone();
                self.write(
                    "trash bookmarks",
                    move |ctx| {
                        let mut writes = Vec::new();
                        for id in &ids {
                            writes.extend(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?);
                        }
                        Ok(writes)
                    },
                    report_keeping(&self.ui, "delete the bookmark", reselect),
                );
            }
            Some(Pending::TrashCollection(id)) => {
                let live = self.source.bookmark_data().live_collections();
                self.bookmark_state.view =
                    model::view_after_leaving(&live, &self.bookmark_state.view, &id);
                self.write(
                    "trash collection",
                    move |ctx| {
                        Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                            .into_iter()
                            .collect())
                    },
                    report(&self.ui, "delete the collection"),
                );
            }
            Some(Pending::Purge(ids)) => self.write(
                "purge bookmarks",
                move |ctx| Ok(trash::purge(&ctx.editor, ctx.model, &ids)),
                report(&self.ui, "delete it"),
            ),
            None => {}
        }
        self.refresh_bookmarks();
    }

    fn restore_bookmark(&self, id: String) {
        self.write(
            "restore bookmark",
            move |ctx| {
                Ok(trash::restore(&ctx.editor, ctx.model, &id)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "restore it"),
        );
    }

    fn edit_collection(
        &self,
        id: String,
        failure: &'static str,
        change: impl FnOnce(&mut CoreBookmarkCollectionDraft) + Send + 'static,
    ) {
        self.write(
            "edit collection",
            move |ctx| collection_write(ctx, &id, change),
            report(&self.ui, failure),
        );
    }

    fn set_collection_archived(&mut self, id: String, archived: bool) {
        if id == default_bookmark_collection_id() {
            return;
        }
        // Archiving what is on screen would leave the view on a hidden list.
        if archived {
            let live = self.source.bookmark_data().live_collections();
            if model::view_after_leaving(&live, &self.bookmark_state.view, &id)
                != self.bookmark_state.view
            {
                self.bookmark_state.view = BookmarkView::All;
            }
        }
        let failure = if archived {
            "archive the collection"
        } else {
            "restore the collection"
        };
        self.edit_collection(id, failure, move |draft| draft.archived = archived);
        self.refresh_bookmarks();
    }

    fn start_adding_collection(&mut self, under: String) {
        if under != "top" {
            // A subcollection's field sits under its parent, which must be open.
            self.bookmark_state.view = BookmarkView::Collection(under.clone());
            self.bookmark_state.expanded.insert(under.clone());
        }
        self.bookmark_state.renaming.clear();
        self.bookmark_state.adding_under = under;
        self.refresh_bookmarks();
    }

    fn commit_new_collection(&mut self, name: String) {
        let under = std::mem::take(&mut self.bookmark_state.adding_under);
        let name = name.trim().to_string();
        if !under.is_empty() && !name.is_empty() {
            let parent = (under != "top").then_some(under);
            let id = new_id();
            self.write(
                "add collection",
                move |ctx| Ok(vec![new_collection(ctx, &id, &name, parent)?]),
                report(&self.ui, "add the collection"),
            );
        }
        self.refresh_bookmarks();
    }

    fn start_renaming_collection(&mut self, id: String) {
        // The field is in the sidebar, which may be folded away.
        if let Some(ui) = self.ui.upgrade() {
            ui.set_sidebar_open(true);
        }
        self.bookmark_state.adding_under.clear();
        self.bookmark_state.renaming = id;
        self.refresh_bookmarks();
    }

    fn commit_collection_name(&mut self, id: String, name: String) {
        if self.bookmark_state.renaming != id {
            return;
        }
        self.bookmark_state.renaming.clear();
        let name = name.trim().to_string();
        if !name.is_empty() && name != self.source.bookmark_data().collection_name(&id) {
            self.edit_collection(id, "rename the collection", move |draft| draft.name = name);
        }
        self.refresh_bookmarks();
    }

    fn cancel_collection_naming(&mut self) {
        self.bookmark_state.renaming.clear();
        self.bookmark_state.adding_under.clear();
        self.refresh_bookmarks();
    }

    /// The menu of a sidebar row, or with `card` the shorter one of a card.
    fn collection_menu(&self, id: &str, card: bool) -> Vec<(CollectionAction, &'static str)> {
        let data = self.source.bookmark_data();
        let collection = data.collection(id);
        let archived = collection.is_some_and(|entry| entry.archived);
        model::collection_actions(collection, id, archived)
            .into_iter()
            .filter(|(action, _)| {
                !card
                    || matches!(
                        action,
                        CollectionAction::Rename
                            | CollectionAction::ToggleHidden
                            | CollectionAction::Delete
                    )
            })
            .collect()
    }

    fn collection_menu_chosen(&mut self, id: String, index: usize, card: bool) {
        let Some((action, _)) = self.collection_menu(&id, card).get(index).copied() else {
            return;
        };
        match action {
            CollectionAction::AddSub => self.start_adding_collection(id),
            CollectionAction::Rename => self.start_renaming_collection(id),
            CollectionAction::Colour => self.open_collection_colour(id),
            CollectionAction::ToggleHidden => {
                self.edit_collection(id, "change the collection", |draft| {
                    draft.hide_from_all = !draft.hide_from_all;
                });
            }
            CollectionAction::Archive => self.set_collection_archived(id, true),
            CollectionAction::Restore => self.set_collection_archived(id, false),
            CollectionAction::Delete => self.ask_trash_collection(id),
        }
    }

    fn open_collection_colour(&mut self, id: String) {
        let data = self.source.bookmark_data();
        let owned: Vec<CoreBookmarkCollection> =
            data.live_collections().into_iter().cloned().collect();
        let current = bookmark_collection_tone(&owned, &id).to_lowercase();
        drop(data);
        self.bookmark_state.colouring = Some(id);
        self.with_bookmarks(|bridge| {
            bridge.set_palette(colour_palette());
            bridge.set_colour_current(current.into());
            bridge.set_colour_open(true);
        });
    }

    fn close_collection_colour(&mut self) {
        self.bookmark_state.colouring = None;
        self.with_bookmarks(|bridge| bridge.set_colour_open(false));
    }

    fn pick_collection_colour(&mut self, picked: String) {
        let Some(id) = self.bookmark_state.colouring.clone() else {
            return;
        };
        let shown = self.ui.upgrade().map(|ui| {
            ui.global::<BookmarksBridge>()
                .get_colour_current()
                .to_string()
        });
        self.close_collection_colour();
        // Picking the swatch already shown writes nothing, so a derived tone is not pinned.
        if shown.is_some_and(|shown| shown.eq_ignore_ascii_case(&picked)) {
            return;
        }
        self.edit_collection(id, "change the colour", move |draft| {
            draft.color = Some(picked);
        });
    }

    fn start_bookmark_drag(&mut self, id: String, collection: bool) -> String {
        let data = self.source.bookmark_data();
        let (ids, label) = if collection {
            (vec![id.clone()], data.collection_name(&id))
        } else if self.bookmark_state.picked.contains(&id) && self.bookmark_state.picked.len() > 1 {
            let ids = self.picked_bookmarks();
            let label = counted(ids.len());
            (ids, label)
        } else {
            let title = data
                .bookmark(&id)
                .map(|entry| entry.title.clone())
                .unwrap_or_default();
            (vec![id], title)
        };
        drop(data);
        self.bookmark_state.drag = Some(Drag { collection, ids });
        label
    }

    /// Whether what is being dragged would change if dropped on `key`.
    fn can_drop_bookmarks(&self, key: &str) -> bool {
        let Some(drag) = &self.bookmark_state.drag else {
            return false;
        };
        let data = self.source.bookmark_data();
        if !drag.collection {
            return key != "top"
                && drag
                    .ids
                    .iter()
                    .filter_map(|id| data.bookmark(id))
                    .any(|entry| model::moved_to(entry, key).is_some());
        }
        let Some(id) = drag.ids.first() else {
            return false;
        };
        let parent = (key != "top").then_some(key);
        let current = data
            .collection(id)
            .and_then(|entry| entry.parent_id.as_deref());
        current != parent && model::can_move_collection(&data.live_collections(), id, parent)
    }

    fn drop_bookmarks(&mut self, key: String) {
        if !self.can_drop_bookmarks(&key) {
            return;
        }
        let Some(drag) = self.bookmark_state.drag.take() else {
            return;
        };
        if !drag.collection {
            self.bookmark_state.picked.clear();
            self.edit_bookmarks(drag.ids, BulkEdit::MoveTo(key), "move the bookmarks");
        } else if let Some(id) = drag.ids.into_iter().next() {
            let parent = (key != "top").then_some(key);
            self.edit_collection(id, "move the collection", move |draft| {
                draft.parent_id = parent;
            });
        }
    }

    fn dismiss_bookmark_notice(&mut self) {
        self.bookmark_state.notice.clear();
        self.refresh_bookmarks();
    }
}

/// The swatches a collection or a task list can be coloured from.
pub(super) fn colour_palette() -> ModelRc<ModelRc<AccentOption>> {
    list(
        books::PALETTE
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
            .collect(),
    )
}

/// The tag field and menu helpers, which only work on what they are given.
fn wire_helpers(ui: &AppWindow, history: Rc<RefCell<Vec<String>>>) {
    let bridge = ui.global::<BookmarksBridge>();
    let strings =
        |tags: &ModelRc<SharedString>| -> Vec<String> { tags.iter().map(String::from).collect() };
    let shared =
        |tags: Vec<String>| list(tags.into_iter().map(SharedString::from).collect::<Vec<_>>());
    let known = Rc::clone(&history);
    bridge.on_add_tags(move |tags, typed| {
        shared(model::add_tags(&strings(&tags), &typed, &known.borrow()))
    });
    bridge.on_remove_tag(move |tags, index| {
        let mut tags = strings(&tags);
        if let Ok(index) = usize::try_from(index) {
            if index < tags.len() {
                tags.remove(index);
            }
        }
        shared(tags)
    });
    bridge.on_suggest_tags(move |tags, typed| {
        shared(model::suggest_tags(
            &strings(&tags),
            &typed,
            &history.borrow(),
        ))
    });
    bridge.on_only(|choices, key| {
        list(
            choices
                .iter()
                .filter(|choice| choice.key == key)
                .collect::<Vec<_>>(),
        )
    });
    bridge.on_ticked(|choices, key| {
        list(
            choices
                .iter()
                .map(|mut choice| {
                    choice.current = choice.key == key;
                    choice
                })
                .collect::<Vec<_>>(),
        )
    });
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    wire_helpers(ui, Rc::clone(&controller.borrow().bookmark_state.history));
    let bridge = ui.global::<BookmarksBridge>();
    macro_rules! on {
        ($setter:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$setter(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }
    let index = |value: i32| usize::try_from(value).unwrap_or(0);

    on!(on_select_view, |c, key| c.select_bookmark_view(&key));
    on!(on_toggle_expanded, |c, id| c
        .toggle_collection_expanded(&id));
    on!(on_go_home, |c| c.bookmarks_home());
    on!(on_move_cursor, |c, delta| c.move_bookmark_cursor(delta));
    on!(on_enter_list, |c| c.enter_bookmark_list());
    on!(on_open_cursor, |c| c.open_cursor_bookmark());
    on!(on_press_cursor, |c| c.press_cursor_bookmark());
    on!(on_set_search, |c, query| c
        .set_bookmark_search(query.into()));
    on!(on_set_search_scope, |c, everywhere| c
        .set_bookmark_search_scope(everywhere));
    on!(on_pick_sort, |c, row| c.pick_bookmark_sort(index(row)));
    on!(on_pick_tag, |c, tag| c.pick_bookmark_tag(tag.into()));
    on!(on_new_bookmark, |c| c.new_bookmark());
    on!(on_press_row, |c, id, command, shift| c.press_bookmark(
        id.into(),
        command,
        shift
    ));
    on!(on_pick_row, |c, id, shift| c
        .pick_bookmark(id.into(), shift));
    on!(on_select_all, |c| c.select_all_bookmarks());
    on!(on_clear_selection, |c| c.clear_bookmark_selection());
    on!(on_open_detail, |c, id| c.select_bookmark(id.into()));
    on!(on_close_detail, |c| c.close_bookmark_detail());
    on!(on_cancel_detail, |c| c.discard_bookmark_pane());
    on!(on_address_edited, |c, url| c.show_duplicate_address(&url));
    on!(on_open_duplicate, |c| c.open_duplicate_address());
    on!(on_save_bookmark, |c, form| c.save_bookmark(form));
    on!(on_open_link, |c, id| c.open_bookmark_link(&id));
    on!(on_copy_url, |c, id| c.copy_bookmark_url(&id));
    on!(on_trash_bookmark, |c, id| c
        .ask_trash_bookmarks(vec![id.into()]));
    on!(on_move_bookmark, |c, id, target| c.edit_bookmarks(
        vec![id.into()],
        BulkEdit::MoveTo(target.into()),
        "move the bookmark"
    ));
    on!(on_move_bookmark_new, |c, id, name| c
        .move_to_new_collection(vec![id.into()], name.into()));
    on!(on_row_menu_chosen, |c, id, row| c
        .bookmark_row_menu_chosen(id.into(), index(row)));
    on!(on_bulk_move, |c, target| c.move_picked(target.into()));
    on!(on_bulk_move_new, |c, name| c
        .move_picked_to_new(name.into()));
    on!(on_bulk_add_tag, |c, tag| c.bulk_tag(tag.into(), true));
    on!(on_bulk_remove_tag, |c, tag| c.bulk_tag(tag.into(), false));
    on!(on_bulk_trash, |c| {
        let ids = c.picked_bookmarks();
        c.ask_trash_bookmarks(ids)
    });
    on!(on_dismiss_notice, |c| c.dismiss_bookmark_notice());
    on!(on_start_add, |c, under| c
        .start_adding_collection(under.into()));
    on!(on_commit_add, |c, name| c
        .commit_new_collection(name.into()));
    on!(on_start_rename, |c, id| c
        .start_renaming_collection(id.into()));
    on!(on_commit_rename, |c, id, name| c
        .commit_collection_name(id.into(), name.into()));
    on!(on_cancel_naming, |c| c.cancel_collection_naming());
    on!(on_collection_menu_chosen, |c, id, row| c
        .collection_menu_chosen(id.into(), index(row), false));
    on!(on_card_menu_chosen, |c, id, row| c.collection_menu_chosen(
        id.into(),
        index(row),
        true
    ));
    on!(on_restore_collection, |c, id| c
        .set_collection_archived(id.into(), false));
    on!(on_pick_colour, |c, key| c
        .pick_collection_colour(key.into()));
    on!(on_close_colour, |c| c.close_collection_colour());
    on!(on_restore, |c, id| c.restore_bookmark(id.into()));
    on!(on_ask_purge, |c, id| c.ask_purge_bookmark(id.into()));
    on!(on_ask_empty_trash, |c| c.ask_empty_bookmark_trash());
    on!(on_confirm, |c| c.confirm_bookmark_dialog());
    on!(on_cancel_confirm, |c| c.cancel_bookmark_confirm());
    on!(on_drag_started, |c, id, collection| SharedString::from(
        c.start_bookmark_drag(id.into(), collection)
    ));
    on!(on_dropped, |c, key| c.drop_bookmarks(key.into()));

    // These answer questions while a press is being handled, and only read.
    let shared = Rc::clone(controller);
    bridge.on_row_menu(move |id| {
        sectioned(
            shared
                .borrow()
                .bookmark_row_menu(&id)
                .into_iter()
                .map(|(action, label)| (label, action.tone(), action.section())),
        )
    });
    for card in [false, true] {
        let shared = Rc::clone(controller);
        let answer = move |id: SharedString| {
            sectioned(
                shared
                    .borrow()
                    .collection_menu(&id, card)
                    .into_iter()
                    .map(|(action, label)| (label, action.tone(), action.section())),
            )
        };
        if card {
            bridge.on_card_menu(answer);
        } else {
            bridge.on_collection_menu(answer);
        }
    }
    // Asked as the pointer moves, which can be while a write is being applied.
    let shared = Rc::clone(controller);
    bridge.on_can_drop(move |key| {
        shared
            .try_borrow()
            .is_ok_and(|controller| controller.can_drop_bookmarks(&key))
    });
}

#[cfg(test)]
mod tests {
    use super::super::lock_tests::headless_window;
    use super::super::*;
    use slint::Model;

    #[test]
    fn viewing_a_subcollection_opens_the_way_to_it_until_closed() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        let bridge = ui.global::<BookmarksBridge>();
        let listed = || -> Vec<String> {
            bridge
                .get_collections()
                .iter()
                .map(|entry| entry.id.to_string())
                .collect()
        };
        assert!(!listed().contains(&"assessment".to_string()));

        controller.select_bookmark_view("assessment");
        assert!(listed().contains(&"assessment".to_string()));
        let teaching = bridge
            .get_collections()
            .iter()
            .find(|entry| entry.id == "teaching")
            .unwrap();
        assert!(teaching.has_children && teaching.expanded);

        controller.toggle_collection_expanded("teaching");
        assert!(!listed().contains(&"assessment".to_string()));
        controller.refresh_bookmarks();
        assert!(
            !listed().contains(&"assessment".to_string()),
            "a refresh keeps it closed"
        );

        controller.select_bookmark_view("all");
        controller.select_bookmark_view("assessment");
        assert!(listed().contains(&"assessment".to_string()));
    }

    #[test]
    fn the_keyboard_walks_the_list_and_opens_the_row_it_is_on() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.refresh_bookmarks();
        let bridge = ui.global::<BookmarksBridge>();
        let current = || -> Vec<String> {
            bridge
                .get_rows()
                .iter()
                .filter(|row| row.current)
                .map(|row| row.id.to_string())
                .collect()
        };
        let listed: Vec<String> = bridge
            .get_rows()
            .iter()
            .map(|row| row.id.to_string())
            .collect();
        assert!(current().is_empty());

        controller.move_bookmark_cursor(-1);
        assert_eq!(current(), [listed[0].clone()]);
        controller.move_bookmark_cursor(-1);
        assert_eq!(current(), [listed[0].clone()], "stops at the top");
        controller.move_bookmark_cursor(1);
        assert_eq!(current(), [listed[1].clone()]);
        for _ in &listed {
            controller.move_bookmark_cursor(1);
        }
        assert_eq!(current(), [listed.last().unwrap().clone()]);

        controller.enter_bookmark_list();
        assert_eq!(current(), [listed[0].clone()]);
        for _ in &listed {
            controller.move_bookmark_cursor(1);
        }

        controller.press_cursor_bookmark();
        assert!(bridge.get_pane_open());
        assert_eq!(bridge.get_open_id(), listed.last().unwrap().as_str());

        controller.select_bookmark_view("trash");
        controller.select_bookmark_view("teaching");
        assert!(current().is_empty(), "a row no longer listed is let go");
    }

    #[test]
    fn leaving_an_edited_bookmark_asks_before_dropping_the_edit() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        let bridge = ui.global::<BookmarksBridge>();
        let type_title = |title: &str| {
            let mut typing = bridge.get_typing();
            typing.title = title.into();
            bridge.set_typing(typing);
        };

        controller.select_bookmark("handbook".into());
        controller.select_bookmark("garden".into());
        assert!(!bridge.get_confirm_open(), "nothing typed, nothing to ask");

        type_title("Changed");
        controller.select_bookmark("garden".into());
        assert!(!bridge.get_confirm_open());
        assert_eq!(bridge.get_typing().title, "Changed", "not reloaded");

        let leaving: [fn(&mut Controller); 4] = [
            |c| c.close_bookmark_detail(),
            |c| c.new_bookmark(),
            |c| c.select_bookmark("handbook".into()),
            |c| c.select_bookmark_view("trash"),
        ];
        for leave in leaving {
            leave(&mut controller);
            assert!(bridge.get_confirm_open());
            assert_eq!(bridge.get_open_id(), "garden");
            controller.cancel_bookmark_confirm();
            assert_eq!(bridge.get_typing().title, "Changed");
            assert_ne!(bridge.get_view_key(), "trash");
        }

        controller.select_bookmark("handbook".into());
        controller.confirm_bookmark_dialog();
        assert_eq!(bridge.get_open_id(), "handbook");
        assert!(!bridge.get_confirm_open());

        type_title("Changed");
        controller.discard_bookmark_pane();
        assert!(!bridge.get_pane_open(), "Cancel does not ask");
        assert!(!bridge.get_confirm_open());
    }

    #[test]
    fn a_new_bookmark_with_a_saved_address_offers_the_saved_one() {
        let (_screen, ui) = headless_window();
        let data = crate::demo::data();
        let saved = data
            .bookmarks
            .iter()
            .find(|entry| entry.id == "timetable")
            .unwrap()
            .url
            .clone();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(data)),
            None,
            None,
            ViewState::default(),
            false,
        );
        let bridge = ui.global::<BookmarksBridge>();

        controller.select_bookmark("timetable".into());
        assert_eq!(bridge.get_duplicate_id(), "", "its own address");

        controller.new_bookmark();
        let mut typing = bridge.get_typing();
        typing.url = saved.as_str().into();
        bridge.set_typing(typing);
        controller.show_duplicate_address(&saved);
        assert_eq!(bridge.get_duplicate_id(), "timetable");
        assert_eq!(bridge.get_duplicate_text(), "Already saved in Teaching.");

        controller.open_duplicate_address();
        assert!(!bridge.get_confirm_open());
        assert_eq!(bridge.get_open_id(), "timetable");
        assert_eq!(bridge.get_duplicate_id(), "");

        controller.new_bookmark();
        let mut typing = bridge.get_typing();
        typing.url = saved.as_str().into();
        typing.title = "Mine".into();
        bridge.set_typing(typing);
        controller.show_duplicate_address(&saved);
        controller.open_duplicate_address();
        assert!(bridge.get_confirm_open(), "a typed title is not dropped");
    }

    #[test]
    fn copying_a_bookmark_hands_its_url_to_the_clipboard() {
        let (_screen, ui) = headless_window();
        let data = crate::demo::data();
        let bookmark = data.bookmarks[0].clone();
        let controller = Controller::new(
            &ui,
            Source::Demo(Box::new(data)),
            None,
            None,
            ViewState::default(),
            false,
        );
        let bridge = ui.global::<BookmarksBridge>();

        controller.copy_bookmark_url(&bookmark.id);

        assert_eq!(bridge.get_copy_text(), bookmark.url.as_str());
        assert_eq!(bridge.get_copy_request(), 1);
    }

    #[test]
    fn a_failed_bookmark_edit_puts_the_selection_back() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.refresh_bookmarks();
        let mut ids: Vec<String> = controller
            .bookmark_state
            .listed
            .iter()
            .take(2)
            .cloned()
            .collect();
        assert_eq!(ids.len(), 2, "the demo has bookmarks to pick");
        assert!(controller.bookmark_state.picked.is_empty());

        controller.reselect_bookmarks(ids.clone());

        let mut picked: Vec<_> = controller.bookmark_state.picked.iter().cloned().collect();
        picked.sort();
        ids.sort();
        assert_eq!(picked, ids);
    }
}
