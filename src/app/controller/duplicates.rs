//! The duplicate review's half of the controller: finding the pairs, stepping
//! through them, and merging the one on show.

use std::rc::Rc;

use sealbook_core::{CoreAddressBook, CoreContact};
use sealbook_vault::contact_merge::merge_contacts;
use slint::{ComponentHandle, ModelRc};

use super::{report, toast, Controller, Nav, Shared, Source};
use crate::contacts::duplicates::{Apart, Review};
use crate::{AppWindow, ContactsBridge, NoticeTone};

#[derive(Default)]
pub struct DuplicateState {
    review: Option<Review>,
    /// The pairs ruled out, for as long as the account is unlocked: nothing on
    /// the account records them yet.
    pub(super) apart: Apart,
}

/// Borrows the cards and books out of the source alone, so the review and the
/// view can be borrowed beside them.
fn cards_of(source: &Source) -> (Vec<&CoreContact>, Vec<&CoreAddressBook>) {
    match source {
        Source::Demo(data) => (data.contacts.iter().collect(), data.books.iter().collect()),
        Source::Live(model) => (model.contacts().collect(), model.address_books().collect()),
    }
}

impl Controller {
    /// From the sidebar: every pair that may be one person.
    fn find_duplicates(&mut self) {
        if self.editing_blocks(Nav::Duplicates) {
            return;
        }
        self.open_duplicates();
    }

    pub(super) fn open_duplicates(&mut self) {
        let (cards, books) = cards_of(&self.source);
        match Review::find(&cards, &books, self.duplicates.apart.clone()) {
            Some(review) => {
                self.duplicates.review = Some(review);
                self.show_duplicates();
            }
            None => toast(&self.ui, "No duplicates found.", NoticeTone::Info),
        }
    }

    /// From the bulk bar: the two ticked cards, whether or not they look alike.
    fn merge_picked(&mut self) {
        let ids = self.state.selection.ordered(&self.listed_ids());
        let [first, second] = ids.as_slice() else {
            return;
        };
        let (cards, _) = cards_of(&self.source);
        let find = |id: &String| cards.iter().find(|card| card.id == *id);
        let (Some(first), Some(second)) = (find(first), find(second)) else {
            return;
        };
        self.duplicates.review = Some(Review::of(first, second, self.duplicates.apart.clone()));
        self.show_duplicates();
    }

    /// Redraws the open pair, dropping the pairs that no longer hold, or closes
    /// the dialog when none is left.
    pub(super) fn show_duplicates(&mut self) {
        let Some(review) = &mut self.duplicates.review else {
            self.hide_duplicates();
            return;
        };
        let (cards, books) = cards_of(&self.source);
        review.drop_stale(&cards, &books);
        if review.is_empty() {
            self.duplicates.review = None;
            self.hide_duplicates();
            return;
        }
        let sides = review.sides(&cards, &books);
        let (at, of) = review.position();
        let position = if review.is_picked() {
            String::new()
        } else {
            format!("{at} of {of}")
        };
        let reason = review.reason();
        let can_skip = review.can_step();
        let can_rule_out = !review.is_picked();
        let Some(ui) = self.ui.upgrade() else { return };
        self.contacts.show_duplicates(&ui, &sides, self.dark);
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_duplicate_reason(reason.into());
        bridge.set_duplicate_position(position.into());
        bridge.set_duplicate_can_skip(can_skip);
        bridge.set_duplicate_can_rule_out(can_rule_out);
        bridge.set_duplicates_open(true);
        self.fetch_photos();
    }

    /// Redraws the review after the cards changed under it.
    pub(super) fn refresh_duplicates(&mut self) {
        if self.duplicates.review.is_some() {
            self.show_duplicates();
        }
    }

    fn hide_duplicates(&self) {
        self.with_contacts(|bridge| {
            bridge.set_duplicates_open(false);
            bridge.set_duplicate_sides(ModelRc::default());
            bridge.set_duplicate_reason("".into());
            bridge.set_duplicate_position("".into());
        });
    }

    /// Takes the names a review shows off the screen, and forgets what was
    /// ruled out, for a lock: the next unlock may be of another account.
    pub(super) fn duplicates_locked(&mut self) {
        self.duplicates = DuplicateState::default();
        self.hide_duplicates();
    }

