//! Puts a [`Snapshot`] on the screen: the Slint row structs, the photo decoding
//! and the keyed models that redraw only the rows that changed.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use base64::Engine;
use slint::{
    Color, ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use sealbook_core::CoreContact;

use super::model::{
    self, AvatarData as Avatar, BookRow, ChannelData, ContactRowData, DetailData, LinkedData,
    Snapshot,
};
use crate::app::keyed_model::KeyedModel;
use crate::display::{avatar_colours, tone_on_surface, Rgb};
use crate::{
    AddressBookItem, AppWindow, AvatarData, ChannelRow, ContactDetail, ContactRow, ContactsBridge,
    LinkedPerson,
};

/// `#rrggbb`, which is how a tone is stored. Anything else is a neutral grey, so
/// a malformed colour from another client cannot break a row.
fn tone(hex: &str, dark: bool) -> Color {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    match u32::from_str_radix(digits, 16) {
        Ok(value) if digits.len() == 6 => {
            let Rgb(r, g, b) = tone_on_surface(Rgb::from_hex(value), dark);
            Color::from_rgb_u8(r, g, b)
        }
        _ => Color::from_rgb_u8(0x88, 0x88, 0x88),
    }
}

/// Decodes a stored photo: a `data:` URI holding an SVG or a raster image.
pub fn decode_photo(uri: &str) -> Option<Image> {
    let rest = uri.strip_prefix("data:")?;
    let (header, data) = rest.split_once(',')?;
    let bytes = if header.ends_with(";base64") {
        base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .ok()?
    } else {
        data.as_bytes().to_vec()
    };
    if header.starts_with("image/svg") {
        return Image::load_from_svg_data(&bytes).ok();
    }
    let pixels = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
    );
    Some(Image::from_rgba8(buffer))
}

/// Decoded photos by what they were decoded from, kept only while a row or the
/// open card still shows them.
#[derive(Default)]
struct PhotoCache {
    images: HashMap<u64, Option<Image>>,
    used: Vec<u64>,
}

impl PhotoCache {
    fn get(&mut self, uri: &str) -> Option<Image> {
        let mut hasher = DefaultHasher::new();
        uri.hash(&mut hasher);
        let key = hasher.finish();
        self.used.push(key);
        self.images
            .entry(key)
            .or_insert_with(|| {
                let image = decode_photo(uri);
                if image.is_none() {
                    eprintln!("a contact photo could not be read");
                }
                image
            })
            .clone()
    }

    fn sweep(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.images.retain(|key, _| used.contains(key));
    }
}

fn avatar(photos: &mut PhotoCache, data: &Avatar, dark: bool) -> AvatarData {
    let (background, foreground) = avatar_colours(&data.name, dark);
    let photo = data.photo.as_deref().and_then(|uri| photos.get(uri));
    AvatarData {
        initials: data.initials.as_str().into(),
        background: Color::from_rgb_u8(background.0, background.1, background.2),
        foreground: Color::from_rgb_u8(foreground.0, foreground.1, foreground.2),
        has_photo: photo.is_some(),
        photo: photo.unwrap_or_default(),
    }
}

fn book(row: &BookRow, dark: bool) -> AddressBookItem {
    AddressBookItem {
        id: row.id.as_str().into(),
        name: row.name.as_str().into(),
        tone: tone(&row.tone, dark),
        selected: row.selected,
    }
}

fn contact_row(photos: &mut PhotoCache, row: &ContactRowData, dark: bool) -> ContactRow {
    ContactRow {
        id: row.id.as_str().into(),
        name: row.name.as_str().into(),
        subtitle: row.subtitle.as_str().into(),
        avatar: avatar(photos, &row.avatar, dark),
        selected: row.selected,
        checked: row.checked,
    }
}

fn people(photos: &mut PhotoCache, list: &[LinkedData], dark: bool) -> ModelRc<LinkedPerson> {
    let people: Vec<LinkedPerson> = list
        .iter()
        .map(|person| LinkedPerson {
            id: person.contact_id.as_deref().unwrap_or_default().into(),
            name: person.name.as_str().into(),
            avatar: avatar(photos, &person.avatar, dark),
        })
        .collect();
    ModelRc::new(VecModel::from(people))
}

