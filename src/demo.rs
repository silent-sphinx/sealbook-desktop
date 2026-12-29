//! A fictional account for `--demo` and the screenshots, built through the same
//! core writers a real edit uses so it parses back exactly as a vault's would.

use base64::Engine;
use sealbook_core::{
    address_book_parse, address_book_write, bookmark_collection_parse, bookmark_collection_write,
    bookmark_parse, bookmark_write, calendar_parse, calendar_write, chat_collection_parse,
    chat_collection_write, chat_conversation_parse, chat_conversation_write, contact_parse,
    contact_write, default_bookmark_collection_id, default_calendar_id, default_task_list_id,
    event_parse, event_write, note_parse, note_write, notebook_parse, notebook_write,
    task_list_parse, task_list_write, task_parse, task_write, CoreAddressBook,
    CoreAddressBookDraft, CoreBookmark, CoreBookmarkCollection, CoreBookmarkCollectionDraft,
    CoreBookmarkDraft, CoreCalendar, CoreCalendarDraft, CoreCalendarEvent, CoreCalendarEventDraft,
    CoreChannelKind, CoreChatCollection, CoreChatCollectionDraft, CoreChatConversation,
    CoreChatConversationDraft, CoreChatMessage, CoreChatParticipant, CoreChatSource, CoreContact,
    CoreContactChannel, CoreContactDate, CoreContactDateKind, CoreContactDraft, CoreContactProfile,
    CoreContactWork, CoreNote, CoreNoteAttachment, CoreNoteDraft, CoreNotebook, CoreProfilePerson,
    CoreRecurrence, CoreRecurrenceFrequency, CoreTask, CoreTaskDraft, CoreTaskList,
    CoreTaskListDraft,
};
use sealbook_core::{
    default_drive_folder_id, drive_file_parse, drive_file_write, drive_folder_parse,
    drive_folder_write, CoreDriveFile, CoreDriveFileDraft, CoreDriveFolder, CoreDriveFolderDraft,
};

pub struct DemoData {
    pub contacts: Vec<CoreContact>,
    pub books: Vec<CoreAddressBook>,
    pub calendars: Vec<CoreCalendar>,
    pub events: Vec<CoreCalendarEvent>,
    pub notes: Vec<CoreNote>,
    pub notebooks: Vec<CoreNotebook>,
    pub tasks: Vec<CoreTask>,
    pub task_lists: Vec<CoreTaskList>,
    pub bookmarks: Vec<CoreBookmark>,
    pub bookmark_collections: Vec<CoreBookmarkCollection>,
    pub drive_folders: Vec<CoreDriveFolder>,
    pub drive_files: Vec<CoreDriveFile>,
    pub chats: Vec<CoreChatConversation>,
    pub chat_collections: Vec<CoreChatCollection>,
    /// Drive items shown in the trash instead of their folders.
    pub drive_trashed: Vec<String>,
}

const FIELD_NOTES: &str = "# Field notes

