//! Changes to a card, as pure functions from the card to the draft to write.

use sealbook_core::{
    CoreChannelKind, CoreContact, CoreContactAddress, CoreContactChannel, CoreContactDate,
    CoreContactDateKind, CoreContactDraft, CoreContactProfile, CoreContactSocial, CoreContactWork,
    CoreFoodPolarity, CoreProfileCustom, CoreProfileFood, CoreProfileLifeEvent, CoreProfilePerson,
    CoreProfilePet, CoreProfileRelationship,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Family,
    Friends,
    Colleagues,
}

impl Relation {
    pub fn as_str(self) -> &'static str {
        match self {
            Relation::Family => "Family",
            Relation::Friends => "Friends",
            Relation::Colleagues => "Colleagues",
        }
    }

    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "family" => Some(Relation::Family),
            "friends" => Some(Relation::Friends),
            "colleagues" => Some(Relation::Colleagues),
            _ => None,
        }
    }
}

/// The card without its link to `linked_id`. The caller makes the same change to
/// the other card, as the web does, so neither keeps pointing at the other.
/// `None` when the card has no such link.
fn links_mut(draft: &mut CoreContactDraft, relation: Relation) -> &mut Vec<CoreProfilePerson> {
    let profile = draft.profile.get_or_insert_with(Default::default);
    match relation {
        Relation::Family => &mut profile.family,
        Relation::Friends => &mut profile.friends,
        Relation::Colleagues => &mut profile.colleagues,
    }
}

/// The card with a link to `other` added to the relation, or `None` when it is
/// already there. The other card gets the mirror of this from the caller.
pub fn link(
    card: &CoreContact,
    relation: Relation,
    other: &CoreContact,
) -> Option<CoreContactDraft> {
    let mut draft = card.draft();
    let links = links_mut(&mut draft, relation);
    if links
        .iter()
        .any(|link| link.contact_id.as_deref() == Some(other.id.as_str()))
    {
        return None;
    }
    links.push(CoreProfilePerson {
        name: other.display_name.clone(),
        contact_id: Some(other.id.clone()),
        ..Default::default()
    });
    Some(draft)
}

/// Who a card can be linked to in a relation: everyone not in the trash, except
/// itself and those already linked, by name, narrowed by `search`.
pub fn link_candidates<'a>(
    card: &CoreContact,
    relation: Relation,
    contacts: &[&'a CoreContact],
    search: &str,
) -> Vec<&'a CoreContact> {
    let linked: Vec<&str> = card
        .profile
        .as_ref()
        .map(|profile| match relation {
            Relation::Family => &profile.family,
            Relation::Friends => &profile.friends,
            Relation::Colleagues => &profile.colleagues,
        })
        .into_iter()
        .flatten()
        .filter_map(|link| link.contact_id.as_deref())
        .collect();
    let needle = search.trim().to_lowercase();
    let mut found: Vec<&CoreContact> = contacts
        .iter()
        .copied()
        .filter(|other| {
            other.id != card.id
                && other.trashed_at.is_none()
                && !linked.contains(&other.id.as_str())
                && (needle.is_empty() || other.display_name.to_lowercase().contains(&needle))
        })
        .collect();
    found.sort_by_cached_key(|other| (other.display_name.to_lowercase(), other.id.clone()));
    found
}

pub fn unlink(card: &CoreContact, relation: Relation, linked_id: &str) -> Option<CoreContactDraft> {
    let mut draft = card.draft();
    draft.profile.as_ref()?;
    let links = links_mut(&mut draft, relation);
    let before = links.len();
    links.retain(|link| link.contact_id.as_deref() != Some(linked_id));
    (links.len() != before).then_some(draft)
}

fn text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The parts of a card the detail pane edits in place, one list each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Email,
    Phone,
    Work,
    Address,
    Date,
    Social,
    Interest,
    Music,
    Food,
    Pet,
    Relationship,
    Event,
    Custom,
}

impl Section {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "email" => Some(Section::Email),
            "phone" => Some(Section::Phone),
            "work" => Some(Section::Work),
            "address" => Some(Section::Address),
            "date" => Some(Section::Date),
            "social" => Some(Section::Social),
            "interest" => Some(Section::Interest),
            "music" => Some(Section::Music),
            "food" => Some(Section::Food),
            "pet" => Some(Section::Pet),
            "relationship" => Some(Section::Relationship),
            "event" => Some(Section::Event),
            "custom" => Some(Section::Custom),
            _ => None,
        }
    }
}

