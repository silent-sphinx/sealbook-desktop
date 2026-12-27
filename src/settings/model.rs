use std::collections::{HashMap, HashSet};

use sealbook_client::ExportedObject;
use sealbook_core::strength::password_strength;
use sealbook_core::{
    bookmark_import_plan, can_disable_feature, contact_import_matches, contacts_import, csv_write,
    normalize_username, resolve_address_book_id, vcard_write, CoreAccountImport,
    CoreAccountSettings, CoreAddressBook, CoreBookmarkCollection, CoreBookmarkImport,
    CoreBookmarkImportOptions, CoreContact, CoreContactDraft, CoreContactFile, CoreDeviceEntry,
    DEFAULT_BOOKMARK_COLLECTION_NAME,
};
use uuid::Uuid;

use crate::app::tree::Forest;
use crate::display::counted;

pub const MIN_USERNAME_CHARS: usize = 3;
pub const MAX_USERNAME_CHARS: usize = 64;

/// The new username as the server would store it, or why it cannot be used.
pub fn new_username(typed: &str, current: &str) -> Result<String, String> {
    let name = normalize_username(typed);
    if name == current {
        return Err("The new username is the same as the current one.".into());
    }
    if !(MIN_USERNAME_CHARS..=MAX_USERNAME_CHARS).contains(&name.chars().count()) {
        return Err(format!(
            "A username must be between {MIN_USERNAME_CHARS} and {MAX_USERNAME_CHARS} characters."
        ));
    }
    Ok(name)
}

pub fn password_problem(current: &str, new: &str, confirm: &str, username: &str) -> Option<String> {
    if current.is_empty() {
        return Some("Enter your current password to confirm.".into());
    }
    let strength = password_strength(new, username);
    if !strength.acceptable {
        let detail = strength
            .warning
            .or_else(|| strength.suggestions.first().cloned())
            .unwrap_or_else(|| "Try a longer password.".into());
        return Some(format!("That password is too easy to guess. {detail}"));
    }
    (new != confirm).then(|| "The new passwords do not match.".into())
}

