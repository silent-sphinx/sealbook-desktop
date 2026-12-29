//! Puts the Messages screen's data on screen through keyed models, so one
//! change redraws one row.

use std::collections::{HashMap, HashSet};

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::model::{CollectionRow, Face, ListRow, ThreadRow};
use crate::app::keyed_model::KeyedModel;
use crate::bookmarks::bridge::tone;
use crate::contacts::bridge::PhotoCache;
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
    photos: PhotoCache,
    /// The photos the contact card's list shows, which is drawn apart from the
    /// rest and so kept through a sweep.
    contact_photos: Vec<String>,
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

/// Someone's photo once it is decoded, and their initials until then.
pub(crate) fn face_avatar(photos: &mut PhotoCache, face: &Face, dark: bool) -> AvatarData {
    let photo = face.photo.as_deref().and_then(|uri| photos.get(uri));
    AvatarData {
        has_photo: photo.is_some(),
        photo: photo.unwrap_or_default(),
        ..avatar(&face.name, None, dark)
    }
}

/// How many of `faces` to show, and the first two.
pub(crate) struct Faces {
    pub count: i32,
    pub first: AvatarData,
    pub second: AvatarData,
}

fn faces_of(photos: &mut PhotoCache, faces: &[Face], dark: bool) -> Faces {
    let mut avatar = |index: usize| {
        faces
            .get(index)
            .map(|face| face_avatar(photos, face, dark))
            .unwrap_or_default()
    };
    Faces {
        count: faces.len().min(2) as i32,
        first: avatar(0),
        second: avatar(1),
    }
}

fn list_rows(
    photos: &mut PhotoCache,
    rows: &[ListRow],
    open: Option<&str>,
    picked: &HashSet<String>,
    cursor: Option<&str>,
    dark: bool,
) -> Vec<ChatRow> {
    rows.iter()
        .map(|row| {
            let face = avatar(&row.title, row.color.as_deref(), dark);
            let shown = faces_of(photos, &row.faces, dark);
            ChatRow {
                face_count: shown.count,
                face: shown.first,
                second_face: shown.second,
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
                current: cursor == Some(row.id.as_str()),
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
            photos: PhotoCache::default(),
            contact_photos: Vec::new(),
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
        cursor: Option<&str>,
        dark: bool,
    ) {
        self.rows.apply(list_rows(
            &mut self.photos,
            rows,
            open,
            picked,
            cursor,
            dark,
        ));
    }

    /// The photos the last draw needed that are not decoded yet.
    pub fn take_wanted_photos(&mut self) -> Vec<String> {
        self.photos.take_wanted()
    }

    pub fn store_photos(
        &mut self,
        uris: Vec<String>,
        decoded: Vec<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    ) {
        let mut decoded = decoded.into_iter();
        for uri in uris {
            self.photos.store(uri, decoded.next().flatten());
        }
    }

    /// Drops the photos nothing has drawn since the last sweep.
    pub fn sweep_photos(&mut self) {
        for uri in &self.contact_photos {
            self.photos.keep(uri);
        }
        self.photos.sweep();
    }

    pub fn face_avatar(&mut self, face: &Face, dark: bool) -> AvatarData {
        face_avatar(&mut self.photos, face, dark)
    }

    pub(crate) fn faces(&mut self, faces: &[Face], dark: bool) -> Faces {
        faces_of(&mut self.photos, faces, dark)
    }

    /// Moves the ticks and the keyboard's row, leaving everything else as it is.
    pub fn show_picked(&self, picked: &HashSet<String>, cursor: Option<&str>) {
        self.rows.amend(|row| {
            row.picked = picked.contains(row.id.as_str());
            row.current = cursor == Some(row.id.as_str());
        });
    }

    /// The same for the messages of the open thread.
    pub fn show_picked_messages(&self, picked: &HashSet<String>) {
        self.messages
            .amend(|row| row.picked = picked.contains(row.key.as_str()));
    }

    pub fn show_for_contact(&mut self, rows: &[ListRow], dark: bool) {
        self.contact_photos = rows
            .iter()
            .flat_map(|row| &row.faces)
            .filter_map(|face| face.photo.clone())
            .collect();
        self.for_contact.apply(list_rows(
            &mut self.photos,
            rows,
            None,
            &HashSet::new(),
            None,
            dark,
        ));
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
        picked: &HashSet<String>,
        dark: bool,
    ) {
        let photos = &mut self.photos;
        self.messages.apply(
            rows.iter()
                .map(|row| ChatMessageRow {
                    has_face: row.face.is_some(),
                    face: row
                        .face
                        .as_ref()
                        .map(|face| face_avatar(photos, face, dark))
                        .unwrap_or_default(),
                    picked: picked.contains(&row.seq.to_string()),
                    key: row.seq.to_string().into(),
                    day: row.day.as_str().into(),
                    system: row.system,
                    own: row.own,
                    sender: row.sender.as_str().into(),
                    // The text colour of the sender's initials, which reads on a bubble.
                    sender_tone: colour(avatar_colours(&row.hue_of, dark).1),
                    is_reply: row.quote.is_some(),
                    quote_name: row
                        .quote
                        .as_ref()
                        .map(|quote| quote.name.as_str().into())
                        .unwrap_or_default(),
                    quote: row
                        .quote
                        .as_ref()
                        .map(|quote| quote.text.as_str().into())
                        .unwrap_or_default(),
                    can_open_quote: row.quote.as_ref().is_some_and(|quote| quote.reachable),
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

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    fn row(faces: Vec<Face>) -> ListRow {
        ListRow {
            id: "a".into(),
            title: "Walk".into(),
            preview: String::new(),
            when: String::new(),
            color: None,
            platform: String::new(),
            faces,
        }
    }

    #[test]
    fn a_row_shows_a_photo_after_it_is_decoded_and_redraws_alike() {
        let uri = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(crate::images::tests::png(4, 4))
        );
        let rows = [row(vec![
            Face {
                name: "Ada".into(),
                photo: Some(uri),
            },
            Face {
                name: "Bo".into(),
                photo: None,
            },
        ])];
        let mut photos = PhotoCache::default();
        let draw = |photos: &mut PhotoCache| {
            list_rows(photos, &rows, None, &HashSet::new(), None, false).remove(0)
        };

        let first = draw(&mut photos);
        assert_eq!(first.face_count, 2);
        assert!(!first.face.has_photo);
        assert_eq!(first.second_face.initials, "B");
        let wanted = photos.take_wanted();
        assert_eq!(wanted.len(), 1);
        let decoded = crate::contacts::bridge::decode_photo_pixels(&wanted[0]);
        photos.store(wanted[0].clone(), decoded);

        let shown = draw(&mut photos);
        assert!(shown.face.has_photo);
        // Drawn again unchanged, the row reads as the same, so it is not redrawn.
        assert_eq!(draw(&mut photos), shown);
    }

    #[test]
    fn a_row_with_nobody_pictured_keeps_its_initials() {
        let shown = list_rows(
            &mut PhotoCache::default(),
            &[row(Vec::new())],
            None,
            &HashSet::new(),
            None,
            false,
        );
        assert_eq!(shown[0].face_count, 0);
        assert_eq!(shown[0].initials, "W");
    }
}