/// One edit made on the open card from the detail pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A single-value field: `name`, `nickname`, `pronouns` or `notes`.
    Text {
        field: String,
        value: String,
    },
    /// One field of one entry, such as the `street1` of the second address.
    Entry {
        section: Section,
        index: usize,
        field: String,
        value: String,
    },
    /// A new entry. `first` and `second` are what the add row asked for.
    Add {
        section: Section,
        first: String,
        second: String,
    },
    Remove {
        section: Section,
        index: usize,
    },
    /// Steps an entry's kind (Home, Work, Mobile; Birthday, Anniversary, Custom).
    CycleKind {
        section: Section,
        index: usize,
    },
    /// The photo as a data URI, or none to clear it.
    Avatar(Option<String>),
    /// The address book the card is filed in.
    Book(String),
}

/// Whether `value` is a date the cards store: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
pub fn is_partial_date(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    let digits =
        |part: &str, len: usize| part.len() == len && part.bytes().all(|b| b.is_ascii_digit());
    let number = |part: &str| part.parse::<u32>().unwrap_or(0);
    match parts.as_slice() {
        [year] => digits(year, 4),
        [year, month] => digits(year, 4) && digits(month, 2) && (1..=12).contains(&number(month)),
        [year, month, day] => {
            digits(year, 4)
                && digits(month, 2)
                && digits(day, 2)
                && (1..=12).contains(&number(month))
                && (1..=31).contains(&number(day))
        }
        _ => false,
    }
}

fn check_channel(section: Section, value: &str) -> Result<(), &'static str> {
    if section == Section::Email && !value.is_empty() && !value.contains('@') {
        return Err("That email address needs an @.");
    }
    Ok(())
}

fn check_date(value: &str) -> Result<(), &'static str> {
    if is_partial_date(value) {
        Ok(())
    } else {
        Err("Dates look like 2026, 2026-11 or 2026-11-25.")
    }
}

fn next_channel_kind(kind: CoreChannelKind) -> CoreChannelKind {
    match kind {
        CoreChannelKind::Home => CoreChannelKind::Work,
        CoreChannelKind::Work => CoreChannelKind::Mobile,
        CoreChannelKind::Mobile | CoreChannelKind::Custom => CoreChannelKind::Home,
    }
}

fn next_address_kind(kind: CoreChannelKind) -> CoreChannelKind {
    match kind {
        CoreChannelKind::Home => CoreChannelKind::Work,
        _ => CoreChannelKind::Home,
    }
}

fn next_date_kind(kind: CoreContactDateKind) -> CoreContactDateKind {
    match kind {
        CoreContactDateKind::Birthday => CoreContactDateKind::Anniversary,
        CoreContactDateKind::Anniversary => CoreContactDateKind::Custom,
        CoreContactDateKind::Custom => CoreContactDateKind::Birthday,
    }
}

/// The date kind a typed label stands for: "birthday" and "anniversary" are the
/// stock kinds, anything else is a custom date carrying that label.
fn date_kind_for(label: &str) -> (CoreContactDateKind, Option<String>) {
    match label.trim().to_lowercase().as_str() {
        "" | "birthday" => (CoreContactDateKind::Birthday, None),
        "anniversary" => (CoreContactDateKind::Anniversary, None),
        _ => (CoreContactDateKind::Custom, text(label)),
    }
}

fn channels_mut(
    draft: &mut CoreContactDraft,
    section: Section,
) -> Option<&mut Vec<CoreContactChannel>> {
    match section {
        Section::Email => Some(&mut draft.emails),
        Section::Phone => Some(&mut draft.phones),
        _ => None,
    }
}

fn set_text_field(draft: &mut CoreContactDraft, field: &str, value: &str) -> Result<(), String> {
    match field {
        "name" => {
            if value.trim().is_empty() {
                return Err("Give the contact a name.".into());
            }
            draft.name = value.trim().to_string();
        }
        "nickname" => draft.nickname = text(value),
        "pronouns" => draft.pronouns = text(value),
        // Notes keep their inner spacing; only an all-blank note is dropped.
        "notes" => draft.notes = (!value.trim().is_empty()).then(|| value.trim_end().to_string()),
        "how_we_met" => {
            let profile = draft.profile.get_or_insert_with(Default::default);
            profile.how_we_met = (!value.trim().is_empty()).then(|| value.trim_end().to_string());
        }
        other => return Err(format!("Unknown field {other}.")),
    }
    Ok(())
}

fn profile_mut(draft: &mut CoreContactDraft) -> &mut CoreContactProfile {
    draft.profile.get_or_insert_with(Default::default)
}

/// An optional partial date typed into a profile field: blank clears it.
fn optional_date(value: &str) -> Result<Option<String>, &'static str> {
    if value.is_empty() {
        return Ok(None);
    }
    check_date(value)?;
    Ok(Some(value.to_string()))
}