pub fn feature_label(key: &str) -> &'static str {
    match key {
        "contacts" => "Contacts",
        "calendar" => "Calendar",
        "notes" => "Notes",
        "bookmarks" => "Bookmarks",
        "drive" => "Drive",
        "tasks" => "Tasks",
        "chats" => "Messages",
        _ => "Feature",
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Feature {
    pub key: String,
    pub label: &'static str,
    pub description: &'static str,
    pub enabled: bool,
    /// The only one left on, which has to stay on.
    pub locked: bool,
}

pub fn features(settings: &CoreAccountSettings) -> Vec<Feature> {
    settings
        .features
        .iter()
        .map(|flag| {
            let locked = flag.enabled && !can_disable_feature(settings, &flag.key);
            Feature {
                key: flag.key.clone(),
                label: feature_label(&flag.key),
                description: if locked {
                    "Your only enabled feature, so it has to stay on."
                } else if flag.enabled {
                    "Available on every device on this account."
                } else {
                    "Hidden on every device on this account."
                },
                enabled: flag.enabled,
                locked,
            }
        })
        .collect()
}

/// The title and warning of the prompt that revokes `targets`.
pub fn revoke_prompt(targets: &[&CoreDeviceEntry]) -> (String, String) {
    let title = match targets.len() {
        1 => "Revoke this device?".to_string(),
        count => format!("Revoke these {count} devices?"),
    };
    let names: Vec<&str> = targets.iter().map(|device| device.name.as_str()).collect();
    let body = format!(
        "{} will lose access immediately. Your vault key is rotated and every item re-encrypted, so any copy kept cannot be read. It also replaces your recovery phrase: the current one stops working and the new one is shown once, straight after.",
        names.join(", ")
    );
    (title, body)
}

/// What the sign-out prompt adds about what would be lost.
pub fn sign_out_warning(pending: usize, only_device: bool) -> String {
    let mut text = String::new();
    if pending > 0 {
        let changes = if pending == 1 {
            "1 change made on this device has".to_string()
        } else {
            format!("{pending} changes made on this device have")
        };
        text.push_str(&format!(
            " {changes} not synced yet and will be lost: cancel and wait for the sync."
        ));
    }
    text.push_str(if only_device {
        " No other device is signed in, so your 24 recovery words are the only way back into this account."
    } else {
        " To get back in you will need to join from another signed-in device, or use your 24 recovery words. This one stays on the account's device list until you revoke it from another device, under Settings, Devices."
    });
    text
}

/// The picked export file's line, and what to warn about before importing it.
pub fn import_review(import: &CoreAccountImport, username: &str) -> (String, String) {
    let summary = format!(
        "{} from {}",
        counted(import.objects.len(), "item"),
        import.source
    );
    let mut warnings = Vec::new();
    if import.unreadable > 0 {
        warnings.push(format!(
            "This file is incomplete: {} could not be opened by the device that exported it, and importing will not bring them back.",
            counted(import.unreadable as usize, "item")
        ));
    }
    if !import.source.starts_with(&format!("{username} at ")) {
        warnings.push(format!(
            "This file was exported from a different account. Importing it adds its contents to {username}."
        ));
    }
    (summary, warnings.join(" "))
}

pub fn exported_objects(import: &CoreAccountImport) -> Result<Vec<ExportedObject>, String> {
    import
        .objects
        .iter()
        .map(|object| {
            Ok(ExportedObject {
                id: Uuid::parse_str(&object.id).map_err(|error| error.to_string())?,
                content_type: object.content_type.clone(),
                payload: object.payload.clone(),
            })
        })
        .collect()
}

/// The cards in a contacts file, for `book`.
pub fn read_contacts(name: &str, text: &str, book: &str) -> Result<CoreContactFile, String> {
    let file = contacts_import(name, text, book).map_err(|error| error.to_string())?;
    if file.contacts.is_empty() {
        let why = file.skipped.first().map(|skipped| skipped.reason.clone());
        return Err(match why {
            Some(why) => format!("No contacts could be read from that file: {why}."),
            None => "No contacts could be read from that file.".into(),
        });
    }
    Ok(file)
}

/// `drafts` less the cards `existing` already holds in `book`, and how many were
/// left out. Another book's cards do not count: importing into a new book is
/// meant to put the people there.
pub fn without_held<'a>(
    drafts: Vec<CoreContactDraft>,
    existing: impl Iterator<Item = &'a CoreContact>,
    book: &str,
) -> (Vec<CoreContactDraft>, usize) {
    let held: Vec<CoreContact> = existing
        .filter(|card| resolve_address_book_id(Some(card.address_book_id.clone())) == book)
        .cloned()
        .collect();
    let matched: HashSet<usize> = contact_import_matches(&held, &drafts).into_iter().collect();
    let total = drafts.len();
    let kept: Vec<CoreContactDraft> = drafts
        .into_iter()
        .enumerate()
        .filter_map(|(at, draft)| (!matched.contains(&at)).then_some(draft))
        .collect();
    let left_out = total - kept.len();
    (kept, left_out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactFormat {
    Vcard,
    Csv,
    Json,
}

impl ContactFormat {
    pub fn from_key(key: &str) -> Self {
        match key {
            "csv" => Self::Csv,
            "json" => Self::Json,
            _ => Self::Vcard,
        }
    }

    /// The extension, and the file's name part: the JSON file is a backup.
    pub fn file_name(self, date: &str) -> String {
        match self {
            Self::Vcard => format!("sealbook-contacts-{date}.vcf"),
            Self::Csv => format!("sealbook-contacts-{date}.csv"),
            Self::Json => format!("sealbook-contacts-backup-{date}.json"),
        }
    }
}

/// The cards of `book`, or of every book, as one file, with their count. The
/// JSON file has the web's layout, so either app reads the other's.
pub fn contacts_export<'a>(
    contacts: impl Iterator<Item = &'a CoreContact>,
    books: &[CoreAddressBook],
    book: Option<&str>,
    format: ContactFormat,
    now: &str,
) -> (String, usize) {
    let cards: Vec<&CoreContact> = contacts
        .filter(|card| {
            book.is_none_or(|book| {
                resolve_address_book_id(Some(card.address_book_id.clone())) == book
            })
        })
        .collect();
    let count = cards.len();
    let text = match format {
        ContactFormat::Vcard => {
            vcard_write(&cards.iter().map(|card| card.draft()).collect::<Vec<_>>())
        }
        ContactFormat::Csv => csv_write(
            &cards.iter().map(|card| card.draft()).collect::<Vec<_>>(),
            books,
        ),
        ContactFormat::Json => contacts_json(&cards, books, now),
    };
    (text, count)
}

fn contacts_json(cards: &[&CoreContact], books: &[CoreAddressBook], now: &str) -> String {
    use serde_json::{json, to_value};
    let contacts: Vec<_> = cards
        .iter()
        .map(|card| {
            json!({
                "name": card.name,
                "nickname": card.nickname,
                "pronouns": card.pronouns,
                "emails": to_value(&card.emails).unwrap_or_default(),
                "phones": to_value(&card.phones).unwrap_or_default(),
                "addresses": to_value(&card.addresses).unwrap_or_default(),
                "work": to_value(&card.work).unwrap_or_default(),
                "dates": to_value(&card.dates).unwrap_or_default(),
                "socials": to_value(&card.socials).unwrap_or_default(),
                "notes": card.notes,
                "avatar": card.avatar,
                "addressBookId": card.address_book_id,
                "createdAt": card.created_at,
                "updatedAt": card.updated_at,
            })
        })
        .collect();
    let books: Vec<_> = books
        .iter()
        .map(|book| json!({ "id": book.id, "name": book.name }))
        .collect();
    let file = json!({
        "version": "1.0",
        "exportedAt": now,
        "addressBooks": books,
        "contacts": contacts,
    });
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

/// What a bookmark import does with the folders of its file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FolderHandling {
    #[default]
    Keep,
    TopLevel,
    Ignore,
}

impl FolderHandling {
    pub const ALL: [FolderHandling; 3] = [Self::Keep, Self::TopLevel, Self::Ignore];

    pub fn label(self) -> &'static str {
        match self {
            Self::Keep => "Keep every folder",
            Self::TopLevel => "Top-level folders only",
            Self::Ignore => "Ignore folders",
        }
    }

    /// How many levels of folders become collections.
    pub fn depth(self) -> u32 {
        match self {
            Self::Keep => u32::MAX,
            Self::TopLevel => 1,
            Self::Ignore => 0,
        }
    }
}

