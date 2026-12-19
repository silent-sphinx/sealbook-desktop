//! Puts a [`Snapshot`] on the screen: the Slint row structs, the photo decoding
//! and the keyed models that redraw only the rows that changed.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use base64::Engine;
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString,
    VecModel,
};

use sealbook_core::CoreContact;

use super::duplicates::Side;
use super::links::{mailto_href, tel_href};
use super::model::{
    self, timeline, AvatarData as Avatar, BookRow, ChannelData, ContactRowData, DetailData,
    EventData, LinkedData, Snapshot,
};
use super::network::{self, Frame, Graph};
use crate::app::keyed_model::{sync_rows, KeyedModel};
use crate::app::menu;
use crate::display::{avatar_colours, tone_on_surface, Rgb};
use crate::images;
use crate::{
    AddressBookItem, AddressRow, AppWindow, AttachmentRow, AvatarData, ChannelRow, Choice,
    ContactDetail, ContactRow, ContactsBridge, CustomRow, DateRow, EventRow, LinkedPerson,
    MergeSide, NetworkLegend, NetworkNode, NetworkPath, PetRow, RelationshipRow, SocialRow,
    WorkRow,
};

/// `#rrggbb`, which is how a tone is stored. Anything else is a neutral grey, so
/// a malformed colour from another client cannot break a row.
fn tone(hex: &str, dark: bool) -> Color {
    match Rgb::parse_hex(hex) {
        Some(plain) => {
            let Rgb(r, g, b) = tone_on_surface(plain, dark);
            Color::from_rgb_u8(r, g, b)
        }
        None => Color::from_rgb_u8(0x88, 0x88, 0x88),
    }
}

fn link_colour(kind: network::LinkKind, opacity: f64) -> Color {
    let Rgb(r, g, b) = Rgb::from_hex(network::kind_colour(kind));
    Color::from_argb_u8((opacity.clamp(0.0, 1.0) * 255.0).round() as u8, r, g, b)
}

const PHOTO_EDGE: u32 = 512;

/// Decodes a stored photo: a `data:` URI holding a raster image. SVG is refused:
/// it can name local files, which the renderer would read.
pub fn decode_photo(uri: &str) -> Option<Image> {
    decode_photo_pixels(uri).map(Image::from_rgba8)
}

/// [`decode_photo`] as pixels, which unlike an [`Image`] can cross threads.
pub fn decode_photo_pixels(uri: &str) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let rest = uri.strip_prefix("data:")?;
    let (header, data) = rest.split_once(',')?;
    let bytes = if header.ends_with(";base64") {
        base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .ok()?
    } else {
        data.as_bytes().to_vec()
    };
    let mut picture = images::decode(&bytes, images::SMALL).ok()?;
    // The cache holds every card's photo, so none is kept larger than a preview.
    if picture.width().max(picture.height()) > PHOTO_EDGE {
        picture = picture.thumbnail(PHOTO_EDGE, PHOTO_EDGE);
    }
    Some(images::to_pixels(picture))
}

/// Decoded photos by what they were decoded from. A photo stays while any card
/// still holds it, not only while a row shows it, so narrowing the list with a
/// search and widening it again decodes nothing.
///
/// A photo not held yet is not decoded here: it reads as absent, so the card
/// shows its initials, and is queued for [`PhotoCache::take_wanted`] to be
/// decoded off the UI thread and handed back to [`PhotoCache::store`].
#[derive(Default)]
pub(crate) struct PhotoCache {
    /// Buckets by [`PhotoCache::key`]; a bucket holds every URI sharing that key.
    images: HashMap<u64, Vec<CachedPhoto>>,
    generation: u64,
    wanted: Vec<String>,
    /// Everything in `wanted` or out being decoded, so each is asked for once.
    requested: HashSet<String>,
}

struct CachedPhoto {
    uri: String,
    image: Option<Image>,
    generation: u64,
}

impl PhotoCache {
    /// A photo URI runs to tens of kilobytes and every row is looked up on every
    /// refresh, so the key samples its ends; a full comparison settles a match.
    fn key(uri: &str) -> u64 {
        const SAMPLE: usize = 256;
        let bytes = uri.as_bytes();
        let mut hasher = DefaultHasher::new();
        bytes.len().hash(&mut hasher);
        bytes[..bytes.len().min(SAMPLE)].hash(&mut hasher);
        bytes[bytes.len().saturating_sub(SAMPLE)..].hash(&mut hasher);
        hasher.finish()
    }

