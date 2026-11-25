//! Puts a bookmarks [`Snapshot`] on the screen through keyed models, so one
//! change redraws one row.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::model::{CollectionData, DetailData, Snapshot};
use crate::app::keyed_model::KeyedModel;
use crate::{
    AppWindow, BookmarkCollectionItem, BookmarkForm, BookmarkRow, BookmarksBridge, MenuItem,
};

pub struct BookmarksView {
    rows: KeyedModel<BookmarkRow, SharedString>,
    collections: KeyedModel<BookmarkCollectionItem, SharedString>,
    archived: KeyedModel<BookmarkCollectionItem, SharedString>,
}

fn item(collection: &CollectionData) -> BookmarkCollectionItem {
    BookmarkCollectionItem {
        id: collection.id.as_str().into(),
        name: collection.name.as_str().into(),
        count: collection.count,
        depth: collection.depth,
        hidden_from_all: collection.hidden_from_all,
    }
}

fn menu(labels: impl IntoIterator<Item = String>) -> ModelRc<MenuItem> {
    let items: Vec<MenuItem> = labels
        .into_iter()
        .map(|label| MenuItem {
            label: label.into(),
            danger: false,
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

impl BookmarksView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            collections: KeyedModel::new(|collection| collection.id.clone()),
            archived: KeyedModel::new(|collection| collection.id.clone()),
        };
        let bridge = ui.global::<BookmarksBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_collections(view.collections.model());
        bridge.set_archived_collections(view.archived.model());
        view
    }

    pub fn show(&mut self, ui: &AppWindow, view_key: &str, snapshot: &Snapshot) {
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|row| BookmarkRow {
                    id: row.id.as_str().into(),
                    title: row.title.as_str().into(),
                    host: row.host.as_str().into(),
                    tags: row.tags.as_str().into(),
                    collection_name: row.collection_name.as_str().into(),
                })
                .collect(),
        );
        self.collections
            .apply(snapshot.collections.iter().map(item).collect());
        self.archived
            .apply(snapshot.archived_collections.iter().map(item).collect());
        let bridge = ui.global::<BookmarksBridge>();
        bridge.set_view_key(view_key.into());
        bridge.set_title(snapshot.title.as_str().into());
        bridge.set_all_count(snapshot.all_count);
        bridge.set_empty_text(snapshot.empty_text.as_str().into());
        bridge.set_editable(snapshot.editable);
        bridge.set_collection_name(snapshot.collection_name.as_str().into());
        bridge.set_collection_archived(snapshot.collection_archived);
        bridge.set_collection_hidden(snapshot.collection_hidden);
        bridge.set_collection_choices(menu(snapshot.collections.iter().map(|collection| {
            format!(
                "{}{}",
                "  ".repeat(collection.depth as usize),
                collection.name
            )
        })));
    }

    /// The search text, sort and tag menus, kept apart from the data so a sync
    /// never rewrites what is being typed.
    pub fn show_filters(
        &self,
        ui: &AppWindow,
        sort_labels: &[String],
        sort_current: usize,
        tags: &[String],
        tag: Option<&str>,
    ) {
        let bridge = ui.global::<BookmarksBridge>();
        bridge.set_sort_label(format!("Sort: {}", sort_labels[sort_current]).into());
        bridge.set_sort_items(menu(sort_labels.iter().enumerate().map(
            |(index, label)| {
                if index == sort_current {
                    format!("\u{2713} {label}")
                } else {
                    label.clone()
                }
            },
        )));
        bridge.set_tag_label(
            match tag {
                Some(tag) => format!("Tag: {tag}"),
                None => "Any tag".to_string(),
            }
            .into(),
        );
        let mut tag_items = vec!["Any tag".to_string()];
        tag_items.extend(tags.iter().cloned());
        bridge.set_tag_items(menu(tag_items));
    }

    /// Opens the pane on `detail`, or closes it on `None`. Reloading the fields
    /// only when asked keeps a sync from overwriting what is being typed.
    pub fn show_detail(&self, ui: &AppWindow, detail: Option<&DetailData>, reload: bool) {
        let bridge = ui.global::<BookmarksBridge>();
        let Some(detail) = detail else {
            bridge.set_selected_id("".into());
            return;
        };
        bridge.set_selected_id(detail.id.as_str().into());
        bridge.set_detail_openable(detail.openable);
        if reload {
            bridge.set_detail_error("".into());
            bridge.set_detail_collection_name(detail.collection_name.as_str().into());
            bridge.set_detail(BookmarkForm {
                id: detail.id.as_str().into(),
                title: detail.title.as_str().into(),
                url: detail.url.as_str().into(),
                notes: detail.notes.as_str().into(),
                tags: detail.tags.as_str().into(),
                collection_id: detail.collection_id.as_str().into(),
            });
            bridge.set_detail_revision(bridge.get_detail_revision() + 1);
        }
    }
}