/// A collection on the way to, or receiving, imported bookmarks.
#[derive(Debug, PartialEq, Eq)]
pub struct Destination {
    pub name: String,
    pub depth: usize,
    /// Bookmarks filed directly in it.
    pub count: usize,
    /// The import will create it.
    pub new: bool,
}

/// Where an import would put its bookmarks, as a tree in the file's order.
/// `target` is `None` for a new collection called `new_name`.
pub fn bookmark_destinations(
    import: &CoreBookmarkImport,
    collections: &[CoreBookmarkCollection],
    target: Option<&str>,
    new_name: &str,
    options: &CoreBookmarkImportOptions,
) -> Vec<Destination> {
    // Stands in for the collection the import itself would make first.
    const NEW_TARGET: &str = "new-target";
    let plan = bookmark_import_plan(
        import,
        collections,
        Some(target.unwrap_or(NEW_TARGET)),
        options,
    );

    let mut known: HashMap<&str, (&str, Option<&str>, bool)> = collections
        .iter()
        .map(|c| {
            let entry = (c.name.as_str(), c.parent_id.as_deref(), false);
            (c.id.as_str(), entry)
        })
        .collect();
    for made in &plan.collections {
        let parent = made.draft.parent_id.as_deref();
        known.insert(&made.id, (&made.draft.name, parent, true));
    }
    if target.is_none() {
        let name = Some(new_name.trim()).filter(|name| !name.is_empty());
        known.insert(NEW_TARGET, (name.unwrap_or("New collection"), None, true));
    }

    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut entries: Vec<(&str, Option<&str>)> = Vec::new();
    let mut seen = HashSet::new();
    for draft in &plan.bookmarks {
        let id = draft.collection_id.as_str();
        *counts.entry(id).or_default() += 1;
        let mut chain = Vec::new();
        let mut next = Some(id);
        while let Some(at) = next.filter(|at| seen.insert(*at)) {
            next = known.get(at).and_then(|(_, parent, _)| *parent);
            chain.push((at, next));
        }
        entries.extend(chain.into_iter().rev());
    }

    let mut rows = Vec::new();
    Forest::new(entries).walk(|id, depth| {
        // Only the default collection can be a destination without being stored.
        let (name, new) = known.get(id).map_or(
            (DEFAULT_BOOKMARK_COLLECTION_NAME, false),
            |(name, _, new)| (*name, *new),
        );
        rows.push(Destination {
            name: name.to_string(),
            depth: depth as usize,
            count: counts.get(id).copied().unwrap_or(0),
            new,
        });
        true
    });
    rows
}

#[cfg(test)]
mod tests {
    use sealbook_core::{contact_parse, contact_write, default_address_book_id, settings_parse};

    use super::*;