    pub(crate) fn get(&mut self, uri: &str) -> Option<Image> {
        let generation = self.generation;
        let held = self
            .images
            .get_mut(&Self::key(uri))
            .and_then(|bucket| bucket.iter_mut().find(|cached| cached.uri == uri));
        match held {
            Some(cached) => {
                cached.generation = generation;
                cached.image.clone()
            }
            None => {
                if self.requested.insert(uri.to_string()) {
                    self.wanted.push(uri.to_string());
                }
                None
            }
        }
    }

    /// The photos drawn since the last call that are not decoded yet.
    pub(crate) fn take_wanted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.wanted)
    }

    /// Holds a decoded photo, or the fact that it cannot be read, so it is not
    /// asked for again.
    pub(crate) fn store(&mut self, uri: String, pixels: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        self.requested.remove(&uri);
        if pixels.is_none() {
            eprintln!("a contact photo could not be read");
        }
        let generation = self.generation;
        self.images
            .entry(Self::key(&uri))
            .or_default()
            .push(CachedPhoto {
                uri,
                image: pixels.map(Image::from_rgba8),
                generation,
            });
    }

    /// Keeps a photo through the next sweep without decoding it if it is not
    /// already held: a card nobody has looked at yet costs nothing.
    pub(crate) fn keep(&mut self, uri: &str) {
        let generation = self.generation;
        if let Some(cached) = self
            .images
            .get_mut(&Self::key(uri))
            .and_then(|bucket| bucket.iter_mut().find(|cached| cached.uri == uri))
        {
            cached.generation = generation;
        }
    }

    /// Drops every photo not fetched or kept since the last sweep.
    pub(crate) fn sweep(&mut self) {
        let generation = self.generation;
        self.images.retain(|_, bucket| {
            bucket.retain(|cached| cached.generation == generation);
            !bucket.is_empty()
        });
        self.generation += 1;
    }
}

pub(crate) fn avatar(photos: &mut PhotoCache, data: &Avatar, dark: bool) -> AvatarData {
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
        nickname: row.nickname.as_str().into(),
        book_name: row.book_name.as_str().into(),
        book_tone: if row.book_tone.is_empty() {
            Color::default()
        } else {
            tone(&row.book_tone, dark)
        },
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
            relation: person.relation.as_str().into(),
            note: person.note.as_str().into(),
        })
        .collect();
    ModelRc::new(VecModel::from(people))
}

fn channels(list: &[ChannelData]) -> Vec<ChannelRow> {
    linked_channels(list, |_| None)
}

fn linked_channels(list: &[ChannelData], href: impl Fn(&str) -> Option<String>) -> Vec<ChannelRow> {
    list.iter()
        .map(|channel| ChannelRow {
            href: href(&channel.value).unwrap_or_default().into(),
            value: channel.value.as_str().into(),
            label: channel.label.as_str().into(),
            kind: channel.kind.as_str().into(),
            custom_label: channel.custom_label.as_str().into(),
        })
        .collect()
}

