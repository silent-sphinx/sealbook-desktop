//! Puts a Drive [`Snapshot`] on the screen through keyed models, so one change
//! redraws one row.

use std::collections::HashMap;

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::model::{Snapshot, SORTS};
use crate::app::keyed_model::KeyedModel;
use crate::{
    AppWindow, DriveBridge, DriveCrumb, DriveFolderItem, DriveRow, DriveTransfer, MenuItem,
    TrashRow,
};

pub struct DriveView {
    rows: KeyedModel<DriveRow, SharedString>,
    folders: KeyedModel<DriveFolderItem, SharedString>,
    crumbs: KeyedModel<DriveCrumb, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
    transfers: KeyedModel<DriveTransfer, SharedString>,
}

pub fn menu(labels: impl IntoIterator<Item = (String, bool)>) -> ModelRc<MenuItem> {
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

    pub fn show(
        &mut self,
        ui: &AppWindow,
        view_key: &str,
        snapshot: &Snapshot,
        thumbnails: &HashMap<String, SharedPixelBuffer<Rgba8Pixel>>,
        trash_count: i32,
    ) {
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
                        picked: false,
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
    }

    pub fn show_transfers(&mut self, rows: Vec<DriveTransfer>) {
        self.transfers.apply(rows);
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