    #[test]
    fn a_file_imported_twice_into_one_book_adds_nothing_the_second_time() {
        let text = "BEGIN:VCARD\nVERSION:3.0\nFN:Ada Lovelace\nEMAIL:ada@example.com\nEND:VCARD\n\
                    BEGIN:VCARD\nVERSION:3.0\nFN:Charles Babbage\nTEL:07700 900123\nEND:VCARD\n";
        let book = "book";
        let first = read_contacts("people.vcf", text, book).unwrap();
        let (kept, left_out) = without_held(first.contacts.clone(), std::iter::empty(), book);
        assert_eq!((kept.len(), left_out), (2, 0));

        let stored: Vec<CoreContact> = kept
            .iter()
            .enumerate()
            .map(|(at, draft)| {
                contact_parse(
                    &format!("card-{at}"),
                    &contact_write(draft, "2026-01-01T00:00:00Z").unwrap(),
                )
            })
            .collect();
        let again = read_contacts("people.vcf", text, book).unwrap();
        let (kept, left_out) = without_held(again.contacts.clone(), stored.iter(), book);
        assert_eq!((kept.len(), left_out), (0, 2));

        let (kept, left_out) = without_held(again.contacts, stored.iter(), "another book");
        assert_eq!((kept.len(), left_out), (2, 0));
    }

    #[test]
    fn folder_handling_sets_how_many_levels_become_collections() {
        use sealbook_core::{CoreBookmarkDraft, CoreImportedBookmark};

        let import = CoreBookmarkImport {
            bookmarks: vec![CoreImportedBookmark {
                draft: CoreBookmarkDraft {
                    url: "https://example.com".into(),
                    ..Default::default()
                },
                folder: vec!["News".into(), "Local".into()],
            }],
            skipped: 0,
        };
        let made = |handling: FolderHandling| {
            let options = CoreBookmarkImportOptions {
                depth: handling.depth(),
                ..Default::default()
            };
            bookmark_import_plan(&import, &[], None, &options)
                .collections
                .len()
        };

        assert_eq!(made(FolderHandling::Keep), 2);
        assert_eq!(made(FolderHandling::TopLevel), 1);
        assert_eq!(made(FolderHandling::Ignore), 0);
    }

    #[test]
    fn a_new_username_is_tidied_and_checked() {
        assert_eq!(new_username("  grace ", "ada").as_deref(), Ok("grace"));
        assert!(new_username("ada", "ada").is_err());
        assert!(new_username("ab", "ada").is_err());
        assert!(new_username(&"a".repeat(65), "ada").is_err());
    }

    #[test]
    fn a_new_password_must_be_confirmed_strong_and_matching() {
        let good = "correct horse battery staple lamp";
        assert_eq!(password_problem("old", good, good, "ada"), None);
        assert!(password_problem("", good, good, "ada").is_some());
        assert!(password_problem("old", "password", "password", "ada").is_some());
        assert!(password_problem("old", good, "something else", "ada").is_some());
    }

    #[test]
    fn the_last_enabled_feature_is_locked_on() {
        let rows = features(&settings_parse(""));
        assert!(rows.iter().all(|row| row.enabled && !row.locked));
        let one = settings_parse(
            r#"{"features":{"contacts":false,"calendar":false,"notes":false,"bookmarks":false,"drive":false,"tasks":true,"chats":false}}"#,
        );
        let rows = features(&one);
        let tasks = rows.iter().find(|row| row.key == "tasks").unwrap();
        assert!(tasks.locked);
        assert!(rows.iter().filter(|row| row.locked).count() == 1);
    }

    #[test]
    fn signing_out_warns_about_unsent_changes_and_a_last_device() {
        assert!(!sign_out_warning(0, false).contains("not synced"));
        assert!(sign_out_warning(1, false).contains("1 change made on this device has"));
        assert!(sign_out_warning(3, true).contains("3 changes"));
        assert!(sign_out_warning(0, true).contains("No other device"));
        // Only another device can revoke this one.
        assert!(sign_out_warning(0, false).contains("revoke it from another device"));
        assert!(!sign_out_warning(0, true).contains("revoke"));
    }

    #[test]
    fn an_import_from_elsewhere_or_with_gaps_is_flagged() {
        let mut import = CoreAccountImport {
            objects: Vec::new(),
            source: "ada at https://example.org".into(),
            unreadable: 0,
        };
        assert_eq!(import_review(&import, "ada").1, "");
        assert!(import_review(&import, "grace")
            .1
            .contains("different account"));
        import.unreadable = 2;
        assert!(import_review(&import, "ada").1.contains("2 items"));
    }

