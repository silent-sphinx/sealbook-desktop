//! What the Overview shows: what is coming up and what changed lately, across
//! every feature the account has switched on. A port of sealbook-web
//! `src/lib/overview.ts` and the grouping in `OverviewView.tsx`.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, Zoned};
use sealbook_core::{
    resolve_collection_id, task_agenda, CoreAddressBook, CoreBookmark, CoreBookmarkCollection,
    CoreCalendar, CoreCalendarEvent, CoreChatConversation, CoreContact, CoreContactDateKind,
    CoreDriveFile, CoreNote, CoreNotebook, CoreTask, CoreTaskAgendaItem, CoreTaskList,
};
use sealbook_vault::calendar::{agenda_days, AgendaDay, AgendaEntry};

use crate::bookmarks::model::host;
use crate::contacts::model::{avatar, hidden_books, AvatarData, ViewState};
use crate::notes::model::{filed_in, preview};
use crate::tasks::model::{due_label, due_local};

pub const AGENDA_DAYS: usize = 7;
const DATES_WINDOW: i64 = 30;
const AGENDA_LIMIT: usize = 10;
const TASK_LIMIT: usize = 8;
const DATES_LIMIT: usize = 6;
const RECENT_LIMIT: usize = 5;

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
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

/// The records to summarise, with everything in the trash already left out.
/// The containers say which records sit somewhere archived or hidden.
#[derive(Default)]
pub struct Inputs<'a> {
    pub contacts: Vec<&'a CoreContact>,
    pub books: Vec<&'a CoreAddressBook>,
    pub calendars: Vec<&'a CoreCalendar>,
    pub events: Vec<&'a CoreCalendarEvent>,
    pub tasks: Vec<&'a CoreTask>,
    pub task_lists: Vec<&'a CoreTaskList>,
    pub notes: Vec<&'a CoreNote>,
    pub notebooks: Vec<&'a CoreNotebook>,
    pub bookmarks: Vec<&'a CoreBookmark>,
    pub collections: Vec<&'a CoreBookmarkCollection>,
    pub files: Vec<&'a CoreDriveFile>,
    pub chats: Vec<&'a CoreChatConversation>,
}

