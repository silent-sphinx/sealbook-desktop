use std::collections::HashSet;

use crate::media::MediaKind;
use jiff::tz::TimeZone;
use sealbook_core::{
    default_drive_folder_id, drive_file_parse, drive_file_write, drive_folder_parse,
    drive_folder_write, CoreDriveFile, CoreDriveFileDraft, CoreDriveFolder, CoreDriveFolderDraft,
    CoreNoteAttachment,
};

use super::filters::{Filter, Filters, Limits};
use super::model::*;

const NOW: &str = "2026-12-01T10:00:00Z";

fn folder(id: &str, name: &str, parent: Option<&str>) -> CoreDriveFolder {
    let raw = drive_folder_write(
        &CoreDriveFolderDraft {
            name: name.into(),
            parent_id: parent.map(str::to_string),
            ..Default::default()
        },
        NOW,
    )
    .unwrap();
    drive_folder_parse(id, &raw)
}

fn file(id: &str, name: &str, folder_id: &str, size: u64, preview: bool) -> CoreDriveFile {
    let entry = |id: &str| CoreNoteAttachment {
        id: id.into(),
        filename: name.into(),
        mime_type: "application/octet-stream".into(),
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
            folder_id: folder_id.into(),
            file: Some(entry("00000000-0000-0000-0000-000000000001")),
            preview: preview.then(|| entry("00000000-0000-0000-0000-000000000002")),
            modified_at: None,
            raw: None,
        },
        NOW,
    )
    .unwrap();
    drive_file_parse(id, &raw)
}

fn build(
    files: &[CoreDriveFile],
    folders: &[CoreDriveFolder],
    hidden: &[&str],
    view: DriveView,
    query: &str,
    sort: &str,
) -> Snapshot {
    let files: Vec<&CoreDriveFile> = files.iter().collect();
    let folders: Vec<&CoreDriveFolder> = folders.iter().collect();
    let hidden: HashSet<String> = hidden.iter().map(|id| id.to_string()).collect();
    let expanded: HashSet<String> = folders.iter().map(|folder| folder.id.clone()).collect();
    build_with(&files, &folders, &hidden, &expanded, view, query, sort)
}

fn build_with(
    files: &[&CoreDriveFile],
    folders: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    expanded: &HashSet<String>,
    view: DriveView,
    query: &str,
    sort: &str,
) -> Snapshot {
    super::model::build(&Inputs {
        files,
        folders,
        hidden,
        trash: &[],
        view: &view,
        expanded,
        query,
        search_in_folder: false,
        limits: &Limits::default(),
        sort,
        zone: &TimeZone::UTC,
    })
}

fn names(snapshot: &Snapshot) -> Vec<&str> {
    snapshot.rows.iter().map(|row| row.name.as_str()).collect()
}

#[test]
fn the_top_level_lists_folders_first_then_files_by_name() {
    let root = default_drive_folder_id();
    let folders = [
        folder("f1", "Taxes", None),
        folder("f2", "Art", Some(&root)),
    ];
    let files = [
        file("a", "zebra.txt", &root, 10, false),
        file("b", "Apple.txt", &root, 20, false),
        file("c", "inside.txt", "f1", 5, false),
    ];
    let snapshot = build(&files, &folders, &[], DriveView::default(), "", "name");
    assert_eq!(names(&snapshot), ["Art", "Taxes", "Apple.txt", "zebra.txt"]);
    assert!(snapshot.rows[0].is_folder && !snapshot.rows[2].is_folder);
    assert_eq!(snapshot.rows[1].size, "1 item");
    assert_eq!(snapshot.title, "Drive");
}

#[test]
fn a_file_naming_a_missing_or_trashed_folder_shows_at_the_top() {
    let root = default_drive_folder_id();
    let folders = [folder("f1", "Gone", None)];
    let files = [
        file("a", "lost.txt", "no-such-folder", 1, false),
        file("b", "kept.txt", "f1", 1, false),
    ];
    // A trashed folder takes what is inside it into the trash too.
    let snapshot = build(
        &files,
        &folders,
        &["f1", "b"],
        DriveView::default(),
        "",
        "name",
    );
    assert_eq!(names(&snapshot), ["lost.txt"]);
    let again = build(&files, &folders, &[], DriveView::Folder(root), "", "name");
    assert_eq!(names(&again), ["Gone", "lost.txt"]);
}

