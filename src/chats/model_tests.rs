use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use jiff::civil::date;
use sealbook_core::{
    chat_collection_parse, chat_collection_write, chat_conversation_parse, chat_conversation_write,
    chat_csv_headers, chat_csv_parse, contact_parse, contact_write, whatsapp_parse,
    CoreChannelKind, CoreChatCollection, CoreChatCollectionDraft, CoreChatConversation,
    CoreChatConversationDraft, CoreChatImport, CoreChatMessage, CoreChatMessageKind,
    CoreChatParticipant, CoreChatSource, CoreContactChannel, CoreContactDraft, CoreImportedChat,
    CHAT_PLATFORMS,
};
use sealbook_vault::chats::{CsvRead, ExportRead, ReadOptions};

use super::model::*;

const NOW: &str = "2026-12-07T12:00:00Z";

fn person(id: &str, name: &str, own: bool) -> CoreChatParticipant {
    CoreChatParticipant {
        id: id.into(),
        name: name.into(),
        is_self: own,
        ..Default::default()
    }
}

fn chat(
    id: &str,
    title: &str,
    last_at: &str,
    people: &[(&str, &str, bool)],
) -> CoreChatConversation {
    let draft = CoreChatConversationDraft {
        title: title.into(),
        source: CoreChatSource {
            format: "whatsapp".into(),
            key: title.into(),
            imported_at: vec![NOW.into()],
        },
        time_zone: Some("Europe/Paris".into()),
        participants: people
            .iter()
            .map(|(id, name, own)| person(id, name, *own))
            .collect(),
        message_count: 3,
        last_at: Some(last_at.into()),
        ..Default::default()
    };
    chat_conversation_parse(id, &chat_conversation_write(&draft, NOW).unwrap())
}

fn message(seq: u64, at: &str, from: &str, text: &str) -> CoreChatMessage {
    CoreChatMessage {
        seq,
        at: at.into(),
        from: Some(from.into()),
        text: text.into(),
        ..Default::default()
    }
}

#[test]
fn the_list_sorts_by_last_message_or_title_and_finds_people() {
    let old = chat("a", "Anna", "2024-03-01T09:00:00", &[("p1", "Anna", false)]);
    let new = chat("b", "Zed", "2026-12-07T09:30:00", &[("p1", "Zoe", false)]);
    let chats = [&old, &new];
    let today = date(2026, 12, 7);
    let rows = list(
        &chats,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        "",
        "recent",
        today,
    );
    assert_eq!(rows[0].id, "b");
    assert_eq!(rows[0].when, "09:30");
    assert_eq!(rows[1].when, "1 Mar 2024");
    assert_eq!(rows[0].preview, "3 messages");
    assert_eq!(
        list(
            &chats,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            "",
            "title",
            today
        )[0]
        .id,
        "a"
    );
    assert_eq!(
        list(
            &chats,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            "zoe",
            "title",
            today
        )
        .len(),
        1
    );
}

#[test]
fn a_thread_marks_days_senders_and_who_is_you() {
    let group = chat(
        "g",
        "Walk",
        NOW,
        &[
            ("p1", "Anna", false),
            ("p2", "Bo", false),
            ("p3", "Me", true),
        ],
    );
    let messages = [
        message(1, "2024-01-01T23:30:00Z", "p1", "late"),
        message(
            2,
            "2024-01-01T23:40:00Z",
            "p1",
            "see https://example.com/a.",
        ),
        message(3, "2024-01-02T09:00:00", "p3", "mine"),
        CoreChatMessage {
            kind: CoreChatMessageKind::Media,
            ..message(4, "2024-01-02T09:01:00", "p2", "")
        },
    ];
    let rows = thread(
        &messages,
        0..4,
        &group,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        Some(3),
    );
    // Half past eleven in UTC is already the next day in Paris.
    assert_eq!(rows[0].day, "Tue 2 Jan 2024");
    assert_eq!(rows[0].time, "00:30");
    assert_eq!(rows[0].sender, "Anna");
    assert_eq!((rows[1].day.as_str(), rows[1].sender.as_str()), ("", ""));
    assert_eq!(rows[1].link, "https://example.com/a");
    assert!(rows[2].own && rows[2].highlighted && rows[2].sender.is_empty());
    assert_eq!(rows[3].text, "File not in the export");
}

