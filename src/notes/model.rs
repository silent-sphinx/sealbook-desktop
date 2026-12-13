//! What the Notes screen shows, worked out from the vault's notes and notebooks
//! with no Slint in sight, so it can be tested on its own. The rules follow the
//! web's `note.ts` and `NotesView.tsx`.

use std::collections::{HashMap, HashSet};

use super::editor::doc;
use crate::app::menu::{Section, Tone};
use crate::app::trash_list;
use crate::app::tree::{self, pairs, top_levels, Forest};
use sealbook_core::markdown::{self, NOTE_LINK_PREFIX};
use sealbook_core::{
    ancestor_ids, default_notebook_id, may_reparent, name_key, notebook_tone, order_by_recency,
    order_containers, resolved_parents, subtree_ids, CoreNote, CoreNoteDraft, CoreNotebook,
    CoreOrderItem, DEFAULT_NOTEBOOK_NAME,
};

/// How many notes the overview lists.
const RECENT_LIMIT: usize = 12;
const PREVIEW_LENGTH: usize = 140;
/// Mirrors the protocol's `MAX_PADDED_OBJECT_SIZE`.
const MAX_PADDED_OBJECT_SIZE: usize = 8 * 1024 * 1024;
/// The envelope's other keys: version, contentType, tombstone, revision.
const ENVELOPE_OVERHEAD: usize = 256;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub enum NotesView {
    #[default]
    Overview,
    Notebook(String),
    Trash,
}