/// Edits one field of a profile entry; true when the entry is now empty and should go.
fn set_profile_field(
    draft: &mut CoreContactDraft,
    section: Section,
    index: usize,
    field: &str,
    value: &str,
) -> Result<(), String> {
    let missing = || "That entry is gone.".to_string();
    let unknown = |field: &str| format!("Unknown field {field}.");
    let profile = profile_mut(draft);
    match section {
        Section::Interest | Section::Music => {
            let list = if section == Section::Interest {
                &mut profile.interests
            } else {
                &mut profile.music
            };
            let entry = list.get_mut(index).ok_or_else(missing)?;
            if value.is_empty() {
                list.remove(index);
            } else {
                *entry = value.to_string();
            }
        }
        Section::Food => {
            let entry = profile.food.get_mut(index).ok_or_else(missing)?;
            if value.is_empty() {
                profile.food.remove(index);
            } else {
                entry.value = value.to_string();
            }
        }
        Section::Pet => {
            let pet = profile.pets.get_mut(index).ok_or_else(missing)?;
            match field {
                "name" => pet.name = value.to_string(),
                "species" => pet.species = text(value),
                other => return Err(unknown(other)),
            }
            if pet.name.is_empty() && pet.species.is_none() {
                profile.pets.remove(index);
            }
        }
        Section::Relationship => {
            let item = profile.relationships.get_mut(index).ok_or_else(missing)?;
            match field {
                "name" => item.name = value.to_string(),
                "kind" => item.kind = value.to_string(),
                "start" => item.start = optional_date(value)?,
                "end" => {
                    item.end = optional_date(value)?;
                    if item.end.is_some() {
                        item.current = false;
                    }
                }
                other => return Err(unknown(other)),
            }
            if item.name.is_empty() {
                profile.relationships.remove(index);
            }
        }
        Section::Event => {
            let event = profile.timeline.get_mut(index).ok_or_else(missing)?;
            match field {
                "title" => event.title = value.to_string(),
                "date" => event.date = optional_date(value)?,
                "description" => event.description = text(value),
                other => return Err(unknown(other)),
            }
            if event.title.is_empty() {
                profile.timeline.remove(index);
            }
        }
        Section::Custom => {
            let item = profile.custom.get_mut(index).ok_or_else(missing)?;
            match field {
                "title" => item.title = value.to_string(),
                "text" => item.text = value.trim_end().to_string(),
                other => return Err(unknown(other)),
            }
            if item.title.is_empty() && item.text.is_empty() {
                profile.custom.remove(index);
            }
        }
        _ => return Err(unknown(field)),
    }
    Ok(())
}

fn set_entry_field(
    draft: &mut CoreContactDraft,
    section: Section,
    index: usize,
    field: &str,
    value: &str,
) -> Result<(), String> {
    let missing = || "That entry is gone.".to_string();
    let value = if matches!(section, Section::Custom) && field == "text" {
        value
    } else {
        value.trim()
    };
    match section {
        Section::Interest
        | Section::Music
        | Section::Food
        | Section::Pet
        | Section::Relationship
        | Section::Event
        | Section::Custom => set_profile_field(draft, section, index, field, value)?,
        Section::Email | Section::Phone => {
            check_channel(section, value)?;
            let channel = channels_mut(draft, section)
                .and_then(|list| list.get_mut(index))
                .ok_or_else(missing)?;
            match field {
                "value" if value.is_empty() => {
                    channels_mut(draft, section).map(|list| list.remove(index));
                }
                "value" => channel.value = value.to_string(),
                "label" => {
                    channel.kind = CoreChannelKind::Custom;
                    channel.label = text(value);
                }
                other => return Err(format!("Unknown field {other}.")),
            }
        }
        Section::Work => {
            let work = draft.work.get_mut(index).ok_or_else(missing)?;
            match field {
                "organisation" => work.organization = value.to_string(),
                "title" => work.title = text(value),
                other => return Err(format!("Unknown field {other}.")),
            }
            if work.organization.is_empty() && work.title.is_none() {
                draft.work.remove(index);
            }
        }
        Section::Address => {
            let address = draft.addresses.get_mut(index).ok_or_else(missing)?;
            let line = match field {
                "street1" => &mut address.street1,
                "street2" => &mut address.street2,
                "locality" => &mut address.locality,
                "region" => &mut address.region,
                "postcode" => &mut address.postcode,
                "country" => &mut address.country,
                other => return Err(format!("Unknown field {other}.")),
            };
            *line = text(value);
            if address.is_blank() {
                draft.addresses.remove(index);
            }
        }
        Section::Date => {
            let date = draft.dates.get_mut(index).ok_or_else(missing)?;
            match field {
                "value" if value.is_empty() => {
                    draft.dates.remove(index);
                }
                "value" => {
                    check_date(value)?;
                    date.date = value.to_string();
                }
                "label" => date.label = text(value),
                other => return Err(format!("Unknown field {other}.")),
            }
        }
        Section::Social => {
            let social = draft.socials.get_mut(index).ok_or_else(missing)?;
            match field {
                "platform" => social.platform = value.to_string(),
                "handle" => social.handle = value.to_string(),
                other => return Err(format!("Unknown field {other}.")),
            }
            if social.handle.is_empty() {
                draft.socials.remove(index);
            }
        }
    }
    Ok(())
}