#[test]
fn a_reply_quotes_what_it_answers_as_it_now_reads() {
    let chat = chat(
        "a",
        "Anna",
        NOW,
        &[("p1", "Anna", false), ("p2", "Me", true)],
    );
    let answer = |seq, to| CoreChatMessage {
        reply_to: Some(to),
        ..message(seq, "2024-01-02T09:00:00", "p2", "ok")
    };
    let photo = CoreChatMessage {
        kind: CoreChatMessageKind::Media,
        media: vec!["f".into()],
        ..message(2, "2024-01-01T10:01:00", "p2", "")
    };
    let edited = CoreChatMessage {
        replaces: Some(1),
        ..message(9, "2024-01-01T10:00:00", "p1", "lunch\nat one?")
    };
    let versions = versions(std::slice::from_ref(&edited));
    let messages = [
        edited,
        photo,
        answer(3, 1),
        answer(4, 2),
        answer(5, 77),
        message(6, "2024-01-02T09:05:00", "p1", "good"),
    ];
    let files = HashMap::from([(
        "f".to_string(),
        FileRef {
            id: "f".into(),
            name: "map.jpg".into(),
            image: true,
        },
    )]);
    // The originals are quoted from outside what is on screen.
    let quotes = |more: bool| -> Vec<Option<Quote>> {
        let window = 2..6;
        let mut rows = thread(
            &messages,
            window.clone(),
            &chat,
            &[],
            &files,
            &HashMap::new(),
            None,
        );
        add_quotes(&mut rows, &messages, window, &chat, &files, &versions, more);
        rows.into_iter().map(|row| row.quote).collect()
    };
    let quote = |name: &str, text: &str, reachable| {
        Some(Quote {
            name: name.into(),
            text: text.into(),
            reachable,
        })
    };
    assert_eq!(
        quotes(true),
        [
            quote("Anna", "lunch at one?", true),
            quote("You", "map.jpg", true),
            quote("", "Earlier message", true),
            None,
        ]
    );
    assert_eq!(
        quotes(false)[2],
        quote("", "The original message is not here", false)
    );
    assert_eq!(latest_version(&Versions::from([(1, 2), (2, 1)]), 1), 2);
}

#[test]
fn several_messages_are_copied_with_when_and_who() {
    let chat = chat(
        "a",
        "Anna",
        NOW,
        &[("p1", "Anna", false), ("p2", "Me", true)],
    );
    let photo = CoreChatMessage {
        kind: CoreChatMessageKind::Media,
        media: vec!["f".into()],
        ..message(2, "2024-01-01T10:01:00", "p2", "")
    };
    let notice = CoreChatMessage {
        kind: CoreChatMessageKind::System,
        from: None,
        ..message(3, "2024-01-02T09:00:00", "", "Anna left")
    };
    let file = FileRef {
        id: "f".into(),
        name: "map.jpg".into(),
        image: true,
    };
    let text = copied(
        &[
            &message(1, "2024-01-01T10:00:00", "p1", "a\u{202E}b"),
            &photo,
            &notice,
        ],
        &chat,
        &HashMap::from([("f".to_string(), file)]),
    );
    assert_eq!(
        text,
        "[1 Jan 2024, 10:00] Anna: a\u{FFFD}b\n\
         [1 Jan 2024, 10:01] Me: <map.jpg>\n\
         [2 Jan 2024, 09:00] Anna left"
    );
}

#[test]
fn reordering_characters_are_shown_and_only_web_links_are_offered() {
    assert_eq!(visible("a\u{202E}fdp.exe"), "a\u{FFFD}fdp.exe");
    assert_eq!(first_link("(http://x.test/a)"), Some("http://x.test/a"));
    assert_eq!(first_link("javascript:alert(1) file:///etc http://"), None);
}

