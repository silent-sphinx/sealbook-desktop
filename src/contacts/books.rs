//! Changes to an address book, as pure functions to the draft to write.

use sealbook_core::{default_address_book_id, CoreAddressBook, CoreAddressBookDraft};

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
