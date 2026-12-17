//! Where events sit on the calendar grids: the month and week day lists, the
//! lanes multi-day bars keep from day to day, and the side-by-side columns of
//! overlapping timed events. A port of the web's `calendarModel.ts`; the
//! occurrences and spans themselves come from `sealbook_vault::calendar`.

use jiff::civil::Date;
use jiff::Span;
use sealbook_core::CoreCalendarEvent;
use sealbook_vault::calendar::{expand_events, span_of, utc_to_local_input, EventSpan, Occurrence};

pub const DAY_MINUTES: i32 = 24 * 60;

/// Blocks shorter than this hide their time line.
pub const COMPACT_MINUTES: i32 = 45;

/// The shortest a timed block is drawn, so that its title can be read and
/// clicked. `calendar-timeline.slint` draws it as half an hour row's height.
const SHOWN_MINUTES: i32 = 30;

/// The weekday a week opens on: 0 Sunday, 1 Monday.
pub type WeekStart = u8;

const WEEKDAY_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

pub fn day_key(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

pub fn parse_day(value: &str) -> Option<Date> {
    value.get(..10)?.parse().ok()
}

pub fn shift_days(date: Date, days: i64) -> Date {
    date.checked_add(Span::new().days(days)).unwrap_or(date)
}

/// How far `date` sits into a week that opens on `week_start`.
pub fn weekday_index(date: Date, week_start: WeekStart) -> i64 {
    let sunday_based = i64::from(date.weekday().to_sunday_zero_offset());
    (sunday_based - i64::from(week_start) + 7) % 7
}

/// The weekday headings, opening on `week_start`.
pub fn weekday_labels(week_start: WeekStart) -> Vec<&'static str> {
    let start = usize::from(week_start % 7);
    WEEKDAY_SHORT[start..]
        .iter()
        .chain(&WEEKDAY_SHORT[..start])
        .copied()
        .collect()
}

/// The 42 days a month grid shows, opening on the week that holds the 1st.
pub fn month_days(month: Date, week_start: WeekStart) -> Vec<Date> {
    let first = month.first_of_month();
    let start = shift_days(first, -weekday_index(first, week_start));
    (0..42).map(|offset| shift_days(start, offset)).collect()
}

pub fn week_days(date: Date, week_start: WeekStart) -> Vec<Date> {
    let start = shift_days(date, -weekday_index(date, week_start));
    (0..7).map(|offset| shift_days(start, offset)).collect()
}

/// An occurrence with the days it covers. `bar` marks an all-day event or one
/// that runs over more than one day: these are drawn as bars, not timed blocks.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub occurrence: Occurrence,
    pub span: EventSpan,
    pub bar: bool,
}

impl Placed {
    pub fn id(&self) -> &str {
        &self.occurrence.event.id
    }

    pub fn covers(&self, day: &str) -> bool {
        day >= self.span.start_day.as_str() && day <= self.span.end_day.as_str()
    }
}

fn is_bar(event: &CoreCalendarEvent, span: &EventSpan) -> bool {
    !event.start.contains('T') || span.end_day > span.start_day
}

fn span_days(span: &EventSpan) -> i64 {
    match (parse_day(&span.start_day), parse_day(&span.end_day)) {
        (Some(start), Some(end)) => start.until(end).map(|s| s.get_days().into()).unwrap_or(0),
        _ => 0,
    }
}

