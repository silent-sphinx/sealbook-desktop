//! What narrows a Drive search besides its text: the kind of file, when it was
//! last changed and how big it is.

use std::ops::Range;

use jiff::civil::Date;
use jiff::{ToSpan, ZonedDateTime};

/// Each menu entry with the kind, as `file_kind_label` has it, that it keeps.
const KINDS: [(&str, &str); 11] = [
    ("Folders", "Folder"),
    ("Images", "Image"),
    ("Videos", "Video"),
    ("Audio", "Audio"),
    ("PDFs", "PDF"),
    ("Documents", "Document"),
    ("Spreadsheets", "Spreadsheet"),
    ("Presentations", "Presentation"),
    ("Text files", "Text"),
    ("Archives", "Archive"),
    ("Other files", "File"),
];

#[derive(Clone, Copy)]
enum Span {
    /// From this many days before today on.
    Days(i32),
    /// The calendar year this many before the current one.
    Year(i16),
    /// Everything before that year.
    BeforeYear(i16),
}

const DATES: [(&str, Span); 6] = [
    ("Today", Span::Days(0)),
    ("Last 7 days", Span::Days(7)),
    ("Last 30 days", Span::Days(30)),
    ("This year", Span::Year(0)),
    ("Last year", Span::Year(1)),
    ("Older", Span::BeforeYear(1)),
];

const MB: u64 = 1_000_000;

const SIZES: [(&str, Range<u64>); 5] = [
    ("Under 1 MB", 0..MB),
    ("1 to 10 MB", MB..10 * MB),
    ("10 to 100 MB", 10 * MB..100 * MB),
    ("100 MB to 1 GB", 100 * MB..1000 * MB),
    ("Over 1 GB", 1000 * MB..u64::MAX),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Kind,
    Date,
    Size,
}

impl Filter {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "kind" => Some(Self::Kind),
            "date" => Some(Self::Date),
            "size" => Some(Self::Size),
            _ => None,
        }
    }

    /// What its menu lists, starting with the entry that turns it off.
    pub fn labels(self) -> Vec<&'static str> {
        match self {
            Self::Kind => labels("Any type", &KINDS),
            Self::Date => labels("Any date", &DATES),
            Self::Size => labels("Any size", &SIZES),
        }
    }
}

fn labels<T>(any: &'static str, entries: &[(&'static str, T)]) -> Vec<&'static str> {
    std::iter::once(any)
        .chain(entries.iter().map(|(label, _)| *label))
        .collect()
}

/// The entry picked in each menu, 0 being the one that turns it off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    kind: usize,
    date: usize,
    size: usize,
}

impl Filters {
    pub fn picked(&self, filter: Filter) -> usize {
        match filter {
            Filter::Kind => self.kind,
            Filter::Date => self.date,
            Filter::Size => self.size,
        }
    }

    pub fn pick(&mut self, filter: Filter, entry: usize) {
        if entry >= filter.labels().len() {
            return;
        }
        match filter {
            Filter::Kind => self.kind = entry,
            Filter::Date => self.date = entry,
            Filter::Size => self.size = entry,
        }
    }

    /// The filters as limits to hold items to. Dates are taken in the zone of `now`.
    pub fn limits(&self, now: &ZonedDateTime) -> Limits {
        Limits {
            kind: chosen(&KINDS, self.kind).copied(),
            changed: chosen(&DATES, self.date).map(|span| span.seconds(now)),
            size: chosen(&SIZES, self.size).cloned(),
        }
    }
}

fn chosen<'a, T>(entries: &'a [(&str, T)], picked: usize) -> Option<&'a T> {
    entries.get(picked.checked_sub(1)?).map(|(_, value)| value)
}

