//! What the Overview shows: what is coming up and what changed lately, across
//! every feature the account has switched on. A port of sealbook-web
//! `src/lib/overview.ts` and the grouping in `OverviewView.tsx`.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp, ZonedDateTime};
use sealbook_core::{
    contact_dates_between, resolve_collection_id, task_agenda, CoreBookmark, CoreCalendarEvent,
    CoreContact, CoreContactDateKind, CoreDriveFile, CoreNote, CoreSearchKind, CoreTask,
};
use sealbook_vault::calendar::{agenda_days, is_calendar_visible, AgendaDay, AgendaEntry};

use crate::app::live_view::LiveView;
use crate::bookmarks::model::host;
use crate::contacts::model::{avatar, hidden_books, AvatarData, ViewState};
use crate::display::counted;
use crate::notes::model::{filed_in, one_line, preview};
use crate::tasks::model::{agenda_items, due_label};

pub const AGENDA_DAYS: usize = 7;
const DATES_WINDOW: i64 = 30;
const AGENDA_LIMIT: usize = 8;
const TASK_LIMIT: usize = 8;
const DATES_LIMIT: usize = 3;
const RECENT_LIMIT: usize = 6;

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

/// Leaves out records filed in an archived container or one hidden from the
/// overviews, nested ones included, as each feature's own overview does.
/// Calendars are left to `agenda_days`, which drops their events itself.
fn in_overview<'a>(inputs: &LiveView<'a>) -> LiveView<'a> {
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
    LiveView {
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
        drive_files: inputs.drive_files.clone(),
        drive_folders: inputs.drive_folders.clone(),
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

/// A kind of record the search bar can keep to, and how many there are.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeData {
    pub kind: CoreSearchKind,
    pub label: &'static str,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EventRowData {
    /// The stored event, which every occurrence of a series shares.
    pub event_id: String,
    /// The day the row is listed under, `YYYY-MM-DD`.
    pub day: String,
    pub title: String,
    /// The start on today and tomorrow, the weekday after that.
    pub time: String,
    pub color: Option<String>,
    /// Under way at this moment.
    pub now: bool,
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

/// A recent note, bookmark or file.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentRowData {
    pub kind: CoreSearchKind,
    pub id: String,
    pub title: String,
    pub detail: String,
    pub date: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub greeting: String,
    pub date_line: String,
    /// What the day holds, in a few words. `summary_warn` follows it in red.
    pub summary: String,
    pub summary_warn: String,
    pub scopes: Vec<ScopeData>,
    pub days: Vec<DayData>,
    pub more_events: usize,
    pub task_groups: Vec<TaskGroupData>,
    pub more_tasks: usize,
    pub dates: Vec<DateRowData>,
    pub more_dates: usize,
    pub recent: Vec<RecentRowData>,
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

fn days_between(from: Date, to: Date) -> i64 {
    i64::from((to - from).get_days())
}

/// Birthdays, anniversaries and other dates on contacts that come round within
/// the window, soonest first.
pub fn upcoming_dates<'a>(contacts: &[&'a CoreContact], today: Date) -> Vec<UpcomingDate<'a>> {
    let by_id: HashMap<&str, &'a CoreContact> = contacts
        .iter()
        .map(|contact| (contact.id.as_str(), *contact))
        .collect();
    let last = today
        .checked_add(Span::new().days(DATES_WINDOW))
        .unwrap_or(today);
    contact_dates_between(
        contacts.iter().copied(),
        &today.to_string(),
        &last.to_string(),
    )
    .into_iter()
    .filter_map(|date| {
        let contact = *by_id.get(date.contact_id.as_str())?;
        let day: Date = date.day.parse().ok()?;
        Some(UpcomingDate {
            contact,
            kind: date.kind,
            label: date.label,
            day,
            days_away: days_between(today, day),
            years: date.years,
        })
    })
    .collect()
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

fn when_away(date: &UpcomingDate<'_>) -> String {
    match date.days_away {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        2..=6 => weekday(date.day)[..3].into(),
        _ => day_and_month(date.day),
    }
}

fn date_detail(date: &UpcomingDate<'_>) -> String {
    match date.years {
        None => date.label.clone(),
        Some(years) if date.kind == CoreContactDateKind::Birthday => {
            format!("{} · turns {years}", date.label)
        }
        Some(years) => format!("{} · {}", date.label, counted(years as usize, "year")),
    }
}

/// How long a timed event lasts. None for one with no end.
fn length_of(event: &CoreCalendarEvent) -> Option<SignedDuration> {
    let start: Timestamp = event.start.parse().ok()?;
    let end: Timestamp = event.end.as_deref()?.parse().ok()?;
    Some(end.duration_since(start))
}