#[test]
fn the_window_stays_inside_the_history() {
    assert_eq!(window_ending(50, 50), 0..50);
    assert_eq!(window_ending(1000, 1000), 800..1000);
    assert_eq!(window_ending(1000, 10), 0..WINDOW);
    assert_eq!(window_around(1000, 500), 400..600);
    assert_eq!(window_around(1000, 999), 800..1000);
    assert_eq!(window_ending(0, 0), 0..0);

    let chat = chat("a", "A", NOW, &[]);
    let messages = [
        message(1, "2024-01-01T10:00:00", "p1", ""),
        message(2, "2024-03-01T10:00:00", "p1", ""),
    ];
    assert_eq!(index_of_date(&messages, &chat, date(2024, 2, 1)), Some(1));
    assert_eq!(index_of_date(&messages, &chat, date(2025, 1, 1)), Some(1));
    assert_eq!(index_of_date(&[], &chat, date(2025, 1, 1)), None);
}

fn contact(name: &str, phone: Option<&str>) -> sealbook_core::CoreContact {
    let draft = CoreContactDraft {
        name: name.into(),
        phones: phone
            .map(|value| CoreContactChannel {
                kind: CoreChannelKind::Mobile,
                label: None,
                value: value.into(),
                extra: None,
            })
            .into_iter()
            .collect(),
        ..Default::default()
    };
    contact_parse(name, &contact_write(&draft, NOW).unwrap())
}

#[test]
fn review_ticks_exact_matches_only_and_offers_to_add_to_the_same_thread() {
    let export = "13/01/2024, 10:00 - +44 7700 900123: hi\n13/01/2024, 10:01 - Bo: yo\n";
    let read = ExportRead {
        import: whatsapp_parse(export, "WhatsApp Chat with Walk.txt", true).unwrap(),
        csv: None,
        media_found: 0,
        media_missing: 0,
    };
    let anna = contact("Anna", Some("07700 900123"));
    let bo = contact("Bo", None);
    let archived = chat("old", "Walk", NOW, &[]);
    let mut chats = review(&read, &[&archived], &[&anna, &bo]);
    let people = &chats[0].people;
    assert!(people[0].link, "a shared number is ticked");
    assert!(!people[1].link, "a shared name is only suggested");
    assert!(people[1].contact.is_some());
    assert_eq!(chats[0].into.as_deref(), Some("old"));
    set_target(&mut chats, 0, "");
    assert_eq!(chats[0].into, None);
    set_target(&mut chats, 0, "old");

    chats[0].people[1].own = true;
    let sent = request(
        PathBuf::from("x.txt"),
        ReadOptions::default(),
        " Europe/London ",
        &chats,
    )
    .unwrap();
    assert_eq!(sent.time_zone.as_deref(), Some("Europe/London"));
    assert_eq!(sent.chats[0].into.as_deref(), Some("old"));
    assert_eq!(sent.chats[0].own.as_deref(), Some("p2"));
    assert_eq!(
        sent.chats[0].contacts,
        [("p1".to_string(), "Anna".to_string())]
    );

    chats[0].include = false;
    assert!(request(PathBuf::new(), ReadOptions::default(), "", &chats).is_none());
}

#[test]
fn opening_reads_back_until_the_window_is_full() {
    assert_eq!(first_part_to_load(&[]), 0);
    assert_eq!(first_part_to_load(&[3, 1]), 0);
    assert_eq!(first_part_to_load(&[5000, 5000, 1]), 1);
    assert_eq!(first_part_to_load(&[5000, 5000]), 1);
}

fn collection(id: &str, name: &str, parent: Option<&str>) -> CoreChatCollection {
    let draft = CoreChatCollectionDraft {
        name: name.into(),
        parent_id: parent.map(Into::into),
        ..Default::default()
    };
    chat_collection_parse(id, &chat_collection_write(&draft, NOW).unwrap())
}

