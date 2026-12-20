//! Puts a Drive [`Snapshot`] on the screen through keyed models, so one change
//! redraws one row.

use std::collections::{HashMap, HashSet};

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::filters::{Filter, Filters};
use super::model::{sorted_column, Info, Snapshot, SORTS};
use crate::app::keyed_model::KeyedModel;
use crate::app::menu::ticked;
use crate::app::selection::Selection;
use crate::bookmarks::bridge::tone;
use crate::{
    AppWindow, DriveBridge, DriveCrumb, DriveFact, DriveFolderItem, DriveInfo, DriveRow,
    DriveTransfer, TrashRow,
};

/// A stored colour adjusted to stay readable on the current theme.
pub fn shown_tone(hex: Option<&str>, dark: bool) -> slint::Color {
    hex.map(|hex| tone(hex, dark)).unwrap_or_default()
}

/// What the screen draws a snapshot with, beyond the snapshot itself.
pub struct Shown<'a> {
    pub view_key: &'a str,
    pub thumbnails: &'a HashMap<String, SharedPixelBuffer<Rgba8Pixel>>,
    /// The files this device can open without the server.
    pub offline: &'a HashSet<&'a str>,
    pub trash_count: i32,
    pub dark: bool,
    pub selection: &'a Selection,
    pub cursor: Option<&'a str>,
}

pub struct DriveView {
    rows: KeyedModel<DriveRow, SharedString>,
    folders: KeyedModel<DriveFolderItem, SharedString>,
    crumbs: KeyedModel<DriveCrumb, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
    transfers: KeyedModel<DriveTransfer, SharedString>,
    /// The row the keyboard was on when last shown, so it is scrolled to only
    /// when it moves and not when the rows around it do.
    cursor: Option<String>,
}

