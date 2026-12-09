//! What the Calendar screen shows, worked out from the vault's calendars and
//! events with no Slint in sight, plus the event form and the calendar writes'
//! rules. Mirrors sealbook-web's `CalendarView.tsx`, `CalendarViews.tsx`,
//! `CalendarSidebar.tsx` and `calendar.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};

use jiff::civil::Date;
use sealbook_core::{
    alert_retimed, default_calendar_id, order_containers, CoreCalendar, CoreCalendarDraft,
    CoreCalendarEvent, CoreCalendarEventDraft, CoreEventAlert, CoreNthWeekday, CoreOrderItem,
    CorePayloadKind, CoreRecurrence, CoreRecurrenceFrequency, TrashRoot, DEFAULT_CALENDAR_COLOR,
    MAX_EVENT_ALERTS,
};
use sealbook_vault::calendar::{event_draft, local_input_to_utc, utc_to_local_input, TaskMark};

use super::layout::{
    day_key, day_slots, month_days, occurrences_in, parse_day, shift_days, timed_events_for_day,
    week_days, weekday_index, weekday_labels, Placed, WeekStart,
};
use crate::app::menu::{Section, Tone};
use crate::app::trash_list::{self, TrashRowData};
use crate::contacts::books::PALETTE;

/// Event rows a month cell shows before it folds the rest into "+N more".
pub const MAX_MONTH_EVENTS: usize = 4;
pub const MAX_MONTH_TASK_MARKS: usize = 2;
pub const DEFAULT_REPEAT_COUNT: u32 = 10;
pub const DEFAULT_CALENDAR_NAME: &str = "Default Calendar";

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS_LONG: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Day,
    Week,
    #[default]
    Month,
    Year,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Day, Mode::Week, Mode::Month, Mode::Year];

    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|mode| *mode == self).unwrap_or(2) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
            .unwrap_or_default()
    }
}

/// Where the view stands: the mode, the selected day and the month on show.
#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    pub mode: Mode,
    pub selected: Date,
    pub month: Date,
}

impl Cursor {
    pub fn at(today: Date) -> Self {
        Self {
            mode: Mode::Month,
            selected: today,
            month: today.first_of_month(),
        }
    }

    pub fn select(&mut self, day: Date) {
        self.selected = day;
        if day.first_of_month() != self.month {
            self.month = day.first_of_month();
        }
    }

    /// One step of whatever the view shows, back (-1) or forward (1).
    pub fn step(&mut self, direction: i64) {
        match self.mode {
            Mode::Month => self.month = add_months(self.month, direction),
            Mode::Year => self.month = add_months(self.month, 12 * direction),
            Mode::Week => self.select(shift_days(self.selected, 7 * direction)),
            Mode::Day => self.select(shift_days(self.selected, direction)),
        }
    }

    /// The first and last day the view draws.
    pub fn range(&self, week_start: WeekStart) -> (Date, Date) {
        match self.mode {
            Mode::Day => (self.selected, self.selected),
            Mode::Week => {
                let week = week_days(self.selected, week_start);
                (week[0], week[6])
            }
            Mode::Month => {
                let days = month_days(self.month, week_start);
                (days[0], days[41])
            }
            Mode::Year => {
                let first = Date::new(self.month.year(), 1, 1).unwrap_or(self.month);
                (first, Date::new(self.month.year(), 12, 31).unwrap_or(first))
            }
        }
    }
}

fn add_months(month: Date, months: i64) -> Date {
    month
        .first_of_month()
        .checked_add(jiff::Span::new().months(months))
        .unwrap_or(month)
}

/// What a device keeps for itself, and the clock.
#[derive(Clone, Debug)]
pub struct Context<'a> {
    pub week_start: WeekStart,
    pub timezone: &'a str,
    pub today: Date,
    /// Minutes past local midnight, for the now line.
    pub now_minutes: i32,
    /// Archived calendars switched on here for a look.
    pub shown_archived: &'a HashSet<String>,
    /// `None` when the task overlay is off or the tasks feature is.
    pub task_marks: Option<&'a BTreeMap<String, Vec<TaskMark>>>,
}

/// Whether a calendar is drawn: a calendar in play unless hidden (a flag synced
/// with the account), an archived one only when shown here for a look.
pub fn is_shown(calendar: &CoreCalendar, shown_archived: &HashSet<String>) -> bool {
    if calendar.archived {
        shown_archived.contains(&calendar.id)
    } else {
        !calendar.hide_from_all
    }
}

/// The events the grid draws: those whose calendar exists and is shown, or
/// that have no calendar at all.
pub fn shown_events<'a>(
    events: &[&'a CoreCalendarEvent],
    calendars: &[&CoreCalendar],
    shown_archived: &HashSet<String>,
) -> Vec<&'a CoreCalendarEvent> {
    let shown: HashSet<&str> = calendars
        .iter()
        .filter(|calendar| is_shown(calendar, shown_archived))
        .map(|calendar| calendar.id.as_str())
        .collect();
    events
        .iter()
        .filter(|event| match event.calendar_id.as_deref() {
            None | Some("") => true,
            Some(id) => shown.contains(id),
        })
        .copied()
        .collect()
}

fn colour_of(calendars: &HashMap<&str, &CoreCalendar>, event: &CoreCalendarEvent) -> String {
    event
        .calendar_id
        .as_deref()
        .and_then(|id| calendars.get(id))
        .map(|calendar| calendar.color.clone())
        .unwrap_or_else(|| DEFAULT_CALENDAR_COLOR.to_string())
}

/// The calendars in play, default first then by name, as core orders containers.
pub fn sort_calendars<'a>(calendars: &[&'a CoreCalendar]) -> Vec<&'a CoreCalendar> {
    let items: Vec<CoreOrderItem> = calendars
        .iter()
        .map(|calendar| CoreOrderItem {
            id: calendar.id.clone(),
            name: calendar.name.clone(),
            pinned: false,
            stamp: String::new(),
        })
        .collect();
    let by_id: HashMap<&str, &CoreCalendar> = calendars
        .iter()
        .map(|calendar| (calendar.id.as_str(), *calendar))
        .collect();
    order_containers(&default_calendar_id(), &items)
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

/// The first base swatch no calendar uses yet, so a new one stands apart.
pub fn next_calendar_color(calendars: &[&CoreCalendar]) -> String {
    let used: HashSet<String> = calendars
        .iter()
        .map(|calendar| calendar.color.to_lowercase())
        .collect();
    PALETTE[1]
        .iter()
        .find(|swatch| !used.contains(**swatch))
        .map(|swatch| swatch.to_string())
        .unwrap_or_else(|| DEFAULT_CALENDAR_COLOR.to_string())
}

