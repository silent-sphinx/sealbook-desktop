//! The Drive screen's rules: what a folder shows, in what order, and what a
//! file is called on screen. Pure, so the tests need no window.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use jiff::tz::TimeZone;
use jiff::Timestamp;
use sealbook_core::{
    ancestor_ids, default_drive_folder_id, resolved_parents, CoreDriveFile, CoreDriveFolder,
};
use sealbook_vault::transfers::safe_file_name;

use crate::app::tree::{self, inherited_colours, Forest};
use crate::contacts::books::PALETTE;
use crate::display::{counted, format_timestamp, name_key};
use crate::drive::filters::Limits;
use crate::media::{self, MediaKind};

/// Sort keys and what the menu calls them. Folders always come first.
pub const SORTS: [(&str, &str); 8] = [
    ("name", "Name A to Z"),
    ("name-desc", "Name Z to A"),
    ("newest", "Newest first"),
    ("oldest", "Oldest first"),
    ("largest", "Largest first"),
    ("smallest", "Smallest first"),
    ("kind", "Kind A to Z"),
    ("kind-desc", "Kind Z to A"),
];

/// Each table column with the order a click on its heading gives, then the one a
/// second click gives.
const COLUMN_SORTS: [(&str, &str, &str); 4] = [
    ("name", "name", "name-desc"),
    ("kind", "kind", "kind-desc"),
    ("size", "largest", "smallest"),
    ("modified", "newest", "oldest"),
];

/// The order a click on the heading of `column` changes `current` to.
pub fn sort_by_column(column: &str, current: &str) -> Option<&'static str> {
    let (_, first, second) = COLUMN_SORTS.iter().find(|(each, ..)| *each == column)?;
    Some(if current == *first { second } else { first })
}

