//! The Drive screen's rules: what a folder shows, in what order, and what a
//! file is called on screen. Pure, so the tests need no window.

use std::collections::{HashMap, HashSet};

use sealbook_core::{
    ancestor_ids, default_drive_folder_id, resolved_parents, CoreDriveFile, CoreDriveFolder,
};

use crate::display::format_timestamp;

/// Sort keys and what the menu calls them. Folders always come first.
pub const SORTS: [(&str, &str); 3] = [
    ("name", "Name"),
    ("newest", "Newest first"),
    ("largest", "Largest first"),
];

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
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderData {
    pub id: String,
    pub name: String,
    pub depth: i32,
    pub count: i32,
    pub has_children: bool,
    pub expanded: bool,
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
    pub sort: &'a str,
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
    if known.contains_key(&file.folder_id) {
        file.folder_id.clone()
    } else {
        default_drive_folder_id()
    }
}

/// Folders in tree order, shallowest first under each parent, by name.
pub fn tree_order(folders: &[&CoreDriveFolder], hidden: &HashSet<String>) -> Vec<(String, i32)> {
    let items = pairs(folders, hidden);
    let parents = resolved_parents(&items);
    let known = live(folders, hidden);
    let mut children: HashMap<Option<String>, Vec<&str>> = HashMap::new();
    for (id, _) in &items {
        children
            .entry(parents.get(id).cloned().flatten())
            .or_default()
            .push(id);
    }
    for siblings in children.values_mut() {
        siblings.sort_by_cached_key(|id| known[*id].name.to_lowercase());
    }
    let mut out = Vec::new();
    let mut stack: Vec<(&str, i32)> = children
        .get(&None)
        .into_iter()
        .flatten()
        .rev()
        .map(|id| (*id, 0))
        .collect();
    while let Some((id, depth)) = stack.pop() {
        out.push((id.to_string(), depth));
        if let Some(kids) = children.get(&Some(id.to_string())) {
            stack.extend(kids.iter().rev().map(|kid| (*kid, depth + 1)));
        }
    }
    out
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

/// What to call a file by its extension. The stored mime type is whatever the
/// uploading device said, so it is not trusted to decide anything.
pub fn kind_label(name: &str) -> &'static str {
    match extension(name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "tiff" | "svg" => "Image",
        "pdf" => "PDF",
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => "Video",
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" => "Audio",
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
    )
}

fn seconds(stamp: Option<&str>) -> i64 {
    stamp
        .and_then(|stamp| stamp.parse::<jiff::Timestamp>().ok())
        .map_or(0, |time| time.as_second())
}

fn modified_text(file: &CoreDriveFile) -> String {
    let at = seconds(file.updated_at.as_deref().or(file.created_at.as_deref()));
    if at == 0 {
        String::new()
    } else {
        format_timestamp(at)
    }
}