/// Leaves out records filed in an archived container or one hidden from the
/// overviews, nested ones included, as each feature's own overview does.
/// Calendars are left to `agenda_days`, which drops their events itself.
fn in_overview<'a>(inputs: &Inputs<'a>) -> Inputs<'a> {
    let away_books = hidden_books(&inputs.books, &ViewState::default());
    let away_lists = crate::tasks::model::flagged(&inputs.task_lists, |list| {
        list.archived || list.hide_from_all
    });
    let away_notebooks = crate::notes::model::flagged(&inputs.notebooks, |book| {
        book.archived || book.hide_from_all
    });
    let away_collections = crate::bookmarks::model::flagged(&inputs.collections, |entry| {
        entry.archived || entry.hide_from_all
    });
    Inputs {
        contacts: inputs
            .contacts
            .iter()
            .copied()
            .filter(|contact| !away_books.contains(&contact.address_book_id))
            .collect(),
        books: inputs.books.clone(),
        calendars: inputs.calendars.clone(),
        events: inputs.events.clone(),
        chats: inputs.chats.clone(),
        tasks: inputs
            .tasks
            .iter()
            .copied()
            .filter(|task| !away_lists.contains(&task.task_list_id))
            .collect(),
        task_lists: inputs.task_lists.clone(),
        notes: inputs
            .notes
            .iter()
            .copied()
            .filter(|note| !away_notebooks.contains(&filed_in(note, &inputs.notebooks)))
            .collect(),
        notebooks: inputs.notebooks.clone(),
        bookmarks: inputs
            .bookmarks
            .iter()
            .copied()
            .filter(|bookmark| {
                !away_collections
                    .contains(&resolve_collection_id(Some(bookmark.collection_id.clone())))
            })
            .collect(),
        collections: inputs.collections.clone(),
        files: inputs.files.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Features {
    pub contacts: bool,
    pub calendar: bool,
    pub notes: bool,
    pub bookmarks: bool,
    pub tasks: bool,
    pub drive: bool,
    pub chats: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatData {
    /// The feature the tile opens.
    pub key: &'static str,
    pub label: &'static str,
    pub value: usize,
    pub detail: String,
    pub warn: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EventRowData {
    /// The stored event, which every occurrence of a series shares.
    pub event_id: String,
    /// The day the row is listed under, `YYYY-MM-DD`.
    pub day: String,
    pub title: String,
    pub time: String,
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DayData {
    pub heading: String,
    pub rows: Vec<EventRowData>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskRowData {
    pub id: String,
    pub title: String,
    pub due: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskGroupData {
    pub label: &'static str,
    pub overdue: bool,
    pub rows: Vec<TaskRowData>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DateRowData {
    pub contact_id: String,
    pub name: String,
    pub detail: String,
    pub when: String,
    pub today: bool,
    pub avatar: AvatarData,
}

/// A recent note or bookmark.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentRowData {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub date: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub greeting: String,
    pub date_line: String,
    pub stats: Vec<StatData>,
    pub days: Vec<DayData>,
    pub more_events: usize,
    pub task_groups: Vec<TaskGroupData>,
    pub more_tasks: usize,
    pub dates: Vec<DateRowData>,
    pub more_dates: usize,
    pub notes: Vec<RecentRowData>,
    pub bookmarks: Vec<RecentRowData>,
    pub files: Vec<RecentRowData>,
}

/// A date on a contact that comes round soon.
#[derive(Clone, Debug, PartialEq)]
pub struct UpcomingDate<'a> {
    pub contact: &'a CoreContact,
    pub kind: CoreContactDateKind,
    pub label: String,
    /// The day it next falls on.
    pub day: Date,
    pub days_away: i64,
    /// Years since the stored year, when one is stored and it is in the past.
    pub years: Option<i32>,
}

/// `YYYY-MM-DD` as the date input writes it, or the `--MM-DD` and `--MMDD` a
/// vCard import can leave for a date stored without its year.
fn stored_date(text: &str) -> Option<(Option<i16>, i8, i8)> {
    let text = text.trim();
    if !text.is_ascii() {
        return None;
    }
    let digits = |part: &str| {
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse::<i16>().ok())
            .flatten()
    };
    let (year, rest) = match text.strip_prefix("--") {
        Some(rest) => (None, rest),
        None => {
            let year = digits(text.get(..4)?)?;
            let rest = &text[4..];
            (Some(year), rest.strip_prefix('-').unwrap_or(rest))
        }
    };
    let (month, day) = match rest.len() {
        4 => (&rest[..2], &rest[2..]),
        5 if rest.as_bytes()[2] == b'-' => (&rest[..2], &rest[3..]),
        _ => return None,
    };
    let month = i8::try_from(digits(month)?).ok()?;
    let day = i8::try_from(digits(day)?).ok()?;
    // A leap year, so that 29 February counts as a real day.
    Date::new(2000, month, day).ok()?;
    Some((year, month, day))
}

fn next_on(month: i8, day: i8, today: Date) -> Option<Date> {
    // A 29 February outside a leap year is marked on the 28th.
    let on = |year: i16| {
        Date::new(year, month, day)
            .or_else(|_| Date::new(year, month, day - 1))
            .ok()
    };
    let this_year = on(today.year())?;
    if this_year < today {
        on(today.year() + 1)
    } else {
        Some(this_year)
    }
}

fn days_between(from: Date, to: Date) -> i64 {
    i64::from((to - from).get_days())
}

fn kind_label(kind: CoreContactDateKind, label: Option<&str>) -> String {
    match kind {
        CoreContactDateKind::Birthday => "Birthday".into(),
        CoreContactDateKind::Anniversary => "Anniversary".into(),
        CoreContactDateKind::Custom => label
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or("Event")
            .into(),
    }
}

/// Birthdays, anniversaries and other dates on contacts that come round within
/// the window, soonest first.
pub fn upcoming_dates<'a>(contacts: &[&'a CoreContact], today: Date) -> Vec<UpcomingDate<'a>> {
    let mut found = Vec::new();
    for contact in contacts.iter().copied().filter(|contact| !contact.archived) {
        for date in &contact.dates {
            let Some((year, month, day)) = stored_date(&date.date) else {
                continue;
            };
            let Some(next) = next_on(month, day, today) else {
                continue;
            };
            let days_away = days_between(today, next);
            if days_away > DATES_WINDOW {
                continue;
            }
            found.push(UpcomingDate {
                contact,
                kind: date.kind,
                label: kind_label(date.kind, date.label.as_deref()),
                day: next,
                days_away,
                years: year
                    .map(|year| i32::from(next.year()) - i32::from(year))
                    .filter(|years| *years > 0),
            });
        }
    }
    found.sort_by_cached_key(|date| (date.days_away, date.contact.display_name.to_lowercase()));
    found
}

fn instant(value: Option<&str>) -> Option<Timestamp> {
    value.and_then(|value| value.parse().ok())
}

/// The notes edited most recently, newest first.
pub fn recent_notes<'a>(notes: &[&'a CoreNote], limit: usize) -> Vec<&'a CoreNote> {
    let mut sorted = notes.to_vec();
    sorted.sort_by_cached_key(|note| {
        std::cmp::Reverse(instant(
            note.updated_at.as_deref().or(note.created_at.as_deref()),
        ))
    });
    sorted.truncate(limit);
    sorted
}