/// The column `sort` goes by, and whether it runs from the highest down.
pub fn sorted_column(sort: &str) -> (&'static str, bool) {
    let column = COLUMN_SORTS
        .iter()
        .find(|(_, first, second)| sort == *first || sort == *second)
        .map_or("name", |(column, ..)| column);
    let down = matches!(sort, "name-desc" | "kind-desc" | "largest" | "newest");
    (column, down)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveView {
    /// A folder, the root's id for the top level.
    Folder(String),
    Trash,
}

impl Default for DriveView {
    fn default() -> Self {
        Self::Folder(default_drive_folder_id())
    }
}

impl DriveView {
    pub fn key(&self) -> String {
        match self {
            Self::Folder(id) => id.clone(),
            Self::Trash => "trash".into(),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "trash" => Self::Trash,
            "" => Self::default(),
            id => Self::Folder(id.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub id: String,
    pub name: String,
    pub is_folder: bool,
    /// "PDF", "Image" and so on, or "Folder".
    pub kind: String,
    pub size: String,
    pub modified: String,
    /// Where it lives, for a search that spans folders.
    pub place: String,
    /// The file has a thumbnail blob to fetch.
    pub previewable: bool,
    /// A folder's colour as hex, if its top-level folder has one.
    pub tone: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderData {
    pub id: String,
    pub name: String,
    pub depth: i32,
    pub count: i32,
    pub has_children: bool,
    pub expanded: bool,
    pub tone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashItem {
    pub id: String,
    pub days_left: Option<i64>,
    pub contained: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrashData {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub is_folder: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub title: String,
    pub crumbs: Vec<Crumb>,
    pub rows: Vec<RowData>,
    pub folders: Vec<FolderData>,
    pub trash: Vec<TrashData>,
    pub root_file_count: i32,
    pub empty_text: String,
    pub empty_detail: String,
    /// The rows are what a search found, not what the folder holds.
    pub searching: bool,
}

pub struct Inputs<'a> {
    pub files: &'a [&'a CoreDriveFile],
    pub folders: &'a [&'a CoreDriveFolder],
    pub hidden: &'a HashSet<String>,
    pub trash: &'a [TrashItem],
    pub view: &'a DriveView,
    pub expanded: &'a HashSet<String>,
    pub query: &'a str,
    /// Keeps a search to the open folder and the folders inside it.
    pub search_in_folder: bool,
    /// What else a search is narrowed by. Enough to search by with no text.
    pub limits: &'a Limits,
    pub sort: &'a str,
    /// The zone dates are shown in.
    pub zone: &'a TimeZone,
}

/// The live folders other than the root object, as `(id, parent)` pairs. A
/// parent that is the root, gone, trashed or part of a loop reads as no parent.
fn pairs(folders: &[&CoreDriveFolder], hidden: &HashSet<String>) -> Vec<(String, Option<String>)> {
    let root = default_drive_folder_id();
    folders
        .iter()
        .filter(|folder| folder.id != root && !hidden.contains(&folder.id))
        .map(|folder| (folder.id.clone(), folder.parent_id.clone()))
        .collect()
}

fn live<'a>(
    folders: &[&'a CoreDriveFolder],
    hidden: &HashSet<String>,
) -> HashMap<String, &'a CoreDriveFolder> {
    let root = default_drive_folder_id();
    folders
        .iter()
        .filter(|folder| folder.id != root && !hidden.contains(&folder.id))
        .map(|folder| (folder.id.clone(), *folder))
        .collect()
}

/// The folder a file shows in: its own when that is a live folder, else the root.
pub fn container_of(file: &CoreDriveFile, known: &HashMap<String, &CoreDriveFolder>) -> String {
    place_in(file, known, &default_drive_folder_id()).to_string()
}

/// `container_of` without a copy, for going through every file.
fn place_in<'a>(
    file: &'a CoreDriveFile,
    known: &HashMap<String, &CoreDriveFolder>,
    root: &'a str,
) -> &'a str {
    if known.contains_key(&file.folder_id) {
        &file.folder_id
    } else {
        root
    }
}

/// Folders in tree order, shallowest first under each parent, by name.
pub fn tree_order(folders: &[&CoreDriveFolder], hidden: &HashSet<String>) -> Vec<(String, i32)> {
    let items = pairs(folders, hidden);
    let parents = resolved_parents(&items);
    let known = live(folders, hidden);
    let mut by_name: Vec<&str> = items.iter().map(|(id, _)| id.as_str()).collect();
    by_name.sort_by_cached_key(|id| name_key(&known[*id].name));
    let forest = Forest::new(by_name.iter().map(|id| (*id, parents[*id].as_deref())));
    let mut out = Vec::new();
    forest.walk(|id, depth| {
        out.push((id.to_string(), depth));
        true
    });
    out
}

/// The colour each folder shows: its top-level folder's own. A folder under a
/// trashed or missing parent counts as top level, and an uncoloured one is absent.
pub fn tones(folders: &[&CoreDriveFolder], hidden: &HashSet<String>) -> HashMap<String, String> {
    let root = default_drive_folder_id();
    let live: Vec<&CoreDriveFolder> = folders
        .iter()
        .copied()
        .filter(|folder| folder.id != root && !hidden.contains(&folder.id))
        .collect();
    inherited_colours(&live)
}

pub fn is_top_level(folders: &[&CoreDriveFolder], hidden: &HashSet<String>, id: &str) -> bool {
    tree_order(folders, hidden)
        .iter()
        .any(|(folder, depth)| folder == id && *depth == 0)
}

/// The names from the top level down to `id`, root excluded.
pub fn path_to(folders: &[&CoreDriveFolder], hidden: &HashSet<String>, id: &str) -> Vec<Crumb> {
    let items = pairs(folders, hidden);
    let known = live(folders, hidden);
    let mut chain: Vec<String> = ancestor_ids(&items, id);
    chain.reverse();
    chain.push(id.to_string());
    chain
        .into_iter()
        .filter_map(|id| {
            known.get(&id).map(|folder| Crumb {
                id: id.clone(),
                name: folder.name.clone(),
            })
        })
        .collect()
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// What the account menu says about stored files, and how full its bar is.
/// There is no bar when the server sets no limit.
pub fn storage_summary(bytes: u64, max: Option<u64>) -> (String, Option<f32>) {
    match max {
        Some(max) => {
            let fraction = if max == 0 {
                1.0
            } else {
                (bytes as f64 / max as f64).clamp(0.0, 1.0) as f32
            };
            (
                format!("{} of {}", format_size(bytes), format_size(max)),
                Some(fraction),
            )
        }
        None => (format!("{} used · No limit", format_size(bytes)), None),
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// What a folder's kind is called, beside those of `kind_label`.
const FOLDER_KIND: &str = "Folder";

/// What to call a file by its extension. The stored mime type is whatever the
/// uploading device said, so it is not trusted to decide anything.
pub fn kind_label(name: &str) -> &'static str {
    match extension(name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "tiff" | "svg" | "nef" => {
            "Image"
        }
        "pdf" => "PDF",
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => "Video",
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" | "opus" | "amr" => "Audio",
        "zip" | "gz" | "tar" | "7z" | "rar" | "bz2" | "xz" | "dmg" | "iso" => "Archive",
        "doc" | "docx" | "odt" | "rtf" | "pages" => "Document",
        "xls" | "xlsx" | "ods" | "csv" | "numbers" => "Spreadsheet",
        "ppt" | "pptx" | "odp" | "key" => "Presentation",
        "txt" | "md" | "log" | "json" | "xml" | "yaml" | "yml" | "toml" | "rs" | "py" | "html"
        | "css" => "Text",
        "" => "File",
        _ => "File",
    }
}

/// Whether opening the file would run a program, which the person is asked
/// about first. Chosen by extension, never by the stored mime type.
pub fn runs_programs(name: &str) -> bool {
    matches!(
        extension(name).as_str(),
        "app"
            | "command"
            | "sh"
            | "exe"
            | "bat"
            | "cmd"
            | "msi"
            | "jar"
            | "apk"
            | "pkg"
            | "scr"
            | "com"
            | "ps1"
            | "vbs"
            | "workflow"
            | "action"
            | "terminal"
            | "appimage"
            | "run"
            | "dmg"
            | "deb"
            | "rpm"
            | "lnk"
            | "desktop"
            | "url"
            | "webloc"
            | "tool"
            | "mpkg"
            | "prefpane"
            | "fileloc"
            | "inetloc"
            | "js"
            | "jse"
            | "vbe"
            | "wsf"
            | "wsh"
            | "hta"
            | "reg"
            | "cpl"
            | "pif"
            | "msp"
            | "msix"
            | "msixbundle"
            | "appx"
            | "appxbundle"
            | "application"
            | "scf"
            | "jnlp"
            | "psm1"
    )
}

/// `runs_programs` for the name the copy on disk will have, which loses trailing
/// dots and spaces and is cut when long.
pub fn opens_as_program(name: &str) -> bool {
    runs_programs(&safe_file_name(name))
}

fn moment(stamp: Option<&str>) -> Option<Timestamp> {
    stamp
        .and_then(|stamp| stamp.parse::<Timestamp>().ok())
        .filter(|time| time.as_second() != 0)
}

fn seconds(stamp: Option<&str>) -> i64 {
    moment(stamp).map_or(0, |time| time.as_second())
}

fn moment_text(stamp: Option<&str>, zone: &TimeZone) -> String {
    moment(stamp).map_or_else(String::new, |time| format_timestamp(time, zone))
}

fn file_row(file: &CoreDriveFile, place: String, zone: &TimeZone) -> RowData {
    let size = file.file.as_ref().map_or(0, |entry| entry.byte_size);
    RowData {
        id: file.id.clone(),
        name: file.name.clone(),
        is_folder: false,
        kind: kind_label(&file.name).to_string(),
        size: format_size(size),
        modified: moment_text(last_stamp(file), zone),
        place,
        previewable: file.preview.is_some(),
        tone: None,
    }
}

fn count_text(count: usize) -> String {
    match count {
        0 => "Empty".into(),
        1 => "1 item".into(),
        count => format!("{count} items"),
    }
}

fn place_text(crumbs: &[Crumb]) -> String {
    let mut parts = vec!["Drive".to_string()];
    parts.extend(crumbs.iter().map(|crumb| crumb.name.clone()));
    parts.join(" / ")
}

/// When a file's content was last changed. One stored without that date has the
/// day it was last renamed or moved, or else added.
fn last_stamp(file: &CoreDriveFile) -> Option<&str> {
    file.modified_at
        .as_deref()
        .or(file.updated_at.as_deref())
        .or(file.created_at.as_deref())
}

fn changed_at(file: &CoreDriveFile) -> i64 {
    seconds(last_stamp(file))
}

/// Files that tie are in name order.
fn sorted_files<'a>(mut files: Vec<&'a CoreDriveFile>, sort: &str) -> Vec<&'a CoreDriveFile> {
    files.sort_by_cached_key(|file| name_key(&file.name));
    match sort {
        "name-desc" => files.reverse(),
        "kind" => files.sort_by_key(|file| kind_label(&file.name)),
        "kind-desc" => files.sort_by_key(|file| Reverse(kind_label(&file.name))),
        "newest" => files.sort_by_cached_key(|file| Reverse(changed_at(file))),
        "oldest" => files.sort_by_cached_key(|file| changed_at(file)),
        "largest" => files.sort_by_key(|file| Reverse(byte_size(file))),
        "smallest" => files.sort_by_key(|file| byte_size(file)),
        _ => {}
    }
    files
}

/// Folders are all one kind and have no size of their own, so those orders
/// leave them by name.
fn sorted_folders<'a>(
    mut ids: Vec<&'a String>,
    known: &HashMap<String, &CoreDriveFolder>,
    sort: &str,
) -> Vec<&'a String> {
    let changed_at = |id: &String| seconds(known[id].updated_at.as_deref());
    ids.sort_by_cached_key(|id| name_key(&known[*id].name));
    match sort {
        "name-desc" => ids.reverse(),
        "newest" => ids.sort_by_cached_key(|id| Reverse(changed_at(id))),
        "oldest" => ids.sort_by_cached_key(|id| changed_at(id)),
        _ => {}
    }
    ids
}

