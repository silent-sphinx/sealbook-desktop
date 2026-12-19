//! The duplicate review: which pairs of cards to offer, which one a merge
//! keeps, and what each side shows.
//!
//! Finding the pairs and joining the cards are the core's rules, shared with
//! every client. This holds only what the screen adds: stepping through the
//! pairs, remembering the ones the person ruled out, and the words on each side.
//!
//! Nothing here touches Slint, so every rule is tested without a window.

use std::collections::HashSet;

use sealbook_core::{
    contact_duplicates, CoreAddressBook, CoreContact, CoreDuplicatePair, CoreDuplicateStrength,
};

use super::model::{avatar, outside_trashed_books, AvatarData};

/// Lines of email and phone a side lists before it counts the rest.
const SHOWN_CHANNELS: usize = 4;

/// Two cards that may be one person, as the person ruled them out: by id, in
/// the order the core names them.
pub type Apart = HashSet<(String, String)>;

/// What one card of the open pair shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub id: String,
    pub name: String,
    /// Emails then numbers, one per line, with the rest counted.
    pub detail: String,
    pub book_name: String,
    pub avatar: AvatarData,
    /// Whether a merge keeps this card and trashes the other.
    pub keep: bool,
}

/// The pairs being stepped through, and the one on show.
#[derive(Clone, Debug)]
pub struct Review {
    pairs: Vec<CoreDuplicatePair>,
    at: usize,
    keep_first: bool,
    /// Two cards the person picked themselves, so there is nothing to step through.
    picked: bool,
    apart: Apart,
}

impl Review {
    /// Every pair of live cards that may be one person, bar those ruled out.
    /// Cards in a trashed or archived address book are left out, as the list
    /// leaves them out.
    pub fn find(
        contacts: &[&CoreContact],
        books: &[&CoreAddressBook],
        apart: Apart,
    ) -> Option<Self> {
        let archived: HashSet<&str> = books
            .iter()
            .filter(|book| book.archived)
            .map(|book| book.id.as_str())
            .collect();
        let cards: Vec<CoreContact> = outside_trashed_books(contacts, books)
            .into_iter()
            .filter(|card| !archived.contains(card.address_book_id.as_str()))
            .cloned()
            .collect();
        let pairs: Vec<CoreDuplicatePair> = contact_duplicates(&cards)
            .into_iter()
            .filter(|pair| !apart.contains(&key(pair)))
            .collect();
        let mut review = Self {
            pairs,
            at: 0,
            keep_first: true,
            picked: false,
            apart,
        };
        review.settle(contacts);
        (!review.pairs.is_empty()).then_some(review)
    }

    /// The two cards the person ticked, to merge whether or not they look alike.
    pub fn of(first: &CoreContact, second: &CoreContact, apart: Apart) -> Self {
        let (first_id, second_id) =
            if first.display_name.to_lowercase() <= second.display_name.to_lowercase() {
                (&first.id, &second.id)
            } else {
                (&second.id, &first.id)
            };
        let pair = CoreDuplicatePair {
            first_id: first_id.clone(),
            second_id: second_id.clone(),
            strength: CoreDuplicateStrength::Possible,
            shared_email: false,
            shared_phone: false,
            same_name: false,
        };
        let mut review = Self {
            pairs: vec![pair],
            at: 0,
            keep_first: true,
            picked: true,
            apart,
        };
        review.settle(&[first, second]);
        review
    }

    pub fn pair(&self) -> Option<&CoreDuplicatePair> {
        self.pairs.get(self.at)
    }

    /// The open pair's place in the list, from 1.
    pub fn position(&self) -> (usize, usize) {
        (self.at + 1, self.pairs.len())
    }

    pub fn is_picked(&self) -> bool {
        self.picked
    }

    pub fn can_step(&self) -> bool {
        self.pairs.len() > 1
    }

    /// What the person has ruled out so far, to carry into the next review.
    pub fn apart(&self) -> &Apart {
        &self.apart
    }

    /// The card a merge keeps and the one it trashes.
    pub fn keep_and_drop(&self) -> Option<(&str, &str)> {
        let pair = self.pair()?;
        let (first, second) = (pair.first_id.as_str(), pair.second_id.as_str());
        Some(if self.keep_first {
            (first, second)
        } else {
            (second, first)
        })
    }

    pub fn keep(&mut self, first: bool) {
        self.keep_first = first;
    }

    /// Moves on to the next pair, round to the first after the last.
    pub fn skip(&mut self, contacts: &[&CoreContact]) {
        if self.pairs.is_empty() {
            return;
        }
        self.at = (self.at + 1) % self.pairs.len();
        self.settle(contacts);
    }

