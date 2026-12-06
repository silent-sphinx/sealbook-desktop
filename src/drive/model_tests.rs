use std::collections::HashSet;

use sealbook_core::{
    default_drive_folder_id, drive_file_parse, drive_file_write, drive_folder_parse,
    drive_folder_write, CoreDriveFile, CoreDriveFileDraft, CoreDriveFolder, CoreDriveFolderDraft,
    CoreNoteAttachment,
};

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
        sort,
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
    assert_eq!(kind_label("noextension"), "File");
    assert!(runs_programs("setup.EXE") && runs_programs("run.sh"));
    assert!(!runs_programs("photo.png"));
    // A name cannot pass as one type by looking like it.
    assert!(runs_programs("photo.png.command"));
}