pub fn build(inputs: &Inputs) -> Snapshot {
    let known = live(inputs.folders, inputs.hidden);
    let order = tree_order(inputs.folders, inputs.hidden);
    let parents = resolved_parents(&pairs(inputs.folders, inputs.hidden));
    let root = default_drive_folder_id();
    let visible_files: Vec<&CoreDriveFile> = inputs
        .files
        .iter()
        .copied()
        .filter(|file| !inputs.hidden.contains(&file.id))
        .collect();

    let parent_of = |id: &str| parents.get(id).and_then(Option::as_deref);

    let mut per_folder: HashMap<&str, usize> = HashMap::new();
    for file in &visible_files {
        *per_folder.entry(place_in(file, &known, &root)).or_default() += 1;
    }
    let mut child_counts: HashMap<&str, usize> = HashMap::new();
    for (id, _) in &order {
        *child_counts
            .entry(parent_of(id).unwrap_or(&root))
            .or_default() += 1;
    }

    let tones = tones(inputs.folders, inputs.hidden);

    // The sidebar shows a folder when every ancestor is open. A parent comes
    // before its children, so its own answer is known by then.
    let mut shown_folders = Vec::new();
    let mut shown_ids: HashSet<&str> = HashSet::new();
    for (id, depth) in &order {
        if parent_of(id)
            .is_some_and(|parent| !shown_ids.contains(parent) || !inputs.expanded.contains(parent))
        {
            continue;
        }
        shown_ids.insert(id);
        shown_folders.push(FolderData {
            id: id.clone(),
            name: known[id].name.clone(),
            depth: *depth,
            count: per_folder.get(id.as_str()).copied().unwrap_or(0) as i32,
            has_children: child_counts.contains_key(id.as_str()),
            expanded: inputs.expanded.contains(id),
            tone: tones.get(id).cloned(),
        });
    }

    let mut snapshot = Snapshot {
        folders: shown_folders,
        root_file_count: per_folder.get(root.as_str()).copied().unwrap_or(0) as i32,
        ..Snapshot::default()
    };

    if *inputs.view == DriveView::Trash {
        snapshot.title = "Trash".into();
        snapshot.empty_text = "The trash is empty".into();
        snapshot.trash = inputs
            .trash
            .iter()
            .filter_map(|item| {
                let (title, is_folder) =
                    if let Some(file) = inputs.files.iter().find(|file| file.id == item.id) {
                        (file.name.clone(), false)
                    } else {
                        let folder = inputs.folders.iter().find(|f| f.id == item.id)?;
                        (folder.name.clone(), true)
                    };
                Some(TrashData {
                    id: item.id.clone(),
                    title,
                    detail: crate::app::trash_list::detail(item.days_left, item.contained),
                    is_folder,
                })
            })
            .collect();
        return snapshot;
    }

    let DriveView::Folder(current) = inputs.view else {
        return snapshot;
    };
    let current = if *current == root || known.contains_key(current) {
        current.clone()
    } else {
        root.clone()
    };
    snapshot.crumbs = path_to(inputs.folders, inputs.hidden, &current);
    snapshot.title = snapshot
        .crumbs
        .last()
        .map_or_else(|| "Drive".to_string(), |crumb| crumb.name.clone());

    let needle = inputs.query.trim().to_lowercase();
    snapshot.searching = !needle.is_empty() || inputs.limits.any();
    if snapshot.searching {
        let scoped = inputs.search_in_folder && current != root;
        let inside: HashSet<String> = if scoped {
            sealbook_core::subtree_ids(&pairs(inputs.folders, inputs.hidden), &current)
                .into_iter()
                .collect()
        } else {
            HashSet::new()
        };
        // Many matches share a folder, and its path is the same for all of them.
        let mut paths: HashMap<String, String> = HashMap::new();
        let mut path_of = |id: &str| {
            paths
                .entry(id.to_string())
                .or_insert_with(|| place_text(&path_to(inputs.folders, inputs.hidden, id)))
                .clone()
        };
        let matched_folders: Vec<&String> = order
            .iter()
            .map(|(id, _)| id)
            .filter(|id| !scoped || (**id != current && inside.contains(*id)))
            .filter(|id| {
                let folder = known[*id];
                let changed = seconds(folder.updated_at.as_deref());
                folder.name.to_lowercase().contains(&needle)
                    && inputs.limits.allow(FOLDER_KIND, changed, None)
            })
            .collect();
        let matched: Vec<&CoreDriveFile> = visible_files
            .iter()
            .copied()
            .filter(|file| !scoped || inside.contains(place_in(file, &known, &root)))
            .filter(|file| {
                let size = Some(byte_size(file));
                let kind = kind_label(&file.name);
                file.name.to_lowercase().contains(&needle)
                    && inputs.limits.allow(kind, changed_at(file), size)
            })
            .collect();
        for id in sorted_folders(matched_folders, &known, inputs.sort) {
            snapshot.rows.push(RowData {
                tone: tones.get(id).cloned(),
                place: path_of(parent_of(id).unwrap_or(&root)),
                ..folder_row(&known, id, &per_folder, &child_counts, inputs.zone)
            });
        }
        for file in sorted_files(matched, inputs.sort) {
            let place = path_of(place_in(file, &known, &root));
            snapshot.rows.push(file_row(file, place, inputs.zone));
        }
        snapshot.title = if scoped {
            format!("Search in {}", known[&current].name)
        } else {
            "Search".into()
        };
        if !needle.is_empty() {
            snapshot.title += &format!(": {}", inputs.query.trim());
        }
        snapshot.empty_text = "Nothing matches".into();
        if inputs.limits.any() {
            snapshot.empty_detail = "Clear the filters to see more.".into();
        }
        return snapshot;
    }

    let child_folders: Vec<&String> = order
        .iter()
        .map(|(id, _)| id)
        .filter(|id| parent_of(id).unwrap_or(&root) == current)
        .collect();
    for id in sorted_folders(child_folders, &known, inputs.sort) {
        snapshot.rows.push(RowData {
            tone: tones.get(id).cloned(),
            ..folder_row(&known, id, &per_folder, &child_counts, inputs.zone)
        });
    }
    let here: Vec<&CoreDriveFile> = visible_files
        .iter()
        .copied()
        .filter(|file| place_in(file, &known, &root) == current)
        .collect();
    for file in sorted_files(here, inputs.sort) {
        snapshot
            .rows
            .push(file_row(file, String::new(), inputs.zone));
    }
    snapshot.empty_text = "This folder is empty".into();
    snapshot.empty_detail = "Upload files or drop them here.".into();
    snapshot
}

