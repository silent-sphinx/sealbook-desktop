//! The cases of sealbook-web `src/lib/overview.test.ts` (its agenda cases are
//! sealbook-vault's), then the grouping and counts the view does there.

use jiff::civil::date;
use sealbook_core::{
    address_book_parse, bookmark_collection_parse, bookmark_parse, contact_parse,
    default_drive_folder_id, drive_file_parse, drive_file_write, event_parse, note_parse,
    notebook_parse, task_list_parse, task_parse, CoreCalendarEvent, CoreContactDate, CoreDriveFile,
    CoreDriveFileDraft, CoreNoteAttachment,
};

use super::*;

const ZONE: &str = "Europe/London";

fn today() -> Date {
    date(2026, 11, 21)
}

fn now() -> Zoned {
    today()
        .at(9, 30, 0, 0)
        .to_zoned(TimeZone::UTC)
        .expect("a real time")
}

fn everything() -> Features {
    Features {
        contacts: true,
        calendar: true,
        notes: true,
        bookmarks: true,
        tasks: true,
        drive: true,
        chats: true,
    }
}

fn contact(name: &str, dates: &[(CoreContactDateKind, &str)]) -> CoreContact {
    let mut contact = contact_parse(name, "{}");
    contact.display_name = name.into();
    contact.dates = dates
        .iter()
        .map(|(kind, value)| CoreContactDate {
            kind: *kind,
            label: None,
            date: (*value).into(),
            extra: None,
        })
        .collect();
    contact
}

fn birthday(name: &str, value: &str) -> CoreContact {
    contact(name, &[(CoreContactDateKind::Birthday, value)])
}

fn found(contacts: &[CoreContact], on: Date) -> Vec<(String, String, i64, Option<i32>)> {
    let refs: Vec<&CoreContact> = contacts.iter().collect();
    upcoming_dates(&refs, on)
        .into_iter()
        .map(|item| {
            (
                item.contact.display_name.clone(),
                item.label,
                item.days_away,
                item.years,
            )
        })
        .collect()
}

fn row(
    name: &str,
    label: &str,
    days: i64,
    years: Option<i32>,
) -> (String, String, i64, Option<i32>) {
    (name.into(), label.into(), days, years)
}

#[test]
fn finds_dates_in_the_window_soonest_first_with_the_years_they_mark() {
    let contacts = [
        birthday("Ada", "1990-12-01"),
        contact("Bo", &[(CoreContactDateKind::Anniversary, "2016-11-21")]),
        birthday("Cy", "1985-03-01"),
    ];
    assert_eq!(
        found(&contacts, today()),
        [
            row("Bo", "Anniversary", 0, Some(10)),
            row("Ada", "Birthday", 10, Some(36)),
        ]
    );
}

#[test]
fn wraps_past_this_years_date_to_next_years() {
    let contacts = [birthday("Di", "2000-01-05")];
    assert_eq!(
        found(&contacts, date(2026, 12, 20)),
        [row("Di", "Birthday", 16, Some(27))]
    );
}

#[test]
fn reads_a_date_stored_without_its_year_and_gives_no_age() {
    let mut named = contact("Fi", &[(CoreContactDateKind::Custom, "--1126")]);
    named.dates[0].label = Some("Name day".into());
    let contacts = [birthday("Ed", "--11-25"), named];
    assert_eq!(
        found(&contacts, today()),
        [
            row("Ed", "Birthday", 4, None),
            row("Fi", "Name day", 5, None),
        ]
    );
}

#[test]
fn marks_29_february_on_the_28th_outside_a_leap_year() {
    let contacts = [birthday("Gu", "2000-02-29")];
    let refs: Vec<&CoreContact> = contacts.iter().collect();
    assert_eq!(
        upcoming_dates(&refs, date(2027, 2, 1))[0].day,
        date(2027, 2, 28)
    );
}

#[test]
fn skips_archived_contacts_unreadable_dates_and_gives_no_age_for_a_future_year() {
    let mut archived = birthday("Hal", "1990-11-22");
    archived.archived = true;
    let unreadable = contact(
        "Ivy",
        &[
            (CoreContactDateKind::Birthday, "sometime in November"),
            (CoreContactDateKind::Birthday, "1990-02-30"),
            (CoreContactDateKind::Birthday, "199é-11-22"),
            (CoreContactDateKind::Birthday, "+990-11-22"),
        ],
    );
    let future = contact("Jo", &[(CoreContactDateKind::Anniversary, "2027-11-22")]);
    assert_eq!(
        found(&[archived, unreadable, future], today()),
        [row("Jo", "Anniversary", 1, None)]
    );
}