fn add_entry(
    draft: &mut CoreContactDraft,
    section: Section,
    first: &str,
    second: &str,
) -> Result<(), String> {
    let (first, second) = (first.trim(), second.trim());
    if first.is_empty() && second.is_empty() {
        return Ok(());
    }
    match section {
        Section::Email | Section::Phone => {
            check_channel(section, first)?;
            let kind = if section == Section::Email {
                CoreChannelKind::Home
            } else {
                CoreChannelKind::Mobile
            };
            if let Some(list) = channels_mut(draft, section) {
                list.push(CoreContactChannel {
                    kind,
                    label: None,
                    value: first.to_string(),
                    extra: None,
                });
            }
        }
        Section::Work => draft.work.push(CoreContactWork {
            organization: first.to_string(),
            title: text(second),
            ..Default::default()
        }),
        Section::Address => draft.addresses.push(CoreContactAddress {
            kind: CoreChannelKind::Home,
            street1: text(first),
            ..Default::default()
        }),
        Section::Date => {
            check_date(second)?;
            let (kind, label) = date_kind_for(first);
            draft.dates.push(CoreContactDate {
                kind,
                label,
                date: second.to_string(),
                extra: None,
            });
        }
        Section::Interest => profile_mut(draft).interests.push(first.to_string()),
        Section::Music => profile_mut(draft).music.push(first.to_string()),
        Section::Food => profile_mut(draft).food.push(CoreProfileFood {
            polarity: if second.eq_ignore_ascii_case("dislike") {
                CoreFoodPolarity::Dislike
            } else {
                CoreFoodPolarity::Like
            },
            value: first.to_string(),
            note: None,
        }),
        Section::Pet => profile_mut(draft).pets.push(CoreProfilePet {
            name: first.to_string(),
            species: text(second),
            note: None,
        }),
        Section::Relationship => {
            if first.is_empty() {
                return Err("A relationship needs a name.".into());
            }
            profile_mut(draft)
                .relationships
                .push(CoreProfileRelationship {
                    name: first.to_string(),
                    kind: second.to_string(),
                    current: true,
                    ..Default::default()
                });
        }
        Section::Event => {
            if first.is_empty() {
                return Err("A life event needs a title.".into());
            }
            let date = optional_date(second)?;
            profile_mut(draft).timeline.push(CoreProfileLifeEvent {
                title: first.to_string(),
                date,
                description: None,
            });
        }
        Section::Custom => {
            if first.is_empty() {
                return Err("A custom section needs a title.".into());
            }
            profile_mut(draft).custom.push(CoreProfileCustom {
                title: first.to_string(),
                text: second.to_string(),
            });
        }
        Section::Social => {
            if second.is_empty() {
                return Err("A social needs a handle.".into());
            }
            draft.socials.push(CoreContactSocial {
                platform: first.to_string(),
                handle: second.to_string(),
                extra: None,
            });
        }
    }
    Ok(())
}

fn remove_entry(draft: &mut CoreContactDraft, section: Section, index: usize) {
    fn drop_at<T>(list: &mut Vec<T>, index: usize) {
        if index < list.len() {
            list.remove(index);
        }
    }
    match section {
        Section::Email => drop_at(&mut draft.emails, index),
        Section::Phone => drop_at(&mut draft.phones, index),
        Section::Work => drop_at(&mut draft.work, index),
        Section::Address => drop_at(&mut draft.addresses, index),
        Section::Date => drop_at(&mut draft.dates, index),
        Section::Social => drop_at(&mut draft.socials, index),
        Section::Interest => drop_at(&mut profile_mut(draft).interests, index),
        Section::Music => drop_at(&mut profile_mut(draft).music, index),
        Section::Food => drop_at(&mut profile_mut(draft).food, index),
        Section::Pet => drop_at(&mut profile_mut(draft).pets, index),
        Section::Relationship => drop_at(&mut profile_mut(draft).relationships, index),
        Section::Event => drop_at(&mut profile_mut(draft).timeline, index),
        Section::Custom => drop_at(&mut profile_mut(draft).custom, index),
    }
}

fn cycle_kind(draft: &mut CoreContactDraft, section: Section, index: usize) {
    match section {
        Section::Email | Section::Phone => {
            if let Some(channel) = channels_mut(draft, section).and_then(|list| list.get_mut(index))
            {
                channel.kind = next_channel_kind(channel.kind);
                channel.label = None;
            }
        }
        Section::Address => {
            if let Some(address) = draft.addresses.get_mut(index) {
                address.kind = next_address_kind(address.kind);
                address.label = None;
            }
        }
        Section::Date => {
            if let Some(date) = draft.dates.get_mut(index) {
                date.kind = next_date_kind(date.kind);
                if date.kind != CoreContactDateKind::Custom {
                    date.label = None;
                }
            }
        }
        Section::Food => {
            if let Some(food) = profile_mut(draft).food.get_mut(index) {
                food.polarity = match food.polarity {
                    CoreFoodPolarity::Like => CoreFoodPolarity::Dislike,
                    CoreFoodPolarity::Dislike => CoreFoodPolarity::Like,
                };
            }
        }
        // A relationship is either ongoing or has an end; ongoing drops the end date.
        Section::Relationship => {
            if let Some(item) = profile_mut(draft).relationships.get_mut(index) {
                item.current = !item.current;
                if item.current {
                    item.end = None;
                }
            }
        }
        _ => {}
    }
}

