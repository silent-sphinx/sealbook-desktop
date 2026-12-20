use sealbook_core::{bookmark_collection_parse, bookmark_parse};

use super::*;
use crate::app::menu::MenuAction;

fn at(id: &str, json: serde_json::Value) -> CoreBookmark {
    bookmark_parse(id, &json.to_string())
}

fn bookmark(id: &str, title: &str, url: &str) -> CoreBookmark {
    at(id, serde_json::json!({"title": title, "url": url}))
}

fn filed(id: &str, home: &str) -> CoreBookmark {
    at(
        id,
        serde_json::json!({"title": id, "url": "https://x.example", "collectionId": home}),
    )
}

fn tagged(id: &str, tags: &[&str]) -> CoreBookmark {
    at(
        id,
        serde_json::json!({"title": id, "url": "https://x.example", "tags": tags}),
    )
}

fn collection(id: &str, name: &str) -> CoreBookmarkCollection {
    bookmark_collection_parse(id, &serde_json::json!({"name": name}).to_string())
}

fn under(id: &str, name: &str, parent: &str) -> CoreBookmarkCollection {
    let mut child = collection(id, name);
    child.parent_id = Some(parent.into());
    child
}

fn archived(id: &str, name: &str) -> CoreBookmarkCollection {
    let mut shelved = collection(id, name);
    shelved.archived = true;
    shelved
}

fn hidden_from_overview(id: &str, name: &str) -> CoreBookmarkCollection {
    let mut quiet = collection(id, name);
    quiet.hide_from_all = true;
    quiet
}

#[derive(Default)]
struct Look<'a> {
    query: &'a str,
    scope: SearchScope,
    tag: Option<&'a str>,
    trashed: &'a [&'a str],
    expanded: &'a [&'a str],
    sort: CoreBookmarkSort,
}

fn look(
    bookmarks: &[CoreBookmark],
    collections: &[CoreBookmarkCollection],
    view: &BookmarkView,
    look: Look,
) -> Snapshot {
    let bookmarks: Vec<&CoreBookmark> = bookmarks.iter().collect();
    let collections: Vec<&CoreBookmarkCollection> = collections.iter().collect();
    let hidden = look.trashed.iter().map(|id| id.to_string()).collect();
    let expanded = look.expanded.iter().map(|id| id.to_string()).collect();
    build(&Inputs {
        bookmarks: &bookmarks,
        collections: &collections,
        hidden: &hidden,
        trash: &[],
        view,
        expanded: &expanded,
        query: look.query,
        scope: look.scope,
        tag: look.tag,
        sort: look.sort,
    })
}

fn by_title() -> Look<'static> {
    Look {
        sort: CoreBookmarkSort::TitleAsc,
        ..Look::default()
    }
}

fn titles(snapshot: &Snapshot) -> Vec<&str> {
    snapshot.rows.iter().map(|row| row.title.as_str()).collect()
}

fn names(rows: &[CollectionData]) -> Vec<(&str, i32)> {
    rows.iter()
        .map(|entry| (entry.name.as_str(), entry.depth))
        .collect()
}

fn viewing(id: &str) -> BookmarkView {
    BookmarkView::Collection(id.into())
}

#[test]
fn host_drops_www_port_credentials_and_path() {
    assert_eq!(host("https://www.example.com/a?b=1"), "example.com");
    assert_eq!(host("http://user:pw@Example.org:8080/x"), "Example.org");
    assert_eq!(host("example.net/page"), "example.net");
}

#[test]
fn a_search_matches_title_address_tags_and_notes() {
    let item = at(
        "b",
        serde_json::json!({
            "title": "Plants", "url": "https://garden.example", "tags": ["leaf"], "notes": "Use rainwater",
        }),
    );
    for hit in ["plant", "GARDEN", "lea", "rain", "  "] {
        assert!(matches(&item, hit), "{hit}");
    }
    assert!(!matches(&item, "zebra"));
}