#[test]
fn a_loop_of_two_folders_still_lists_both() {
    let folders = [folder("a", "A", Some("b")), folder("b", "B", Some("a"))];
    let snapshot = build(&[], &folders, &[], DriveView::default(), "", "name");
    assert_eq!(names(&snapshot), ["A", "B"]);
}

#[test]
fn a_folder_view_has_its_path_and_a_collapsed_parent_hides_its_children() {
    let folders = [
        folder("a", "A", None),
        folder("b", "B", Some("a")),
        folder("c", "C", Some("b")),
    ];
    let files = [file("x", "x.txt", "c", 1, false)];
    let snapshot = build(
        &files,
        &folders,
        &[],
        DriveView::Folder("c".into()),
        "",
        "name",
    );
    let path: Vec<&str> = snapshot
        .crumbs
        .iter()
        .map(|crumb| crumb.name.as_str())
        .collect();
    assert_eq!(path, ["A", "B", "C"]);
    assert_eq!(snapshot.title, "C");
    assert_eq!(names(&snapshot), ["x.txt"]);
    assert_eq!(snapshot.folders.len(), 3);
    assert_eq!(snapshot.folders[2].depth, 2);

    let files_ref: Vec<&CoreDriveFile> = files.iter().collect();
    let folders_ref: Vec<&CoreDriveFolder> = folders.iter().collect();
    let only_a: HashSet<String> = HashSet::from(["a".to_string()]);
    let collapsed = build_with(
        &files_ref,
        &folders_ref,
        &HashSet::new(),
        &only_a,
        DriveView::default(),
        "",
        "name",
    );
    let shown: Vec<&str> = collapsed.folders.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(shown, ["A", "B"]);
    assert!(collapsed.folders[1].has_children && !collapsed.folders[1].expanded);
}

#[test]
fn sorting_by_size_puts_the_largest_first_and_keeps_folders_ahead() {
    let root = default_drive_folder_id();
    let folders = [folder("f", "Folder", None)];
    let files = [
        file("a", "small", &root, 10, false),
        file("b", "big", &root, 5_000_000, false),
    ];
    let snapshot = build(&files, &folders, &[], DriveView::default(), "", "largest");
    assert_eq!(names(&snapshot), ["Folder", "big", "small"]);
    assert_eq!(snapshot.rows[1].size, "5.0 MB");
}

#[test]
fn every_order_can_be_reversed_and_ties_go_by_name() {
    let root = default_drive_folder_id();
    let mut old = folder("f", "Folder 10", None);
    old.updated_at = Some("2026-01-01T10:00:00Z".into());
    let folders = [old, folder("g", "Folder 2", None)];
    let mut files = [
        file("a", "b10.txt", &root, 10, false),
        file("b", "b2.txt", &root, 10, false),
        file("c", "a.png", &root, 5_000, false),
    ];
    files[0].updated_at = Some("2026-01-01T10:00:00Z".into());
    for (sort, expected) in [
        (
            "name",
            ["Folder 2", "Folder 10", "a.png", "b2.txt", "b10.txt"],
        ),
        (
            "name-desc",
            ["Folder 10", "Folder 2", "b10.txt", "b2.txt", "a.png"],
        ),
        (
            "newest",
            ["Folder 2", "Folder 10", "a.png", "b2.txt", "b10.txt"],
        ),
        (
            "oldest",
            ["Folder 10", "Folder 2", "b10.txt", "a.png", "b2.txt"],
        ),
        (
            "largest",
            ["Folder 2", "Folder 10", "a.png", "b2.txt", "b10.txt"],
        ),
        (
            "smallest",
            ["Folder 2", "Folder 10", "b2.txt", "b10.txt", "a.png"],
        ),
        (
            "kind",
            ["Folder 2", "Folder 10", "a.png", "b2.txt", "b10.txt"],
        ),
        (
            "kind-desc",
            ["Folder 2", "Folder 10", "b2.txt", "b10.txt", "a.png"],
        ),
    ] {
        let snapshot = build(&files, &folders, &[], DriveView::default(), "", sort);
        assert_eq!(names(&snapshot), expected, "{sort}");
    }
}