/// Whether an event listed under `today` is under way at `now`. An entry's time is
/// in the event's own zone, or the calendar's when it names none.
fn is_under_way(
    entry: &AgendaEntry,
    event: Option<&CoreCalendarEvent>,
    today: Date,
    now: Timestamp,
    calendar_zone: &str,
) -> bool {
    let started = || {
        let event = event?;
        let (hour, minute) = entry.time.as_deref()?.split_once(':')?;
        let start = today
            .at(hour.parse().ok()?, minute.parse().ok()?, 0, 0)
            .in_tz(event.timezone.as_deref().unwrap_or(calendar_zone))
            .ok()?
            .timestamp();
        Some(now >= start && now.duration_since(start) < length_of(event)?)
    };
    started().unwrap_or(false)
}

/// The weekday the occurrence runs until, when it covers more than one day and
/// ends inside the agenda. One that reaches its last day may go on beyond it.
fn runs_until(agenda: &[AgendaDay], from: usize, id: &str) -> Option<&'static str> {
    let last = (from..agenda.len())
        .take_while(|&index| agenda[index].entries.iter().any(|entry| entry.id == id))
        .last()?;
    if last == from || last + 1 == agenda.len() {
        return None;
    }
    agenda[last].day.parse().ok().map(weekday)
}

/// Today is kept even with nothing on it, so the column can say so. After tomorrow
/// each event is listed once, on its first day, and not at all when it is already
/// above: a daily event would otherwise fill the column.
fn agenda_sections(agenda: &[AgendaDay], under_way: impl Fn(&AgendaEntry) -> bool) -> Vec<DayData> {
    let row = |day: &AgendaDay, entry: &AgendaEntry| EventRowData {
        event_id: entry.event_id.clone(),
        day: day.day.clone(),
        title: entry.title.clone(),
        time: entry.time.clone().unwrap_or_else(|| "All day".into()),
        color: entry.color.clone(),
        now: false,
    };
    let mut seen = HashSet::new();
    let mut sections = Vec::new();
    for (heading, day) in ["Today", "Tomorrow"].into_iter().zip(agenda) {
        let rows = day
            .entries
            .iter()
            .map(|entry| {
                seen.insert(entry.event_id.as_str());
                EventRowData {
                    now: heading == "Today" && under_way(entry),
                    ..row(day, entry)
                }
            })
            .collect();
        sections.push(DayData {
            heading: heading.into(),
            rows,
        });
    }
    let mut later = Vec::new();
    for (index, day) in agenda.iter().enumerate().skip(2) {
        for entry in &day.entries {
            if !seen.insert(entry.event_id.as_str()) {
                continue;
            }
            let mut row = row(day, entry);
            if let Ok(date) = day.day.parse::<Date>() {
                row.time = weekday(date)[..3].into();
            }
            if let Some(until) = runs_until(agenda, index, &entry.id) {
                row.title = format!("{}, until {until}", row.title);
            }
            later.push(row);
        }
    }
    sections.push(DayData {
        heading: "Next 7 days".into(),
        rows: later,
    });
    sections
}

/// Cuts the sections to the rows there is room for, and counts the rest.
fn fit_agenda(sections: Vec<DayData>) -> (Vec<DayData>, usize) {
    let total: usize = sections.iter().map(|day| day.rows.len()).sum();
    let mut room = AGENDA_LIMIT;
    let days = sections
        .into_iter()
        .enumerate()
        .filter_map(|(index, mut day)| {
            day.rows.truncate(room);
            room -= day.rows.len();
            (index == 0 || !day.rows.is_empty()).then_some(day)
        })
        .collect();
    (days, total - (AGENDA_LIMIT - room))
}

/// What today's calendar comes down to: the event under way, the next one, or that
/// there is none left.
fn day_in_brief(today: &[EventRowData], clock: &str) -> String {
    let timed = |row: &&EventRowData| row.time.contains(':');
    if let Some(row) = today.iter().find(|row| row.now) {
        format!("{} is on now", row.title)
    } else if let Some(row) = today
        .iter()
        .filter(timed)
        .find(|row| row.time.as_str() > clock)
    {
        format!("{} is at {}", row.title, row.time)
    } else if today.iter().any(|row| timed(&row)) {
        "Nothing else scheduled today".into()
    } else if let Some(row) = today.first() {
        format!("{} is on today", row.title)
    } else {
        "Nothing scheduled today".into()
    }
}

fn tasks_are(count: usize, state: &str) -> String {
    let verb = if count == 1 { "is" } else { "are" };
    format!("{} {verb} {state}", counted(count, "task"))
}

struct DueTasks {
    groups: Vec<TaskGroupData>,
    more: usize,
    overdue: usize,
    today: usize,
}

fn due_tasks(tasks: &[&CoreTask], today: Date, now_local: &str) -> DueTasks {
    let agenda = task_agenda(&agenda_items(tasks), now_local);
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

/// `Today`, `Yesterday`, then `1 Dec`.
fn changed_on(moment: Option<Timestamp>, zone: &TimeZone, today: Date) -> String {
    let Some(day) = moment.map(|moment| moment.to_zoned_datetime(zone.clone()).date()) else {
        return String::new();
    };
    match days_between(day, today) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => day_and_month(day),
    }
}