fn folder_row(
    known: &HashMap<String, &CoreDriveFolder>,
    id: &str,
    per_folder: &HashMap<&str, usize>,
    child_counts: &HashMap<&str, usize>,
    zone: &TimeZone,
) -> RowData {
    let folder = known[id];
    let items =
        per_folder.get(id).copied().unwrap_or(0) + child_counts.get(id).copied().unwrap_or(0);
    RowData {
        id: id.to_string(),
        name: folder.name.clone(),
        is_folder: true,
        kind: FOLDER_KIND.into(),
        size: count_text(items),
        modified: moment_text(folder.updated_at.as_deref(), zone),
        place: String::new(),
        previewable: false,
        tone: None,
    }
}

/// `ids` without anything that sits inside a folder also in `ids`, so acting on
/// the folder does not act on its contents a second time.
pub fn outermost(
    files: &[&CoreDriveFile],
    folders: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    ids: &[String],
) -> Vec<String> {
    let known = live(folders, hidden);
    let mut items = pairs(folders, hidden);
    items.extend(
        files
            .iter()
            .map(|file| (file.id.clone(), Some(container_of(file, &known)))),
    );
    tree::outermost(&items, ids)
}

/// A folder as a "Move to" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub depth: i32,
    pub tone: Option<String>,
}