/// Makes one edit to `draft`, or says why it cannot be made and leaves it as it was.
pub fn apply_change(draft: &mut CoreContactDraft, change: &Change) -> Result<(), String> {
    let mut next = draft.clone();
    match change {
        Change::Text { field, value } => set_text_field(&mut next, field, value)?,
        Change::Entry {
            section,
            index,
            field,
            value,
        } => set_entry_field(&mut next, *section, *index, field, value)?,
        Change::Add {
            section,
            first,
            second,
        } => add_entry(&mut next, *section, first, second)?,
        Change::Remove { section, index } => remove_entry(&mut next, *section, *index),
        Change::CycleKind { section, index } => cycle_kind(&mut next, *section, *index),
        Change::Avatar(uri) => next.avatar = uri.clone(),
        Change::Book(id) => next.address_book_id = id.clone(),
    }
    // Touching a section of a card with no profile must not leave an empty one behind.
    if next
        .profile
        .as_ref()
        .is_some_and(CoreContactProfile::is_empty)
    {
        next.profile = None;
    }
    *draft = next;
    Ok(())
}

/// A card being edited or made in the detail pane. Edits go to the draft; the
/// vault sees nothing until Save, and Cancel drops it.
#[derive(Clone, Debug)]
pub struct Editing {
    pub id: String,
    pub is_new: bool,
    pub draft: CoreContactDraft,
    /// The draft as a card, for the pane to show; kept in step with `draft`.
    pub preview: CoreContact,
}

impl Editing {
    fn from_draft(id: &str, is_new: bool, draft: CoreContactDraft) -> Result<Self, String> {
        let preview = preview_of(id, &draft)?;
        Ok(Self {
            id: id.to_string(),
            is_new,
            draft,
            preview,
        })
    }

    /// Edits the stored card.
    pub fn open(card: &CoreContact) -> Result<Self, String> {
        Self::from_draft(&card.id, false, card.draft())
    }

    /// Makes a new card in `book_id`.
    pub fn create(id: &str, book_id: &str) -> Result<Self, String> {
        let draft = CoreContactDraft {
            address_book_id: book_id.to_string(),
            ..Default::default()
        };
        Self::from_draft(id, true, draft)
    }

    /// Applies one edit to the draft and the preview together, or neither.
    pub fn apply(&mut self, change: &Change) -> Result<(), String> {
        let mut draft = self.draft.clone();
        apply_change(&mut draft, change)?;
        self.preview = preview_of(&self.id, &draft)?;
        self.draft = draft;
        Ok(())
    }

    /// Whether the card may be saved: it needs a name.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.draft.name.trim().is_empty() {
            Err("Give the contact a name.")
        } else {
            Ok(())
        }
    }
}

fn preview_of(id: &str, draft: &CoreContactDraft) -> Result<CoreContact, String> {
    let now = jiff::Timestamp::now().to_string();
    sealbook_core::contact_write(draft, &now)
        .map(|raw| sealbook_core::contact_parse(id, &raw))
        .map_err(|error| error.to_string())
}

/// The card moved into or out of the archive; its book is kept so restoring puts it back.
pub fn archived(card: &CoreContact, archived: bool) -> Option<CoreContactDraft> {
    (card.archived != archived).then(|| {
        let mut draft = card.draft();
        draft.archived = archived;
        draft
    })
}

/// The card moved to another address book, or `None` when it is already there.
pub fn moved_to_book(card: &CoreContact, book_id: &str) -> Option<CoreContactDraft> {
    (card.address_book_id != book_id).then(|| {
        let mut draft = card.draft();
        draft.address_book_id = book_id.to_string();
        draft
    })
}

#[cfg(test)]
mod tests {
    use sealbook_core::contact_parse;
    use serde_json::json;

    use super::*;

    fn card() -> CoreContact {
        contact_parse(
            "owen",
            &json!({
                "@type": "Card", "version": "1.0", "name": {"full": "Owen"},
                "sealbook:profile": {"@type": "Profile", "version": 1,
                    "colleagues": [{"name": "Felix", "contactId": "felix"}, {"name": "Zed", "contactId": "zed"}],
                    "friends": [{"name": "Felix", "contactId": "felix"}]}
            })
            .to_string(),
        )
    }