    fn change_duplicates(&mut self, change: impl FnOnce(&mut Review, &[&CoreContact])) {
        let Some(review) = &mut self.duplicates.review else {
            return;
        };
        let (cards, _) = cards_of(&self.source);
        change(review, &cards);
        self.duplicates.apart.clone_from(review.apart());
        if review.is_empty() {
            self.duplicates.review = None;
            toast(&self.ui, "No more duplicates.", NoticeTone::Info);
        }
        self.show_duplicates();
    }

    fn close_duplicates(&mut self) {
        self.duplicates.review = None;
        self.hide_duplicates();
    }

    fn run_duplicate_merge(&mut self) {
        let Some((keep, gone)) = self
            .duplicates
            .review
            .as_ref()
            .and_then(Review::keep_and_drop)
            .map(|(keep, gone)| (keep.to_string(), gone.to_string()))
        else {
            return;
        };
        if self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.id == keep || editing.id == gone)
        {
            toast(
                &self.ui,
                "Finish editing that contact first.",
                NoticeTone::Warning,
            );
            return;
        }
        let picked = self
            .duplicates
            .review
            .as_ref()
            .is_some_and(Review::is_picked);
        if picked {
            self.duplicates.review = None;
            self.state.selection.clear();
        } else {
            // The pairs that name the trashed card no longer stand. The rest
            // stay on show while the write lands.
            self.change_duplicates(|review, cards| review.merged(&gone, cards));
        }
        if self.state.selected.as_deref() == Some(gone.as_str()) {
            self.state.selected = None;
        }
        self.refresh();
        let ui = self.ui.clone();
        self.write(
            "merge contacts",
            move |ctx| merge_contacts(&ctx.editor, ctx.model, &keep, &gone, ctx.now),
            move |error| match error {
                None => toast(
                    &ui,
                    "Merged. The other card is in the trash.",
                    NoticeTone::Success,
                ),
                Some(error) => report(&ui, "merge them")(Some(error)),
            },
        );
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<ContactsBridge>();

    macro_rules! on {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }

    on!(on_find_duplicates, |c| c.find_duplicates());
    on!(on_merge_picked, |c| c.merge_picked());
    on!(on_keep_duplicate, |c, index| c
        .change_duplicates(|review, _| review.keep(index == 0)));
    on!(on_skip_duplicate, |c| c
        .change_duplicates(|review, cards| review.skip(cards)));
    on!(on_rule_out_duplicate, |c| c
        .change_duplicates(|review, cards| review.rule_out(cards)));
    on!(on_close_duplicates, |c| c.close_duplicates());
    on!(on_run_duplicate_merge, |c| c.run_duplicate_merge());
}

#[cfg(test)]
mod tests {
    use super::super::lock_tests::headless_window;
    use super::super::*;
    use crate::contacts::duplicates::Review;
    use crate::ShellBridge;
    use slint::Model;

    /// The demo book with one card written twice under another name and id.
    /// The first card sits in an archived book, which a review leaves out, so
    /// both go to one that is live.
    fn controller_with_a_twin(ui: &AppWindow) -> (Controller, String, String) {
        let mut data = crate::demo::data();
        data.contacts[0].address_book_id = "personal".into();
        let mut twin = data.contacts[0].clone();
        twin.id = "twin".into();
        twin.display_name = format!("{} (again)", twin.display_name);
        twin.name.clone_from(&twin.display_name);
        let original = data.contacts[0].id.clone();
        data.contacts.push(twin);
        let controller = Controller::new(
            ui,
            Source::Demo(Box::new(data)),
            None,
            None,
            ViewState::default(),
            false,
        );
        (controller, original, "twin".into())
    }

    fn toast_text(ui: &AppWindow) -> String {
        ui.global::<ShellBridge>().get_toast_text().to_string()
    }