/// Where `moving` could go: the top level and every live folder, minus the
/// folders themselves and what is inside them, which would make a loop.
pub fn targets(
    folders: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    moving: &[String],
) -> Vec<Target> {
    let items = pairs(folders, hidden);
    let known = live(folders, hidden);
    let blocked: HashSet<String> = moving
        .iter()
        .filter(|id| known.contains_key(*id))
        .flat_map(|id| sealbook_core::subtree_ids(&items, id))
        .collect();
    let tones = tones(folders, hidden);
    let mut out = vec![Target {
        id: default_drive_folder_id(),
        name: "Drive".into(),
        depth: 0,
        tone: None,
    }];
    out.extend(
        tree_order(folders, hidden)
            .into_iter()
            .filter(|(id, _)| !blocked.contains(id))
            .map(|(id, depth)| Target {
                name: known[&id].name.clone(),
                tone: tones.get(&id).cloned(),
                id,
                depth: depth + 1,
            }),
    );
    out
}

/// Whether `id` may be put in `parent`, which must be the root or a live folder.
pub fn may_move_folder(
    folders: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    id: &str,
    parent: &str,
) -> bool {
    let root = default_drive_folder_id();
    let items = pairs(folders, hidden);
    if parent == root {
        return true;
    }
    sealbook_core::may_reparent(&items, id, Some(parent))
}