impl NotesView {
    pub fn key(&self) -> String {
        match self {
            Self::Overview => "overview".into(),
            Self::Trash => "trash".into(),
            Self::Notebook(id) => id.clone(),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "overview" => Self::Overview,
            "trash" => Self::Trash,
            id => Self::Notebook(id.to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteSort {
    #[default]
    Updated,
    CreatedNewest,
    CreatedOldest,
    TitleAscending,
    TitleDescending,
}

impl NoteSort {
    /// What device prefs store, so a rename of a label never loses a choice.
    pub fn key(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::CreatedNewest => "createdNewest",
            Self::CreatedOldest => "createdOldest",
            Self::TitleAscending => "titleAsc",
            Self::TitleDescending => "titleDesc",
        }
    }

    /// An unknown key reads as the default.
    pub fn from_key(key: &str) -> Self {
        SORTS
            .iter()
            .map(|(sort, _)| *sort)
            .find(|sort| sort.key() == key)
            .unwrap_or_default()
    }
}

pub const SORTS: [(NoteSort, &str); 5] = [
    (NoteSort::Updated, "Recently updated"),
    (NoteSort::CreatedNewest, "Newest created"),
    (NoteSort::CreatedOldest, "Oldest created"),
    (NoteSort::TitleAscending, "Title A to Z"),
    (NoteSort::TitleDescending, "Title Z to A"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub notebook_name: String,
    pub tone: String,
    pub updated: String,
    pub created: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotebookData {
    pub id: String,
    pub name: String,
    pub count: i32,
    pub depth: i32,
    pub tone: String,
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrashData {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub is_notebook: bool,
}

/// One item in the trash, as core's trash rules list it.
pub struct TrashItem {
    pub id: String,
    pub days_left: Option<i64>,
    /// How many items went into the trash with it, itself not counted.
    pub contained: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub title: String,
    /// The viewed notebook's ancestors, outermost first, as (id, name).
    pub crumbs: Vec<(String, String)>,
    pub rows: Vec<RowData>,
    /// How many notes the pane stands for, which on the overview is more than it lists.
    pub total: i32,
    /// The heading above the overview's list.
    pub heading: String,
    pub notebooks: Vec<NotebookData>,
    pub archived_notebooks: Vec<NotebookData>,
    /// The overview's top-level notebooks, or the viewed notebook's children.
    pub covers: Vec<NotebookData>,
    pub trash: Vec<TrashData>,
    pub trash_count: i32,
    pub empty_title: String,
    pub empty_detail: String,
    pub notebook_archived: bool,
}

pub struct Inputs<'a> {
    pub notes: &'a [&'a CoreNote],
    pub notebooks: &'a [&'a CoreNotebook],
    /// Ids the trash hides, whether trashed themselves or inside something trashed.
    pub hidden: &'a HashSet<String>,
    pub trash: &'a [TrashItem],
    pub view: &'a NotesView,
    pub query: &'a str,
    pub sort: NoteSort,
}

/// Title first: it is short, and it is what a search is usually reaching for.
pub fn matches(note: &CoreNote, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    needle.is_empty()
        || note.title.to_lowercase().contains(&needle)
        || note.body.to_lowercase().contains(&needle)
}

/// One line of plain text for a list row. The body is cut before it is parsed,
/// so a megabyte-long note costs the same as a short one.
pub fn preview(body: &str) -> String {
    let head: String = body.chars().take(PREVIEW_LENGTH * 4).collect();
    let plain = markdown::plain_text(&markdown::parse(&head));
    if plain.chars().count() <= PREVIEW_LENGTH {
        return plain;
    }
    let cut: String = plain.chars().take(PREVIEW_LENGTH).collect();
    let cut = match cut.rfind(' ') {
        Some(space) if cut[..space].chars().count() > PREVIEW_LENGTH / 2 => &cut[..space],
        _ => &cut,
    };
    format!("{}...", cut.trim_end())
}

/// Runs beginning with a letter or digit, so markdown punctuation does not count.
pub fn word_count(body: &str) -> usize {
    let mut count = 0;
    let mut in_word = false;
    for c in body.chars() {
        let continues = c.is_alphanumeric() || (in_word && matches!(c, '\'' | '’' | '_' | '-'));
        if continues && !in_word {
            count += 1;
        }
        in_word = continues;
    }
    count
}

/// Whether a written payload will fit one vault object. The payload is escaped
/// again inside the sealed envelope, so its encoded size is what counts.
pub fn payload_fits(written: &str) -> bool {
    let sealed = serde_json::to_string(written).map_or(usize::MAX, |quoted| quoted.len());
    sealed.saturating_add(ENVELOPE_OVERHEAD + 4) <= MAX_PADDED_OBJECT_SIZE
}

/// A draft that writes `note` back unchanged. `pinned` is left alone, since
/// there is no control for it here.
pub fn draft_of(note: &CoreNote) -> CoreNoteDraft {
    CoreNoteDraft {
        title: note.title.clone(),
        body: note.body.clone(),
        notebook_id: note.notebook_id.clone(),
        parent_id: note.parent_id.clone(),
        attachments: note.attachments.clone(),
        created_at: note.created_at.clone(),
        pinned: None,
        raw: Some(note.raw.clone()),
    }
}

/// The note as a file: its title as the heading, then the body.
pub fn single_export(note: &CoreNote) -> String {
    match note.title.trim() {
        "" => note.body.clone(),
        title => format!("# {title}\n\n{}", note.body),
    }
}

pub fn file_name_for(title: &str) -> String {
    let kept: String = title
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
        .collect();
    let base = match kept.trim() {
        "" => "note",
        trimmed => trimmed,
    };
    format!("{}.md", base.chars().take(60).collect::<String>())
}

/// A stored timestamp as a local date, or an empty string where there is none.
pub fn day_label(stamp: Option<&str>) -> String {
    let Some(stamp) = stamp.and_then(|stamp| stamp.parse::<jiff::Timestamp>().ok()) else {
        return String::new();
    };
    let date = stamp.to_zoned(jiff::tz::TimeZone::system()).date();
    format!(
        "{} {} {}",
        date.day(),
        MONTHS[date.month() as usize - 1],
        date.year()
    )
}

fn recency_stamp(note: &CoreNote) -> String {
    note.updated_at
        .clone()
        .or_else(|| note.created_at.clone())
        .unwrap_or_default()
}

fn created_at(note: &CoreNote) -> i64 {
    note.created_at
        .as_deref()
        .and_then(|stamp| stamp.parse::<jiff::Timestamp>().ok())
        .map_or(0, jiff::Timestamp::as_millisecond)
}

/// Ties keep the recency order, so every sort is total.
pub fn sort_notes(notes: &mut Vec<&CoreNote>, sort: NoteSort) {
    let items: Vec<CoreOrderItem> = notes
        .iter()
        .map(|note| CoreOrderItem {
            id: note.id.clone(),
            name: note.title.clone(),
            pinned: false,
            stamp: recency_stamp(note),
        })
        .collect();
    let rank: HashMap<String, usize> = order_by_recency(&items, false)
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    notes.sort_by_key(|note| rank.get(&note.id).copied());
    match sort {
        NoteSort::Updated => {}
        NoteSort::CreatedNewest => notes.sort_by_key(|note| std::cmp::Reverse(created_at(note))),
        NoteSort::CreatedOldest => notes.sort_by_key(|note| created_at(note)),
        NoteSort::TitleAscending => notes.sort_by_cached_key(|note| name_key(&note.title)),
        NoteSort::TitleDescending => {
            notes.sort_by_cached_key(|note| std::cmp::Reverse(name_key(&note.title)));
        }
    }
}

pub(crate) use crate::app::tree::flagged;

/// What a notebook shows as its colour, worked out for each of `notebooks` at
/// once: a nested one wears the colour of the top-level notebook it sits under.
pub fn tones(notebooks: &[&CoreNotebook]) -> impl Fn(&str) -> String {
    let tops = top_levels(notebooks);
    let colours: HashMap<String, Option<String>> = notebooks
        .iter()
        .map(|book| (book.id.clone(), book.color.clone()))
        .collect();
    move |id| {
        let top = tops.get(id).map_or(id, String::as_str);
        let colour = colours.get(top).and_then(|colour| colour.as_deref());
        notebook_tone(top, colour)
    }
}

/// The top-level notebook whose colour one filed under `parent` wears, or `None`
/// where it has its own. A parent that is gone counts as none.
pub fn colour_source<'a>(
    notebooks: &[&'a CoreNotebook],
    parent: Option<&str>,
) -> Option<&'a CoreNotebook> {
    let tops = top_levels(notebooks);
    let top = tops.get(parent?)?;
    notebooks.iter().copied().find(|book| book.id == *top)
}

/// The colour to store for a notebook saved under `parent`. A nested one cannot
/// be given a colour, but keeps any it had for when it is top level again.
pub fn colour_to_store(
    notebooks: &[&CoreNotebook],
    parent: Option<&str>,
    stored: Option<&str>,
    picked: Option<String>,
) -> Option<String> {
    if colour_source(notebooks, parent).is_some() {
        stored.map(str::to_string)
    } else {
        picked
    }
}

/// The notebook a note is filed in. One naming a notebook that is gone counts
/// under the default, so it can still be found from the sidebar.
pub fn filed_in(note: &CoreNote, notebooks: &[&CoreNotebook]) -> String {
    if notebooks.iter().any(|book| book.id == note.notebook_id) {
        note.notebook_id.clone()
    } else {
        default_notebook_id()
    }
}

/// `(id, name, depth)` in sidebar order: the default first, then by name, each
/// notebook followed by its children.
pub fn tree_order(notebooks: &[&CoreNotebook]) -> Vec<(String, String, i32)> {
    let items: Vec<CoreOrderItem> = notebooks
        .iter()
        .map(|book| CoreOrderItem {
            id: book.id.clone(),
            name: book.name.clone(),
            pinned: false,
            stamp: String::new(),
        })
        .collect();
    let parents = resolved_parents(&pairs(notebooks));
    let sorted = order_containers(&default_notebook_id(), &items);
    let forest = Forest::new(
        sorted
            .iter()
            .filter_map(|id| parents.get_key_value(id))
            .map(|(id, parent)| (id.as_str(), parent.as_deref())),
    );
    let names: HashMap<&str, &str> = notebooks
        .iter()
        .map(|book| (book.id.as_str(), book.name.as_str()))
        .collect();
    let mut out = Vec::new();
    forest.walk(|id, depth| {
        let name = names.get(id).copied().unwrap_or_default();
        out.push((id.to_string(), name.to_string(), depth));
        true
    });
    out
}

/// What a notebook's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotebookAction {
    Open,
    NewNote,
    AddSub,
    Edit,
    ToggleHidden,
    Archive,
    Unarchive,
    Delete,
}

impl crate::app::menu::MenuAction for NotebookAction {
    fn tone(self) -> Tone {
        match self {
            Self::Delete => Tone::Danger,
            Self::Archive => Tone::Caution,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::Open | Self::NewNote | Self::AddSub => Section::Create,
            Self::Edit | Self::ToggleHidden => Section::Change,
            Self::Archive | Self::Unarchive | Self::Delete => Section::Remove,
        }
    }
}

/// The default notebook can be neither archived nor deleted, and nothing new
/// goes into an archived one.
pub fn notebook_actions(
    id: &str,
    archived: bool,
    hidden: bool,
) -> Vec<(NotebookAction, &'static str)> {
    use NotebookAction as Action;
    let default = id == default_notebook_id();
    let mut actions = vec![(Action::Open, "Open notebook")];
    if !archived {
        actions.push((Action::NewNote, "New note"));
        actions.push((Action::AddSub, "Add subnotebook"));
    }
    actions.push((Action::Edit, "Edit notebook"));
    if archived {
        actions.push((Action::Unarchive, "Unarchive notebook"));
    } else {
        actions.push((
            Action::ToggleHidden,
            if hidden {
                "Show in overview"
            } else {
                "Hide from overview"
            },
        ));
        if !default {
            actions.push((Action::Archive, "Archive notebook"));
        }
    }
    if !default {
        actions.push((Action::Delete, "Delete notebook"));
    }
    actions
}

/// What a note row's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteRowAction {
    Open,
    Rename,
    /// Moves the picked notes to the notebook at this position in the move targets.
    MoveTo(usize),
    Delete,
}