#[test]
fn every_order_belongs_to_a_column_that_a_click_reverses() {
    for (sort, _) in SORTS {
        let (column, down) = sorted_column(sort);
        let other = sort_by_column(column, sort).unwrap();
        assert_ne!(other, sort);
        assert_eq!(sorted_column(other), (column, !down));
    }
    assert_eq!(sort_by_column("nonsense", "name"), None);
}

#[test]
fn an_empty_folder_says_so_and_how_to_fill_it() {
    let snapshot = build(&[], &[], &[], DriveView::default(), "", "name");
    assert_eq!(snapshot.empty_text, "This folder is empty");
    assert_eq!(snapshot.empty_detail, "Upload files or drop them here.");
}

#[test]
fn a_search_spans_folders_and_says_where_each_match_lives() {
    let folders = [folder("a", "Taxes", None), folder("b", "2026", Some("a"))];
    let files = [
        file("x", "Receipt.pdf", "b", 1, false),
        file("y", "notes.txt", "a", 1, false),
    ];
    let snapshot = build(&files, &folders, &[], DriveView::default(), "rece", "name");
    assert_eq!(names(&snapshot), ["Receipt.pdf"]);
    assert_eq!(snapshot.rows[0].place, "Drive / Taxes / 2026");
    let none = build(&files, &folders, &[], DriveView::default(), "zzz", "name");
    assert!(none.rows.is_empty());
    assert_eq!(none.empty_text, "Nothing matches");
}

#[test]
fn a_search_in_the_current_folder_keeps_to_it_and_the_folders_inside() {
    let root = default_drive_folder_id();
    let folders = [
        folder("a", "Taxes", None),
        folder("b", "Receipts 2026", Some("a")),
        folder("c", "Receipts old", None),
    ];
    let files = [
        file("x", "receipt-inner.pdf", "b", 1, false),
        file("y", "receipt-here.pdf", "a", 1, false),
        file("z", "receipt-top.pdf", &root, 1, false),
    ];
    let files: Vec<&CoreDriveFile> = files.iter().collect();
    let folders: Vec<&CoreDriveFolder> = folders.iter().collect();
    let none = HashSet::new();
    let search = |view: DriveView, search_in_folder: bool| {
        super::model::build(&Inputs {
            files: &files,
            folders: &folders,
            hidden: &none,
            trash: &[],
            view: &view,
            expanded: &none,
            query: "receipt",
            search_in_folder,
            limits: &Limits::default(),
            sort: "name",
            zone: &TimeZone::UTC,
        })
    };

    let here = search(DriveView::Folder("a".into()), true);
    assert_eq!(
        names(&here),
        ["Receipts 2026", "receipt-here.pdf", "receipt-inner.pdf"]
    );
    assert_eq!(here.title, "Search in Taxes: receipt");

    let everywhere = search(DriveView::Folder("a".into()), false);
    assert_eq!(everywhere.rows.len(), 5);
    assert_eq!(everywhere.title, "Search: receipt");

    // At the top level the open folder is all of Drive.
    let top = search(DriveView::default(), true);
    assert_eq!(top.rows.len(), 5);
    assert_eq!(top.title, "Search: receipt");
}