fn file_row(file: &CoreDriveFile, place: String) -> RowData {
    let size = file.file.as_ref().map_or(0, |entry| entry.byte_size);
    RowData {
        id: file.id.clone(),
        name: file.name.clone(),
        is_folder: false,
        kind: kind_label(&file.name).to_string(),
        size: format_size(size),
        modified: modified_text(file),
        place,
        previewable: file.preview.is_some(),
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

fn sorted_files<'a>(mut files: Vec<&'a CoreDriveFile>, sort: &str) -> Vec<&'a CoreDriveFile> {
    match sort {
        "newest" => files.sort_by_key(|file| {
            std::cmp::Reverse(seconds(
                file.updated_at.as_deref().or(file.created_at.as_deref()),
            ))
        }),
        "largest" => files.sort_by_key(|file| {
            std::cmp::Reverse(file.file.as_ref().map_or(0, |entry| entry.byte_size))
        }),
        _ => files.sort_by_cached_key(|file| file.name.to_lowercase()),
    }
    files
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

    let mut per_folder: HashMap<String, usize> = HashMap::new();
    for file in &visible_files {
        *per_folder.entry(container_of(file, &known)).or_default() += 1;
    }
    let mut child_counts: HashMap<String, usize> = HashMap::new();
    for (id, _) in &order {
        let parent = parents.get(id).cloned().flatten().unwrap_or(root.clone());
        *child_counts.entry(parent).or_default() += 1;
    }

    // The sidebar shows a folder when every ancestor is open.
    let mut shown_folders = Vec::new();
    for (id, depth) in &order {
        let ancestors = ancestor_ids(&pairs(inputs.folders, inputs.hidden), id);
        if ancestors
            .iter()
            .any(|ancestor| !inputs.expanded.contains(ancestor))
        {
            continue;
        }
        shown_folders.push(FolderData {
            id: id.clone(),
            name: known[id].name.clone(),
            depth: *depth,
            count: per_folder.get(id).copied().unwrap_or(0) as i32,
            has_children: child_counts.contains_key(id),
            expanded: inputs.expanded.contains(id),
        });
    }

    let mut snapshot = Snapshot {
        folders: shown_folders,
        root_file_count: per_folder.get(&root).copied().unwrap_or(0) as i32,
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
    if !needle.is_empty() {
        let scoped = inputs.search_in_folder && current != root;
        let items = pairs(inputs.folders, inputs.hidden);
        let under_current = |id: &str| ancestor_ids(&items, id).contains(&current);
        let mut folders: Vec<RowData> = order
            .iter()
            .filter(|(id, _)| !scoped || under_current(id))
            .filter(|(id, _)| known[id].name.to_lowercase().contains(&needle))
            .map(|(id, _)| folder_row(inputs, &known, id, &per_folder, &child_counts, true))
            .collect();
        let matched: Vec<&CoreDriveFile> = visible_files
            .iter()
            .copied()
            .filter(|file| {
                let place = container_of(file, &known);
                !scoped || place == current || under_current(&place)
            })
            .filter(|file| file.name.to_lowercase().contains(&needle))
            .collect();
        snapshot.rows.append(&mut folders);
        for file in sorted_files(matched, inputs.sort) {
            let place = place_text(&path_to(
                inputs.folders,
                inputs.hidden,
                &container_of(file, &known),
            ));
            snapshot.rows.push(file_row(file, place));
        }
        snapshot.title = if scoped {
            format!(
                "Search in {}: {}",
                known[&current].name,
                inputs.query.trim()
            )
        } else {
            format!("Search: {}", inputs.query.trim())
        };
        snapshot.empty_text = "Nothing matches".into();
        return snapshot;
    }

    let child_folders = order.iter().filter(|(id, _)| {
        parents
            .get(id)
            .cloned()
            .flatten()
            .unwrap_or_else(|| root.clone())
            == current
    });
    for (id, _) in child_folders {
        snapshot.rows.push(folder_row(
            inputs,
            &known,
            id,
            &per_folder,
            &child_counts,
            false,
        ));
    }
    let here: Vec<&CoreDriveFile> = visible_files
        .iter()
        .copied()
        .filter(|file| container_of(file, &known) == current)
        .collect();
    for file in sorted_files(here, inputs.sort) {
        snapshot.rows.push(file_row(file, String::new()));
    }
    snapshot.empty_text = "This folder is empty. Upload files or drop them here.".into();
    snapshot
}

fn folder_row(
    inputs: &Inputs,
    known: &HashMap<String, &CoreDriveFolder>,
    id: &str,
    per_folder: &HashMap<String, usize>,
    child_counts: &HashMap<String, usize>,
    with_place: bool,
) -> RowData {
    let folder = known[id];
    let items =
        per_folder.get(id).copied().unwrap_or(0) + child_counts.get(id).copied().unwrap_or(0);
    let place = if with_place {
        let mut crumbs = path_to(inputs.folders, inputs.hidden, id);
        crumbs.pop();
        place_text(&crumbs)
    } else {
        String::new()
    };
    RowData {
        id: id.to_string(),
        name: folder.name.clone(),
        is_folder: true,
        kind: "Folder".into(),
        size: count_text(items),
        modified: folder
            .updated_at
            .as_deref()
            .map(|stamp| seconds(Some(stamp)))
            .filter(|at| *at != 0)
            .map_or_else(String::new, format_timestamp),
        place,
        previewable: false,
    }
}

/// A folder as a "Move to" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub depth: i32,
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
        .flat_map(|id| sealbook_core::subtree_ids(&items, id))
        .collect();
    let mut out = vec![Target {
        id: default_drive_folder_id(),
        name: "Drive".into(),
        depth: 0,
    }];
    out.extend(
        tree_order(folders, hidden)
            .into_iter()
            .filter(|(id, _)| !blocked.contains(id))
            .map(|(id, depth)| Target {
                name: known[&id].name.clone(),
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

/// One file of a folder download, and the folder names from the downloaded
/// folder down to the one that holds it.
#[derive(Debug, PartialEq, Eq)]
pub struct ExportItem {
    pub dir: Vec<String>,
    pub file_id: String,
}

/// Every file under `id`, folders first-found first. The downloaded folder's own
/// name is the first segment, so the copy on disk is a folder of the same name.
pub fn export_plan(
    folders: &[&CoreDriveFolder],
    files: &[&CoreDriveFile],
    hidden: &HashSet<String>,
    id: &str,
) -> Vec<ExportItem> {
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
    let mut out = Vec::new();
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
        out.extend(inside.into_iter().map(|file| ExportItem {
            dir: dir.clone(),
            file_id: file.id.clone(),
        }));
    }
    // A folder at the top level that is not in the tree order (the root itself) holds
    // the files whose folder is gone.
    if id == root && !known.contains_key(&root) {
        let mut loose: Vec<&&CoreDriveFile> = files
            .iter()
            .filter(|file| !hidden.contains(&file.id) && container_of(file, &known) == root)
            .collect();
        loose.sort_by_cached_key(|file| file.name.to_lowercase());
        out.extend(loose.into_iter().map(|file| ExportItem {
            dir: Vec::new(),
            file_id: file.id.clone(),
        }));
    }
    out
}

/// What a file can be shown as in the app. Anything else is opened by the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Image,
    Text,
    External,
}

/// The largest picture fetched whole to be shown: it is held decoded, four bytes a pixel.
pub const IMAGE_PREVIEW_LIMIT: u64 = 32 * 1024 * 1024;

/// How much of a text file is read. Longer ones show their start, and say so.
pub const TEXT_PREVIEW_LIMIT: usize = 512 * 1024;

const IMAGE_TYPES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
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
    if IMAGE_TYPES.contains(&extension.as_str()) && size <= IMAGE_PREVIEW_LIMIT {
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
