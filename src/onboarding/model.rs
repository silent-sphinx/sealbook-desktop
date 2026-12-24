use std::collections::BTreeMap;

use sealbook_client::{
    DEFAULT_ADDRESS_BOOK_NAME, DEFAULT_BOOKMARK_COLLECTION_NAME, DEFAULT_CALENDAR_NAME,
    DEFAULT_NOTEBOOK_NAME, DEFAULT_TASK_LIST_NAME,
};
use sealbook_core::{
    normalize_display_name, settings_with_feature, CoreAccountSettings, DEFAULT_DRIVE_FOLDER_NAME,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Welcome,
    Features,
    Contacts,
    Containers,
    Import,
    Clients,
}

/// What the setup says about one feature.
pub struct FeatureCopy {
    pub key: &'static str,
    pub blurb: &'static str,
    pub containers: &'static str,
    pub singular: &'static str,
    article: &'static str,
    /// The container every account already has.
    existing: &'static str,
    pub example: &'static str,
    pub import: &'static str,
}

impl FeatureCopy {
    pub fn existing_note(&self) -> String {
        format!("You already have \"{}\".", self.existing)
    }

    pub fn add_label(&self, held: usize) -> String {
        let which = if held == 0 { self.article } else { "another" };
        format!("Add {which} {}", self.singular)
    }
}

const COPY: [FeatureCopy; 7] = [
    FeatureCopy {
        key: "contacts",
        blurb: "Address books, with names, numbers, emails, addresses and dates.",
        containers: "Address books",
        singular: "address book",
        article: "an",
        existing: DEFAULT_ADDRESS_BOOK_NAME,
        example: "Family",
        import: "Accepts vCard (.vcf), CSV, or a Sealbook JSON backup. Google Contacts, iCloud and Outlook all export one of these.",
    },
    FeatureCopy {
        key: "calendar",
        blurb: "Calendars and events, including repeating ones.",
        containers: "Calendars",
        singular: "calendar",
        article: "a",
        existing: DEFAULT_CALENDAR_NAME,
        example: "Personal",
        import: "Accepts iCalendar (.ics) or a Sealbook JSON backup. Google Calendar and Apple Calendar both export .ics.",
    },
    FeatureCopy {
        key: "notes",
        blurb: "Notebooks of Markdown notes.",
        containers: "Notebooks",
        singular: "notebook",
        article: "a",
        existing: DEFAULT_NOTEBOOK_NAME,
        example: "Journal",
        import: "Accepts Markdown (.md, .txt) or a Sealbook JSON backup. Obsidian, Bear and Logseq keep their notes as Markdown already.",
    },
    FeatureCopy {
        key: "bookmarks",
        blurb: "Saved links, filed into collections that nest.",
        containers: "Collections",
        singular: "collection",
        article: "a",
        existing: DEFAULT_BOOKMARK_COLLECTION_NAME,
        example: "Reading list",
        import: "Accepts the HTML file a browser exports, or a Sealbook JSON backup.",
    },
    FeatureCopy {
        key: "drive",
        blurb: "Files and photos in folders, encrypted before they leave this device.",
        containers: "Folders",
        singular: "folder",
        article: "a",
        existing: DEFAULT_DRIVE_FOLDER_NAME,
        example: "Receipts",
        import: "",
    },
    FeatureCopy {
        key: "tasks",
        blurb: "To-dos with due dates, repeats and subtasks, in lists that nest.",
        containers: "Task lists",
        singular: "task list",
        article: "a",
        existing: DEFAULT_TASK_LIST_NAME,
        example: "Groceries",
        import: "Accepts a Sealbook JSON backup or a JSON list of tasks.",
    },
    // Imported from the Messages screen, and has nothing to set up first.
    FeatureCopy {
        key: "chats",
        blurb: "A read-only archive of chats exported from other apps, linked to your contacts.",
        containers: "",
        singular: "",
        article: "",
        existing: "",
        example: "",
        import: "",
    },
];

pub fn copy(key: &str) -> Option<&'static FeatureCopy> {
    COPY.iter().find(|copy| copy.key == key)
}

/// The choices made so far. Nothing is written until the last step.
#[derive(Clone, Debug)]
pub struct Draft {
    pub settings: CoreAccountSettings,
    names: BTreeMap<&'static str, Vec<String>>,
}

impl Draft {
    pub fn new(settings: CoreAccountSettings) -> Self {
        Self {
            settings,
            names: BTreeMap::new(),
        }
    }

    /// The enabled features, in the account's order.
    pub fn enabled(&self) -> impl Iterator<Item = &'static FeatureCopy> + '_ {
        self.settings
            .features
            .iter()
            .filter(|flag| flag.enabled)
            .filter_map(|flag| copy(&flag.key))
    }

    pub fn set_feature(&mut self, key: &str, enabled: bool) {
        self.settings = settings_with_feature(&self.settings, key, enabled);
    }