A paragraph with **bold**, *italic*, ~~struck~~ and `inline code`, then a [link](https://example.com/handbook).\\
This line follows a hard break.

## Before Friday

- [x] Book the seminar room
- [ ] Send the reading list
- [ ] Confirm the speakers
  - The visiting lecturer
  - The chair

1. Open the session
2. Take questions

> Keep the first half short.
>
> - Leave time for tea

```rust
fn main() {
    println!(\"hello\");
}
```

---

![The seminar room](attachment:demo-room)

| Room | Seats | Booked |
| :-- | :-: | --: |
| North hall | 40 | yes |
| Library || no |
| Annex | 12 | yes |
|  | 14 | no |
<!-- sealbook:table bg=0.0:blue,1.2:green,3.0:amber rs=3.0:2 -->";

fn demo_notebooks() -> Vec<CoreNotebook> {
    [
        ("teaching", "Teaching", None, Some("#7aa2f7")),
        ("seminars", "Seminars", Some("teaching"), None),
        ("home", "Home", None, Some("#8fbf73")),
    ]
    .into_iter()
    .map(|(id, name, parent, colour)| {
        let raw = notebook_write(name, parent, colour, false, false, None, CREATED)
            .expect("the demo notebook is valid");
        notebook_parse(id, &raw)
    })
    .collect()
}

fn demo_notes() -> Vec<CoreNote> {
    let photo = CoreNoteAttachment {
        id: "demo-room".into(),
        filename: "room.png".into(),
        mime_type: "image/png".into(),
        thumbnail: Some(Photo::Teal.uri()),
        display_width: Some(220),
        extra: "{}".into(),
        ..Default::default()
    };
    [
        (DEMO_NOTE, "Seminar plan", "seminars", FIELD_NOTES, MODIFIED),
        (
            "reading-list",
            "Reading list",
            "teaching",
            "- The first chapter\n- Two reviews from the journal\n- Anything the library has on it",
            "2026-10-18T09:00:00Z",
        ),
        (
            "office-hours",
            "Office hours",
            "teaching",
            "Tuesdays and Thursdays, after the lecture.",
            "2026-10-12T09:00:00Z",
        ),
        (
            "groceries",
            "Groceries",
            "home",
            "- [ ] Oats\n- [x] Coffee\n- [ ] Apples",
            "2026-10-09T17:30:00Z",
        ),
        ("ideas", "Loose ideas", "", "", "2026-09-30T08:00:00Z"),
    ]
    .into_iter()
    .map(|(id, title, notebook, body, updated)| {
        let draft = CoreNoteDraft {
            title: title.into(),
            body: body.into(),
            notebook_id: notebook.into(),
            attachments: if id == DEMO_NOTE {
                vec![photo.clone()]
            } else {
                Vec::new()
            },
            tags: match id {
                DEMO_NOTE => vec!["planning".into(), "autumn".into()],
                "reading-list" => vec!["reading".into()],
                "office-hours" => vec!["planning".into()],
                _ => Vec::new(),
            },
            created_at: Some(CREATED.into()),
            ..Default::default()
        };
        let raw = note_write(&draft, updated).expect("the demo note is valid");
        note_parse(id, &raw)
    })
    .collect()
}

/// The note with one of every block kind.
pub const DEMO_NOTE: &str = "seminar-plan";

const START_BOOK: &str = "example-university";
pub const START_CONTACT: &str = "owen-marsh";

const CREATED: &str = "2026-09-29T15:21:00Z";
const MODIFIED: &str = "2026-10-20T19:45:00Z";
const UNIVERSITY: &str = "Example University";

#[derive(Clone, Copy)]
enum Photo {
    Amber,
    Teal,
    Rose,
    Slate,
}

impl Photo {
    fn uri(self) -> String {
        let png: &[u8] = match self {
            Photo::Amber => include_bytes!("../assets/avatars/photo-amber.png"),
            Photo::Teal => include_bytes!("../assets/avatars/photo-teal.png"),
            Photo::Rose => include_bytes!("../assets/avatars/photo-rose.png"),
            Photo::Slate => include_bytes!("../assets/avatars/photo-slate.png"),
        };
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        )
    }
}

fn channel(kind: CoreChannelKind, value: &str) -> CoreContactChannel {
    CoreContactChannel {
        kind,
        label: None,
        value: value.into(),
        extra: None,
    }
}

fn person(id: &str) -> CoreProfilePerson {
    CoreProfilePerson {
        name: id.into(),
        contact_id: Some(id.into()),
        ..CoreProfilePerson::default()
    }
}

/// One card's worth of the fields the demo varies.
#[derive(Default)]
struct Card {
    email: Option<(CoreChannelKind, &'static str)>,
    phone: Option<&'static str>,
    work: Option<(&'static str, &'static str)>,
    photo: Option<Photo>,
    family: &'static [&'static str],
    friends: &'static [&'static str],
    colleagues: &'static [&'static str],
    archived: bool,
    trashed: bool,
    modified: bool,
    /// The year of birth and how many days away the birthday is, so the demo
    /// always has one coming up.
    birthday: Option<(i16, i64)>,
}

