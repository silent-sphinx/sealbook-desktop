use sealbook_core::{task_list_parse, task_parse};

use super::*;

const NOW: &str = "2026-11-25T10:00";

#[test]
fn a_list_menu_protects_the_default_and_limits_an_archived_one() {
    let kinds = |id: &str, archived| -> Vec<ListAction> {
        list_actions(id, archived, false, true)
            .into_iter()
            .map(|(action, _)| action)
            .collect()
    };
    use ListAction as Action;
    assert_eq!(
        kinds(&default_task_list_id(), false),
        [Action::AddSub, Action::Colour, Action::ToggleHidden]
    );
    assert_eq!(kinds("work", true), [Action::Unarchive, Action::Delete]);
}

fn task(id: &str, title: &str) -> CoreTask {
    let raw = serde_json::json!({ "title": title }).to_string();
    task_parse(id, &raw)
}

fn list(id: &str, name: &str) -> CoreTaskList {
    let raw = serde_json::json!({ "name": name }).to_string();
    task_list_parse(id, &raw)
}

fn titles(snapshot: &Snapshot) -> Vec<&str> {
    snapshot.rows.iter().map(|row| row.title.as_str()).collect()
}

fn build_all(tasks: &[CoreTask], lists: &[CoreTaskList], view: &TaskView) -> Snapshot {
    show(tasks, lists, showing(view.clone()))
}

fn showing(view: TaskView) -> Showing {
    Showing {
        view,
        ..Default::default()
    }
}

fn show(tasks: &[CoreTask], lists: &[CoreTaskList], showing: Showing) -> Snapshot {
    let tasks: Vec<&CoreTask> = tasks.iter().collect();
    let lists: Vec<&CoreTaskList> = lists.iter().collect();
    build(&tasks, &lists, &HashSet::new(), &showing, NOW)
}