#[test]
fn orders_notes_by_their_last_edit_falling_back_to_when_they_were_made() {
    let note = |id: &str, updated: Option<&str>, created: Option<&str>| {
        let mut note = note_parse(id, "{}");
        note.updated_at = updated.map(Into::into);
        note.created_at = created.map(Into::into);
        note
    };
    let notes = [
        note("old", Some("2026-01-01T00:00:00Z"), None),
        note("undated", None, None),
        note("new", Some("2026-11-20T00:00:00Z"), None),
        note("made", None, Some("2026-06-01T00:00:00Z")),
    ];
    let refs: Vec<&CoreNote> = notes.iter().collect();
    let ids: Vec<&str> = recent_notes(&refs, 3)
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(ids, ["new", "made", "old"]);
}

fn bookmark(id: &str, created: &str) -> CoreBookmark {
    let mut bookmark = bookmark_parse(id, "{}");
    bookmark.created_at = Some(created.into());
    bookmark
}

#[test]
fn orders_bookmarks_by_when_they_were_saved() {
    let bookmarks = [
        bookmark("a", "2026-01-01T00:00:00Z"),
        bookmark("b", "2026-11-01T00:00:00Z"),
    ];
    let refs: Vec<&CoreBookmark> = bookmarks.iter().collect();
    let ids: Vec<&str> = recent_bookmarks(&refs, 5)
        .iter()
        .map(|b| b.id.as_str())
        .collect();
    assert_eq!(ids, ["b", "a"]);
}

#[test]
fn the_greeting_follows_the_time_of_day() {
    assert_eq!(greeting(8), "Good morning");
    assert_eq!(greeting(13), "Good afternoon");
    assert_eq!(greeting(21), "Good evening");
    assert_eq!(greeting(2), "Good evening");
}

fn event(id: &str, start: &str) -> CoreCalendarEvent {
    let mut event = event_parse(id, "{}");
    event.title = id.into();
    event.start = start.into();
    event
}