fn build(id: &str, name: &str, book: &str, card: Card) -> CoreContact {
    let links = |ids: &[&str]| ids.iter().map(|id| person(id)).collect();
    let profile = CoreContactProfile {
        family: links(card.family),
        friends: links(card.friends),
        colleagues: links(card.colleagues),
        extra: "{}".into(),
        ..CoreContactProfile::default()
    };
    let draft = CoreContactDraft {
        name: name.into(),
        emails: card
            .email
            .map(|(kind, value)| channel(kind, value))
            .into_iter()
            .collect(),
        phones: card
            .phone
            .map(|value| channel(CoreChannelKind::Mobile, value))
            .into_iter()
            .collect(),
        work: card
            .work
            .map(|(organization, title)| CoreContactWork {
                organization: organization.into(),
                title: Some(title.into()),
                ..CoreContactWork::default()
            })
            .into_iter()
            .collect(),
        avatar: card.photo.map(Photo::uri),
        profile: (!profile.is_empty()).then_some(profile),
        address_book_id: book.into(),
        archived: card.archived,
        dates: card
            .birthday
            .map(|(year, offset)| birthday(year, offset))
            .into_iter()
            .collect(),
        created_at: Some(CREATED.into()),
        ..CoreContactDraft::default()
    };
    let now = if card.modified { MODIFIED } else { CREATED };
    let raw = contact_write(&draft, now).expect("a demo card is valid");
    let mut contact = contact_parse(id, &raw);
    if card.trashed {
        contact.trashed_at = Some(MODIFIED.into());
    }
    contact
}

fn birthday(year: i16, offset: i64) -> CoreContactDate {
    let today = jiff::ZonedDateTime::now().date();
    let next = today
        .checked_add(jiff::Span::new().days(offset))
        .unwrap_or(today);
    CoreContactDate {
        kind: CoreContactDateKind::Birthday,
        label: None,
        date: format!("{year}-{:02}-{:02}", next.month(), next.day()),
        extra: None,
    }
}

fn book(id: &str, name: &str, colour: &str, archived: bool) -> CoreAddressBook {
    let draft = CoreAddressBookDraft {
        name: name.into(),
        archived,
        color: Some(colour.into()),
        ..CoreAddressBookDraft::default()
    };
    let raw = address_book_write(&draft, CREATED).expect("a demo book is valid");
    address_book_parse(id, &raw)
}

