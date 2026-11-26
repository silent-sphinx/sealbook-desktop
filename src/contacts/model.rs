//! What the Contacts screen shows, as plain data: the sidebar, the list and the
//! open card, worked out from the vault's contacts and address books and the
//! person's choices (which book, which card, what they searched for).
//!
//! Nothing here touches Slint, so every rule is tested without a window.

use std::collections::{HashMap, HashSet};

use sealbook_core::{
    address_book_tone, ContactIndex, CoreAddressBook, CoreBookName, CoreChannelKind, CoreContact,
    CoreContactChannel, CoreContactDateKind, CoreContactProfile, CoreContactSource,
    CoreFoodPolarity, DEFAULT_ADDRESS_BOOK_NAME,
};

use crate::display::{
    date_order, format_date_range, format_partial_date, format_timestamp, initials, subtitle,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// Every card in the address books that are switched on.
    Contacts,
    ArchivedContacts,
    Trash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewState {
    pub view: View,
    pub selected: Option<String>,
    pub search: String,
    /// The cards ticked for a bulk change, in the order they were ticked.
    pub checked: Vec<String>,
    /// The last card ticked, where a shift-click range starts.
    pub anchor: Option<String>,
    /// Archived books switched on, kept on this device only: an archived book is off until asked for.
    pub shown_archived: HashSet<String>,
    /// The account's detailed contacts mode: the profile, people and history on
    /// workplaces and addresses. Basic mode keeps that data but does not show it.
    pub detailed: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            view: View::Contacts,
            selected: None,
            search: String::new(),
            checked: Vec::new(),
            anchor: None,
            shown_archived: HashSet::new(),
            detailed: false,
        }
    }
}

impl ViewState {
    pub fn select_view(&mut self, view: View) {
        if self.view != view {
            self.view = view;
            self.selected = None;
            self.clear_checked();
        }
    }

    pub fn clear_checked(&mut self) {
        self.checked.clear();
        self.anchor = None;
    }

    /// Ticks or unticks one card.
    pub fn toggle_checked(&mut self, id: &str) {
        match self.checked.iter().position(|checked| checked == id) {
            Some(at) => {
                self.checked.remove(at);
            }
            None => self.checked.push(id.to_string()),
        }
        self.anchor = Some(id.to_string());
    }

    /// Ticks every card between the anchor and `id` in the list's order, or just
    /// `id` when there is no anchor in the list.
    pub fn check_range(&mut self, id: &str, order: &[String]) {
        let to = order.iter().position(|shown| shown == id);
        let from = self
            .anchor
            .as_deref()
            .and_then(|anchor| order.iter().position(|shown| shown == anchor));
        let (Some(to), Some(from)) = (to, from) else {
            self.toggle_checked(id);
            return;
        };
        for shown in &order[from.min(to)..=from.max(to)] {
            if !self.checked.contains(shown) {
                self.checked.push(shown.clone());
            }
        }
        self.anchor = Some(id.to_string());
    }

    /// Ticks every listed card, or clears the ticks when every one already is.
    pub fn check_all(&mut self, order: &[String]) {
        if !order.is_empty() && order.iter().all(|id| self.checked.contains(id)) {
            self.clear_checked();
        } else {
            self.checked = order.to_vec();
        }
    }

    /// Forgets ticked cards that are no longer listed, such as one trashed on
    /// another device.
    pub fn keep_listed(&mut self, order: &[String]) {
        self.checked.retain(|id| order.contains(id));
        if self
            .anchor
            .as_ref()
            .is_some_and(|anchor| !order.contains(anchor))
        {
            self.anchor = None;
        }
    }
}

