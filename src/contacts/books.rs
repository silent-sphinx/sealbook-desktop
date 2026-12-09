//! Changes to an address book, as pure functions to the draft to write.

use crate::app::menu::{Section, Tone};
use sealbook_core::{default_address_book_id, CoreAddressBook, CoreAddressBookDraft};

/// The colours a book can be given, as sealbook-web's `COLLECTION_PALETTE`:
/// light, base and deep shades of eleven hues, one row per shade. The base row
/// holds the tones core falls back to, so an uncoloured book's tone is a swatch.
pub const PALETTE: [[&str; 11]; 3] = [
    [
        "#f7a8b8", "#ffc199", "#f2d29b", "#c3e88d", "#a8eadb", "#b4e5ff", "#b4c8fb", "#c8c7fb",
        "#d7c4fb", "#f5b8e6", "#c0caf5",
    ],
    [
        "#f7768e", "#ff9e64", "#e0af68", "#9ece6a", "#73daca", "#7dcfff", "#7aa2f7", "#9d9cf7",
        "#bb9af7", "#f08fcf", "#a9b1d6",
    ],
    [
        "#c95a6e", "#d27b45", "#b4884b", "#78a44e", "#4fae9f", "#58a3d4", "#5a7fcf", "#7473cf",
        "#9377cf", "#c06aa6", "#787c99",
    ],
];

/// The colour to store after the editor closes on `picked`: none when it is
/// what the book already shows, so opening and saving never pins a derived tone.
pub fn chosen_colour(book: Option<&CoreAddressBook>, id: &str, picked: &str) -> Option<String> {
    let shown = book
        .and_then(|book| book.color.clone())
        .unwrap_or_else(|| sealbook_core::address_book_tone(id, None));
    let picked = picked.trim().to_lowercase();
    (!picked.is_empty() && picked != shown.to_lowercase()).then_some(picked)
}

pub fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        Err("Give the address book a name.")
    } else {
        Ok(())
    }
}

/// The default book is where unfiled cards go, so it can be renamed but not
/// archived or deleted.
pub fn is_default(id: &str) -> bool {
    id == default_address_book_id()
}

/// What an address book's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookAction {
    NewContact,
    Edit,
    ToggleShown,
    Archive,
    Unarchive,
    Trash,
}

impl crate::app::menu::MenuAction for BookAction {
    fn tone(self) -> Tone {
        match self {
            Self::Trash => Tone::Danger,
            Self::Archive => Tone::Caution,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::NewContact => Section::Create,
            Self::Edit | Self::ToggleShown => Section::Change,
            Self::Archive | Self::Unarchive | Self::Trash => Section::Remove,
        }
    }
}

/// The default book can be neither archived nor trashed, and nothing new goes
/// into an archived one.
pub fn actions(id: &str, archived: bool, shown: bool) -> Vec<(BookAction, &'static str)> {
    use BookAction as Action;
    let mut actions = Vec::new();
    if !archived {
        actions.push((Action::NewContact, "New contact"));
    }
    actions.push((Action::Edit, "Edit address book"));
    actions.push((
        Action::ToggleShown,
        if shown {
            "Hide address book"
        } else {
            "Show address book"
        },
    ));
    if archived {
        actions.push((Action::Unarchive, "Unarchive address book"));
    } else if !is_default(id) {
        actions.push((Action::Archive, "Archive address book"));
    }
    if !is_default(id) {
        actions.push((Action::Trash, "Delete address book"));
    }
    actions
}

/// The book as drafted: the stored one (with the payload it came from, so fields
/// this build does not own survive) renamed and/or moved in or out of the archive.
/// A new book passes `None` and `raw` of `None`.
pub fn draft(
    book: Option<&CoreAddressBook>,
    raw: Option<&str>,
    name: &str,
    archived: bool,
) -> CoreAddressBookDraft {
    CoreAddressBookDraft {
        name: name.trim().to_string(),
        archived,
        hide_from_all: book.is_some_and(|book| book.hide_from_all),
        color: book.and_then(|book| book.color.clone()),
        raw: raw.map(str::to_string),
    }
}

/// The stored book with only its switch changed: whether the contact list leaves it out.
pub fn with_hidden(
    book: &CoreAddressBook,
    raw: Option<&str>,
    hidden: bool,
) -> CoreAddressBookDraft {
    CoreAddressBookDraft {
        hide_from_all: hidden,
        ..draft(Some(book), raw, &book.name, book.archived)
    }
}

#[cfg(test)]
mod tests {
    use sealbook_core::address_book_parse;

    use super::*;

    #[test]
    fn a_book_menu_protects_the_default_and_limits_an_archived_one() {
        let kinds = |id: &str, archived| -> Vec<BookAction> {
            actions(id, archived, true)
                .into_iter()
                .map(|(action, _)| action)
                .collect()
        };
        use BookAction as Action;
        assert_eq!(
            kinds(&sealbook_core::default_address_book_id(), false),
            [Action::NewContact, Action::Edit, Action::ToggleShown]
        );
        assert_eq!(
            kinds("work", true),
            [
                Action::Edit,
                Action::ToggleShown,
                Action::Unarchive,
                Action::Trash
            ]
        );
    }

    #[test]
    fn the_palette_is_hex_and_holds_every_derived_tone() {
        let all: Vec<&str> = PALETTE.iter().flatten().copied().collect();
        assert!(all
            .iter()
            .all(|hex| hex.len() == 7 && u32::from_str_radix(&hex[1..], 16).is_ok()));
        for id in ["a", "b", "work", "00000000-0000-0000-0000-000000000001"] {
            let tone = sealbook_core::address_book_tone(id, None);
            assert!(PALETTE[1].contains(&tone.as_str()), "{tone}");
        }
    }

    #[test]
    fn keeping_the_shown_colour_stores_nothing() {
        let tone = sealbook_core::address_book_tone("work", None);
        assert_eq!(chosen_colour(None, "work", &tone), None);
        assert_eq!(chosen_colour(None, "work", ""), None);
        assert_eq!(
            chosen_colour(None, "work", "#C95A6E"),
            Some("#c95a6e".into())
        );
    }

    #[test]
    fn a_name_is_required() {
        assert!(validate_name("  ").is_err());
        assert!(validate_name("Work").is_ok());
    }

    #[test]
    fn only_the_default_book_is_protected() {
        assert!(is_default(&default_address_book_id()));
        assert!(!is_default("other"));
    }

    #[test]
    fn a_rename_keeps_the_colour_and_visibility() {
        let raw = r##"{"@type":"AddressBook","version":"1.0","name":"Old","color":"#112233","hideFromAll":true}"##;
        let book = address_book_parse("b1", raw);
        let draft = draft(Some(&book), Some(raw), " New ", false);
        assert_eq!(draft.name, "New");
        assert_eq!(draft.color.as_deref(), Some("#112233"));
        assert!(draft.hide_from_all);
        assert_eq!(draft.raw.as_deref(), Some(raw));
    }

    #[test]
    fn a_new_book_starts_plain() {
        let draft = draft(None, None, "Friends", false);
        assert_eq!(draft.name, "Friends");
        assert!(!draft.archived && draft.color.is_none() && draft.raw.is_none());
    }
}