impl crate::app::menu::MenuAction for NoteRowAction {
    fn tone(self) -> Tone {
        match self {
            Self::Delete => Tone::Danger,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::Open => Section::Create,
            Self::Rename | Self::MoveTo(_) => Section::Change,
            Self::Delete => Section::Remove,
        }
    }
}

/// A note row's right-click menu. A row inside a selection of several acts on
/// the whole selection, which can be moved but not opened or renamed.
/// `move_names` are the notebooks it can be moved to.
pub fn note_row_actions(
    picked: usize,
    move_names: impl IntoIterator<Item = String>,
) -> Vec<(NoteRowAction, String)> {
    use NoteRowAction as Action;
    if picked > 1 {
        let moves = move_names.into_iter().enumerate().map(|(index, name)| {
            (
                Action::MoveTo(index),
                format!("Move {picked} to {}", name.trim_start()),
            )
        });
        let delete = (Action::Delete, format!("Delete {picked} notes"));
        return moves.chain([delete]).collect();
    }
    vec![
        (Action::Open, "Open note".to_string()),
        (Action::Rename, "Rename note".to_string()),
        (Action::Delete, "Delete note".to_string()),
    ]
}

/// The notebooks `id` may be moved under: not itself, not anything inside it.
/// Whether `id` may be moved under `parent` (None for the top level): not the
/// default notebook, not where it already is, and not inside itself.
pub fn can_nest(notebooks: &[&CoreNotebook], id: &str, parent: Option<&str>) -> bool {
    let Some(book) = notebooks.iter().find(|book| book.id == id) else {
        return false;
    };
    id != default_notebook_id()
        && book.parent_id.as_deref() != parent
        && may_reparent(&pairs(notebooks), id, parent)
}