/// One row in a cell or the all-day strip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chip {
    /// Empty for a blank row kept to line bars up.
    pub id: String,
    pub source_id: String,
    /// Blank on a bar's later days, so the title shows once per week row.
    pub title: String,
    pub time: String,
    pub color: String,
    pub bar: bool,
    pub starts: bool,
    pub ends: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskChip {
    pub id: String,
    pub title: String,
    pub time: String,
    pub overdue: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonthCell {
    pub key: String,
    pub day: i32,
    pub in_month: bool,
    pub weekend: bool,
    pub today: bool,
    pub selected: bool,
    pub rows: Vec<Chip>,
    /// Events folded into "+N more".
    pub more: usize,
    pub tasks: Vec<TaskChip>,
    pub more_tasks: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub id: String,
    pub source_id: String,
    pub title: String,
    pub time: String,
    pub color: String,
    pub start_minutes: i32,
    pub end_minutes: i32,
    pub lane: i32,
    pub lanes: i32,
    pub compact: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DayColumn {
    pub key: String,
    pub weekday: String,
    pub day: i32,
    pub today: bool,
    pub selected: bool,
    /// The all-day strip's rows, the same number in every column.
    pub all_day: Vec<Chip>,
    pub tasks: Vec<TaskChip>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MiniCell {
    pub key: String,
    /// 0 for a padding cell outside the month.
    pub day: i32,
    pub today: bool,
    pub selected: bool,
    pub marked: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MiniMonth {
    pub title: String,
    pub current: bool,
    pub cells: Vec<MiniCell>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CalendarRow {
    pub id: String,
    pub name: String,
    pub color: String,
    pub shown: bool,
    pub count: usize,
    pub favorite: bool,
    pub archived: bool,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub heading: String,
    pub weekday_labels: Vec<String>,
    pub month: Vec<MonthCell>,
    pub columns: Vec<DayColumn>,
    /// Rows in the all-day strip, task marks included; 0 hides the strip.
    pub all_day_rows: usize,
    /// Where the timeline opens: an hour before the first event, or 08:00.
    pub scroll_minutes: i32,
    pub now_minutes: i32,
    pub year: Vec<MiniMonth>,
    pub favourites: Vec<CalendarRow>,
    pub calendars: Vec<CalendarRow>,
    pub archived: Vec<CalendarRow>,
    pub all_shown: bool,
}

pub fn month_title(month: Date) -> String {
    format!("{} {}", MONTHS[month.month() as usize - 1], month.year())
}

fn long_day(day: Date) -> String {
    format!(
        "{} {} {} {}",
        WEEKDAYS_LONG[day.weekday().to_sunday_zero_offset() as usize],
        day.day(),
        MONTHS[day.month() as usize - 1],
        day.year()
    )
}

/// "2 – 8 November 2026", "30 November – 6 December 2026", with the year on
/// both sides only when it changes.
pub fn week_range(start: Date, end: Date) -> String {
    let month = |day: Date| MONTHS[day.month() as usize - 1];
    let left = if start.year() != end.year() {
        format!("{} {} {}", start.day(), month(start), start.year())
    } else if start.month() != end.month() {
        format!("{} {}", start.day(), month(start))
    } else {
        start.day().to_string()
    };
    format!("{left} – {} {} {}", end.day(), month(end), end.year())
}

pub fn heading(cursor: &Cursor, week_start: WeekStart) -> String {
    match cursor.mode {
        Mode::Year => cursor.month.year().to_string(),
        Mode::Day => long_day(cursor.selected),
        Mode::Week => {
            let week = week_days(cursor.selected, week_start);
            week_range(week[0], week[6])
        }
        Mode::Month => month_title(cursor.month),
    }
}

fn task_chips(marks: Option<&Vec<TaskMark>>) -> Vec<TaskChip> {
    marks
        .map(|marks| {
            marks
                .iter()
                .map(|mark| TaskChip {
                    id: mark.id.clone(),
                    title: mark.title.clone(),
                    time: mark.time.clone().unwrap_or_default(),
                    overdue: mark.overdue,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn chip(placed: &Placed, key: &str, first_column: bool, colour: String) -> Chip {
    let starts = placed.span.start_day == key;
    let show_title = !placed.bar || starts || first_column;
    Chip {
        id: placed.id().to_string(),
        source_id: placed.occurrence.source_id.clone(),
        title: if show_title {
            placed.occurrence.event.title.clone()
        } else {
            String::new()
        },
        time: if placed.bar {
            String::new()
        } else {
            placed.span.time.clone().unwrap_or_default()
        },
        color: colour,
        bar: placed.bar,
        starts,
        ends: placed.span.end_day == key,
    }
}

fn row_chips(
    slots: &[Option<usize>],
    rows: usize,
    placed: &[Placed],
    key: &str,
    first_column: bool,
    colours: &HashMap<&str, &CoreCalendar>,
) -> Vec<Chip> {
    (0..rows)
        .map(|row| match slots.get(row).copied().flatten() {
            Some(index) => {
                let item = &placed[index];
                chip(
                    item,
                    key,
                    first_column,
                    colour_of(colours, &item.occurrence.event),
                )
            }
            None => Chip::default(),
        })
        .collect()
}

fn month_cells(
    cursor: &Cursor,
    context: &Context,
    placed: &[Placed],
    colours: &HashMap<&str, &CoreCalendar>,
) -> Vec<MonthCell> {
    let days = month_days(cursor.month, context.week_start);
    let slots = day_slots(&days, placed);
    let (today, selected) = (day_key(context.today), day_key(cursor.selected));
    days.iter()
        .zip(slots)
        .map(|(day, slots)| {
            let key = day_key(*day);
            let overflow = slots.iter().skip(MAX_MONTH_EVENTS).any(Option::is_some);
            let shown = if overflow {
                MAX_MONTH_EVENTS - 1
            } else {
                MAX_MONTH_EVENTS
            };
            let more = slots
                .iter()
                .skip(shown)
                .filter(|slot| slot.is_some())
                .count();
            let first_column = weekday_index(*day, context.week_start) == 0;
            let mut rows = row_chips(
                &slots,
                slots.len().min(shown),
                placed,
                &key,
                first_column,
                colours,
            );
            // A blank row past the last event shown is padding nobody needs.
            while rows.last().is_some_and(|row| row.id.is_empty()) {
                rows.pop();
            }
            let all_tasks = task_chips(context.task_marks.and_then(|marks| marks.get(&key)));
            let more_tasks = all_tasks.len().saturating_sub(MAX_MONTH_TASK_MARKS);
            let weekday = day.weekday().to_sunday_zero_offset();
            MonthCell {
                day: i32::from(day.day()),
                in_month: day.first_of_month() == cursor.month,
                weekend: weekday == 0 || weekday == 6,
                today: key == today,
                selected: key == selected,
                rows,
                more,
                tasks: all_tasks.into_iter().take(MAX_MONTH_TASK_MARKS).collect(),
                more_tasks,
                key,
            }
        })
        .collect()
}

fn day_columns(
    days: &[Date],
    cursor: &Cursor,
    context: &Context,
    placed: &[Placed],
    colours: &HashMap<&str, &CoreCalendar>,
) -> (Vec<DayColumn>, usize, i32) {
    let bars: Vec<Placed> = placed.iter().filter(|item| item.bar).cloned().collect();
    let slots = day_slots(days, &bars);
    let bar_rows = slots
        .iter()
        .map(|slots| slots.iter().filter(|slot| slot.is_some()).count())
        .max()
        .unwrap_or(0);
    let mut task_rows = 0;
    let mut earliest: Option<i32> = None;
    let (today, selected) = (day_key(context.today), day_key(cursor.selected));
    let columns = days
        .iter()
        .zip(&slots)
        .enumerate()
        .map(|(index, (day, slots))| {
            let key = day_key(*day);
            let tasks = task_chips(context.task_marks.and_then(|marks| marks.get(&key)));
            task_rows = task_rows.max(tasks.len());
            let blocks = timed_events_for_day(placed, &key, context.timezone)
                .into_iter()
                .map(|block| {
                    earliest =
                        Some(earliest.map_or(block.start_minutes, |e| e.min(block.start_minutes)));
                    let item = &placed[block.index];
                    Block {
                        id: item.id().to_string(),
                        source_id: item.occurrence.source_id.clone(),
                        title: item.occurrence.event.title.clone(),
                        time: item.span.time.clone().unwrap_or_default(),
                        color: colour_of(colours, &item.occurrence.event),
                        compact: block.compact(),
                        start_minutes: block.start_minutes,
                        end_minutes: block.end_minutes,
                        lane: block.lane as i32,
                        lanes: block.lanes as i32,
                    }
                })
                .collect();
            DayColumn {
                weekday: WEEKDAYS_LONG[day.weekday().to_sunday_zero_offset() as usize][..3]
                    .to_string(),
                day: i32::from(day.day()),
                today: key == today,
                selected: key == selected,
                all_day: row_chips(slots, bar_rows, &bars, &key, index == 0, colours),
                tasks,
                blocks,
                key,
            }
        })
        .collect();
    let scroll = earliest.map_or(8 * 60, |minutes| (minutes - 60).max(0));
    (columns, bar_rows + task_rows, scroll)
}

fn year_months(cursor: &Cursor, context: &Context, placed: &[Placed]) -> Vec<MiniMonth> {
    let mut marked: HashSet<String> = HashSet::new();
    for item in placed {
        let (Some(mut day), Some(end)) = (
            parse_day(&item.span.start_day),
            parse_day(&item.span.end_day),
        ) else {
            continue;
        };
        for _ in 0..366 {
            if day > end {
                break;
            }
            marked.insert(day_key(day));
            day = shift_days(day, 1);
        }
    }
    let (today, selected) = (day_key(context.today), day_key(cursor.selected));
    (1..=12)
        .filter_map(|month| Date::new(cursor.month.year(), month, 1).ok())
        .map(|month| MiniMonth {
            title: MONTHS[month.month() as usize - 1].to_string(),
            current: month == context.today.first_of_month(),
            cells: month_days(month, context.week_start)
                .into_iter()
                .map(|day| {
                    if day.first_of_month() != month {
                        return MiniCell::default();
                    }
                    let key = day_key(day);
                    MiniCell {
                        day: i32::from(day.day()),
                        today: key == today,
                        selected: key == selected,
                        marked: marked.contains(&key),
                        key,
                    }
                })
                .collect(),
        })
        .collect()
}

fn sidebar(
    calendars: &[&CoreCalendar],
    events: &[&CoreCalendarEvent],
    shown_archived: &HashSet<String>,
) -> (Vec<CalendarRow>, Vec<CalendarRow>, Vec<CalendarRow>) {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for event in events {
        if let Some(id) = event.calendar_id.as_deref() {
            *counts.entry(id).or_default() += 1;
        }
    }
    let default_id = default_calendar_id();
    let row = |calendar: &CoreCalendar| CalendarRow {
        id: calendar.id.clone(),
        name: calendar.name.clone(),
        color: calendar.color.clone(),
        shown: is_shown(calendar, shown_archived),
        count: counts.get(calendar.id.as_str()).copied().unwrap_or(0),
        favorite: calendar.favorite,
        archived: calendar.archived,
        is_default: calendar.id == default_id,
    };
    let sorted = sort_calendars(calendars);
    let favourites = sorted
        .iter()
        .filter(|c| !c.archived && c.favorite)
        .map(|c| row(c))
        .collect();
    let active = sorted
        .iter()
        .filter(|c| !c.archived && !c.favorite)
        .map(|c| row(c))
        .collect();
    let archived = sorted
        .iter()
        .filter(|c| c.archived)
        .map(|c| row(c))
        .collect();
    (favourites, active, archived)
}

/// The whole screen for `cursor`. `events` and `calendars` are the vault's,
/// with the trashed ones already left out.
pub fn build(
    events: &[&CoreCalendarEvent],
    calendars: &[&CoreCalendar],
    cursor: &Cursor,
    context: &Context,
) -> Snapshot {
    let colours: HashMap<&str, &CoreCalendar> = calendars
        .iter()
        .map(|calendar| (calendar.id.as_str(), *calendar))
        .collect();
    let drawn = shown_events(events, calendars, context.shown_archived);
    let (from, to) = cursor.range(context.week_start);
    let placed = occurrences_in(drawn.iter().copied(), from, to, context.timezone);

    let mut snapshot = Snapshot {
        heading: heading(cursor, context.week_start),
        weekday_labels: weekday_labels(context.week_start)
            .into_iter()
            .map(str::to_string)
            .collect(),
        now_minutes: context.now_minutes,
        scroll_minutes: 8 * 60,
        ..Snapshot::default()
    };
    match cursor.mode {
        Mode::Month => snapshot.month = month_cells(cursor, context, &placed, &colours),
        Mode::Week | Mode::Day => {
            let days = if cursor.mode == Mode::Week {
                week_days(cursor.selected, context.week_start)
            } else {
                vec![cursor.selected]
            };
            let (columns, rows, scroll) = day_columns(&days, cursor, context, &placed, &colours);
            snapshot.columns = columns;
            snapshot.all_day_rows = rows;
            snapshot.scroll_minutes = scroll;
        }
        Mode::Year => snapshot.year = year_months(cursor, context, &placed),
    }
    let (favourites, active, archived) = sidebar(calendars, events, context.shown_archived);
    snapshot.all_shown = favourites.iter().chain(&active).all(|row| row.shown);
    snapshot.favourites = favourites;
    snapshot.calendars = active;
    snapshot.archived = archived;
    snapshot
}

/// One line of the hover card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DayEntry {
    pub id: String,
    pub source_id: String,
    pub title: String,
    /// `HH:MM`, or "All day".
    pub time: String,
    pub color: String,
}

/// Everything on `day`: all-day and multi-day first, then by start, then title.
pub fn day_entries(
    events: &[&CoreCalendarEvent],
    calendars: &[&CoreCalendar],
    day: Date,
    context: &Context,
) -> Vec<DayEntry> {
    let colours: HashMap<&str, &CoreCalendar> = calendars
        .iter()
        .map(|calendar| (calendar.id.as_str(), *calendar))
        .collect();
    let drawn = shown_events(events, calendars, context.shown_archived);
    let key = day_key(day);
    let mut placed: Vec<Placed> = occurrences_in(drawn.iter().copied(), day, day, context.timezone)
        .into_iter()
        .filter(|item| item.covers(&key))
        .collect();
    placed.sort_by(|a, b| {
        a.span
            .time
            .is_some()
            .cmp(&b.span.time.is_some())
            .then_with(|| a.occurrence.event.start.cmp(&b.occurrence.event.start))
            .then_with(|| a.occurrence.event.title.cmp(&b.occurrence.event.title))
    });
    placed
        .iter()
        .map(|item| DayEntry {
            id: item.id().to_string(),
            source_id: item.occurrence.source_id.clone(),
            title: item.occurrence.event.title.clone(),
            time: item
                .span
                .time
                .clone()
                .unwrap_or_else(|| "All day".to_string()),
            color: colour_of(&colours, &item.occurrence.event),
        })
        .collect()
}

// The event form.

/// The repeat menu, in menu order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Repeat {
    #[default]
    None,
    Daily,
    Weekdays,
    Weekly,
    MonthlyDate,
    MonthlyNth,
    Yearly,
    Custom,
}

impl Repeat {
    pub const ALL: [Repeat; 8] = [
        Repeat::None,
        Repeat::Daily,
        Repeat::Weekdays,
        Repeat::Weekly,
        Repeat::MonthlyDate,
        Repeat::MonthlyNth,
        Repeat::Yearly,
        Repeat::Custom,
    ];

    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|r| *r == self).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }
}

/// The menu labels, worded for the start day so "monthly" says which day.
pub fn repeat_labels(start_day: Option<Date>) -> Vec<String> {
    let (weekday, date, ordinal) = match start_day {
        Some(day) => (
            WEEKDAYS_LONG[day.weekday().to_sunday_zero_offset() as usize].to_string(),
            day.day().to_string(),
            ORDINALS[((i32::from(day.day()) + 6) / 7 - 1) as usize].to_string(),
        ),
        None => ("the same day".into(), "the same date".into(), "same".into()),
    };
    vec![
        "Does not repeat".into(),
        "Every day".into(),
        "Every weekday (Monday to Friday)".into(),
        format!("Every week on {weekday}"),
        format!("Every month on day {date}"),
        format!("Every month on the {ordinal} {weekday}"),
        "Every year".into(),
        "Custom...".into(),
    ]
}

const ORDINALS: [&str; 5] = ["first", "second", "third", "fourth", "fifth"];

pub const FREQUENCIES: [CoreRecurrenceFrequency; 4] = [
    CoreRecurrenceFrequency::Daily,
    CoreRecurrenceFrequency::Weekly,
    CoreRecurrenceFrequency::Monthly,
    CoreRecurrenceFrequency::Yearly,
];
pub const FREQUENCY_LABELS: [&str; 4] = ["day(s)", "week(s)", "month(s)", "year(s)"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RepeatEnd {
    #[default]
    Never,
    Count,
    Date,
}

impl RepeatEnd {
    pub const ALL: [RepeatEnd; 3] = [RepeatEnd::Never, RepeatEnd::Count, RepeatEnd::Date];
    pub const LABELS: [&'static str; 3] = ["Forever", "After a number of occurrences", "On a date"];

    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|r| *r == self).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }
}

/// The event dialog's fields. `start` and `end` are local: `YYYY-MM-DDTHH:MM`,
/// or `YYYY-MM-DD` when all day.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Form {
    pub title: String,
    pub all_day: bool,
    pub start: String,
    pub end: String,
    pub repeat: Repeat,
    pub custom_frequency: CoreRecurrenceFrequency,
    pub custom_interval: u32,
    pub repeat_end: RepeatEnd,
    pub repeat_count: u32,
    pub repeat_until: String,
    pub calendar_id: String,
    pub location: String,
    pub notes: String,
    pub participants: Vec<String>,
    pub alerts: Vec<CoreEventAlert>,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            title: String::new(),
            all_day: false,
            start: String::new(),
            end: String::new(),
            repeat: Repeat::None,
            custom_frequency: CoreRecurrenceFrequency::Weekly,
            custom_interval: 1,
            repeat_end: RepeatEnd::Never,
            repeat_count: DEFAULT_REPEAT_COUNT,
            repeat_until: String::new(),
            calendar_id: String::new(),
            location: String::new(),
            notes: String::new(),
            participants: Vec::new(),
            alerts: Vec::new(),
        }
    }
}

/// An open event dialog: the stored event it edits (none for a new one), the
/// day it opened on and whether the repeat controls were touched, which decide
/// whether the stored rule is written back as it was.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Editing {
    pub source: Option<CoreCalendarEvent>,
    pub opened_day: String,
    pub repeat_touched: bool,
    pub form: Form,
}

/// A new event on `day`: at `hour` when a timeline slot was clicked, else 09:00,
/// lasting an hour (23:00 ends at 23:59 rather than rolling past midnight).
pub fn new_event(day: Date, hour: Option<i32>, calendar_id: &str) -> Editing {
    let key = day_key(day);
    let hour = hour.unwrap_or(9).clamp(0, 23);
    let end = if hour == 23 {
        "23:59".to_string()
    } else {
        format!("{:02}:00", hour + 1)
    };
    Editing {
        source: None,
        opened_day: key.clone(),
        repeat_touched: false,
        form: Form {
            start: format!("{key}T{hour:02}:00"),
            end: format!("{key}T{end}"),
            calendar_id: calendar_id.to_string(),
            ..Form::default()
        },
    }
}

fn repeat_of(rule: &CoreRecurrence) -> Repeat {
    let interval = rule.interval.unwrap_or(1);
    match rule.frequency {
        CoreRecurrenceFrequency::Daily if interval == 1 => Repeat::Daily,
        CoreRecurrenceFrequency::Weekly if rule.weekdays == [1, 2, 3, 4, 5] => Repeat::Weekdays,
        CoreRecurrenceFrequency::Weekly if interval == 1 => Repeat::Weekly,
        CoreRecurrenceFrequency::Monthly if rule.nth_weekday.is_some() => Repeat::MonthlyNth,
        CoreRecurrenceFrequency::Monthly => Repeat::MonthlyDate,
        CoreRecurrenceFrequency::Yearly if interval == 1 => Repeat::Yearly,
        _ => Repeat::Custom,
    }
}

/// The dialog for a stored event. Times open in the event's own zone.
pub fn open_event(event: &CoreCalendarEvent, timezone: &str, fallback_calendar: &str) -> Editing {
    let zone = event.timezone.as_deref().unwrap_or(timezone);
    let all_day = !event.start.contains('T');
    let local = |value: &str| {
        if value.contains('T') {
            utc_to_local_input(value, zone).unwrap_or_default()
        } else {
            value.to_string()
        }
    };
    let start = local(&event.start);
    let mut form = Form {
        title: event.title.clone(),
        all_day,
        end: event.end.as_deref().map(local).unwrap_or_default(),
        calendar_id: event
            .calendar_id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| fallback_calendar.to_string()),
        location: event.location.clone().unwrap_or_default(),
        notes: event.notes.clone().unwrap_or_default(),
        participants: event.participants.clone(),
        alerts: event.alerts.clone(),
        start: start.clone(),
        ..Form::default()
    };
    if let Some(rule) = &event.recurrence {
        form.repeat = repeat_of(rule);
        if form.repeat == Repeat::Custom {
            form.custom_frequency = rule.frequency;
            form.custom_interval = rule.interval.unwrap_or(1);
        }
        if let Some(count) = rule.count {
            form.repeat_end = RepeatEnd::Count;
            form.repeat_count = count;
        } else if let Some(until) = &rule.until {
            form.repeat_end = RepeatEnd::Date;
            form.repeat_until = until.get(..10).unwrap_or(until).to_string();
        }
    }
    Editing {
        source: Some(event.clone()),
        opened_day: start.get(..10).unwrap_or(&start).to_string(),
        repeat_touched: false,
        form,
    }
}

/// Switches all day on or off, retiming the reminders as core does and
/// dropping any that land on the same minute.
pub fn set_all_day(form: &mut Form, all_day: bool) {
    if form.all_day == all_day {
        return;
    }
    let mut kept: Vec<CoreEventAlert> = Vec::new();
    for alert in &form.alerts {
        let minutes = alert_retimed(alert.minutes_before, all_day);
        if !kept.iter().any(|k| k.minutes_before == minutes) {
            kept.push(CoreEventAlert {
                minutes_before: minutes,
                extra: alert.extra.clone(),
            });
        }
    }
    kept.sort_by_key(|a| std::cmp::Reverse(a.minutes_before));
    form.alerts = kept;
    form.all_day = all_day;
}

/// Adds a reminder, keeping the list furthest-first and within core's cap.
pub fn add_alert(form: &mut Form, minutes_before: i32) {
    if form.alerts.len() >= MAX_EVENT_ALERTS
        || form
            .alerts
            .iter()
            .any(|a| a.minutes_before == minutes_before)
    {
        return;
    }
    form.alerts.push(CoreEventAlert {
        minutes_before,
        extra: None,
    });
    form.alerts
        .sort_by_key(|a| std::cmp::Reverse(a.minutes_before));
}

fn pattern(form: &Form, day: Date) -> Option<CoreRecurrence> {
    let weekday = day.weekday().to_sunday_zero_offset() as u32;
    let rule = |frequency| CoreRecurrence {
        frequency,
        interval: None,
        until: None,
        count: None,
        weekdays: Vec::new(),
        day_of_month: None,
        nth_weekday: None,
        extra: None,
    };
    use CoreRecurrenceFrequency as F;
    Some(match form.repeat {
        Repeat::None => return None,
        Repeat::Daily => rule(F::Daily),
        Repeat::Weekdays => CoreRecurrence {
            weekdays: vec![1, 2, 3, 4, 5],
            ..rule(F::Weekly)
        },
        Repeat::Weekly => CoreRecurrence {
            weekdays: vec![weekday],
            ..rule(F::Weekly)
        },
        Repeat::MonthlyDate => CoreRecurrence {
            day_of_month: Some(u32::from(day.day().unsigned_abs())),
            ..rule(F::Monthly)
        },
        Repeat::MonthlyNth => CoreRecurrence {
            nth_weekday: Some(CoreNthWeekday {
                ordinal: u32::from(day.day().unsigned_abs()).div_ceil(7),
                weekday,
                extra: None,
            }),
            ..rule(F::Monthly)
        },
        Repeat::Yearly => rule(F::Yearly),
        Repeat::Custom => CoreRecurrence {
            interval: Some(form.custom_interval.max(1)),
            weekdays: if form.custom_frequency == F::Weekly {
                vec![weekday]
            } else {
                Vec::new()
            },
            ..rule(form.custom_frequency)
        },
    })
}

/// The draft Save writes, or the sentence to show instead. Times are read in
/// `timezone`, the zone the event is then stored with.
pub fn apply_form(editing: &Editing, timezone: &str) -> Result<CoreCalendarEventDraft, String> {
    let form = &editing.form;
    let title = form.title.trim();
    if title.is_empty() {
        return Err("Give the event a title.".into());
    }
    if form.calendar_id.trim().is_empty() {
        return Err("Choose a calendar for the event.".into());
    }
    let day_text = form.start.get(..10).unwrap_or("");
    let day = parse_day(day_text).ok_or("Enter the start as 2026-11-05 or 2026-11-05T09:30.")?;
    let day_text = day_key(day);

    let kept = if !editing.repeat_touched && day_text == editing.opened_day {
        editing
            .source
            .as_ref()
            .and_then(|event| event.recurrence.clone())
    } else {
        None
    };
    let pattern = pattern(form, day);
    if kept.is_none() && pattern.is_some() && form.repeat_end == RepeatEnd::Date {
        let until = form.repeat_until.trim();
        if until.is_empty() {
            return Err("Choose the last date the event should repeat on.".into());
        }
        if parse_day(until).is_none() {
            return Err("Enter the last date as 2026-11-05.".into());
        }
        if until < day_text.as_str() {
            return Err("The repeat end date cannot be before the event start date.".into());
        }
    }
    let recurrence = kept.or_else(|| {
        pattern.map(|rule| match form.repeat_end {
            RepeatEnd::Never => rule,
            RepeatEnd::Count => CoreRecurrence {
                count: Some(form.repeat_count.max(1)),
                ..rule
            },
            RepeatEnd::Date => CoreRecurrence {
                until: Some(form.repeat_until.trim().to_string()),
                ..rule
            },
        })
    });

    let (start, end) = if form.all_day {
        let end = form
            .end
            .get(..10)
            .and_then(parse_day)
            .map(day_key)
            .unwrap_or_else(|| day_text.clone());
        (day_text.clone(), Some(end.max(day_text.clone())))
    } else {
        let start = local_input_to_utc(form.start.trim(), timezone)
            .ok_or("Enter the start as 2026-11-05T09:30.")?;
        let end = match form.end.trim() {
            "" => None,
            text => Some(
                local_input_to_utc(text, timezone).ok_or("Enter the end as 2026-11-05T10:30.")?,
            ),
        };
        (start, end)
    };

    let mut draft = match &editing.source {
        Some(event) => event_draft(event.clone()),
        None => CoreCalendarEventDraft::default(),
    };
    let blank = |text: &str| Some(text.trim().to_string()).filter(|t| !t.is_empty());
    draft.title = title.to_string();
    draft.start = start;
    draft.end = end;
    draft.notes = blank(&form.notes);
    draft.location = blank(&form.location);
    draft.participants = form
        .participants
        .iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    draft.timezone = Some(timezone.to_string());
    draft.calendar_id = Some(form.calendar_id.clone());
    if recurrence.is_some() {
        draft.unreadable_recurrence = None;
    }
    draft.recurrence = recurrence;
    draft.alerts = form.alerts.clone();
    Ok(draft)
}

// Calendar writes.

/// A calendar as its draft, to change and write back with every other field kept.
pub fn calendar_draft(calendar: &CoreCalendar) -> CoreCalendarDraft {
    CoreCalendarDraft {
        name: calendar.name.clone(),
        color: calendar.color.clone(),
        favorite: calendar.favorite,
        archived: calendar.archived,
        hide_from_all: calendar.hide_from_all,
        raw: Some(calendar.raw.clone()),
    }
}

/// What a sidebar calendar's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarAction {
    Edit,
    ToggleShown,
    ToggleFavourite,
    Archive,
    Unarchive,
    PurgeEvents,
    Delete,
}