    #[test]
    fn unlink_removes_only_that_relation_and_person() {
        let draft = unlink(&card(), Relation::Colleagues, "felix").unwrap();
        let profile = draft.profile.unwrap();
        assert_eq!(profile.colleagues.len(), 1);
        assert_eq!(profile.colleagues[0].contact_id.as_deref(), Some("zed"));
        assert_eq!(profile.friends.len(), 1);
    }

    #[test]
    fn unlinking_nothing_is_no_edit() {
        assert!(unlink(&card(), Relation::Family, "felix").is_none());
        assert!(unlink(&card(), Relation::Colleagues, "nobody").is_none());
    }

    fn full_card() -> CoreContact {
        contact_parse(
            "ada",
            &json!({
                "@type": "Card", "version": "1.0", "name": {"full": "Ada"},
                "emails": {"e1": {"address": "ada@old.example", "contexts": {"work": true}}},
                "organizations": {"o1": {"name": "Acme", "titles": {"t1": {"name": "Engineer"}}}}
            })
            .to_string(),
        )
    }

    #[test]
    fn archiving_changes_only_the_flag_and_is_a_no_op_when_already_so() {
        let card = full_card();
        assert!(archived(&card, false).is_none());
        let draft = archived(&card, true).unwrap();
        assert!(draft.archived);
        assert_eq!(draft.name, "Ada");
    }

    fn plain(id: &str, name: &str) -> CoreContact {
        contact_parse(
            id,
            &json!({"@type": "Card", "version": "1.0", "name": {"full": name}}).to_string(),
        )
    }

    #[test]
    fn linking_adds_the_other_card_once() {
        let ada = plain("ada", "Ada");
        let felix = plain("felix", "Felix");
        let draft = link(&ada, Relation::Friends, &felix).unwrap();
        let friends = draft.profile.unwrap().friends;
        assert_eq!(friends.len(), 1);
        assert_eq!(friends[0].contact_id.as_deref(), Some("felix"));
        assert_eq!(friends[0].name, "Felix");

        let linked = contact_parse(
            "ada",
            &sealbook_core::contact_write(
                &link(&ada, Relation::Friends, &felix).unwrap(),
                "2026-01-01T00:00:00Z",
            )
            .unwrap(),
        );
        assert!(link(&linked, Relation::Friends, &felix).is_none());
        assert!(link(&linked, Relation::Family, &felix).is_some());
    }

    #[test]
    fn candidates_leave_out_self_linked_and_trashed_and_follow_the_search() {
        let owen = card();
        let felix = plain("felix", "Felix");
        let zed = plain("zed", "Zed");
        let amy = plain("amy", "Amy");
        let mut gone = plain("gone", "Gone");
        gone.trashed_at = Some("2026-01-01T00:00:00Z".into());
        let all = [&owen, &felix, &zed, &amy, &gone];
        let names = |relation, search| -> Vec<String> {
            link_candidates(&owen, relation, &all, search)
                .iter()
                .map(|c| c.display_name.clone())
                .collect()
        };
        assert_eq!(names(Relation::Family, ""), ["Amy", "Felix", "Zed"]);
        assert_eq!(names(Relation::Colleagues, ""), ["Amy"]);
        assert_eq!(names(Relation::Family, " fE"), ["Felix"]);
    }

    #[test]
    fn relation_kinds_parse() {
        assert_eq!(Relation::parse("friends"), Some(Relation::Friends));
        assert_eq!(Relation::parse("enemies"), None);
    }
    /// The draft one edit of `card` would write, `None` when it changes nothing.
    fn change(card: &CoreContact, edit: &Change) -> Result<Option<CoreContactDraft>, String> {
        let mut draft = card.draft();
        apply_change(&mut draft, edit)?;
        Ok((draft != card.draft()).then_some(draft))
    }

    fn rich_card() -> CoreContact {
        contact_parse(
            "ada",
            &json!({
                "@type": "Card", "version": "1.0", "name": {"full": "Ada"},
                "emails": {"e1": {"address": "ada@old.example"}},
                "phones": {"p1": {"number": "0123", "contexts": {"mobile": true}}}
            })
            .to_string(),
        )
    }

    fn entry(section: Section, index: usize, field: &str, value: &str) -> Change {
        Change::Entry {
            section,
            index,
            field: field.into(),
            value: value.into(),
        }
    }

    fn add(section: Section, first: &str, second: &str) -> Change {
        Change::Add {
            section,
            first: first.into(),
            second: second.into(),
        }
    }

    #[test]
    fn partial_dates_are_year_month_or_day() {
        for good in ["2026", "2026-11", "2026-11-25"] {
            assert!(is_partial_date(good), "{good}");
        }
        for bad in [
            "",
            "26",
            "2026-13",
            "2026-11-32",
            "2026-1-5",
            "tomorrow",
            "2026-11-25-1",
        ] {
            assert!(!is_partial_date(bad), "{bad}");
        }
    }