pub fn data() -> DemoData {
    use CoreChannelKind::{Home, Work};
    let uni = START_BOOK;
    let lecturer = |title| Some((UNIVERSITY, title));
    let contacts = vec![
        build(
            "amelia-rowe",
            "Amelia Rowe",
            uni,
            Card {
                phone: Some("+44 7700 900481"),
                photo: Some(Photo::Amber),
                birthday: Some((1996, 0)),
                ..Card::default()
            },
        ),
        build(
            "felix-nwachukwu",
            "Felix Nwachukwu",
            uni,
            Card {
                email: Some((Work, "f.nwachukwu@example.ac.uk")),
                work: lecturer("Research Fellow"),
                colleagues: &["owen-marsh"],
                ..Card::default()
            },
        ),
        build(
            "hannah-holt",
            "Hannah Holt",
            uni,
            Card {
                email: Some((Home, "hannah.holt@example.com")),
                photo: Some(Photo::Rose),
                ..Card::default()
            },
        ),
        build(
            "harriet-kay-bell",
            "Harriet Kay Bell",
            uni,
            Card {
                phone: Some("+44 7700 900932"),
                ..Card::default()
            },
        ),
        build(
            START_CONTACT,
            "Owen Marsh",
            uni,
            Card {
                email: Some((Work, "o.marsh@example.ac.uk")),
                work: lecturer("Cyber Security Lecturer"),
                photo: Some(Photo::Slate),
                colleagues: &["felix-nwachukwu", "zachary-reed"],
                modified: true,
                birthday: Some((1984, 3)),
                ..Card::default()
            },
        ),
        build(
            "jonah-ellis",
            "Jonah Ellis",
            uni,
            Card {
                email: Some((Home, "jonah.ellis@example.net")),
                ..Card::default()
            },
        ),
        build(
            "jessica-hale",
            "Jessica Hale",
            uni,
            Card {
                email: Some((Home, "jess.hale@example.com")),
                ..Card::default()
            },
        ),
        build(
            "maya-turner-wells",
            "Maya Turner-Wells",
            uni,
            Card {
                work: lecturer("Student"),
                ..Card::default()
            },
        ),
        build(
            "mira-doyle",
            "Mira Doyle",
            uni,
            Card {
                phone: Some("+44 7700 900616"),
                photo: Some(Photo::Teal),
                ..Card::default()
            },
        ),
        build(
            "oscar-whitley",
            "Oscar Whitley",
            uni,
            Card {
                email: Some((Home, "oscar.whitley@example.net")),
                ..Card::default()
            },
        ),
        build(
            "zachary-reed",
            "Zachary Reed",
            uni,
            Card {
                email: Some((Work, "z.reed@example.ac.uk")),
                work: lecturer("Senior Lecturer"),
                colleagues: &["owen-marsh"],
                ..Card::default()
            },
        ),
        build(
            "sam-carter",
            "Sam Carter",
            "personal",
            Card {
                phone: Some("+44 7700 900127"),
                email: Some((Home, "sam.carter@example.com")),
                friends: &["priya-shah"],
                ..Card::default()
            },
        ),
        build(
            "priya-shah",
            "Priya Shah",
            "personal",
            Card {
                email: Some((Home, "priya.shah@example.org")),
                friends: &["sam-carter"],
                ..Card::default()
            },
        ),
        build(
            "ruth-lane",
            "Ruth Lane",
            "family",
            Card {
                phone: Some("+44 7700 900355"),
                family: &["tom-lane"],
                ..Card::default()
            },
        ),
        build(
            "tom-lane",
            "Tom Lane",
            "family",
            Card {
                phone: Some("+44 7700 900356"),
                family: &["ruth-lane"],
                ..Card::default()
            },
        ),
        build(
            "lena-brooks",
            "Lena Brooks",
            "local-council",
            Card {
                email: Some((Work, "planning@example.gov.uk")),
                work: Some(("Example Borough Council", "Planning Officer")),
                ..Card::default()
            },
        ),
        build(
            "nina-ford",
            "Nina Ford",
            "book-club",
            Card {
                email: Some((Home, "nina.ford@example.net")),
                ..Card::default()
            },
        ),
        build(
            "david-osei",
            "David Osei",
            "riverside-academy",
            Card {
                work: Some(("Riverside Academy", "Head of Science")),
                ..Card::default()
            },
        ),
        build(
            "kit-morgan",
            "Kit Morgan",
            "personal",
            Card {
                email: Some((Home, "kit.morgan@example.com")),
                archived: true,
                ..Card::default()
            },
        ),
        build(
            "leo-grant",
            "Leo Grant",
            "book-club",
            Card {
                phone: Some("+44 7700 900204"),
                archived: true,
                ..Card::default()
            },
        ),
        build(
            "chris-pike",
            "Chris Pike",
            "personal",
            Card {
                email: Some((Home, "old.address@example.com")),
                trashed: true,
                ..Card::default()
            },
        ),
    ];
    let books = vec![
        book("personal", "Personal", "#9ece6a", false),
        book("family", "Family", "#7aa2f7", false),
        book("local-council", "Local Council", "#bb9af7", false),
        book("book-club", "Book Club", "#f7768e", false),
        book(START_BOOK, UNIVERSITY, "#7aa2f7", true),
        book("riverside-academy", "Riverside Academy", "#f7768e", true),
    ];
    let (calendars, events) = calendar_data(jiff::ZonedDateTime::now().date());
    DemoData {
        contacts,
        books,
        calendars,
        events,
        notes: demo_notes(),
        notebooks: demo_notebooks(),
        tasks: demo_tasks(jiff::ZonedDateTime::now().date()),
        task_lists: demo_task_lists(),
        bookmarks: demo_bookmarks(),
        bookmark_collections: demo_bookmark_collections(),
        drive_folders: demo_drive_folders(),
        drive_files: demo_drive_files(),
        chats: demo_chats(),
        chat_collections: demo_chat_collections(),
        drive_trashed: vec!["old-draft".into()],
    }
}