impl crate::app::menu::MenuAction for CalendarAction {
    fn tone(self) -> Tone {
        match self {
            Self::PurgeEvents | Self::Delete => Tone::Danger,
            Self::Archive => Tone::Caution,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::Edit | Self::ToggleShown | Self::ToggleFavourite => Section::Change,
            Self::Archive | Self::Unarchive | Self::PurgeEvents | Self::Delete => Section::Remove,
        }
    }
}

/// The default calendar cannot be deleted, an archived one is not listed as a
/// favourite, and one with no events has none to trash.
pub fn calendar_actions(
    calendar: &CoreCalendar,
    shown: bool,
    events: usize,
) -> Vec<(CalendarAction, &'static str)> {
    use CalendarAction as Action;
    let mut actions = vec![
        (Action::Edit, "Edit calendar"),
        (
            Action::ToggleShown,
            if shown {
                "Hide calendar"
            } else {
                "Show calendar"
            },
        ),
    ];
    if calendar.archived {
        actions.push((Action::Unarchive, "Unarchive calendar"));
    } else {
        actions.push((
            Action::ToggleFavourite,
            if calendar.favorite {
                "Remove from favourites"
            } else {
                "Add to favourites"
            },
        ));
        actions.push((Action::Archive, "Archive calendar"));
    }
    if events > 0 {
        actions.push((Action::PurgeEvents, "Move all events to trash"));
    }
    if calendar.id != default_calendar_id() {
        actions.push((Action::Delete, "Delete calendar"));
    }
    actions
}