/// An initials avatar or a photo. The colours depend on the light or dark theme,
/// so the bridge turns `hue` into them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvatarData {
    pub initials: String,
    pub name: String,
    /// A data URI, as stored.
    pub photo: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookRow {
    pub id: String,
    pub name: String,
    /// A `#rrggbb` string: the stored colour, or the one every client derives from the id.
    pub tone: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactRowData {
    pub id: String,
    pub name: String,
    pub nickname: String,
    /// The card's address book, when the list holds more than one; empty otherwise.
    pub book_name: String,
    pub book_tone: String,
    pub subtitle: String,
    pub avatar: AvatarData,
    pub selected: bool,
    pub checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelData {
    pub value: String,
    pub label: String,
    /// The kind as the form's dropdown names it (`home`, `like`), empty for none.
    pub kind: String,
    /// A custom kind's own label as typed, which `label` replaces with "Other" when blank.
    pub custom_label: String,
}

/// When a workplace, address or relationship ran. `index` is the entry's place
/// on the card, which the shown order need not keep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub index: usize,
    pub start: String,
    pub end: String,
    pub current: bool,
    /// The range as read: "March 2019 - Present", or "Current" with no start.
    pub period: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkData {
    pub organisation: String,
    pub title: String,
    pub note: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressData {
    pub label: String,
    pub kind: String,
    pub custom_label: String,
    /// Street, street 2, town or city, region, postcode, country, always six.
    pub lines: [String; 6],
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateData {
    pub label: String,
    /// `birthday`, `anniversary` or `custom`.
    pub kind: String,
    /// Only a custom date's label is typed; the stock ones are a kind to cycle.
    pub custom: bool,
    pub value: String,
    /// The date in words, for reading.
    pub shown: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PetData {
    pub name: String,
    pub species: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationshipData {
    pub name: String,
    pub kind: String,
    pub start: String,
    pub end: String,
    pub current: bool,
    pub period: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventData {
    pub title: String,
    pub date: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomData {
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocialData {
    pub platform: String,
    pub handle: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentData {
    pub id: String,
    pub name: String,
    pub is_image: bool,
    /// The preview stored on the card, as a data URI.
    pub thumbnail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedData {
    /// The card it points to. An entry that names someone with no card has none.
    pub contact_id: Option<String>,
    pub name: String,
    pub avatar: AvatarData,
    /// How they are related, such as "Sister"; only family shows it.
    pub relation: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailData {
    pub id: String,
    pub name: String,
    pub avatar: AvatarData,
    pub book_name: String,
    pub book_id: String,
    pub book_tone: String,
    pub archived: bool,
    pub trashed: bool,
    /// A trashed address book shown in the contacts' place; only the header applies.
    pub is_book: bool,
    /// The name as stored, which is what the header edits; `name` is what a list shows.
    pub full_name: String,
    pub nickname: String,
    pub pronouns: String,
    pub notes: String,
    pub emails: Vec<ChannelData>,
    pub phones: Vec<ChannelData>,
    pub work: Vec<WorkData>,
    pub addresses: Vec<AddressData>,
    pub dates: Vec<DateData>,
    pub socials: Vec<SocialData>,
    pub how_we_met: String,
    /// Interests and music carry no label; food's is "Like" or "Dislike".
    pub interests: Vec<ChannelData>,
    pub music: Vec<ChannelData>,
    pub food: Vec<ChannelData>,
    pub pets: Vec<PetData>,
    pub relationships: Vec<RelationshipData>,
    pub events: Vec<EventData>,
    pub custom: Vec<CustomData>,
    pub family: Vec<LinkedData>,
    pub friends: Vec<LinkedData>,
    pub colleagues: Vec<LinkedData>,
    pub attachments: Vec<AttachmentData>,
    pub created: String,
    pub modified: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub books: Vec<BookRow>,
    pub archived_books: Vec<BookRow>,
    pub archived_count: usize,
    pub archived_active: bool,
    pub trash_active: bool,
    pub title: String,
    pub empty: Empty,
    pub rows: Vec<ContactRowData>,
    pub checked_count: usize,
    pub detail: Option<DetailData>,
}

/// What an empty list offers to do about it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmptyAction {
    #[default]
    None,
    ClearSearch,
    LeaveArchive,
    NewContact,
    ShowAllBooks,
}

impl EmptyAction {
    pub fn key(self) -> &'static str {
        match self {
            EmptyAction::None => "",
            EmptyAction::ClearSearch => "clear-search",
            EmptyAction::LeaveArchive => "leave-archive",
            EmptyAction::NewContact => "new-contact",
            EmptyAction::ShowAllBooks => "show-all-books",
        }
    }

    pub fn parse(key: &str) -> Self {
        [
            EmptyAction::ClearSearch,
            EmptyAction::LeaveArchive,
            EmptyAction::NewContact,
            EmptyAction::ShowAllBooks,
        ]
        .into_iter()
        .find(|action| action.key() == key)
        .unwrap_or_default()
    }
}

/// What the list says when it has no rows, and the way out it offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Empty {
    pub title: String,
    pub detail: String,
    pub action_label: String,
    pub action: EmptyAction,
}

pub(crate) fn avatar(contact: &CoreContact) -> AvatarData {
    AvatarData {
        initials: initials(&contact.display_name),
        name: contact.display_name.clone(),
        photo: contact.avatar.clone(),
    }
}

fn plain_avatar(name: &str) -> AvatarData {
    AvatarData {
        initials: initials(name),
        name: name.to_string(),
        photo: None,
    }
}

fn plain_values(list: &[String]) -> Vec<ChannelData> {
    list.iter()
        .map(|value| ChannelData {
            value: value.clone(),
            label: String::new(),
            kind: String::new(),
            custom_label: String::new(),
        })
        .collect()
}

fn channel_data(list: &[CoreContactChannel]) -> Vec<ChannelData> {
    list.iter()
        .map(|channel| ChannelData {
            value: channel.value.clone(),
            label: channel_label(channel),
            kind: channel_kind_key(channel.kind).into(),
            custom_label: channel.label.clone().unwrap_or_default(),
        })
        .collect()
}

fn channel_kind_key(kind: CoreChannelKind) -> &'static str {
    match kind {
        CoreChannelKind::Work => "work",
        CoreChannelKind::Home => "home",
        CoreChannelKind::Mobile => "mobile",
        CoreChannelKind::Custom => "custom",
    }
}

fn channel_label(channel: &CoreContactChannel) -> String {
    match channel.kind {
        CoreChannelKind::Work => "Work".into(),
        CoreChannelKind::Home => "Home".into(),
        CoreChannelKind::Mobile => "Mobile".into(),
        CoreChannelKind::Custom => channel.label.clone().unwrap_or_else(|| "Other".into()),
    }
}

/// "Modified" shows only once a card has changed, as on the web.
fn timestamp(stamp: Option<&str>) -> String {
    stamp
        .and_then(|text| text.parse::<jiff::Timestamp>().ok())
        .map(|time| format_timestamp(time.as_second()))
        .unwrap_or_default()
}

/// The books whose cards the contact list leaves out: a live book switched off
/// (the flag is stored on the book, so every device agrees) and an archived book
/// not asked for on this device. A card whose book is gone is never hidden.
pub fn hidden_books(books: &[&CoreAddressBook], state: &ViewState) -> HashSet<String> {
    books
        .iter()
        .filter(|book| book.trashed_at.is_none())
        .filter(|book| {
            if book.archived {
                !state.shown_archived.contains(&book.id)
            } else {
                book.hide_from_all
            }
        })
        .map(|book| book.id.clone())
        .collect()
}

/// The one book showing when exactly one is, which then names the list and is
/// where a new card goes.
pub fn sole_shown_book(books: &[&CoreAddressBook], state: &ViewState) -> Option<String> {
    let hidden = hidden_books(books, state);
    let mut shown = books
        .iter()
        .filter(|book| book.trashed_at.is_none() && !hidden.contains(&book.id));
    match (shown.next(), shown.next()) {
        (Some(book), None) => Some(book.id.clone()),
        _ => None,
    }
}

fn book_rows(books: &[&CoreAddressBook], state: &ViewState) -> (Vec<BookRow>, Vec<BookRow>) {
    let hidden = hidden_books(books, state);
    let mut active = Vec::new();
    let mut archived = Vec::new();
    for book in books.iter().filter(|book| book.trashed_at.is_none()) {
        let row = BookRow {
            id: book.id.clone(),
            name: book.name.clone(),
            tone: address_book_tone(&book.id, book.color.as_deref()),
            selected: !hidden.contains(&book.id),
        };
        if book.archived {
            archived.push(row);
        } else {
            active.push(row);
        }
    }
    (active, archived)
}

/// Cards filed in a trashed book went into the trash with it: they show nowhere
/// until the book is restored, and the trash lists the book, not them.
fn outside_trashed_books<'a>(
    contacts: &[&'a CoreContact],
    books: &[&CoreAddressBook],
) -> Vec<&'a CoreContact> {
    let trashed: HashSet<&str> = books
        .iter()
        .filter(|book| book.trashed_at.is_some())
        .map(|book| book.id.as_str())
        .collect();
    contacts
        .iter()
        .copied()
        .filter(|contact| !trashed.contains(contact.address_book_id.as_str()))
        .collect()
}

/// The trashed books the trash lists, with how many cards went in with each,
/// matching the search on the book's name.
fn trashed_books<'a>(
    books: &[&'a CoreAddressBook],
    contacts: &[&CoreContact],
    search: &str,
) -> Vec<(&'a CoreAddressBook, usize)> {
    let wanted = search.trim().to_lowercase();
    let mut found: Vec<(&CoreAddressBook, usize)> = books
        .iter()
        .copied()
        .filter(|book| book.trashed_at.is_some())
        .filter(|book| wanted.is_empty() || book.name.to_lowercase().contains(&wanted))
        .map(|book| {
            let inside = contacts
                .iter()
                .filter(|contact| contact.address_book_id == book.id)
                .count();
            (book, inside)
        })
        .collect();
    found.sort_by_cached_key(|(book, _)| (book.name.to_lowercase(), book.id.clone()));
    found
}

fn book_row(book: &CoreAddressBook, inside: usize, selected: bool) -> ContactRowData {
    ContactRowData {
        id: book.id.clone(),
        name: book.name.clone(),
        nickname: String::new(),
        book_name: String::new(),
        book_tone: String::new(),
        subtitle: contained_text(inside),
        avatar: plain_avatar(&book.name),
        selected,
        checked: false,
    }
}

fn contained_text(inside: usize) -> String {
    match inside {
        0 => "Address book, empty".into(),
        1 => "Address book, 1 contact".into(),
        n => format!("Address book, {n} contacts"),
    }
}

fn book_detail(book: &CoreAddressBook, inside: usize) -> DetailData {
    DetailData {
        id: book.id.clone(),
        name: book.name.clone(),
        avatar: plain_avatar(&book.name),
        book_name: contained_text(inside),
        book_id: book.id.clone(),
        book_tone: address_book_tone(&book.id, book.color.as_deref()),
        archived: false,
        trashed: true,
        is_book: true,
        full_name: book.name.clone(),
        nickname: String::new(),
        pronouns: String::new(),
        notes: String::new(),
        emails: Vec::new(),
        phones: Vec::new(),
        work: Vec::new(),
        addresses: Vec::new(),
        dates: Vec::new(),
        socials: Vec::new(),
        how_we_met: String::new(),
        interests: Vec::new(),
        music: Vec::new(),
        food: Vec::new(),
        pets: Vec::new(),
        relationships: Vec::new(),
        events: Vec::new(),
        custom: Vec::new(),
        family: Vec::new(),
        friends: Vec::new(),
        colleagues: Vec::new(),
        attachments: Vec::new(),
        created: String::new(),
        modified: String::new(),
    }
}

fn is_trashed(contact: &CoreContact) -> bool {
    contact.trashed_at.is_some()
}

/// The list a card is shown in, for opening it from a link.
pub fn view_of(contact: &CoreContact) -> View {
    if is_trashed(contact) {
        View::Trash
    } else if contact.archived {
        View::ArchivedContacts
    } else {
        View::Contacts
    }
}

fn in_view(contact: &CoreContact, view: &View, hidden: &HashSet<String>) -> bool {
    match view {
        View::Contacts => {
            !hidden.contains(&contact.address_book_id) && !contact.archived && !is_trashed(contact)
        }
        View::ArchivedContacts => contact.archived && !is_trashed(contact),
        View::Trash => is_trashed(contact),
    }
}

fn linked(
    entries: &[sealbook_core::CoreProfilePerson],
    contacts: &[&CoreContact],
) -> Vec<LinkedData> {
    entries
        .iter()
        .map(|entry| {
            let card = entry
                .contact_id
                .as_deref()
                .and_then(|id| contacts.iter().find(|contact| contact.id == id));
            let relation = entry.relation.clone().unwrap_or_default();
            let note = entry.note.clone().unwrap_or_default();
            match card {
                Some(card) => LinkedData {
                    contact_id: Some(card.id.clone()),
                    name: card.display_name.clone(),
                    avatar: avatar(card),
                    relation,
                    note,
                },
                None => LinkedData {
                    contact_id: None,
                    name: entry.name.clone(),
                    avatar: plain_avatar(&entry.name),
                    relation,
                    note,
                },
            }
        })
        .collect()
}

/// Whether an entry is still going on: marked current, or given no end.
fn is_ongoing(current: bool, end: Option<&str>) -> bool {
    current || end.is_none_or(|end| end.trim().is_empty())
}

fn span(index: usize, start: Option<&str>, end: Option<&str>, current: bool) -> Span {
    let start = start.unwrap_or_default().to_string();
    let end = end.unwrap_or_default().to_string();
    let period = format_date_range(&start, if current { "" } else { &end });
    Span {
        index,
        period: if period.is_empty() && current {
            "Current".into()
        } else {
            period
        },
        start,
        end,
        current,
    }
}

/// The workplaces or addresses the pane shows. A finished one is history: kept
/// on the card, shown only in detailed mode. Reading puts the ongoing ones first
/// in card order, then the finished ones, the latest to end first; a form keeps
/// card order so a row does not jump while its dates are typed.
fn shown_spans<T>(
    entries: Vec<T>,
    span: impl Fn(&T) -> &Span,
    detailed: bool,
    reading: bool,
) -> Vec<T> {
    let (ongoing, mut finished): (Vec<T>, Vec<T>) = entries
        .into_iter()
        .partition(|entry| is_ongoing(span(entry).current, Some(&span(entry).end)));
    if !detailed {
        return ongoing;
    }
    if !reading {
        let mut all: Vec<T> = ongoing.into_iter().chain(finished).collect();
        all.sort_by_key(|entry| span(entry).index);
        return all;
    }
    // Latest end first; an end with no readable date goes last.
    finished.sort_by_key(|entry| {
        std::cmp::Reverse(date_order(&span(entry).end).map(|key| key + 1).unwrap_or(0))
    });
    ongoing.into_iter().chain(finished).collect()
}

/// The card as the detail pane shows it. `detailed` is the account's contacts
/// mode; `reading` is false while the pane is a form on a draft.
pub fn detail(
    contact: &CoreContact,
    contacts: &[&CoreContact],
    books: &[&CoreAddressBook],
    detailed: bool,
    reading: bool,
) -> DetailData {
    let book = books
        .iter()
        .find(|book| book.id == contact.address_book_id)
        .copied();
    let empty = CoreContactProfile::default();
    let profile = contact.profile.as_ref().unwrap_or(&empty);
    let created = timestamp(contact.created_at.as_deref());
    let updated = timestamp(contact.updated_at.as_deref());
    DetailData {
        id: contact.id.clone(),
        name: contact.display_name.clone(),
        avatar: avatar(contact),
        book_name: book.map_or_else(
            || DEFAULT_ADDRESS_BOOK_NAME.to_string(),
            |book| book.name.clone(),
        ),
        book_id: contact.address_book_id.clone(),
        book_tone: address_book_tone(
            &contact.address_book_id,
            book.and_then(|book| book.color.as_deref()),
        ),
        archived: contact.archived,
        trashed: is_trashed(contact),
        is_book: false,
        full_name: contact.name.clone(),
        nickname: contact.nickname.clone().unwrap_or_default(),
        pronouns: contact.pronouns.clone().unwrap_or_default(),
        notes: contact.notes.clone().unwrap_or_default(),
        emails: channel_data(&contact.emails),
        phones: channel_data(&contact.phones),
        work: shown_spans(
            contact
                .work
                .iter()
                .enumerate()
                .map(|(index, work)| WorkData {
                    organisation: work.organization.clone(),
                    title: work.title.clone().unwrap_or_default(),
                    note: work.note.clone().unwrap_or_default(),
                    span: span(
                        index,
                        work.start.as_deref(),
                        work.end.as_deref(),
                        work.current,
                    ),
                })
                .collect(),
            |work| &work.span,
            detailed,
            reading,
        ),
        addresses: shown_spans(
            contact
                .addresses
                .iter()
                .enumerate()
                .map(|(index, address)| AddressData {
                    label: match address.kind {
                        CoreChannelKind::Work => "Work".into(),
                        CoreChannelKind::Custom => {
                            address.label.clone().unwrap_or_else(|| "Other".into())
                        }
                        _ => "Home".into(),
                    },
                    kind: channel_kind_key(address.kind).into(),
                    custom_label: address.label.clone().unwrap_or_default(),
                    lines: [
                        &address.street1,
                        &address.street2,
                        &address.locality,
                        &address.region,
                        &address.postcode,
                        &address.country,
                    ]
                    .map(|line| line.clone().unwrap_or_default()),
                    span: span(
                        index,
                        address.start.as_deref(),
                        address.end.as_deref(),
                        address.current,
                    ),
                })
                .collect(),
            |address| &address.span,
            detailed,
            reading,
        ),
        dates: contact
            .dates
            .iter()
            .map(|date| DateData {
                label: match date.kind {
                    CoreContactDateKind::Birthday => "Birthday".into(),
                    CoreContactDateKind::Anniversary => "Anniversary".into(),
                    CoreContactDateKind::Custom => date.label.clone().unwrap_or_default(),
                },
                kind: match date.kind {
                    CoreContactDateKind::Birthday => "birthday",
                    CoreContactDateKind::Anniversary => "anniversary",
                    CoreContactDateKind::Custom => "custom",
                }
                .into(),
                custom: date.kind == CoreContactDateKind::Custom,
                value: date.date.clone(),
                shown: format_partial_date(&date.date),
            })
            .collect(),
        socials: contact
            .socials
            .iter()
            .map(|social| SocialData {
                platform: social.platform.clone(),
                handle: social.handle.clone(),
            })
            .collect(),
        how_we_met: profile.how_we_met.clone().unwrap_or_default(),
        interests: plain_values(&profile.interests),
        music: plain_values(&profile.music),
        food: profile
            .food
            .iter()
            .map(|food| ChannelData {
                value: food.value.clone(),
                label: match food.polarity {
                    CoreFoodPolarity::Like => "Like".into(),
                    CoreFoodPolarity::Dislike => "Dislike".into(),
                },
                kind: match food.polarity {
                    CoreFoodPolarity::Like => "like".into(),
                    CoreFoodPolarity::Dislike => "dislike".into(),
                },
                custom_label: String::new(),
            })
            .collect(),
        pets: profile
            .pets
            .iter()
            .map(|pet| PetData {
                name: pet.name.clone(),
                species: pet.species.clone().unwrap_or_default(),
                note: pet.note.clone().unwrap_or_default(),
            })
            .collect(),
        relationships: profile
            .relationships
            .iter()
            .map(|item| RelationshipData {
                name: item.name.clone(),
                kind: item.kind.clone(),
                start: item.start.clone().unwrap_or_default(),
                end: item.end.clone().unwrap_or_default(),
                current: item.current,
                period: span(0, item.start.as_deref(), item.end.as_deref(), item.current).period,
                note: item.note.clone().unwrap_or_default(),
            })
            .collect(),
        events: profile
            .timeline
            .iter()
            .map(|event| EventData {
                title: event.title.clone(),
                date: event.date.clone().unwrap_or_default(),
                description: event.description.clone().unwrap_or_default(),
            })
            .collect(),
        custom: profile
            .custom
            .iter()
            .map(|item| CustomData {
                title: item.title.clone(),
                text: item.text.clone(),
            })
            .collect(),
        family: linked(&profile.family, contacts),
        friends: linked(&profile.friends, contacts),
        colleagues: linked(&profile.colleagues, contacts),
        attachments: contact
            .attachments
            .iter()
            .map(|entry| AttachmentData {
                id: entry.id.clone(),
                name: entry.filename.clone(),
                is_image: entry.mime_type.starts_with("image/"),
                thumbnail: entry.thumbnail.clone(),
            })
            .collect(),
        modified: if updated == created {
            String::new()
        } else {
            updated
        },
        created,
    }
}

pub fn row(contact: &CoreContact, selected: bool, checked: bool) -> ContactRowData {
    let work = contact.work.first();
    ContactRowData {
        id: contact.id.clone(),
        name: contact.display_name.clone(),
        nickname: contact.nickname.clone().unwrap_or_default(),
        book_name: String::new(),
        book_tone: String::new(),
        subtitle: subtitle(
            contact.phones.iter().map(|channel| channel.value.as_str()),
            contact.emails.iter().map(|channel| channel.value.as_str()),
            work.map(|work| work.organization.as_str()),
        ),
        avatar: avatar(contact),
        selected,
        checked,
    }
}

/// The name and tone of the book a card is filed in.
fn book_badge(contact: &CoreContact, books: &[&CoreAddressBook]) -> (String, String) {
    let book = books.iter().find(|book| book.id == contact.address_book_id);
    (
        book.map_or_else(
            || DEFAULT_ADDRESS_BOOK_NAME.to_string(),
            |book| book.name.clone(),
        ),
        address_book_tone(
            &contact.address_book_id,
            book.and_then(|book| book.color.as_deref()),
        ),
    )
}

fn title(books: &[&CoreAddressBook], state: &ViewState) -> String {
    match state.view {
        View::Contacts => {
            let hidden = hidden_books(books, state);
            let live_off = books
                .iter()
                .any(|book| book.trashed_at.is_none() && !book.archived && book.hide_from_all);
            let shown: Vec<&&CoreAddressBook> = books
                .iter()
                .filter(|book| book.trashed_at.is_none() && !hidden.contains(&book.id))
                .collect();
            match shown.as_slice() {
                _ if !live_off && state.shown_archived.is_empty() => "All contacts".into(),
                [] => "No address books shown".into(),
                [only] => only.name.clone(),
                many => format!("{} address books", many.len()),
            }
        }
        View::ArchivedContacts => "Archived Contacts".into(),
        View::Trash => "Trash".into(),
    }
}

/// The empty list's message, as the web words it for each way a list can be empty.
fn empty(contacts: &[&CoreContact], books: &[&CoreAddressBook], state: &ViewState) -> Empty {
    let message = |title: String, detail: &str, label: &str, action| Empty {
        title,
        detail: detail.into(),
        action_label: label.into(),
        action,
    };
    let search = state.search.trim();
    if !search.is_empty() {
        return message(
            format!("No contacts matching \"{search}\""),
            "",
            "Clear search",
            EmptyAction::ClearSearch,
        );
    }
    match state.view {
        View::Trash => message("Trash is empty".into(), "", "", EmptyAction::None),
        View::ArchivedContacts => message(
            "The Archive is empty".into(),
            "Archiving a contact takes it out of its address book and puts it here, without deleting anything.",
            "Back to contacts",
            EmptyAction::LeaveArchive,
        ),
        View::Contacts if !contacts.iter().any(|card| !is_trashed(card) && !card.archived) => {
            message(
                "No contacts yet".into(),
                "Everything you add here is encrypted on this device before it reaches the server.",
                "Add your first contact",
                EmptyAction::NewContact,
            )
        }
        View::Contacts => {
            let sole = sole_shown_book(books, state)
                .and_then(|id| books.iter().find(|book| book.id == id).map(|book| book.name.clone()));
            message(
                match sole {
                    Some(name) => format!("{name} has no contacts yet."),
                    None => "No contacts in the address books you are showing.".into(),
                },
                "",
                "Show all address books",
                EmptyAction::ShowAllBooks,
            )
        }
    }
}

/// The cards the network map draws: every live one in a book that is showing.
/// The map leaves out archived cards itself.
pub fn network_cards<'a>(
    contacts: &[&'a CoreContact],
    books: &[&CoreAddressBook],
    state: &ViewState,
) -> Vec<&'a CoreContact> {
    let hidden = hidden_books(books, state);
    outside_trashed_books(contacts, books)
        .into_iter()
        .filter(|card| !is_trashed(card) && !hidden.contains(&card.address_book_id))
        .collect()
}

/// Ids in the order a list shows them: best search match first, else by name.
fn ordered_ids(contacts: &[&CoreContact], books: &[&CoreAddressBook], search: &str) -> Vec<String> {
    if search.trim().is_empty() {
        let mut ordered: Vec<&&CoreContact> = contacts.iter().collect();
        ordered.sort_by_cached_key(|contact| {
            (contact.display_name.to_lowercase(), contact.id.clone())
        });
        return ordered
            .into_iter()
            .map(|contact| contact.id.clone())
            .collect();
    }
    let sources: Vec<CoreContactSource> = contacts
        .iter()
        .map(|contact| CoreContactSource {
            id: contact.id.clone(),
            raw: contact.raw.clone(),
        })
        .collect();
    let names: Vec<CoreBookName> = books
        .iter()
        .map(|book| CoreBookName {
            id: book.id.clone(),
            name: book.name.clone(),
        })
        .collect();
    ContactIndex::new(&sources, &names).search(search)
}

/// The cards the list shows, in the order it shows them.
fn listed<'a>(
    contacts: &[&'a CoreContact],
    books: &[&CoreAddressBook],
    state: &ViewState,
) -> Vec<&'a CoreContact> {
    let hidden = hidden_books(books, state);
    let shown: Vec<&CoreContact> = contacts
        .iter()
        .copied()
        .filter(|contact| in_view(contact, &state.view, &hidden))
        .collect();
    let by_id: HashMap<&str, &CoreContact> = shown
        .iter()
        .map(|contact| (contact.id.as_str(), *contact))
        .collect();
    ordered_ids(&shown, books, &state.search)
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

pub fn listed_ids(
    contacts: &[&CoreContact],
    books: &[&CoreAddressBook],
    state: &ViewState,
) -> Vec<String> {
    let visible = outside_trashed_books(contacts, books);
    let book_ids = (state.view == View::Trash)
        .then(|| trashed_books(books, contacts, &state.search))
        .into_iter()
        .flatten()
        .map(|(book, _)| book.id.clone());
    book_ids
        .chain(
            listed(&visible, books, state)
                .iter()
                .map(|contact| contact.id.clone()),
        )
        .collect()
}

pub fn build(all: &[&CoreContact], books: &[&CoreAddressBook], state: &ViewState) -> Snapshot {
    let (active_books, archived_books) = book_rows(books, state);
    let contacts = &outside_trashed_books(all, books)[..];
    let in_trash = if state.view == View::Trash {
        trashed_books(books, all, &state.search)
    } else {
        Vec::new()
    };
    let archived_count = contacts
        .iter()
        .filter(|contact| in_view(contact, &View::ArchivedContacts, &HashSet::new()))
        .count();

    // A list drawn from one book needs no badge saying which; the archive always does.
    let one_book = state.view == View::Contacts && sole_shown_book(books, state).is_some();
    let rows: Vec<ContactRowData> = in_trash
        .iter()
        .map(|(book, inside)| {
            book_row(
                book,
                *inside,
                state.selected.as_deref() == Some(book.id.as_str()),
            )
        })
        .chain(listed(contacts, books, state).into_iter().map(|contact| {
            let mut row = row(
                contact,
                state.selected.as_deref() == Some(contact.id.as_str()),
                state.checked.contains(&contact.id),
            );
            if !one_book {
                (row.book_name, row.book_tone) = book_badge(contact, books);
            }
            row
        }))
        .collect();

    let detail = state.selected.as_deref().and_then(|id| {
        if let Some((book, inside)) = in_trash.iter().find(|(book, _)| book.id == id) {
            return Some(book_detail(book, *inside));
        }
        contacts
            .iter()
            .find(|contact| contact.id == id)
            .map(|contact| detail(contact, contacts, books, state.detailed, true))
    });

    Snapshot {
        books: active_books,
        archived_books,
        archived_count,
        archived_active: state.view == View::ArchivedContacts,
        trash_active: state.view == View::Trash,
        title: title(books, state),
        empty: empty(contacts, books, state),
        checked_count: rows.iter().filter(|row| row.checked).count(),
        rows,
        detail,
    }
}

/// The life events as the read view's timeline: oldest first, with the date in
/// words. Events with no readable date keep their card order at the end.
pub fn timeline(events: &[EventData]) -> Vec<EventData> {
    let mut ordered: Vec<(Option<u32>, &EventData)> = events
        .iter()
        .map(|event| (date_order(&event.date), event))
        .collect();
    ordered.sort_by_key(|(key, _)| (key.is_none(), *key));
    ordered
        .into_iter()
        .map(|(_, event)| EventData {
            date: format_partial_date(&event.date),
            ..event.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use sealbook_core::{address_book_parse, contact_parse};
    use serde_json::json;

    use super::*;

    fn event(title: &str, date: &str) -> EventData {
        EventData {
            title: title.into(),
            date: date.into(),
            description: String::new(),
        }
    }

    #[test]
    fn timeline_runs_oldest_first_with_undated_events_last() {
        let events = [
            event("Moved", "2021-06"),
            event("Someday", ""),
            event("Born", "1990-03-04"),
            event("Graduated", "2012"),
            event("Unknown", "a while ago"),
        ];
        let shown: Vec<(String, String)> = timeline(&events)
            .into_iter()
            .map(|event| (event.title, event.date))
            .collect();
        assert_eq!(
            shown,
            [
                ("Born".to_string(), "4 March 1990".to_string()),
                ("Graduated".into(), "2012".into()),
                ("Moved".into(), "June 2021".into()),
                ("Someday".into(), String::new()),
                ("Unknown".into(), "a while ago".into()),
            ]
        );
    }

    fn card(id: &str, name: &str, book: &str, extra: serde_json::Value) -> CoreContact {
        let mut payload = json!({
            "@type": "Card",
            "version": "1.0",
            "name": {"full": name},
            "sealbook:addressBookId": book,
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        contact_parse(id, &payload.to_string())
    }

    fn book(id: &str, name: &str, archived: bool) -> CoreAddressBook {
        address_book_parse(
            id,
            &json!({"@type": "AddressBook", "version": 1, "name": name, "archived": archived})
                .to_string(),
        )
    }

    struct Vault {
        contacts: Vec<CoreContact>,
        books: Vec<CoreAddressBook>,
    }

    impl Vault {
        /// Only `id` among the live books left switched on.
        fn showing(mut self, id: &str) -> Self {
            for book in self.books.iter_mut().filter(|book| !book.archived) {
                book.hide_from_all = book.id != id;
            }
            self
        }

        fn snapshot(&self, state: &ViewState) -> Snapshot {
            let contacts: Vec<&CoreContact> = self.contacts.iter().collect();
            let books: Vec<&CoreAddressBook> = self.books.iter().collect();
            build(&contacts, &books, state)
        }
    }

    fn vault() -> Vault {
        let mut trashed = card("chris", "Chris Pike", "work", json!({}));
        trashed.trashed_at = Some("2026-10-01T00:00:00Z".into());
        Vault {
            contacts: vec![
                card("zed", "Zed Reed", "work", json!({})),
                card(
                    "amy",
                    "amy rowe",
                    "work",
                    json!({"emails": {"e": {"address": "amy@example.org"}}}),
                ),
                card(
                    "kit",
                    "Kit Morgan",
                    "work",
                    json!({"sealbook:archived": true}),
                ),
                card("sam", "Sam Carter", "home", json!({})),
                trashed,
            ],
            books: vec![
                book("work", "Work", false),
                book("home", "Home", false),
                book("old", "Old", true),
            ],
        }
    }

    fn state(view: View) -> ViewState {
        ViewState {
            view,
            ..ViewState::default()
        }
    }

    fn ids(snapshot: &Snapshot) -> Vec<&str> {
        snapshot.rows.iter().map(|row| row.id.as_str()).collect()
    }

    #[test]
    fn a_book_lists_its_live_cards_by_name_ignoring_case() {
        let snapshot = vault().showing("work").snapshot(&state(View::Contacts));
        assert_eq!(ids(&snapshot), ["amy", "zed"]);
        assert_eq!(snapshot.title, "Work");
    }

    #[test]
    fn several_books_can_show_at_once() {
        let all = vault().snapshot(&state(View::Contacts));
        assert_eq!(ids(&all), ["amy", "sam", "zed"]);
        assert_eq!(all.title, "All contacts");
        assert!(all.books.iter().all(|book| book.selected));
        assert!(!all.archived_books[0].selected);

        let mut two = vault();
        two.books.push(book("club", "Club", false));
        two.contacts
            .push(card("pat", "Pat Lane", "club", json!({})));
        two.books[1].hide_from_all = true;
        let snapshot = two.snapshot(&state(View::Contacts));
        assert_eq!(ids(&snapshot), ["amy", "pat", "zed"]);
        assert_eq!(snapshot.title, "2 address books");
        assert!(!snapshot.books[1].selected);
    }

    #[test]
    fn no_books_showing_says_so() {
        let mut none = vault();
        for book in none.books.iter_mut() {
            book.hide_from_all = true;
        }
        let snapshot = none.snapshot(&state(View::Contacts));
        assert!(snapshot.rows.is_empty());
        assert_eq!(snapshot.title, "No address books shown");
        assert_eq!(
            snapshot.empty.title,
            "No contacts in the address books you are showing."
        );
        assert_eq!(snapshot.empty.action, EmptyAction::ShowAllBooks);
    }

    #[test]
    fn an_empty_list_says_why_and_offers_a_way_out() {
        let home = vault().showing("home");
        let mut home = home;
        home.contacts.retain(|card| card.address_book_id != "home");
        let snapshot = home.snapshot(&state(View::Contacts));
        assert_eq!(snapshot.empty.title, "Home has no contacts yet.");

        let mut bare = vault();
        bare.contacts.retain(|card| card.archived);
        let snapshot = bare.snapshot(&state(View::Contacts));
        assert_eq!(snapshot.empty.title, "No contacts yet");
        assert_eq!(snapshot.empty.action, EmptyAction::NewContact);

        let mut none_archived = vault();
        none_archived.contacts.retain(|card| !card.archived);
        let snapshot = none_archived.snapshot(&state(View::ArchivedContacts));
        assert_eq!(snapshot.empty.title, "The Archive is empty");
        assert_eq!(snapshot.empty.action, EmptyAction::LeaveArchive);
        assert_eq!(
            EmptyAction::parse(EmptyAction::LeaveArchive.key()),
            EmptyAction::LeaveArchive
        );
    }

    #[test]
    fn an_archived_book_shows_only_once_asked_for_on_this_device() {
        let mut vault = vault();
        vault
            .contacts
            .push(card("ola", "Ola Dane", "old", json!({})));
        let mut asked = state(View::Contacts);
        assert!(!ids(&vault.snapshot(&asked)).contains(&"ola"));
        asked.shown_archived.insert("old".into());
        let snapshot = vault.snapshot(&asked);
        assert!(ids(&snapshot).contains(&"ola"));
        assert!(snapshot.archived_books[0].selected);
        assert_eq!(snapshot.title, "3 address books");
    }

    #[test]
    fn a_card_whose_book_is_gone_is_never_hidden_and_a_sole_book_is_found() {
        let mut vault = vault();
        vault
            .contacts
            .push(card("lost", "Lou Lost", "vanished", json!({})));
        assert!(ids(&vault.snapshot(&state(View::Contacts))).contains(&"lost"));
        let all: Vec<&CoreAddressBook> = vault.books.iter().collect();
        assert_eq!(sole_shown_book(&all, &state(View::Contacts)), None);
        let one = vault.showing("home");
        let books: Vec<&CoreAddressBook> = one.books.iter().collect();
        assert_eq!(
            sole_shown_book(&books, &state(View::Contacts)).as_deref(),
            Some("home")
        );
    }

    #[test]
    fn archived_and_trashed_cards_stay_out_of_books() {
        let vault = vault();
        let archived = vault.snapshot(&state(View::ArchivedContacts));
        assert_eq!(ids(&archived), ["kit"]);
        assert_eq!(archived.archived_count, 1);
        let trash = vault.snapshot(&state(View::Trash));
        assert_eq!(ids(&trash), ["chris"]);
        assert_eq!(trash.empty.title, "Trash is empty");
    }

    /// The shared vault plus a trashed book "club" holding a live card and an
    /// archived one, and a card that was trashed on its own inside it.
    fn vault_with_trashed_book() -> Vault {
        let mut vault = vault();
        let mut club = book("club", "Book Club", false);
        club.trashed_at = Some("2026-11-01T00:00:00Z".into());
        vault.books.push(club);
        vault
            .contacts
            .push(card("ben", "Ben Hale", "club", json!({})));
        vault.contacts.push(card(
            "cat",
            "Cat Lund",
            "club",
            json!({"sealbook:archived": true}),
        ));
        let mut gone = card("dan", "Dan Moss", "club", json!({}));
        gone.trashed_at = Some("2026-10-02T00:00:00Z".into());
        vault.contacts.push(gone);
        vault
    }

    #[test]
    fn a_trashed_book_is_listed_in_the_trash_with_its_cards_inside_it() {
        let vault = vault_with_trashed_book();
        let trash = vault.snapshot(&state(View::Trash));
        // The book first, then the card trashed on its own elsewhere; the cards inside the book are not listed.
        assert_eq!(ids(&trash), ["club", "chris"]);
        assert_eq!(trash.rows[0].name, "Book Club");
        assert_eq!(trash.rows[0].subtitle, "Address book, 3 contacts");
    }

    #[test]
    fn cards_in_a_trashed_book_show_nowhere_else() {
        let vault = vault_with_trashed_book();
        let archived = vault.snapshot(&state(View::ArchivedContacts));
        assert_eq!(ids(&archived), ["kit"]);
        assert_eq!(archived.archived_count, 1);
        assert!(Vault {
            contacts: vault.contacts.clone(),
            books: vault.books.clone(),
        }
        .showing("club")
        .snapshot(&state(View::Contacts))
        .rows
        .is_empty());
        let (all, books): (Vec<&CoreContact>, Vec<&CoreAddressBook>) = (
            vault.contacts.iter().collect(),
            vault.books.iter().collect(),
        );
        let listed = listed_ids(&all, &books, &state(View::Trash));
        assert_eq!(listed, ["club", "chris"]);
    }

    #[test]
    fn selecting_a_trashed_book_shows_a_book_detail() {
        let vault = vault_with_trashed_book();
        let mut on_book = state(View::Trash);
        on_book.selected = Some("club".into());
        let detail = vault.snapshot(&on_book).detail.expect("detail");
        assert!(detail.is_book && detail.trashed);
        assert_eq!(detail.name, "Book Club");
        assert!(detail.emails.is_empty() && detail.phones.is_empty());
        let mut on_card = state(View::Trash);
        on_card.selected = Some("chris".into());
        assert!(!vault.snapshot(&on_card).detail.expect("detail").is_book);
    }

    #[test]
    fn a_link_opens_in_the_list_that_holds_the_card() {
        let vault = vault();
        let view = |id: &str| view_of(vault.contacts.iter().find(|c| c.id == id).unwrap());
        assert_eq!(view("zed"), View::Contacts);
        assert_eq!(view("kit"), View::ArchivedContacts);
        assert_eq!(view("chris"), View::Trash);
    }

    #[test]
    fn the_trash_search_matches_a_books_name() {
        let vault = vault_with_trashed_book();
        let mut search = state(View::Trash);
        search.search = "club".into();
        assert_eq!(ids(&vault.snapshot(&search)), ["club"]);
        search.search = "pike".into();
        assert_eq!(ids(&vault.snapshot(&search)), ["chris"]);
    }

    #[test]
    fn archived_books_are_listed_apart() {
        let snapshot = vault().showing("home").snapshot(&state(View::Contacts));
        assert_eq!(snapshot.books.len(), 2);
        assert_eq!(snapshot.archived_books[0].id, "old");
        assert!(
            snapshot
                .books
                .iter()
                .find(|book| book.id == "home")
                .unwrap()
                .selected
        );
        assert!(
            !snapshot
                .books
                .iter()
                .find(|book| book.id == "work")
                .unwrap()
                .selected
        );
    }

    #[test]
    fn changing_view_clears_the_open_card_only_when_it_changes() {
        let mut state = state(View::Contacts);
        state.selected = Some("amy".into());
        state.select_view(View::Contacts);
        assert_eq!(state.selected.as_deref(), Some("amy"));
        state.select_view(View::Trash);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn search_finds_by_name_and_says_when_nothing_matches() {
        let vault = vault();
        let mut state = state(View::Contacts);
        state.search = "  ROW ".into();
        assert_eq!(ids(&vault.snapshot(&state)), ["amy"]);
        state.search = "nobody".into();
        let none = vault.snapshot(&state);
        assert!(none.rows.is_empty());
        assert_eq!(none.empty.title, "No contacts matching \"nobody\"");
        assert_eq!(none.empty.action, EmptyAction::ClearSearch);
    }

    fn card_with_history() -> CoreContact {
        use sealbook_core::{CoreContactAddress, CoreContactDraft, CoreContactWork};
        let work = |organization: &str, end: Option<&str>, current: bool| CoreContactWork {
            organization: organization.into(),
            start: Some("2015".into()),
            end: end.map(Into::into),
            current,
            ..Default::default()
        };
        let draft = CoreContactDraft {
            name: "Ada".into(),
            work: vec![
                work("Old Co", Some("2018-04"), false),
                work("Now Co", None, true),
                work("Mid Co", Some("2021"), false),
                work("Odd Co", Some("someday"), false),
            ],
            addresses: vec![CoreContactAddress {
                locality: Some("Leeds".into()),
                end: Some("2020".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let raw = sealbook_core::contact_write(&draft, "2026-01-01T00:00:00Z").unwrap();
        contact_parse("ada", &raw)
    }

    #[test]
    fn basic_mode_shows_only_what_is_ongoing() {
        let card = card_with_history();
        let detail = detail(&card, &[], &[], false, true);
        let names: Vec<&str> = detail
            .work
            .iter()
            .map(|w| w.organisation.as_str())
            .collect();
        assert_eq!(names, ["Now Co"]);
        assert_eq!(detail.work[0].span.index, 1);
        assert!(detail.addresses.is_empty());
    }

    #[test]
    fn detailed_mode_reads_history_latest_first_and_a_form_keeps_card_order() {
        let card = card_with_history();
        let read = detail(&card, &[], &[], true, true);
        let names: Vec<&str> = read.work.iter().map(|w| w.organisation.as_str()).collect();
        assert_eq!(names, ["Now Co", "Mid Co", "Old Co", "Odd Co"]);
        assert_eq!(read.work[0].span.period, "2015 - Present");
        assert_eq!(read.work[2].span.period, "2015 - April 2018");
        assert_eq!(read.addresses[0].span.period, "2020");

        let form = detail(&card, &[], &[], true, false);
        let indices: Vec<usize> = form.work.iter().map(|w| w.span.index).collect();
        assert_eq!(indices, [0, 1, 2, 3]);
    }

    #[test]
    fn rows_name_their_book_unless_the_list_is_one_book() {
        let all = vault().snapshot(&state(View::Contacts));
        let amy = all.rows.iter().find(|row| row.id == "amy").unwrap();
        assert_eq!(amy.book_name, "Work");
        assert!(all.rows.iter().all(|row| !row.book_name.is_empty()));

        let one = vault().showing("work").snapshot(&state(View::Contacts));
        assert!(!one.rows.is_empty());
        assert!(one.rows.iter().all(|row| row.book_name.is_empty()));
        // The archive is drawn from every book, so it always says which.
        let archive = vault()
            .showing("work")
            .snapshot(&state(View::ArchivedContacts));
        assert_eq!(archive.rows[0].book_name, "Work");
    }

    #[test]
    fn rows_carry_the_nickname() {
        let mut vault = vault();
        vault.contacts[0] = card(
            "zed",
            "Zed Reed",
            "work",
            json!({"nicknames": {"n1": {"name": "Zee"}}}),
        );
        let snapshot = vault.snapshot(&state(View::Contacts));
        let zed = snapshot.rows.iter().find(|row| row.id == "zed").unwrap();
        assert_eq!(zed.nickname, "Zee");
    }

    #[test]
    fn the_open_card_is_marked_and_detailed() {
        let vault = vault();
        let mut state = state(View::Contacts);
        state.selected = Some("amy".into());
        let snapshot = vault.snapshot(&state);
        assert!(snapshot.rows[0].selected);
        assert!(!snapshot.rows[1].selected);
        let detail = snapshot.detail.unwrap();
        assert_eq!(detail.name, "amy rowe");
        assert_eq!(detail.book_name, "Work");
        assert_eq!(detail.emails[0].value, "amy@example.org");
        assert_eq!(snapshot.rows[0].subtitle, "amy@example.org");
    }

    #[test]
    fn links_resolve_to_cards_and_keep_names_with_no_card() {
        let mut vault = vault();
        vault.contacts[0] = card(
            "zed",
            "Zed Reed",
            "work",
            json!({"sealbook:profile": {"@type": "Profile", "version": 1, "colleagues": [
                {"name": "typed name", "contactId": "amy"},
                {"name": "Someone Else"}
            ]}}),
        );
        let mut state = state(View::Contacts);
        state.selected = Some("zed".into());
        let detail = vault.snapshot(&state).detail.unwrap();
        assert_eq!(detail.colleagues.len(), 2);
        assert_eq!(detail.colleagues[0].contact_id.as_deref(), Some("amy"));
        assert_eq!(detail.colleagues[0].name, "amy rowe");
        assert_eq!(detail.colleagues[1].contact_id, None);
        assert_eq!(detail.colleagues[1].avatar.initials, "SE");
    }

    #[test]
    fn modified_shows_only_after_a_change() {
        let mut vault = vault();
        vault.contacts[0].created_at = Some("2026-09-29T15:21:00Z".into());
        vault.contacts[0].updated_at = Some("2026-09-29T15:21:00Z".into());
        let mut state = state(View::Contacts);
        state.selected = Some("zed".into());
        let detail = vault.snapshot(&state).detail.unwrap();
        assert_eq!(detail.created, "29 Sept 2026, 15:21");
        assert_eq!(detail.modified, "");
        vault.contacts[0].updated_at = Some("2026-10-20T19:45:00Z".into());
        let detail = vault.snapshot(&state).detail.unwrap();
        assert_eq!(detail.modified, "20 Oct 2026, 19:45");
    }

    fn order() -> Vec<String> {
        ["a", "b", "c", "d"].map(String::from).to_vec()
    }

    #[test]
    fn ticking_toggles_and_remembers_the_anchor() {
        let mut state = ViewState::default();
        state.toggle_checked("b");
        state.toggle_checked("c");
        assert_eq!(state.checked, ["b", "c"]);
        state.toggle_checked("b");
        assert_eq!(state.checked, ["c"]);
        assert_eq!(state.anchor.as_deref(), Some("b"));
    }

    #[test]
    fn ticking_all_selects_the_list_and_a_second_time_clears_it() {
        let mut state = ViewState::default();
        state.toggle_checked("b");
        state.check_all(&order());
        assert_eq!(state.checked, order());
        state.check_all(&order());
        assert!(state.checked.is_empty());
        state.check_all(&[]);
        assert!(state.checked.is_empty());
    }

    #[test]
    fn shift_ticks_the_range_from_the_anchor_either_way() {
        let mut state = ViewState::default();
        state.toggle_checked("c");
        state.check_range("a", &order());
        assert_eq!(state.checked, ["c", "a", "b"]);

        let mut state = ViewState::default();
        state.toggle_checked("b");
        state.check_range("d", &order());
        assert_eq!(state.checked, ["b", "c", "d"]);
    }

    #[test]
    fn shift_with_no_listed_anchor_ticks_just_the_card() {
        let mut state = ViewState::default();
        state.check_range("c", &order());
        assert_eq!(state.checked, ["c"]);
    }

    #[test]
    fn unlisted_ticks_and_changing_view_are_forgotten() {
        let mut state = ViewState::default();
        state.toggle_checked("a");
        state.toggle_checked("z");
        state.keep_listed(&order());
        assert_eq!(state.checked, ["a"]);
        assert_eq!(state.anchor, None);

        state.toggle_checked("a");
        state.select_view(View::Trash);
        assert!(state.checked.is_empty());
    }

    #[test]
    fn ticked_cards_are_marked_and_counted() {
        let vault = vault();
        let mut state = state(View::Contacts);
        let first = vault.snapshot(&state).rows[0].id.clone();
        state.toggle_checked(&first);
        let snapshot = vault.snapshot(&state);
        assert_eq!(snapshot.checked_count, 1);
        assert!(snapshot.rows[0].checked);
    }
}