pub fn parent_choices(notebooks: &[&CoreNotebook], id: &str) -> Vec<(String, String, i32)> {
    let items = pairs(notebooks);
    tree_order(notebooks)
        .into_iter()
        .filter(|(candidate, _, _)| id.is_empty() || may_reparent(&items, id, Some(candidate)))
        .collect()
}

fn note_pairs(notes: &[&CoreNote]) -> Vec<(String, Option<String>)> {
    notes
        .iter()
        .map(|note| (note.id.clone(), note.parent_id.clone()))
        .collect()
}

/// Each picked note with everything inside it, since moving a note takes its subtree.
pub fn with_subtrees(notes: &[&CoreNote], picked: &[String]) -> Vec<String> {
    let items = note_pairs(notes);
    let mut seen = HashSet::new();
    picked
        .iter()
        .flat_map(|id| subtree_ids(&items, id))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// The picked notes that sit inside no other picked note. Trashing these hides
/// the rest with them, and one restore brings them all back.
pub fn outermost(notes: &[&CoreNote], picked: &[String]) -> Vec<String> {
    tree::outermost(&note_pairs(notes), picked)
}

fn trash_rows(inputs: &Inputs) -> Vec<TrashData> {
    let notes: HashMap<&str, &CoreNote> = inputs
        .notes
        .iter()
        .map(|note| (note.id.as_str(), *note))
        .collect();
    let books: HashMap<&str, &CoreNotebook> = inputs
        .notebooks
        .iter()
        .map(|book| (book.id.as_str(), *book))
        .collect();
    inputs
        .trash
        .iter()
        .filter_map(|item| {
            let detail = trash_list::detail(item.days_left, item.contained);
            if let Some(note) = notes.get(item.id.as_str()) {
                return Some(TrashData {
                    id: item.id.clone(),
                    title: note.title.clone(),
                    detail,
                    is_notebook: false,
                });
            }
            let book = books.get(item.id.as_str())?;
            Some(TrashData {
                id: item.id.clone(),
                title: book.name.clone(),
                detail,
                is_notebook: true,
            })
        })
        .collect()
}

/// The notes that can be linked to, as (id, title) in title order, without
/// `except` and without what is in the trash.
pub fn linkable<'a>(
    notes: &[&'a CoreNote],
    hidden: &HashSet<String>,
    except: &str,
) -> Vec<&'a CoreNote> {
    let mut out: Vec<&CoreNote> = notes
        .iter()
        .copied()
        .filter(|note| note.id != except && !hidden.contains(&note.id))
        .collect();
    out.sort_by_cached_key(|note| note.title.to_lowercase());
    out
}

/// The notes that link to `target`.
pub fn backlinks<'a>(
    notes: &[&'a CoreNote],
    hidden: &HashSet<String>,
    target: &str,
) -> Vec<&'a CoreNote> {
    let href = format!("{NOTE_LINK_PREFIX}{target}");
    linkable(notes, hidden, target)
        .into_iter()
        // Only a body that spells it is worth parsing, which rules out one
        // that merely quotes it as code.
        .filter(|note| {
            note.body.contains(&href)
                && doc::load(&note.body, &mut doc::Ids::default())
                    .iter()
                    .any(|block| block.links().contains(&href))
        })
        .collect()
}