    #[test]
    fn a_text_edit_sets_trims_and_clears() {
        let card = rich_card();
        let text = |field: &str, value: &str| Change::Text {
            field: field.into(),
            value: value.into(),
        };
        let draft = change(&card, &text("nickname", "  Ad ")).unwrap().unwrap();
        assert_eq!(draft.nickname.as_deref(), Some("Ad"));
        let draft = change(&card, &text("notes", "line one\n\nline two\n"))
            .unwrap()
            .unwrap();
        assert_eq!(draft.notes.as_deref(), Some("line one\n\nline two"));
        assert!(change(&card, &text("name", "  ")).is_err());
        assert!(change(&card, &text("name", "Ada")).unwrap().is_none());
        assert!(change(&card, &text("pronouns", "")).unwrap().is_none());
    }

    #[test]
    fn editing_an_email_keeps_the_others_and_refuses_a_bad_one() {
        let mut draft = rich_card().draft();
        draft.emails.push(CoreContactChannel {
            kind: CoreChannelKind::Work,
            label: None,
            value: "ada@work.example".into(),
            extra: None,
        });
        let card = contact_parse(
            "ada",
            &sealbook_core::contact_write(&draft, "2026-01-01T00:00:00Z").unwrap(),
        );
        let edited = change(&card, &entry(Section::Email, 1, "value", "a@new.example"))
            .unwrap()
            .unwrap();
        assert_eq!(edited.emails[0].value, "ada@old.example");
        assert_eq!(edited.emails[1].value, "a@new.example");
        assert_eq!(edited.emails[1].kind, CoreChannelKind::Work);
        assert!(change(&card, &entry(Section::Email, 1, "value", "nope")).is_err());
        let emptied = change(&card, &entry(Section::Email, 0, "value", " "))
            .unwrap()
            .unwrap();
        assert_eq!(emptied.emails.len(), 1);
        assert_eq!(emptied.emails[0].value, "ada@work.example");
    }

