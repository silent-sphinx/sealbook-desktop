//! What the Notes screen shows, worked out from the vault's notes and notebooks
//! with no Slint in sight, so it can be tested on its own. The rules follow the
//! web's `note.ts` and `NotesView.tsx`.

use std::collections::{HashMap, HashSet};

use super::editor::doc;
use crate::app::menu::{Section, Tone};
use crate::app::trash_list;
use crate::app::tree::{self, pairs, top_levels, Forest};
use crate::bookmarks::model::{tag_added, tag_counts, tag_removed};
use sealbook_core::markdown::{self, Block, NOTE_LINK_PREFIX};
use sealbook_core::{
    ancestor_ids, default_notebook_id, may_reparent, name_key, notebook_tone, order_by_recency,
    order_containers, resolved_parents, subtree_ids, CoreNote, CoreNoteDraft, CoreNotebook,
    CoreOrderItem, DEFAULT_NOTEBOOK_NAME,
};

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
    /// The start of the body, a line for each of its blocks.
    pub preview: String,
    /// The line under the title in a list: the preview, after the notebook's
    /// name where the list mixes notebooks.
    pub detail: String,
    pub notebook_name: String,
    /// Each tag as `#tag`, or "" for none.
    pub tags: String,
    pub tone: String,
    /// The day the list is ordered by: when it was made or last changed.
    pub date: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotebookData {
    pub id: String,
    pub name: String,
    pub count: i32,
    pub depth: i32,
    pub tone: String,
    pub hidden: bool,
    pub has_children: bool,
    pub expanded: bool,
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
    pub rows: Vec<RowData>,
    pub total: i32,
    /// How many notes the overview lists when nothing is searched for.
    pub all_count: i32,
    pub notebooks: Vec<NotebookData>,
    pub archived_notebooks: Vec<NotebookData>,
    /// The overview's top-level notebooks, or the viewed notebook's children.
    pub cards: Vec<NotebookData>,
    pub trash: Vec<TrashData>,
    pub trash_count: i32,
    pub empty_title: String,
    pub empty_detail: String,
    pub notebook_archived: bool,
    /// The tags on the notes in view, with how many carry each.
    pub tags: Vec<(String, i32)>,
    /// The tag filtering the view, or "" for none.
    pub tag: String,
    /// Every tag in use, which the tag menus offer to add.
    pub known_tags: Vec<String>,
}

pub struct Inputs<'a> {
    pub notes: &'a [&'a CoreNote],
    pub notebooks: &'a [&'a CoreNotebook],
    /// Ids the trash hides, whether trashed themselves or inside something trashed.
    pub hidden: &'a HashSet<String>,
    pub trash: &'a [TrashItem],
    pub view: &'a NotesView,
    /// The notebooks whose children the sidebar lists.
    pub expanded: &'a HashSet<String>,
    pub query: &'a str,
    /// A search from a notebook looks past it, as one from the overview does.
    pub search_everywhere: bool,
    /// Ignored once no note in view carries it.
    pub tag: Option<&'a str>,
    pub sort: NoteSort,
}

/// Title first: it is short, and it is what a search is usually reaching for.
pub fn matches(note: &CoreNote, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    needle.is_empty()
        || note.title.to_lowercase().contains(&needle)
        || note
            .tags
            .iter()
            .any(|tag| tag.to_lowercase().contains(&needle))
        || note.body.to_lowercase().contains(&needle)
}

fn has_tag(note: &CoreNote, tag: &str) -> bool {
    let wanted = tag.to_lowercase();
    note.tags.iter().any(|own| own.to_lowercase() == wanted)
}

#[derive(Clone, Debug)]
pub enum TagEdit {
    Add(String),
    Remove(String),
}

/// The draft that makes `edit` to a note, or `None` when it would change nothing.
pub fn retagged(note: &CoreNote, edit: &TagEdit) -> Option<CoreNoteDraft> {
    let tags = match edit {
        TagEdit::Add(tag) => tag_added(&note.tags, tag),
        TagEdit::Remove(tag) => tag_removed(&note.tags, tag),
    }?;
    Some(CoreNoteDraft {
        tags,
        ..draft_of(note)
    })
}