/// `now` is in the device's zone, which says what day it is. Events are placed
/// in `calendar_zone`, as the calendar screen places them. The card of a feature
/// that is off is left empty.
pub fn build(
    inputs: &LiveView<'_>,
    features: Features,
    now: &ZonedDateTime,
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

    if features.contacts {
        let dates = upcoming_dates(&inputs.contacts, today);
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::Contact,
            label: "Contacts",
            count: inputs
                .contacts
                .iter()
                .filter(|contact| !contact.archived)
                .count(),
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

    if features.calendar {
        let agenda = agenda_days(
            inputs.events.iter().copied(),
            &inputs.calendars,
            &today.to_string(),
            calendar_zone,
            AGENDA_DAYS,
        );
        let hidden: HashSet<&str> = inputs
            .calendars
            .iter()
            .filter(|calendar| !is_calendar_visible(calendar))
            .map(|calendar| calendar.id.as_str())
            .collect();
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::Event,
            label: "Events",
            count: inputs
                .events
                .iter()
                .filter(|event| {
                    !event
                        .calendar_id
                        .as_deref()
                        .is_some_and(|id| hidden.contains(id))
                })
                .count(),
        });
        let sections = agenda_sections(&agenda, |entry| {
            let event = inputs
                .events
                .iter()
                .copied()
                .find(|event| event.id == entry.event_id);
            is_under_way(entry, event, today, now.timestamp(), calendar_zone)
        });
        if let Some(first) = sections.first() {
            let here = now.in_tz(calendar_zone).unwrap_or_else(|_| now.clone());
            overview.summary = day_in_brief(&first.rows, &here.strftime("%H:%M").to_string());
        }
        (overview.days, overview.more_events) = fit_agenda(sections);
    }

    let mut recent: Vec<(Option<Timestamp>, RecentRowData)> = Vec::new();

    if features.notes {
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::Note,
            label: "Notes",
            count: inputs.notes.len(),
        });
        recent.extend(
            recent_notes(&inputs.notes, RECENT_LIMIT)
                .into_iter()
                .map(|note| {
                    let text = one_line(&preview(&note.body));
                    let changed =
                        instant(note.updated_at.as_deref().or(note.created_at.as_deref()));
                    let row = RecentRowData {
                        kind: CoreSearchKind::Note,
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
                        date: changed_on(changed, zone, today),
                    };
                    (changed, row)
                }),
        );
    }

    if features.bookmarks {
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::Bookmark,
            label: "Bookmarks",
            count: inputs.bookmarks.len(),
        });
        recent.extend(
            recent_bookmarks(&inputs.bookmarks, RECENT_LIMIT)
                .into_iter()
                .map(|bookmark| {
                    let changed = instant(
                        bookmark
                            .created_at
                            .as_deref()
                            .or(bookmark.updated_at.as_deref()),
                    );
                    let row = RecentRowData {
                        kind: CoreSearchKind::Bookmark,
                        id: bookmark.id.clone(),
                        title: bookmark.title.clone(),
                        detail: host(&bookmark.url),
                        date: changed_on(changed, zone, today),
                    };
                    (changed, row)
                }),
        );
    }

    if features.tasks {
        let now_local = now.strftime("%Y-%m-%dT%H:%M").to_string();
        let due = due_tasks(&inputs.tasks, today, &now_local);
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::Task,
            label: "Tasks",
            count: inputs.tasks.iter().filter(|task| !task.done).count(),
        });
        let joined = if overview.summary.is_empty() {
            String::new()
        } else {
            format!("{}, and ", overview.summary)
        };
        if due.overdue > 0 {
            overview.summary = joined;
            overview.summary_warn = tasks_are(due.overdue, "overdue");
        } else if due.today > 0 {
            overview.summary = joined + &tasks_are(due.today, "due today");
        }
        overview.task_groups = due.groups;
        overview.more_tasks = due.more;
    }

    if features.drive {
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::File,
            label: "Files",
            count: inputs.drive_files.len(),
        });
        recent.extend(
            recent_files(&inputs.drive_files, RECENT_LIMIT)
                .into_iter()
                .map(|file| {
                    let changed =
                        instant(file.updated_at.as_deref().or(file.created_at.as_deref()));
                    let row = RecentRowData {
                        kind: CoreSearchKind::File,
                        id: file.id.clone(),
                        title: file.name.clone(),
                        detail: crate::drive::model::format_size(
                            file.file.as_ref().map_or(0, |entry| entry.byte_size),
                        ),
                        date: changed_on(changed, zone, today),
                    };
                    (changed, row)
                }),
        );
    }

    if features.chats {
        overview.scopes.push(ScopeData {
            kind: CoreSearchKind::Chat,
            label: "Messages",
            count: inputs.chats.len(),
        });
    }

    recent.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
    recent.truncate(RECENT_LIMIT);
    overview.recent = recent.into_iter().map(|(_, row)| row).collect();

    overview
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