#[test]
fn all_leaves_out_hidden_and_archived_collections_and_what_is_under_them() {
    let collections = [
        hidden_from_overview("q", "Quiet"),
        under("u", "Under", "q"),
        archived("s", "Shelved"),
    ];
    let items = [
        filed("shown", ""),
        filed("a", "q"),
        filed("b", "u"),
        filed("c", "s"),
    ];
    let snapshot = look(&items, &collections, &BookmarkView::All, by_title());
    assert_eq!(titles(&snapshot), ["shown"]);
    assert_eq!(snapshot.all_count, 1);
    let quiet = snapshot.collections.iter().find(|e| e.id == "q").unwrap();
    assert!(quiet.hidden && quiet.dimmed);
    assert!(snapshot.collections.iter().all(|e| e.id != "s"));
    assert_eq!(snapshot.archived_collections.len(), 1);

    let opened = look(
        &items,
        &collections,
        &viewing("q"),
        Look {
            expanded: &["q"],
            ..by_title()
        },
    );
    assert_eq!(titles(&opened), ["a"]);
    let child = opened.collections.iter().find(|e| e.id == "u").unwrap();
    assert!(
        !child.hidden && child.dimmed,
        "dimmed but not marked itself"
    );
}

#[test]
fn a_search_looks_in_the_collection_or_everywhere_shown_in_all() {
    let collections = [
        collection("w", "Work"),
        hidden_from_overview("q", "Quiet"),
        archived("s", "Shelved"),
    ];
    let items = [
        filed("needle-work", "w"),
        filed("needle-home", ""),
        filed("needle-quiet", "q"),
        filed("needle-shelved", "s"),
    ];
    let here = look(
        &items,
        &collections,
        &viewing("w"),
        Look {
            query: "needle",
            ..by_title()
        },
    );
    assert_eq!(titles(&here), ["needle-work"]);
    let everywhere = look(
        &items,
        &collections,
        &viewing("w"),
        Look {
            query: "needle",
            scope: SearchScope::All,
            ..by_title()
        },
    );
    assert_eq!(titles(&everywhere), ["needle-home", "needle-work"]);
}

#[test]
fn a_search_never_reaches_an_archived_collection() {
    let collections = [archived("s", "Shelved")];
    let items = [filed("Needle", "s")];
    let open = look(&items, &collections, &viewing("s"), by_title());
    assert_eq!(titles(&open), ["Needle"]);
    assert!(open.collection_archived);
    let searched = look(
        &items,
        &collections,
        &viewing("s"),
        Look {
            query: "needle",
            ..by_title()
        },
    );
    assert!(searched.rows.is_empty());
    assert_eq!(searched.empty_text, "No bookmarks match that search.");
}

#[test]
fn tags_filter_and_the_menu_counts_them_skipping_archived_bookmarks() {
    let collections = [archived("s", "Shelved")];
    let items = [
        tagged("A", &["Rust", "web"]),
        tagged("B", &["rust"]),
        at(
            "c",
            serde_json::json!({"title": "C", "url": "https://c.example", "tags": ["old"], "collectionId": "s"}),
        ),
    ];
    let all = look(&items, &collections, &BookmarkView::All, by_title());
    assert_eq!(all.tags, [("Rust".to_string(), 2), ("web".to_string(), 1)]);
    let filtered = look(
        &items,
        &collections,
        &BookmarkView::All,
        Look {
            tag: Some("RUST"),
            ..by_title()
        },
    );
    assert_eq!(titles(&filtered), ["A", "B"]);
}

