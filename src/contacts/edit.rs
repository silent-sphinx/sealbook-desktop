//! Changes to a card, as pure functions from the card to the draft to write.

use sealbook_core::{CoreContact, CoreContactDraft, CoreProfilePerson};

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

/// The card without its link to `linked_id`, as the web's Unlink does: the other
/// card keeps its own link back. `None` when the card has no such link.
pub fn unlink(card: &CoreContact, relation: Relation, linked_id: &str) -> Option<CoreContactDraft> {
    let mut draft = card.draft();
    let profile = draft.profile.as_mut()?;
    let links: &mut Vec<CoreProfilePerson> = match relation {
        Relation::Family => &mut profile.family,
        Relation::Friends => &mut profile.friends,
        Relation::Colleagues => &mut profile.colleagues,
    };
    let before = links.len();
    links.retain(|link| link.contact_id.as_deref() != Some(linked_id));
    (links.len() != before).then_some(draft)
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

    #[test]
    fn relation_kinds_parse() {
        assert_eq!(Relation::parse("friends"), Some(Relation::Friends));
        assert_eq!(Relation::parse("enemies"), None);
    }
}