/// Whether dropping `ids` on `target` would move at least one of them, and put no
/// folder inside itself.
pub fn may_drop(
    files: &[&CoreDriveFile],
    folders: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    ids: &[String],
    target: &str,
) -> bool {
    let root = default_drive_folder_id();
    let known = live(folders, hidden);
    if target != root && !known.contains_key(target) {
        return false;
    }
    let mut moves = false;
    for id in ids {
        let place = if let Some(file) = files.iter().find(|file| file.id == *id) {
            container_of(file, &known)
        } else if let Some(folder) = known.get(id) {
            if !may_move_folder(folders, hidden, id, target) {
                return false;
            }
            parent_of(folder, &known)
        } else {
            continue;
        };
        moves |= place != target;
    }
    moves
}

/// What the info pane says about a file, a folder, the whole drive or several things.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// Empty when it stands for several things or the whole drive.
    pub id: String,
    pub title: String,
    pub is_folder: bool,
    /// "PDF", "Image" and so on, which picks the icon.
    pub kind: String,
    pub tone: Option<String>,
    /// The folder "Where" names and opens.
    pub place: Option<String>,
    pub facts: Vec<(&'static str, String)>,
}

const SHADES: [&str; 11] = [
    "Red", "Orange", "Amber", "Green", "Teal", "Sky", "Blue", "Indigo", "Violet", "Pink", "Grey",
];

/// A stored colour in words. One from outside the palette is shown as written.
fn colour_name(hex: &str) -> String {
    for (row, shades) in PALETTE.iter().enumerate() {
        if let Some(column) = shades
            .iter()
            .position(|each| each.eq_ignore_ascii_case(hex))
        {
            let name = SHADES[column];
            return match row {
                0 => format!("Light {}", name.to_lowercase()),
                2 => format!("Dark {}", name.to_lowercase()),
                _ => name.to_string(),
            };
        }
    }
    hex.to_string()
}

fn exact_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format_size(bytes);
    }
    let digits = bytes.to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{} ({grouped} bytes)", format_size(bytes))
}

fn byte_size(file: &CoreDriveFile) -> u64 {
    file.file.as_ref().map_or(0, |entry| entry.byte_size)
}

/// The folder holding `folder`, the root when its parent is gone or trashed.
pub fn parent_of(folder: &CoreDriveFolder, known: &HashMap<String, &CoreDriveFolder>) -> String {
    folder
        .parent_id
        .clone()
        .filter(|parent| known.contains_key(parent))
        .unwrap_or_else(default_drive_folder_id)
}