fn detail(photos: &mut PhotoCache, data: &DetailData, dark: bool) -> ContactDetail {
    ContactDetail {
        id: data.id.as_str().into(),
        name: data.name.as_str().into(),
        avatar: avatar(photos, &data.avatar, dark),
        book_name: data.book_name.as_str().into(),
        book_tone: tone(&data.book_tone, dark),
        full_name: data.full_name.as_str().into(),
        nickname: data.nickname.as_str().into(),
        pronouns: data.pronouns.as_str().into(),
        notes: data.notes.as_str().into(),
        how_we_met: data.how_we_met.as_str().into(),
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
    emails: Rc<VecModel<ChannelRow>>,
    phones: Rc<VecModel<ChannelRow>>,
    work: Rc<VecModel<WorkRow>>,
    addresses: Rc<VecModel<AddressRow>>,
    dates: Rc<VecModel<DateRow>>,
    socials: Rc<VecModel<SocialRow>>,
    interests: Rc<VecModel<ChannelRow>>,
    music: Rc<VecModel<ChannelRow>>,
    food: Rc<VecModel<ChannelRow>>,
    food_read: Rc<VecModel<ChannelRow>>,
    pets: Rc<VecModel<PetRow>>,
    relationships: Rc<VecModel<RelationshipRow>>,
    events: Rc<VecModel<EventRow>>,
    timeline: Rc<VecModel<EventRow>>,
    custom: Rc<VecModel<CustomRow>>,
    attachments: Rc<VecModel<AttachmentRow>>,
    network_nodes: Rc<VecModel<NetworkNode>>,
    network_paths: Rc<VecModel<NetworkPath>>,
    photos: PhotoCache,
}

impl ContactsView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            books: KeyedModel::new(|book| book.id.clone()),
            archived_books: KeyedModel::new(|book| book.id.clone()),
            rows: KeyedModel::new(|row| row.id.clone()),
            emails: Rc::default(),
            phones: Rc::default(),
            work: Rc::default(),
            addresses: Rc::default(),
            dates: Rc::default(),
            socials: Rc::default(),
            interests: Rc::default(),
            music: Rc::default(),
            food: Rc::default(),
            food_read: Rc::default(),
            pets: Rc::default(),
            relationships: Rc::default(),
            events: Rc::default(),
            timeline: Rc::default(),
            custom: Rc::default(),
            attachments: Rc::default(),
            network_nodes: Rc::default(),
            network_paths: Rc::default(),
            photos: PhotoCache::default(),
        };
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_books(view.books.model());
        bridge.set_archived_books(view.archived_books.model());
        bridge.set_contacts(view.rows.model());
        bridge.set_emails(ModelRc::from(view.emails.clone()));
        bridge.set_phones(ModelRc::from(view.phones.clone()));
        bridge.set_work(ModelRc::from(view.work.clone()));
        bridge.set_addresses(ModelRc::from(view.addresses.clone()));
        bridge.set_dates(ModelRc::from(view.dates.clone()));
        bridge.set_socials(ModelRc::from(view.socials.clone()));
        bridge.set_interests(ModelRc::from(view.interests.clone()));
        bridge.set_music(ModelRc::from(view.music.clone()));
        bridge.set_food(ModelRc::from(view.food.clone()));
        bridge.set_food_read(ModelRc::from(view.food_read.clone()));
        bridge.set_pets(ModelRc::from(view.pets.clone()));
        bridge.set_relationships(ModelRc::from(view.relationships.clone()));
        bridge.set_events(ModelRc::from(view.events.clone()));
        bridge.set_timeline(ModelRc::from(view.timeline.clone()));
        bridge.set_custom(ModelRc::from(view.custom.clone()));
        bridge.set_attachments(ModelRc::from(view.attachments.clone()));
        bridge.set_network_nodes(ModelRc::from(view.network_nodes.clone()));
        bridge.set_network_paths(ModelRc::from(view.network_paths.clone()));
        view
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

    /// The map's contacts, legend and notes, set when the graph changes.
    pub fn show_network_graph(&mut self, ui: &AppWindow, graph: &Graph, every: bool, dark: bool) {
        let photos = &mut self.photos;
        let rows: Vec<NetworkNode> = graph
            .nodes
            .iter()
            .map(|node| NetworkNode {
                id: node.id.as_str().into(),
                name: node.name.as_str().into(),
                avatar: avatar(photos, &node.avatar, dark),
                x: 0.0,
                y: 0.0,
                size: 0.0,
                dim: false,
                named: false,
                hovered: false,
            })
            .collect();
        self.network_nodes.set_vec(rows);
        let legend: Vec<NetworkLegend> = network::kinds_shown(graph)
            .into_iter()
            .map(|kind| {
                let mut sample = String::new();
                let (on, off) = match kind {
                    network::LinkKind::Family => (0.0, 0.0),
                    network::LinkKind::Friends => (3.0, 3.0),
                    network::LinkKind::Colleagues => (1.5, 2.5),
                };
                network::dashed((1.0, 2.0), (15.0, 2.0), on, off, &mut sample);
                NetworkLegend {
                    label: kind.label().into(),
                    color: link_colour(kind, 1.0),
                    sample: sample.into(),
                }
            })
            .collect();
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_network_legend(ModelRc::new(VecModel::from(legend)));
        bridge.set_network_every(every);
        bridge.set_network_empty(network::empty_text(every).into());
        bridge.set_network_note(network::cut_note(graph, every).into());
    }

    /// Fills in the photos decoded since the map's contacts were set.
    pub fn show_network_photos(&mut self, graph: &Graph, dark: bool) {
        for (index, node) in graph.nodes.iter().enumerate() {
            let Some(mut row) = self.network_nodes.row_data(index) else {
                continue;
            };
            let drawn = avatar(&mut self.photos, &node.avatar, dark);
            if row.avatar != drawn {
                row.avatar = drawn;
                self.network_nodes.set_row_data(index, row);
            }
        }
    }

    /// One frame of the map: where each contact is and the lines between them.
    pub fn show_network_frame(&self, frame: &Frame) {
        for (index, drawn) in frame.nodes.iter().enumerate() {
            let Some(mut row) = self.network_nodes.row_data(index) else {
                continue;
            };
            let (x, y, size) = (drawn.x as f32, drawn.y as f32, drawn.size as f32);
            let placed = (x, y, size, drawn.dim, drawn.named, drawn.hovered);
            if (row.x, row.y, row.size, row.dim, row.named, row.hovered) != placed {
                (row.x, row.y, row.size, row.dim, row.named, row.hovered) = placed;
                self.network_nodes.set_row_data(index, row);
            }
        }
        let paths: Vec<NetworkPath> = frame
            .paths
            .iter()
            .map(|path| NetworkPath {
                // An empty path is not valid, so a kind with no lines draws a dot nobody sees.
                commands: if path.commands.is_empty() {
                    "M -10 -10".into()
                } else {
                    path.commands.as_str().into()
                },
                color: link_colour(path.kind, path.opacity),
                width: path.width as f32,
            })
            .collect();
        sync_rows(&self.network_paths, paths);
    }

    /// The duplicate review's pair. Empty sides close nothing: the host does that.
    pub fn show_duplicates(&mut self, ui: &AppWindow, sides: &[Side], dark: bool) {
        let photos = &mut self.photos;
        let rows: Vec<MergeSide> = sides
            .iter()
            .map(|side| MergeSide {
                name: side.name.as_str().into(),
                detail: side.detail.as_str().into(),
                book_name: side.book_name.as_str().into(),
                avatar: avatar(photos, &side.avatar, dark),
                keep: side.keep,
            })
            .collect();
        ui.global::<ContactsBridge>()
            .set_duplicate_sides(ModelRc::new(VecModel::from(rows)));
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

    /// `cards` are every card the account holds, whose photos stay decoded
    /// whether or not the list shows them now.
    pub fn show<'a>(
        &mut self,
        ui: &AppWindow,
        snapshot: &Snapshot,
        dark: bool,
        cards: impl IntoIterator<Item = &'a CoreContact>,
    ) {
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
        bridge.set_book_choices(menu::plain(
            snapshot.books.iter().map(|row| row.name.as_str()),
        ));
        bridge.set_move_choices(ModelRc::new(VecModel::from(
            snapshot
                .books
                .iter()
                .map(|row| {
                    let item = book(row, dark);
                    Choice {
                        key: item.id,
                        label: item.name,
                        tone: item.tone,
                        has_tone: true,
                        ..Default::default()
                    }
                })
                .collect::<Vec<_>>(),
        )));
        bridge.set_book_choice_ids(ModelRc::new(VecModel::from(
            snapshot
                .books
                .iter()
                .map(|row| SharedString::from(row.id.as_str()))
                .collect::<Vec<_>>(),
        )));
        bridge.set_any_book_hidden(snapshot.books.iter().any(|book| !book.selected));
        bridge.set_checked_count(snapshot.checked_count as i32);
        bridge.set_archived_contacts_count(snapshot.archived_count as i32);
        bridge.set_archived_contacts_active(snapshot.archived_active);
        bridge.set_trash_active(snapshot.trash_active);
        bridge.set_list_title(snapshot.title.as_str().into());
        bridge.set_empty_title(snapshot.empty.title.as_str().into());
        bridge.set_empty_detail(snapshot.empty.detail.as_str().into());
        bridge.set_empty_action_label(snapshot.empty.action_label.as_str().into());
        bridge.set_empty_action(snapshot.empty.action.key().into());
        self.show_detail(ui, snapshot.detail.as_ref(), dark);
        for uri in cards.into_iter().filter_map(|card| card.avatar.as_deref()) {
            self.photos.keep(uri);
        }
        self.photos.sweep();
    }

    /// Puts one card in the detail pane, leaving the list as it is.
    pub fn show_detail(&mut self, ui: &AppWindow, data: Option<&DetailData>, dark: bool) {
        let bridge = ui.global::<ContactsBridge>();
        let photos = &mut self.photos;
        bridge.set_has_detail(data.is_some());
        // Cleared when nothing is selected, so the panel never holds the last card's text.
        bridge.set_detail(match data {
            Some(data) => detail(photos, data, dark),
            None => ContactDetail::default(),
        });
        let files: Vec<AttachmentRow> = data
            .map_or(&[][..], |d| &d.attachments)
            .iter()
            .map(|file| {
                let thumb = file.thumbnail.as_deref().and_then(|uri| photos.get(uri));
                AttachmentRow {
                    id: file.id.as_str().into(),
                    name: file.name.as_str().into(),
                    is_image: file.is_image,
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                }
            })
            .collect();
        sync_rows(&self.attachments, files);
        self.show_lists(data);
    }

    /// The open card's editable lists, set row by row so a field being typed in
    /// keeps its focus while the card's other fields change underneath it.
    fn show_lists(&self, detail: Option<&DetailData>) {
        sync_rows(
            &self.emails,
            linked_channels(detail.map_or(&[], |d| &d.emails), mailto_href),
        );
        sync_rows(
            &self.phones,
            linked_channels(detail.map_or(&[], |d| &d.phones), tel_href),
        );
        sync_rows(
            &self.work,
            detail
                .map_or(&[][..], |d| &d.work)
                .iter()
                .map(|work| WorkRow {
                    index: work.span.index as i32,
                    organisation: work.organisation.as_str().into(),
                    title: work.title.as_str().into(),
                    note: work.note.as_str().into(),
                    start: work.span.start.as_str().into(),
                    end: work.span.end.as_str().into(),
                    current: work.span.current,
                    period: work.span.period.as_str().into(),
                })
                .collect(),
        );
        sync_rows(
            &self.addresses,
            detail
                .map_or(&[][..], |d| &d.addresses)
                .iter()
                .map(|address| {
                    let mut shown = address
                        .lines
                        .iter()
                        .map(|line| line.trim())
                        .filter(|line| !line.is_empty());
                    let heading = shown.next().unwrap_or_default().into();
                    let rest = shown.collect::<Vec<_>>().join(", ").into();
                    let [street1, street2, locality, region, postcode, country] =
                        address.lines.clone().map(SharedString::from);
                    AddressRow {
                        index: address.span.index as i32,
                        start: address.span.start.as_str().into(),
                        end: address.span.end.as_str().into(),
                        current: address.span.current,
                        period: address.span.period.as_str().into(),
                        label: address.label.as_str().into(),
                        kind: address.kind.as_str().into(),
                        custom_label: address.custom_label.as_str().into(),
                        heading,
                        rest,
                        street1,
                        street2,
                        locality,
                        region,
                        postcode,
                        country,
                    }
                })
                .collect(),
        );
        sync_rows(
            &self.dates,
            detail
                .map_or(&[][..], |d| &d.dates)
                .iter()
                .map(|date| DateRow {
                    label: date.label.as_str().into(),
                    kind: date.kind.as_str().into(),
                    custom: date.custom,
                    value: date.value.as_str().into(),
                    shown: date.shown.as_str().into(),
                })
                .collect(),
        );
        sync_rows(
            &self.socials,
            detail
                .map_or(&[][..], |d| &d.socials)
                .iter()
                .map(|social| SocialRow {
                    platform: social.platform.as_str().into(),
                    handle: social.handle.as_str().into(),
                })
                .collect(),
        );
        sync_rows(
            &self.interests,
            channels(detail.map_or(&[], |d| &d.interests)),
        );
        sync_rows(&self.music, channels(detail.map_or(&[], |d| &d.music)));
        let food = channels(detail.map_or(&[], |d| &d.food));
        let (likes, dislikes): (Vec<_>, Vec<_>) =
            food.iter().cloned().partition(|row| row.kind != "dislike");
        sync_rows(&self.food_read, [likes, dislikes].concat());
        sync_rows(&self.food, food);
        sync_rows(
            &self.pets,
            detail
                .map_or(&[][..], |d| &d.pets)
                .iter()
                .map(|pet| PetRow {
                    name: pet.name.as_str().into(),
                    species: pet.species.as_str().into(),
                    note: pet.note.as_str().into(),
                })
                .collect(),
        );
        sync_rows(
            &self.relationships,
            detail
                .map_or(&[][..], |d| &d.relationships)
                .iter()
                .map(|item| RelationshipRow {
                    name: item.name.as_str().into(),
                    kind: item.kind.as_str().into(),
                    start: item.start.as_str().into(),
                    end: item.end.as_str().into(),
                    current: item.current,
                    period: item.period.as_str().into(),
                    note: item.note.as_str().into(),
                })
                .collect(),
        );
        let event_row = |event: &EventData| EventRow {
            title: event.title.as_str().into(),
            date: event.date.as_str().into(),
            description: event.description.as_str().into(),
        };
        let events = detail.map_or(&[][..], |d| &d.events);
        sync_rows(&self.events, events.iter().map(event_row).collect());
        sync_rows(
            &self.timeline,
            timeline(events).iter().map(event_row).collect(),
        );
        sync_rows(
            &self.custom,
            detail
                .map_or(&[][..], |d| &d.custom)
                .iter()
                .map(|item| CustomRow {
                    title: item.title.as_str().into(),
                    text: item.text.as_str().into(),
                })
                .collect(),
        );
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
    fn photos_stay_cached_only_while_a_card_holds_them() {
        let photo = |colour: [u8; 4]| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            // The decoder ignores what follows the image, so these are alike at
            // both ends and in length, and only a full comparison tells them apart.
            let padding = [0; 300];
            uri(
                "image/png",
                &[png.get_ref(), &padding[..], &colour, &padding].concat(),
            )
        };
        let (red, blue) = (photo([255, 0, 0, 255]), photo([0, 0, 255, 255]));
        assert_eq!(PhotoCache::key(&red), PhotoCache::key(&blue));

        let mut photos = PhotoCache::default();
        assert!(photos.get(&red).is_none());
        assert!(photos.get(&blue).is_none());
        assert!(photos.get(&red).is_none());
        let wanted = photos.take_wanted();
        assert_eq!(wanted, [red.clone(), blue.clone()]);
        assert!(photos.take_wanted().is_empty());
        for uri in wanted {
            let pixels = decode_photo_pixels(&uri);
            photos.store(uri, pixels);
        }
        assert!(photos.get(&red).is_some());
        assert!(photos.get(&blue).is_some());
        assert!(photos.take_wanted().is_empty());
        let held = |photos: &PhotoCache| photos.images.values().map(Vec::len).sum::<usize>();
        assert_eq!(held(&photos), 2);
        photos.sweep();

        // Not shown this time, but its card still exists.
        photos.keep(&red);
        photos.sweep();
        assert_eq!(held(&photos), 1);
        assert_eq!(photos.images[&PhotoCache::key(&red)][0].uri, red);

        photos.keep(&blue);
        photos.sweep();
        assert_eq!(held(&photos), 0);
    }

    #[test]
    fn the_map_takes_photos_decoded_after_it_was_drawn() {
        let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
        let mut view = ContactsView::new(&ui);
        let photo = uri("image/png", &crate::images::tests::png(4, 4));
        let graph = Graph {
            nodes: vec![network::Node {
                id: "ada".into(),
                name: "Ada".into(),
                avatar: Avatar {
                    initials: "A".into(),
                    name: "Ada".into(),
                    photo: Some(photo),
                },
                degree: 0,
            }],
            edges: Vec::new(),
            total: 1,
        };
        view.show_network_graph(&ui, &graph, true, true);
        let shown = |view: &ContactsView| view.network_nodes.row_data(0).unwrap().avatar;
        assert!(!shown(&view).has_photo);

        let wanted = view.take_wanted_photos();
        let decoded = wanted.iter().map(|uri| decode_photo_pixels(uri)).collect();
        view.store_photos(wanted, decoded);
        view.show_network_photos(&graph, true);

        assert!(shown(&view).has_photo);
    }

    #[test]
    fn raster_photos_decode() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let photo = decode_photo(&uri("image/png", png.get_ref())).unwrap();
        assert_eq!((photo.size().width, photo.size().height), (4, 2));
    }

    #[test]
    fn svg_photos_are_refused() {
        // An SVG can name a local file, which the renderer would then read.
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image href="/etc/hosts" width="8" height="8"/></svg>"#;
        assert!(decode_photo(&uri("image/svg+xml", svg)).is_none());
        assert!(decode_photo(&uri("image/png", svg)).is_none());
    }

    #[test]
    fn oversized_photos_are_refused() {
        let wide = crate::images::tests::png(8_193, 1);
        assert!(decode_photo(&uri("image/png", &wide)).is_none());
    }

    #[test]
    fn large_photos_are_kept_small() {
        let large = crate::images::tests::png(2_000, 1_000);
        let photo = decode_photo(&uri("image/png", &large)).unwrap();
        assert_eq!((photo.size().width, photo.size().height), (512, 256));
    }

    #[test]
    fn unreadable_photos_are_none() {
        assert!(decode_photo("not a data uri").is_none());
        assert!(decode_photo("data:image/png;base64,@@@").is_none());
        assert!(decode_photo(&uri("image/png", b"not an image")).is_none());
    }
}