#[test]
fn filters_narrow_a_search_and_find_things_without_one() {
    let root = default_drive_folder_id();
    let folders = [
        folder("a", "Taxes", None),
        folder("b", "Receipts 2026", Some("a")),
    ];
    let files = [
        file("x", "receipt.pdf", "b", 5_000_000, false),
        file("y", "receipt.jpg", "a", 2_000, false),
        file("z", "manual.pdf", &root, 2_000, false),
    ];
    let files: Vec<&CoreDriveFile> = files.iter().collect();
    let folders: Vec<&CoreDriveFolder> = folders.iter().collect();
    let none = HashSet::new();
    let now = "2026-12-20T10:00:00Z[UTC]".parse().unwrap();
    let search = |query: &str, search_in_folder: bool, picks: &[(Filter, &str)]| {
        let mut filters = Filters::default();
        for (filter, label) in picks {
            let entry = filter.labels().iter().position(|each| each == label);
            filters.pick(*filter, entry.unwrap());
        }
        super::model::build(&Inputs {
            files: &files,
            folders: &folders,
            hidden: &none,
            trash: &[],
            view: &DriveView::Folder("a".into()),
            expanded: &none,
            query,
            search_in_folder,
            limits: &filters.limits(&now),
            sort: "name",
            zone: &TimeZone::UTC,
        })
    };
    let pdfs = (Filter::Kind, "PDFs");

    let all = search("", false, &[pdfs]);
    assert_eq!(names(&all), ["manual.pdf", "receipt.pdf"]);
    assert_eq!(all.rows[1].place, "Drive / Taxes / Receipts 2026");
    assert_eq!(all.title, "Search");
    assert!(all.searching);
    let here = search("", true, &[pdfs]);
    assert_eq!(names(&here), ["receipt.pdf"]);
    assert_eq!(here.title, "Search in Taxes");

    assert_eq!(names(&search("rece", false, &[pdfs])), ["receipt.pdf"]);
    let small = (Filter::Size, "Under 1 MB");
    assert_eq!(names(&search("rece", false, &[small])), ["receipt.jpg"]);
    let nothing = search("rece", false, &[pdfs, small]);
    assert!(nothing.rows.is_empty());
    assert_eq!(nothing.empty_detail, "Clear the filters to see more.");

    let of_folders = search("", false, &[(Filter::Kind, "Folders")]);
    assert_eq!(names(&of_folders), ["Receipts 2026", "Taxes"]);
    let recent = (Filter::Date, "Last 30 days");
    assert_eq!(search("", false, &[recent]).rows.len(), 5);
    assert!(search("", false, &[(Filter::Date, "Today")])
        .rows
        .is_empty());

    assert!(!search(" ", false, &[]).searching);
}

#[test]
fn every_kind_a_file_can_have_is_in_the_type_menu() {
    for (name, label) in [
        ("a.png", "Images"),
        ("a.mp4", "Videos"),
        ("a.mp3", "Audio"),
        ("a.pdf", "PDFs"),
        ("a.docx", "Documents"),
        ("a.csv", "Spreadsheets"),
        ("a.key", "Presentations"),
        ("a.md", "Text files"),
        ("a.zip", "Archives"),
        ("a.bin", "Other files"),
        ("a", "Other files"),
    ] {
        let now = "2026-12-20T10:00:00Z[UTC]".parse().unwrap();
        for (entry, each) in Filter::Kind.labels().iter().enumerate().skip(1) {
            let mut filters = Filters::default();
            filters.pick(Filter::Kind, entry);
            let allowed = filters.limits(&now).allow(kind_label(name), 1, Some(1));
            assert_eq!(allowed, *each == label, "{name} {each}");
        }
    }
}

#[test]
fn only_a_file_with_a_preview_is_asked_for_a_thumbnail() {
    let root = default_drive_folder_id();
    let files = [
        file("a", "photo.jpg", &root, 1, true),
        file("b", "plain.bin", &root, 1, false),
    ];
    let snapshot = build(&files, &[], &[], DriveView::default(), "", "name");
    let previewable: Vec<bool> = snapshot.rows.iter().map(|row| row.previewable).collect();
    assert_eq!(previewable, [true, false]);
}

#[test]
fn moving_a_folder_offers_neither_itself_nor_what_is_inside_it() {
    let folders = [
        folder("a", "A", None),
        folder("b", "B", Some("a")),
        folder("c", "C", None),
    ];
    let refs: Vec<&CoreDriveFolder> = folders.iter().collect();
    let none = HashSet::new();
    let ids: Vec<String> = targets(&refs, &none, &["a".to_string()])
        .into_iter()
        .map(|target| target.id)
        .collect();
    assert_eq!(ids, [default_drive_folder_id(), "c".to_string()]);
    assert!(!may_move_folder(&refs, &none, "a", "b"));
    assert!(may_move_folder(&refs, &none, "b", "c"));
    assert!(may_move_folder(
        &refs,
        &none,
        "b",
        &default_drive_folder_id()
    ));
}