fn demo_task_lists() -> Vec<CoreTaskList> {
    [
        ("teaching", "Teaching", None, Some("#7aa2f7"), false),
        ("assessment", "Assessment", Some("teaching"), None, false),
        ("house", "House", None, Some("#8fbf73"), false),
        ("last-year", "Last year", None, None, true),
    ]
    .into_iter()
    .map(|(id, name, parent, colour, archived)| {
        let draft = CoreTaskListDraft {
            name: name.into(),
            parent_id: parent.map(Into::into),
            color: colour.map(Into::into),
            archived,
            ..CoreTaskListDraft::default()
        };
        task_list_parse(
            id,
            &task_list_write(&draft, CREATED).expect("a demo task list is valid"),
        )
    })
    .collect()
}

fn demo_tasks(today: jiff::civil::Date) -> Vec<CoreTask> {
    let day = |offset: i64| {
        today
            .checked_add(jiff::Span::new().days(offset))
            .unwrap_or(today)
            .to_string()
    };
    let done_at = format!("{today}T08:15:00");
    // (id, title, list, due, priority, parent, tags)
    type Row<'a> = (
        &'a str,
        &'a str,
        &'a str,
        Option<String>,
        u32,
        &'a str,
        &'a [&'a str],
    );
    let default = default_task_list_id();
    let rows: [Row<'_>; 12] = [
        (
            "marking",
            "Return second-year marking",
            "assessment",
            Some(day(-2)),
            3,
            "",
            &["marking"],
        ),
        (
            "moderate",
            "Moderate the borderline scripts",
            "assessment",
            Some(day(-1)),
            2,
            "marking",
            &[],
        ),
        (
            "sheet",
            "Upload the mark sheet",
            "assessment",
            None,
            0,
            "marking",
            &[],
        ),
        (
            "slides",
            "Finish lecture slides",
            "teaching",
            Some(day(0)),
            2,
            "",
            &["lecture"],
        ),
        (
            "office",
            "Hold office hours",
            "teaching",
            Some(format!("{}T23:30", day(0))),
            0,
            "",
            &[],
        ),
        (
            "room",
            "Book the seminar room",
            "teaching",
            Some(day(1)),
            1,
            "",
            &["admin"],
        ),
        (
            "reading",
            "Send the reading list",
            "teaching",
            Some(day(4)),
            0,
            "",
            &["lecture", "admin"],
        ),
        (
            "boiler",
            "Get the boiler serviced",
            "house",
            Some(day(21)),
            0,
            "",
            &["home"],
        ),
        (
            "plants",
            "Water the plants",
            "house",
            None,
            0,
            "",
            &["home"],
        ),
        ("shelves", "Put up the shelves", &default, None, 1, "", &[]),
        (
            "emails",
            "Reply to the external examiner",
            &default,
            Some(day(0)),
            0,
            "",
            &["admin"],
        ),
        (
            "old",
            "Archive last year's scripts",
            "last-year",
            None,
            0,
            "",
            &[],
        ),
    ];
    rows.into_iter()
        .map(|(id, title, list, due, priority, parent, tags)| {
            let done = id == "emails";
            let recurrence = (id == "office").then(|| CoreRecurrence {
                frequency: CoreRecurrenceFrequency::Weekly,
                interval: None,
                until: None,
                count: None,
                weekdays: Vec::new(),
                day_of_month: None,
                nth_weekday: None,
                extra: None,
            });
            let draft = CoreTaskDraft {
                title: title.into(),
                notes: if id == "marking" {
                    "Second markers need the scripts by Friday.\nUse the new rubric.".into()
                } else {
                    String::new()
                },
                due_date: due,
                priority: (priority > 0).then_some(priority),
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                task_list_id: list.into(),
                parent_id: (!parent.is_empty()).then(|| parent.into()),
                recurrence,
                done,
                completed_at: done.then(|| done_at.clone()),
                ..CoreTaskDraft::default()
            };
            task_parse(
                id,
                &task_write(&draft, CREATED).expect("a demo task is valid"),
            )
        })
        .collect()
}

