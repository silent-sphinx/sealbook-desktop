//! The Bookmarks screen's half of the controller: what it shows and the writes
//! its actions make.

use std::collections::HashSet;
use std::rc::Rc;

use sealbook_core::{
    default_bookmark_collection_id, is_web_url, normalize_url, CoreBookmark,
    CoreBookmarkCollection, CoreBookmarkCollectionDraft, CoreBookmarkDraft, CoreBookmarkSort,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::trash;

use slint::ComponentHandle;

use super::{report, toast, Controller, Shared, Source};
use crate::bookmarks::model::{self, BookmarkView, SORTS};
use crate::{AppWindow, BookmarkForm, BookmarksBridge};

/// What the Bookmarks screen is looking at, kept on the controller.
#[derive(Default)]
pub struct BookmarkState {
    pub(super) view: BookmarkView,
    query: String,
    tag: Option<String>,
    sort: CoreBookmarkSort,
    selected: Option<String>,
    reload_detail: bool,
    tag_choices: Vec<String>,
}

impl Controller {
    pub(super) fn refresh_bookmarks(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut detail = None;
        let snapshot = match &self.source {
            Source::Demo(_) => model::Snapshot::default(),
            Source::Live(vault) => {
                let bookmarks: Vec<&CoreBookmark> = vault.bookmarks().collect();
                let collections: Vec<&CoreBookmarkCollection> =
                    vault.bookmark_collections().collect();
                let hidden: HashSet<String> = trash::hidden(vault);
                // The collection being viewed may have been trashed on another device.
                if let BookmarkView::Collection(id) = &self.bookmark_state.view {
                    if hidden.contains(id) {
                        self.bookmark_state.view = BookmarkView::All;
                    }
                }
                if let Some(id) = &self.bookmark_state.selected {
                    detail = bookmarks
                        .iter()
                        .find(|bookmark| bookmark.id == *id && !hidden.contains(&bookmark.id))
                        .map(|bookmark| model::detail(bookmark, &collections));
                }
                model::build(
                    &bookmarks,
                    &collections,
                    &hidden,
                    &self.bookmark_state.view,
                    &self.bookmark_state.query,
                    self.bookmark_state.tag.as_deref(),
                    self.bookmark_state.sort,
                )
            }
        };
        let state = &mut self.bookmark_state;
        // A bookmark trashed or purged elsewhere closes its pane.
        if detail.is_none() {
            state.selected = None;
        }
        state.tag_choices = snapshot.tags.clone();
        let reload = std::mem::take(&mut state.reload_detail);
        let labels: Vec<String> = SORTS
            .iter()
            .map(|(_, label)| (*label).to_string())
            .collect();
        let current = SORTS
            .iter()
            .position(|(sort, _)| *sort == state.sort)
            .unwrap_or(0);
        self.bookmarks.show(&ui, &state.view.key(), &snapshot);
        self.bookmarks
            .show_filters(&ui, &labels, current, &snapshot.tags, state.tag.as_deref());
        self.bookmarks.show_detail(&ui, detail.as_ref(), reload);
    }

    fn select_bookmark_view(&mut self, key: &str) {
        self.bookmark_state.view = BookmarkView::from_key(key);
        self.refresh_bookmarks();
    }

    fn set_bookmark_search(&mut self, query: String) {
        self.bookmark_state.query = query;
        self.refresh_bookmarks();
    }

    fn pick_bookmark_sort(&mut self, index: usize) {
        if let Some((sort, _)) = SORTS.get(index) {
            self.bookmark_state.sort = *sort;
            self.refresh_bookmarks();
        }
    }

    /// Index 0 is "Any tag"; the rest follow the menu's list.
    fn pick_bookmark_tag(&mut self, index: usize) {
        self.bookmark_state.tag = index
            .checked_sub(1)
            .and_then(|slot| self.bookmark_state.tag_choices.get(slot))
            .cloned();
        self.refresh_bookmarks();
    }

    pub(super) fn select_bookmark(&mut self, id: String) {
        self.bookmark_state.selected = Some(id);
        self.bookmark_state.reload_detail = true;
        self.refresh_bookmarks();
    }

    fn close_bookmark_detail(&mut self) {
        self.bookmark_state.selected = None;
        self.refresh_bookmarks();
    }

    fn set_bookmark_error(&self, text: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<BookmarksBridge>().set_detail_error(text.into());
        }
    }

    fn add_bookmark(&self, url: String) {
        let url = match model::checked_url(&url) {
            Ok(url) => url,
            Err(sentence) => {
                toast(&self.ui, &sentence, true);
                return;
            }
        };
        let collection_id = match &self.bookmark_state.view {
            BookmarkView::Collection(id) => id.clone(),
            BookmarkView::All => default_bookmark_collection_id(),
        };
        self.write(
            "add bookmark",
            move |ctx| {
                let draft = CoreBookmarkDraft {
                    url,
                    collection_id,
                    ..Default::default()
                };
                Ok(vec![ctx.editor.bookmark(&new_id(), &draft)?])
            },
            report(&self.ui, "add the bookmark"),
        );
    }

    fn save_bookmark(&self, form: BookmarkForm) {
        let Source::Live(vault) = &self.source else {
            return;
        };
        let Some(bookmark) = vault.bookmarks().find(|bookmark| form.id == bookmark.id) else {
            return;
        };
        let draft = match model::apply_form(
            bookmark,
            &model::Form {
                title: form.title.into(),
                url: form.url.into(),
                notes: form.notes.into(),
                tags: form.tags.into(),
                collection_id: form.collection_id.into(),
            },
        ) {
            Ok(draft) => draft,
            Err(sentence) => {
                self.set_bookmark_error(&sentence);
                return;
            }
        };
        self.set_bookmark_error("");
        let id = form.id.to_string();
        self.write(
            "save bookmark",
            move |ctx| Ok(vec![ctx.editor.bookmark(&id, &draft)?]),
            report(&self.ui, "save the bookmark"),
        );
    }

    /// Opens a saved address in the system browser. Only http and https are
    /// opened, whatever the record holds.
    pub(super) fn open_bookmark_link(&self, id: &str) {
        let Source::Live(vault) = &self.source else {
            return;
        };
        let Some(bookmark) = vault.bookmarks().find(|bookmark| bookmark.id == id) else {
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

    fn trash_bookmark(&self, id: String) {
        self.write(
            "trash bookmark",
            move |ctx| {
                Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "delete the bookmark"),
        );
    }

    fn add_collection(&self, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.write(
            "add collection",
            move |ctx| {
                let draft = CoreBookmarkCollectionDraft {
                    name,
                    ..Default::default()
                };
                Ok(vec![ctx.editor.bookmark_collection(&new_id(), &draft)?])
            },
            report(&self.ui, "add the collection"),
        );
    }

    /// The viewed collection, unless it is the default one, which keeps its name.
    fn viewed_collection(&self) -> Option<String> {
        match &self.bookmark_state.view {
            BookmarkView::Collection(id) if *id != default_bookmark_collection_id() => {
                Some(id.clone())
            }
            _ => None,
        }
    }

    /// Writes collection `id` back with one field changed.
    fn edit_collection(
        &self,
        id: String,
        what: &'static str,
        failure: &'static str,
        change: impl FnOnce(&mut CoreBookmarkCollectionDraft) + Send + 'static,
    ) {
        self.write(
            what,
            move |ctx| {
                let Some(collection) = ctx
                    .model
                    .bookmark_collections()
                    .find(|entry| entry.id == id)
                else {
                    return Ok(Vec::new());
                };
                let mut draft = collection.draft();
                change(&mut draft);
                Ok(vec![ctx.editor.bookmark_collection(&id, &draft)?])
            },
            report(&self.ui, failure),
        );
    }

    fn rename_collection(&self, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let Some(id) = self.viewed_collection() else {
            return;
        };
        self.edit_collection(
            id,
            "rename collection",
            "rename the collection",
            move |draft| {
                draft.name = name;
            },
        );
    }

    /// Archives the viewed collection, or brings an archived one back.
    fn archive_collection(&mut self) {
        let Some(id) = self.viewed_collection() else {
            return;
        };
        let restoring = match &self.source {
            Source::Live(vault) => vault
                .bookmark_collections()
                .find(|collection| collection.id == id)
                .is_some_and(|collection| collection.archived),
            Source::Demo(_) => false,
        };
        if !restoring {
            self.bookmark_state.view = BookmarkView::All;
        }
        self.edit_collection(
            id,
            "archive collection",
            if restoring {
                "restore the collection"
            } else {
                "archive the collection"
            },
            move |draft| draft.archived = !restoring,
        );
        self.refresh_bookmarks();
    }

    fn hide_collection(&self) {
        let Some(id) = self.viewed_collection() else {
            return;
        };
        let hidden = match &self.source {
            Source::Live(vault) => vault
                .bookmark_collections()
                .any(|collection| collection.id == id && collection.hide_from_all),
            Source::Demo(_) => false,
        };
        self.edit_collection(
            id,
            "hide collection",
            "change the collection",
            move |draft| {
                draft.hide_from_all = !hidden;
            },
        );
    }

    fn trash_collection(&mut self) {
        let Some(id) = self.viewed_collection() else {
            return;
        };
        self.bookmark_state.view = BookmarkView::All;
        self.write(
            "trash collection",
            move |ctx| {
                Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "delete the collection"),
        );
        self.refresh_bookmarks();
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<BookmarksBridge>();
    let shared = Rc::clone(controller);
    bridge.on_select_view(move |key| shared.borrow_mut().select_bookmark_view(&key));
    let shared = Rc::clone(controller);
    bridge.on_set_search(move |query| shared.borrow_mut().set_bookmark_search(query.into()));
    let shared = Rc::clone(controller);
    bridge.on_pick_sort(move |index| {
        shared
            .borrow_mut()
            .pick_bookmark_sort(usize::try_from(index).unwrap_or(0));
    });
    let shared = Rc::clone(controller);
    bridge.on_pick_tag(move |index| {
        shared
            .borrow_mut()
            .pick_bookmark_tag(usize::try_from(index).unwrap_or(0));
    });
    let shared = Rc::clone(controller);
    bridge.on_add_bookmark(move |url| shared.borrow().add_bookmark(url.into()));
    let shared = Rc::clone(controller);
    bridge.on_select_bookmark(move |id| shared.borrow_mut().select_bookmark(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_close_detail(move || shared.borrow_mut().close_bookmark_detail());
    let shared = Rc::clone(controller);
    bridge.on_save_bookmark(move |form| shared.borrow().save_bookmark(form));
    let shared = Rc::clone(controller);
    bridge.on_open_link(move |id| shared.borrow().open_bookmark_link(&id));
    let shared = Rc::clone(controller);
    bridge.on_trash_bookmark(move |id| shared.borrow().trash_bookmark(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_add_collection(move |name| shared.borrow().add_collection(name.into()));
    let shared = Rc::clone(controller);
    bridge.on_rename_collection(move |name| shared.borrow().rename_collection(name.into()));
    let shared = Rc::clone(controller);
    bridge.on_archive_collection(move || shared.borrow_mut().archive_collection());
    let shared = Rc::clone(controller);
    bridge.on_hide_collection(move || shared.borrow().hide_collection());
    let shared = Rc::clone(controller);
    bridge.on_trash_collection(move || shared.borrow_mut().trash_collection());
}
