//! Puts a bookmarks [`Snapshot`] on the screen through keyed models, so one
//! change redraws one row.

use std::collections::HashSet;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::model::{CollectionData, DetailData, Snapshot, Target, SORTS};
use crate::app::keyed_model::KeyedModel;
use crate::display::{tone_on_surface, Rgb};
use crate::notes::bridge::colour;
use crate::{
    AppWindow, BookmarkCollectionItem, BookmarkForm, BookmarkRow, BookmarkTrashRow,
    BookmarksBridge, Choice, MenuItem,
};

pub struct BookmarksView {
    rows: KeyedModel<BookmarkRow, SharedString>,
    collections: KeyedModel<BookmarkCollectionItem, SharedString>,
    archived: KeyedModel<BookmarkCollectionItem, SharedString>,
    cards: KeyedModel<BookmarkCollectionItem, SharedString>,
    trash: KeyedModel<BookmarkTrashRow, SharedString>,
}

/// A collection's tone as it reads on this theme's background.
pub(crate) fn tone(hex: &str, dark: bool) -> slint::Color {
    let plain = colour(hex);
    let adjusted = tone_on_surface(Rgb(plain.red(), plain.green(), plain.blue()), dark);
    slint::Color::from_rgb_u8(adjusted.0, adjusted.1, adjusted.2)
}

fn item(collection: &CollectionData, dark: bool) -> BookmarkCollectionItem {
    BookmarkCollectionItem {
        id: collection.id.as_str().into(),
        name: collection.name.as_str().into(),
        count: collection.count,
        depth: collection.depth,
        tone: tone(&collection.tone, dark),
        hidden: collection.hidden,
        dimmed: collection.dimmed,
        has_children: collection.has_children,
        expanded: collection.expanded,
    }
}

pub fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

pub fn menu(labels: impl IntoIterator<Item = (String, bool)>) -> ModelRc<MenuItem> {
    model(
        labels
            .into_iter()
            .map(|(label, danger)| MenuItem {
                label: label.into(),
                danger,
                ..Default::default()
            })
            .collect(),
    )
}

pub fn target_choice(target: &Target, current: Option<&str>, dark: bool) -> Choice {
    Choice {
        key: target.id.as_str().into(),
        label: target.name.as_str().into(),
        tone: tone(&target.tone, dark),
        has_tone: true,
        depth: target.depth,
        current: current == Some(target.id.as_str()),
        ..Default::default()
    }
}

/// Tags as menu rows, each with how many bookmarks carry it.
pub fn tag_choices(tags: &[(String, i32)], current: Option<&str>) -> Vec<Choice> {
    tags.iter()
        .map(|(name, count)| Choice {
            key: name.as_str().into(),
            label: format!("#{name}").into(),
            detail: count.to_string().into(),
            current: current.is_some_and(|tag| tag.eq_ignore_ascii_case(name)),
            ..Default::default()
        })
        .collect()
}

impl BookmarksView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            collections: KeyedModel::new(|collection| collection.id.clone()),
            archived: KeyedModel::new(|collection| collection.id.clone()),
            cards: KeyedModel::new(|collection| collection.id.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
        };
        let bridge = ui.global::<BookmarksBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_collections(view.collections.model());
        bridge.set_archived_collections(view.archived.model());
        bridge.set_cards(view.cards.model());
        bridge.set_trash(view.trash.model());
        view
    }

    pub fn show(
        &mut self,
        ui: &AppWindow,
        view_key: &str,
        snapshot: &Snapshot,
        picked: &HashSet<String>,
        cursor: Option<&str>,
        dark: bool,
    ) {
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|row| BookmarkRow {
                    id: row.id.as_str().into(),
                    title: row.title.as_str().into(),
                    detail: row.detail.as_str().into(),
                    collection_id: row.collection_id.as_str().into(),
                    tone: tone(&row.tone, dark),
                    openable: row.openable,
                    snippet: row.snippet.as_str().into(),
                    picked: picked.contains(&row.id),
                    current: cursor == Some(row.id.as_str()),
                })
                .collect(),
        );
        let items = |list: &[CollectionData]| list.iter().map(|each| item(each, dark)).collect();
        self.collections.apply(items(&snapshot.collections));
        self.archived.apply(items(&snapshot.archived_collections));
        self.cards.apply(items(&snapshot.cards));
        self.trash.apply(
            snapshot
                .trash
                .iter()
                .map(|row| BookmarkTrashRow {
                    id: row.id.as_str().into(),
                    title: row.title.as_str().into(),
                    detail: row.detail.as_str().into(),
                    is_collection: row.is_collection,
                })
                .collect(),
        );
        let bridge = ui.global::<BookmarksBridge>();
        bridge.set_view_key(view_key.into());
        bridge.set_title(snapshot.title.as_str().into());
        bridge.set_all_count(snapshot.all_count);
        bridge.set_trash_count(snapshot.trash_count);
        bridge.set_empty_text(snapshot.empty_text.as_str().into());
        bridge.set_collection_archived(snapshot.collection_archived);
        bridge.set_selected_count(picked.len() as i32);
    }

    /// The sort menu, with the current order ticked.
    pub fn show_sorts(&self, ui: &AppWindow, current: sealbook_core::CoreBookmarkSort) {
        ui.global::<BookmarksBridge>()
            .set_sort_items(menu(SORTS.iter().map(|(sort, _, label)| {
                let mark = if *sort == current {
                    "\u{2713} "
                } else {
                    "    "
                };
                (format!("{mark}{label}"), false)
            })));
    }

    /// Opens the pane, or closes it on `None`. Reloading the fields only when
    /// asked keeps a sync from overwriting what is being typed.
    pub fn show_detail(&self, ui: &AppWindow, detail: Option<&DetailData>, reload: bool) {
        let bridge = ui.global::<BookmarksBridge>();
        let Some(detail) = detail else {
            bridge.set_pane_open(false);
            bridge.set_open_id("".into());
            return;
        };
        bridge.set_creating(detail.id.is_empty());
        bridge.set_open_id(detail.id.as_str().into());
        bridge.set_detail_heading(detail.heading.as_str().into());
        bridge.set_detail_openable(detail.openable);
        if reload {
            bridge.set_detail_error("".into());
            let form = BookmarkForm {
                id: detail.id.as_str().into(),
                title: detail.title.as_str().into(),
                url: detail.url.as_str().into(),
                notes: detail.notes.as_str().into(),
                tags: model(
                    detail
                        .tags
                        .iter()
                        .map(|tag| SharedString::from(tag.as_str()))
                        .collect(),
                ),
                collection_id: detail.collection_id.as_str().into(),
            };
            // The pane reads `typing` when it is built, so it must not hold the last one's fields.
            bridge.set_typing(form.clone());
            bridge.set_detail(form);
            bridge.set_detail_revision(bridge.get_detail_revision() + 1);
        }
        // Last, so a pane being created reads fields that are already there.
        bridge.set_pane_open(true);
    }
}