/// Why a calendar may not be archived: it would leave none in use.
pub fn archive_refusal(calendars: &[&CoreCalendar], id: &str) -> Option<String> {
    let active: Vec<&&CoreCalendar> = calendars.iter().filter(|c| !c.archived).collect();
    let target = active.iter().find(|c| c.id == id)?;
    (active.len() == 1).then(|| {
        format!(
            "\u{201c}{}\u{201d} is your only calendar in use. Create another before archiving it.",
            target.name
        )
    })
}

/// The calendar a new event lands in: the first in play.
pub fn first_active(calendars: &[&CoreCalendar]) -> Option<String> {
    sort_calendars(calendars)
        .into_iter()
        .find(|c| !c.archived)
        .map(|c| c.id.clone())
}

/// The calendars the event dialog offers: those in play, plus the event's own
/// when it has been archived.
pub fn calendar_choices<'a>(
    calendars: &[&'a CoreCalendar],
    current: &str,
) -> Vec<&'a CoreCalendar> {
    sort_calendars(calendars)
        .into_iter()
        .filter(|c| !c.archived || c.id == current)
        .collect()
}

pub fn default_calendar_draft() -> CoreCalendarDraft {
    CoreCalendarDraft {
        name: DEFAULT_CALENDAR_NAME.into(),
        color: DEFAULT_CALENDAR_COLOR.into(),
        ..CoreCalendarDraft::default()
    }
}