/// What stands in for the text of a body with no prose, so that only a blank note
/// has no preview: its code, or else the name of what it holds.
fn without_prose(source: &str, blocks: &[Block]) -> String {
    fn flatten<'a>(blocks: &'a [Block], out: &mut Vec<&'a Block>) {
        for block in blocks {
            out.push(block);
            match block {
                Block::List { items, .. } => {
                    for item in items {
                        flatten(&item.blocks, out);
                    }
                }
                Block::Quote { blocks } => flatten(blocks, out),
                _ => {}
            }
        }
    }
    let mut all = Vec::new();
    flatten(blocks, &mut all);
    let code = all
        .iter()
        .filter_map(|block| match block {
            Block::Code { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    if !code.is_empty() {
        return code;
    }
    if !markdown::attachment_ids_in(source).is_empty() {
        return "Photo".into();
    }
    all.iter()
        .find_map(|block| match block {
            Block::Table(_) => Some("Table"),
            Block::Code { .. } => Some("Code block"),
            Block::Rule => Some("Divider"),
            _ => None,
        })
        .unwrap_or_default()
        .into()
}

/// The start of a note as plain text, a line for each of its blocks. The body is
/// cut before it is parsed, so a megabyte-long note costs the same as a short one.
pub fn preview(body: &str) -> String {
    fn push(blocks: &[Block], lines: &mut Vec<String>) {
        for block in blocks {
            match block {
                Block::List { items, .. } => {
                    for item in items {
                        let children = item.children.clone();
                        push(&[Block::Paragraph { children }], lines);
                        push(&item.blocks, lines);
                    }
                }
                Block::Quote { blocks } => push(blocks, lines),
                block => lines.push(markdown::plain_text(std::slice::from_ref(block))),
            }
        }
    }
    let head: String = body.chars().take(PREVIEW_LENGTH * 4).collect();
    let mut lines = Vec::new();
    let blocks = markdown::parse(&head);
    push(&blocks, &mut lines);
    lines.retain(|line| !line.is_empty());
    let plain = if lines.is_empty() {
        without_prose(&head, &blocks)
    } else {
        lines.join("\n")
    };
    if plain.chars().count() <= PREVIEW_LENGTH {
        return plain;
    }
    let cut: String = plain.chars().take(PREVIEW_LENGTH).collect();
    let cut = match cut.rfind([' ', '\n']) {
        Some(space) if cut[..space].chars().count() > PREVIEW_LENGTH / 2 => &cut[..space],
        _ => &cut,
    };
    format!("{}...", cut.trim_end())
}

/// A preview's lines run together, with a comma where nothing else parts two.
pub fn one_line(preview: &str) -> String {
    let mut out = String::with_capacity(preview.len());
    for line in preview.lines() {
        if out.ends_with(char::is_alphanumeric) {
            out.push(',');
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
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
        tags: note.tags.clone(),
        created_at: note.created_at.clone(),
        pinned: None,
        raw: Some(note.raw.clone()),
    }
}

/// A second note with everything `note` holds. Its photos are the same stored
/// files, which are kept until no note names them.
pub fn duplicate_of(note: &CoreNote) -> CoreNoteDraft {
    CoreNoteDraft {
        title: format!("{} copy", note.title),
        created_at: None,
        ..draft_of(note)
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

fn local_day(stamp: Option<&str>) -> Option<jiff::civil::Date> {
    let stamp = stamp?.parse::<jiff::Timestamp>().ok()?;
    Some(stamp.to_zoned_datetime(jiff::tz::TimeZone::system()).date())
}

/// A stored timestamp as a local date, or an empty string where there is none.
pub fn day_label(stamp: Option<&str>) -> String {
    local_day(stamp).map_or_else(String::new, |day| {
        format!("{} {}", day_and_month(day), day.year())
    })
}

fn day_and_month(day: jiff::civil::Date) -> String {
    format!("{} {}", day.day(), MONTHS[day.month() as usize - 1])
}

/// As `day_label`, without the year where it is `this_year`.
fn short_day_label(stamp: Option<&str>, this_year: i16) -> String {
    match local_day(stamp) {
        Some(day) if day.year() == this_year => day_and_month(day),
        _ => day_label(stamp),
    }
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

/// Whether a notebook filed under `parent` is offered the overview switch. Only a
/// top-level one can be hidden, taking everything inside it along. A nested one
/// that is already hidden keeps the switch, or it could never be shown again.
pub fn can_toggle_hidden(notebooks: &[&CoreNotebook], parent: Option<&str>, hidden: bool) -> bool {
    hidden || colour_source(notebooks, parent).is_none()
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

/// The notebooks `id` sits inside, outermost first, then `id`.
pub fn path_to(notebooks: &[&CoreNotebook], id: &str) -> Vec<String> {
    let mut path = ancestor_ids(&pairs(notebooks), id);
    path.reverse();
    path.push(id.to_string());
    path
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
/// goes into an archived one. `can_toggle_hidden` is that function's answer.
pub fn notebook_actions(
    id: &str,
    archived: bool,
    hidden: bool,
    can_toggle_hidden: bool,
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
        if can_toggle_hidden {
            actions.push((
                Action::ToggleHidden,
                if hidden {
                    "Show in overview"
                } else {
                    "Hide from overview"
                },
            ));
        }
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
    Duplicate,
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
            Self::Rename | Self::Duplicate | Self::MoveTo(_) => Section::Change,
            Self::Delete => Section::Remove,
        }
    }
}

/// A note row's right-click menu. A row inside a selection of several acts on
/// the whole selection, which can be moved but not opened, renamed
/// or duplicated.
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
        (Action::Duplicate, "Duplicate note".to_string()),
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

pub fn build<'a>(inputs: &Inputs<'a>) -> Snapshot {
    let books: Vec<&CoreNotebook> = inputs
        .notebooks
        .iter()
        .copied()
        .filter(|book| !inputs.hidden.contains(&book.id))
        .collect();
    let notes: Vec<&'a CoreNote> = inputs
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
    let parents = resolved_parents(&pairs(&books));
    let with_children: HashSet<&str> = parents
        .iter()
        .filter(|(child, _)| !archived.contains(*child))
        .filter_map(|(_, parent)| parent.as_deref())
        .collect();
    let data = |id: &str, depth: i32| NotebookData {
        id: id.to_string(),
        name: name_of(id).to_string(),
        count: counts.get(id).copied().unwrap_or(0),
        depth,
        tone: tone_of(id),
        hidden: books.iter().any(|book| book.id == id && book.hide_from_all),
        has_children: with_children.contains(id),
        expanded: with_children.contains(id) && inputs.expanded.contains(id),
    };

    let ordered = tree_order(&books);
    // Tree order puts every parent before its children, so one pass knows
    // whether a parent is listed.
    let mut shown: HashSet<&str> = HashSet::new();
    let mut sidebar: Vec<NotebookData> = Vec::new();
    for (id, _, depth) in &ordered {
        let revealed = *depth == 0
            || matches!(parents.get(id), Some(Some(parent))
                if shown.contains(parent.as_str()) && inputs.expanded.contains(parent));
        if revealed && !archived.contains(id) {
            shown.insert(id);
            sidebar.push(data(id, *depth));
        }
    }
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

    let searching = !inputs.query.trim().is_empty();
    let everywhere =
        searching && inputs.search_everywhere && matches!(inputs.view, NotesView::Notebook(_));
    let listing = if everywhere {
        &NotesView::Overview
    } else {
        inputs.view
    };

    let this_year = jiff::ZonedDateTime::now().year();
    let row = |note: &CoreNote| {
        let book = &filed[note.id.as_str()];
        let preview = preview(&note.body);
        let mut detail = match preview.as_str() {
            "" => "Empty note".to_string(),
            preview => one_line(preview),
        };
        if *listing == NotesView::Overview {
            detail = format!("{}  \u{b7}  {detail}", name_of(book));
        }
        let created = note.created_at.as_deref();
        let date = match inputs.sort {
            NoteSort::CreatedNewest | NoteSort::CreatedOldest => created,
            _ => note.updated_at.as_deref().or(created),
        };
        RowData {
            id: note.id.clone(),
            title: note.title.clone(),
            preview,
            detail,
            notebook_name: name_of(book).to_string(),
            tags: note
                .tags
                .iter()
                .map(|tag| format!("#{tag}"))
                .collect::<Vec<_>>()
                .join(" "),
            tone: tone_of(book),
            date: short_day_label(date, this_year),
        }
    };

    // What the overview draws on: an archived notebook's notes are left out of
    // it, and a hidden one's are only found by searching.
    let live: Vec<&'a CoreNote> = notes
        .iter()
        .copied()
        .filter(|note| !archived.contains(&filed[note.id.as_str()]))
        .collect();
    let in_overview = |note: &CoreNote| !left_out.contains(&filed[note.id.as_str()]);

    let tags_of = |note: &&'a CoreNote| note.tags.as_slice();
    let tags = match listing {
        // Hidden notebooks count too, or searching from one would drop its tag filter.
        NotesView::Overview => tag_counts(
            live.iter()
                .filter(|note| everywhere || in_overview(note))
                .map(tags_of),
        ),
        NotesView::Notebook(id) => tag_counts(
            notes
                .iter()
                .filter(|note| filed[note.id.as_str()] == *id)
                .map(tags_of),
        ),
        NotesView::Trash => Vec::new(),
    };
    let tag = inputs
        .tag
        .and_then(|wanted| {
            let wanted = wanted.to_lowercase();
            tags.iter()
                .find(|(name, _)| name.to_lowercase() == wanted)
                .map(|(name, _)| name.clone())
        })
        .unwrap_or_default();
    let tagged = |note: &CoreNote| tag.is_empty() || has_tag(note, &tag);

    let trash = trash_rows(inputs);
    let mut snapshot = Snapshot {
        title: match inputs.view {
            NotesView::Overview => "All notes".into(),
            NotesView::Notebook(id) => name_of(id).to_string(),
            NotesView::Trash => "Trash".into(),
        },
        notebook_archived: matches!(inputs.view, NotesView::Notebook(id)
            if books.iter().any(|book| book.id == *id && book.archived)),
        known_tags: tag_counts(notes.iter().map(tags_of))
            .into_iter()
            .map(|(name, _)| name)
            .collect(),
        notebooks: sidebar,
        archived_notebooks: archived_rows,
        trash_count: trash.len() as i32,
        all_count: live.iter().filter(|note| in_overview(note)).count() as i32,
        ..Default::default()
    };
    let no_match = format!("No note matches \u{201c}{}\u{201d}.", inputs.query.trim());

    match listing {
        NotesView::Overview => {
            let mut listed: Vec<&CoreNote> = live
                .iter()
                .copied()
                .filter(|note| {
                    tagged(note)
                        && if searching {
                            matches(note, inputs.query)
                        } else {
                            in_overview(note)
                        }
                })
                .collect();
            snapshot.total = listed.len() as i32;
            sort_notes(&mut listed, inputs.sort);
            if searching {
                snapshot.empty_title = no_match;
            } else {
                snapshot.empty_title = "No notes yet".into();
                snapshot.empty_detail =
                    "Notes are encrypted on this device before they leave it.".into();
                if tag.is_empty() {
                    snapshot.cards = snapshot
                        .notebooks
                        .iter()
                        .filter(|book| book.depth == 0 && !left_out.contains(&book.id))
                        .cloned()
                        .collect();
                }
            }
            snapshot.rows = listed.into_iter().map(row).collect();
        }
        NotesView::Notebook(id) => {
            if !searching && tag.is_empty() {
                snapshot.cards = ordered
                    .iter()
                    .filter(|(child, _, _)| {
                        parents.get(child).is_some_and(|p| p.as_deref() == Some(id))
                            && (!archived.contains(child) || archived.contains(id))
                    })
                    .map(|(child, _, _)| data(child, 0))
                    .collect();
            }
            let mut listed: Vec<&CoreNote> = notes
                .iter()
                .copied()
                .filter(|note| {
                    filed[note.id.as_str()] == *id && tagged(note) && matches(note, inputs.query)
                })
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
            snapshot.total = trash.len() as i32;
            snapshot.empty_title = "The trash is empty".into();
            snapshot.trash = trash;
        }
    }
    snapshot.tags = tags;
    snapshot.tag = tag;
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
        snapshot_with(notes, books, view, query, &[], NoteSort::Updated)
    }

    fn tagged(id: &str, book: &str, tags: &[&str]) -> CoreNote {
        let draft = CoreNoteDraft {
            title: id.into(),
            notebook_id: book.into(),
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            ..Default::default()
        };
        note_parse(id, &note_write(&draft, NOW).unwrap())
    }

    fn filtered(
        notes: &[CoreNote],
        books: &[CoreNotebook],
        view: NotesView,
        tag: &str,
    ) -> Snapshot {
        build(&Inputs {
            notes: &notes.iter().collect::<Vec<_>>(),
            notebooks: &books.iter().collect::<Vec<_>>(),
            hidden: &HashSet::new(),
            trash: &[],
            view: &view,
            expanded: &HashSet::new(),
            query: "",
            search_everywhere: false,
            tag: Some(tag),
            sort: NoteSort::Updated,
        })
    }

    #[test]
    fn a_tag_filter_merges_spellings_and_puts_the_notebooks_away() {
        let notes = [
            tagged("a", "work", &["Plan"]),
            tagged("b", "home", &["plan", "food"]),
            tagged("c", "work", &[]),
        ];
        let books = [
            book("work", None, false, false),
            book("home", None, false, false),
        ];
        let shown = filtered(&notes, &books, NotesView::Overview, "PLAN");
        assert_eq!(shown.tag, "Plan");
        assert_eq!(shown.tags, [("Plan".into(), 2), ("food".into(), 1)]);
        assert_eq!(shown.rows.len(), 2);
        assert_eq!(shown.rows[0].tags, "#Plan");
        assert!(shown.cards.is_empty());

        let shown = filtered(&notes, &books, NotesView::Notebook("work".into()), "plan");
        assert_eq!(shown.tags, [("Plan".into(), 1)]);
        assert_eq!(shown.rows.len(), 1);
        assert_eq!(shown.known_tags, ["Plan", "food"]);
    }

    #[test]
    fn a_tag_filter_is_off_when_no_note_in_view_carries_it() {
        let notes = [
            tagged("a", "work", &["plan"]),
            tagged("b", "secret", &["hush"]),
        ];
        let books = [
            book("work", None, false, false),
            book("secret", None, false, true),
        ];
        let shown = filtered(&notes, &books, NotesView::Overview, "hush");
        assert_eq!((shown.tag.as_str(), shown.rows.len()), ("", 1));
        assert!(!shown.cards.is_empty());
    }

    #[test]
    fn a_search_finds_a_note_by_its_tag() {
        let note = tagged("a", "work", &["Groceries"]);
        assert!(matches(&note, "grocer"));
        assert!(!matches(&note, "work"));
    }

    #[test]
    fn a_search_from_a_notebook_keeps_to_it_or_looks_everywhere() {
        let notes = [
            tagged("needle-work", "work", &["plan"]),
            tagged("needle-home", "home", &[]),
            tagged("needle-quiet", "quiet", &["hush"]),
            tagged("needle-shelved", "shelved", &["plan"]),
        ];
        let books = [
            book("work", None, false, false),
            book("home", None, false, false),
            book("quiet", None, false, true),
            book("shelved", None, true, false),
        ];
        let look = |view: &str, query: &str, search_everywhere: bool, tag: Option<&str>| {
            build(&Inputs {
                notes: &notes.iter().collect::<Vec<_>>(),
                notebooks: &books.iter().collect::<Vec<_>>(),
                hidden: &HashSet::new(),
                trash: &[],
                view: &NotesView::from_key(view),
                expanded: &HashSet::new(),
                query,
                search_everywhere,
                tag,
                sort: NoteSort::TitleAscending,
            })
        };

        let here = look("work", "needle", false, None);
        assert_eq!(titles(&here.rows), ["needle-work"]);
        assert_eq!(here.rows[0].detail, "Empty note");

        let everywhere = look("work", "needle", true, None);
        let overview = look("overview", "needle", false, None);
        assert_eq!(
            titles(&everywhere.rows),
            ["needle-home", "needle-quiet", "needle-work"]
        );
        assert_eq!(everywhere.rows, overview.rows);
        assert_eq!(everywhere.total, 3);
        assert_eq!(everywhere.title, "work", "still in the notebook");

        // With nothing typed there is no search to widen.
        assert_eq!(
            look("work", " ", true, None),
            look("work", " ", false, None)
        );

        let tagged = look("quiet", "needle", true, Some("hush"));
        assert_eq!(tagged.tag, "hush", "the filter outlasts the wider search");
        assert_eq!(titles(&tagged.rows), ["needle-quiet"]);

        assert!(look("shelved", "needle", true, None).notebook_archived);
    }

    #[test]
    fn retagging_changes_only_the_tags_and_says_when_there_is_nothing_to_do() {
        let raw =
            r#"{"@type":"Note","title":"t","body":"b","pinned":true,"future":1,"tags":["Work"]}"#;
        let note = note_parse("1", raw);
        let add = |tag: &str| retagged(&note, &TagEdit::Add(tag.into()));
        assert!(add("work").is_none());
        let written = note_write(&add("home").unwrap(), NOW).unwrap();
        assert!(written.contains(r#""tags":["Work","home"]"#));
        assert!(written.contains("\"pinned\":true"));
        assert!(written.contains("\"future\":1"));

        let remove = |tag: &str| retagged(&note, &TagEdit::Remove(tag.into()));
        assert!(remove("home").is_none());
        assert!(!note_write(&remove("WORK").unwrap(), NOW)
            .unwrap()
            .contains("tags"));
    }

    fn snapshot_with(
        notes: &[CoreNote],
        books: &[CoreNotebook],
        view: NotesView,
        query: &str,
        expanded: &[&str],
        sort: NoteSort,
    ) -> Snapshot {
        let notes: Vec<&CoreNote> = notes.iter().collect();
        let books: Vec<&CoreNotebook> = books.iter().collect();
        build(&Inputs {
            notes: &notes,
            notebooks: &books,
            hidden: &HashSet::new(),
            trash: &[],
            view: &view,
            expanded: &expanded.iter().map(|id| (*id).to_string()).collect(),
            query,
            search_everywhere: false,
            tag: None,
            sort,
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
            notebook_actions(id, archived, false, true)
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
    fn only_a_top_level_notebook_can_be_hidden_from_the_overview() {
        let books = [
            book("top", None, false, false),
            book("sub", Some("top"), false, false),
        ];
        let books: Vec<&CoreNotebook> = books.iter().collect();
        assert!(can_toggle_hidden(&books, None, false));
        assert!(can_toggle_hidden(&books, Some("gone"), false));
        assert!(!can_toggle_hidden(&books, Some("top"), false));
        assert!(!can_toggle_hidden(&books, Some("sub"), false));
        // One hidden before it was nested can still be shown again.
        assert!(can_toggle_hidden(&books, Some("top"), true));

        let toggle = |hidden, can_toggle| {
            notebook_actions("work", false, hidden, can_toggle)
                .into_iter()
                .find(|(action, _)| *action == NotebookAction::ToggleHidden)
                .map(|(_, label)| label)
        };
        assert_eq!(toggle(false, true), Some("Hide from overview"));
        assert_eq!(toggle(true, true), Some("Show in overview"));
        assert_eq!(toggle(false, false), None);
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
            "Head\nbold link"
        );
        let long = preview(&"word ".repeat(100));
        assert!(long.ends_with("word..."));
        assert!(long.chars().count() <= PREVIEW_LENGTH + 3);
    }

    #[test]
    fn a_preview_gives_each_item_a_line_and_skips_empty_blocks() {
        assert_eq!(
            preview("- one\n  - inner\n- [ ] two\n\n---\n\n> quoted\n\n![](attachment:x)"),
            "one\ninner\ntwo\nquoted"
        );
    }

    #[test]
    fn a_note_without_prose_is_previewed_by_what_it_holds() {
        assert_eq!(
            preview("```rust\nlet a = 1;\n  let b = 2;\n```"),
            "let a = 1; let b = 2;"
        );
        assert_eq!(preview("> ```\n> quoted\n> ```"), "quoted");
        assert_eq!(preview("![](attachment:x)\n\n```\ncode\n```"), "code");
        assert_eq!(preview("![](attachment:x)"), "Photo");
        assert_eq!(preview("- ![](attachment:x)"), "Photo");
        assert_eq!(preview("|  |  |\n| --- | --- |\n|  |  |"), "Table");
        assert_eq!(preview("---"), "Divider");
        assert_eq!(preview("```\n```"), "Code block");
        assert_eq!(preview("Prose\n\n```\ncode\n```"), "Prose");
        assert_eq!(preview(" \n\n"), "");
        let long = preview(&format!("```\n{}\n```", "word ".repeat(300)));
        assert!(long.starts_with("word") && long.ends_with("word..."));
    }

    #[test]
    fn lines_run_together_are_parted_once() {
        assert_eq!(one_line("Oats\nDone.\nTea:\nmilk"), "Oats, Done. Tea: milk");
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn only_the_overview_names_the_notebook_under_a_title() {
        let books = [book("a", None, false, false)];
        let notes = [
            note("1", "n", "- x\n- y", "a", NOW),
            note("2", "m", "", "a", NOW),
        ];
        let details = |view| -> Vec<String> {
            let mut page = snapshot(&notes, &books, view, "");
            page.rows.sort_by(|a, b| a.id.cmp(&b.id));
            page.rows.into_iter().map(|row| row.detail).collect()
        };
        assert_eq!(
            details(NotesView::Overview),
            ["a  \u{b7}  x, y", "a  \u{b7}  Empty note"]
        );
        assert_eq!(
            details(NotesView::Notebook("a".into())),
            ["x, y", "Empty note"]
        );
    }

    #[test]
    fn a_row_shows_the_date_it_is_ordered_by() {
        let mut one = note("1", "n", "", "a", "2020-06-15T12:00:00Z");
        one.created_at = Some("2019-03-10T12:00:00Z".into());
        let date = |sort| {
            snapshot_with(&[one.clone()], &[], NotesView::Overview, "", &[], sort).rows[0]
                .date
                .clone()
        };
        assert_eq!(date(NoteSort::Updated), "15 Jun 2020");
        assert_eq!(date(NoteSort::CreatedNewest), "10 Mar 2019");
    }

    #[test]
    fn a_short_day_names_the_year_only_when_it_is_another() {
        let stamp = Some("2026-06-15T12:00:00Z");
        assert_eq!(short_day_label(stamp, 2026), "15 Jun");
        assert_eq!(short_day_label(stamp, 2027), "15 Jun 2026");
        assert_eq!(short_day_label(None, 2026), "");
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
        assert_eq!(overview.all_count, 1);
        assert_eq!(ids(&overview.cards), [&default_notebook_id(), "a"]);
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
    fn the_overview_lists_every_note_in_the_chosen_order() {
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
        let first = |sort| {
            let books = [book("a", None, false, false)];
            let overview = snapshot_with(&notes, &books, NotesView::Overview, "", &[], sort);
            assert_eq!(overview.rows.len(), 20);
            assert_eq!(overview.total, 20);
            overview.rows[0].id.clone()
        };
        assert_eq!(first(NoteSort::Updated), "19");
        assert_eq!(first(NoteSort::CreatedOldest), "0");
    }

    #[test]
    fn a_notebook_page_shows_its_notes_and_children() {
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
        assert_eq!(ids(&page.cards), ["c"]);
        let books: Vec<&CoreNotebook> = books.iter().collect();
        assert_eq!(path_to(&books, "c"), ["a", "b", "c"]);
    }

    #[test]
    fn the_sidebar_lists_the_children_of_expanded_notebooks() {
        let books = [
            book("a", None, false, false),
            book("b", Some("a"), false, false),
            book("c", Some("b"), false, false),
            book("d", Some("a"), false, false),
            book("e", None, false, false),
            book("f", Some("e"), false, false),
        ];
        let sidebar = |expanded: &[&str]| {
            let view = NotesView::Overview;
            snapshot_with(&[], &books, view, "", expanded, NoteSort::Updated)
                .notebooks
                .into_iter()
                .filter(|book| book.id != default_notebook_id())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&sidebar(&[])), ["a", "e"]);
        assert_eq!(ids(&sidebar(&["a"])), ["a", "b", "d", "e"]);
        assert_eq!(
            ids(&sidebar(&["a", "b", "e"])),
            ["a", "b", "c", "d", "e", "f"]
        );
        // One inside a closed notebook stays out of sight.
        assert_eq!(ids(&sidebar(&["b"])), ["a", "e"]);

        let rows = sidebar(&["a", "d"]);
        let state = |id: &str| {
            let book = rows.iter().find(|book| book.id == id).unwrap();
            (book.has_children, book.expanded)
        };
        assert_eq!(state("a"), (true, true));
        assert_eq!(state("b"), (true, false));
        assert_eq!(state("d"), (false, false));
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
        let raw = r#"{"@type":"Note","version":1,"title":"t","body":"b","pinned":true,"future":1,"tags":["work"]}"#;
        let note = note_parse("1", raw);
        let written = note_write(&draft_of(&note), NOW).unwrap();
        assert!(written.contains("\"pinned\":true"));
        assert!(written.contains("\"future\":1"));
        assert!(written.contains(r#""tags":["work"]"#));
    }

    #[test]
    fn a_duplicate_keeps_all_but_the_name_and_the_dates() {
        let raw = r#"{"@type":"Note","version":1,"title":"Plan","body":"b","notebookId":"work","parentId":"p","createdAt":"2020-01-01T00:00:00Z","updatedAt":"2020-01-02T00:00:00Z","tags":["work"],"attachments":[{"id":"photo","filename":"a.png","mimeType":"image/png","byteSize":1,"adk":"key","contentHash":"hash","chunkSize":1,"chunkCount":1}],"future":1}"#;
        let original = note_parse("1", raw);
        let copy = note_parse("2", &note_write(&duplicate_of(&original), NOW).unwrap());

        assert_eq!(copy.title, "Plan copy");
        assert_eq!(copy.created_at.as_deref(), Some(NOW));
        assert_eq!(copy.updated_at.as_deref(), Some(NOW));
        assert_eq!(copy.body, original.body);
        assert_eq!(copy.notebook_id, original.notebook_id);
        assert_eq!(copy.parent_id, original.parent_id);
        assert_eq!(copy.tags, original.tags);
        assert_eq!(original.attachments.len(), 1);
        assert_eq!(copy.attachments, original.attachments);
        assert!(copy.raw.contains("\"future\":1"));
    }

    #[test]
    fn only_a_single_note_row_offers_a_duplicate() {
        let offers = |picked| {
            note_row_actions(picked, ["Work".to_string()])
                .iter()
                .any(|(action, _)| *action == NoteRowAction::Duplicate)
        };
        assert!(offers(1));
        assert!(!offers(2));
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