#[test]
fn sorting_follows_the_chosen_order() {
    let items = [
        bookmark("1", "Beta", "https://zed.example"),
        bookmark("2", "Alpha", "https://www.mid.example"),
        bookmark("3", "Gamma", "https://aaa.example"),
    ];
    let sorted = |sort| {
        let snapshot = look(
            &items,
            &[],
            &BookmarkView::All,
            Look {
                sort,
                ..Look::default()
            },
        );
        snapshot
            .rows
            .into_iter()
            .map(|row| row.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sorted(CoreBookmarkSort::TitleAsc),
        ["Alpha", "Beta", "Gamma"]
    );
    assert_eq!(
        sorted(CoreBookmarkSort::TitleDesc),
        ["Gamma", "Beta", "Alpha"]
    );
    assert_eq!(sorted(CoreBookmarkSort::Site), ["Gamma", "Alpha", "Beta"]);
}

#[test]
fn every_sort_has_a_key_that_reads_back() {
    for (sort, key, _) in SORTS {
        assert_eq!(sort_key(sort), key);
        assert_eq!(sort_from_key(key), sort);
    }
    assert_eq!(sort_from_key("nonsense"), CoreBookmarkSort::Updated);
}

#[test]
fn the_sidebar_lists_subcollections_of_expanded_collections_only() {
    let collections = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        under("d", "Deep", "s"),
        collection("p", "Play"),
        under("g", "Games", "p"),
    ];
    let default = DEFAULT_BOOKMARK_COLLECTION_NAME;
    let closed = look(&[], &collections, &BookmarkView::All, by_title());
    assert_eq!(
        names(&closed.collections),
        [(default, 0), ("Play", 0), ("Work", 0)]
    );
    let open = look(
        &[],
        &collections,
        &BookmarkView::All,
        Look {
            expanded: &["w", "s"],
            ..by_title()
        },
    );
    assert_eq!(
        names(&open.collections),
        [
            (default, 0),
            ("Play", 0),
            ("Work", 0),
            ("Sub", 1),
            ("Deep", 2)
        ]
    );
    // An expanded collection under a closed one stays out of sight.
    let under_closed = look(
        &[],
        &collections,
        &BookmarkView::All,
        Look {
            expanded: &["s"],
            ..by_title()
        },
    );
    assert_eq!(names(&under_closed.collections), names(&closed.collections));
}

#[test]
fn the_way_to_a_collection_is_it_and_everything_above_it() {
    let collections = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        under("d", "Deep", "s"),
    ];
    let refs: Vec<&CoreBookmarkCollection> = collections.iter().collect();
    let mut path = path_to(&refs, "d");
    path.sort();
    assert_eq!(path, ["d", "s", "w"]);
}

#[test]
fn only_collections_with_live_subcollections_can_expand() {
    let mut shelved = under("a", "Shelved", "p");
    shelved.archived = true;
    let collections = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        collection("p", "Play"),
        shelved,
        collection("e", "Empty"),
    ];
    let snapshot = look(
        &[],
        &collections,
        &BookmarkView::All,
        Look {
            expanded: &["w", "e"],
            ..by_title()
        },
    );
    let flags = |id: &str| {
        let entry = snapshot.collections.iter().find(|e| e.id == id).unwrap();
        (entry.has_children, entry.expanded)
    };
    assert_eq!(flags("w"), (true, true));
    assert_eq!(flags("s"), (false, false));
    assert_eq!(flags("p"), (false, false), "only an archived child");
    assert_eq!(flags("e"), (false, false), "expanded with nothing to show");
}

#[test]
fn nested_collections_wear_their_roots_tone() {
    let mut root = collection("w", "Work");
    root.color = Some("#123456".into());
    let snapshot = look(
        &[filed("a", "s")],
        &[root, under("s", "Sub", "w")],
        &viewing("s"),
        Look {
            expanded: &["w"],
            ..by_title()
        },
    );
    assert_eq!(snapshot.rows[0].tone, "#123456");
    let sub = snapshot.collections.iter().find(|e| e.id == "s").unwrap();
    assert_eq!(sub.tone, "#123456");
}

#[test]
fn only_the_topmost_archived_collections_are_listed() {
    let mut child = under("c", "Child", "s");
    child.archived = true;
    let snapshot = look(
        &[],
        &[archived("s", "Shelved"), child],
        &BookmarkView::All,
        by_title(),
    );
    assert_eq!(names(&snapshot.archived_collections), [("Shelved", 0)]);
}

#[test]
fn cards_show_top_level_collections_only_on_an_unfiltered_all() {
    let collections = [collection("w", "Work"), under("s", "Sub", "w")];
    let items = [tagged("a", &["x"])];
    let all = look(&items, &collections, &BookmarkView::All, by_title());
    assert_eq!(
        names(&all.cards),
        [(DEFAULT_BOOKMARK_COLLECTION_NAME, 0), ("Work", 0)]
    );
    for filter in [
        Look {
            query: "a",
            ..by_title()
        },
        Look {
            tag: Some("x"),
            ..by_title()
        },
    ] {
        assert!(look(&items, &collections, &BookmarkView::All, filter)
            .cards
            .is_empty());
    }
    assert!(look(&items, &collections, &viewing("s"), by_title())
        .cards
        .is_empty());
}

