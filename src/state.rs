//! What the window shows, and the changes the UI can make to it.

use std::collections::HashMap;

use slint::Image;

use crate::display::display_name;
use crate::mock::{self, AddressBook, Contact, Photo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Book(&'static str),
    ArchivedContacts,
    Trash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Family,
    Friends,
    Colleagues,
}

impl Relation {
    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "family" => Some(Relation::Family),
            "friends" => Some(Relation::Friends),
            "colleagues" => Some(Relation::Colleagues),
            _ => None,
        }
    }
}

pub struct AppState {
    pub books: Vec<AddressBook>,
    pub contacts: Vec<Contact>,
    pub view: View,
    pub selected_contact: Option<&'static str>,
    pub search: String,
    photos: HashMap<Photo, Image>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            books: mock::address_books(),
            contacts: mock::contacts(),
            view: View::Book(mock::SELECTED_BOOK_ID),
            selected_contact: Some(mock::SELECTED_CONTACT_ID),
            search: String::new(),
            photos: HashMap::new(),
        }
    }

    pub fn book(&self, id: &str) -> Option<&AddressBook> {
        self.books.iter().find(|book| book.id == id)
    }

    pub fn contact(&self, id: &str) -> Option<&Contact> {
        self.contacts.iter().find(|contact| contact.id == id)
    }

    /// Placeholder photos are decoded once and shared between rows.
    pub fn photo(&mut self, photo: Photo) -> Image {
        self.photos
            .entry(photo)
            .or_insert_with(|| {
                Image::load_from_svg_data(photo.svg()).unwrap_or_else(|error| {
                    eprintln!("placeholder photo {photo:?} failed to load: {error}");
                    Image::default()
                })
            })
            .clone()
    }

    pub fn select_book(&mut self, id: &str) {
        if let Some(book) = self.book(id) {
            self.select_view(View::Book(book.id));
        }
    }

    pub fn select_view(&mut self, view: View) {
        if self.view != view {
            self.view = view;
            self.selected_contact = None;
        }
    }

    pub fn select_contact(&mut self, id: &str) {
        self.selected_contact = self.contact(id).map(|contact| contact.id);
    }

    /// Removes the link from the open contact only, as the web app's Unlink does.
    pub fn unlink(&mut self, relation: Relation, linked_id: &str) {
        let Some(selected) = self.selected_contact else {
            return;
        };
        let Some(contact) = self
            .contacts
            .iter_mut()
            .find(|contact| contact.id == selected)
        else {
            return;
        };
        let links = match relation {
            Relation::Family => &mut contact.family,
            Relation::Friends => &mut contact.friends,
            Relation::Colleagues => &mut contact.colleagues,
        };
        links.retain(|linked| *linked != linked_id);
    }

    fn in_view(&self, contact: &Contact) -> bool {
        match self.view {
            View::Book(id) => {
                contact.address_book_id == id && !contact.archived && !contact.trashed
            }
            View::ArchivedContacts => contact.archived && !contact.trashed,
            View::Trash => contact.trashed,
        }
    }

    fn matches_search(&self, contact: &Contact) -> bool {
        let query = self.search.trim().to_lowercase();
        query.is_empty() || display_name(contact.name).to_lowercase().contains(&query)
    }

    pub fn visible_contacts(&self) -> Vec<&Contact> {
        let mut visible: Vec<&Contact> = self
            .contacts
            .iter()
            .filter(|contact| self.in_view(contact) && self.matches_search(contact))
            .collect();
        visible.sort_by_cached_key(|contact| display_name(contact.name).to_lowercase());
        visible
    }

    pub fn archived_contact_count(&self) -> usize {
        self.contacts
            .iter()
            .filter(|contact| contact.archived && !contact.trashed)
            .count()
    }

    pub fn list_title(&self) -> &'static str {
        match self.view {
            View::Book(id) => self.book(id).map_or("Contacts", |book| book.name),
            View::ArchivedContacts => "Archived Contacts",
            View::Trash => "Trash",
        }
    }

    pub fn empty_text(&self) -> &'static str {
        if !self.search.trim().is_empty() {
            return "No contacts match your search";
        }
        match self.view {
            View::Book(_) => "No contacts in this address book",
            View::ArchivedContacts => "No archived contacts",
            View::Trash => "Trash is empty",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible_ids(state: &AppState) -> Vec<&'static str> {
        state
            .visible_contacts()
            .iter()
            .map(|contact| contact.id)
            .collect()
    }

    #[test]
    fn opens_on_the_reference_book_and_contact() {
        let state = AppState::new();
        assert_eq!(state.list_title(), "Example University");
        assert_eq!(state.selected_contact, Some(mock::SELECTED_CONTACT_ID));
        let ids = visible_ids(&state);
        assert_eq!(ids.len(), 11);
        assert_eq!(ids.first(), Some(&"amelia-rowe"));
        assert_eq!(ids.last(), Some(&"zachary-reed"));
    }

    #[test]
    fn archived_and_trashed_contacts_stay_out_of_books() {
        let mut state = AppState::new();
        state.select_book("personal");
        assert_eq!(visible_ids(&state), ["priya-shah", "sam-carter"]);
        state.select_view(View::ArchivedContacts);
        assert_eq!(visible_ids(&state), ["kit-morgan", "leo-grant"]);
        assert_eq!(state.archived_contact_count(), 2);
        state.select_view(View::Trash);
        assert_eq!(visible_ids(&state), ["chris-pike"]);
    }

    #[test]
    fn changing_view_clears_the_open_contact() {
        let mut state = AppState::new();
        state.select_book("family");
        assert_eq!(state.selected_contact, None);
        state.select_contact("ruth-lane");
        state.select_book("family");
        assert_eq!(state.selected_contact, Some("ruth-lane"));
        state.select_book("no-such-book");
        assert_eq!(state.view, View::Book("family"));
    }

    #[test]
    fn search_filters_by_name_ignoring_case() {
        let mut state = AppState::new();
        state.search = "  HOL ".into();
        assert_eq!(visible_ids(&state), ["hannah-holt"]);
        state.search = "nobody".into();
        assert!(visible_ids(&state).is_empty());
        assert_eq!(state.empty_text(), "No contacts match your search");
    }

    #[test]
    fn unlink_removes_only_from_the_open_contact() {
        let mut state = AppState::new();
        state.unlink(Relation::Colleagues, "zachary-reed");
        let owen = state.contact(mock::SELECTED_CONTACT_ID).unwrap();
        assert_eq!(owen.colleagues, ["felix-nwachukwu"]);
        let zachary = state.contact("zachary-reed").unwrap();
        assert_eq!(zachary.colleagues, [mock::SELECTED_CONTACT_ID]);
    }

    #[test]
    fn relation_kinds_parse() {
        assert_eq!(Relation::parse("friends"), Some(Relation::Friends));
        assert_eq!(Relation::parse("enemies"), None);
    }
}
