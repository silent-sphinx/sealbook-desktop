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

/// The parts of a card the contact form lists, one list each.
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

/// One edit made in the contact form. The draft keeps what was typed, blank rows
/// included, so a field being cleared to retype does not vanish; [`Editing::finish`]
/// tidies and checks it on Save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A single-value field: `name`, `nickname`, `pronouns`, `notes` or `how_we_met`.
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
    /// A new entry at the end of the section, blank unless `first` and `second`
    /// fill in its leading fields.
    Add {
        section: Section,
        first: String,
        second: String,
    },
    Remove {
        section: Section,
        index: usize,
    },
    /// An entry's kind as the form's dropdown names it: `home`, `work`, `mobile`
    /// or `custom` for emails, phones and addresses; `birthday`, `anniversary` or
    /// `custom` for dates; `like` or `dislike` for food.
    Kind {
        section: Section,
        index: usize,
        kind: String,
    },
    /// Marks a workplace, address or relationship as still going on, which
    /// drops its end date, or as finished.
    ToggleCurrent {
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

/// Whether `value` is a day and month with no year, `--MM-DD`, as a birthday
/// kept without its year is stored. 29 February counts, as it comes round in
/// some years.
pub fn is_yearless_date(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("--") else {
        return false;
    };
    let digits = |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
    let Some((month, day)) = rest.split_once('-') else {
        return false;
    };
    digits(month)
        && digits(day)
        && jiff::civil::Date::new(2000, month.parse().unwrap_or(0), day.parse().unwrap_or(0))
            .is_ok()
}

/// What was typed into an optional field: nothing at all is none.
fn typed(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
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

fn channel_kind(kind: &str) -> Option<CoreChannelKind> {
    match kind {
        "home" => Some(CoreChannelKind::Home),
        "work" => Some(CoreChannelKind::Work),
        "mobile" => Some(CoreChannelKind::Mobile),
        "custom" => Some(CoreChannelKind::Custom),
        _ => None,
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

fn profile_mut(draft: &mut CoreContactDraft) -> &mut CoreContactProfile {
    draft.profile.get_or_insert_with(Default::default)
}

fn unknown(field: &str) -> String {
    format!("Unknown field {field}.")
}

fn missing() -> String {
    "That entry is gone.".into()
}

fn set_text_field(draft: &mut CoreContactDraft, field: &str, value: &str) -> Result<(), String> {
    match field {
        "name" => draft.name = value.to_string(),
        "nickname" => draft.nickname = typed(value),
        "pronouns" => draft.pronouns = typed(value),
        "notes" => draft.notes = typed(value),
        "how_we_met" => profile_mut(draft).how_we_met = typed(value),
        other => return Err(unknown(other)),
    }
    Ok(())
}

/// Sets an end date, which finishes an entry that was marked as ongoing.
fn set_end(end: &mut Option<String>, current: &mut bool, value: &str) {
    *end = typed(value);
    if end.is_some() {
        *current = false;
    }
}

fn set_profile_field(
    profile: &mut CoreContactProfile,
    section: Section,
    index: usize,
    field: &str,
    value: &str,
) -> Result<(), String> {
    match section {
        Section::Interest | Section::Music => {
            let list = if section == Section::Interest {
                &mut profile.interests
            } else {
                &mut profile.music
            };
            *list.get_mut(index).ok_or_else(missing)? = value.to_string();
        }
        Section::Food => {
            profile.food.get_mut(index).ok_or_else(missing)?.value = value.to_string();
        }
        Section::Pet => {
            let pet = profile.pets.get_mut(index).ok_or_else(missing)?;
            match field {
                "name" => pet.name = value.to_string(),
                "species" => pet.species = typed(value),
                "note" => pet.note = typed(value),
                other => return Err(unknown(other)),
            }
        }
        Section::Relationship => {
            let item = profile.relationships.get_mut(index).ok_or_else(missing)?;
            match field {
                "name" => item.name = value.to_string(),
                "kind" => item.kind = value.to_string(),
                "start" => item.start = typed(value),
                "end" => set_end(&mut item.end, &mut item.current, value),
                other => return Err(unknown(other)),
            }
        }
        Section::Event => {
            let event = profile.timeline.get_mut(index).ok_or_else(missing)?;
            match field {
                "title" => event.title = value.to_string(),
                "date" => event.date = typed(value),
                "description" => event.description = typed(value),
                other => return Err(unknown(other)),
            }
        }
        Section::Custom => {
            let item = profile.custom.get_mut(index).ok_or_else(missing)?;
            match field {
                "title" => item.title = value.to_string(),
                "text" => item.text = value.to_string(),
                other => return Err(unknown(other)),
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
    match section {
        Section::Interest
        | Section::Music
        | Section::Food
        | Section::Pet
        | Section::Relationship
        | Section::Event
        | Section::Custom => set_profile_field(profile_mut(draft), section, index, field, value)?,
        Section::Email | Section::Phone => {
            let channel = channels_mut(draft, section)
                .and_then(|list| list.get_mut(index))
                .ok_or_else(missing)?;
            match field {
                "value" => channel.value = value.to_string(),
                "label" => channel.label = typed(value),
                other => return Err(unknown(other)),
            }
        }
        Section::Work => {
            let work = draft.work.get_mut(index).ok_or_else(missing)?;
            match field {
                "organisation" => work.organization = value.to_string(),
                "title" => work.title = typed(value),
                "note" => work.note = typed(value),
                "start" => work.start = typed(value),
                "end" => set_end(&mut work.end, &mut work.current, value),
                other => return Err(unknown(other)),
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
                "label" => &mut address.label,
                "start" => &mut address.start,
                "end" => {
                    set_end(&mut address.end, &mut address.current, value);
                    return Ok(());
                }
                other => return Err(unknown(other)),
            };
            *line = typed(value);
        }
        Section::Date => {
            let date = draft.dates.get_mut(index).ok_or_else(missing)?;
            match field {
                "value" => date.date = value.to_string(),
                "label" => date.label = typed(value),
                other => return Err(unknown(other)),
            }
        }
        Section::Social => {
            let social = draft.socials.get_mut(index).ok_or_else(missing)?;
            match field {
                "platform" => social.platform = value.to_string(),
                "handle" => social.handle = value.to_string(),
                other => return Err(unknown(other)),
            }
        }
    }
    Ok(())
}

fn add_entry(draft: &mut CoreContactDraft, section: Section, first: &str, second: &str) {
    let channel = |kind| CoreContactChannel {
        kind,
        label: None,
        value: first.to_string(),
        extra: None,
    };
    match section {
        Section::Email => draft.emails.push(channel(CoreChannelKind::Home)),
        Section::Phone => draft.phones.push(channel(CoreChannelKind::Mobile)),
        Section::Work => draft.work.push(CoreContactWork {
            organization: first.to_string(),
            title: typed(second),
            ..Default::default()
        }),
        // The first address is home and the rest work, as on the web.
        Section::Address => {
            let kind = if draft.addresses.is_empty() {
                CoreChannelKind::Home
            } else {
                CoreChannelKind::Work
            };
            draft.addresses.push(CoreContactAddress {
                kind,
                street1: typed(first),
                ..Default::default()
            });
        }
        Section::Date => {
            let (kind, label) = date_kind_for(first);
            draft.dates.push(CoreContactDate {
                kind,
                label,
                date: second.to_string(),
                extra: None,
            });
        }
        Section::Social => draft.socials.push(CoreContactSocial {
            platform: first.to_string(),
            handle: second.to_string(),
            extra: None,
        }),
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
            species: typed(second),
            note: None,
        }),
        Section::Relationship => profile_mut(draft)
            .relationships
            .push(CoreProfileRelationship {
                name: first.to_string(),
                kind: second.to_string(),
                current: true,
                ..Default::default()
            }),
        Section::Event => profile_mut(draft).timeline.push(CoreProfileLifeEvent {
            title: first.to_string(),
            date: typed(second),
            description: None,
        }),
        Section::Custom => profile_mut(draft).custom.push(CoreProfileCustom {
            title: first.to_string(),
            text: second.to_string(),
        }),
    }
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

/// A custom label belongs to the custom kind only, so leaving it drops the label.
fn set_kind(
    draft: &mut CoreContactDraft,
    section: Section,
    index: usize,
    kind: &str,
) -> Result<(), String> {
    let refused = || format!("Unknown kind {kind}.");
    match section {
        Section::Email | Section::Phone => {
            let kind = channel_kind(kind).ok_or_else(refused)?;
            let channel = channels_mut(draft, section)
                .and_then(|list| list.get_mut(index))
                .ok_or_else(missing)?;
            channel.kind = kind;
            if kind != CoreChannelKind::Custom {
                channel.label = None;
            }
        }
        Section::Address => {
            let kind = channel_kind(kind)
                .filter(|kind| *kind != CoreChannelKind::Mobile)
                .ok_or_else(refused)?;
            let address = draft.addresses.get_mut(index).ok_or_else(missing)?;
            address.kind = kind;
            if kind != CoreChannelKind::Custom {
                address.label = None;
            }
        }
        Section::Date => {
            let kind = match kind {
                "birthday" => CoreContactDateKind::Birthday,
                "anniversary" => CoreContactDateKind::Anniversary,
                "custom" => CoreContactDateKind::Custom,
                _ => return Err(refused()),
            };
            let date = draft.dates.get_mut(index).ok_or_else(missing)?;
            date.kind = kind;
            if kind != CoreContactDateKind::Custom {
                date.label = None;
            }
        }
        Section::Food => {
            let polarity = match kind {
                "like" => CoreFoodPolarity::Like,
                "dislike" => CoreFoodPolarity::Dislike,
                _ => return Err(refused()),
            };
            profile_mut(draft)
                .food
                .get_mut(index)
                .ok_or_else(missing)?
                .polarity = polarity;
        }
        _ => return Err(refused()),
    }
    Ok(())
}

/// An entry is either ongoing or has an end; ongoing drops the end date.
fn toggle_current(draft: &mut CoreContactDraft, section: Section, index: usize) {
    fn flip(current: &mut bool, end: &mut Option<String>) {
        *current = !*current;
        if *current {
            *end = None;
        }
    }
    match section {
        Section::Work => {
            if let Some(work) = draft.work.get_mut(index) {
                flip(&mut work.current, &mut work.end);
            }
        }
        Section::Address => {
            if let Some(address) = draft.addresses.get_mut(index) {
                flip(&mut address.current, &mut address.end);
            }
        }
        Section::Relationship => {
            if let Some(item) = draft
                .profile
                .as_mut()
                .and_then(|profile| profile.relationships.get_mut(index))
            {
                flip(&mut item.current, &mut item.end);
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
        } => add_entry(&mut next, *section, first, second),
        Change::Remove { section, index } => remove_entry(&mut next, *section, *index),
        Change::Kind {
            section,
            index,
            kind,
        } => set_kind(&mut next, *section, *index, kind)?,
        Change::ToggleCurrent { section, index } => toggle_current(&mut next, *section, *index),
        Change::Avatar(uri) => next.avatar = uri.clone(),
        Change::Book(id) => next.address_book_id = id.clone(),
    }
    *draft = next;
    Ok(())
}

/// Trims an optional field, dropping one left blank.
fn tidy(value: &mut Option<String>) {
    *value = value.as_deref().and_then(text);
}

/// Prose keeps its inner spacing; only trailing space goes, and an all-blank text.
fn tidy_prose(value: &mut Option<String>) {
    *value = value
        .as_deref()
        .filter(|prose| !prose.trim().is_empty())
        .map(|prose| prose.trim_end().to_string());
}

fn trim(value: &mut String) {
    *value = value.trim().to_string();
}

/// The draft as Save writes it: every value trimmed, every blank entry dropped,
/// and an empty profile not written at all.
fn tidied(mut draft: CoreContactDraft) -> CoreContactDraft {
    trim(&mut draft.name);
    tidy(&mut draft.nickname);
    tidy(&mut draft.pronouns);
    tidy_prose(&mut draft.notes);
    for channels in [&mut draft.emails, &mut draft.phones] {
        for channel in channels.iter_mut() {
            trim(&mut channel.value);
            tidy(&mut channel.label);
            if channel.kind != CoreChannelKind::Custom {
                channel.label = None;
            }
        }
        channels.retain(|channel| !channel.value.is_empty());
    }
    for work in &mut draft.work {
        trim(&mut work.organization);
        for field in [
            &mut work.title,
            &mut work.note,
            &mut work.start,
            &mut work.end,
        ] {
            tidy(field);
        }
    }
    draft
        .work
        .retain(|work| !work.organization.is_empty() || work.title.is_some());
    for address in &mut draft.addresses {
        for field in [
            &mut address.street1,
            &mut address.street2,
            &mut address.locality,
            &mut address.region,
            &mut address.postcode,
            &mut address.country,
            &mut address.label,
            &mut address.start,
            &mut address.end,
        ] {
            tidy(field);
        }
        if address.kind != CoreChannelKind::Custom {
            address.label = None;
        }
    }
    draft.addresses.retain(|address| !address.is_blank());
    for date in &mut draft.dates {
        trim(&mut date.date);
        tidy(&mut date.label);
    }
    draft.dates.retain(|date| !date.date.is_empty());
    for social in &mut draft.socials {
        trim(&mut social.platform);
        trim(&mut social.handle);
    }
    draft.socials.retain(|social| !social.handle.is_empty());
    if let Some(profile) = &mut draft.profile {
        tidy_prose(&mut profile.how_we_met);
        for list in [&mut profile.interests, &mut profile.music] {
            list.iter_mut().for_each(trim);
            list.retain(|value| !value.is_empty());
        }
        profile
            .food
            .iter_mut()
            .for_each(|food| trim(&mut food.value));
        profile.food.retain(|food| !food.value.is_empty());
        for pet in &mut profile.pets {
            trim(&mut pet.name);
            tidy(&mut pet.species);
            tidy(&mut pet.note);
        }
        profile
            .pets
            .retain(|pet| !pet.name.is_empty() || pet.species.is_some());
        for item in &mut profile.relationships {
            trim(&mut item.name);
            trim(&mut item.kind);
            tidy(&mut item.start);
            tidy(&mut item.end);
        }
        profile.relationships.retain(|item| !item.name.is_empty());
        for event in &mut profile.timeline {
            trim(&mut event.title);
            tidy(&mut event.date);
            tidy_prose(&mut event.description);
        }
        profile.timeline.retain(|event| !event.title.is_empty());
        for item in &mut profile.custom {
            trim(&mut item.title);
            item.text = item.text.trim_end().to_string();
        }
        profile
            .custom
            .retain(|item| !item.title.is_empty() || !item.text.trim().is_empty());
        if profile.is_empty() {
            draft.profile = None;
        }
    }
    draft
}

/// Why a tidied draft cannot be saved, naming the first value at fault.
fn check(draft: &CoreContactDraft) -> Result<(), String> {
    if draft.name.is_empty() {
        return Err("Give the contact a name.".into());
    }
    if let Some(email) = draft.emails.iter().find(|email| !email.value.contains('@')) {
        return Err(format!(
            "\u{201c}{}\u{201d} needs an @ to be an email address.",
            email.value
        ));
    }
    Ok(())
}

/// A card being edited or made in the detail pane. Edits go to the draft; the
/// vault sees nothing until Save, and Cancel drops it.
#[derive(Clone, Debug)]
pub struct Editing {
    pub id: String,
    pub is_new: bool,
    pub draft: CoreContactDraft,
    /// The draft as a card, blank rows and all, for the pane to lay the form out from.
    pub preview: CoreContact,
}

impl Editing {
    fn from_draft(id: &str, is_new: bool, draft: CoreContactDraft) -> Self {
        let preview = preview_of(id, &draft);
        Self {
            id: id.to_string(),
            is_new,
            draft,
            preview,
        }
    }

    /// Edits the stored card.
    pub fn open(card: &CoreContact) -> Self {
        Self::from_draft(&card.id, false, card.draft())
    }

    /// A draft kept from an earlier session, as it was typed.
    pub fn restore(id: &str, is_new: bool, draft: CoreContactDraft) -> Self {
        Self::from_draft(id, is_new, draft)
    }

    /// Makes a new card in `book_id`.
    pub fn create(id: &str, book_id: &str) -> Self {
        let draft = CoreContactDraft {
            address_book_id: book_id.to_string(),
            ..Default::default()
        };
        Self::from_draft(id, true, draft)
    }

    /// Applies one edit to the draft and the preview together, or neither.
    pub fn apply(&mut self, change: &Change) -> Result<(), String> {
        apply_change(&mut self.draft, change)?;
        self.preview = preview_of(&self.id, &self.draft);
        Ok(())
    }

    /// The draft to write, tidied, or why it cannot be saved yet.
    pub fn finish(&self) -> Result<CoreContactDraft, String> {
        let draft = tidied(self.draft.clone());
        check(&draft)?;
        Ok(draft)
    }
}

/// The draft as a card without a write and read back, which would drop the
/// blank rows the form is showing.
fn preview_of(id: &str, draft: &CoreContactDraft) -> CoreContact {
    let name = draft.name.trim();
    CoreContact {
        id: id.to_string(),
        name: draft.name.clone(),
        display_name: if name.is_empty() {
            "New contact".into()
        } else {
            name.to_string()
        },
        nickname: draft.nickname.clone(),
        pronouns: draft.pronouns.clone(),
        emails: draft.emails.clone(),
        phones: draft.phones.clone(),
        addresses: draft.addresses.clone(),
        work: draft.work.clone(),
        dates: draft.dates.clone(),
        socials: draft.socials.clone(),
        notes: draft.notes.clone(),
        avatar: draft.avatar.clone(),
        profile: draft.profile.clone(),
        attachments: draft.attachments.clone(),
        address_book_id: draft.address_book_id.clone(),
        archived: draft.archived,
        created_at: draft.created_at.clone(),
        updated_at: None,
        trashed_at: None,
        readable: true,
        raw: draft.raw.clone().unwrap_or_default(),
    }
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

    fn text(field: &str, value: &str) -> Change {
        Change::Text {
            field: field.into(),
            value: value.into(),
        }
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

    fn kind(section: Section, index: usize, kind: &str) -> Change {
        Change::Kind {
            section,
            index,
            kind: kind.into(),
        }
    }

    fn session(changes: &[Change]) -> Editing {
        let mut session = Editing::open(&rich_card());
        for change in changes {
            session.apply(change).unwrap();
        }
        session
    }

    #[test]
    fn a_date_with_no_year_is_month_and_day_in_the_form_a_vcard_import_leaves() {
        for good in ["--11-25", "--02-29", "--01-01"] {
            assert!(is_yearless_date(good), "{good}");
            assert!(!is_partial_date(good), "{good}");
        }
        for bad in [
            "",
            "--1125",
            "--13-01",
            "--02-30",
            "--11-5",
            "2026-11-25",
            "--11-25-1",
        ] {
            assert!(!is_yearless_date(bad), "{bad}");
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
    fn dates_another_client_wrote_as_words_do_not_block_a_save() {
        let words = "August 2024";
        let session = session(&[
            add(Section::Date, "birthday", words),
            add(Section::Event, "Moved", words),
            add(Section::Work, "Acme", ""),
            entry(Section::Work, 0, "start", words),
            text("nickname", "Ad"),
        ]);
        let draft = session.finish().unwrap();
        let raw = sealbook_core::contact_write(&draft, "2026-11-26T00:00:00Z").unwrap();
        let saved = contact_parse("ada", &raw);
        assert_eq!(saved.dates.last().unwrap().date, words);
        assert_eq!(saved.work[0].start.as_deref(), Some(words));
        let events = saved.profile.unwrap().timeline;
        assert_eq!(events.last().unwrap().date.as_deref(), Some(words));
    }

    #[test]
    fn typing_keeps_what_was_typed_and_save_trims_it() {
        let session = session(&[
            text("nickname", "  Ad "),
            text("notes", "line one\n\nline two\n"),
            text("pronouns", ""),
        ]);
        assert_eq!(session.draft.nickname.as_deref(), Some("  Ad "));
        assert_eq!(session.draft.pronouns, None);
        let saved = session.finish().unwrap();
        assert_eq!(saved.nickname.as_deref(), Some("Ad"));
        assert_eq!(saved.notes.as_deref(), Some("line one\n\nline two"));
    }

    #[test]
    fn a_cleared_name_is_kept_while_typing_and_refused_on_save() {
        let mut session = session(&[text("name", "  ")]);
        assert_eq!(session.draft.name, "  ");
        assert_eq!(session.preview.display_name, "New contact");
        assert_eq!(session.finish().unwrap_err(), "Give the contact a name.");
        session.apply(&text("name", " Grace ")).unwrap();
        assert_eq!(session.finish().unwrap().name, "Grace");
    }

    #[test]
    fn a_cleared_row_stays_in_the_form_and_is_dropped_on_save() {
        let session = session(&[entry(Section::Email, 0, "value", "")]);
        assert_eq!(session.draft.emails.len(), 1);
        assert_eq!(session.preview.emails.len(), 1);
        assert!(session.finish().unwrap().emails.is_empty());
    }

    #[test]
    fn add_makes_a_blank_row_which_save_drops_unless_filled() {
        let mut session = session(&[
            add(Section::Email, "", ""),
            add(Section::Address, "", ""),
            add(Section::Address, "", ""),
            add(Section::Work, "", ""),
            add(Section::Date, "", ""),
            add(Section::Social, "", ""),
            add(Section::Interest, "", ""),
            add(Section::Pet, "", ""),
            add(Section::Custom, "", ""),
        ]);
        assert_eq!(session.draft.emails.len(), 2);
        assert_eq!(session.draft.emails[1].kind, CoreChannelKind::Home);
        assert_eq!(session.draft.addresses[0].kind, CoreChannelKind::Home);
        assert_eq!(session.draft.addresses[1].kind, CoreChannelKind::Work);
        assert_eq!(session.draft.dates[0].kind, CoreContactDateKind::Birthday);
        let saved = session.finish().unwrap();
        assert_eq!(saved.emails.len(), 1);
        assert!(saved.addresses.is_empty() && saved.work.is_empty() && saved.dates.is_empty());
        assert!(saved.socials.is_empty());
        assert!(saved.profile.is_none());

        session
            .apply(&entry(Section::Address, 1, "locality", " Leeds "))
            .unwrap();
        session
            .apply(&entry(Section::Social, 0, "handle", "@ada"))
            .unwrap();
        session
            .apply(&entry(Section::Interest, 0, "value", "Chess"))
            .unwrap();
        let saved = session.finish().unwrap();
        assert_eq!(saved.addresses.len(), 1);
        assert_eq!(saved.addresses[0].locality.as_deref(), Some("Leeds"));
        assert_eq!(saved.addresses[0].kind, CoreChannelKind::Work);
        assert_eq!(saved.socials[0].handle, "@ada");
        assert_eq!(saved.profile.unwrap().interests, ["Chess"]);
    }

    #[test]
    fn add_can_fill_in_the_leading_fields() {
        let session = session(&[
            add(Section::Phone, "0999", ""),
            add(Section::Work, "Acme", "Engineer"),
            add(Section::Date, "Met", "2019-06"),
            add(Section::Food, "Olives", "dislike"),
        ]);
        let saved = session.finish().unwrap();
        assert_eq!(saved.phones[1].value, "0999");
        assert_eq!(saved.phones[1].kind, CoreChannelKind::Mobile);
        assert_eq!(saved.work[0].title.as_deref(), Some("Engineer"));
        assert_eq!(saved.dates[0].kind, CoreContactDateKind::Custom);
        assert_eq!(saved.dates[0].label.as_deref(), Some("Met"));
        assert_eq!(
            saved.profile.unwrap().food[0].polarity,
            CoreFoodPolarity::Dislike
        );
    }

    #[test]
    fn save_names_the_first_bad_email() {
        let bad_email = session(&[add(Section::Email, "nope", "")]);
        assert!(bad_email.finish().unwrap_err().contains("nope"));
    }

    #[test]
    fn kinds_are_set_by_name_and_a_custom_label_goes_with_its_kind() {
        let mut session = session(&[
            kind(Section::Email, 0, "custom"),
            entry(Section::Email, 0, "label", "Club"),
        ]);
        assert_eq!(
            session.finish().unwrap().emails[0].label.as_deref(),
            Some("Club")
        );
        session.apply(&kind(Section::Email, 0, "work")).unwrap();
        let saved = session.finish().unwrap();
        assert_eq!(saved.emails[0].kind, CoreChannelKind::Work);
        assert_eq!(saved.emails[0].label, None);

        assert!(session.apply(&kind(Section::Email, 0, "pager")).is_err());
        assert!(session.apply(&kind(Section::Address, 0, "work")).is_err());
        session
            .apply(&add(Section::Address, "1 High St", ""))
            .unwrap();
        assert!(session.apply(&kind(Section::Address, 0, "mobile")).is_err());
        session.apply(&kind(Section::Address, 0, "work")).unwrap();
        assert_eq!(session.draft.addresses[0].kind, CoreChannelKind::Work);

        session.apply(&add(Section::Date, "", "1990")).unwrap();
        session
            .apply(&kind(Section::Date, 0, "anniversary"))
            .unwrap();
        assert_eq!(
            session.draft.dates[0].kind,
            CoreContactDateKind::Anniversary
        );
        session.apply(&add(Section::Food, "Figs", "")).unwrap();
        session.apply(&kind(Section::Food, 0, "dislike")).unwrap();
        assert_eq!(
            session.draft.profile.as_ref().unwrap().food[0].polarity,
            CoreFoodPolarity::Dislike
        );
    }

    #[test]
    fn workplaces_and_addresses_carry_dates_and_marking_one_current_drops_its_end() {
        let mut session = session(&[
            add(Section::Work, "Acme", "Engineer"),
            add(Section::Address, "1 High St", ""),
            entry(Section::Work, 0, "start", "2019-03"),
            entry(Section::Work, 0, "end", "2022"),
            entry(Section::Work, 0, "note", " Night shift "),
        ]);
        let work = &session.finish().unwrap().work[0];
        assert_eq!(
            (
                work.start.as_deref(),
                work.end.as_deref(),
                work.note.as_deref()
            ),
            (Some("2019-03"), Some("2022"), Some("Night shift"))
        );
        let current = |section| Change::ToggleCurrent { section, index: 0 };
        session.apply(&current(Section::Work)).unwrap();
        assert!(session.draft.work[0].current);
        assert_eq!(session.draft.work[0].end, None);
        // Giving an end again finishes it.
        session
            .apply(&entry(Section::Work, 0, "end", "2023"))
            .unwrap();
        assert!(!session.draft.work[0].current);

        session
            .apply(&entry(Section::Address, 0, "end", "2024-06"))
            .unwrap();
        session.apply(&current(Section::Address)).unwrap();
        assert!(session.draft.addresses[0].current);
        assert_eq!(session.draft.addresses[0].end, None);
        // A date alone does not keep an address whose lines are all cleared.
        session
            .apply(&entry(Section::Address, 0, "start", "2020"))
            .unwrap();
        session
            .apply(&entry(Section::Address, 0, "street1", ""))
            .unwrap();
        assert!(session.finish().unwrap().addresses.is_empty());
    }

    #[test]
    fn profile_entries_add_edit_and_remove() {
        let mut session = session(&[
            add(Section::Relationship, "Sam", "Partner"),
            entry(Section::Relationship, 0, "end", "2020-05"),
            add(Section::Event, "Moved to Leeds", "2019"),
            add(Section::Pet, "Rex", "dog"),
            add(Section::Interest, "Chess", ""),
            add(Section::Music, "", ""),
            add(Section::Custom, "Allergies", "Nuts\n"),
            text("how_we_met", "At uni\n"),
        ]);
        let profile = session.finish().unwrap().profile.unwrap();
        assert_eq!(profile.how_we_met.as_deref(), Some("At uni"));
        assert_eq!(profile.interests, ["Chess"]);
        assert!(profile.music.is_empty());
        assert_eq!(profile.pets[0].species.as_deref(), Some("dog"));
        assert_eq!(profile.custom[0].text, "Nuts");
        assert_eq!(profile.timeline[0].date.as_deref(), Some("2019"));
        let item = &profile.relationships[0];
        assert_eq!(item.end.as_deref(), Some("2020-05"));
        assert!(!item.current);

        session
            .apply(&Change::Remove {
                section: Section::Pet,
                index: 0,
            })
            .unwrap();
        assert!(session.draft.profile.as_ref().unwrap().pets.is_empty());
        // Removing past the end changes nothing.
        let before = session.draft.clone();
        session
            .apply(&Change::Remove {
                section: Section::Pet,
                index: 5,
            })
            .unwrap();
        assert_eq!(session.draft, before);
    }

    #[test]
    fn touching_a_missing_profile_does_not_save_one() {
        let session = session(&[Change::Remove {
            section: Section::Pet,
            index: 0,
        }]);
        assert!(session.finish().unwrap().profile.is_none());
    }

    #[test]
    fn an_editing_session_keeps_draft_and_preview_together_and_refuses_bad_edits() {
        let mut session = Editing::create("new", "home");
        assert!(session.finish().is_err());
        session.apply(&text("name", " Grace ")).unwrap();
        session
            .apply(&add(Section::Email, "g@example.com", ""))
            .unwrap();
        assert_eq!(session.preview.display_name, "Grace");
        assert_eq!(session.preview.emails[0].value, "g@example.com");
        assert_eq!(session.preview.address_book_id, "home");

        let before = session.draft.clone();
        assert!(session
            .apply(&entry(Section::Email, 4, "value", "x"))
            .is_err());
        assert!(session.apply(&text("colour", "red")).is_err());
        assert_eq!(session.draft, before);

        session.apply(&Change::Book("work".into())).unwrap();
        session
            .apply(&Change::Avatar(Some("data:image/png;base64,AA==".into())))
            .unwrap();
        assert_eq!(session.draft.address_book_id, "work");
        assert!(session.preview.avatar.is_some());
        session.apply(&Change::Avatar(None)).unwrap();
        assert!(session.preview.avatar.is_none());
        let saved = session.finish().unwrap();
        assert_eq!(saved.name, "Grace");
        assert_eq!(saved.address_book_id, "work");
    }

    #[test]
    fn opening_a_card_starts_from_its_own_draft_and_saves_it_unchanged() {
        let card = rich_card();
        let session = Editing::open(&card);
        assert!(!session.is_new);
        assert_eq!(session.draft, card.draft());
        assert_eq!(session.finish().unwrap(), card.draft());
    }
}