#[test]
fn a_search_matches_title_tags_and_notes_outside_archived_lists() {
    let found = at("a", serde_json::json!({ "title": "Buy Milk" }));
    let tagged = at("b", serde_json::json!({ "title": "b", "tags": ["milk"] }));
    let noted = at(
        "c",
        serde_json::json!({ "title": "c", "notes": "oat MILK" }),
    );
    let other = at("d", serde_json::json!({ "title": "Bread" }));
    let hidden = at(
        "e",
        serde_json::json!({ "title": "milk hidden", "taskListId": "quiet" }),
    );
    let away = at(
        "f",
        serde_json::json!({ "title": "milk archived", "taskListId": "old" }),
    );
    let quiet = task_list_parse("quiet", r#"{"name":"Quiet","hideFromAll":true}"#);
    let old = task_list_parse("old", r#"{"name":"Old","archived":true}"#);
    let tasks = [&found, &tagged, &noted, &other, &hidden, &away];
    for view in [TaskView::All, TaskView::UpNext] {
        let searching = Showing {
            query: " milk ".into(),
            ..showing(view)
        };
        let snapshot = build(&tasks, &[&quiet, &old], &HashSet::new(), &searching, NOW);
        let mut ids: Vec<&str> = snapshot.rows.iter().map(|row| row.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a", "b", "c", "e"]);
    }
}

#[test]
fn the_all_view_orders_by_due_with_done_tasks_last() {
    let mut later = task("a", "Later");
    later.due_date = Some("2026-12-01".into());
    let mut soon = task("b", "Soon");
    soon.due_date = Some("2026-11-26".into());
    let mut done = task("c", "Done");
    done.done = true;
    let snapshot = build_all(&[later, soon, done], &[], &TaskView::All);
    assert_eq!(titles(&snapshot), ["Soon", "Later", "Done"]);
    assert_eq!((snapshot.open_count, snapshot.completed_count), (2, 1));
    assert_eq!(snapshot.rows[0].due, "Tomorrow");
    // 1 Dec is six days out, so it is named by weekday like the web does.
    assert_eq!(snapshot.rows[1].due, "Tue");
}

#[test]
fn the_trash_lists_only_tasks_and_lists() {
    let root = |id: &str, kind| TrashRoot {
        id: id.into(),
        kind,
        trashed_at: "2026-11-24T10:00:00Z".into(),
        days_left: None,
        contained: 0,
    };
    let roots = [
        root("w", CorePayloadKind::TaskList),
        root("a", CorePayloadKind::Task),
        root("a", CorePayloadKind::Note),
    ];
    let (milk, work) = (task("a", "Milk"), list("w", "Work"));
    let rows = trash_rows(&roots, &[&milk], &[&work]);
    let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
    assert_eq!(titles, ["Work  (list)", "Milk"]);
}

#[test]
fn overdue_is_marked_until_done() {
    let mut late = task("a", "Late");
    late.due_date = Some("2026-11-20T09:00".into());
    let snapshot = build_all(&[late.clone()], &[], &TaskView::All);
    assert!(snapshot.rows[0].overdue);
    late.done = true;
    let snapshot = build_all(&[late], &[], &TaskView::Completed);
    assert!(!snapshot.rows[0].overdue);
}

#[test]
fn subtasks_stay_folded_until_their_parent_is_opened() {
    let parent = task("p", "Parent");
    let mut child = task("c", "Child");
    child.parent_id = Some("p".into());
    let other = task("o", "Other");
    let tasks = [child, other, parent];
    let folded = build_all(&tasks, &[], &TaskView::All);
    assert_eq!(titles(&folded), ["Other", "Parent"]);
    assert!(folded.rows[1].has_children && !folded.rows[1].expanded);
    assert_eq!(folded.rows[1].subtasks, "0/1 subtasks");
    let open = Showing {
        expanded: ["p".to_string()].into(),
        ..showing(TaskView::All)
    };
    let snapshot = show(&tasks, &[], open);
    assert_eq!(titles(&snapshot), ["Other", "Parent", "Child"]);
    assert_eq!(snapshot.rows[2].depth, 1);
}

#[test]
fn a_subtask_whose_parent_is_not_shown_is_a_root() {
    let parent = task("p", "Parent");
    let mut child = task("c", "Child");
    child.done = true;
    child.parent_id = Some("p".into());
    let snapshot = build_all(&[parent, child], &[], &TaskView::Completed);
    assert_eq!(titles(&snapshot), ["Child"]);
    assert_eq!(snapshot.rows[0].depth, 0);
}

#[test]
fn list_view_shows_done_tasks_and_the_list_name() {
    let mut work = task("a", "Report");
    work.task_list_id = "w".into();
    let mut finished = task("b", "Filed");
    finished.task_list_id = "w".into();
    finished.done = true;
    let elsewhere = task("c", "Elsewhere");
    let snapshot = build_all(
        &[work, finished, elsewhere],
        &[list("w", "Work")],
        &TaskView::List("w".into()),
    );
    assert_eq!(titles(&snapshot), ["Report", "Filed"]);
    assert_eq!(snapshot.title, "Work");
    // The list's own view has no need to name it on each row.
    assert_eq!(snapshot.rows[0].list_name, "");
    assert_eq!(snapshot.shown_count, 2);
}

#[test]
fn hidden_and_archived_lists_stay_out_of_open() {
    let mut quiet = task("a", "Quiet");
    quiet.task_list_id = "q".into();
    let mut gone = task("b", "Gone");
    gone.task_list_id = default_task_list_id();
    let mut quiet_list = list("q", "Quiet");
    quiet_list.hide_from_all = true;
    let tasks = [quiet, gone];
    let lists = [quiet_list];
    let task_refs: Vec<&CoreTask> = tasks.iter().collect();
    let list_refs: Vec<&CoreTaskList> = lists.iter().collect();
    let hidden: HashSet<String> = ["b".to_string()].into();
    let snapshot = build(
        &task_refs,
        &list_refs,
        &hidden,
        &showing(TaskView::All),
        NOW,
    );
    assert!(snapshot.rows.is_empty());
    assert_eq!(snapshot.open_count, 0);
}

#[test]
fn sidebar_always_has_the_default_list_and_nests_children() {
    let work = list("w", "Work");
    let mut sub = list("s", "Sub");
    sub.parent_id = Some("w".into());
    let snapshot = build_all(&[], &[sub, work], &TaskView::All);
    let names: Vec<(&str, i32)> = snapshot
        .lists
        .iter()
        .map(|entry| (entry.name.as_str(), entry.depth))
        .collect();
    assert_eq!(names, [(DEFAULT_LIST_NAME, 0), ("Work", 0), ("Sub", 1)]);
}

#[test]
fn local_due_keeps_days_and_floating_times() {
    assert_eq!(due_local("2026-11-25").as_deref(), Some("2026-11-25"));
    assert_eq!(
        due_local("2026-11-25T09:30:00").as_deref(),
        Some("2026-11-25T09:30")
    );
}

fn at(id: &str, json: serde_json::Value) -> CoreTask {
    task_parse(id, &json.to_string())
}

#[test]
fn due_labels_name_the_days_around_today() {
    let today = "2026-10-22";
    assert_eq!(due_label("2026-10-22", today), "Today");
    assert_eq!(due_label("2026-10-23", today), "Tomorrow");
    assert_eq!(due_label("2026-10-21", today), "Yesterday");
    // 24 Oct 2026 is a Saturday and 28 Oct a Wednesday, both within the coming week.
    assert_eq!(due_label("2026-10-24", today), "Sat");
    assert_eq!(due_label("2026-10-28", today), "Wed");
    assert_eq!(due_label("2026-10-29", today), "29 Oct");
    assert_eq!(due_label("2027-01-02", today), "2 Jan 2027");
}

#[test]
fn a_timed_due_label_adds_the_time() {
    assert_eq!(
        due_label("2026-10-23T08:30", "2026-10-22"),
        "Tomorrow 08:30"
    );
}

fn shape(snapshot: &Snapshot) -> Vec<(RowKind, &str)> {
    snapshot
        .rows
        .iter()
        .map(|row| (row.kind, row.title.as_str()))
        .collect()
}

#[test]
fn up_next_groups_by_the_local_day_and_folds_later_and_done() {
    let dated = |id: &str, title: &str, due: &str| {
        at(id, serde_json::json!({"title": title, "dueDate": due}))
    };
    let finished = |id: &str, title: &str, completed: &str| {
        at(
            id,
            serde_json::json!({"title": title, "done": true, "completedAt": completed}),
        )
    };
    let tasks = [
        dated("today", "Today", "2026-11-25"),
        dated("passed", "Passed", "2026-11-25T08:00"),
        dated("later", "Later today", "2026-11-25T18:00"),
        dated("soon", "Soon", "2026-11-27"),
        dated("far", "Far", "2027-02-01"),
        at("none", serde_json::json!({"title": "Whenever"})),
        finished("done", "Done", "2026-11-25T09:00"),
        finished("old", "Old", "2026-11-20T09:00"),
    ];
    let snapshot = build_all(&tasks, &[], &TaskView::UpNext);
    use RowKind::{Header, Task};
    assert_eq!(
        shape(&snapshot),
        [
            (Header, "Overdue (1)"),
            (Task, "Passed"),
            (Header, "Today (2)"),
            (Task, "Today"),
            (Task, "Later today"),
            (Header, "This week (1)"),
            (Task, "Soon"),
            (Header, "Later (1)"),
            (Header, "No date (1)"),
            (Task, "Whenever"),
            (Header, "Done today (1)"),
        ]
    );
    assert_eq!(snapshot.shown_count, 6);
    assert_eq!(snapshot.overdue_count, 1);
    assert!(snapshot.rows[1].overdue);
    let unfolded = Showing {
        folds: Folds {
            later_open: true,
            done_open: true,
            all_undated: false,
        },
        ..showing(TaskView::UpNext)
    };
    let snapshot = show(&tasks, &[], unfolded);
    let titles = titles(&snapshot);
    assert!(titles.contains(&"Far") && titles.contains(&"Done"));
}

#[test]
fn today_always_shows_and_no_date_is_capped() {
    let tasks: Vec<CoreTask> = (0..12)
        .map(|index| task(&format!("t{index:02}"), &format!("Task {index:02}")))
        .collect();
    let snapshot = build_all(&tasks, &[], &TaskView::UpNext);
    use RowKind::{Header, More, Note};
    assert_eq!(
        shape(&snapshot)[..3],
        [
            (Header, "Today (0)"),
            (Note, "Nothing due today."),
            (Header, "No date (12)"),
        ]
    );
    assert!(snapshot.rows[0].addable);
    let last = snapshot.rows.last().unwrap();
    assert_eq!((last.kind, last.title.as_str()), (More, "Show all 12"));
    assert_eq!(snapshot.rows.len(), 3 + 10 + 1);
    let all = Showing {
        folds: Folds {
            all_undated: true,
            ..Default::default()
        },
        ..showing(TaskView::UpNext)
    };
    assert_eq!(show(&tasks, &[], all).rows.len(), 3 + 12);
}

#[test]
fn up_next_with_nothing_open_says_how_much_was_done() {
    let done = at(
        "a",
        serde_json::json!({"title": "a", "done": true, "completedAt": "2026-11-25T09:00"}),
    );
    let snapshot = build_all(&[done], &[], &TaskView::UpNext);
    assert!(snapshot.rows.is_empty());
    assert_eq!(snapshot.empty_title, "All clear");
    assert_eq!(
        snapshot.empty_detail,
        "1 task done today. Nothing else is open."
    );
}

#[test]
fn a_tag_filter_merges_spellings_and_is_off_when_no_task_carries_it() {
    let tasks = [
        at("a", serde_json::json!({"title": "a", "tags": ["Home"]})),
        at(
            "b",
            serde_json::json!({"title": "b", "tags": ["home", "errand"]}),
        ),
        at("c", serde_json::json!({"title": "c"})),
    ];
    let filtered = Showing {
        tag: Some("HOME".into()),
        ..showing(TaskView::UpNext)
    };
    let snapshot = show(&tasks, &[], filtered);
    assert_eq!(
        snapshot.tags,
        [("errand".to_string(), 1), ("Home".to_string(), 2)]
    );
    assert_eq!(snapshot.tag, "Home");
    // A filtered Up next is a plain list, not an agenda.
    assert_eq!(titles(&snapshot), ["a", "b"]);
    assert_eq!(snapshot.shown_count, 2);
    let gone = Showing {
        tag: Some("work".into()),
        ..showing(TaskView::All)
    };
    let snapshot = show(&tasks, &[], gone);
    assert_eq!((snapshot.tag.as_str(), snapshot.rows.len()), ("", 3));
}

#[test]
fn rows_name_their_list_only_when_there_is_more_than_one() {
    let one = [task("a", "a")];
    assert_eq!(build_all(&one, &[], &TaskView::All).rows[0].list_name, "");
    let snapshot = build_all(&one, &[list("w", "Work")], &TaskView::All);
    assert_eq!(snapshot.rows[0].list_name, DEFAULT_LIST_NAME);
}

#[test]
fn a_sublist_takes_its_parents_colour_and_cannot_hold_it() {
    let work = task_list_parse("w", r##"{"name":"Work","color":"#f7768e"}"##);
    let mut sub = list("s", "Sub");
    sub.parent_id = Some("w".into());
    let lists = [work, sub, list(&default_task_list_id(), DEFAULT_LIST_NAME)];
    let snapshot = build_all(&[], &lists, &TaskView::All);
    assert_eq!(snapshot.lists[2].tone, "#f7768e");
    let refs: Vec<&CoreTaskList> = lists.iter().collect();
    let targets = |id: &str| -> Vec<String> {
        list_move_targets(&refs, &snapshot.lists, id)
            .into_iter()
            .map(|target| target.name)
            .collect()
    };
    assert_eq!(targets("w"), [DEFAULT_LIST_NAME]);
    assert_eq!(targets("s"), [DEFAULT_LIST_NAME]);
}

#[test]
fn archived_lists_are_offered_for_restoring() {
    let mut shelved = list("a", "Shelved");
    shelved.archived = true;
    let snapshot = build_all(&[], &[shelved.clone()], &TaskView::List("a".into()));
    assert_eq!(snapshot.archived_lists.len(), 1);
    assert!(snapshot.list_archived);
    assert!(snapshot.lists.iter().all(|entry| entry.id != "a"));
    let snapshot = build_all(&[], &[shelved], &TaskView::All);
    assert!(!snapshot.list_archived);
}

#[test]
fn the_read_view_names_the_list_parent_subtasks_and_repeat() {
    let parent = at(
        "p",
        serde_json::json!({
            "title": "Parent", "taskListId": "w", "dueDate": "2026-11-26",
            "recurrence": { "frequency": "weekly", "interval": 2, "weekdays": [1, 4], "count": 3 },
            "completions": ["2026-11-12T09:00"],
        }),
    );
    let child = at(
        "c",
        serde_json::json!({"title": "Child", "parentId": "p", "done": true}),
    );
    let work = list("w", "Work");
    let tasks = [&parent, &child];
    let data = detail(&parent, &tasks, &[&work], NOW);
    assert_eq!(data.list_name, "Work");
    assert_eq!(data.due_label, "Tomorrow");
    assert_eq!(data.due_long, "Thu, November 26, 2026");
    assert_eq!(data.repeats, "Every 2 weeks on Monday, Thursday 3 times");
    assert_eq!((data.subtasks_done, data.subtasks.len()), (1, 1));
    assert_eq!(data.history, ["Thu, November 12, 2026 at 09:00"]);
    let child_data = detail(&child, &tasks, &[&work], NOW);
    assert_eq!(child_data.parent_title, "Parent");
    assert_eq!(child_data.due_long, "No due date");
}

#[test]
fn an_import_lands_in_one_list_with_parents_remapped() {
    let source = [
        at("p", serde_json::json!({"title": "Parent"})),
        at("c", serde_json::json!({"title": "Child", "parentId": "p"})),
    ];
    let text = sealbook_core::task_export(&source, &[], "2026-11-25T10:00:00Z");
    let import = sealbook_core::task_import(&text).unwrap();
    let mut counter = 0;
    let writes = import_drafts(import, "work", || {
        counter += 1;
        format!("new{counter}")
    });
    let shape: Vec<(&str, &str, Option<&str>, &str)> = writes
        .iter()
        .map(|(id, draft)| {
            (
                id.as_str(),
                draft.title.as_str(),
                draft.parent_id.as_deref(),
                draft.task_list_id.as_str(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("new1", "Parent", None, "work"),
            ("new2", "Child", Some("new1"), "work")
        ]
    );
}

#[test]
fn view_keys_round_trip() {
    for view in [
        TaskView::All,
        TaskView::UpNext,
        TaskView::Completed,
        TaskView::Trash,
        TaskView::List("x".into()),
    ] {
        assert_eq!(TaskView::from_key(&view.key()), view);
    }
}

#[test]
fn a_timed_repeat_keeps_a_utc_due_date_across_a_clock_change() {
    let zone = TimeZone::get("Europe/London").unwrap();
    let weekly = at(
        "a",
        serde_json::json!({
            "title": "Standup",
            "dueDate": "2026-10-20T08:00:00.000Z",
            "recurrence": { "frequency": "weekly" },
        }),
    );
    let writes = complete_writes(
        &weekly,
        std::slice::from_ref(&weekly),
        "2026-10-20T09:00:00.000Z",
        &zone,
    );
    let draft = &writes[0].1;
    assert!(!draft.done);
    // 09:00 in London both weeks, either side of the end of summer time.
    assert_eq!(draft.due_date.as_deref(), Some("2026-10-27T09:00:00.000Z"));
}

#[test]
fn same_day_tasks_sort_by_time_after_the_all_day_one() {
    let zone = TimeZone::get("Europe/London").unwrap();
    let all_day = due_millis("2026-11-26", &zone).unwrap();
    let early = due_millis("2026-11-26T09:00:00.000Z", &zone).unwrap();
    let late = due_millis("2026-11-26T17:00", &zone).unwrap();
    assert!(all_day < early && early < late);
}

#[test]
fn done_today_leaves_out_hidden_and_archived_lists() {
    let finished = |id: &str, list: &str| {
        at(
            id,
            serde_json::json!({
                "title": id, "taskListId": list,
                "done": true, "completedAt": "2026-11-25T08:00",
            }),
        )
    };
    let tasks = [
        task("open", "Open"),
        finished("seen", "w"),
        finished("quiet", "q"),
        finished("gone", "o"),
    ];
    let lists = [
        list("w", "Work"),
        task_list_parse("q", r#"{"name":"Quiet","hideFromAll":true}"#),
        task_list_parse("o", r#"{"name":"Old","archived":true}"#),
    ];
    let unfolded = Showing {
        folds: Folds {
            done_open: true,
            ..Default::default()
        },
        ..showing(TaskView::UpNext)
    };
    let snapshot = show(&tasks, &lists, unfolded);
    let ids: Vec<&str> = snapshot
        .rows
        .iter()
        .filter(|row| row.kind == RowKind::Task)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(ids, ["open", "seen"]);
}

#[test]
fn a_missing_list_is_named_as_the_default() {
    let lost = at(
        "a",
        serde_json::json!({ "title": "a", "taskListId": "nowhere" }),
    );
    let snapshot = build_all(
        std::slice::from_ref(&lost),
        &[list("w", "Work")],
        &TaskView::All,
    );
    assert_eq!(snapshot.rows[0].list_name, DEFAULT_LIST_NAME);
    assert_eq!(
        detail(&lost, &[&lost], &[], NOW).list_name,
        DEFAULT_LIST_NAME
    );
}

#[test]
fn archiving_or_hiding_a_list_covers_its_sublists() {
    let old = task_list_parse("old", r#"{"name":"Old","archived":true}"#);
    let under_old = task_list_parse("o2", r#"{"name":"Under old","parentId":"old"}"#);
    let quiet = task_list_parse("quiet", r#"{"name":"Quiet","hideFromAll":true}"#);
    let under_quiet = task_list_parse("q2", r#"{"name":"Under quiet","parentId":"quiet"}"#);
    let lists = [old, under_old, quiet, under_quiet];
    let tasks = [
        at("a", serde_json::json!({"title": "a", "taskListId": "o2"})),
        at("b", serde_json::json!({"title": "b", "taskListId": "q2"})),
    ];
    let snapshot = build_all(&tasks, &lists, &TaskView::All);
    assert!(snapshot.rows.is_empty());
    assert_eq!(snapshot.open_count, 0);
    let names: Vec<&str> = snapshot
        .lists
        .iter()
        .map(|list| list.name.as_str())
        .collect();
    assert_eq!(names, [DEFAULT_LIST_NAME, "Quiet", "Under quiet"]);
    assert!(snapshot.lists[2].hidden_from_all);
    assert_eq!(snapshot.archived_lists.len(), 1);
    assert!(build_all(&tasks, &lists, &TaskView::List("o2".into())).list_archived);
    // A search reaches the hidden sublist but never the archived one.
    let searching = Showing {
        query: "a".into(),
        ..showing(TaskView::All)
    };
    assert!(show(&tasks, &lists, searching).rows.is_empty());
}
