//! The rules behind the form's day, month and year date field, which stores
//! `YYYY`, `YYYY-MM` or `YYYY-MM-DD` as sealbook-web's `PartialDateInput` does.

use slint::ComponentHandle;

use super::edit::is_partial_date;
use crate::{AppWindow, DateBridge, DateParts};

/// Before a month is chosen every day is possible, and before the year is
/// complete February keeps its 29th.
fn days_in(year: &str, month: i32) -> i32 {
    let year = Some(year)
        .filter(|year| year.len() == 4)
        .and_then(|year| year.parse::<i16>().ok())
        .unwrap_or(2000);
    i8::try_from(month)
        .ok()
        .and_then(|month| jiff::civil::Date::new(year, month, 1).ok())
        .map_or(31, |first| i32::from(first.days_in_month()))
}

/// The parts of a stored value. `iso` is false for a blank value and for text
/// that is not a date, which the form leaves editable as typed.
fn parse(value: &str) -> DateParts {
    if !is_partial_date(value) {
        return DateParts::default();
    }
    let mut parts = value.split('-');
    let year = parts.next().unwrap_or_default();
    let mut number = || parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    DateParts {
        iso: true,
        year: year.into(),
        month: number(),
        day: number(),
        stored: value.into(),
    }
}

/// The parts after a change, with 0 for no month or day. A day needs a month
/// that has it, and nothing is stored until the year has four digits.
fn compose(year: &str, month: i32, day: i32) -> DateParts {
    let year: String = year.chars().filter(char::is_ascii_digit).take(4).collect();
    let month = if (1..=12).contains(&month) { month } else { 0 };
    let day = if month != 0 && (1..=days_in(&year, month)).contains(&day) {
        day
    } else {
        0
    };
    let stored = match (year.len(), month, day) {
        (4, 0, _) => year.clone(),
        (4, _, 0) => format!("{year}-{month:02}"),
        (4, _, _) => format!("{year}-{month:02}-{day:02}"),
        _ => String::new(),
    };
    DateParts {
        iso: !stored.is_empty(),
        year: year.into(),
        month,
        day,
        stored: stored.into(),
    }
}

pub fn wire(ui: &AppWindow) {
    let bridge = ui.global::<DateBridge>();
    bridge.on_parse(|value| parse(&value));
    bridge.on_compose(|year, month, day| compose(&year, month, day));
    bridge.on_days_in(|year, month| days_in(&year, month));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(year: &str, month: i32, day: i32) -> String {
        compose(year, month, day).stored.into()
    }

    #[test]
    fn stores_a_year_then_a_month_then_a_day() {
        assert_eq!(stored("2021", 0, 0), "2021");
        assert_eq!(stored("2021", 3, 0), "2021-03");
        assert_eq!(stored("2021", 3, 9), "2021-03-09");
        assert_eq!(stored("1843", 0, 0), "1843");
    }

    #[test]
    fn keeps_the_parts_while_the_year_is_incomplete() {
        let parts = compose("20", 9, 4);
        assert_eq!(parts.stored, "");
        assert!(!parts.iso);
        assert_eq!((parts.year.as_str(), parts.month, parts.day), ("20", 9, 4));
    }

    #[test]
    fn the_year_takes_four_digits_only() {
        assert_eq!(compose("2o2-1999", 0, 0).year, "2219");
    }

    #[test]
    fn a_day_needs_a_month_that_has_it() {
        assert_eq!(stored("2019", 0, 12), "2019");
        assert_eq!(stored("2023", 2, 31), "2023-02");
        assert_eq!(stored("2023", 2, 29), "2023-02");
        assert_eq!(stored("2024", 2, 29), "2024-02-29");
        assert_eq!(compose("", 2, 29).day, 29);
    }

    #[test]
    fn counts_the_days_offered() {
        assert_eq!(days_in("", 0), 31);
        assert_eq!(days_in("202", 2), 29);
        assert_eq!(days_in("1900", 2), 28);
        assert_eq!(days_in("2026", 4), 30);
    }

    #[test]
    fn reads_each_precision_back() {
        for (value, month, day) in [("2019", 0, 0), ("2019-06", 6, 0), ("2019-06-12", 6, 12)] {
            let parts = parse(value);
            assert!(parts.iso, "{value}");
            assert_eq!(
                (parts.year.as_str(), parts.month, parts.day),
                ("2019", month, day)
            );
            assert_eq!(stored(&parts.year, parts.month, parts.day), value);
        }
    }

    #[test]
    fn leaves_anything_else_as_text() {
        for value in ["", "the summer of 2019", "2019-13", "2019-6-1"] {
            assert!(!parse(value).iso, "{value}");
        }
    }
}
