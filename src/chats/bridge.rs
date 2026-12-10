//! Puts the Messages screen's data on screen through keyed models, so one
//! change redraws one row.

use std::collections::{HashMap, HashSet};

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::model::{CollectionRow, ListRow, ThreadRow};
use crate::app::keyed_model::KeyedModel;
use crate::bookmarks::bridge::tone;
use crate::display::{avatar_colours, initials, Rgb};
use crate::media;
use crate::{
    AppWindow, AvatarData, ChatCollectionItem, ChatFile, ChatMessageRow, ChatRow, ChatsBridge,
    DriveTransfer, TrashRow,
};

pub struct ChatsView {
    rows: KeyedModel<ChatRow, SharedString>,
    messages: KeyedModel<ChatMessageRow, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
    transfers: KeyedModel<DriveTransfer, SharedString>,
    for_contact: KeyedModel<ChatRow, SharedString>,
    collections: KeyedModel<ChatCollectionItem, SharedString>,
    archived_collections: KeyedModel<ChatCollectionItem, SharedString>,
}

fn colour(rgb: Rgb) -> slint::Color {
    slint::Color::from_rgb_u8(rgb.0, rgb.1, rgb.2)
}

/// Initials on the conversation's chosen colour, or on one derived from the name.
pub fn avatar(name: &str, color: Option<&str>, dark: bool) -> AvatarData {
    let (background, foreground) = avatar_colours(name, dark);
    AvatarData {
        initials: initials(name).into(),
        background: match color {
            Some(hex) => tone(hex, dark),
            None => colour(background),
        },
        foreground: match color {
            Some(_) if dark => slint::Color::from_rgb_u8(0x16, 0x16, 0x16),
            Some(_) => slint::Color::from_rgb_u8(0xff, 0xff, 0xff),
            None => colour(foreground),
        },
        ..Default::default()
    }
}

fn list_rows(
    rows: &[ListRow],
    open: Option<&str>,
    picked: &HashSet<String>,
    dark: bool,
) -> Vec<ChatRow> {
    rows.iter()
        .map(|row| {
            let face = avatar(&row.title, row.color.as_deref(), dark);
            ChatRow {
                id: row.id.as_str().into(),
                title: row.title.as_str().into(),
                preview: row.preview.as_str().into(),
                when: row.when.as_str().into(),
                platform: row.platform.as_str().into(),
                initials: face.initials,
                background: face.background,
                foreground: face.foreground,
                selected: open == Some(row.id.as_str()),
                picked: picked.contains(&row.id),
            }
        })
        .collect()
}

fn collection_items(rows: &[CollectionRow], dark: bool) -> Vec<ChatCollectionItem> {
    rows.iter()
        .map(|row| ChatCollectionItem {
            id: row.id.as_str().into(),
            name: row.name.as_str().into(),
            depth: row.depth,
            count: row.count as i32,
            tone: row
                .color
                .as_deref()
                .map(|hex| tone(hex, dark))
                .unwrap_or_default(),
            has_tone: row.color.is_some(),
            has_children: row.has_children,
            expanded: row.expanded,
        })
        .collect()
}

impl ChatsView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            messages: KeyedModel::new(|row| row.key.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
            transfers: KeyedModel::new(|transfer| transfer.id.clone()),
            for_contact: KeyedModel::new(|row| row.id.clone()),
            collections: KeyedModel::new(|row| row.id.clone()),
            archived_collections: KeyedModel::new(|row| row.id.clone()),
        };
        let bridge = ui.global::<ChatsBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_messages(view.messages.model());
        bridge.set_trash(view.trash.model());
        bridge.set_transfers(view.transfers.model());
        bridge.set_for_contact(view.for_contact.model());
        bridge.set_collections(view.collections.model());
        bridge.set_archived_collections(view.archived_collections.model());
        view
    }

    pub fn show_list(
        &mut self,
        rows: &[ListRow],
        open: Option<&str>,
        picked: &HashSet<String>,
        dark: bool,
    ) {
        self.rows.apply(list_rows(rows, open, picked, dark));
    }

    /// Moves the ticks, leaving everything else as it is.
    pub fn show_picked(&self, picked: &HashSet<String>) {
        self.rows
            .amend(|row| row.picked = picked.contains(row.id.as_str()));
    }

    pub fn show_for_contact(&mut self, rows: &[ListRow], dark: bool) {
        self.for_contact
            .apply(list_rows(rows, None, &HashSet::new(), dark));
    }

    pub fn show_collections(
        &mut self,
        rows: &[CollectionRow],
        archived: &[CollectionRow],
        dark: bool,
    ) {
        self.collections.apply(collection_items(rows, dark));
        self.archived_collections
            .apply(collection_items(archived, dark));
    }

    pub fn show_thread(
        &mut self,
        rows: &[ThreadRow],
        thumbnails: &HashMap<String, SharedPixelBuffer<Rgba8Pixel>>,
        dark: bool,
    ) {
        self.messages.apply(
            rows.iter()
                .map(|row| ChatMessageRow {
                    key: row.seq.to_string().into(),
                    day: row.day.as_str().into(),
                    system: row.system,
                    own: row.own,
                    sender: row.sender.as_str().into(),
                    // The text colour of the sender's initials, which reads on a bubble.
                    sender_tone: colour(avatar_colours(&row.hue_of, dark).1),
                    text: row.text.as_str().into(),
                    time: row.time.as_str().into(),
                    files: ModelRc::new(VecModel::from(
                        row.files
                            .iter()
                            .map(|file| {
                                let thumbnail = thumbnails.get(&file.id);
                                ChatFile {
                                    id: file.id.as_str().into(),
                                    name: file.name.as_str().into(),
                                    image: file.image,
                                    media: media::screen_name(media::kind_of(&file.name)).into(),
                                    has_thumbnail: thumbnail.is_some(),
                                    thumbnail: thumbnail
                                        .cloned()
                                        .map(Image::from_rgba8)
                                        .unwrap_or_default(),
                                }
                            })
                            .collect::<Vec<_>>(),
                    )),
                    link: row.link.as_str().into(),
                    highlighted: row.highlighted,
                })
                .collect(),
        );
    }

    pub fn show_trash(&mut self, rows: Vec<TrashRow>) {
        self.trash.apply(rows);
    }

    pub fn show_transfers(&mut self, rows: Vec<DriveTransfer>) {
        self.transfers.apply(rows);
    }
}