#[test]
fn a_collection_shows_its_subcollections_as_cards() {
    let mut shelved = under("a", "Shelved", "w");
    shelved.archived = true;
    let collections = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        under("d", "Deep", "s"),
        under("q", "Quiet", "w"),
        shelved,
    ];
    let mut quiet = collections[3].clone();
    quiet.hide_from_all = true;
    let collections = [
        collections[0].clone(),
        collections[1].clone(),
        collections[2].clone(),
        quiet,
        collections[4].clone(),
    ];
    let items = [filed("in-sub", "s")];
    let work = look(&items, &collections, &viewing("w"), by_title());
    assert_eq!(names(&work.cards), [("Quiet", 0), ("Sub", 0)]);
    assert_eq!(work.cards[1].count, 1);
    assert!(work.cards[0].dimmed);
    let searched = look(
        &items,
        &collections,
        &viewing("w"),
        Look {
            query: "in",
            ..by_title()
        },
    );
    assert!(searched.cards.is_empty());

    // Inside an archived collection its archived subcollections are still reachable.
    let opened = look(&[], &collections, &viewing("a"), by_title());
    assert!(opened.cards.is_empty());
    let mut box_ = archived("b", "Box");
    let inner = under("i", "Inner", "b");
    box_.archived = true;
    let boxed = look(&[], &[box_, inner], &viewing("b"), by_title());
    assert_eq!(names(&boxed.cards), [("Inner", 0)]);
}

#[test]
fn cards_leave_out_hidden_and_archived_collections() {
    let collections = [
        collection("w", "Work"),
        hidden_from_overview("q", "Quiet"),
        archived("s", "Shelved"),
    ];
    let all = look(&[], &collections, &BookmarkView::All, by_title());
    assert_eq!(
        names(&all.cards),
        [(DEFAULT_BOOKMARK_COLLECTION_NAME, 0), ("Work", 0)]
    );
}

#[test]
fn trashed_bookmarks_and_collections_are_left_out() {
    let items = [
        bookmark("a", "Kept", "https://a.example"),
        bookmark("b", "Gone", "https://b.example"),
    ];
    let snapshot = look(
        &items,
        &[],
        &BookmarkView::All,
        Look {
            trashed: &["b"],
            ..by_title()
        },
    );
    assert_eq!(titles(&snapshot), ["Kept"]);
}

#[test]
fn the_trash_view_names_what_is_in_it() {
    let items = [bookmark("a", "Gone", "https://a.example")];
    let work = collection("w", "Work");
    let bookmarks: Vec<&CoreBookmark> = items.iter().collect();
    let trash = [
        TrashItem {
            id: "a".into(),
            days_left: Some(1),
            contained: 0,
        },
        TrashItem {
            id: "w".into(),
            days_left: Some(30),
            contained: 2,
        },
    ];
    let hidden: HashSet<String> = ["a".to_string(), "w".to_string()].into();
    let snapshot = build(&Inputs {
        bookmarks: &bookmarks,
        collections: &[&work],
        hidden: &hidden,
        trash: &trash,
        view: &BookmarkView::Trash,
        expanded: &HashSet::new(),
        query: "",
        scope: SearchScope::Collection,
        tag: None,
        sort: CoreBookmarkSort::Updated,
    });
    assert_eq!(snapshot.trash_count, 2);
    assert_eq!(snapshot.trash[0].title, "Gone");
    assert!(!snapshot.trash[0].is_collection);
    assert!(snapshot.trash[1].is_collection);
    assert!(snapshot.trash[1].detail.contains("2 items inside"));
    assert!(snapshot.rows.is_empty());
}