#[test]
fn collections_nest_and_count_what_is_under_them() {
    let all = [
        collection("work", "Work", None),
        collection("clients", "Clients", Some("work")),
        collection("family", "Family", None),
    ];
    let all: Vec<&CoreChatCollection> = all.iter().collect();
    let mut filed = chat("a", "A", NOW, &[]);
    filed.collection_id = "clients".into();

    let unfiled = chat("b", "B", NOW, &[]);

    // The default comes first, stored or not, and holds what was filed nowhere.
    let rows = collection_rows(&all, &[&filed, &unfiled], &HashSet::new());
    let shown: Vec<(&str, i32, usize)> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.depth, row.count))
        .collect();
    assert_eq!(
        shown,
        [
            ("Default Collection", 0, 1),
            ("Family", 0, 0),
            ("Work", 0, 1),
            ("Clients", 1, 1)
        ]
    );
    let folded = HashSet::from(["work".to_string()]);
    assert_eq!(collection_rows(&all, &[], &folded).len(), 3);
    assert_eq!(within(&all, "work").len(), 2);
}

#[test]
fn everything_wears_the_colour_of_its_top_level_collection() {
    let coloured = |id: &str, parent: Option<&str>, color: Option<&str>| {
        let draft = CoreChatCollectionDraft {
            name: id.into(),
            parent_id: parent.map(Into::into),
            color: color.map(Into::into),
            ..Default::default()
        };
        chat_collection_parse(id, &chat_collection_write(&draft, NOW).unwrap())
    };
    let all = [
        coloured("work", None, Some("#e06c75")),
        coloured("clients", Some("work"), Some("#61afef")),
        coloured("family", None, None),
        coloured("cousins", Some("family"), Some("#98c379")),
    ];
    let all: Vec<&CoreChatCollection> = all.iter().collect();
    let shades = tones(&all);
    assert_eq!(shades.get("clients").map(String::as_str), Some("#e06c75"));
    assert_eq!(shades.get("cousins"), None);
    assert!(is_top_level(&all, "work"));
    assert!(!is_top_level(&all, "clients"));

    let rows = collection_rows(&all, &[], &HashSet::new());
    let clients = rows.iter().find(|row| row.id == "clients").unwrap();
    assert_eq!(clients.color.as_deref(), Some("#e06c75"));

    // A conversation's own colour gives way to its collection's.
    let mut filed = chat("a", "A", NOW, &[]);
    filed.collection_id = "clients".into();
    filed.color = Some("#c678dd".into());
    let mut plain = chat("b", "B", NOW, &[]);
    plain.collection_id = "cousins".into();
    plain.color = Some("#c678dd".into());
    let rows = list(
        &[&filed, &plain],
        &shades,
        &HashMap::new(),
        &HashMap::new(),
        "",
        "title",
        date(2026, 12, 7),
    );
    assert_eq!(rows[0].color.as_deref(), Some("#e06c75"));
    assert_eq!(rows[1].color, None);
}

#[test]
fn a_thread_says_which_app_it_is_from_and_shows_a_chosen_name() {
    let mut talk = chat("a", "A", NOW, &[("p1", "+44 7700 900123", false)]);
    talk.participants[0].alias = Some("Bo".into());
    talk.platform = Some("signal".into());
    let rows = list(
        &[&talk],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        "bo",
        "recent",
        date(2026, 12, 7),
    );
    assert_eq!(rows[0].platform, "Signal");
    assert_eq!(platform_name("matrix"), "matrix");
    let messages = [message(1, NOW, "p1", "hi")];
    let thread = thread(
        &messages,
        0..1,
        &talk,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        None,
    );
    assert_eq!(thread[0].hue_of, "Bo");
}

#[test]
fn a_typed_platform_is_offered_again_after_the_known_apps() {
    let mut first = chat("a", "A", NOW, &[]);
    first.platform = Some("Matrix".into());
    let mut second = chat("b", "B", NOW, &[]);
    second.platform = Some("matrix".into());
    let mut third = chat("c", "C", NOW, &[]);
    third.platform = Some("signal".into());
    let choices = platform_choices(&[&first, &second, &third]);
    assert_eq!(choices.len(), CHAT_PLATFORMS.len() + 1);
    assert_eq!(choices.last().unwrap().1.to_lowercase(), "matrix");
}