/// The deleted events and calendars among `roots`.
pub fn trash_rows(
    roots: &[TrashRoot],
    events: &[&CoreCalendarEvent],
    calendars: &[&CoreCalendar],
) -> Vec<TrashRowData> {
    trash_list::rows(roots, |root| match root.kind {
        CorePayloadKind::CalendarEvent => events
            .iter()
            .find(|event| event.id == root.id)
            .map(|event| event.title.clone()),
        CorePayloadKind::Calendar => calendars
            .iter()
            .find(|calendar| calendar.id == root.id)
            .map(|calendar| format!("{}  (calendar)", calendar.name)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use sealbook_core::{calendar_parse, event_parse};

    fn event(id: &str, json: serde_json::Value) -> CoreCalendarEvent {
        let mut body = json;
        body["version"] = "1.0.0".into();
        event_parse(id, &body.to_string())
    }

    fn calendar(id: &str, json: serde_json::Value) -> CoreCalendar {
        let mut body = json;
        body["version"] = "1.0.0".into();
        calendar_parse(id, &body.to_string())
    }

    #[test]
    fn a_calendar_menu_offers_only_what_applies() {
        let kinds = |entry: &CoreCalendar, events| -> Vec<CalendarAction> {
            calendar_actions(entry, true, events)
                .into_iter()
                .map(|(action, _)| action)
                .collect()
        };
        use CalendarAction as Action;
        let default = calendar(
            &default_calendar_id(),
            serde_json::json!({ "name": "Main" }),
        );
        assert_eq!(
            kinds(&default, 0),
            [
                Action::Edit,
                Action::ToggleShown,
                Action::ToggleFavourite,
                Action::Archive
            ]
        );
        let old = calendar(
            "old",
            serde_json::json!({ "name": "Old", "archived": true }),
        );
        assert!(old.archived);
        assert_eq!(
            kinds(&old, 2),
            [
                Action::Edit,
                Action::ToggleShown,
                Action::Unarchive,
                Action::PurgeEvents,
                Action::Delete
            ]
        );
    }

    #[test]
    fn the_trash_lists_only_events_and_calendars() {
        let root = |id: &str, kind| TrashRoot {
            id: id.into(),
            kind,
            trashed_at: "2026-11-24T10:00:00Z".into(),
            days_left: None,
            contained: 0,
        };
        let roots = [
            root("c", CorePayloadKind::Calendar),
            root("e", CorePayloadKind::CalendarEvent),
            root("e", CorePayloadKind::Task),
        ];
        let lunch = event("e", serde_json::json!({ "title": "Lunch" }));
        let work = calendar("c", serde_json::json!({ "name": "Work" }));
        let rows = trash_rows(&roots, &[&lunch], &[&work]);
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["Work  (calendar)", "Lunch"]);
    }

    /// Core files an event with no calendar under the default one.
    fn default_calendar() -> CoreCalendar {
        calendar(
            &default_calendar_id(),
            serde_json::json!({"name": "Default Calendar"}),
        )
    }

    fn context<'a>(shown: &'a HashSet<String>) -> Context<'a> {
        Context {
            week_start: 0,
            timezone: "UTC",
            today: date(2026, 11, 5),
            now_minutes: 600,
            shown_archived: shown,
            task_marks: None,
        }
    }

    #[test]
    fn hidden_and_archived_calendars_leave_the_grid() {
        let work = calendar(
            "work",
            serde_json::json!({"name": "Work", "color": "#9ece6a"}),
        );
        let hidden = calendar(
            "hid",
            serde_json::json!({"name": "Hidden", "hideFromAll": true}),
        );
        let old = calendar("old", serde_json::json!({"name": "Old", "archived": true}));
        let events = [
            event(
                "a",
                serde_json::json!({"title": "A", "start": "2026-11-05", "calendarId": "work"}),
            ),
            event(
                "b",
                serde_json::json!({"title": "B", "start": "2026-11-05", "calendarId": "hid"}),
            ),
            event(
                "c",
                serde_json::json!({"title": "C", "start": "2026-11-05", "calendarId": "old"}),
            ),
            event(
                "d",
                serde_json::json!({"title": "D", "start": "2026-11-05", "calendarId": "gone"}),
            ),
        ];
        let events: Vec<&CoreCalendarEvent> = events.iter().collect();
        let calendars = [&work, &hidden, &old];
        let mut shown = HashSet::new();
        let titles = |shown: &HashSet<String>| -> Vec<String> {
            shown_events(&events, &calendars, shown)
                .iter()
                .map(|e| e.title.clone())
                .collect()
        };
        assert_eq!(titles(&shown), ["A"]);
        shown.insert("old".to_string());
        assert_eq!(titles(&shown), ["A", "C"]);
    }

    #[test]
    fn a_month_cell_folds_the_fifth_event_into_more() {
        let events: Vec<CoreCalendarEvent> = (0..5)
            .map(|i| {
                event(
                    &format!("e{i}"),
                    serde_json::json!({"title": format!("E{i}"), "start": format!("2026-11-05T0{i}:00:00Z"), "timezone": "UTC"}),
                )
            })
            .collect();
        let refs: Vec<&CoreCalendarEvent> = events.iter().collect();
        let shown = HashSet::new();
        let snapshot = build(
            &refs,
            &[&default_calendar()],
            &Cursor::at(date(2026, 11, 5)),
            &context(&shown),
        );
        let cell = snapshot
            .month
            .iter()
            .find(|c| c.key == "2026-11-05")
            .unwrap();
        assert_eq!(cell.rows.len(), 3);
        assert_eq!(cell.more, 2);
        assert!(cell.today && cell.selected && cell.in_month);
        assert_eq!(cell.rows[0].time, "00:00");
    }

    #[test]
    fn four_events_fit_without_folding() {
        let events: Vec<CoreCalendarEvent> = (0..4)
            .map(|i| {
                event(
                    &format!("e{i}"),
                    serde_json::json!({"title": "x", "start": "2026-11-05"}),
                )
            })
            .collect();
        let refs: Vec<&CoreCalendarEvent> = events.iter().collect();
        let shown = HashSet::new();
        let snapshot = build(
            &refs,
            &[&default_calendar()],
            &Cursor::at(date(2026, 11, 5)),
            &context(&shown),
        );
        let cell = snapshot
            .month
            .iter()
            .find(|c| c.key == "2026-11-05")
            .unwrap();
        assert_eq!((cell.rows.len(), cell.more), (4, 0));
    }

    #[test]
    fn a_month_cell_shows_two_due_tasks_and_counts_the_rest() {
        let marks: BTreeMap<String, Vec<TaskMark>> = [(
            "2026-11-05".to_string(),
            (0..3)
                .map(|i| TaskMark {
                    id: format!("t{i}"),
                    title: format!("T{i}"),
                    time: None,
                    overdue: false,
                })
                .collect(),
        )]
        .into();
        let shown = HashSet::new();
        let context = Context {
            task_marks: Some(&marks),
            ..context(&shown)
        };
        let snapshot = build(&[], &[], &Cursor::at(date(2026, 11, 5)), &context);
        let cell = snapshot
            .month
            .iter()
            .find(|c| c.key == "2026-11-05")
            .unwrap();
        assert_eq!((cell.tasks.len(), cell.more_tasks), (2, 1));
    }

    #[test]
    fn a_bar_shows_its_title_on_its_first_day_and_each_week_row() {
        let trip = event(
            "trip",
            serde_json::json!({"title": "Trip", "start": "2026-11-06", "end": "2026-11-10"}),
        );
        let shown = HashSet::new();
        let snapshot = build(
            &[&trip],
            &[&default_calendar()],
            &Cursor::at(date(2026, 11, 5)),
            &context(&shown),
        );
        let title = |key: &str| {
            let cell = snapshot.month.iter().find(|c| c.key == key).unwrap();
            (
                cell.rows[0].title.clone(),
                cell.rows[0].starts,
                cell.rows[0].ends,
            )
        };
        assert_eq!(title("2026-11-06"), ("Trip".into(), true, false));
        assert_eq!(title("2026-11-07"), ("".into(), false, false));
        // 8 November opens a new week row on a Sunday start.
        assert_eq!(title("2026-11-08"), ("Trip".into(), false, false));
        assert_eq!(title("2026-11-10"), ("".into(), false, true));
    }

    #[test]
    fn the_week_view_has_an_all_day_strip_and_scrolls_to_the_first_event() {
        let events = [
            event(
                "trip",
                serde_json::json!({"title": "Trip", "start": "2026-11-03", "end": "2026-11-04"}),
            ),
            event(
                "call",
                serde_json::json!({"title": "Call", "start": "2026-11-05T10:30:00Z", "end": "2026-11-05T11:00:00Z", "timezone": "UTC"}),
            ),
        ];
        let refs: Vec<&CoreCalendarEvent> = events.iter().collect();
        let shown = HashSet::new();
        let mut cursor = Cursor::at(date(2026, 11, 5));
        cursor.mode = Mode::Week;
        let snapshot = build(&refs, &[&default_calendar()], &cursor, &context(&shown));
        assert_eq!(snapshot.columns.len(), 7);
        assert_eq!(snapshot.all_day_rows, 1);
        assert_eq!(snapshot.scroll_minutes, 9 * 60 + 30);
        let thursday = &snapshot.columns[4];
        assert_eq!(thursday.blocks[0].title, "Call");
        assert!(thursday.blocks[0].compact);
        assert!(thursday.all_day[0].id.is_empty());
        assert_eq!(snapshot.heading, "1 – 7 November 2026");
    }

    #[test]
    fn the_year_view_marks_every_day_of_a_span() {
        let trip = event(
            "trip",
            serde_json::json!({"title": "Trip", "start": "2026-03-30", "end": "2026-04-02"}),
        );
        let shown = HashSet::new();
        let mut cursor = Cursor::at(date(2026, 11, 5));
        cursor.mode = Mode::Year;
        let snapshot = build(&[&trip], &[&default_calendar()], &cursor, &context(&shown));
        let marked: Vec<&str> = snapshot
            .year
            .iter()
            .flat_map(|m| &m.cells)
            .filter(|c| c.marked)
            .map(|c| c.key.as_str())
            .collect();
        assert_eq!(
            marked,
            ["2026-03-30", "2026-03-31", "2026-04-01", "2026-04-02"]
        );
        assert!(snapshot.year[10].current);
    }

    #[test]
    fn the_sidebar_splits_favourites_and_archived_with_the_default_first() {
        let calendars = [
            calendar("b", serde_json::json!({"name": "Beta"})),
            calendar(&default_calendar_id(), serde_json::json!({"name": "Zed"})),
            calendar("f", serde_json::json!({"name": "Fav", "favorite": true})),
            calendar("x", serde_json::json!({"name": "Old", "archived": true})),
        ];
        let refs: Vec<&CoreCalendar> = calendars.iter().collect();
        let shown = HashSet::new();
        let snapshot = build(&[], &refs, &Cursor::at(date(2026, 11, 5)), &context(&shown));
        let names = |rows: &[CalendarRow]| rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&snapshot.favourites), ["Fav"]);
        assert_eq!(names(&snapshot.calendars), ["Zed", "Beta"]);
        assert_eq!(names(&snapshot.archived), ["Old"]);
        assert!(snapshot.calendars[0].is_default);
        assert!(!snapshot.archived[0].shown);
    }

    #[test]
    fn a_new_calendar_takes_the_first_unused_swatch() {
        let red = calendar("r", serde_json::json!({"name": "R", "color": "#F7768E"}));
        assert_eq!(next_calendar_color(&[&red]), "#ff9e64");
        assert_eq!(next_calendar_color(&[]), "#f7768e");
    }

    #[test]
    fn the_only_calendar_in_use_cannot_be_archived() {
        let one = calendar("one", serde_json::json!({"name": "One"}));
        let old = calendar("old", serde_json::json!({"name": "Old", "archived": true}));
        assert!(archive_refusal(&[&one, &old], "one").is_some());
        let two = calendar("two", serde_json::json!({"name": "Two"}));
        assert!(archive_refusal(&[&one, &two], "one").is_none());
    }

    #[test]
    fn the_hover_card_lists_all_day_first_then_by_time() {
        let events = [
            event(
                "late",
                serde_json::json!({"title": "Late", "start": "2026-11-05T15:00:00Z", "timezone": "UTC"}),
            ),
            event(
                "early",
                serde_json::json!({"title": "Early", "start": "2026-11-05T08:00:00Z", "timezone": "UTC"}),
            ),
            event(
                "all",
                serde_json::json!({"title": "All", "start": "2026-11-05"}),
            ),
        ];
        let refs: Vec<&CoreCalendarEvent> = events.iter().collect();
        let shown = HashSet::new();
        let entries = day_entries(
            &refs,
            &[&default_calendar()],
            date(2026, 11, 5),
            &context(&shown),
        );
        let lines: Vec<(&str, &str)> = entries
            .iter()
            .map(|e| (e.title.as_str(), e.time.as_str()))
            .collect();
        assert_eq!(
            lines,
            [("All", "All day"), ("Early", "08:00"), ("Late", "15:00")]
        );
    }

    #[test]
    fn steps_by_what_the_view_shows() {
        let mut cursor = Cursor::at(date(2026, 1, 31));
        cursor.step(1);
        assert_eq!(cursor.month, date(2026, 2, 1));
        cursor.mode = Mode::Week;
        cursor.step(-1);
        assert_eq!(cursor.selected, date(2026, 1, 24));
        cursor.mode = Mode::Year;
        cursor.step(1);
        assert_eq!(cursor.month, date(2027, 1, 1));
    }

    // The event form, after CalendarView.test.tsx and CalendarEventEditing.test.tsx.

    #[test]
    fn a_new_event_lasts_an_hour_and_the_last_hour_ends_at_23_59() {
        let editing = new_event(date(2026, 11, 5), Some(14), "cal");
        assert_eq!(editing.form.start, "2026-11-05T14:00");
        assert_eq!(editing.form.end, "2026-11-05T15:00");
        assert_eq!(
            new_event(date(2026, 11, 5), Some(23), "cal").form.end,
            "2026-11-05T23:59"
        );
    }

    #[test]
    fn an_untouched_repeat_rule_is_written_back_as_stored() {
        // Every other Tuesday and Thursday: the menu cannot show this rule.
        let stored = event(
            "e",
            serde_json::json!({
                "title": "Gym", "start": "2026-11-03T18:00:00Z", "timezone": "UTC", "calendarId": "cal",
                "recurrence": {"frequency": "weekly", "interval": 2, "weekdays": [2, 4]}
            }),
        );
        let mut editing = open_event(&stored, "UTC", "cal");
        assert_eq!(editing.form.repeat, Repeat::Custom);
        editing.form.title = "Gym session".into();
        let draft = apply_form(&editing, "UTC").unwrap();
        assert_eq!(draft.recurrence, stored.recurrence);
        assert_eq!(draft.title, "Gym session");

        editing.repeat_touched = true;
        let draft = apply_form(&editing, "UTC").unwrap();
        assert_eq!(draft.recurrence.unwrap().weekdays, vec![2]);
    }

    #[test]
    fn moving_the_start_day_rebuilds_the_rule() {
        let stored = event(
            "e",
            serde_json::json!({
                "title": "Pay", "start": "2026-11-05", "calendarId": "cal",
                "recurrence": {"frequency": "monthly", "dayOfMonth": 5}
            }),
        );
        let mut editing = open_event(&stored, "UTC", "cal");
        assert_eq!(editing.form.repeat, Repeat::MonthlyDate);
        editing.form.start = "2026-11-12".into();
        let draft = apply_form(&editing, "UTC").unwrap();
        assert_eq!(draft.recurrence.unwrap().day_of_month, Some(12));
    }

    #[test]
    fn each_repeat_choice_makes_its_rule() {
        let mut editing = new_event(date(2026, 11, 17), None, "cal");
        editing.form.title = "x".into();
        let rule = |editing: &Editing| apply_form(editing, "UTC").unwrap().recurrence;
        assert_eq!(rule(&editing), None);
        editing.form.repeat = Repeat::MonthlyNth;
        let nth = rule(&editing).unwrap().nth_weekday.unwrap();
        assert_eq!((nth.ordinal, nth.weekday), (3, 2));
        editing.form.repeat = Repeat::Weekdays;
        assert_eq!(rule(&editing).unwrap().weekdays, vec![1, 2, 3, 4, 5]);
        editing.form.repeat = Repeat::Custom;
        editing.form.custom_frequency = CoreRecurrenceFrequency::Daily;
        editing.form.custom_interval = 3;
        editing.form.repeat_end = RepeatEnd::Count;
        editing.form.repeat_count = 0;
        let custom = rule(&editing).unwrap();
        assert_eq!((custom.interval, custom.count), (Some(3), Some(1)));
    }

    #[test]
    fn a_repeat_until_date_must_be_given_and_not_before_the_start() {
        let mut editing = new_event(date(2026, 11, 17), None, "cal");
        editing.form.title = "x".into();
        editing.form.repeat = Repeat::Daily;
        editing.form.repeat_end = RepeatEnd::Date;
        assert_eq!(
            apply_form(&editing, "UTC").unwrap_err(),
            "Choose the last date the event should repeat on."
        );
        editing.form.repeat_until = "2026-11-01".into();
        assert_eq!(
            apply_form(&editing, "UTC").unwrap_err(),
            "The repeat end date cannot be before the event start date."
        );
        editing.form.repeat_until = "2026-12-01".into();
        assert_eq!(
            apply_form(&editing, "UTC")
                .unwrap()
                .recurrence
                .unwrap()
                .until
                .as_deref(),
            Some("2026-12-01")
        );
    }

    #[test]
    fn a_blank_title_is_refused() {
        let editing = new_event(date(2026, 11, 17), None, "cal");
        assert_eq!(
            apply_form(&editing, "UTC").unwrap_err(),
            "Give the event a title."
        );
    }

    #[test]
    fn saving_keeps_keys_this_build_does_not_own() {
        let stored = event(
            "e",
            serde_json::json!({
                "title": "Talk", "start": "2026-11-05T09:00:00Z", "timezone": "UTC",
                "calendarId": "cal", "futureKey": {"a": 1}
            }),
        );
        let editing = open_event(&stored, "UTC", "cal");
        let draft = apply_form(&editing, "UTC").unwrap();
        let written = sealbook_core::event_write(&draft, "2026-11-05T10:00:00Z").unwrap();
        assert!(written.contains("futureKey"));
    }

    #[test]
    fn times_are_read_in_the_zone_and_all_day_ends_are_inclusive() {
        let mut editing = new_event(date(2026, 7, 1), Some(9), "cal");
        editing.form.title = "x".into();
        let draft = apply_form(&editing, "Europe/London").unwrap();
        assert_eq!(draft.start, "2026-07-01T08:00:00.000Z");
        assert_eq!(draft.timezone.as_deref(), Some("Europe/London"));

        set_all_day(&mut editing.form, true);
        editing.form.end = String::new();
        let draft = apply_form(&editing, "Europe/London").unwrap();
        assert_eq!(
            (draft.start.as_str(), draft.end.as_deref()),
            ("2026-07-01", Some("2026-07-01"))
        );
    }

    #[test]
    fn switching_to_all_day_retimes_reminders_without_duplicates() {
        let mut form = Form::default();
        add_alert(&mut form, 10);
        add_alert(&mut form, 30);
        add_alert(&mut form, 30);
        assert_eq!(form.alerts.len(), 2);
        assert_eq!(form.alerts[0].minutes_before, 30);
        set_all_day(&mut form, true);
        let minutes: Vec<i32> = form.alerts.iter().map(|a| a.minutes_before).collect();
        let expected: Vec<i32> = {
            let mut m = vec![alert_retimed(30, true), alert_retimed(10, true)];
            m.dedup();
            m
        };
        assert_eq!(minutes, expected);
    }

    #[test]
    fn opening_a_stored_event_reads_its_repeat_end() {
        let stored = event(
            "e",
            serde_json::json!({
                "title": "x", "start": "2026-11-05", "calendarId": "cal",
                "recurrence": {"frequency": "daily", "count": 4}
            }),
        );
        let editing = open_event(&stored, "UTC", "cal");
        assert_eq!(
            (
                editing.form.repeat,
                editing.form.repeat_end,
                editing.form.repeat_count
            ),
            (Repeat::Daily, RepeatEnd::Count, 4)
        );
        assert!(editing.form.all_day);
    }
}