    #[test]
    fn adding_and_removing_entries() {
        let card = rich_card();
        let added = change(&card, &add(Section::Phone, "0999", ""))
            .unwrap()
            .unwrap();
        assert_eq!(added.phones.len(), 2);
        assert_eq!(added.phones[1].kind, CoreChannelKind::Mobile);
        assert!(change(&card, &add(Section::Email, "no-at", "")).is_err());
        assert!(change(&card, &add(Section::Phone, " ", " "))
            .unwrap()
            .is_none());

        let work = change(&card, &add(Section::Work, "Acme", "Engineer"))
            .unwrap()
            .unwrap();
        assert_eq!(work.work[0].organization, "Acme");
        assert_eq!(work.work[0].title.as_deref(), Some("Engineer"));

        let removed = change(
            &card,
            &Change::Remove {
                section: Section::Phone,
                index: 0,
            },
        )
        .unwrap()
        .unwrap();
        assert!(removed.phones.is_empty());
        assert!(change(
            &card,
            &Change::Remove {
                section: Section::Phone,
                index: 5
            }
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn dates_take_a_stock_or_custom_label_and_must_parse() {
        let card = rich_card();
        let birthday = change(&card, &add(Section::Date, "Birthday", "1990-04-02"))
            .unwrap()
            .unwrap();
        assert_eq!(birthday.dates[0].kind, CoreContactDateKind::Birthday);
        assert!(birthday.dates[0].label.is_none());
        let custom = change(&card, &add(Section::Date, "Met", "2019-06"))
            .unwrap()
            .unwrap();
        assert_eq!(custom.dates[0].kind, CoreContactDateKind::Custom);
        assert_eq!(custom.dates[0].label.as_deref(), Some("Met"));
        assert!(change(&card, &add(Section::Date, "Birthday", "April")).is_err());
    }

    #[test]
    fn an_address_drops_out_once_every_line_is_cleared() {
        let card = rich_card();
        let with = change(&card, &add(Section::Address, "1 High St", ""))
            .unwrap()
            .unwrap();
        let card = contact_parse(
            "ada",
            &sealbook_core::contact_write(&with, "2026-01-01T00:00:00Z").unwrap(),
        );
        let city = change(&card, &entry(Section::Address, 0, "locality", "Leeds"))
            .unwrap()
            .unwrap();
        assert_eq!(city.addresses[0].locality.as_deref(), Some("Leeds"));
        assert_eq!(city.addresses[0].street1.as_deref(), Some("1 High St"));
        let cleared = change(&card, &entry(Section::Address, 0, "street1", ""))
            .unwrap()
            .unwrap();
        assert!(cleared.addresses.is_empty());
    }

    #[test]
    fn cycling_a_kind_steps_and_wraps() {
        let card = rich_card();
        let cycle = |card: &CoreContact| {
            change(
                card,
                &Change::CycleKind {
                    section: Section::Email,
                    index: 0,
                },
            )
            .unwrap()
            .unwrap()
        };
        let first = cycle(&card);
        assert_eq!(first.emails[0].kind, CoreChannelKind::Work);
        assert_eq!(
            next_channel_kind(CoreChannelKind::Work),
            CoreChannelKind::Mobile
        );
        assert_eq!(
            next_channel_kind(CoreChannelKind::Mobile),
            CoreChannelKind::Home
        );
        assert_eq!(
            next_date_kind(CoreContactDateKind::Custom),
            CoreContactDateKind::Birthday
        );
    }

    #[test]
    fn profile_entries_add_edit_cycle_and_remove() {
        let card = rich_card();
        let with = |card: &CoreContact, edit: Change| {
            let draft = change(card, &edit).unwrap().unwrap();
            contact_parse(
                "ada",
                &sealbook_core::contact_write(&draft, "2026-01-01T00:00:00Z").unwrap(),
            )
        };
        let card = with(&card, add(Section::Food, "Olives", "dislike"));
        let profile = card.profile.clone().unwrap();
        assert_eq!(profile.food[0].polarity, CoreFoodPolarity::Dislike);
        let card = with(
            &card,
            Change::CycleKind {
                section: Section::Food,
                index: 0,
            },
        );
        assert_eq!(
            card.profile.clone().unwrap().food[0].polarity,
            CoreFoodPolarity::Like
        );

        let card = with(&card, add(Section::Relationship, "Sam", "Partner"));
        assert!(card.profile.clone().unwrap().relationships[0].current);
        let card = with(&card, entry(Section::Relationship, 0, "end", "2020-05"));
        let item = card.profile.clone().unwrap().relationships[0].clone();
        assert_eq!(item.end.as_deref(), Some("2020-05"));
        assert!(!item.current);
        assert!(change(&card, &entry(Section::Relationship, 0, "start", "soon")).is_err());

        let card = with(&card, add(Section::Event, "Moved to Leeds", "2019"));
        assert_eq!(
            card.profile.clone().unwrap().timeline[0].date.as_deref(),
            Some("2019")
        );
        let card = with(&card, add(Section::Pet, "Rex", "dog"));
        let card = with(&card, add(Section::Interest, "Chess", ""));
        let card = with(&card, add(Section::Custom, "Allergies", "Nuts"));
        let card = with(
            &card,
            Change::Text {
                field: "how_we_met".into(),
                value: "At uni".into(),
            },
        );
        let profile = card.profile.clone().unwrap();
        assert_eq!(profile.how_we_met.as_deref(), Some("At uni"));
        assert_eq!(profile.interests, ["Chess"]);
        assert_eq!(profile.pets[0].species.as_deref(), Some("dog"));
        assert_eq!(profile.custom[0].text, "Nuts");

        let card = with(&card, entry(Section::Interest, 0, "value", ""));
        assert!(card.profile.unwrap().interests.is_empty());
    }

    #[test]
    fn touching_a_missing_profile_does_not_invent_one() {
        let card = rich_card();
        assert!(change(
            &card,
            &Change::Remove {
                section: Section::Pet,
                index: 0
            }
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn an_editing_session_keeps_draft_and_preview_together_and_refuses_bad_edits() {
        let mut session = Editing::create("new", "home").unwrap();
        assert!(session.validate().is_err());
        let text = |field: &str, value: &str| Change::Text {
            field: field.into(),
            value: value.into(),
        };
        session.apply(&text("name", " Grace ")).unwrap();
        session
            .apply(&add(Section::Email, "g@example.com", ""))
            .unwrap();
        assert!(session.validate().is_ok());
        assert_eq!(session.preview.name, "Grace");
        assert_eq!(session.preview.emails[0].value, "g@example.com");
        assert_eq!(session.preview.address_book_id, "home");

        let before = session.draft.clone();
        assert!(session.apply(&add(Section::Email, "nope", "")).is_err());
        assert_eq!(session.draft, before);

        session.apply(&Change::Book("work".into())).unwrap();
        session
            .apply(&Change::Avatar(Some("data:image/png;base64,AA==".into())))
            .unwrap();
        assert_eq!(session.draft.address_book_id, "work");
        assert!(session.preview.avatar.is_some());
        session.apply(&Change::Avatar(None)).unwrap();
        assert!(session.preview.avatar.is_none());
    }

    #[test]
    fn opening_a_card_starts_from_its_own_draft() {
        let card = rich_card();
        let session = Editing::open(&card).unwrap();
        assert!(!session.is_new);
        assert_eq!(session.draft, card.draft());
    }

    #[test]
    fn socials_need_a_handle_and_disappear_without_one() {
        let card = rich_card();
        assert!(change(&card, &add(Section::Social, "Mastodon", "")).is_err());
        let added = change(&card, &add(Section::Social, "Mastodon", "@ada"))
            .unwrap()
            .unwrap();
        assert_eq!(added.socials[0].platform, "Mastodon");
    }
}