fn demo_bookmarks() -> Vec<CoreBookmark> {
    let default = default_bookmark_collection_id();
    [
        (
            "handbook",
            "Staff handbook",
            "https://example.com/handbook",
            default.as_str(),
            &["work", "reference"][..],
        ),
        (
            "timetable",
            "Room timetable",
            "https://example.ac.uk/rooms",
            "teaching",
            &["work"][..],
        ),
        (
            "marking",
            "Marking criteria",
            "https://example.ac.uk/marking",
            "assessment",
            &["work", "teaching"][..],
        ),
        (
            "bread",
            "A slow sourdough",
            "https://www.example.org/bread",
            "recipes",
            &["cooking"][..],
        ),
        (
            "garden",
            "When to prune",
            "https://garden.example/pruning",
            default.as_str(),
            &["garden", "reference"][..],
        ),
    ]
    .into_iter()
    .map(|(id, title, url, home, tags)| {
        let draft = CoreBookmarkDraft {
            title: title.into(),
            url: url.into(),
            collection_id: home.into(),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            ..CoreBookmarkDraft::default()
        };
        bookmark_parse(
            id,
            &bookmark_write(&draft, CREATED).expect("a demo bookmark is valid"),
        )
    })
    .collect()
}

fn demo_bookmark_collections() -> Vec<CoreBookmarkCollection> {
    [
        ("teaching", "Teaching", None, Some("#9ece6a"), false, false),
        (
            "assessment",
            "Assessment",
            Some("teaching"),
            None,
            false,
            false,
        ),
        ("recipes", "Recipes", None, Some("#ff9e64"), true, false),
        ("old", "Old course", None, None, false, true),
    ]
    .into_iter()
    .map(|(id, name, parent, color, hide_from_all, archived)| {
        let draft = CoreBookmarkCollectionDraft {
            name: name.into(),
            parent_id: parent.map(str::to_string),
            color: color.map(str::to_string),
            hide_from_all,
            archived,
            raw: None,
        };
        bookmark_collection_parse(
            id,
            &bookmark_collection_write(&draft, CREATED).expect("a demo collection is valid"),
        )
    })
    .collect()
}

fn demo_drive_folders() -> Vec<CoreDriveFolder> {
    [
        ("projects", "Projects", None, Some("#7aa2f7")),
        ("seminars", "Seminars", Some("projects"), None),
        ("receipts", "Receipts", None, None),
        ("travel", "Travel", None, Some("#ff9e64")),
    ]
    .into_iter()
    .map(|(id, name, parent, color)| {
        let draft = CoreDriveFolderDraft {
            name: name.into(),
            parent_id: parent.map(str::to_string),
            color: color.map(str::to_string),
            ..Default::default()
        };
        drive_folder_parse(
            id,
            &drive_folder_write(&draft, CREATED).expect("a demo folder is valid"),
        )
    })
    .collect()
}

fn demo_drive_files() -> Vec<CoreDriveFile> {
    let root = default_drive_folder_id();
    [
        (
            "handbook",
            "Handbook.pdf",
            root.as_str(),
            "application/pdf",
            2_400_000,
        ),
        (
            "budget",
            "Budget 2026.xlsx",
            "projects",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            86_000,
        ),
        ("agenda", "Agenda.md", "seminars", "text/markdown", 3_200),
        (
            "slides",
            "Slides.pptx",
            "seminars",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            14_500_000,
        ),
        (
            "invoice",
            "Invoice 0412.pdf",
            "receipts",
            "application/pdf",
            120_000,
        ),
        ("itinerary", "Itinerary.txt", "travel", "text/plain", 1_800),
        ("photo", "Harbour.jpg", "travel", "image/jpeg", 4_800_000),
        (
            "old-draft",
            "Old draft.docx",
            root.as_str(),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            41_000,
        ),
    ]
    .into_iter()
    .map(|(id, name, folder, mime, size)| {
        let draft = CoreDriveFileDraft {
            name: name.into(),
            folder_id: folder.into(),
            file: Some(CoreNoteAttachment {
                id: format!("00000000-0000-0000-0000-{:012}", id.len()),
                filename: name.into(),
                mime_type: mime.into(),
                byte_size: size,
                adk: "key".into(),
                content_hash: "hash".into(),
                chunk_size: 4_194_304,
                chunk_count: 1,
                extra: "{}".into(),
                ..Default::default()
            }),
            preview: None,
            modified_at: None,
            raw: None,
        };
        drive_file_parse(
            id,
            &drive_file_write(&draft, CREATED).expect("a demo file is valid"),
        )
    })
    .collect()
}