fn archived(id: &str, name: &str, parent: Option<&str>) -> CoreChatCollection {
    let draft = CoreChatCollectionDraft {
        name: name.into(),
        parent_id: parent.map(Into::into),
        archived: true,
        ..Default::default()
    };
    chat_collection_parse(id, &chat_collection_write(&draft, NOW).unwrap())
}

#[test]
fn an_archived_collection_takes_its_conversations_out_of_the_list() {
    let all = [
        collection("work", "Work", None),
        archived("old", "Old clients", Some("work")),
        collection("older", "Older", Some("old")),
    ];
    let all: Vec<&CoreChatCollection> = all.iter().collect();
    let filed = |id: &str, collection: &str| {
        let mut each = chat(id, id, NOW, &[]);
        each.collection_id = collection.into();
        each
    };
    let (a, b, c) = (filed("a", "work"), filed("b", "old"), filed("c", "older"));
    let chats = [&a, &b, &c];

    let ids = |view: &str| -> Vec<String> {
        in_view(&all, &chats, view)
            .iter()
            .map(|chat| chat.id.clone())
            .collect()
    };
    assert_eq!(ids(""), ["a"]);
    assert_eq!(ids("work"), ["a"]);
    assert_eq!(ids("old"), ["b", "c"], "still open to look in");

    let tree: Vec<(String, usize, bool)> = collection_rows(&all, &chats, &HashSet::new())
        .into_iter()
        .map(|row| (row.id, row.count, row.has_children))
        .collect();
    assert!(tree.contains(&("work".into(), 1, false)));
    assert!(!tree.iter().any(|(id, _, _)| id == "old" || id == "older"));

    let away: Vec<(String, usize)> = archived_rows(&all, &chats)
        .into_iter()
        .map(|row| (row.id, row.count))
        .collect();
    assert_eq!(away, [("old".to_string(), 2)], "only the topmost is listed");

    assert!(!can_move_collection(&all, "work", Some("old")));
    assert!(!can_move_collection(&all, "old", None));
    assert!(!can_move_collection(&all, "older", Some("work")));
}

#[test]
fn a_collection_moves_anywhere_but_under_itself_and_the_default_stays_on_top() {
    let all = [
        collection("work", "Work", None),
        collection("clients", "Clients", Some("work")),
        collection("family", "Family", None),
    ];
    let all: Vec<&CoreChatCollection> = all.iter().collect();
    let default = sealbook_core::default_chat_collection_id();

    assert!(can_move_collection(&all, "family", Some("clients")));
    assert!(can_move_collection(&all, "clients", None));
    assert!(can_move_collection(&all, "family", Some(&default)));
    assert!(!can_move_collection(&all, "work", Some("clients")));
    assert!(!can_move_collection(&all, "work", Some("work")));
    assert!(!can_move_collection(&all, &default, Some("work")));
}