/// The files changed most recently, newest first.
pub fn recent_files<'a>(files: &[&'a CoreDriveFile], limit: usize) -> Vec<&'a CoreDriveFile> {
    let mut sorted = files.to_vec();
    sorted.sort_by_cached_key(|file| {
        std::cmp::Reverse(instant(
            file.updated_at.as_deref().or(file.created_at.as_deref()),
        ))
    });
    sorted.truncate(limit);
    sorted
}

/// The bookmarks saved most recently, newest first.
pub fn recent_bookmarks<'a>(bookmarks: &[&'a CoreBookmark], limit: usize) -> Vec<&'a CoreBookmark> {
    let mut sorted = bookmarks.to_vec();
    sorted.sort_by_cached_key(|bookmark| {
        std::cmp::Reverse(instant(
            bookmark
                .created_at
                .as_deref()
                .or(bookmark.updated_at.as_deref()),
        ))
    });
    sorted.truncate(limit);
    sorted
}

pub fn greeting(hour: i8) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    }
}

fn weekday(day: Date) -> &'static str {
    WEEKDAYS[day.weekday().to_sunday_zero_offset() as usize]
}

fn month(day: Date) -> &'static str {
    MONTHS[day.month() as usize - 1]
}

/// `1 Dec`.
fn day_and_month(day: Date) -> String {
    format!("{} {}", day.day(), &month(day)[..3])
}

fn day_heading(day: Date, today: Date) -> String {
    match days_between(today, day) {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => format!("{} {}", weekday(day), day_and_month(day)),
    }
}

fn when_away(date: &UpcomingDate<'_>) -> String {
    match date.days_away {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        2..=6 => weekday(date.day)[..3].into(),
        _ => day_and_month(date.day),
    }
}

fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

fn date_detail(date: &UpcomingDate<'_>) -> String {
    match date.years {
        None => date.label.clone(),
        Some(years) if date.kind == CoreContactDateKind::Birthday => {
            format!("{} · turns {years}", date.label)
        }
        Some(years) => format!("{} · {}", date.label, plural(years as usize, "year")),
    }
}

/// Today's rows are kept even when there are none, so the card can say so; later
/// days appear only with something on them, until the row limit is used up.
fn agenda_card(agenda: &[AgendaDay], today: Date) -> (Vec<DayData>, usize) {
    let mut room = AGENDA_LIMIT;
    let mut days = Vec::new();
    for (index, day) in agenda.iter().enumerate() {
        let shown: &[AgendaEntry] = &day.entries[..day.entries.len().min(room)];
        room -= shown.len();
        if index > 0 && shown.is_empty() {
            continue;
        }
        let heading = day
            .day
            .parse::<Date>()
            .map_or_else(|_| day.day.clone(), |date| day_heading(date, today));
        days.push(DayData {
            heading,
            rows: shown
                .iter()
                .map(|entry| EventRowData {
                    event_id: entry.event_id.clone(),
                    day: day.day.clone(),
                    title: entry.title.clone(),
                    time: entry.time.clone().unwrap_or_else(|| "All day".into()),
                    color: entry.color.clone(),
                })
                .collect(),
        });
    }
    let total: usize = agenda.iter().map(|day| day.entries.len()).sum();
    (days, total - (AGENDA_LIMIT - room))
}