#[test]
fn sizes_read_as_decimal_units_and_names_are_judged_by_extension() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(999), "999 B");
    assert_eq!(format_size(1_500), "1.5 KB");
    assert_eq!(format_size(250_000_000), "250 MB");
    assert_eq!(format_size(4_294_967_296), "4.3 GB");
    assert_eq!(kind_label("Holiday.JPG"), "Image");
    assert_eq!(kind_label("camera.NEF"), "Image");
    assert_eq!(kind_label("noextension"), "File");
    assert!(runs_programs("setup.EXE") && runs_programs("run.sh"));
    assert!(!runs_programs("photo.png"));
    // A name cannot pass as one type by looking like it.
    assert!(runs_programs("photo.png.command"));
    assert!(runs_programs("x.tool") && runs_programs("setup.JS"));
}

#[test]
fn a_name_that_changes_on_disk_is_judged_by_what_it_becomes() {
    let long = format!("{}.command.{}", "a".repeat(112), "x".repeat(20));
    for name in ["run.command.", "run.command  ", long.as_str()] {
        assert!(!runs_programs(name));
        assert!(opens_as_program(name), "{name}");
    }
    assert!(!opens_as_program("photo.png."));
}

#[test]
fn a_folder_download_keeps_the_tree_below_the_folder() {
    let root = default_drive_folder_id();
    let holiday = folder("holiday", "Holiday", Some(&root));
    let day2 = folder("day2", "Day 2", Some("holiday"));
    let other = folder("other", "Other", Some(&root));
    let plan = file("plan", "plan.md", "holiday", 1, false);
    let map = file("map", "map.txt", "day2", 1, false);
    let stray = file("stray", "stray.txt", "other", 1, false);
    let folders = [&holiday, &day2, &other];
    let files = [&plan, &map, &stray];

    let got = export_plan(&folders, &files, &HashSet::new(), "holiday");
    assert_eq!(
        got.files,
        vec![
            ExportItem {
                dir: vec!["Holiday".into()],
                file_id: "plan".into()
            },
            ExportItem {
                dir: vec!["Holiday".into(), "Day 2".into()],
                file_id: "map".into()
            },
        ]
    );
}

#[test]
fn a_folder_download_makes_empty_folders_but_not_trashed_ones() {
    let root = default_drive_folder_id();
    let project = folder("project", "Project", Some(&root));
    let drafts = folder("drafts", "Drafts", Some("project"));
    let old = folder("old", "Old", Some("drafts"));
    let binned = folder("binned", "Binned", Some("project"));
    let other = folder("other", "Other", Some(&root));
    let hidden: HashSet<String> = ["binned".to_string()].into();

    let got = export_plan(
        &[&project, &drafts, &old, &binned, &other],
        &[],
        &hidden,
        "project",
    );
    assert!(got.files.is_empty());
    assert_eq!(
        got.dirs,
        [
            vec!["Project"],
            vec!["Project", "Drafts"],
            vec!["Project", "Drafts", "Old"],
        ]
    );
}