fn channels(list: &[ChannelData]) -> ModelRc<ChannelRow> {
    let rows: Vec<ChannelRow> = list
        .iter()
        .map(|channel| ChannelRow {
            icon: channel.icon.into(),
            value: channel.value.as_str().into(),
            label: channel.label.as_str().into(),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

fn detail(photos: &mut PhotoCache, data: &DetailData, dark: bool) -> ContactDetail {
    ContactDetail {
        id: data.id.as_str().into(),
        name: data.name.as_str().into(),
        avatar: avatar(photos, &data.avatar, dark),
        book_name: data.book_name.as_str().into(),
        book_tone: tone(&data.book_tone, dark),
        channels: channels(&data.channels),
        has_work: data.organisation.is_some() || data.job_title.is_some(),
        organisation: data.organisation.as_deref().unwrap_or_default().into(),
        job_title: data.job_title.as_deref().unwrap_or_default().into(),
        family: people(photos, &data.family, dark),
        friends: people(photos, &data.friends, dark),
        colleagues: people(photos, &data.colleagues, dark),
        created: data.created.as_str().into(),
        modified: SharedString::from(data.modified.as_str()),
        archived: data.archived,
        trashed: data.trashed,
        is_book: data.is_book,
    }
}

pub struct ContactsView {
    books: KeyedModel<AddressBookItem, SharedString>,
    archived_books: KeyedModel<AddressBookItem, SharedString>,
    rows: KeyedModel<ContactRow, SharedString>,
    photos: PhotoCache,
}

impl ContactsView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            books: KeyedModel::new(|book| book.id.clone()),
            archived_books: KeyedModel::new(|book| book.id.clone()),
            rows: KeyedModel::new(|row| row.id.clone()),
            photos: PhotoCache::default(),
        };
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_books(view.books.model());
        bridge.set_archived_books(view.archived_books.model());
        bridge.set_contacts(view.rows.model());
        view
    }

    /// The link picker's list: not keyed, since it is rebuilt as the search changes.
    pub fn show_picker(&mut self, ui: &AppWindow, cards: &[&CoreContact], dark: bool) {
        let photos = &mut self.photos;
        let rows: Vec<ContactRow> = cards
            .iter()
            .map(|card| contact_row(photos, &model::row(card, false, false), dark))
            .collect();
        ui.global::<ContactsBridge>()
            .set_picker_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn show(&mut self, ui: &AppWindow, snapshot: &Snapshot, dark: bool) {
        let bridge = ui.global::<ContactsBridge>();
        self.books
            .apply(snapshot.books.iter().map(|row| book(row, dark)).collect());
        self.archived_books.apply(
            snapshot
                .archived_books
                .iter()
                .map(|row| book(row, dark))
                .collect(),
        );
        let photos = &mut self.photos;
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|row| contact_row(photos, row, dark))
                .collect(),
        );
        bridge.set_checked_count(snapshot.checked_count as i32);
        bridge.set_archived_contacts_count(snapshot.archived_count as i32);
        bridge.set_archived_contacts_active(snapshot.archived_active);
        bridge.set_trash_active(snapshot.trash_active);
        bridge.set_list_title(snapshot.title.as_str().into());
        bridge.set_empty_text(snapshot.empty_text.into());
        bridge.set_has_detail(snapshot.detail.is_some());
        // Cleared when nothing is selected, so the panel never holds the last card's text.
        bridge.set_detail(match &snapshot.detail {
            Some(data) => detail(photos, data, dark),
            None => ContactDetail::default(),
        });
        self.photos.sweep();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(mime: &str, bytes: &[u8]) -> String {
        format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    #[test]
    fn tones_parse_and_bad_ones_fall_back_to_grey() {
        assert_eq!(tone("#7aa2f7", true), Color::from_rgb_u8(0x7a, 0xa2, 0xf7));
        assert_eq!(tone("7aa2f7", true), Color::from_rgb_u8(0x7a, 0xa2, 0xf7));
        assert_eq!(tone("#fff", true), Color::from_rgb_u8(0x88, 0x88, 0x88));
        assert_eq!(tone("blue", true), Color::from_rgb_u8(0x88, 0x88, 0x88));
    }

    #[test]
    fn raster_and_svg_photos_decode() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let photo = decode_photo(&uri("image/png", png.get_ref())).unwrap();
        assert_eq!((photo.size().width, photo.size().height), (4, 2));

        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#123456"/></svg>"##;
        assert!(decode_photo(&uri("image/svg+xml", svg)).is_some());
    }

    #[test]
    fn unreadable_photos_are_none() {
        assert!(decode_photo("not a data uri").is_none());
        assert!(decode_photo("data:image/png;base64,@@@").is_none());
        assert!(decode_photo(&uri("image/png", b"not an image")).is_none());
    }
}