    pub fn set_display_name(&mut self, name: &str) {
        self.settings.display_name = normalize_display_name(name);
    }

    pub fn set_detailed(&mut self, detailed: bool) {
        self.settings.contact_mode = if detailed { "detailed" } else { "basic" }.into();
    }

    pub fn names(&self, key: &str) -> &[String] {
        self.names.get(key).map_or(&[], Vec::as_slice)
    }

    pub fn add_name(&mut self, key: &str) {
        if let Some(copy) = copy(key) {
            self.names.entry(copy.key).or_default().push(String::new());
        }
    }

    pub fn set_name(&mut self, key: &str, at: usize, name: &str) {
        if let Some(slot) = self.names.get_mut(key).and_then(|names| names.get_mut(at)) {
            *slot = name.into();
        }
    }

    pub fn remove_name(&mut self, key: &str, at: usize) {
        if let Some(names) = self.names.get_mut(key) {
            if at < names.len() {
                names.remove(at);
            }
        }
    }

    pub fn steps(&self) -> Vec<Step> {
        let mut steps = vec![Step::Welcome, Step::Features];
        if self.settings.is_enabled("contacts") {
            steps.push(Step::Contacts);
        }
        steps.extend([Step::Containers, Step::Import, Step::Clients]);
        steps
    }

    /// The containers to create, as (feature, name). Blank names, repeats and a
    /// second copy of a default are dropped, as is anything typed for a feature
    /// that was turned off afterwards.
    pub fn containers(&self) -> Vec<(&'static str, String)> {
        let mut planned = Vec::new();
        for copy in self.enabled() {
            let mut seen = vec![copy.existing.to_lowercase()];
            for name in self.names(copy.key) {
                let name = name.trim();
                let folded = name.to_lowercase();
                if !name.is_empty() && !seen.contains(&folded) {
                    seen.push(folded);
                    planned.push((copy.key, name.to_string()));
                }
            }
        }
        planned
    }
}

#[cfg(test)]
mod tests {
    use sealbook_core::settings_parse;

    use super::*;

    fn draft() -> Draft {
        Draft::new(settings_parse(""))
    }

    fn named(draft: &mut Draft, key: &str, names: &[&str]) {
        for (at, name) in names.iter().enumerate() {
            draft.add_name(key);
            draft.set_name(key, at, name);
        }
    }

    #[test]
    fn every_feature_has_its_wording() {
        let draft = draft();
        assert_eq!(draft.enabled().count(), draft.settings.features.len());
    }

    #[test]
    fn contact_detail_is_asked_only_while_contacts_is_on() {
        let mut draft = draft();
        assert_eq!(draft.steps().first(), Some(&Step::Welcome));
        assert_eq!(draft.steps().last(), Some(&Step::Clients));
        assert!(draft.steps().contains(&Step::Contacts));
        draft.set_feature("contacts", false);
        assert!(!draft.steps().contains(&Step::Contacts));
    }

    #[test]
    fn an_untouched_draft_creates_nothing() {
        assert!(draft().containers().is_empty());
    }

    #[test]
    fn blanks_repeats_and_defaults_are_dropped() {
        let mut draft = draft();
        let shadow = DEFAULT_ADDRESS_BOOK_NAME.to_uppercase();
        named(
            &mut draft,
            "contacts",
            &["  Family  ", "", "   ", "family", &shadow, "Work"],
        );
        assert_eq!(
            draft.containers(),
            [("contacts", "Family".into()), ("contacts", "Work".into())]
        );
    }

    #[test]
    fn a_feature_turned_off_creates_nothing() {
        let mut draft = draft();
        named(&mut draft, "calendar", &["Shared"]);
        named(&mut draft, "tasks", &["Groceries"]);
        draft.set_feature("calendar", false);
        assert_eq!(draft.containers(), [("tasks", "Groceries".into())]);
    }

    #[test]
    fn the_last_feature_stays_on() {
        let mut draft = draft();
        for key in [
            "contacts",
            "calendar",
            "notes",
            "bookmarks",
            "drive",
            "tasks",
            "chats",
        ] {
            draft.set_feature(key, false);
        }
        assert_eq!(draft.enabled().count(), 1);
    }

    #[test]
    fn a_name_is_optional_and_can_be_taken_back() {
        let mut draft = draft();
        assert_eq!(draft.settings.display_name, None);
        draft.set_display_name(" Ada ");
        assert_eq!(draft.settings.display_name.as_deref(), Some("Ada"));
        draft.set_display_name(" ");
        assert_eq!(draft.settings.display_name, None);
    }

    #[test]
    fn rows_can_be_removed() {
        let mut draft = draft();
        named(&mut draft, "notes", &["Journal", "Recipes"]);
        draft.remove_name("notes", 0);
        draft.remove_name("notes", 5);
        assert_eq!(draft.names("notes"), ["Recipes"]);
    }
}