struct DueTasks {
    groups: Vec<TaskGroupData>,
    more: usize,
    overdue: usize,
    today: usize,
}

fn due_tasks(tasks: &[&CoreTask], today: Date, now_local: &str) -> DueTasks {
    let items: Vec<CoreTaskAgendaItem> = tasks
        .iter()
        .map(|task| CoreTaskAgendaItem {
            id: task.id.clone(),
            title: task.title.clone(),
            done: task.done,
            due_local: task.due_date.as_deref().and_then(due_local),
            completed_local: task.completed_at.as_deref().and_then(due_local),
            priority: task.priority,
        })
        .collect();
    let agenda = task_agenda(&items, now_local);
    let (overdue, due_today) = (agenda.overdue.len(), agenda.today.len());
    let by_id: HashMap<&str, &CoreTask> =
        tasks.iter().map(|task| (task.id.as_str(), *task)).collect();
    let soon: Vec<String> = agenda.tomorrow.into_iter().chain(agenda.week).collect();
    let today_key = today.to_string();
    let mut room = TASK_LIMIT;
    let mut total = 0;
    let mut groups = Vec::new();
    for (label, ids) in [
        ("Overdue", agenda.overdue),
        ("Today", agenda.today),
        ("Next 7 days", soon),
    ] {
        total += ids.len();
        let rows: Vec<TaskRowData> = ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()))
            .take(room)
            .map(|task| TaskRowData {
                id: task.id.clone(),
                title: task.title.clone(),
                due: task
                    .due_date
                    .as_deref()
                    .map(|due| due_label(due, &today_key))
                    .unwrap_or_default(),
            })
            .collect();
        room -= rows.len();
        if !rows.is_empty() {
            groups.push(TaskGroupData {
                label,
                overdue: label == "Overdue",
                rows,
            });
        }
    }
    DueTasks {
        groups,
        more: total - (TASK_LIMIT - room),
        overdue,
        today: due_today,
    }
}

/// The local day an RFC 3339 instant falls on.
fn local_day(value: Option<&str>, zone: &TimeZone) -> Option<Date> {
    instant(value).map(|moment| moment.to_zoned(zone.clone()).date())
}

fn short_date(value: Option<&str>, zone: &TimeZone) -> String {
    local_day(value, zone)
        .map(day_and_month)
        .unwrap_or_default()
}