/// Two calendars and a week of events around `today`, written and read back
/// through core so they are what a real vault would hold.
fn calendar_data(today: jiff::civil::Date) -> (Vec<CoreCalendar>, Vec<CoreCalendarEvent>) {
    let now = "2026-10-20T19:45:00Z";
    let calendar = |id: &str, name: &str, color: &str| {
        let draft = CoreCalendarDraft {
            name: name.into(),
            color: color.into(),
            ..CoreCalendarDraft::default()
        };
        calendar_parse(id, &calendar_write(&draft, now).expect("demo calendar"))
    };
    let personal = default_calendar_id();
    let calendars = vec![
        calendar(&personal, "Personal", "#7aa2f7"),
        calendar("work", "Work", "#9ece6a"),
    ];
    let day = |offset: i64| {
        let date = today
            .checked_add(jiff::Span::new().days(offset))
            .unwrap_or(today);
        format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
    };
    let event = |id: &str, title: &str, calendar: &str, start: String, end: Option<String>| {
        let draft = CoreCalendarEventDraft {
            title: title.into(),
            start,
            end,
            timezone: Some("UTC".into()),
            calendar_id: Some(calendar.into()),
            ..CoreCalendarEventDraft::default()
        };
        event_parse(id, &event_write(&draft, now).expect("demo event"))
    };
    let at = |offset: i64, time: &str| Some(format!("{}T{time}:00Z", day(offset)));
    let mut standup = event(
        "standup",
        "Standup",
        "work",
        at(0, "09:30").unwrap_or_default(),
        at(0, "09:45"),
    );
    standup.recurrence = Some(CoreRecurrence {
        frequency: CoreRecurrenceFrequency::Weekly,
        interval: None,
        until: None,
        count: None,
        weekdays: vec![1, 2, 3, 4, 5],
        day_of_month: None,
        nth_weekday: None,
        extra: None,
    });
    let events = vec![
        standup,
        event(
            "review",
            "Design review",
            "work",
            at(0, "10:00").unwrap_or_default(),
            at(0, "11:30"),
        ),
        event(
            "call",
            "Supplier call",
            "work",
            at(0, "11:00").unwrap_or_default(),
            at(0, "11:30"),
        ),
        event(
            "lunch",
            "Lunch with Owen",
            &personal,
            at(1, "12:30").unwrap_or_default(),
            at(1, "13:30"),
        ),
        event("trip", "Conference trip", "work", day(2), Some(day(4))),
        event("birthday", "Ada's birthday", &personal, day(-2), None),
        event(
            "dentist",
            "Dentist",
            &personal,
            at(-1, "16:00").unwrap_or_default(),
            at(-1, "16:45"),
        ),
    ];
    (calendars, events)
}

fn demo_chats() -> Vec<CoreChatConversation> {
    [
        (
            "demo-chat",
            "Weekend plans",
            "2026-11-28T18:42:00",
            "See you at the station",
            &[
                ("me", "You", true, None),
                ("ada", "Amelia Rowe", false, Some("amelia-rowe")),
                ("sam", "Sam", false, None),
            ][..],
        ),
        (
            "demo-chat-2",
            "+44 7700 900123",
            "2026-09-02T09:05:00",
            "Your parcel is on its way",
            &[
                ("me", "You", true, None),
                ("them", "+44 7700 900123", false, None),
            ][..],
        ),
    ]
    .into_iter()
    .map(|(id, title, last_at, preview, people)| {
        let draft = CoreChatConversationDraft {
            title: title.into(),
            source: CoreChatSource {
                format: "whatsapp".into(),
                key: title.into(),
                imported_at: vec!["2026-12-01T10:00:00Z".into()],
            },
            time_zone: Some("Europe/London".into()),
            participants: people
                .iter()
                .map(|(id, name, own, contact)| CoreChatParticipant {
                    id: (*id).into(),
                    name: (*name).into(),
                    is_self: *own,
                    contact_id: contact.map(Into::into),
                    ..Default::default()
                })
                .collect(),
            collection_id: if id == "demo-chat" {
                "demo-walks".into()
            } else {
                String::new()
            },
            message_count: demo_chat_messages().len() as u32,
            first_at: Some("2026-11-27T20:10:00".into()),
            last_at: Some(last_at.into()),
            last_preview: Some(preview.into()),
            ..Default::default()
        };
        let raw = chat_conversation_write(&draft, "2026-12-01T10:00:00Z")
            .expect("the demo conversation is valid");
        chat_conversation_parse(id, &raw)
    })
    .collect()
}