impl DriveView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            folders: KeyedModel::new(|folder| folder.id.clone()),
            crumbs: KeyedModel::new(|crumb| crumb.id.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
            transfers: KeyedModel::new(|transfer| transfer.id.clone()),
            cursor: None,
        };
        let bridge = ui.global::<DriveBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_folders(view.folders.model());
        bridge.set_crumbs(view.crumbs.model());
        bridge.set_trash(view.trash.model());
        bridge.set_transfers(view.transfers.model());
        view
    }

    pub fn show(&mut self, ui: &AppWindow, snapshot: &Snapshot, state: Shown<'_>) {
        let Shown {
            view_key,
            thumbnails,
            offline,
            trash_count,
            dark,
            selection,
            cursor,
        } = state;
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|row| {
                    let thumbnail = thumbnails.get(&row.id);
                    DriveRow {
                        id: row.id.as_str().into(),
                        name: row.name.as_str().into(),
                        is_folder: row.is_folder,
                        kind: row.kind.as_str().into(),
                        size: row.size.as_str().into(),
                        modified: row.modified.as_str().into(),
                        place: row.place.as_str().into(),
                        thumbnail: thumbnail
                            .cloned()
                            .map(Image::from_rgba8)
                            .unwrap_or_default(),
                        has_thumbnail: thumbnail.is_some(),
                        offline: offline.contains(row.id.as_str()),
                        picked: selection.picked.contains(&row.id),
                        current: cursor == Some(row.id.as_str()),
                        tone: shown_tone(row.tone.as_deref(), dark),
                        has_tone: row.tone.is_some(),
                    }
                })
                .collect(),
        );
        self.folders.apply(
            snapshot
                .folders
                .iter()
                .map(|folder| DriveFolderItem {
                    id: folder.id.as_str().into(),
                    name: folder.name.as_str().into(),
                    count: folder.count,
                    depth: folder.depth,
                    has_children: folder.has_children,
                    expanded: folder.expanded,
                    tone: shown_tone(folder.tone.as_deref(), dark),
                    has_tone: folder.tone.is_some(),
                })
                .collect(),
        );
        self.crumbs.apply(
            snapshot
                .crumbs
                .iter()
                .map(|crumb| DriveCrumb {
                    id: crumb.id.as_str().into(),
                    name: crumb.name.as_str().into(),
                })
                .collect(),
        );
        self.trash.apply(
            snapshot
                .trash
                .iter()
                .map(|row| TrashRow {
                    id: row.id.as_str().into(),
                    title: if row.is_folder {
                        format!("{}  (folder)", row.title).into()
                    } else {
                        row.title.as_str().into()
                    },
                    detail: row.detail.as_str().into(),
                    is_container: row.is_folder,
                })
                .collect(),
        );
        let bridge = ui.global::<DriveBridge>();
        let at = cursor.and_then(|id| snapshot.rows.iter().position(|row| row.id == id));
        bridge.set_cursor_index(at.map_or(-1, |at| at as i32));
        if self.cursor.as_deref() != cursor {
            self.cursor = cursor.map(str::to_string);
            bridge.set_reveal_request(bridge.get_reveal_request().wrapping_add(1));
        }
        bridge.set_view_key(view_key.into());
        bridge.set_title(snapshot.title.as_str().into());
        bridge.set_root_file_count(snapshot.root_file_count);
        bridge.set_trash_count(trash_count);
        bridge.set_empty_text(snapshot.empty_text.as_str().into());
        bridge.set_empty_detail(snapshot.empty_detail.as_str().into());
        bridge.set_searching(snapshot.searching);
        bridge.set_selected_count(selection.picked.len() as i32);
    }

    /// Puts the thumbnails there now are on the rows, and takes off any let go of.
    pub fn show_thumbnails(&self, thumbnails: &HashMap<String, SharedPixelBuffer<Rgba8Pixel>>) {
        self.rows.amend(|row| {
            let thumbnail = thumbnails.get(row.id.as_str());
            if row.has_thumbnail != thumbnail.is_some() {
                row.has_thumbnail = thumbnail.is_some();
                row.thumbnail = thumbnail
                    .cloned()
                    .map(Image::from_rgba8)
                    .unwrap_or_default();
            }
        });
    }

    pub fn show_transfers(&mut self, rows: Vec<DriveTransfer>) {
        self.transfers.apply(rows);
    }

    /// The info pane's subject. `open_folder` is the one on screen, which has no Open button.
    pub fn show_info(
        &self,
        ui: &AppWindow,
        info: &Info,
        thumbnail: Option<&SharedPixelBuffer<Rgba8Pixel>>,
        open_folder: &str,
        dark: bool,
    ) {
        let several = info.id.is_empty() && !info.is_folder;
        let named = !info.id.is_empty();
        let bridge = ui.global::<DriveBridge>();
        bridge.set_info(DriveInfo {
            id: info.id.as_str().into(),
            title: info.title.as_str().into(),
            is_folder: info.is_folder,
            kind: info.kind.as_str().into(),
            tone: shown_tone(info.tone.as_deref(), dark),
            has_tone: info.tone.is_some(),
            thumbnail: thumbnail
                .cloned()
                .map(Image::from_rgba8)
                .unwrap_or_default(),
            has_thumbnail: thumbnail.is_some(),
            can_open: named && info.id != open_folder,
            can_download: named || several,
            several,
        });
        bridge.set_info_facts(ModelRc::new(VecModel::from(
            info.facts
                .iter()
                .map(|(label, value)| DriveFact {
                    label: (*label).into(),
                    value: value.as_str().into(),
                })
                .collect::<Vec<_>>(),
        )));
    }

    /// The sort menu, with the current order ticked, and the heading it marks.
    pub fn show_sorts(&self, ui: &AppWindow, current: &str) {
        let bridge = ui.global::<DriveBridge>();
        bridge.set_sort_items(ticked(
            SORTS.iter().map(|(key, label)| (label, *key == current)),
        ));
        let (column, down) = sorted_column(current);
        bridge.set_sort_column(column.into());
        bridge.set_sort_down(down);
    }

    /// The filter menus, with what is picked ticked and written on their buttons.
    pub fn show_filters(&self, ui: &AppWindow, filters: &Filters) {
        let bridge = ui.global::<DriveBridge>();
        let show = |filter: Filter| {
            let picked = filters.picked(filter);
            let labels = filter.labels();
            let value = if picked == 0 { "" } else { labels[picked] };
            let entries = labels.iter().enumerate();
            let items = ticked(entries.map(|(at, label)| (label, at == picked)));
            (items, SharedString::from(value))
        };
        let (items, value) = show(Filter::Kind);
        bridge.set_kind_items(items);
        bridge.set_kind_filter(value);
        let (items, value) = show(Filter::Date);
        bridge.set_date_items(items);
        bridge.set_date_filter(value);
        let (items, value) = show(Filter::Size);
        bridge.set_size_items(items);
        bridge.set_size_filter(value);
    }
}