#[test]
fn a_collection_cannot_move_into_itself_and_the_default_stays_put() {
    let items = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        collection("p", "Play"),
    ];
    let refs: Vec<&CoreBookmarkCollection> = items.iter().collect();
    assert!(can_move_collection(&refs, "s", Some("p")));
    assert!(can_move_collection(&refs, "s", None));
    assert!(!can_move_collection(&refs, "w", Some("w")));
    assert!(!can_move_collection(&refs, "w", Some("s")));
    let default = default_bookmark_collection_id();
    assert!(!can_move_collection(&refs, &default, Some("w")));
}

#[test]
fn leaving_the_viewed_collection_goes_to_its_parent() {
    let items = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        under("d", "Deep", "s"),
    ];
    let refs: Vec<&CoreBookmarkCollection> = items.iter().collect();
    assert_eq!(view_after_leaving(&refs, &viewing("d"), "s"), viewing("w"));
    assert_eq!(
        view_after_leaving(&refs, &viewing("w"), "w"),
        BookmarkView::All
    );
    assert_eq!(view_after_leaving(&refs, &viewing("w"), "s"), viewing("w"));
}

#[test]
fn targets_are_the_live_collections_in_tree_order_with_the_default() {
    let items = [
        collection("w", "Work"),
        under("s", "Sub", "w"),
        archived("a", "Old"),
    ];
    let refs: Vec<&CoreBookmarkCollection> = items.iter().collect();
    let found = targets(&refs, &HashSet::new());
    let listed: Vec<(&str, i32)> = found.iter().map(|t| (t.name.as_str(), t.depth)).collect();
    assert_eq!(
        listed,
        [
            (DEFAULT_BOOKMARK_COLLECTION_NAME, 0),
            ("Work", 0),
            ("Sub", 1)
        ]
    );
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn typed_tags_split_on_commas_and_take_the_known_spelling() {
    let history = strings(&["Rust", "Web"]);
    let tags = add_tags(&strings(&["Reading"]), "rust, new , reading", &history);
    assert_eq!(tags, ["Reading", "Rust", "new"]);
}

#[test]
fn suggestions_match_what_is_typed_and_skip_what_is_added() {
    let history = strings(&["Rust", "Rustacean", "Web"]);
    assert_eq!(
        suggest_tags(&strings(&["rust"]), "rus", &history),
        ["Rustacean"]
    );
    assert!(suggest_tags(&[], " ", &history).is_empty());
}

#[test]
fn bulk_edits_write_only_what_changes_and_skip_newer_bookmarks() {
    let has = tagged("a", &["Rust"]);
    let lacks = tagged("b", &[]);
    let mut newer = tagged("c", &[]);
    newer.readable = false;
    let picked = [has, lacks, newer];

    let (drafts, skipped) = plan_bulk(picked.iter(), &BulkEdit::AddTag("rust".into()));
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].0, "b");
    assert_eq!(skipped, 1);

    let (drafts, skipped) = plan_bulk(picked.iter(), &BulkEdit::RemoveTag("RUST".into()));
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].0, "a");
    assert!(drafts[0].1.tags.is_empty());
    assert_eq!(
        skipped, 0,
        "a newer bookmark with nothing to change is not counted"
    );

    let (drafts, _) = plan_bulk(
        picked.iter(),
        &BulkEdit::MoveTo(default_bookmark_collection_id()),
    );
    assert!(drafts.is_empty());
    let (drafts, skipped) = plan_bulk(picked.iter(), &BulkEdit::MoveTo("w".into()));
    assert_eq!((drafts.len(), skipped), (2, 1));
}

#[test]
fn only_web_addresses_can_be_saved() {
    assert_eq!(
        checked_url(" example.com/a ").unwrap(),
        "https://example.com/a"
    );
    assert!(checked_url("javascript:alert(1)").is_err());
    assert!(checked_url("file:///etc/passwd").is_err());
    assert!(checked_url("  ").is_err());
}