    /// The open pair is two different people: it is not offered again.
    pub fn rule_out(&mut self, contacts: &[&CoreContact]) {
        let Some(pair) = self.pairs.get(self.at) else {
            return;
        };
        self.apart.insert(key(pair));
        self.discard(contacts);
    }

    /// Drops the open pair without ruling it out, for one that no longer holds.
    pub fn discard(&mut self, contacts: &[&CoreContact]) {
        if self.at < self.pairs.len() {
            self.pairs.remove(self.at);
        }
        self.at = self.at.min(self.pairs.len().saturating_sub(1));
        self.settle(contacts);
    }

    /// `gone` went into the trash, so no pair that names it stands.
    pub fn merged(&mut self, gone: &str, contacts: &[&CoreContact]) {
        self.pairs
            .retain(|pair| pair.first_id != gone && pair.second_id != gone);
        self.at = self.at.min(self.pairs.len().saturating_sub(1));
        self.settle(contacts);
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Drops pairs whose cards have gone or been trashed, until the open one
    /// stands or none is left.
    pub fn drop_stale(&mut self, contacts: &[&CoreContact], books: &[&CoreAddressBook]) {
        while !self.pairs.is_empty() && self.sides(contacts, books).is_empty() {
            self.discard(contacts);
        }
    }

    /// Picks which card of the open pair a merge keeps: the fuller one, so the
    /// card that wins a disagreement is the one with more to lose.
    fn settle(&mut self, contacts: &[&CoreContact]) {
        let Some(pair) = self.pairs.get(self.at) else {
            return;
        };
        let find = |id: &str| contacts.iter().find(|card| card.id == id);
        if let (Some(first), Some(second)) = (find(&pair.first_id), find(&pair.second_id)) {
            self.keep_first = fullness(first) >= fullness(second);
        }
    }

    /// Both cards of the open pair, with the one that is kept marked. Empty
    /// when either is gone or in the trash, which leaves the pair for the
    /// caller to drop.
    pub fn sides(&self, contacts: &[&CoreContact], books: &[&CoreAddressBook]) -> Vec<Side> {
        let Some(pair) = self.pair() else {
            return Vec::new();
        };
        let ids = [
            (&pair.first_id, self.keep_first),
            (&pair.second_id, !self.keep_first),
        ];
        let sides: Vec<Side> = ids
            .into_iter()
            .filter_map(|(id, keep)| {
                let card = contacts
                    .iter()
                    .find(|card| card.id == *id && card.readable && card.trashed_at.is_none())?;
                Some(side(card, books, keep))
            })
            .collect();
        if sides.len() == 2 {
            sides
        } else {
            Vec::new()
        }
    }

    /// Why the open pair is offered, in words.
    pub fn reason(&self) -> String {
        let Some(pair) = self.pair() else {
            return String::new();
        };
        let mut shared = Vec::new();
        if pair.shared_email {
            shared.push("email");
        }
        if pair.shared_phone {
            shared.push("phone number");
        }
        if pair.same_name {
            shared.push("name");
        }
        match shared.as_slice() {
            [] => "You picked these two.".to_string(),
            [one] => format!("Same {one}."),
            [rest @ .., last] => format!("Same {} and {last}.", rest.join(", ")),
        }
    }
}

fn key(pair: &CoreDuplicatePair) -> (String, String) {
    let (a, b) = (pair.first_id.clone(), pair.second_id.clone());
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// How much a card holds, so a merge can keep the one that has more.
fn fullness(card: &CoreContact) -> usize {
    card.emails.len()
        + card.phones.len()
        + card.addresses.len()
        + card.work.len()
        + card.dates.len()
        + card.socials.len()
        + card.attachments.len()
        + usize::from(card.avatar.is_some())
        + usize::from(
            card.notes
                .as_deref()
                .is_some_and(|notes| !notes.trim().is_empty()),
        )
        + usize::from(card.profile.is_some())
}

fn side(card: &CoreContact, books: &[&CoreAddressBook], keep: bool) -> Side {
    Side {
        id: card.id.clone(),
        name: card.display_name.clone(),
        detail: detail(card),
        book_name: books
            .iter()
            .find(|book| book.id == card.address_book_id)
            .map(|book| book.name.clone())
            .unwrap_or_default(),
        avatar: avatar(card),
        keep,
    }
}

fn detail(card: &CoreContact) -> String {
    let values: Vec<&str> = card
        .emails
        .iter()
        .chain(&card.phones)
        .map(|channel| channel.value.trim())
        .filter(|value| !value.is_empty())
        .collect();
    let mut lines: Vec<String> = values
        .iter()
        .take(SHOWN_CHANNELS)
        .map(|value| value.to_string())
        .collect();
    if values.len() > SHOWN_CHANNELS {
        lines.push(format!("and {} more", values.len() - SHOWN_CHANNELS));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealbook_core::{
        address_book_parse, contact_parse, contact_write, CoreChannelKind, CoreContactChannel,
        CoreContactDraft,
    };
    use serde_json::json;

    const NOW: &str = "2026-12-01T00:00:00Z";

    fn channel(value: &str) -> CoreContactChannel {
        CoreContactChannel {
            kind: CoreChannelKind::Home,
            label: None,
            value: value.into(),
            extra: None,
        }
    }

    fn card(id: &str, name: &str, emails: &[&str], phones: &[&str]) -> CoreContact {
        let draft = CoreContactDraft {
            name: name.into(),
            emails: emails.iter().map(|value| channel(value)).collect(),
            phones: phones.iter().map(|value| channel(value)).collect(),
            ..Default::default()
        };
        contact_parse(id, &contact_write(&draft, NOW).unwrap())
    }

    fn refs(cards: &[CoreContact]) -> Vec<&CoreContact> {
        cards.iter().collect()
    }

    fn book(id: &str, archived: bool) -> CoreAddressBook {
        address_book_parse(
            id,
            &json!({"@type": "AddressBook", "version": 1, "name": id, "archived": archived})
                .to_string(),
        )
    }

    fn deck() -> Vec<CoreContact> {
        vec![
            card("ada1", "Ada Lovelace", &["ada@example.com"], &[]),
            card(
                "ada2",
                "A. Lovelace",
                &["ADA@example.com"],
                &["07700 900123"],
            ),
            card("bo1", "Bo Peep", &[], &["07911 123456"]),
            card("bo2", "Bo Peep", &[], &[]),
        ]
    }

    #[test]
    fn finds_the_pairs_likeliest_first_and_says_why() {
        let cards = deck();
        let review = Review::find(&refs(&cards), &[], Apart::new()).unwrap();

        assert_eq!(review.position(), (1, 2));
        assert_eq!(review.reason(), "Same email.");
        assert!(review.can_step());
    }

    #[test]
    fn nothing_alike_is_no_review() {
        let cards = vec![
            card("a", "Ada", &["a@example.com"], &[]),
            card("b", "Bo", &["b@example.com"], &[]),
        ];

        assert!(Review::find(&refs(&cards), &[], Apart::new()).is_none());
    }

    #[test]
    fn a_pair_ruled_out_is_not_offered_again() {
        let cards = deck();
        let all = refs(&cards);
        let mut review = Review::find(&all, &[], Apart::new()).unwrap();
        review.rule_out(&all);

        assert_eq!(review.position(), (1, 1));
        assert_eq!(review.reason(), "Same name.");

        let again = Review::find(&all, &[], review.apart().clone()).unwrap();
        assert_eq!(again.position(), (1, 1));
        assert_eq!(again.reason(), "Same name.");

        let mut last = again;
        last.rule_out(&all);
        assert!(last.is_empty());
        assert!(Review::find(&all, &[], last.apart().clone()).is_none());
    }

    #[test]
    fn skipping_goes_round_without_ruling_anything_out() {
        let cards = deck();
        let all = refs(&cards);
        let mut review = Review::find(&all, &[], Apart::new()).unwrap();
        review.skip(&all);
        assert_eq!(review.position(), (2, 2));
        review.skip(&all);
        assert_eq!(review.position(), (1, 2));
        assert!(review.apart().is_empty());
    }

    #[test]
    fn the_fuller_card_is_kept_until_the_person_picks_the_other() {
        let cards = deck();
        let all = refs(&cards);
        let mut review = Review::find(&all, &[], Apart::new()).unwrap();

        // "A. Lovelace" holds an email and a number, "Ada Lovelace" one email.
        assert_eq!(review.keep_and_drop(), Some(("ada2", "ada1")));
        let sides = review.sides(&all, &[]);
        assert_eq!(sides.len(), 2);
        assert_eq!(sides.iter().filter(|side| side.keep).count(), 1);
        assert!(sides[0].keep, "A. Lovelace sorts first");

        review.keep(false);
        assert_eq!(review.keep_and_drop(), Some(("ada1", "ada2")));
        let sides = review.sides(&all, &[]);
        assert!(!sides[0].keep && sides[1].keep);
    }

    #[test]
    fn a_merge_drops_every_pair_that_names_the_trashed_card() {
        let cards = vec![
            card("a", "Ada", &["same@example.com"], &[]),
            card("b", "Ada B", &["same@example.com"], &[]),
            card("c", "Ada C", &["same@example.com"], &[]),
        ];
        let all = refs(&cards);
        let mut review = Review::find(&all, &[], Apart::new()).unwrap();
        assert_eq!(review.position().1, 3);

        let (_, gone) = review
            .keep_and_drop()
            .map(|(k, d)| (k.to_string(), d.to_string()))
            .unwrap();
        review.merged(&gone, &all);

        assert_eq!(review.position().1, 1);
        assert!(review
            .pair()
            .is_some_and(|pair| pair.first_id != gone && pair.second_id != gone));
    }

    #[test]
    fn cards_in_archived_or_trashed_books_are_left_out() {
        let mut cards = deck();
        cards[0].address_book_id = "old".into();
        cards[1].address_book_id = "gone".into();
        let mut gone = book("gone", false);
        gone.trashed_at = Some(NOW.into());
        let old = book("old", true);
        let books = [&old, &gone];

        let review = Review::find(&refs(&cards), &books, Apart::new()).unwrap();
        assert_eq!(review.position(), (1, 1));
        assert_eq!(review.reason(), "Same name.");
    }

    #[test]
    fn two_picked_cards_are_a_review_of_one_with_no_reason_but_the_pick() {
        let a = card("a", "Zed", &[], &[]);
        let b = card("b", "Abe", &[], &[]);
        let review = Review::of(&a, &b, Apart::new());

        assert!(review.is_picked());
        assert!(!review.can_step());
        assert_eq!(review.reason(), "You picked these two.");
        assert_eq!(review.pair().unwrap().first_id, "b", "by name");
    }

    #[test]
    fn the_reason_lists_everything_the_two_share() {
        let both = CoreDuplicatePair {
            first_id: "a".into(),
            second_id: "b".into(),
            strength: CoreDuplicateStrength::Likely,
            shared_email: true,
            shared_phone: true,
            same_name: true,
        };
        let mut review = Review::of(
            &card("a", "A", &[], &[]),
            &card("b", "B", &[], &[]),
            Apart::new(),
        );
        review.pairs[0] = both;
        assert_eq!(review.reason(), "Same email, phone number and name.");
    }

    #[test]
    fn a_side_lists_a_few_values_and_counts_the_rest() {
        let many = card(
            "m",
            "Many",
            &["a@x.com", "b@x.com", "c@x.com"],
            &["1", "2", "3"],
        );
        let lines = detail(&many);
        assert_eq!(lines.lines().count(), SHOWN_CHANNELS + 1);
        assert!(lines.ends_with("and 2 more"), "{lines}");

        let one = card("o", "One", &["a@x.com"], &[]);
        assert_eq!(detail(&one), "a@x.com");
    }

    #[test]
    fn a_pair_with_a_card_gone_shows_no_sides() {
        let cards = deck();
        let all = refs(&cards);
        let review = Review::find(&all, &[], Apart::new()).unwrap();
        let without: Vec<&CoreContact> = all.iter().copied().filter(|c| c.id != "ada1").collect();

        assert!(review.sides(&without, &[]).is_empty());

        let mut trashed = cards.clone();
        trashed[1].trashed_at = Some(NOW.into());
        assert!(review.sides(&refs(&trashed), &[]).is_empty());
    }

    #[test]
    fn stale_pairs_are_dropped_until_one_stands() {
        let cards = deck();
        let mut review = Review::find(&refs(&cards), &[], Apart::new()).unwrap();
        let mut trashed = cards.clone();
        trashed[0].trashed_at = Some(NOW.into());

        review.drop_stale(&refs(&trashed), &[]);
        assert_eq!(review.position(), (1, 1));
        assert_eq!(review.reason(), "Same name.");

        trashed[2].trashed_at = Some(NOW.into());
        review.drop_stale(&refs(&trashed), &[]);
        assert!(review.is_empty());
    }

    #[test]
    fn discarding_a_pair_does_not_rule_it_out() {
        let cards = deck();
        let all = refs(&cards);
        let mut review = Review::find(&all, &[], Apart::new()).unwrap();
        review.discard(&all);

        assert_eq!(review.position(), (1, 1));
        assert!(review.apart().is_empty());
    }
}