fn demo_chat_collections() -> Vec<CoreChatCollection> {
    [
        ("demo-friends", "Friends", None),
        ("demo-walks", "Walks", Some("demo-friends")),
        ("demo-deliveries", "Deliveries", None),
    ]
    .into_iter()
    .map(|(id, name, parent): (&str, &str, Option<&str>)| {
        let draft = CoreChatCollectionDraft {
            name: name.into(),
            parent_id: parent.map(Into::into),
            ..Default::default()
        };
        let raw = chat_collection_write(&draft, "2026-12-01T10:00:00Z")
            .expect("the demo collection is valid");
        chat_collection_parse(id, &raw)
    })
    .collect()
}

/// The history every demo conversation shows.
pub fn demo_chat_messages() -> Vec<CoreChatMessage> {
    [
        (
            "2026-11-27T20:10:00",
            "ada",
            "Are we still on for Saturday?",
        ),
        ("2026-11-27T20:14:00", "me", "Yes. I can bring the maps."),
        (
            "2026-11-28T09:02:00",
            "sam",
            "Train gets in at 10:40, platform 2.",
        ),
        (
            "2026-11-28T09:03:00",
            "sam",
            "Timetable: https://example.org/trains",
        ),
        ("2026-11-28T18:42:00", "ada", "See you at the station"),
    ]
    .into_iter()
    .enumerate()
    .map(|(seq, (at, from, text))| CoreChatMessage {
        seq: seq as u64,
        at: at.into(),
        from: Some(from.into()),
        text: text.into(),
        reply_to: match seq {
            1 => Some(0),
            4 => Some(2),
            _ => None,
        },
        ..Default::default()
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn photos_decode() {
        for photo in [Photo::Amber, Photo::Teal, Photo::Rose, Photo::Slate] {
            assert!(crate::contacts::bridge::decode_photo(&photo.uri()).is_some());
        }
    }

    #[test]
    fn ids_are_unique_and_links_resolve() {
        let data = data();
        let ids: HashSet<&str> = data.contacts.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), data.contacts.len());
        let books: HashSet<&str> = data.books.iter().map(|b| b.id.as_str()).collect();
        for contact in &data.contacts {
            assert!(
                books.contains(contact.address_book_id.as_str()),
                "{}",
                contact.id
            );
            let profile = contact.profile.clone().unwrap_or_default();
            for link in profile
                .family
                .iter()
                .chain(&profile.friends)
                .chain(&profile.colleagues)
            {
                let target = link.contact_id.as_deref().unwrap();
                assert!(
                    ids.contains(target),
                    "{} links to missing {target}",
                    contact.id
                );
            }
        }
        assert!(ids.contains(START_CONTACT) && books.contains(START_BOOK));
    }

    #[test]
    fn the_reference_card_reads_back_whole() {
        let data = data();
        let owen = data
            .contacts
            .iter()
            .find(|c| c.id == START_CONTACT)
            .unwrap();
        assert_eq!(owen.display_name, "Owen Marsh");
        assert_eq!(
            owen.work[0].title.as_deref(),
            Some("Cyber Security Lecturer")
        );
        assert_eq!(owen.profile.as_ref().unwrap().colleagues.len(), 2);
        assert!(owen.avatar.is_some());
        assert_ne!(owen.created_at, owen.updated_at);
    }
}
