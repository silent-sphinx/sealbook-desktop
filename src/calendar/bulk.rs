//! The bulk edit's form, turned into the vault's filter and edit. A port of the
//! web's `CalendarBulkEditSection.tsx`; matching, title edits and the plan are
//! `sealbook_vault::calendar`.

use std::collections::HashSet;

use sealbook_core::CoreCalendarEvent;
use sealbook_vault::calendar::{
    filter_events, plan_bulk_edit, BulkEdit, CalendarChoice, EventFilter, PlannedChange, TitleEdit,
    TitleMatch,
};

use super::layout::parse_day;

/// Matches listed at once; the rest stay in the selection.
pub const LISTED_MATCHES: usize = 300;

pub const MATCH_KINDS: [(TitleMatch, &str); 4] = [
    (TitleMatch::Prefix, "Title starts with"),
    (TitleMatch::Contains, "Title contains"),
    (TitleMatch::Suffix, "Title ends with"),
    (TitleMatch::Exact, "Title is exactly"),
];

pub const TITLE_ACTIONS: [&str; 6] = [
    "Keep titles",
    "Remove the matched text",
    "Find and replace",
    "Add to the start",
    "Add to the end",
    "Rename all to",
];

const STRIP: usize = 1;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BulkForm {
    pub text: String,
    pub match_index: usize,
    pub case_sensitive: bool,
    /// `None` for every calendar.
    pub calendar: Option<String>,
    pub from: String,
    pub to: String,
    pub title_action: usize,
    pub find: String,
    pub replace: String,
    pub title_text: String,
    /// The calendar to move to; `None` leaves each event where it is.
    pub target: Option<String>,
    /// Matches start ticked; these were unticked by hand.
    pub excluded: HashSet<String>,
}

impl BulkForm {
    /// Nothing is listed until something narrows the search.
    pub fn filtering(&self) -> bool {
        !self.text.is_empty()
            || !self.from.trim().is_empty()
            || !self.to.trim().is_empty()
            || self.calendar.is_some()
    }

    pub fn match_kind(&self) -> TitleMatch {
        MATCH_KINDS
            .get(self.match_index)
            .map_or(TitleMatch::Prefix, |m| m.0)
    }

    pub fn can_strip(&self) -> bool {
        !self.text.is_empty() && self.match_kind() != TitleMatch::Exact
    }

    fn filter(&self) -> EventFilter {
        // A half-typed date narrows nothing.
        let day = |text: &str| {
            let text = text.trim();
            (text.len() == 10 && parse_day(text).is_some()).then(|| text.to_string())
        };
        EventFilter {
            text: self.text.clone(),
            match_kind: self.match_kind(),
            case_sensitive: self.case_sensitive,
            calendar: match &self.calendar {
                Some(id) => CalendarChoice::One(id.clone()),
                None => CalendarChoice::All,
            },
            from: day(&self.from),
            to: day(&self.to),
        }
    }

    fn title_edit(&self) -> TitleEdit {
        match self.title_action {
            STRIP if self.can_strip() => TitleEdit::Strip,
            2 => TitleEdit::Replace {
                find: self.find.clone(),
                replace: self.replace.clone(),
            },
            3 => TitleEdit::Prefix(self.title_text.clone()),
            4 => TitleEdit::Suffix(self.title_text.clone()),
            5 => TitleEdit::Set(self.title_text.clone()),
            _ => TitleEdit::Keep,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Every readable match in order, with whether it is ticked and what the
    /// edit would do to it.
    pub rows: Vec<(bool, PlannedChange)>,
    /// Matches written by a newer app version, which are left alone.
    pub unreadable: usize,
}

impl Plan {
    pub fn selected(&self) -> impl Iterator<Item = &PlannedChange> {
        self.rows
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, change)| change)
    }

    pub fn selected_count(&self) -> usize {
        self.selected().count()
    }

    pub fn changes(&self) -> impl Iterator<Item = &PlannedChange> {
        self.selected().filter(|change| change.changed)
    }
}

pub fn plan(events: &[&CoreCalendarEvent], form: &BulkForm, timezone: &str) -> Plan {
    if !form.filtering() {
        return Plan::default();
    }
    let filter = form.filter();
    let matches = filter_events(events.iter().copied(), &filter, timezone);
    let (readable, unreadable): (Vec<_>, Vec<_>) =
        matches.into_iter().partition(|event| event.readable);
    let edit = BulkEdit {
        title: form.title_edit(),
        calendar_id: form.target.clone(),
    };
    let rows = plan_bulk_edit(&readable, &edit, &filter)
        .into_iter()
        .map(|change| (!form.excluded.contains(&change.event.id), change))
        .collect();
    Plan {
        rows,
        unreadable: unreadable.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealbook_core::event_parse;
    use sealbook_vault::calendar::event_draft;

    fn event(id: &str, title: &str, start: &str, version: &str) -> CoreCalendarEvent {
        let body = serde_json::json!({
            "version": version, "title": title, "start": start,
            "calendarId": "work", "x-keep": 1
        });
        event_parse(id, &body.to_string())
    }

    fn events() -> Vec<CoreCalendarEvent> {
        vec![
            event("a", "HOL - Paris", "2026-07-01", "1.0.0"),
            event("b", "HOL - Rome", "2026-08-01", "1.0.0"),
            event("c", "Standup", "2026-07-02", "1.0.0"),
            event("d", "HOL - Future", "2026-09-01", "9.0.0"),
        ]
    }

    fn form(text: &str) -> BulkForm {
        BulkForm {
            text: text.into(),
            ..BulkForm::default()
        }
    }

    fn run(form: &BulkForm) -> Plan {
        let events = events();
        let refs: Vec<&CoreCalendarEvent> = events.iter().collect();
        plan(&refs, form, "Europe/London")
    }

    #[test]
    fn lists_nothing_until_something_narrows_the_search() {
        assert!(run(&BulkForm::default()).rows.is_empty());
    }

    #[test]
    fn lists_only_readable_matches() {
        let plan = run(&form("hol -"));
        assert_eq!(plan.rows.len(), 2);
        assert_eq!(plan.unreadable, 1);
    }

    #[test]
    fn strips_the_prefix_and_moves_the_selection_keeping_unknown_keys() {
        let plan = run(&BulkForm {
            title_action: STRIP,
            target: Some("holidays".into()),
            ..form("HOL - ")
        });
        let changed: Vec<(&str, &str, Option<&str>)> = plan
            .changes()
            .map(|c| {
                (
                    c.event.id.as_str(),
                    c.title.as_str(),
                    c.calendar_id.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            changed,
            [
                ("a", "Paris", Some("holidays")),
                ("b", "Rome", Some("holidays"))
            ]
        );
        let first = plan.changes().next().unwrap();
        assert!(event_draft(first.event.clone())
            .raw
            .unwrap()
            .contains("x-keep"));
    }

    #[test]
    fn leaves_out_an_unticked_event() {
        let mut form = BulkForm {
            title_action: STRIP,
            ..form("HOL")
        };
        form.excluded.insert("b".into());
        let plan = run(&form);
        assert_eq!(plan.selected_count(), 1);
        assert_eq!(
            plan.changes()
                .map(|c| c.event.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
    }

    #[test]
    fn removing_the_match_is_not_offered_for_an_exact_title() {
        let plan = run(&BulkForm {
            match_index: 3,
            title_action: STRIP,
            ..form("Standup")
        });
        assert_eq!(plan.rows.len(), 1);
        assert_eq!(plan.changes().count(), 0);
    }
}