#[test]
fn a_download_of_the_top_leaves_out_trashed_files_and_names_no_root() {
    let root = default_drive_folder_id();
    let docs = folder("docs", "Docs", Some(&root));
    let kept = file("kept", "a.txt", "docs", 1, false);
    let gone = file("gone", "b.txt", "docs", 1, false);
    let loose = file("loose", "c.txt", "missing", 1, false);
    let hidden: HashSet<String> = ["gone".to_string()].into();

    let got = export_plan(&[&docs], &[&kept, &gone, &loose], &hidden, &root);
    let ids: Vec<(&[String], &str)> = got
        .files
        .iter()
        .map(|item| (item.dir.as_slice(), item.file_id.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![(&["Docs".to_string()][..], "kept"), (&[][..], "loose")]
    );
}

#[test]
fn a_preview_is_chosen_from_the_name_and_size() {
    assert_eq!(preview_kind("Sunset.PNG", 1_000), PreviewKind::Image);
    assert_eq!(
        preview_kind("camera.NEF", 48 * 1024 * 1024),
        if cfg!(target_os = "macos") {
            PreviewKind::Image
        } else {
            PreviewKind::External
        }
    );
    assert_eq!(
        preview_kind("camera.nef", NEF_PREVIEW_LIMIT + 1),
        PreviewKind::External
    );
    assert_eq!(
        preview_kind("huge.jpg", IMAGE_PREVIEW_LIMIT + 1),
        PreviewKind::External
    );
    assert_eq!(preview_kind("notes.md", 10_000_000_000), PreviewKind::Text);
    assert_eq!(preview_kind("logo.svg", 10), PreviewKind::Text);
    assert_eq!(
        preview_kind("holiday.MOV", 10_000_000_000),
        PreviewKind::Media(MediaKind::Video)
    );
    assert_eq!(preview_kind("setup.exe", 10), PreviewKind::External);
    assert_eq!(preview_kind("README", 10), PreviewKind::External);
}

#[test]
fn text_is_refused_when_it_is_not_text() {
    assert_eq!(text_of("héllo".as_bytes(), false).as_deref(), Some("héllo"));
    assert_eq!(text_of(b"a\0b", false), None);
    assert_eq!(text_of(&[0xff, 0xfe, b'a'], false), None);
}

#[test]
fn a_cut_character_at_the_end_of_a_partial_read_is_dropped() {
    let whole = "caf\u{e9}".as_bytes();
    let cut = &whole[..whole.len() - 1];
    assert_eq!(text_of(cut, true).as_deref(), Some("caf"));
    // The same bytes in a file that is not cut short are damaged.
    assert_eq!(text_of(cut, false), None);
}

#[test]
fn storage_reads_against_the_limit_and_has_no_bar_without_one() {
    assert_eq!(
        storage_summary(2_500_000_000, Some(10_000_000_000)),
        ("2.5 GB of 10.0 GB".to_string(), Some(0.25))
    );
    assert_eq!(
        storage_summary(1_500, None),
        ("1.5 KB used · No limit".to_string(), None)
    );
    assert_eq!(storage_summary(20, Some(10)).1, Some(1.0));
    assert_eq!(storage_summary(0, Some(0)).1, Some(1.0));
}

fn coloured(id: &str, parent: Option<&str>, color: &str) -> CoreDriveFolder {
    let mut draft = folder(id, id, parent).draft();
    draft.color = Some(color.into());
    drive_folder_parse(id, &drive_folder_write(&draft, NOW).unwrap())
}

#[test]
fn a_nested_folder_takes_its_top_level_folders_colour() {
    let top = coloured("top", None, "#7aa2f7");
    let child = coloured("child", Some("top"), "#f7768e");
    let grandchild = folder("grandchild", "grandchild", Some("child"));
    let plain = folder("plain", "plain", None);
    let folders = [&top, &child, &grandchild, &plain];
    let tones = tones(&folders, &HashSet::new());
    for id in ["top", "child", "grandchild"] {
        assert_eq!(tones.get(id).map(String::as_str), Some("#7aa2f7"), "{id}");
    }
    assert_eq!(tones.get("plain"), None);
}

#[test]
fn a_folder_under_a_trashed_parent_counts_as_top_level() {
    let top = coloured("top", None, "#7aa2f7");
    let child = coloured("child", Some("top"), "#f7768e");
    let folders = [&top, &child];
    let hidden: HashSet<String> = ["top".to_string()].into();
    assert!(is_top_level(&folders, &hidden, "child"));
    assert!(!is_top_level(&folders, &HashSet::new(), "child"));
    assert_eq!(
        tones(&folders, &hidden).get("child").map(String::as_str),
        Some("#f7768e")
    );
}

#[test]
fn a_removed_colour_stays_removed_when_written() {
    let mut draft = coloured("top", None, "#7aa2f7").draft();
    draft.color = None;
    let written = drive_folder_parse("top", &drive_folder_write(&draft, NOW).unwrap());
    assert_eq!(written.color, None);
}

#[test]
fn a_picked_folder_carries_what_is_inside_it_so_nothing_moves_twice() {
    let top = folder("top", "top", None);
    let child = folder("child", "child", Some("top"));
    let other = folder("other", "other", None);
    let inside = file("inside", "inside.txt", "child", 1, false);
    let loose = file("loose", "loose.txt", "other", 1, false);
    let ids: Vec<String> = ["top", "child", "inside", "loose"]
        .map(str::to_string)
        .to_vec();
    assert_eq!(
        outermost(
            &[&inside, &loose],
            &[&top, &child, &other],
            &HashSet::new(),
            &ids
        ),
        ["top", "loose"]
    );
}

fn dragged(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

#[test]
fn a_folder_cannot_be_dropped_into_itself_or_what_is_inside_it() {
    let folders = [folder("a", "A", None), folder("b", "B", Some("a"))];
    let refs: Vec<&CoreDriveFolder> = folders.iter().collect();
    let loose = file("f", "f.txt", &default_drive_folder_id(), 1, false);
    let may = |ids: &[&str], target: &str| {
        may_drop(&[&loose], &refs, &HashSet::new(), &dragged(ids), target)
    };

    assert!(!may(&["a"], "a"));
    assert!(!may(&["a"], "b"));
    // One folder that cannot go stops the rest, as the move would fail as a whole.
    assert!(!may(&["a", "f"], "b"));
    assert!(may(&["f"], "b"));
}

#[test]
fn dropping_where_everything_already_is_does_nothing() {
    let folders = [folder("a", "A", None), folder("b", "B", Some("a"))];
    let refs: Vec<&CoreDriveFolder> = folders.iter().collect();
    let held = file("f", "f.txt", "a", 1, false);
    let may = |ids: &[&str], target: &str| {
        may_drop(&[&held], &refs, &HashSet::new(), &dragged(ids), target)
    };

    assert!(!may(&["f", "b"], "a"));
    assert!(!may(&["a"], &default_drive_folder_id()));
    assert!(may(&["f", "b"], &default_drive_folder_id()));
}

#[test]
fn the_top_level_takes_a_nested_folder_and_a_trashed_folder_takes_nothing() {
    let folders = [
        folder("a", "A", None),
        folder("b", "B", Some("a")),
        folder("gone", "Gone", None),
    ];
    let refs: Vec<&CoreDriveFolder> = folders.iter().collect();
    let hidden: HashSet<String> = ["gone".to_string()].into();
    let may = |target: &str| may_drop(&[], &refs, &hidden, &dragged(&["b"]), target);

    assert!(may(&default_drive_folder_id()));
    assert!(!may("gone"));
    assert!(!may("never-was"));
}

fn fact<'a>(info: &'a Info, label: &str) -> &'a str {
    info.facts
        .iter()
        .find(|(each, _)| *each == label)
        .map_or("", |(_, value)| value)
}