#[test]
fn today_is_listed_even_when_empty_and_later_days_only_when_busy() {
    let events = [event("Away", "2026-11-23")];
    let inputs = LiveView {
        events: events.iter().collect(),
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    let headings: Vec<(&str, usize)> = overview
        .days
        .iter()
        .map(|day| (day.heading.as_str(), day.rows.len()))
        .collect();
    assert_eq!(headings, [("Today", 0), ("Monday 23 Nov", 1)]);
    assert_eq!(overview.days[1].rows[0].time, "All day");
    assert_eq!(overview.days[1].rows[0].day, "2026-11-23");
    assert_eq!(overview.date_line, "Saturday 21 November 2026");
}

#[test]
fn the_agenda_stops_at_its_limit_and_counts_the_rest() {
    let events: Vec<CoreCalendarEvent> = (0..14)
        .map(|index| {
            let day = if index < 8 { 21 } else { 22 };
            event(&format!("e{index}"), &format!("2026-11-{day}"))
        })
        .chain([event("later", "2026-11-24")])
        .collect();
    let inputs = LiveView {
        events: events.iter().collect(),
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    let shown: Vec<usize> = overview.days.iter().map(|day| day.rows.len()).collect();
    assert_eq!(shown, [8, 2]);
    assert_eq!(overview.more_events, 5);
    assert_eq!(overview.stats[0].value, 8);
    assert_eq!(overview.stats[0].detail, "15 events in 7 days");
}

fn task(id: &str, due: Option<&str>, done: bool) -> CoreTask {
    let mut task = task_parse(id, "{}");
    task.title = id.into();
    task.due_date = due.map(Into::into);
    task.done = done;
    task
}

#[test]
fn due_tasks_are_grouped_limited_and_counted() {
    let mut tasks = vec![
        task("late", Some("2026-11-19"), false),
        task("now", Some("2026-11-21"), false),
        task("finished", Some("2026-11-21"), true),
        task("far", Some("2027-03-01"), false),
        task("someday", None, false),
    ];
    tasks.extend((0..9).map(|index| task(&format!("soon{index}"), Some("2026-11-23"), false)));
    let inputs = LiveView {
        tasks: tasks.iter().collect(),
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    let groups: Vec<(&str, bool, usize)> = overview
        .task_groups
        .iter()
        .map(|group| (group.label, group.overdue, group.rows.len()))
        .collect();
    assert_eq!(
        groups,
        [
            ("Overdue", true, 1),
            ("Today", false, 1),
            ("Next 7 days", false, 6)
        ]
    );
    assert_eq!(overview.more_tasks, 3);
    let stat = &overview.stats[1];
    assert_eq!(
        (stat.value, stat.detail.as_str(), stat.warn),
        (13, "1 overdue", true)
    );
}

#[test]
fn the_stats_count_what_changed_lately_and_dates_are_worded() {
    let contacts = [birthday("Ada", "1990-11-21"), birthday("Bo", "--12-15")];
    let mut note = note_parse("n", "{}");
    note.updated_at = Some("2026-11-21T08:00:00Z".into());
    let bookmarks = [
        bookmark("new", "2026-11-18T00:00:00Z"),
        bookmark("old", "2026-10-01T00:00:00Z"),
    ];
    let inputs = LiveView {
        contacts: contacts.iter().collect(),
        notes: vec![&note],
        bookmarks: bookmarks.iter().collect(),
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    let details: Vec<&str> = overview
        .stats
        .iter()
        .map(|stat| stat.detail.as_str())
        .collect();
    assert_eq!(
        details,
        [
            "",
            "",
            "1 date this week",
            "1 edited today",
            "1 saved this week",
            "",
            "",
        ]
    );
    let dates: Vec<(&str, &str, bool)> = overview
        .dates
        .iter()
        .map(|date| (date.detail.as_str(), date.when.as_str(), date.today))
        .collect();
    assert_eq!(
        dates,
        [
            ("Birthday · turns 36", "Today", true),
            ("Birthday", "15 Dec", false)
        ]
    );
    assert_eq!(overview.notes[0].title, "Untitled note");
    assert_eq!(overview.notes[0].detail, "Empty note");
    assert_eq!(overview.notes[0].date, "21 Nov");
}

#[test]
fn a_recent_notes_preview_stays_on_one_line() {
    let mut note = note_parse("n", "{}");
    note.body = "## Field notes\n\nA paragraph.\n\n- Oats\n- Milk".into();
    let inputs = LiveView {
        notes: vec![&note],
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    assert_eq!(
        overview.notes[0].detail,
        "Field notes, A paragraph. Oats, Milk"
    );
}

#[test]
fn a_feature_that_is_off_has_no_tile_and_an_empty_card() {
    let tasks = [task("now", Some("2026-11-21"), false)];
    let inputs = LiveView {
        tasks: tasks.iter().collect(),
        ..LiveView::default()
    };
    let features = Features {
        tasks: false,
        ..everything()
    };
    let overview = build(&inputs, features, &now(), ZONE);
    let keys: Vec<&str> = overview.stats.iter().map(|stat| stat.key).collect();
    assert_eq!(
        keys,
        [
            "calendar",
            "contacts",
            "notes",
            "bookmarks",
            "drive",
            "chats"
        ]
    );
    assert!(overview.task_groups.is_empty());
}

#[test]
fn records_in_archived_or_hidden_containers_are_left_out() {
    fn flags<T>(mut item: T, set: impl FnOnce(&mut T)) -> T {
        set(&mut item);
        item
    }
    let books = [
        address_book_parse("open", "{}"),
        flags(address_book_parse("shelf", "{}"), |b| b.archived = true),
        flags(address_book_parse("quiet", "{}"), |b| {
            b.hide_from_all = true
        }),
    ];
    let lists = [
        task_list_parse("open", "{}"),
        flags(task_list_parse("quiet", "{}"), |l| l.hide_from_all = true),
        flags(task_list_parse("under-quiet", "{}"), |l| {
            l.parent_id = Some("quiet".into())
        }),
        flags(task_list_parse("shelf", "{}"), |l| l.archived = true),
    ];
    let notebooks = [
        notebook_parse("open", "{}"),
        flags(notebook_parse("shelf", "{}"), |b| b.archived = true),
        flags(notebook_parse("under-shelf", "{}"), |b| {
            b.parent_id = Some("shelf".into())
        }),
        flags(notebook_parse("quiet", "{}"), |b| b.hide_from_all = true),
    ];
    let collections = [
        bookmark_collection_parse("open", "{}"),
        flags(bookmark_collection_parse("shelf", "{}"), |c| {
            c.archived = true
        }),
        flags(bookmark_collection_parse("quiet", "{}"), |c| {
            c.hide_from_all = true
        }),
    ];
    let contacts: Vec<CoreContact> = ["open", "shelf", "quiet"]
        .into_iter()
        .map(|home| {
            flags(birthday(home, "1990-11-21"), |c| {
                c.address_book_id = home.into()
            })
        })
        .collect();
    let tasks: Vec<CoreTask> = ["open", "quiet", "under-quiet", "shelf"]
        .into_iter()
        .map(|home| {
            flags(task(home, Some("2026-11-21"), false), |t| {
                t.task_list_id = home.into()
            })
        })
        .collect();
    let notes: Vec<CoreNote> = ["open", "shelf", "under-shelf", "quiet"]
        .into_iter()
        .map(|home| {
            flags(note_parse(home, "{}"), |n| {
                n.notebook_id = home.into();
                n.updated_at = Some("2026-11-21T08:00:00Z".into());
            })
        })
        .collect();
    let bookmarks: Vec<CoreBookmark> = ["open", "shelf", "quiet"]
        .into_iter()
        .map(|home| {
            flags(bookmark(home, "2026-11-20T00:00:00Z"), |b| {
                b.collection_id = home.into()
            })
        })
        .collect();
    let inputs = LiveView {
        contacts: contacts.iter().collect(),
        books: books.iter().collect(),
        tasks: tasks.iter().collect(),
        task_lists: lists.iter().collect(),
        notes: notes.iter().collect(),
        notebooks: notebooks.iter().collect(),
        bookmarks: bookmarks.iter().collect(),
        collections: collections.iter().collect(),
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    let values: Vec<(&str, usize)> = overview
        .stats
        .iter()
        .map(|stat| (stat.key, stat.value))
        .collect();
    assert_eq!(
        values,
        [
            ("calendar", 0),
            ("tasks", 1),
            ("contacts", 1),
            ("notes", 1),
            ("bookmarks", 1),
            ("drive", 0),
            ("chats", 0),
        ]
    );
    let task_ids: Vec<&str> = overview
        .task_groups
        .iter()
        .flat_map(|group| group.rows.iter().map(|row| row.id.as_str()))
        .collect();
    assert_eq!(task_ids, ["open"]);
    let date_ids: Vec<&str> = overview
        .dates
        .iter()
        .map(|date| date.contact_id.as_str())
        .collect();
    assert_eq!(date_ids, ["open"]);
    let note_ids: Vec<&str> = overview.notes.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(note_ids, ["open"]);
    let bookmark_ids: Vec<&str> = overview
        .bookmarks
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(bookmark_ids, ["open"]);
}

fn drive_file(id: &str, name: &str, updated: &str, size: u64) -> CoreDriveFile {
    let entry = CoreNoteAttachment {
        id: format!("blob-{id}"),
        filename: name.into(),
        byte_size: size,
        adk: "key".into(),
        content_hash: "hash".into(),
        chunk_size: 4_194_304,
        chunk_count: 1,
        extra: "{}".into(),
        ..Default::default()
    };
    let raw = drive_file_write(
        &CoreDriveFileDraft {
            name: name.into(),
            folder_id: default_drive_folder_id(),
            file: Some(entry),
            ..Default::default()
        },
        updated,
    )
    .unwrap();
    drive_file_parse(id, &raw)
}

#[test]
fn recent_files_are_the_latest_changed_with_their_size() {
    let files = [
        drive_file("old", "old.txt", "2026-01-01T00:00:00Z", 10),
        drive_file("new", "new.bin", "2026-11-20T00:00:00Z", 2_048),
    ];
    let inputs = LiveView {
        drive_files: files.iter().collect(),
        ..LiveView::default()
    };
    let overview = build(&inputs, everything(), &now(), ZONE);
    let rows: Vec<(&str, &str)> = overview
        .files
        .iter()
        .map(|row| (row.id.as_str(), row.detail.as_str()))
        .collect();
    assert_eq!(rows, [("new", "2.0 KB"), ("old", "10 B")]);
    let tile = overview
        .stats
        .iter()
        .find(|stat| stat.key == "drive")
        .unwrap();
    assert_eq!((tile.label, tile.value), ("Files", 2));
}