/// The occurrences that touch any day from `from` to `to`. Expansion yields only
/// occurrences that start in its window, so the window opens early by the
/// longest event's length to catch one already under way.
pub fn occurrences_in<'a>(
    events: impl IntoIterator<Item = &'a CoreCalendarEvent> + Clone,
    from: Date,
    to: Date,
    fallback_timezone: &str,
) -> Vec<Placed> {
    let longest = events
        .clone()
        .into_iter()
        .map(|event| span_days(&span_of(event, fallback_timezone)))
        .max()
        .unwrap_or(0);
    let (from_key, to_key) = (day_key(from), day_key(to));
    expand_events(
        events,
        &day_key(shift_days(from, -longest)),
        &to_key,
        fallback_timezone,
    )
    .into_iter()
    .filter_map(|occurrence| {
        let span = span_of(&occurrence.event, fallback_timezone);
        if span.end_day < from_key || span.start_day > to_key {
            return None;
        }
        let bar = is_bar(&occurrence.event, &span);
        Some(Placed {
            occurrence,
            span,
            bar,
        })
    })
    .collect()
}

/// A timed event in a day column. `lane` of `lanes` is its share of the width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedBlock {
    /// Index into the slice it was laid out from.
    pub index: usize,
    pub start_minutes: i32,
    pub end_minutes: i32,
    pub lane: usize,
    pub lanes: usize,
}

impl TimedBlock {
    pub fn compact(&self) -> bool {
        self.end_minutes - self.start_minutes < COMPACT_MINUTES
    }

    /// The minutes the block takes up on screen, which is what overlaps.
    fn shown(&self) -> (i32, i32) {
        let start = self.start_minutes.min(DAY_MINUTES - SHOWN_MINUTES);
        (start, self.end_minutes.max(start + SHOWN_MINUTES))
    }
}

fn minutes_of(local: &str) -> Option<i32> {
    let (hour, minute) = local.get(11..16)?.split_once(':')?;
    Some(hour.parse::<i32>().ok()? * 60 + minute.parse::<i32>().ok()?)
}

/// The timed events that start on `day`, in overlap columns: each cluster of
/// events that overlap shares the width, and an event takes the first lane free
/// by its start. No end counts as an hour and an end at or before the start as
/// half an hour.
pub fn timed_events_for_day(
    placed: &[Placed],
    day: &str,
    fallback_timezone: &str,
) -> Vec<TimedBlock> {
    let mut blocks: Vec<TimedBlock> = placed
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.bar && item.span.start_day == day)
        .filter_map(|(index, item)| {
            let event = &item.occurrence.event;
            let zone = event.timezone.as_deref().unwrap_or(fallback_timezone);
            let start = minutes_of(&utc_to_local_input(&event.start, zone)?)?;
            let mut end = event
                .end
                .as_deref()
                .filter(|end| end.contains('T'))
                .and_then(|end| utc_to_local_input(end, zone))
                .and_then(|local| minutes_of(&local))
                .unwrap_or(start + 60);
            if end <= start {
                end = start + 30;
            }
            Some(TimedBlock {
                index,
                start_minutes: start,
                end_minutes: end.min(DAY_MINUTES),
                lane: 0,
                lanes: 1,
            })
        })
        .collect();
    blocks.sort_by(|a, b| {
        a.start_minutes
            .cmp(&b.start_minutes)
            .then(b.end_minutes.cmp(&a.end_minutes))
    });

    let mut laid = Vec::with_capacity(blocks.len());
    let mut cluster: Vec<TimedBlock> = Vec::new();
    let mut cluster_end = -1;
    let flush = |cluster: &mut Vec<TimedBlock>, laid: &mut Vec<TimedBlock>| {
        let mut lane_ends: Vec<i32> = Vec::new();
        for block in cluster.iter_mut() {
            let (start, end) = block.shown();
            match lane_ends.iter().position(|taken| *taken <= start) {
                Some(lane) => {
                    lane_ends[lane] = end;
                    block.lane = lane;
                }
                None => {
                    block.lane = lane_ends.len();
                    lane_ends.push(end);
                }
            }
        }
        for mut block in cluster.drain(..) {
            block.lanes = lane_ends.len();
            laid.push(block);
        }
    };
    for block in blocks {
        let (start, end) = block.shown();
        if !cluster.is_empty() && start >= cluster_end {
            flush(&mut cluster, &mut laid);
            cluster_end = -1;
        }
        cluster_end = cluster_end.max(end);
        cluster.push(block);
    }
    flush(&mut cluster, &mut laid);
    laid
}