/// The facts about `ids`: one file, one folder (the root's id for the whole
/// drive) or several of either. `None` when nothing named is there.
pub fn info(
    files: &[&CoreDriveFile],
    folders: &[&CoreDriveFolder],
    hidden: &HashSet<String>,
    ids: &[String],
    zone: &TimeZone,
) -> Option<Info> {
    let dated = |facts: &mut Vec<(&'static str, String)>, label, stamp: Option<&str>| {
        if let Some(time) = moment(stamp) {
            facts.push((label, format_timestamp(time, zone)));
        }
    };
    let root = default_drive_folder_id();
    let known = live(folders, hidden);
    let items = pairs(folders, hidden);
    let live_files: Vec<&&CoreDriveFile> = files
        .iter()
        .filter(|file| !hidden.contains(&file.id))
        .collect();
    // The files in a folder and in everything inside it.
    let held = |id: &str| -> Vec<&&CoreDriveFile> {
        if id == root {
            return live_files.clone();
        }
        let inside: HashSet<String> = sealbook_core::subtree_ids(&items, id).into_iter().collect();
        live_files
            .iter()
            .filter(|file| inside.contains(place_in(file, &known, &root)))
            .copied()
            .collect()
    };
    let total = |held: &[&&CoreDriveFile]| {
        let bytes = held.iter().map(|file| byte_size(file)).sum();
        format!("{}, {}", counted(held.len(), "file"), format_size(bytes))
    };
    let children = |id: &str| {
        let folders = known
            .values()
            .filter(|folder| parent_of(folder, &known) == id)
            .count();
        let files = live_files
            .iter()
            .filter(|file| place_in(file, &known, &root) == id)
            .count();
        count_text(folders + files)
    };
    let place_of = |id: &str| place_text(&path_to(folders, hidden, id));

    match ids {
        [id] if *id == root => Some(Info {
            title: "Drive".into(),
            is_folder: true,
            kind: "Folder".into(),
            facts: vec![
                ("Kind", "Folder".into()),
                ("Contains", children(&root)),
                ("Total", total(&held(&root))),
            ],
            ..Info::default()
        }),
        [id] => {
            if let Some(file) = live_files.iter().find(|file| file.id == *id) {
                let kind = kind_label(&file.name);
                let place = container_of(file, &known);
                let mut facts = vec![("Kind", kind.to_string())];
                if let Some(entry) = &file.file {
                    facts.push(("Size", exact_size(entry.byte_size)));
                    if let (Some(width), Some(height)) = (entry.width, entry.height) {
                        facts.push(("Dimensions", format!("{width} \u{d7} {height}")));
                    }
                }
                facts.push(("Where", place_of(&place)));
                dated(&mut facts, "Added", file.created_at.as_deref());
                dated(&mut facts, "Modified", last_stamp(file));
                return Some(Info {
                    id: file.id.clone(),
                    title: file.name.clone(),
                    is_folder: false,
                    kind: kind.into(),
                    tone: None,
                    place: Some(place),
                    facts,
                });
            }
            let folder = known.get(id)?;
            let place = parent_of(folder, &known);
            let tone = tones(folders, hidden).remove(id);
            let colour = match &tone {
                None => "None".to_string(),
                Some(hex) if is_top_level(folders, hidden, id) => colour_name(hex),
                Some(_) => path_to(folders, hidden, id)
                    .first()
                    .map_or_else(String::new, |top| format!("From {}", top.name)),
            };
            let mut facts = vec![
                ("Kind", "Folder".into()),
                ("Contains", children(id)),
                ("Total", total(&held(id))),
                ("Where", place_of(&place)),
                ("Colour", colour),
            ];
            dated(&mut facts, "Created", folder.created_at.as_deref());
            dated(&mut facts, "Modified", folder.updated_at.as_deref());
            Some(Info {
                id: id.clone(),
                title: folder.name.clone(),
                is_folder: true,
                kind: "Folder".into(),
                tone,
                place: Some(place),
                facts,
            })
        }
        _ => {
            let folder_count = ids.iter().filter(|id| known.contains_key(*id)).count();
            let by_id: HashMap<&str, &&CoreDriveFile> = live_files
                .iter()
                .map(|file| (file.id.as_str(), *file))
                .collect();
            let file_count = ids
                .iter()
                .filter(|id| by_id.contains_key(id.as_str()))
                .count();
            if folder_count + file_count == 0 {
                return None;
            }
            // A ticked file inside a ticked folder is counted once.
            let mut all: Vec<&&CoreDriveFile> = Vec::new();
            for id in outermost(files, folders, hidden, ids) {
                match by_id.get(id.as_str()) {
                    Some(file) => all.push(file),
                    None if known.contains_key(&id) => all.extend(held(&id)),
                    None => {}
                }
            }
            Some(Info {
                title: counted(folder_count + file_count, "item"),
                kind: "File".into(),
                facts: vec![
                    (
                        "Selected",
                        format!(
                            "{}, {}",
                            counted(folder_count, "folder"),
                            counted(file_count, "file")
                        ),
                    ),
                    ("Total", total(&all)),
                ],
                ..Info::default()
            })
        }
    }
}

/// One file of a folder download, and the folder names from the downloaded
/// folder down to the one that holds it.
#[derive(Debug, PartialEq, Eq)]
pub struct ExportItem {
    pub dir: Vec<String>,
    pub file_id: String,
}

