//! Changes to a card, as pure functions from the card to the draft to write.

use sealbook_core::{
    CoreChannelKind, CoreContact, CoreContactChannel, CoreContactDraft, CoreContactWork,
    CoreProfilePerson,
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

/// What the editor shows: the fields the desktop card form owns, as text.
/// Anything else on the card, notes included, rides along untouched in the draft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContactForm {
    pub name: String,
    pub nickname: String,
    pub email: String,
    pub phone: String,
    pub organisation: String,
    pub job_title: String,
    pub book_id: String,
}

pub fn form_of(card: &CoreContact) -> ContactForm {
    ContactForm {
        name: card.name.clone(),
        nickname: card.nickname.clone().unwrap_or_default(),
        email: card
            .emails
            .first()
            .map(|c| c.value.clone())
            .unwrap_or_default(),
        phone: card
            .phones
            .first()
            .map(|c| c.value.clone())
            .unwrap_or_default(),
        organisation: card
            .work
            .first()
            .map(|w| w.organization.clone())
            .unwrap_or_default(),
        job_title: card
            .work
            .first()
            .and_then(|w| w.title.clone())
            .unwrap_or_default(),
        book_id: card.address_book_id.clone(),
    }
}

pub fn validate(form: &ContactForm) -> Result<(), &'static str> {
    if form.name.trim().is_empty() {
        return Err("Give the contact a name.");
    }
    if !form.email.trim().is_empty() && !form.email.contains('@') {
        return Err("That email address needs an @.");
    }
    Ok(())
}

fn text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Sets the first channel, keeping its kind and label, or removes it when the
/// field was emptied. The card's other channels stay as they are.
fn set_first_channel(channels: &mut Vec<CoreContactChannel>, value: &str, kind: CoreChannelKind) {
    match (text(value), channels.first_mut()) {
        (Some(value), Some(first)) => first.value = value,
        (Some(value), None) => channels.push(CoreContactChannel {
            kind,
            label: None,
            value,
            extra: None,
        }),
        (None, Some(_)) => {
            channels.remove(0);
        }
        (None, None) => {}
    }
}

/// The draft to write: the stored card (if any) with the form's fields laid over it.
pub fn apply(form: &ContactForm, card: Option<&CoreContact>) -> CoreContactDraft {
    let mut draft = card.map(CoreContact::draft).unwrap_or_default();
    draft.name = form.name.trim().to_string();
    draft.nickname = text(&form.nickname);
    set_first_channel(&mut draft.emails, &form.email, CoreChannelKind::Home);
    set_first_channel(&mut draft.phones, &form.phone, CoreChannelKind::Mobile);
    match (
        text(&form.organisation),
        text(&form.job_title),
        draft.work.first_mut(),
    ) {
        (None, None, Some(_)) => {
            draft.work.remove(0);
        }
        (None, None, None) => {}
        (organisation, title, Some(first)) => {
            first.organization = organisation.unwrap_or_default();
            first.title = title;
        }
        (organisation, title, None) => draft.work.push(CoreContactWork {
            organization: organisation.unwrap_or_default(),
            title,
            ..Default::default()
        }),
    }
    draft.address_book_id = form.book_id.clone();
    draft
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
    fn a_form_needs_a_name_and_a_plausible_email() {
        let mut form = ContactForm::default();
        assert!(validate(&form).is_err());
        form.name = "  Ada ".into();
        assert!(validate(&form).is_ok());
        form.email = "ada".into();
        assert!(validate(&form).is_err());
        form.email = "ada@example.com".into();
        assert!(validate(&form).is_ok());
    }

    #[test]
    fn a_new_card_takes_the_form_and_trims_it() {
        let form = ContactForm {
            name: " Ada ".into(),
            email: "ada@example.com".into(),
            phone: "07700 900000".into(),
            organisation: "Acme".into(),
            job_title: "Engineer".into(),
            book_id: "home".into(),
            ..Default::default()
        };
        let draft = apply(&form, None);
        assert_eq!(draft.name, "Ada");
        assert_eq!(draft.emails[0].value, "ada@example.com");
        assert_eq!(draft.phones[0].kind, CoreChannelKind::Mobile);
        assert_eq!(draft.work[0].title.as_deref(), Some("Engineer"));
        assert_eq!(draft.address_book_id, "home");
    }

    #[test]
    fn editing_keeps_the_kind_of_a_channel_and_clearing_removes_it() {
        let card = full_card();
        let mut form = form_of(&card);
        assert_eq!(form.email, "ada@old.example");
        form.email = "ada@new.example".into();
        let draft = apply(&form, Some(&card));
        assert_eq!(draft.emails.len(), 1);
        assert_eq!(draft.emails[0].value, "ada@new.example");
        assert_eq!(draft.emails[0].kind, card.emails[0].kind);

        form.email.clear();
        form.organisation.clear();
        form.job_title.clear();
        let draft = apply(&form, Some(&card));
        assert!(draft.emails.is_empty());
        assert!(draft.work.is_empty());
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
}