fn about(files: &[CoreDriveFile], folders: &[CoreDriveFolder], ids: &[&str]) -> Info {
    let files: Vec<&CoreDriveFile> = files.iter().collect();
    let folders: Vec<&CoreDriveFolder> = folders.iter().collect();
    info(
        &files,
        &folders,
        &HashSet::new(),
        &dragged(ids),
        &TimeZone::UTC,
    )
    .expect("something to describe")
}

#[test]
fn a_file_goes_by_the_date_of_its_content_not_of_its_upload() {
    let root = default_drive_folder_id();
    let mut files = [
        file("old", "old.txt", &root, 1, false),
        file("new", "new.txt", &root, 1, false),
    ];
    files[0].modified_at = Some("2019-07-04T09:30:00Z".into());
    files[1].updated_at = Some("2026-01-01T10:00:00Z".into());

    let refs: Vec<&CoreDriveFile> = files.iter().collect();
    let none = HashSet::new();
    let view = DriveView::default();
    let snapshot = build_with(&refs, &[], &none, &none, view, "", "newest");
    assert_eq!(names(&snapshot), ["new.txt", "old.txt"]);
    assert_eq!(snapshot.rows[1].modified, "4 Jul 2019, 09:30");

    let info = about(&files, &[], &["old"]);
    assert_eq!(fact(&info, "Modified"), "4 Jul 2019, 09:30");
    assert_eq!(fact(&info, "Added"), "1 Dec 2026, 10:00");
}

