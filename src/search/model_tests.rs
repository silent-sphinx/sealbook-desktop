use sealbook_core::{
    address_book_parse, bookmark_collection_parse, bookmark_parse, calendar_parse, contact_parse,
    event_parse, note_parse, notebook_parse, settings_parse, settings_with_feature,
    task_list_parse, task_parse, CoreContact,
};
use serde_json::{json, Value};

use super::*;

fn made<T>(parse: fn(&str, &str) -> T, id: &str, payload: Value) -> T {
    parse(id, &payload.to_string())
}

fn found(inputs: &LiveView, settings: &CoreAccountSettings, query: &str) -> Vec<String> {
    build_index(inputs, settings)
        .search(query, 10)
        .into_iter()
        .map(|hit| hit.id)
        .collect()
}

#[test]
fn core_search_matches_the_shared_fixture() {
    let path = "../sealbook/crates/sealbook-protocol/fixtures/payloads/vault-search.json";
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let list = |key: &str| fixture[key].as_array().unwrap().clone();
    let text = |value: &Value| value.as_str().unwrap().to_string();
    let kind = |value: &Value| match value.as_str().unwrap() {
        "event" => CoreSearchKind::Event,
        "note" => CoreSearchKind::Note,
        "bookmark" => CoreSearchKind::Bookmark,
        "task" => CoreSearchKind::Task,
        "file" => CoreSearchKind::File,
        "chat" => CoreSearchKind::Chat,
        other => panic!("unexpected kind {other}"),
    };
    let contacts: Vec<CoreContactSource> = list("contacts")
        .iter()
        .map(|entry| CoreContactSource {
            id: text(&entry["id"]),
            raw: text(&entry["raw"]),
        })
        .collect();
    let sources: Vec<CoreSearchSource> = list("sources")
        .iter()
        .map(|entry| CoreSearchSource {
            kind: kind(&entry["kind"]),
            id: text(&entry["id"]),
            raw: text(&entry["raw"]),
        })
        .collect();
    let containers: Vec<CoreSearchContainer> = list("containers")
        .iter()
        .map(|entry| CoreSearchContainer {
            kind: kind(&entry["kind"]),
            id: text(&entry["id"]),
            name: text(&entry["name"]),
        })
        .collect();

    let index = VaultIndex::new(&contacts, &[], &sources, &containers);
    for query in list("queries") {
        let per_kind = u32::try_from(query["per_kind"].as_u64().unwrap()).unwrap();
        let found: Vec<_> = index
            .search(query["query"].as_str().unwrap(), per_kind)
            .into_iter()
            .map(|hit| (hit.id, hit.title, hit.context, hit.snippet))
            .collect();
        let optional = |value: &Value| value.as_str().map(str::to_string);
        let wanted: Vec<_> = query["hits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|hit| {
                (
                    text(&hit["id"]),
                    text(&hit["title"]),
                    optional(&hit["context"]),
                    optional(&hit["snippet"]),
                )
            })
            .collect();
        assert_eq!(found, wanted, "{}", query["case"]);
    }
}

#[test]
fn finished_tasks_and_archived_calendars_are_left_out_but_hidden_collections_are_not() {
    let open = made(task_parse, "open", json!({"title": "Lunch open"}));
    let done = made(
        task_parse,
        "done",
        json!({"title": "Lunch done", "done": true}),
    );
    let old = made(
        calendar_parse,
        "old",
        json!({"name": "Old", "archived": true}),
    );
    let kept = made(
        event_parse,
        "kept",
        json!({"title": "Lunch", "start": "2026-11-10T12:00:00Z"}),
    );
    let gone = made(
        event_parse,
        "gone",
        json!({"title": "Lunch", "start": "2026-11-10T12:00:00Z", "calendarId": "old"}),
    );
    let top = made(
        bookmark_collection_parse,
        "top",
        json!({"name": "Top", "hideFromAll": true}),
    );
    let child = made(
        bookmark_collection_parse,
        "child",
        json!({"name": "Child", "parentId": "top"}),
    );
    let nested = made(
        bookmark_parse,
        "nested",
        json!({"url": "https://a.example", "title": "Lunch spots", "collectionId": "child"}),
    );
    let inputs = LiveView {
        tasks: vec![&open, &done],
        calendars: vec![&old],
        events: vec![&kept, &gone],
        collections: vec![&top, &child],
        bookmarks: vec![&nested],
        ..Default::default()
    };

    assert_eq!(
        found(&inputs, &settings_parse(""), "lunch"),
        ["kept", "nested", "open"]
    );
}

