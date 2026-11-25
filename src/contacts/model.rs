//! What the Contacts screen shows, as plain data: the sidebar, the list and the
//! open card, worked out from the vault's contacts and address books and the
//! person's choices (which book, which card, what they searched for).
//!
//! Nothing here touches Slint, so every rule is tested without a window.

use sealbook_core::{
    address_book_tone, default_address_book_id, ContactIndex, CoreAddressBook, CoreBookName,
    CoreChannelKind, CoreContact, CoreContactChannel, CoreContactProfile, CoreContactSource,
    DEFAULT_ADDRESS_BOOK_NAME,
};

use crate::display::{format_timestamp, initials, subtitle};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Book(String),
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
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            view: View::Book(default_address_book_id()),
            selected: None,
            search: String::new(),
            checked: Vec::new(),
            anchor: None,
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
    pub subtitle: String,
    pub avatar: AvatarData,
    pub selected: bool,
    pub checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelData {
    /// "mail" or "phone".
    pub icon: &'static str,
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedData {
    /// The card it points to. An entry that names someone with no card has none.
    pub contact_id: Option<String>,
    pub name: String,
    pub avatar: AvatarData,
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
    pub channels: Vec<ChannelData>,
    pub organisation: Option<String>,
    pub job_title: Option<String>,
    pub family: Vec<LinkedData>,
    pub friends: Vec<LinkedData>,
    pub colleagues: Vec<LinkedData>,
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
    pub empty_text: &'static str,
    pub rows: Vec<ContactRowData>,
    pub checked_count: usize,
    pub detail: Option<DetailData>,
}

fn avatar(contact: &CoreContact) -> AvatarData {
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

fn book_rows<'a>(
    books: impl Iterator<Item = &'a CoreAddressBook>,
    view: &View,
) -> (Vec<BookRow>, Vec<BookRow>) {
    let mut active = Vec::new();
    let mut archived = Vec::new();
    for book in books.filter(|book| book.trashed_at.is_none()) {
        let row = BookRow {
            id: book.id.clone(),
            name: book.name.clone(),
            tone: address_book_tone(&book.id, book.color.as_deref()),
            selected: *view == View::Book(book.id.clone()),
        };
        if book.archived {
            archived.push(row);
        } else {
            active.push(row);
        }
    }
    (active, archived)
}

fn is_trashed(contact: &CoreContact) -> bool {
    contact.trashed_at.is_some()
}

fn in_view(contact: &CoreContact, view: &View) -> bool {
    match view {
        View::Book(id) => {
            contact.address_book_id == *id && !contact.archived && !is_trashed(contact)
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
            match card {
                Some(card) => LinkedData {
                    contact_id: Some(card.id.clone()),
                    name: card.display_name.clone(),
                    avatar: avatar(card),
                },
                None => LinkedData {
                    contact_id: None,
                    name: entry.name.clone(),
                    avatar: plain_avatar(&entry.name),
                },
            }
        })
        .collect()
}

fn detail(
    contact: &CoreContact,
    contacts: &[&CoreContact],
    books: &[&CoreAddressBook],
) -> DetailData {
    let book = books
        .iter()
        .find(|book| book.id == contact.address_book_id)
        .copied();
    let empty = CoreContactProfile::default();
    let profile = contact.profile.as_ref().unwrap_or(&empty);
    let work = contact.work.first();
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
        channels: contact
            .emails
            .iter()
            .map(|channel| ("mail", channel))
            .chain(contact.phones.iter().map(|channel| ("phone", channel)))
            .map(|(icon, channel)| ChannelData {
                icon,
                value: channel.value.clone(),
                label: channel_label(channel),
            })
            .collect(),
        organisation: work
            .map(|work| work.organization.clone())
            .filter(|text| !text.is_empty()),
        job_title: work.and_then(|work| work.title.clone()),
        family: linked(&profile.family, contacts),
        friends: linked(&profile.friends, contacts),
        colleagues: linked(&profile.colleagues, contacts),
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

fn title(view: &View, books: &[&CoreAddressBook]) -> String {
    match view {
        View::Book(id) => books.iter().find(|book| book.id == *id).map_or_else(
            || DEFAULT_ADDRESS_BOOK_NAME.to_string(),
            |book| book.name.clone(),
        ),
        View::ArchivedContacts => "Archived Contacts".into(),
        View::Trash => "Trash".into(),
    }
}

fn empty_text(state: &ViewState) -> &'static str {
    if !state.search.trim().is_empty() {
        return "No contacts match your search";
    }
    match state.view {
        View::Book(_) => "No contacts in this address book",
        View::ArchivedContacts => "No archived contacts",
        View::Trash => "Trash is empty",
    }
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
    let shown: Vec<&CoreContact> = contacts
        .iter()
        .copied()
        .filter(|contact| in_view(contact, &state.view))
        .collect();
    ordered_ids(&shown, books, &state.search)
        .iter()
        .filter_map(|id| shown.iter().copied().find(|contact| contact.id == *id))
        .collect()
}

pub fn listed_ids(
    contacts: &[&CoreContact],
    books: &[&CoreAddressBook],
    state: &ViewState,
) -> Vec<String> {
    listed(contacts, books, state)
        .iter()
        .map(|contact| contact.id.clone())
        .collect()
}

pub fn build(contacts: &[&CoreContact], books: &[&CoreAddressBook], state: &ViewState) -> Snapshot {
    let (active_books, archived_books) = book_rows(books.iter().copied(), &state.view);
    let archived_count = contacts
        .iter()
        .filter(|contact| in_view(contact, &View::ArchivedContacts))
        .count();

    let rows: Vec<ContactRowData> = listed(contacts, books, state)
        .into_iter()
        .map(|contact| {
            row(
                contact,
                state.selected.as_deref() == Some(contact.id.as_str()),
                state.checked.contains(&contact.id),
            )
        })
        .collect();

    let detail = state
        .selected
        .as_deref()
        .and_then(|id| contacts.iter().find(|contact| contact.id == id))
        .map(|contact| detail(contact, contacts, books));

    Snapshot {
        books: active_books,
        archived_books,
        archived_count,
        archived_active: state.view == View::ArchivedContacts,
        trash_active: state.view == View::Trash,
        title: title(&state.view, books),
        empty_text: empty_text(state),
        checked_count: rows.iter().filter(|row| row.checked).count(),
        rows,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use sealbook_core::{address_book_parse, contact_parse};
    use serde_json::json;

    use super::*;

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
        let snapshot = vault().snapshot(&state(View::Book("work".into())));
        assert_eq!(ids(&snapshot), ["amy", "zed"]);
        assert_eq!(snapshot.title, "Work");
    }

    #[test]
    fn archived_and_trashed_cards_stay_out_of_books() {
        let vault = vault();
        let archived = vault.snapshot(&state(View::ArchivedContacts));
        assert_eq!(ids(&archived), ["kit"]);
        assert_eq!(archived.archived_count, 1);
        let trash = vault.snapshot(&state(View::Trash));
        assert_eq!(ids(&trash), ["chris"]);
        assert_eq!(trash.empty_text, "Trash is empty");
    }

    #[test]
    fn archived_books_are_listed_apart() {
        let snapshot = vault().snapshot(&state(View::Book("home".into())));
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
    }

    #[test]
    fn a_book_that_is_not_in_the_vault_is_titled_as_the_default() {
        let snapshot = vault().snapshot(&state(View::Book("gone".into())));
        assert_eq!(snapshot.title, "Default Address Book");
        assert!(snapshot.rows.is_empty());
    }

    #[test]
    fn changing_view_clears_the_open_card_only_when_it_changes() {
        let mut state = state(View::Book("work".into()));
        state.selected = Some("amy".into());
        state.select_view(View::Book("work".into()));
        assert_eq!(state.selected.as_deref(), Some("amy"));
        state.select_view(View::Trash);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn search_finds_by_name_and_says_when_nothing_matches() {
        let vault = vault();
        let mut state = state(View::Book("work".into()));
        state.search = "  ROW ".into();
        assert_eq!(ids(&vault.snapshot(&state)), ["amy"]);
        state.search = "nobody".into();
        let none = vault.snapshot(&state);
        assert!(none.rows.is_empty());
        assert_eq!(none.empty_text, "No contacts match your search");
    }

    #[test]
    fn the_open_card_is_marked_and_detailed() {
        let vault = vault();
        let mut state = state(View::Book("work".into()));
        state.selected = Some("amy".into());
        let snapshot = vault.snapshot(&state);
        assert!(snapshot.rows[0].selected);
        assert!(!snapshot.rows[1].selected);
        let detail = snapshot.detail.unwrap();
        assert_eq!(detail.name, "amy rowe");
        assert_eq!(detail.book_name, "Work");
        assert_eq!(detail.channels[0].icon, "mail");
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
        let mut state = state(View::Book("work".into()));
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
        let mut state = state(View::Book("work".into()));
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
        let mut state = state(View::Book("work".into()));
        let first = vault.snapshot(&state).rows[0].id.clone();
        state.toggle_checked(&first);
        let snapshot = vault.snapshot(&state);
        assert_eq!(snapshot.checked_count, 1);
        assert!(snapshot.rows[0].checked);
    }
}