#[test]
fn dates_are_shown_in_the_users_zone() {
    let stamp = Some("2026-07-09T23:30:00Z".to_string());
    let mut a = folder("a", "A", None);
    a.updated_at = stamp.clone();
    let mut f = file("f", "f.txt", &default_drive_folder_id(), 1, false);
    f.updated_at = stamp;
    let zone = TimeZone::get("Europe/London").unwrap();
    let none = HashSet::new();

    let snapshot = super::model::build(&Inputs {
        files: &[&f],
        folders: &[&a],
        hidden: &none,
        trash: &[],
        view: &DriveView::default(),
        expanded: &none,
        query: "",
        search_in_folder: false,
        limits: &Limits::default(),
        sort: "name",
        zone: &zone,
    });
    let shown: Vec<&str> = snapshot.rows.iter().map(|row| &*row.modified).collect();
    assert_eq!(shown, ["10 Jul 2026, 00:30"; 2]);

    for id in ["a", "f"] {
        let info = info(&[&f], &[&a], &none, &dragged(&[id]), &zone).unwrap();
        assert_eq!(fact(&info, "Modified"), "10 Jul 2026, 00:30");
    }
}

#[test]
fn a_files_properties_give_its_kind_size_and_place() {
    let folders = [folder("a", "A", None), folder("b", "B", Some("a"))];
    let files = [file("f", "report.pdf", "b", 2_400_000, false)];
    let info = about(&files, &folders, &["f"]);

    assert_eq!(fact(&info, "Kind"), "PDF");
    assert_eq!(fact(&info, "Size"), "2.4 MB (2,400,000 bytes)");
    assert_eq!(fact(&info, "Where"), "Drive / A / B");
    assert_eq!(info.place.as_deref(), Some("b"));
}

#[test]
fn a_folders_properties_count_everything_inside_it() {
    let folders = [folder("a", "A", None), folder("b", "B", Some("a"))];
    let files = [
        file("f", "f.txt", "a", 100, false),
        file("g", "g.txt", "b", 200, false),
    ];
    let info = about(&files, &folders, &["a"]);

    assert_eq!(fact(&info, "Contains"), "2 items");
    assert_eq!(fact(&info, "Total"), "2 files, 300 B");
    assert_eq!(fact(&info, "Where"), "Drive");
    let drive = about(&files, &folders, &[&default_drive_folder_id()]);
    assert_eq!(fact(&drive, "Contains"), "1 item");
    assert_eq!(fact(&drive, "Total"), "2 files, 300 B");
}

#[test]
fn several_picked_items_total_their_sizes_once() {
    let folders = [folder("a", "A", None)];
    let files = [
        file("f", "f.txt", "a", 100, false),
        file("g", "g.txt", &default_drive_folder_id(), 200, false),
    ];
    let info = about(&files, &folders, &["a", "f", "g"]);

    assert_eq!(info.title, "3 items");
    assert_eq!(fact(&info, "Selected"), "1 folder, 2 files");
    assert_eq!(fact(&info, "Total"), "2 files, 300 B");
}

#[test]
fn a_nested_folder_says_where_its_colour_comes_from() {
    let folders = [
        coloured("a", None, "#7aa2f7"),
        folder("b", "B", Some("a")),
        folder("c", "C", None),
    ];
    assert_eq!(fact(&about(&[], &folders, &["a"]), "Colour"), "Blue");
    let top = &folders[0].name;
    assert_eq!(
        fact(&about(&[], &folders, &["b"]), "Colour"),
        format!("From {top}")
    );
    assert_eq!(fact(&about(&[], &folders, &["c"]), "Colour"), "None");
}