#[test]
fn whatever_sits_in_or_under_an_archived_container_is_left_out() {
    let books = [
        made(
            notebook_parse,
            "old",
            json!({"name": "Old", "archived": true}),
        ),
        made(
            notebook_parse,
            "under",
            json!({"name": "Under", "parentId": "old"}),
        ),
        made(notebook_parse, "live", json!({"name": "Live"})),
    ];
    let notes = ["old", "under", "live"].map(|book| {
        made(
            note_parse,
            &format!("n-{book}"),
            json!({"title": "Lunch plan", "notebookId": book}),
        )
    });
    let lists = [
        made(
            task_list_parse,
            "l-old",
            json!({"name": "Old", "archived": true}),
        ),
        made(
            task_list_parse,
            "l-sub",
            json!({"name": "Sub", "parentId": "l-old"}),
        ),
    ];
    let tasks = ["l-old", "l-sub"].map(|list| {
        made(
            task_parse,
            &format!("t-{list}"),
            json!({"title": "Lunch task", "taskListId": list}),
        )
    });
    let shelf = made(
        bookmark_collection_parse,
        "c-old",
        json!({"name": "Old", "archived": true}),
    );
    let bookmark = made(
        bookmark_parse,
        "b-old",
        json!({"url": "https://a.example", "title": "Lunch spots", "collectionId": "c-old"}),
    );
    let inputs = LiveView {
        notebooks: books.iter().collect(),
        notes: notes.iter().collect(),
        task_lists: lists.iter().collect(),
        tasks: tasks.iter().collect(),
        collections: vec![&shelf],
        bookmarks: vec![&bookmark],
        ..Default::default()
    };

    assert_eq!(found(&inputs, &settings_parse(""), "lunch"), ["n-live"]);
}

#[test]
fn archived_contacts_and_contacts_in_archived_books_are_left_out() {
    let shelf = made(
        address_book_parse,
        "shelf",
        json!({"name": "Shelf", "archived": true}),
    );
    let card = |id: &str, draft: fn(&mut CoreContact)| {
        let mut contact = made(
            contact_parse,
            id,
            json!({"@type": "Card", "version": "1.0", "name": {"full": "Lunch"}}),
        );
        draft(&mut contact);
        contact
    };
    let cards = [
        card("live", |_| {}),
        card("archived", |contact| contact.archived = true),
        card("shelved", |contact| {
            contact.address_book_id = "shelf".into()
        }),
    ];
    let inputs = LiveView {
        books: vec![&shelf],
        contacts: cards.iter().collect(),
        ..Default::default()
    };

    assert_eq!(found(&inputs, &settings_parse(""), "lunch"), ["live"]);
}

#[test]
fn a_disabled_feature_is_not_searched() {
    let note = made(note_parse, "n", json!({"title": "Lunch"}));
    let task = made(task_parse, "t", json!({"title": "Lunch"}));
    let inputs = LiveView {
        notes: vec![&note],
        tasks: vec![&task],
        ..Default::default()
    };
    let settings = settings_parse("");
    assert_eq!(found(&inputs, &settings, "lunch"), ["n", "t"]);

    let off = settings_with_feature(&settings, "notes", false);
    assert_eq!(found(&inputs, &off, "lunch"), ["t"]);
}

fn hit(kind: CoreSearchKind, id: &str, context: Option<&str>) -> CoreSearchHit {
    CoreSearchHit {
        kind,
        id: id.into(),
        title: id.into(),
        context: context.map(Into::into),
        snippet: None,
    }
}

#[test]
fn each_group_is_headed_once_and_an_event_shows_its_date() {
    let hits = [
        hit(CoreSearchKind::Event, "e1", Some("Work")),
        hit(CoreSearchKind::Event, "e2", Some("Work")),
        hit(CoreSearchKind::Note, "n", Some("Kitchen")),
    ];
    let rows = rows(&hits, "", |id| {
        (id == "e1").then(|| "10 Nov 2026".to_string())
    });
    let shown: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| (row.heading, row.detail.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Calendar", "10 Nov 2026"),
            ("", "Work"),
            ("Notes", "Kitchen")
        ]
    );
}

#[test]
fn the_highlight_wraps_at_both_ends() {
    assert_eq!(step(0, 3, 1), 1);
    assert_eq!(step(2, 3, 1), 0);
    assert_eq!(step(0, 3, -1), 2);
    assert_eq!(step(0, 0, 1), 0);
}

#[test]
fn a_match_is_marked_whatever_its_case_and_accents() {
    let split = |text: &str, query: &str| {
        let line = mark(text, query);
        assert_eq!(format!("{}{}{}", line.lead, line.hit, line.rest), text);
        (line.lead, line.hit)
    };
    let marked = |lead: &str, hit: &str| (lead.to_string(), hit.to_string());
    assert_eq!(split("Owen Marsh", "mar"), marked("Owen ", "Mar"));
    assert_eq!(
        split("Caf\u{e9} Zo\u{eb}", "zoe"),
        marked("Caf\u{e9} ", "Zo\u{eb}")
    );
    // A letter and its accent stored apart.
    assert_eq!(
        split("Cafe\u{301} bar", "bar"),
        marked("Cafe\u{301} ", "bar")
    );
    assert_eq!(split("Cafe\u{301} bar", "cafe"), marked("", "Cafe\u{301}"));
    assert_eq!(split("\u{130}stanbul", "stan"), marked("\u{130}", "stan"));
    // The word that comes first in the line, not in the query.
    assert_eq!(split("Seminar plan", "plan sem"), marked("", "Sem"));
    // Matched on something the line does not show.
    assert_eq!(split("Staff handbook", "example"), marked("", ""));
    assert_eq!(split("Staff handbook", "  "), marked("", ""));
    assert_eq!(split("", "a"), marked("", ""));
}

#[test]
fn a_match_far_into_a_line_is_left_unmarked() {
    let near = format!("{} end", "a".repeat(MARK_WITHIN - 1));
    let far = format!("{} end", "a".repeat(MARK_WITHIN));
    assert_eq!(mark(&near, "end").hit, "end");
    assert_eq!(mark(&far, "end").hit, "");
}