    #[test]
    fn a_vcard_export_holds_the_chosen_book_and_reads_back() {
        let book = default_address_book_id();
        let (text, written) = contacts_vcf(std::iter::empty(), None);
        assert_eq!((text.as_str(), written), ("", 0));

        let file = read_contacts(
            "cards.vcf",
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada Lovelace\r\nEND:VCARD\r\n",
            &book,
        )
        .unwrap();
        let raw = contact_write(&file.contacts[0], "2026-01-01T00:00:00Z").unwrap();
        let card = contact_parse("one", &raw);
        let (text, written) = contacts_vcf(std::iter::once(&card), Some(&book));
        assert_eq!(written, 1);
        assert!(text.contains("Ada Lovelace"));
        assert_eq!(contacts_vcf(std::iter::once(&card), Some("other")).1, 0);
        assert!(read_contacts("empty.vcf", "", &book).is_err());
    }

    #[test]
    fn the_shared_contact_samples_are_stored_as_every_client_stores_them() {
        const DIR: &str = "../sealbook/crates/sealbook-protocol/fixtures/imports";
        let read = |name: &str| {
            let path = format!("{}/{DIR}/{name}", env!("CARGO_MANIFEST_DIR"));
            std::fs::read_to_string(path).expect("fixture")
        };
        let expected: serde_json::Value = serde_json::from_str(&read("expected.json")).unwrap();
        for (name, key) in [("contacts.vcf", "vcf"), ("contacts.csv", "csv")] {
            let file = read_contacts(name, &read(name), "book").unwrap();
            let stored: Vec<serde_json::Value> = file
                .contacts
                .iter()
                .map(|draft| {
                    let raw = contact_write(draft, "2026-10-28T12:00:00.000Z").unwrap();
                    let mut card: serde_json::Value = serde_json::from_str(&raw).unwrap();
                    for stamp in ["created", "updated"] {
                        card.as_object_mut().unwrap().remove(stamp);
                    }
                    card
                })
                .collect();
            assert_eq!(serde_json::Value::Array(stored), expected[key], "{name}");
        }
    }

    fn contacts_vcf<'a>(
        cards: impl Iterator<Item = &'a CoreContact>,
        book: Option<&str>,
    ) -> (String, usize) {
        contacts_export(cards, &[], book, ContactFormat::Vcard, "")
    }

    #[test]
    fn csv_and_json_exports_read_back_through_the_importer() {
        let book = default_address_book_id();
        let file = read_contacts(
            "cards.vcf",
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada Lovelace\r\nEMAIL:ada@example.org\r\nEND:VCARD\r\n",
            &book,
        )
        .unwrap();
        let raw = contact_write(&file.contacts[0], "2026-01-01T00:00:00Z").unwrap();
        let card = contact_parse("one", &raw);
        for (format, name) in [
            (ContactFormat::Csv, "back.csv"),
            (ContactFormat::Json, "back.json"),
        ] {
            let (text, written) = contacts_export(
                std::iter::once(&card),
                &[],
                None,
                format,
                "2026-01-02T00:00:00Z",
            );
            assert_eq!(written, 1);
            let back = read_contacts(name, &text, &book).unwrap();
            assert_eq!(back.contacts[0].name, "Ada Lovelace");
            assert_eq!(back.contacts[0].emails[0].value, "ada@example.org");
        }
    }

    #[test]
    fn the_import_preview_shows_the_tree_and_what_is_new() {
        let import = sealbook_core::bookmark_import(
            "<DL><DT><H3>Work</H3><DL>\
             <DT><H3>Docs</H3><DL><DT><A HREF=\"https://a.example\">a</A></DL>\
             </DL><DT><A HREF=\"https://b.example\">b</A></DL>",
        )
        .unwrap();
        let work = sealbook_core::bookmark_collection_parse(
            "work",
            r#"{"@type":"BookmarkCollection","name":"Work"}"#,
        );
        let default = sealbook_core::default_bookmark_collection_id();
        let rows = |target: Option<&str>, handling: FolderHandling| {
            let options = CoreBookmarkImportOptions {
                depth: handling.depth(),
                ..Default::default()
            };
            let work = std::slice::from_ref(&work);
            bookmark_destinations(&import, work, target, " Mine ", &options)
                .into_iter()
                .map(|row| (row.name, row.depth, row.count, row.new))
                .collect::<Vec<_>>()
        };
        let row = |name: &str, depth, count, new| (name.to_string(), depth, count, new);

        assert_eq!(
            rows(Some(&default), FolderHandling::Keep),
            [
                row("Work", 0, 0, false),
                row("Docs", 1, 1, true),
                row(DEFAULT_BOOKMARK_COLLECTION_NAME, 0, 1, false),
            ]
        );
        assert_eq!(
            rows(None, FolderHandling::TopLevel),
            [row("Mine", 0, 1, true), row("Work", 1, 1, true),]
        );
    }
}