    #[test]
    fn the_review_opens_on_the_pair_and_the_person_picks_the_card_kept() {
        let (_screen, ui) = headless_window();
        let (mut controller, original, twin) = controller_with_a_twin(&ui);
        let bridge = ui.global::<ContactsBridge>();
        assert!(!bridge.get_duplicates_open());

        controller.open_duplicates();

        assert!(bridge.get_duplicates_open());
        assert_eq!(bridge.get_duplicate_sides().row_count(), 2);
        assert_eq!(bridge.get_duplicate_position(), "1 of 1");
        assert!(!bridge.get_duplicate_reason().is_empty());
        assert!(
            !bridge.get_duplicate_can_skip(),
            "one pair has nowhere to skip to"
        );
        assert!(bridge.get_duplicate_can_rule_out());
        let kept: Vec<bool> = bridge
            .get_duplicate_sides()
            .iter()
            .map(|side| side.keep)
            .collect();
        assert_eq!(kept.iter().filter(|keep| **keep).count(), 1);

        let (keep, gone) = controller
            .duplicates
            .review
            .as_ref()
            .and_then(Review::keep_and_drop)
            .map(|(keep, gone)| (keep.to_string(), gone.to_string()))
            .unwrap();
        assert!([&original, &twin].contains(&&keep) && [&original, &twin].contains(&&gone));

        let other_side = kept.iter().position(|keep| !keep).unwrap();
        controller.change_duplicates(|review, _| review.keep(other_side == 0));
        let after: Vec<bool> = bridge
            .get_duplicate_sides()
            .iter()
            .map(|side| side.keep)
            .collect();
        assert_eq!(after.iter().position(|keep| *keep), Some(other_side));

        controller.close_duplicates();
        assert!(!bridge.get_duplicates_open());
        assert_eq!(bridge.get_duplicate_sides().row_count(), 0);
    }

    #[test]
    fn a_pair_ruled_out_closes_the_review_and_is_not_offered_again() {
        let (_screen, ui) = headless_window();
        let (mut controller, _, _) = controller_with_a_twin(&ui);
        let bridge = ui.global::<ContactsBridge>();

        controller.open_duplicates();
        controller.change_duplicates(|review, cards| review.rule_out(cards));

        assert!(!bridge.get_duplicates_open());
        assert_eq!(toast_text(&ui), "No more duplicates.");

        controller.open_duplicates();
        assert!(!bridge.get_duplicates_open());
        assert_eq!(toast_text(&ui), "No duplicates found.");
    }

    #[test]
    fn two_ticked_cards_are_merged_by_hand_with_nothing_to_step_through() {
        let (_screen, ui) = headless_window();
        let (mut controller, original, twin) = controller_with_a_twin(&ui);
        let bridge = ui.global::<ContactsBridge>();
        controller.state.selection.picked.insert(original);
        controller.state.selection.picked.insert(twin);

        controller.merge_picked();

        assert!(bridge.get_duplicates_open());
        assert_eq!(bridge.get_duplicate_position(), "");
        assert_eq!(bridge.get_duplicate_reason(), "You picked these two.");
        assert!(!bridge.get_duplicate_can_rule_out());
        assert!(!bridge.get_duplicate_can_skip());
    }

    #[test]
    fn three_ticked_cards_are_not_a_pair_to_merge() {
        let (_screen, ui) = headless_window();
        let (mut controller, original, twin) = controller_with_a_twin(&ui);
        controller.state.selection.picked.insert(original);
        controller.state.selection.picked.insert(twin);
        let third = controller
            .listed_ids()
            .into_iter()
            .find(|id| *id != "twin" && !controller.state.selection.picked.contains(id))
            .unwrap();
        controller.state.selection.picked.insert(third);
        assert_eq!(controller.state.selection.picked.len(), 3);

        controller.merge_picked();

        assert!(!ui.global::<ContactsBridge>().get_duplicates_open());
    }

    #[test]
    fn merging_demo_data_says_it_cannot_and_leaves_the_review_closed() {
        let (_screen, ui) = headless_window();
        let (mut controller, _, _) = controller_with_a_twin(&ui);
        let bridge = ui.global::<ContactsBridge>();
        controller.open_duplicates();

        controller.run_duplicate_merge();

        assert!(!bridge.get_duplicates_open());
        assert!(toast_text(&ui).contains("demo data"), "{}", toast_text(&ui));
    }

    #[test]
    fn a_card_edited_in_the_form_is_not_merged_away() {
        let (_screen, ui) = headless_window();
        let (mut controller, original, _) = controller_with_a_twin(&ui);
        controller.open_duplicates();
        controller.state.selected = Some(original.clone());
        controller.begin_edit();
        assert!(controller.editing.is_some());

        controller.run_duplicate_merge();

        assert!(ui.global::<ContactsBridge>().get_duplicates_open());
        assert_eq!(toast_text(&ui), "Finish editing that contact first.");
    }
}
