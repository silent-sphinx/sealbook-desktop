//! Puts a Drive [`Snapshot`] on the screen through keyed models, so one change
//! redraws one row.

use std::collections::HashMap;

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::model::{Info, Snapshot, SORTS};
use crate::app::keyed_model::KeyedModel;
use crate::app::selection::Selection;
use crate::bookmarks::bridge::tone;
use crate::{
    AppWindow, DriveBridge, DriveCrumb, DriveFact, DriveFolderItem, DriveInfo, DriveRow,
    DriveTransfer, MenuItem, TrashRow,
};

/// A stored colour adjusted to stay readable on the current theme.
pub fn shown_tone(hex: Option<&str>, dark: bool) -> slint::Color {
    hex.map(|hex| tone(hex, dark)).unwrap_or_default()
}

/// What the screen draws a snapshot with, beyond the snapshot itself.
pub struct Shown<'a> {
    pub view_key: &'a str,
    pub thumbnails: &'a HashMap<String, SharedPixelBuffer<Rgba8Pixel>>,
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
}

fn menu(labels: impl IntoIterator<Item = (String, bool)>) -> ModelRc<MenuItem> {
    ModelRc::new(VecModel::from(
        labels
            .into_iter()
            .map(|(label, danger)| MenuItem {
                label: label.into(),
                danger,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ))
}

impl DriveView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            folders: KeyedModel::new(|folder| folder.id.clone()),
            crumbs: KeyedModel::new(|crumb| crumb.id.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
            transfers: KeyedModel::new(|transfer| transfer.id.clone()),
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
                })
                .collect(),
        );
        let bridge = ui.global::<DriveBridge>();
        bridge.set_view_key(view_key.into());
        bridge.set_title(snapshot.title.as_str().into());
        bridge.set_root_file_count(snapshot.root_file_count);
        bridge.set_trash_count(trash_count);
        bridge.set_empty_text(snapshot.empty_text.as_str().into());
        bridge.set_selected_count(selection.picked.len() as i32);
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

    /// The sort menu, with the current order ticked.
    pub fn show_sorts(&self, ui: &AppWindow, current: &str) {
        ui.global::<DriveBridge>()
            .set_sort_items(menu(SORTS.iter().map(|(key, label)| {
                let mark = if *key == current { "\u{2713} " } else { "    " };
                (format!("{mark}{label}"), false)
            })));
    }
}