/// What a folder download writes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ExportPlan {
    /// Every folder, empty ones too, as names from the downloaded folder down.
    pub dirs: Vec<Vec<String>>,
    pub files: Vec<ExportItem>,
}

/// Every folder and file under `id`, folders first-found first. The downloaded folder's own
/// name is the first segment, so the copy on disk is a folder of the same name.
pub fn export_plan(
    folders: &[&CoreDriveFolder],
    files: &[&CoreDriveFile],
    hidden: &HashSet<String>,
    id: &str,
) -> ExportPlan {
    let items = pairs(folders, hidden);
    let known = live(folders, hidden);
    let root = default_drive_folder_id();
    let held: HashSet<String> = if id == root {
        known.keys().cloned().collect()
    } else {
        sealbook_core::subtree_ids(&items, id).into_iter().collect()
    };
    // The top of the drive has no name of its own to put on disk.
    let skip = if id == root {
        0
    } else {
        path_to(folders, hidden, id).len().saturating_sub(1)
    };
    let mut plan = ExportPlan::default();
    for folder in tree_order(folders, hidden)
        .into_iter()
        .map(|(folder, _)| folder)
        .filter(|folder| held.contains(folder))
    {
        let dir: Vec<String> = path_to(folders, hidden, &folder)
            .into_iter()
            .skip(skip)
            .map(|crumb| crumb.name)
            .collect();
        let mut inside: Vec<&&CoreDriveFile> = files
            .iter()
            .filter(|file| !hidden.contains(&file.id) && container_of(file, &known) == folder)
            .collect();
        inside.sort_by_cached_key(|file| file.name.to_lowercase());
        plan.files.extend(inside.into_iter().map(|file| ExportItem {
            dir: dir.clone(),
            file_id: file.id.clone(),
        }));
        plan.dirs.push(dir);
    }
    // A folder at the top level that is not in the tree order (the root itself) holds
    // the files whose folder is gone.
    if id == root && !known.contains_key(&root) {
        let mut loose: Vec<&&CoreDriveFile> = files
            .iter()
            .filter(|file| !hidden.contains(&file.id) && container_of(file, &known) == root)
            .collect();
        loose.sort_by_cached_key(|file| file.name.to_lowercase());
        plan.files.extend(loose.into_iter().map(|file| ExportItem {
            dir: Vec::new(),
            file_id: file.id.clone(),
        }));
    }
    plan
}

/// What a file can be shown as in the app. Anything else is opened by the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Image,
    Text,
    Media(MediaKind),
    External,
}

/// The largest picture fetched whole to be shown: it is held decoded, four bytes a pixel.
pub const IMAGE_PREVIEW_LIMIT: u64 = 32 * 1024 * 1024;
pub const NEF_PREVIEW_LIMIT: u64 = 64 * 1024 * 1024;

pub fn image_preview_limit(name: &str) -> u64 {
    if extension(name) == "nef" {
        NEF_PREVIEW_LIMIT
    } else {
        IMAGE_PREVIEW_LIMIT
    }
}

/// How much of a text file is read. Longer ones show their start, and say so.
pub const TEXT_PREVIEW_LIMIT: usize = 512 * 1024;

const IMAGE_TYPES: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "nef"];
const TEXT_TYPES: [&str; 24] = [
    "txt", "md", "markdown", "csv", "tsv", "json", "log", "toml", "yaml", "yml", "xml", "ini",
    "cfg", "conf", "rs", "py", "js", "ts", "css", "sh", "sql", "tex", "rtf", "html",
];

/// Chosen from the name, since the stored type is whatever the uploading device
/// said. SVG is text, never drawn, and `.html` shows as its source.
pub fn preview_kind(name: &str, size: u64) -> PreviewKind {
    let extension = name
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_lowercase();
    if let Some(kind) = media::kind_of(name) {
        PreviewKind::Media(kind)
    } else if IMAGE_TYPES.contains(&extension.as_str())
        && (extension != "nef" || cfg!(target_os = "macos"))
        && size <= image_preview_limit(name)
    {
        PreviewKind::Image
    } else if TEXT_TYPES.contains(&extension.as_str()) || extension == "svg" {
        PreviewKind::Text
    } else {
        PreviewKind::External
    }
}

/// The text a file's first bytes hold, or `None` when they are not text. A cut
/// through the middle of a character at the end of a truncated read is dropped
/// rather than refused.
pub fn text_of(bytes: &[u8], truncated: bool) -> Option<String> {
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_string()),
        Err(error) if truncated && error.error_len().is_none() => {
            Some(String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned())
        }
        Err(_) => None,
    }
}