pub fn build(inputs: &Inputs) -> Snapshot {
    let books: Vec<&CoreNotebook> = inputs
        .notebooks
        .iter()
        .copied()
        .filter(|book| !inputs.hidden.contains(&book.id))
        .collect();
    let notes: Vec<&CoreNote> = inputs
        .notes
        .iter()
        .copied()
        .filter(|note| !inputs.hidden.contains(&note.id))
        .collect();
    let archived = flagged(&books, |book| book.archived);
    let left_out = flagged(&books, |book| book.hide_from_all);

    let mut counts: HashMap<String, i32> = HashMap::new();
    let filed: HashMap<&str, String> = notes
        .iter()
        .map(|note| {
            let book = filed_in(note, &books);
            *counts.entry(book.clone()).or_default() += 1;
            (note.id.as_str(), book)
        })
        .collect();

    let names: HashMap<&str, &str> = books
        .iter()
        .map(|book| (book.id.as_str(), book.name.as_str()))
        .collect();
    let name_of = |id: &str| names.get(id).copied().unwrap_or(DEFAULT_NOTEBOOK_NAME);
    let tone_of = tones(&books);
    let data = |id: &str, depth: i32| NotebookData {
        id: id.to_string(),
        name: name_of(id).to_string(),
        count: counts.get(id).copied().unwrap_or(0),
        depth,
        tone: tone_of(id),
        hidden: books.iter().any(|book| book.id == id && book.hide_from_all),
    };

    let ordered = tree_order(&books);
    let parents = resolved_parents(&pairs(&books));
    // The viewed notebook and its ancestors, whose children the sidebar lists.
    let open: HashSet<String> = match inputs.view {
        NotesView::Notebook(id) => ancestor_ids(&pairs(&books), id)
            .into_iter()
            .chain([id.clone()])
            .collect(),
        NotesView::Overview | NotesView::Trash => HashSet::new(),
    };
    let mut sidebar: Vec<NotebookData> = ordered
        .iter()
        .filter(|(id, _, depth)| {
            let revealed = *depth == 0
                || matches!(parents.get(id), Some(Some(parent)) if open.contains(parent));
            revealed && !archived.contains(id)
        })
        .map(|(id, _, depth)| data(id, *depth))
        .collect();
    // The default notebook exists for every account, written or not.
    let default = default_notebook_id();
    if !books.iter().any(|book| book.id == default) {
        sidebar.insert(0, data(&default, 0));
    }
    let archived_rows: Vec<NotebookData> = ordered
        .iter()
        .filter(|(id, _, _)| books.iter().any(|book| book.id == *id && book.archived))
        .map(|(id, _, _)| data(id, 0))
        .collect();

    let row = |note: &CoreNote| {
        let book = &filed[note.id.as_str()];
        RowData {
            id: note.id.clone(),
            title: note.title.clone(),
            preview: preview(&note.body),
            notebook_name: name_of(book).to_string(),
            tone: tone_of(book),
            updated: day_label(note.updated_at.as_deref().or(note.created_at.as_deref())),
            created: day_label(note.created_at.as_deref()),
        }
    };

    let trash = trash_rows(inputs);
    let mut snapshot = Snapshot {
        notebooks: sidebar,
        archived_notebooks: archived_rows,
        trash_count: trash.len() as i32,
        ..Default::default()
    };
    let searching = !inputs.query.trim().is_empty();
    let no_match = format!("No note matches \u{201c}{}\u{201d}.", inputs.query.trim());

    match inputs.view {
        NotesView::Overview => {
            snapshot.title = "All notes".into();
            let live: Vec<&CoreNote> = notes
                .iter()
                .copied()
                .filter(|note| !archived.contains(&filed[note.id.as_str()]))
                .collect();
            // A hidden notebook stays searchable.
            let mut listed: Vec<&CoreNote> = live
                .iter()
                .copied()
                .filter(|note| {
                    if searching {
                        matches(note, inputs.query)
                    } else {
                        !left_out.contains(&filed[note.id.as_str()])
                    }
                })
                .collect();
            snapshot.total = listed.len() as i32;
            sort_notes(&mut listed, NoteSort::Updated);
            if searching {
                snapshot.heading = "Results".into();
                snapshot.empty_title = no_match;
            } else {
                listed.truncate(RECENT_LIMIT);
                snapshot.heading = "Recently modified".into();
                snapshot.empty_title = "No notes yet".into();
                snapshot.empty_detail =
                    "Notes are encrypted on this device before they leave it.".into();
                snapshot.covers = ordered
                    .iter()
                    .filter(|(id, _, depth)| {
                        *depth == 0 && !archived.contains(id) && !left_out.contains(id)
                    })
                    .map(|(id, _, _)| data(id, 0))
                    .collect();
            }
            snapshot.rows = listed.into_iter().map(row).collect();
        }
        NotesView::Notebook(id) => {
            snapshot.title = name_of(id).to_string();
            snapshot.notebook_archived = books.iter().any(|book| book.id == *id && book.archived);
            snapshot.crumbs = ancestor_ids(&pairs(&books), id)
                .into_iter()
                .rev()
                .map(|above| {
                    let name = name_of(&above).to_string();
                    (above, name)
                })
                .collect();
            snapshot.covers = ordered
                .iter()
                .filter(|(child, _, _)| {
                    parents.get(child).is_some_and(|p| p.as_deref() == Some(id))
                        && (!archived.contains(child) || archived.contains(id))
                })
                .map(|(child, _, _)| data(child, 0))
                .collect();
            let mut listed: Vec<&CoreNote> = notes
                .iter()
                .copied()
                .filter(|note| filed[note.id.as_str()] == *id && matches(note, inputs.query))
                .collect();
            sort_notes(&mut listed, inputs.sort);
            snapshot.total = listed.len() as i32;
            snapshot.empty_title = if searching {
                no_match
            } else {
                "No notes in this notebook".into()
            };
            snapshot.rows = listed.into_iter().map(row).collect();
        }
        NotesView::Trash => {
            snapshot.title = "Trash".into();
            snapshot.total = trash.len() as i32;
            snapshot.empty_title = "The trash is empty".into();
            snapshot.trash = trash;
        }
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::menu::MenuAction;
    use sealbook_core::{note_parse, note_write, notebook_parse, notebook_write};

    const NOW: &str = "2026-10-01T10:00:00Z";

    #[test]
    fn every_sort_survives_its_stored_key() {
        for (sort, _) in SORTS {
            assert_eq!(NoteSort::from_key(sort.key()), sort);
        }
        assert_eq!(NoteSort::from_key("nonsense"), NoteSort::Updated);
    }

    fn note(id: &str, title: &str, body: &str, book: &str, updated: &str) -> CoreNote {
        let draft = CoreNoteDraft {
            title: title.into(),
            body: body.into(),
            notebook_id: book.into(),
            ..Default::default()
        };
        note_parse(id, &note_write(&draft, updated).unwrap())
    }

    fn child(id: &str, parent: &str) -> CoreNote {
        let mut note = note(id, id, "", "b", NOW);
        note.parent_id = Some(parent.into());
        note
    }

    fn book(id: &str, parent: Option<&str>, archived: bool, hidden: bool) -> CoreNotebook {
        let raw = notebook_write(id, parent, None, archived, hidden, None, NOW).unwrap();
        notebook_parse(id, &raw)
    }

    #[test]
    fn only_a_top_level_notebook_takes_a_picked_colour() {
        let books = [
            book("top", None, false, false),
            book("sub", Some("top"), false, false),
            book("orphan", Some("gone"), false, false),
        ];
        let books: Vec<&CoreNotebook> = books.iter().collect();
        let source = |parent| colour_source(&books, parent).map(|top| top.id.as_str());
        assert_eq!(source(None), None);
        assert_eq!(source(Some("gone")), None);
        assert_eq!(source(Some("top")), Some("top"));
        assert_eq!(source(Some("sub")), Some("top"));

        let saved =
            |parent, stored| colour_to_store(&books, parent, stored, Some("#111111".into()));
        assert_eq!(saved(None, Some("#222222")).as_deref(), Some("#111111"));
        assert_eq!(saved(Some("top"), None), None);
        assert_eq!(
            saved(Some("sub"), Some("#222222")).as_deref(),
            Some("#222222")
        );
    }

    fn snapshot(
        notes: &[CoreNote],
        books: &[CoreNotebook],
        view: NotesView,
        query: &str,
    ) -> Snapshot {
        let notes: Vec<&CoreNote> = notes.iter().collect();
        let books: Vec<&CoreNotebook> = books.iter().collect();
        build(&Inputs {
            notes: &notes,
            notebooks: &books,
            hidden: &HashSet::new(),
            trash: &[],
            view: &view,
            query,
            sort: NoteSort::Updated,
        })
    }

    fn titles(rows: &[RowData]) -> Vec<&str> {
        rows.iter().map(|row| row.title.as_str()).collect()
    }

    fn ids(books: &[NotebookData]) -> Vec<&str> {
        books.iter().map(|book| book.id.as_str()).collect()
    }

    #[test]
    fn a_notebook_menu_protects_the_default_and_limits_an_archived_one() {
        let kinds = |id: &str, archived| -> Vec<NotebookAction> {
            notebook_actions(id, archived, false)
                .into_iter()
                .map(|(action, _)| action)
                .collect()
        };
        use NotebookAction as Action;
        assert_eq!(
            kinds(&default_notebook_id(), false),
            [
                Action::Open,
                Action::NewNote,
                Action::AddSub,
                Action::Edit,
                Action::ToggleHidden
            ]
        );
        assert_eq!(
            kinds("work", true),
            [
                Action::Open,
                Action::Edit,
                Action::Unarchive,
                Action::Delete
            ]
        );
    }

    #[test]
    fn every_sort_orders_the_notes() {
        let mut first = note("1", "banana", "", "b", "2026-01-01T00:00:00Z");
        let mut second = note("2", "Apple", "", "b", "2026-03-01T00:00:00Z");
        let third = note("3", "cherry", "", "b", "2026-02-01T00:00:00Z");
        first.created_at = Some("2026-01-01T00:00:00Z".into());
        second.created_at = Some("2025-01-01T00:00:00Z".into());
        let order = |sort| {
            let mut list = vec![&first, &second, &third];
            sort_notes(&mut list, sort);
            list.iter().map(|n| n.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(order(NoteSort::Updated), ["2", "3", "1"]);
        assert_eq!(order(NoteSort::CreatedNewest), ["3", "1", "2"]);
        assert_eq!(order(NoteSort::CreatedOldest), ["2", "1", "3"]);
        assert_eq!(order(NoteSort::TitleAscending), ["2", "1", "3"]);
        assert_eq!(order(NoteSort::TitleDescending), ["3", "1", "2"]);
    }

    #[test]
    fn a_search_reads_the_title_and_the_body_without_case() {
        let note = note("1", "Plan", "Buy **Milk**", "b", NOW);
        assert!(matches(&note, "  plan "));
        assert!(matches(&note, "milk"));
        assert!(matches(&note, ""));
        assert!(!matches(&note, "bread"));
    }

    #[test]
    fn a_preview_drops_markers_and_cuts_on_a_word() {
        assert_eq!(
            preview("# Head\n\n- [x] **bold** [link](https://e.com)"),
            "Head bold link"
        );
        let long = preview(&"word ".repeat(100));
        assert!(long.ends_with("word..."));
        assert!(long.chars().count() <= PREVIEW_LENGTH + 3);
    }

    #[test]
    fn words_are_runs_that_start_with_a_letter_or_digit() {
        assert_eq!(
            word_count("## It's a snake_case, well-known 2nd thing\n\n- --"),
            6
        );
        assert_eq!(word_count("** _ - ' |"), 0);
    }

    #[test]
    fn a_payload_past_the_object_limit_does_not_fit() {
        assert!(payload_fits("small"));
        // Each newline costs two bytes once quoted.
        assert!(!payload_fits(&"\n".repeat(MAX_PADDED_OBJECT_SIZE / 2)));
    }

    #[test]
    fn the_overview_leaves_out_archived_and_hidden_notebooks() {
        let books = [
            book("a", None, false, false),
            book("old", None, true, false),
            book("under-old", Some("old"), false, false),
            book("quiet", None, false, true),
        ];
        let notes = [
            note("1", "kept", "", "a", NOW),
            note("2", "archived", "", "old", NOW),
            note("3", "nested archived", "", "under-old", NOW),
            note("4", "quiet", "", "quiet", NOW),
        ];
        let overview = snapshot(&notes, &books, NotesView::Overview, "");
        assert_eq!(titles(&overview.rows), ["kept"]);
        assert_eq!(ids(&overview.covers), ["a"]);
        assert_eq!(ids(&overview.archived_notebooks), ["old"]);
        // Hidden notebooks stay in the sidebar and in search.
        assert!(ids(&overview.notebooks).contains(&"quiet"));
        let found = snapshot(&notes, &books, NotesView::Overview, "quiet");
        assert_eq!(titles(&found.rows), ["quiet"]);
        assert!(snapshot(&notes, &books, NotesView::Overview, "archived")
            .rows
            .is_empty());
    }

    #[test]
    fn the_overview_lists_only_the_recent_notes() {
        let notes: Vec<CoreNote> = (0..20)
            .map(|i| {
                note(
                    &i.to_string(),
                    "n",
                    "",
                    "a",
                    &format!("2026-01-{:02}T00:00:00Z", i + 1),
                )
            })
            .collect();
        let overview = snapshot(
            &notes,
            &[book("a", None, false, false)],
            NotesView::Overview,
            "",
        );
        assert_eq!(overview.rows.len(), RECENT_LIMIT);
        assert_eq!(overview.total, 20);
        assert_eq!(overview.rows[0].id, "19");
    }

    #[test]
    fn a_notebook_page_shows_its_notes_children_and_ancestors() {
        let books = [
            book("a", None, false, false),
            book("b", Some("a"), false, false),
            book("c", Some("b"), false, false),
        ];
        let notes = [
            note("1", "in b", "", "b", NOW),
            note("2", "in c", "", "c", NOW),
        ];
        let page = snapshot(&notes, &books, NotesView::Notebook("b".into()), "");
        assert_eq!(titles(&page.rows), ["in b"]);
        assert_eq!(ids(&page.covers), ["c"]);
        assert_eq!(page.crumbs, [("a".to_string(), "a".to_string())]);
    }

    #[test]
    fn the_sidebar_opens_only_the_path_to_the_viewed_notebook() {
        let books = [
            book("a", None, false, false),
            book("b", Some("a"), false, false),
            book("c", Some("b"), false, false),
            book("d", Some("a"), false, false),
            book("e", None, false, false),
            book("f", Some("e"), false, false),
        ];
        let shown = |view| {
            let page = snapshot(&[], &books, view, "");
            ids(&page.notebooks)
                .into_iter()
                .filter(|id| *id != default_notebook_id())
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let viewing = |id: &str| shown(NotesView::Notebook(id.into()));
        assert_eq!(shown(NotesView::Overview), ["a", "e"]);
        assert_eq!(shown(NotesView::Trash), ["a", "e"]);
        assert_eq!(viewing("a"), ["a", "b", "d", "e"]);
        assert_eq!(viewing("b"), ["a", "b", "c", "d", "e"]);
        assert_eq!(viewing("c"), ["a", "b", "c", "d", "e"]);
        assert_eq!(viewing("e"), ["a", "e", "f"]);
    }

    #[test]
    fn a_note_in_a_missing_notebook_counts_under_the_default() {
        let notes = [note("1", "lost", "", "gone", NOW)];
        let page = snapshot(&notes, &[], NotesView::Notebook(default_notebook_id()), "");
        assert_eq!(titles(&page.rows), ["lost"]);
        assert_eq!(page.title, DEFAULT_NOTEBOOK_NAME);
        assert_eq!(page.notebooks[0].count, 1);
    }

    #[test]
    fn the_sidebar_nests_children_under_their_parent() {
        let books = [
            book("zeta", None, false, false),
            book("alpha", None, false, false),
            book("mid", Some("zeta"), false, false),
        ];
        let refs: Vec<&CoreNotebook> = books.iter().collect();
        let order: Vec<(String, i32)> = tree_order(&refs)
            .into_iter()
            .map(|(id, _, depth)| (id, depth))
            .collect();
        assert_eq!(
            order,
            [("alpha".into(), 0), ("zeta".into(), 0), ("mid".into(), 1)]
        );
        let choices: Vec<String> = parent_choices(&refs, "zeta")
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        assert_eq!(choices, ["alpha"]);
    }

    #[test]
    fn a_notebook_that_loops_back_on_itself_still_shows() {
        let books = [
            book("x", Some("y"), false, false),
            book("y", Some("x"), false, false),
        ];
        let refs: Vec<&CoreNotebook> = books.iter().collect();
        assert_eq!(tree_order(&refs).len(), 2);
    }

    #[test]
    fn a_selection_moves_with_its_subtrees_and_trashes_from_the_top() {
        let notes = [
            note("a", "a", "", "b", NOW),
            child("a1", "a"),
            child("a2", "a1"),
            note("z", "z", "", "b", NOW),
        ];
        let refs: Vec<&CoreNote> = notes.iter().collect();
        let picked = vec!["a2".to_string(), "a".to_string(), "z".to_string()];
        let mut all = with_subtrees(&refs, &picked);
        all.sort();
        assert_eq!(all, ["a", "a1", "a2", "z"]);
        assert_eq!(outermost(&refs, &picked), ["a", "z"]);
    }

    #[test]
    fn a_draft_writes_a_note_back_without_touching_a_pin() {
        let raw = r#"{"@type":"Note","version":1,"title":"t","body":"b","pinned":true,"future":1}"#;
        let note = note_parse("1", raw);
        let written = note_write(&draft_of(&note), NOW).unwrap();
        assert!(written.contains("\"pinned\":true"));
        assert!(written.contains("\"future\":1"));
    }

    #[test]
    fn a_single_export_is_headed_by_the_title() {
        let one = note("1", "A/B: plan?", "body", "b", NOW);
        assert_eq!(single_export(&one), "# A/B: plan?\n\nbody");
        assert_eq!(file_name_for(&one.title), "AB plan.md");
        assert_eq!(file_name_for("///"), "note.md");
    }

    #[test]
    fn a_note_row_menu_puts_delete_alone_in_the_removing_section() {
        for picked in [1, 4] {
            let actions = note_row_actions(picked, ["Work".to_string()]);
            let (last, _) = actions.last().expect("a menu has entries");
            assert_eq!(*last, NoteRowAction::Delete);
            assert_eq!(last.tone(), Tone::Danger);
            assert_eq!(last.section(), Section::Remove);
            assert!(actions[..actions.len() - 1]
                .iter()
                .all(|(action, _)| action.section() != Section::Remove));
        }
    }

    #[test]
    fn a_picked_note_row_menu_moves_the_whole_selection() {
        let actions = note_row_actions(2, ["  Work".to_string(), "Home".to_string()]);
        let labels: Vec<&str> = actions.iter().map(|(_, label)| label.as_str()).collect();
        assert_eq!(
            labels,
            ["Move 2 to Work", "Move 2 to Home", "Delete 2 notes"]
        );
        assert_eq!(actions[1].0, NoteRowAction::MoveTo(1));
    }
}