/// `now` is in the device's zone, which says what day it is. Events are placed
/// in `calendar_zone`, as the calendar screen places them. The card of a feature
/// that is off is left empty.
pub fn build(
    inputs: &Inputs<'_>,
    features: Features,
    now: &Zoned,
    calendar_zone: &str,
) -> Overview {
    let inputs = &in_overview(inputs);
    let today = now.date();
    let zone = now.time_zone();
    let mut overview = Overview {
        greeting: greeting(now.hour()).into(),
        date_line: format!(
            "{} {} {} {}",
            weekday(today),
            today.day(),
            month(today),
            today.year()
        ),
        ..Overview::default()
    };

    if features.calendar {
        let agenda = agenda_days(
            inputs.events.iter().copied(),
            &inputs.calendars,
            &today.to_string(),
            calendar_zone,
            AGENDA_DAYS,
        );
        let on_today = agenda.first().map_or(0, |day| day.entries.len());
        let in_week: HashSet<&str> = agenda
            .iter()
            .flat_map(|day| day.entries.iter().map(|entry| entry.id.as_str()))
            .collect();
        overview.stats.push(StatData {
            key: "calendar",
            label: "Today",
            value: on_today,
            detail: format!("{} in {AGENDA_DAYS} days", plural(in_week.len(), "event")),
            warn: false,
        });
        (overview.days, overview.more_events) = agenda_card(&agenda, today);
    }

    if features.tasks {
        let now_local = now.strftime("%Y-%m-%dT%H:%M").to_string();
        let due = due_tasks(&inputs.tasks, today, &now_local);
        overview.stats.push(StatData {
            key: "tasks",
            label: "Open tasks",
            value: inputs.tasks.iter().filter(|task| !task.done).count(),
            detail: if due.overdue > 0 {
                format!("{} overdue", due.overdue)
            } else {
                format!("{} due today", due.today)
            },
            warn: due.overdue > 0,
        });
        overview.task_groups = due.groups;
        overview.more_tasks = due.more;
    }

    if features.contacts {
        let dates = upcoming_dates(&inputs.contacts, today);
        let this_week = dates.iter().filter(|date| date.days_away < 7).count();
        overview.stats.push(StatData {
            key: "contacts",
            label: "Contacts",
            value: inputs
                .contacts
                .iter()
                .filter(|contact| !contact.archived)
                .count(),
            detail: if this_week > 0 {
                format!("{} this week", plural(this_week, "date"))
            } else {
                "No dates this week".into()
            },
            warn: false,
        });
        overview.more_dates = dates.len().saturating_sub(DATES_LIMIT);
        overview.dates = dates
            .iter()
            .take(DATES_LIMIT)
            .map(|date| DateRowData {
                contact_id: date.contact.id.clone(),
                name: date.contact.display_name.clone(),
                detail: date_detail(date),
                when: when_away(date),
                today: date.days_away == 0,
                avatar: avatar(date.contact),
            })
            .collect();
    }

    if features.notes {
        let edited_today = inputs
            .notes
            .iter()
            .filter(|note| local_day(note.updated_at.as_deref(), zone) == Some(today))
            .count();
        overview.stats.push(StatData {
            key: "notes",
            label: "Notes",
            value: inputs.notes.len(),
            detail: format!("{edited_today} edited today"),
            warn: false,
        });
        overview.notes = recent_notes(&inputs.notes, RECENT_LIMIT)
            .into_iter()
            .map(|note| {
                let text = preview(&note.body);
                RecentRowData {
                    id: note.id.clone(),
                    title: if note.title.is_empty() {
                        "Untitled note".into()
                    } else {
                        note.title.clone()
                    },
                    detail: if text.is_empty() {
                        "Empty note".into()
                    } else {
                        text
                    },
                    date: short_date(
                        note.updated_at.as_deref().or(note.created_at.as_deref()),
                        zone,
                    ),
                }
            })
            .collect();
    }

    if features.bookmarks {
        let week_ago = now
            .timestamp()
            .checked_sub(Span::new().hours(7 * 24))
            .unwrap_or(Timestamp::MIN);
        let this_week = inputs
            .bookmarks
            .iter()
            .filter(|bookmark| {
                instant(bookmark.created_at.as_deref()).is_some_and(|at| at >= week_ago)
            })
            .count();
        overview.stats.push(StatData {
            key: "bookmarks",
            label: "Bookmarks",
            value: inputs.bookmarks.len(),
            detail: format!("{this_week} saved this week"),
            warn: false,
        });
        overview.bookmarks = recent_bookmarks(&inputs.bookmarks, RECENT_LIMIT)
            .into_iter()
            .map(|bookmark| RecentRowData {
                id: bookmark.id.clone(),
                title: bookmark.title.clone(),
                detail: host(&bookmark.url),
                date: short_date(
                    bookmark
                        .created_at
                        .as_deref()
                        .or(bookmark.updated_at.as_deref()),
                    zone,
                ),
            })
            .collect();
    }

    if features.drive {
        let week_ago = now
            .timestamp()
            .checked_sub(Span::new().hours(7 * 24))
            .unwrap_or(Timestamp::MIN);
        let this_week = inputs
            .files
            .iter()
            .filter(|file| instant(file.created_at.as_deref()).is_some_and(|at| at >= week_ago))
            .count();
        overview.stats.push(StatData {
            key: "drive",
            label: "Files",
            value: inputs.files.len(),
            detail: format!("{this_week} added this week"),
            warn: false,
        });
        overview.files = recent_files(&inputs.files, RECENT_LIMIT)
            .into_iter()
            .map(|file| RecentRowData {
                id: file.id.clone(),
                title: file.name.clone(),
                detail: crate::drive::model::format_size(
                    file.file.as_ref().map_or(0, |entry| entry.byte_size),
                ),
                date: short_date(
                    file.updated_at.as_deref().or(file.created_at.as_deref()),
                    zone,
                ),
            })
            .collect();
    }

    if features.chats {
        let messages: u64 = inputs
            .chats
            .iter()
            .map(|chat| u64::from(chat.message_count))
            .sum();
        overview.stats.push(StatData {
            key: "chats",
            label: "Conversations",
            value: inputs.chats.len(),
            detail: format!("{messages} messages archived"),
            warn: false,
        });
    }

    overview
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