impl Span {
    fn seconds(self, now: &ZonedDateTime) -> Range<i64> {
        let today = now.date();
        // A day may start later than midnight where the clocks change then.
        let start = |day: Date| {
            day.to_zoned_datetime(now.time_zone().clone())
                .map_or(i64::MIN, |start| start.timestamp().as_second())
        };
        let year = |back: i16| start(Date::new(today.year() - back, 1, 1).unwrap_or(Date::MIN));
        match self {
            Self::Days(back) => start(today.saturating_sub(back.days()))..i64::MAX,
            Self::Year(0) => year(0)..i64::MAX,
            Self::Year(back) => year(back)..year(back - 1),
            Self::BeforeYear(back) => i64::MIN..year(back),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    kind: Option<&'static str>,
    changed: Option<Range<i64>>,
    size: Option<Range<u64>>,
}

impl Limits {
    pub fn any(&self) -> bool {
        *self != Self::default()
    }

    /// Whether an item is within them. `changed` is in Unix seconds, 0 when not
    /// known, and a folder has no size.
    pub fn allow(&self, kind: &str, changed: i64, size: Option<u64>) -> bool {
        self.kind.is_none_or(|only| only == kind)
            && self
                .changed
                .as_ref()
                .is_none_or(|range| changed != 0 && range.contains(&changed))
            && self
                .size
                .as_ref()
                .is_none_or(|range| size.is_some_and(|size| range.contains(&size)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: &str = "2026-07-10T12:00:00+01:00[Europe/London]";

    fn limits(filter: Filter, label: &str, now: &str) -> Limits {
        let entry = filter.labels().iter().position(|each| *each == label);
        let mut filters = Filters::default();
        filters.pick(filter, entry.unwrap());
        let limits = filters.limits(&now.parse().unwrap());
        assert!(limits.any());
        limits
    }

    fn dated(label: &str, stamp: &str) -> bool {
        let at = stamp.parse::<jiff::Timestamp>().unwrap().as_second();
        limits(Filter::Date, label, NOON).allow("PDF", at, Some(1))
    }

    #[test]
    fn days_start_at_midnight_where_the_person_is() {
        // Midnight on the 10th in London is 23:00 on the 9th in UTC.
        assert!(dated("Today", "2026-07-09T23:00:00Z"));
        assert!(!dated("Today", "2026-07-09T22:59:59Z"));
        assert!(dated("Last 7 days", "2026-07-02T23:00:00Z"));
        assert!(!dated("Last 7 days", "2026-07-02T22:59:59Z"));
        assert!(dated("Last 30 days", "2026-06-10T09:00:00Z"));
        assert!(!dated("Last 30 days", "2026-06-09T09:00:00Z"));
    }

    #[test]
    fn every_date_is_in_one_of_this_year_last_year_and_older() {
        for (stamp, label) in [
            ("2026-01-01T00:00:00Z", "This year"),
            ("2025-12-31T23:59:59Z", "Last year"),
            ("2025-01-01T00:00:00Z", "Last year"),
            ("2024-12-31T23:59:59Z", "Older"),
        ] {
            for each in ["This year", "Last year", "Older"] {
                assert_eq!(dated(each, stamp), each == label, "{stamp} {each}");
            }
        }
    }

    #[test]
    fn an_unknown_date_matches_no_date() {
        for label in &Filter::Date.labels()[1..] {
            let limits = limits(Filter::Date, label, NOON);
            assert!(!limits.allow("PDF", 0, Some(1)), "{label}");
        }
    }

    #[test]
    fn every_size_is_in_one_entry_and_a_folder_in_none() {
        let sizes = Filter::Size.labels();
        for (size, label) in [
            (0, "Under 1 MB"),
            (999_999, "Under 1 MB"),
            (1_000_000, "1 to 10 MB"),
            (10_000_000, "10 to 100 MB"),
            (100_000_000, "100 MB to 1 GB"),
            (1_000_000_000, "Over 1 GB"),
        ] {
            for each in &sizes[1..] {
                let limits = limits(Filter::Size, each, NOON);
                assert_eq!(limits.allow("PDF", 1, Some(size)), *each == label, "{size}");
                assert!(!limits.allow("Folder", 1, None));
            }
        }
    }

    #[test]
    fn an_entry_a_menu_does_not_have_changes_nothing() {
        let mut filters = Filters::default();
        filters.pick(Filter::Size, 99);
        assert_eq!(filters, Filters::default());
        assert!(!filters.limits(&NOON.parse().unwrap()).any());
    }
}