/// For each of `days`, the event in each row, so a multi-day bar keeps its row
/// from one day to the next. `None` is an empty row kept to line bars up; rows
/// past the last event are dropped. Entries index into `placed`.
pub fn day_slots(days: &[Date], placed: &[Placed]) -> Vec<Vec<Option<usize>>> {
    let mut active: Vec<Option<usize>> = Vec::new();
    let mut out = Vec::with_capacity(days.len());
    for day in days {
        let key = day_key(*day);
        let mut today: Vec<usize> = (0..placed.len())
            .filter(|&i| placed[i].covers(&key))
            .collect();
        today.sort_by_key(|&i| !placed[i].bar);

        for slot in active.iter_mut() {
            if slot.is_some_and(|i| !today.contains(&i)) {
                *slot = None;
            }
        }
        for index in today {
            if active.contains(&Some(index)) {
                continue;
            }
            match active.iter().position(Option::is_none) {
                Some(free) => active[free] = Some(index),
                None => active.push(Some(index)),
            }
        }
        while active.last() == Some(&None) {
            active.pop();
        }
        out.push(active.clone());
    }
    out
}

/// The new end when the start moves: the same wall-clock length, or for an
/// all-day event the same number of days. Values are `YYYY-MM-DD` or
/// `YYYY-MM-DDTHH:MM`; one that does not parse leaves the end as it was.
pub fn shift_end_with_start(
    previous_start: &str,
    previous_end: &str,
    next_start: &str,
    all_day: bool,
) -> String {
    if previous_end.is_empty() {
        return previous_end.to_string();
    }
    if all_day {
        let (Some(start), Some(end), Some(next)) = (
            parse_day(previous_start),
            parse_day(previous_end),
            parse_day(next_start),
        ) else {
            return previous_end.to_string();
        };
        let days = start.until(end).map(|s| s.get_days()).unwrap_or(0);
        return day_key(shift_days(next, days.into()));
    }
    let wall = |value: &str| -> Option<jiff::civil::DateTime> {
        let value = value.get(..16).unwrap_or(value);
        match value.split_once('T') {
            Some(_) => value.parse().ok(),
            None => parse_day(value).map(|d| d.at(0, 0, 0, 0)),
        }
    };
    let (Some(start), Some(end), Some(next)) =
        (wall(previous_start), wall(previous_end), wall(next_start))
    else {
        return previous_end.to_string();
    };
    let Ok(length) = start.until((jiff::Unit::Minute, end)) else {
        return previous_end.to_string();
    };
    match next.checked_add(length) {
        Ok(moved) => moved.strftime("%Y-%m-%dT%H:%M").to_string(),
        Err(_) => previous_end.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use sealbook_core::event_parse;

    pub(crate) fn event(id: &str, json: serde_json::Value) -> CoreCalendarEvent {
        let mut body = json;
        body["version"] = "1.0.0".into();
        event_parse(id, &body.to_string())
    }

    fn timed(id: &str, start: &str, end: &str) -> CoreCalendarEvent {
        event(
            id,
            serde_json::json!({"title": id, "start": start, "end": end, "timezone": "UTC"}),
        )
    }

    #[test]
    fn opens_the_month_grid_on_sunday_or_the_monday_before() {
        // 1 November 2026 is a Sunday.
        let november = date(2026, 11, 1);
        assert_eq!(day_key(month_days(november, 0)[0]), "2026-11-01");
        let monday = month_days(november, 1);
        assert_eq!(day_key(monday[0]), "2026-10-26");
        assert_eq!(monday.len(), 42);
    }

    #[test]
    fn runs_a_week_monday_to_sunday() {
        let week = week_days(date(2026, 11, 8), 1);
        assert_eq!(day_key(week[0]), "2026-11-02");
        assert_eq!(day_key(week[6]), "2026-11-08");
    }

    #[test]
    fn rotates_the_headings() {
        assert_eq!(
            weekday_labels(1),
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        );
        assert_eq!(weekday_labels(0)[0], "Sun");
    }

    #[test]
    fn keeps_a_timed_event_late_on_the_last_day_of_the_window() {
        let day = date(2026, 11, 7);
        let events = [timed(
            "Planning",
            "2026-11-07T09:00:00Z",
            "2026-11-07T10:00:00Z",
        )];
        let placed = occurrences_in(&events, day, day, "UTC");
        assert_eq!(placed.len(), 1);
        assert!(!placed[0].bar);
    }

    #[test]
    fn catches_a_multi_day_event_that_started_before_the_window() {
        let events = [event(
            "trip",
            serde_json::json!({"title": "Trip", "start": "2026-11-02", "end": "2026-11-06"}),
        )];
        let placed = occurrences_in(&events, date(2026, 11, 5), date(2026, 11, 5), "UTC");
        assert_eq!(placed.len(), 1);
        assert!(placed[0].bar);
    }

    #[test]
    fn an_all_day_event_is_a_bar_even_on_one_day() {
        let events = [event(
            "day",
            serde_json::json!({"title": "Holiday", "start": "2026-11-05"}),
        )];
        let placed = occurrences_in(&events, date(2026, 11, 5), date(2026, 11, 5), "UTC");
        assert!(placed[0].bar);
        assert!(timed_events_for_day(&placed, "2026-11-05", "UTC").is_empty());
    }

    #[test]
    fn overlapping_events_share_the_width_and_take_the_first_free_lane() {
        let events = [
            timed("a", "2026-11-05T09:00:00Z", "2026-11-05T11:00:00Z"),
            timed("b", "2026-11-05T09:30:00Z", "2026-11-05T10:00:00Z"),
            timed("c", "2026-11-05T10:00:00Z", "2026-11-05T10:30:00Z"),
            timed("d", "2026-11-05T13:00:00Z", "2026-11-05T14:00:00Z"),
        ];
        let day = date(2026, 11, 5);
        let placed = occurrences_in(&events, day, day, "UTC");
        let blocks = timed_events_for_day(&placed, "2026-11-05", "UTC");
        let lane = |id: &str| {
            let block = blocks.iter().find(|b| placed[b.index].id() == id).unwrap();
            (block.lane, block.lanes)
        };
        assert_eq!(lane("a"), (0, 2));
        assert_eq!(lane("b"), (1, 2));
        // b ends at 10:00, so c reuses its lane.
        assert_eq!(lane("c"), (1, 2));
        assert_eq!(lane("d"), (0, 1));
    }

    #[test]
    fn a_short_event_holds_its_lane_for_as_long_as_it_is_drawn() {
        let events = [
            timed("standup", "2026-11-05T09:30:00Z", "2026-11-05T09:45:00Z"),
            timed("next", "2026-11-05T09:45:00Z", "2026-11-05T10:00:00Z"),
            timed("later", "2026-11-05T10:15:00Z", "2026-11-05T10:30:00Z"),
            timed("last", "2026-11-05T23:35:00Z", "2026-11-05T23:40:00Z"),
            timed("latest", "2026-11-05T23:50:00Z", "2026-11-05T23:55:00Z"),
        ];
        let day = date(2026, 11, 5);
        let placed = occurrences_in(&events, day, day, "UTC");
        let blocks = timed_events_for_day(&placed, "2026-11-05", "UTC");
        let block = |id: &str| blocks.iter().find(|b| placed[b.index].id() == id).unwrap();
        let lane = |id: &str| (block(id).lane, block(id).lanes);
        assert_eq!(lane("standup"), (0, 2));
        assert_eq!(lane("next"), (1, 2));
        // Half an hour on from "next", nothing is left in the way.
        assert_eq!(lane("later"), (0, 1));
        // Both are drawn up from the foot of the day, so they meet there.
        assert_eq!(lane("last"), (0, 2));
        assert_eq!(lane("latest"), (1, 2));
        // The times themselves are kept.
        assert_eq!(block("standup").end_minutes, 9 * 60 + 45);
    }

    #[test]
    fn missing_and_backwards_ends_get_default_lengths() {
        let events = [
            event(
                "open",
                serde_json::json!({"title": "o", "start": "2026-11-05T09:00:00Z", "timezone": "UTC"}),
            ),
            timed("back", "2026-11-05T15:00:00Z", "2026-11-05T14:00:00Z"),
        ];
        let day = date(2026, 11, 5);
        let placed = occurrences_in(&events, day, day, "UTC");
        let blocks = timed_events_for_day(&placed, "2026-11-05", "UTC");
        let length = |id: &str| {
            let b = blocks.iter().find(|b| placed[b.index].id() == id).unwrap();
            b.end_minutes - b.start_minutes
        };
        assert_eq!(length("open"), 60);
        assert_eq!(length("back"), 30);
        assert!(blocks.iter().any(|b| b.compact()));
    }

    #[test]
    fn a_bar_keeps_its_row_across_days() {
        let events = [
            event(
                "one",
                serde_json::json!({"title": "One", "start": "2026-11-02"}),
            ),
            event(
                "trip",
                serde_json::json!({"title": "Trip", "start": "2026-11-02", "end": "2026-11-04"}),
            ),
            timed("late", "2026-11-03T09:00:00Z", "2026-11-03T10:00:00Z"),
        ];
        let days = [date(2026, 11, 2), date(2026, 11, 3), date(2026, 11, 4)];
        let placed = occurrences_in(&events, days[0], days[2], "UTC");
        let slots = day_slots(&days, &placed);
        let trip = placed.iter().position(|p| p.id() == "trip").unwrap();
        let row = slots[0].iter().position(|s| *s == Some(trip)).unwrap();
        assert_eq!(slots[1][row], Some(trip));
        assert_eq!(slots[2][row], Some(trip));
        // The single day "One" leaves an empty row behind on the 3rd, which the
        // timed event fills.
        let late = placed.iter().position(|p| p.id() == "late").unwrap();
        assert!(slots[1].contains(&Some(late)));
        assert_eq!(slots[2].len(), row + 1);
    }

    #[test]
    fn moving_the_start_keeps_the_length() {
        assert_eq!(
            shift_end_with_start(
                "2026-11-05T09:00",
                "2026-11-05T10:30",
                "2026-11-05T23:00",
                false
            ),
            "2026-11-06T00:30"
        );
        assert_eq!(
            shift_end_with_start("2026-11-05", "2026-11-07", "2026-11-30", true),
            "2026-12-02"
        );
        assert_eq!(
            shift_end_with_start("2026-11-05", "", "2026-11-06", true),
            ""
        );
    }

    #[test]
    fn keeps_local_time_and_day_across_a_clock_change() {
        // 09:00 in London every day across the end of summer time (25 Oct 2026).
        let events = [event(
            "standup",
            serde_json::json!({
                "title": "Standup",
                "start": "2026-10-23T08:00:00Z",
                "end": "2026-10-23T08:15:00Z",
                "timezone": "Europe/London",
                "recurrence": {"frequency": "daily"}
            }),
        )];
        let placed = occurrences_in(&events, date(2026, 10, 24), date(2026, 10, 27), "UTC");
        for day in ["2026-10-24", "2026-10-26"] {
            let blocks = timed_events_for_day(&placed, day, "UTC");
            assert_eq!(blocks.len(), 1, "{day}");
            assert_eq!(blocks[0].start_minutes, 9 * 60, "{day}");
        }
    }
}