#[test]
fn the_form_edits_the_fields_it_owns_and_keeps_the_rest() {
    let stored = at(
        "b",
        serde_json::json!({
            "title": "Old", "url": "https://old.example", "tags": ["x"],
            "createdAt": "2026-01-01T00:00:00Z",
        }),
    );
    let data = detail(&stored);
    let untouched = Form {
        title: data.title.clone(),
        url: data.url.clone(),
        notes: data.notes.clone(),
        tags: data.tags.clone(),
        collection_id: data.collection_id.clone(),
    };
    assert_eq!(apply_form(&stored, &untouched).unwrap(), stored.draft());
    let edited = Form {
        title: " New ".into(),
        url: "new.example".into(),
        notes: "Body\n".into(),
        tags: strings(&["a", "b", "A"]),
        collection_id: "c".into(),
    };
    let draft = apply_form(&stored, &edited).unwrap();
    assert_eq!(draft.title, "New");
    assert_eq!(draft.url, "https://new.example");
    assert_eq!(draft.notes, "Body");
    assert_eq!(draft.tags, ["a", "b"]);
    assert_eq!(draft.collection_id, "c");
    assert_eq!(draft.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    let made = new_draft(&edited).unwrap();
    assert_eq!(made.url, "https://new.example");
    assert_eq!(made.raw, None);
    let bad = Form {
        url: "ftp://x".into(),
        ..edited
    };
    assert!(apply_form(&stored, &bad).is_err());
    assert!(new_draft(&bad).is_err());
}

#[test]
fn view_keys_round_trip() {
    for view in [BookmarkView::All, BookmarkView::Trash, viewing("x")] {
        assert_eq!(BookmarkView::from_key(&view.key()), view);
    }
}

#[test]
fn the_collection_menu_depends_on_what_the_collection_is() {
    use CollectionAction as Action;
    let kinds = |collection: Option<&CoreBookmarkCollection>, id: &str, archived| {
        collection_actions(collection, id, archived)
            .into_iter()
            .map(|(action, _)| action)
            .collect::<Vec<_>>()
    };
    let root = collection("w", "Work");
    assert!(kinds(Some(&root), "w", false).contains(&Action::Colour));
    let nested = under("s", "Sub", "w");
    assert!(!kinds(Some(&nested), "s", false).contains(&Action::Colour));
    let default = default_bookmark_collection_id();
    let protected = kinds(None, &default, false);
    assert!(!protected.contains(&Action::Delete) && !protected.contains(&Action::Archive));
    assert_eq!(
        kinds(Some(&root), "w", true),
        [Action::Restore, Action::Delete]
    );
}

#[test]
fn rows_name_their_collection_when_the_list_mixes_collections() {
    let collections = [collection("w", "Work")];
    let items = [at(
        "a",
        serde_json::json!({"title": "A", "url": "https://a.example", "tags": ["x"], "collectionId": "w"}),
    )];
    let all = look(&items, &collections, &BookmarkView::All, by_title());
    assert_eq!(all.rows[0].detail, "Work  \u{b7}  a.example");
    assert_eq!(all.rows[0].tags, "x");
    let inside = look(&items, &collections, &viewing("w"), by_title());
    assert_eq!(inside.rows[0].detail, "a.example");
    let everywhere = look(
        &items,
        &collections,
        &viewing("w"),
        Look {
            query: "a",
            scope: SearchScope::All,
            ..by_title()
        },
    );
    assert_eq!(everywhere.rows[0].detail, all.rows[0].detail);
}

#[test]
fn a_search_titles_the_list_with_what_was_searched_for() {
    let collections = [collection("w", "Work")];
    let searching = |view: &BookmarkView, scope| {
        look(
            &[],
            &collections,
            view,
            Look {
                query: " pots ",
                scope,
                ..by_title()
            },
        )
    };
    assert_eq!(
        searching(&BookmarkView::All, SearchScope::Collection).title,
        "Results for \u{201c}pots\u{201d}"
    );
    assert_eq!(
        searching(&viewing("w"), SearchScope::Collection).title,
        "Results for \u{201c}pots\u{201d} in Work"
    );
    assert_eq!(
        searching(&viewing("w"), SearchScope::All).title,
        "Results for \u{201c}pots\u{201d}"
    );
    assert_eq!(
        look(&[], &collections, &viewing("w"), by_title()).title,
        "Work"
    );
    for scope in [SearchScope::Collection, SearchScope::All] {
        assert_eq!(searching(&viewing("w"), scope).search_place, "Work");
        assert_eq!(searching(&BookmarkView::All, scope).search_place, "");
    }
}

#[test]
fn a_row_shows_where_a_search_found_it_when_nothing_else_does() {
    let notes = "First line.\n\nSoak the seeds overnight before you sow them in spring.";
    let item = |title: &str| {
        at(
            title,
            serde_json::json!({
                "title": title, "url": "https://garden.example/guides/sowing", "tags": ["veg"], "notes": notes,
            }),
        )
    };
    let snippet = |query: &str, title: &str| {
        look(
            &[item(title)],
            &[],
            &BookmarkView::All,
            Look {
                query,
                ..by_title()
            },
        )
        .rows[0]
            .snippet
            .clone()
    };
    assert_eq!(
        snippet("OVERNIGHT", "Seeds"),
        "First line. Soak the seeds overnight before you sow them in spring."
    );
    assert_eq!(
        snippet("guides", "Seeds"),
        "https://garden.example/guides/sowing"
    );
    assert_eq!(snippet("garden", "Seeds"), "", "the host is already shown");
    assert_eq!(snippet("veg", "Seeds"), "", "the tag is already shown");
    assert_eq!(snippet("soak", "Soak"), "", "the title is already shown");
    assert_eq!(
        look(&[item("Seeds")], &[], &BookmarkView::All, by_title()).rows[0].snippet,
        ""
    );
}

#[test]
fn an_excerpt_is_cut_around_the_match_on_character_boundaries() {
    let long = format!("{} needle {}", "\u{e9}".repeat(60), "z".repeat(200));
    let cut = excerpt(&long, "needle").unwrap();
    assert!(cut.starts_with('\u{2026}') && cut.ends_with('\u{2026}'));
    assert!(cut.contains("needle"));
    assert_eq!(cut.chars().count(), 1 + SNIPPET_LEAD + 6 + SNIPPET_TAIL + 1);
    // A capital whose lower case is longer must not shift the match.
    assert_eq!(
        excerpt("\u{130}x Needle", "needle").unwrap(),
        "\u{130}x Needle"
    );
    assert_eq!(excerpt("nothing here", "needle"), None);
}

#[test]
fn an_address_already_saved_is_found_despite_how_it_was_typed() {
    let items = [bookmark("a", "A", "https://example.com/Guide")];
    let found = |url: &str, own: &str| same_address(items.iter(), url, own).map(|e| e.id.as_str());
    for same in [
        "https://example.com/Guide",
        "example.com/Guide",
        " HTTPS://Example.COM/Guide/ ",
    ] {
        assert_eq!(found(same, ""), Some("a"), "{same}");
    }
    for other in [
        "https://example.com/guide",
        "http://example.com/Guide",
        "https://www.example.com/Guide",
        "https://example.com/Guide?page=2",
        "https://example.com",
        "",
    ] {
        assert_eq!(found(other, ""), None, "{other}");
    }
    assert_eq!(found("example.com/Guide", "a"), None, "not its own double");
}

#[test]
fn a_bookmark_row_menu_puts_delete_alone_in_the_removing_section() {
    for picked in [1, 3] {
        let actions = row_actions(picked);
        let (last, _) = actions.last().expect("a menu has entries");
        assert_eq!(*last, RowAction::Delete);
        assert_eq!(last.tone(), Tone::Danger);
        assert!(
            actions[..actions.len() - 1]
                .iter()
                .all(|(action, _)| action.tone() == Tone::Plain
                    && action.section() != Section::Remove)
        );
    }
}

#[test]
fn a_picked_bookmark_row_menu_acts_on_the_whole_selection() {
    let labels: Vec<String> = row_actions(3).into_iter().map(|(_, label)| label).collect();
    assert_eq!(
        labels,
        [
            "Add tag to 3 bookmarks",
            "Remove tag from 3 bookmarks",
            "Delete 3 bookmarks"
        ]
    );
    assert_eq!(row_actions(1)[0].0, RowAction::Edit);
}

#[test]
fn a_tile_takes_its_letter_from_the_site_or_else_the_title() {
    assert_eq!(site_letter("example.org", "Zebra"), "E");
    assert_eq!(site_letter("", "\u{201c}zebra\u{201d} facts"), "Z");
    assert_eq!(site_letter("", "..."), "");
}