#[test]
fn only_instagram_times_without_a_zone_ask_for_one() {
    let read = |at: &str| ExportRead {
        import: CoreChatImport {
            chats: vec![CoreImportedChat {
                title: "Ada".into(),
                format: "instagram".into(),
                key: "ada_1".into(),
                participants: Vec::new(),
                messages: vec![CoreChatMessage {
                    at: at.into(),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        },
        csv: None,
        media_found: 0,
        media_missing: 0,
    };
    assert!(needs_zone(&read("2021-01-05T15:04:00")));
    assert!(!needs_zone(&read("2021-01-05T15:04:00Z")));
}

#[test]
fn a_merged_thread_is_listed_under_its_apps_and_found_by_what_went_into_it() {
    let kept = chat("a", "Anna", NOW, &[("p1", "Anna", false)]);
    let mut texts = chat("b", "07700 900123", NOW, &[("p1", "Nana", false)]);
    texts.source.format = "sms-backup".into();
    let sources = [kept.clone(), texts];
    let merged = Merged::from([("a", &sources[..])]);
    let found = |query| {
        list(
            &[&kept],
            &HashMap::new(),
            &merged,
            &HashMap::new(),
            query,
            "recent",
            date(2026, 12, 7),
        )
    };
    assert_eq!(found("")[0].platform, "WhatsApp, SMS");
    assert_eq!(found("nana").len(), 1);
    assert_eq!(found("07700").len(), 1);
    assert!(found("zed").is_empty());
}

#[test]
fn a_bubble_says_which_app_it_came_through_only_when_they_differ() {
    let talk = chat("a", "Anna", NOW, &[("p1", "Anna", false)]);
    let messages = [
        message(1, "2026-12-07T09:00:00Z", "p1", "one"),
        message((1 << 40) | 1, "2026-12-07T09:01:00Z", "p1", "two"),
    ];
    let times = |apps: &[String]| {
        thread(
            &messages,
            0..2,
            &talk,
            apps,
            &HashMap::new(),
            &HashMap::new(),
            None,
        )
        .into_iter()
        .map(|row| row.time)
        .collect::<Vec<_>>()
    };
    assert_eq!(
        times(&["WhatsApp".into(), "SMS".into()]),
        ["10:00 \u{b7} WhatsApp", "10:01 \u{b7} SMS"]
    );
    assert_eq!(
        times(&["WhatsApp".into(), "WhatsApp".into()]),
        ["10:00", "10:01"]
    );
}

#[test]
fn merging_pairs_the_people_of_the_others_with_the_kept_threads() {
    let kept = chat(
        "a",
        "Anna",
        NOW,
        &[("p1", "Me", true), ("p2", "Anna", false)],
    );
    let other = chat(
        "b",
        "Texts",
        NOW,
        &[("p1", "You", true), ("p2", "+44 7700 900123", false)],
    );
    let people = merge_people(&kept, &[&kept, &other]);
    let paired: Vec<_> = people
        .iter()
        .map(|person| (person.id.as_str(), person.same_as.as_deref()))
        .collect();
    assert_eq!(paired, [("p1", Some("p1")), ("p2", Some("p2"))]);
    assert_eq!(people[0].from, "Texts");
}

const PHOTO: &str = "data:image/png;base64,AAAA";

fn linked(id: &str, name: &str, contact: &str) -> CoreChatParticipant {
    CoreChatParticipant {
        contact_id: Some(contact.into()),
        ..person(id, name, false)
    }
}

fn photos() -> Photos<'static> {
    Photos::from([("anna", PHOTO), ("bo", "data:image/png;base64,BBBB")])
}

fn names(faces: &[Face]) -> Vec<(&str, bool)> {
    faces
        .iter()
        .map(|face| (face.name.as_str(), face.photo.is_some()))
        .collect()
}

#[test]
fn a_one_to_one_thread_shows_the_other_persons_photo() {
    let mut talk = chat("a", "Anna", NOW, &[("me", "Me", true)]);
    talk.participants.push(linked("p1", "Anna", "anna"));
    assert_eq!(names(&thread_faces(&talk, &photos())), [("Anna", true)]);
    assert_eq!(
        thread_faces(&talk, &photos())[0].photo.as_deref(),
        Some(PHOTO)
    );

    // A contact with no photo, one not shown, and no contact at all.
    talk.participants[1].contact_id = Some("cleo".into());
    assert!(thread_faces(&talk, &photos()).is_empty());
    assert!(thread_faces(&talk, &Photos::new()).is_empty());
    talk.participants[1].contact_id = None;
    assert!(thread_faces(&talk, &photos()).is_empty());
    let rows = list(
        &[&talk],
        &HashMap::new(),
        &HashMap::new(),
        &photos(),
        "",
        "recent",
        date(2026, 12, 7),
    );
    assert!(rows[0].faces.is_empty());
}

#[test]
fn with_nobody_marked_as_you_the_linked_one_of_two_is_the_other() {
    let mut talk = chat("a", "Anna", NOW, &[("p2", "Someone", false)]);
    talk.participants.push(linked("p1", "Anna", "anna"));
    assert_eq!(names(&thread_faces(&talk, &photos())), [("Anna", true)]);
}

#[test]
fn a_group_shows_two_faces_led_by_those_with_photos() {
    let mut group = chat(
        "g",
        "Walk",
        NOW,
        &[
            ("me", "Me", true),
            ("p1", "Cleo", false),
            ("p2", "Dan", false),
        ],
    );
    group.participants.push(linked("p3", "Bo", "bo"));
    assert_eq!(
        names(&thread_faces(&group, &photos())),
        [("Bo", true), ("Cleo", false)]
    );
    group.participants.pop();
    assert!(thread_faces(&group, &photos()).is_empty());
}

#[test]
fn a_merged_thread_takes_a_link_made_in_either_conversation() {
    let kept = chat(
        "a",
        "Anna",
        NOW,
        &[("me", "Me", true), ("p1", "Anna", false)],
    );
    let mut texts = chat("b", "07700 900123", NOW, &[("me", "Me", true)]);
    texts.merged_into = Some("a".into());
    texts.participants.push(CoreChatParticipant {
        same_as: Some("a/p1".into()),
        ..linked("p1", "Nana", "anna")
    });
    texts.participants[0].same_as = Some("a/me".into());
    let threads = sealbook_core::chat_threads(&[&kept, &texts]);
    assert_eq!(threads.len(), 1);
    assert_eq!(
        names(&thread_faces(&threads[0].conversation, &photos())),
        [("Anna", true)]
    );
}

#[test]
fn a_face_leads_each_run_of_someone_elses_messages() {
    let mut talk = chat("a", "Anna", NOW, &[("me", "Me", true)]);
    talk.participants.push(linked("p1", "Anna", "anna"));
    let messages = [
        message(1, "2026-12-06T09:00:00", "p1", "one"),
        message(2, "2026-12-06T09:01:00", "p1", "two"),
        message(3, "2026-12-06T09:02:00", "me", "mine"),
        CoreChatMessage {
            kind: CoreChatMessageKind::System,
            ..message(4, "2026-12-06T09:03:00", "p1", "joined")
        },
        message(5, "2026-12-06T09:04:00", "p1", "three"),
        message(6, "2026-12-07T09:00:00", "p1", "next day"),
    ];
    let rows = thread(
        &messages,
        0..6,
        &talk,
        &[],
        &HashMap::new(),
        &photos(),
        None,
    );
    let faced: Vec<bool> = rows.iter().map(|row| row.face.is_some()).collect();
    assert_eq!(faced, [true, false, false, false, true, true]);
    assert_eq!(rows[0].face.as_ref().unwrap().photo.as_deref(), Some(PHOTO));
    // Names stay for groups.
    assert!(rows.iter().all(|row| row.sender.is_empty()));
}

#[test]
fn a_csv_review_says_which_files_and_chats_are_missing() {
    let text = "Time,Text,Path,Has media\n\
        2024-01-13T10:00:00Z,,a.jpg,yes\n\
        2024-01-13T10:01:00Z,,,yes\n\
        2024-01-13T10:02:00Z,hi,,no\n";
    let mapping = chat_csv_headers(text);
    let mut read = ExportRead {
        import: chat_csv_parse(text, &mapping, "Anna", true).unwrap(),
        csv: Some(CsvRead {
            mapping,
            from_folder: true,
            left_out: Vec::new(),
        }),
        media_found: 1,
        media_missing: 0,
    };
    let unnamed = "1 message(s) are marked as having media but name no file.";
    assert_eq!(csv_notes(&read), [unnamed]);
    let left_out = |read: &mut ExportRead, names: &[&str]| {
        read.csv.as_mut().unwrap().left_out = names.iter().map(|name| name.to_string()).collect();
        csv_notes(read).pop().unwrap()
    };
    assert!(left_out(&mut read, &["A", "B"]).ends_with(": A, B."));
    assert!(left_out(&mut read, &["A", "B", "C", "D", "E"]).ends_with(": A, B, C and 2 more."));
    read.csv = None;
    assert!(csv_notes(&read).is_empty());
}

#[test]
fn a_window_is_only_topped_up_when_a_deletion_leaves_little_of_it() {
    assert_eq!(window_left(500, 200..390), 200..390);
    assert_eq!(window_left(500, 200..250), 50..250);
    assert_eq!(window_left(30, 0..30), 0..30);
    assert_eq!(window_left(0, 0..0), 0..0);
}
