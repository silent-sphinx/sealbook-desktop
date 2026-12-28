//! What the Bookmarks view shows, worked out from the vault's bookmarks and
//! collections with no Slint in sight, so it can be tested on its own.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use crate::app::menu::{Section, Tone};
use crate::app::trash_list;
use crate::app::tree::{pairs, Forest};
use sealbook_core::{
    ancestor_ids, bookmark_collection_tone, default_bookmark_collection_id, is_web_url,
    may_reparent, normalize_tags, normalize_url, order_bookmarks, order_containers,
    resolve_collection_id, resolved_parents, subtree_ids, CoreBookmark, CoreBookmarkCollection,
    CoreBookmarkDraft, CoreBookmarkOrderItem, CoreBookmarkSort, CoreOrderItem, BOOKMARK_URL_SCHEME,
    DEFAULT_BOOKMARK_COLLECTION_NAME,
};

/// The sorts the menu offers, in menu order, with the key each is saved under.
pub const SORTS: [(CoreBookmarkSort, &str, &str); 6] = [
    (CoreBookmarkSort::Updated, "updated", "Recently updated"),
    (
        CoreBookmarkSort::AddedNewest,
        "added-newest",
        "Newest added",
    ),
    (
        CoreBookmarkSort::AddedOldest,
        "added-oldest",
        "Oldest added",
    ),
    (CoreBookmarkSort::TitleAsc, "title-asc", "Title A to Z"),
    (CoreBookmarkSort::TitleDesc, "title-desc", "Title Z to A"),
    (CoreBookmarkSort::Site, "site", "Site A to Z"),
];

pub fn sort_key(sort: CoreBookmarkSort) -> &'static str {
    SORTS
        .iter()
        .find(|(each, _, _)| *each == sort)
        .map_or("updated", |(_, key, _)| key)
}

pub fn sort_from_key(key: &str) -> CoreBookmarkSort {
    SORTS
        .iter()
        .find(|(_, each, _)| *each == key)
        .map_or(CoreBookmarkSort::Updated, |(sort, _, _)| *sort)
}

/// Most suggestions the tag field offers at once.
const MAX_TAG_SUGGESTIONS: usize = 6;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum BookmarkView {
    #[default]
    All,
    Collection(String),
    Trash,
}

impl BookmarkView {
    pub fn key(&self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Trash => "trash".into(),
            Self::Collection(id) => id.clone(),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "all" => Self::All,
            "trash" => Self::Trash,
            id => Self::Collection(id.to_string()),
        }
    }
}

/// Where a search looks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SearchScope {
    /// The viewed collection, or what "All bookmarks" lists.
    #[default]
    Collection,
    /// Everything not archived or kept out of "All bookmarks".
    All,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub id: String,
    pub title: String,
    /// The host, after the collection where rows come from several.
    pub detail: String,
    /// Shown after the detail, or at the right of a row with room for them.
    pub tags: String,
    pub collection_id: String,
    pub tone: String,
    pub letter: String,
    pub openable: bool,
    /// Where a search found the bookmark when the title, tags and host do not show it.
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CollectionData {
    pub id: String,
    pub name: String,
    pub count: i32,
    pub depth: i32,
    pub tone: String,
    /// Marked "Hide from overview" itself.
    pub hidden: bool,
    /// Hidden itself, or under a collection that is.
    pub dimmed: bool,
    /// Has subcollections that are not archived.
    pub has_children: bool,
    /// Shows its subcollections in the sidebar.
    pub expanded: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrashData {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub is_collection: bool,
}

/// A thing in the trash, as the vault reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct TrashItem {
    pub id: String,
    pub days_left: Option<i64>,
    /// How many items went into the trash with it, itself not counted.
    pub contained: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub title: String,
    /// The collection a search can keep to, empty outside one.
    pub search_place: String,
    pub rows: Vec<RowData>,
    pub collections: Vec<CollectionData>,
    pub archived_collections: Vec<CollectionData>,
    /// The top-level collections, shown above the list on an unsearched "All bookmarks".
    pub cards: Vec<CollectionData>,
    pub all_count: i32,
    /// Every tag on a bookmark that is not archived, with how many carry it.
    pub tags: Vec<(String, i32)>,
    pub trash: Vec<TrashData>,
    pub trash_count: i32,
    pub empty_text: String,
    pub collection_archived: bool,
}

pub struct Inputs<'a> {
    pub bookmarks: &'a [&'a CoreBookmark],
    pub collections: &'a [&'a CoreBookmarkCollection],
    /// Ids the trash hides, whether trashed themselves or inside something trashed.
    pub hidden: &'a HashSet<String>,
    pub trash: &'a [TrashItem],
    pub view: &'a BookmarkView,
    /// Collections whose subcollections the sidebar shows.
    pub expanded: &'a HashSet<String>,
    pub query: &'a str,
    pub scope: SearchScope,
    pub tag: Option<&'a str>,
    pub sort: CoreBookmarkSort,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CollectionAction {
    AddSub,
    Rename,
    Colour,
    ToggleHidden,
    Archive,
    Restore,
    Delete,
}

impl crate::app::menu::MenuAction for CollectionAction {
    fn tone(self) -> Tone {
        match self {
            Self::Delete => Tone::Danger,
            Self::Archive => Tone::Caution,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::AddSub => Section::Create,
            Self::Rename | Self::Colour | Self::ToggleHidden => Section::Change,
            Self::Archive | Self::Restore | Self::Delete => Section::Remove,
        }
    }
}

/// A collection's right-click menu. The default collection can be neither
/// archived nor deleted, only a top-level one carries a colour, and an archived
/// one can only come back or go.
pub fn collection_actions(
    collection: Option<&CoreBookmarkCollection>,
    id: &str,
    archived: bool,
) -> Vec<(CollectionAction, &'static str)> {
    use CollectionAction as Action;
    if archived {
        return vec![
            (Action::Restore, "Restore collection"),
            (Action::Delete, "Delete collection"),
        ];
    }
    let default = id == default_bookmark_collection_id();
    let mut actions = vec![
        (Action::AddSub, "Add subcollection"),
        (Action::Rename, "Rename collection"),
    ];
    if collection.is_none_or(|entry| entry.parent_id.is_none()) {
        actions.push((Action::Colour, "Change colour"));
    }
    let hidden = collection.is_some_and(|entry| entry.hide_from_all);
    actions.push((
        Action::ToggleHidden,
        if hidden {
            "Show in overview"
        } else {
            "Hide from overview"
        },
    ));
    if !default {
        actions.push((Action::Archive, "Archive collection"));
        actions.push((Action::Delete, "Delete collection"));
    }
    actions
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RowAction {
    Edit,
    AddTag,
    RemoveTag,
    Delete,
}

impl crate::app::menu::MenuAction for RowAction {
    fn tone(self) -> Tone {
        match self {
            Self::Delete => Tone::Danger,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::Edit | Self::AddTag | Self::RemoveTag => Section::Change,
            Self::Delete => Section::Remove,
        }
    }
}

/// A bookmark row's right-click menu. A row inside a selection of several acts
/// on the whole selection, so its entries name how many it covers.
pub fn row_actions(picked: usize) -> Vec<(RowAction, String)> {
    use RowAction as Action;
    if picked > 1 {
        let noun = format!("{picked} bookmarks");
        vec![
            (Action::AddTag, format!("Add tag to {noun}")),
            (Action::RemoveTag, format!("Remove tag from {noun}")),
            (Action::Delete, format!("Delete {noun}")),
        ]
    } else {
        vec![
            (Action::Edit, "Edit bookmark".to_string()),
            (Action::Delete, "Delete bookmark".to_string()),
        ]
    }
}

/// The letter on a bookmark's tile: from its site, or its title where the address has none.
fn site_letter(site: &str, title: &str) -> String {
    [site, title]
        .iter()
        .find_map(|text| text.chars().find(|c| c.is_alphanumeric()))
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

/// The host of an address, without `www.`, for a row's second line.
pub fn host(url: &str) -> String {
    let normalized = normalize_url(url);
    let rest = normalized
        .split_once("://")
        .map_or(normalized.as_str(), |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = authority.split(':').next().unwrap_or(authority);
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() {
        url.to_string()
    } else {
        host.to_string()
    }
}

/// Whether a bookmark matches a search: title first, then address, tags, notes.
pub fn matches(bookmark: &CoreBookmark, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    bookmark.title.to_lowercase().contains(&needle)
        || bookmark.url.to_lowercase().contains(&needle)
        || bookmark
            .tags
            .iter()
            .any(|tag| tag.to_lowercase().contains(&needle))
        || bookmark.notes.to_lowercase().contains(&needle)
}

pub(crate) use crate::app::tree::flagged;

/// Every collection in tree order, the default first then by name, as (id, depth).
pub fn tree_order(collections: &[&CoreBookmarkCollection]) -> Vec<(String, i32)> {
    let items: Vec<CoreOrderItem> = collections
        .iter()
        .map(|entry| CoreOrderItem {
            id: entry.id.clone(),
            name: entry.name.clone(),
            pinned: false,
            stamp: String::new(),
        })
        .collect();
    let parents = resolved_parents(&pairs(collections));
    let sorted = order_containers(&default_bookmark_collection_id(), &items);
    let forest = Forest::new(
        sorted
            .iter()
            .filter_map(|id| parents.get_key_value(id))
            .map(|(id, parent)| (id.as_str(), parent.as_deref())),
    );
    let mut out = Vec::new();
    forest.walk(|id, depth| {
        out.push((id.to_string(), depth));
        true
    });
    out
}

/// `id` and every collection above it, for the sidebar to open the way to it.
pub fn path_to(collections: &[&CoreBookmarkCollection], id: &str) -> Vec<String> {
    let mut path = ancestor_ids(&pairs(collections), id);
    path.push(id.to_string());
    path
}

fn name_in(collections: &[&CoreBookmarkCollection], id: &str) -> String {
    collections.iter().find(|entry| entry.id == id).map_or_else(
        || DEFAULT_BOOKMARK_COLLECTION_NAME.to_string(),
        |entry| entry.name.clone(),
    )
}

/// A place a bookmark can be filed: a collection that is not archived.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub depth: i32,
    pub tone: String,
}

/// The live collections in tree order, with the default one, which every account has.
pub fn targets(collections: &[&CoreBookmarkCollection], hidden: &HashSet<String>) -> Vec<Target> {
    let live: Vec<&CoreBookmarkCollection> = collections
        .iter()
        .copied()
        .filter(|entry| !hidden.contains(&entry.id))
        .collect();
    let away = flagged(&live, |entry| entry.archived);
    let mut out: Vec<Target> = tree_order(&live)
        .into_iter()
        .filter(|(id, _)| !away.contains(id))
        .map(|(id, depth)| Target {
            name: name_in(&live, &id),
            tone: bookmark_collection_tone(&live, &id),
            id,
            depth,
        })
        .collect();
    let default = default_bookmark_collection_id();
    if !live.iter().any(|entry| entry.id == default) {
        out.insert(
            0,
            Target {
                name: DEFAULT_BOOKMARK_COLLECTION_NAME.to_string(),
                tone: bookmark_collection_tone(&live, &default),
                id: default,
                depth: 0,
            },
        );
    }
    out
}

/// Whether a collection may be moved under another, `None` being the top level.
/// The default collection stays at the top level: it is where a bookmark with no
/// collection is filed, and burying it would hide that.
pub fn can_move_collection(
    collections: &[&CoreBookmarkCollection],
    id: &str,
    parent: Option<&str>,
) -> bool {
    if id == default_bookmark_collection_id() {
        return parent.is_none();
    }
    may_reparent(&pairs(collections), id, parent)
}

/// Where the view goes when collection `id` leaves: to its parent, or to "All".
pub fn view_after_leaving(
    collections: &[&CoreBookmarkCollection],
    view: &BookmarkView,
    id: &str,
) -> BookmarkView {
    let BookmarkView::Collection(viewed) = view else {
        return view.clone();
    };
    if !subtree_ids(&pairs(collections), id).contains(viewed) {
        return view.clone();
    }
    ancestor_ids(&pairs(collections), id)
        .first()
        .map_or(BookmarkView::All, |parent| {
            BookmarkView::Collection(parent.clone())
        })
}

/// Every tag in use with its count, most used first. The first spelling seen is
/// the one kept.
pub fn tag_counts<'a>(tagged: impl Iterator<Item = &'a [String]>) -> Vec<(String, i32)> {
    let mut counts: HashMap<String, (String, i32)> = HashMap::new();
    for tags in tagged {
        for tag in tags {
            counts
                .entry(tag.to_lowercase())
                .or_insert_with(|| (tag.clone(), 0))
                .1 += 1;
        }
    }
    let mut tags: Vec<(String, i32)> = counts.into_values().collect();
    tags.sort_by_cached_key(|(name, count)| (Reverse(*count), name.to_lowercase()));
    tags
}

fn trash_rows(inputs: &Inputs) -> Vec<TrashData> {
    let bookmarks: HashMap<&str, &CoreBookmark> = inputs
        .bookmarks
        .iter()
        .map(|entry| (entry.id.as_str(), *entry))
        .collect();
    let collections: HashMap<&str, &CoreBookmarkCollection> = inputs
        .collections
        .iter()
        .map(|entry| (entry.id.as_str(), *entry))
        .collect();
    inputs
        .trash
        .iter()
        .filter_map(|item| {
            let detail = trash_list::detail(item.days_left, item.contained);
            if let Some(bookmark) = bookmarks.get(item.id.as_str()) {
                return Some(TrashData {
                    id: item.id.clone(),
                    title: bookmark.title.clone(),
                    detail,
                    is_collection: false,
                });
            }
            let collection = collections.get(item.id.as_str())?;
            Some(TrashData {
                id: item.id.clone(),
                title: collection.name.clone(),
                detail,
                is_collection: true,
            })
        })
        .collect()
}

pub fn build(inputs: &Inputs) -> Snapshot {
    let default = default_bookmark_collection_id();
    let collections: Vec<&CoreBookmarkCollection> = inputs
        .collections
        .iter()
        .copied()
        .filter(|entry| !inputs.hidden.contains(&entry.id))
        .collect();
    let live: Vec<&CoreBookmark> = inputs
        .bookmarks
        .iter()
        .copied()
        .filter(|entry| !inputs.hidden.contains(&entry.id))
        .collect();
    let away = flagged(&collections, |entry| entry.archived);
    let left_out = flagged(&collections, |entry| entry.hide_from_all);
    let home =
        |bookmark: &CoreBookmark| resolve_collection_id(Some(bookmark.collection_id.clone()));
    let in_all = |id: &str| !away.contains(id) && !left_out.contains(id);

    let parents = resolved_parents(&pairs(&collections));
    let with_children: HashSet<&str> = parents
        .iter()
        .filter(|(child, _)| !away.contains(*child))
        .filter_map(|(_, parent)| parent.as_deref())
        .collect();

    let mut counts: HashMap<String, i32> = HashMap::new();
    for bookmark in &live {
        *counts.entry(home(bookmark)).or_default() += 1;
    }
    let data = |id: &str, depth: i32| {
        let hidden = collections
            .iter()
            .any(|entry| entry.id == id && entry.hide_from_all);
        CollectionData {
            id: id.to_string(),
            name: name_in(&collections, id),
            count: counts.get(id).copied().unwrap_or(0),
            depth,
            tone: bookmark_collection_tone(&collections, id),
            hidden,
            dimmed: left_out.contains(id),
            has_children: with_children.contains(id),
            expanded: with_children.contains(id) && inputs.expanded.contains(id),
        }
    };

    let ordered = tree_order(&collections);
    // Tree order puts every parent before its children, so one pass knows whether a parent is listed.
    let mut listed: HashSet<&str> = HashSet::new();
    let mut sidebar: Vec<CollectionData> = Vec::new();
    for (id, depth) in &ordered {
        let revealed = *depth == 0
            || matches!(parents.get(id), Some(Some(parent))
                if listed.contains(parent.as_str()) && inputs.expanded.contains(parent));
        if revealed && !away.contains(id) {
            listed.insert(id.as_str());
            sidebar.push(data(id, *depth));
        }
    }
    // The default collection exists for every account, written or not.
    if !collections.iter().any(|entry| entry.id == default) {
        sidebar.insert(0, data(&default, 0));
    }
    // Only the topmost archived collections are listed.
    let archived_rows: Vec<CollectionData> = ordered
        .iter()
        .filter(|(id, _)| {
            collections
                .iter()
                .any(|entry| entry.id == *id && entry.archived)
                && !matches!(parents.get(id), Some(Some(parent)) if away.contains(parent))
        })
        .map(|(id, _)| data(id, 0))
        .collect();

    let searching = !inputs.query.trim().is_empty();
    let everywhere = searching && inputs.scope == SearchScope::All;
    let wanted_tag = inputs.tag.map(str::to_lowercase);
    let shown: Vec<&CoreBookmark> = live
        .iter()
        .copied()
        .filter(|bookmark| {
            let id = home(bookmark);
            match inputs.view {
                BookmarkView::Trash => false,
                _ if everywhere => in_all(&id),
                BookmarkView::All => in_all(&id),
                BookmarkView::Collection(scope) => {
                    id == *scope && !(searching && away.contains(&id))
                }
            }
        })
        .filter(|bookmark| matches(bookmark, inputs.query))
        .filter(|bookmark| {
            wanted_tag.as_ref().is_none_or(|wanted| {
                bookmark
                    .tags
                    .iter()
                    .any(|tag| tag.to_lowercase() == *wanted)
            })
        })
        .collect();
    // "All" and a search everywhere mix collections, so each row names its own.
    let mixed = everywhere || *inputs.view == BookmarkView::All;
    let needle = inputs.query.trim().to_lowercase();
    let order = order_bookmarks(
        &shown
            .iter()
            .enumerate()
            .map(|(index, bookmark)| CoreBookmarkOrderItem {
                id: index.to_string(),
                title: bookmark.title.clone(),
                url: bookmark.url.clone(),
                created_at: bookmark.created_at.clone(),
                updated_at: bookmark.updated_at.clone(),
            })
            .collect::<Vec<_>>(),
        inputs.sort,
    );
    // Core reads every collection to find a colour, so each is asked for once.
    let mut tones: HashMap<String, String> = HashMap::new();
    let rows: Vec<RowData> = order
        .iter()
        .filter_map(|position| position.parse::<usize>().ok())
        .map(|position| {
            let bookmark = shown[position];
            let id = home(bookmark);
            // A bookmark naming a collection that is gone wears the default one's tone.
            let filed = if collections.iter().any(|entry| entry.id == id) {
                id
            } else {
                default.clone()
            };
            let site = host(&bookmark.url);
            let mut parts = Vec::new();
            if mixed {
                parts.push(name_in(&collections, &filed));
            }
            parts.push(site.clone());
            let detail = parts.join("  \u{b7}  ");
            RowData {
                id: bookmark.id.clone(),
                title: bookmark.title.clone(),
                detail,
                tags: bookmark.tags.join(", "),
                letter: site_letter(&site, &bookmark.title),
                tone: tones
                    .entry(filed.clone())
                    .or_insert_with(|| bookmark_collection_tone(&collections, &filed))
                    .clone(),
                collection_id: filed,
                openable: is_web_url(&bookmark.url),
                snippet: if searching {
                    search_snippet(bookmark, &site, &needle)
                } else {
                    String::new()
                },
            }
        })
        .collect();

    let cards = match inputs.view {
        _ if searching || inputs.tag.is_some() => Vec::new(),
        BookmarkView::All => sidebar
            .iter()
            .filter(|entry| entry.depth == 0 && in_all(&entry.id))
            .cloned()
            .collect(),
        // An archived collection's subcollections are archived with it, and still shown inside it.
        BookmarkView::Collection(viewed) => ordered
            .iter()
            .filter(|(id, _)| {
                matches!(parents.get(id), Some(Some(parent)) if parent == viewed)
                    && (!away.contains(id) || away.contains(viewed))
            })
            .map(|(id, _)| data(id, 0))
            .collect(),
        BookmarkView::Trash => Vec::new(),
    };
    let (mut title, collection_archived) = match inputs.view {
        BookmarkView::All => ("All bookmarks".to_string(), false),
        BookmarkView::Trash => ("Trash".to_string(), false),
        BookmarkView::Collection(id) => (name_in(&collections, id), away.contains(id)),
    };
    let search_place = match inputs.view {
        BookmarkView::Collection(_) => title.clone(),
        _ => String::new(),
    };
    if searching && *inputs.view != BookmarkView::Trash {
        let quoted = format!("\u{201c}{}\u{201d}", inputs.query.trim());
        title = if mixed {
            format!("Results for {quoted}")
        } else {
            format!("Results for {quoted} in {title}")
        };
    }
    let empty_text = match inputs.view {
        BookmarkView::Trash => "The trash is empty",
        _ if searching || inputs.tag.is_some() => "No bookmarks match that search.",
        _ => "No bookmarks here yet",
    }
    .to_string();
    let trash = trash_rows(inputs);

    Snapshot {
        title,
        search_place,
        all_count: live.iter().filter(|entry| in_all(&home(entry))).count() as i32,
        // A tag found only on archived bookmarks would filter to nothing.
        tags: tag_counts(
            live.iter()
                .copied()
                .filter(|entry| !away.contains(&home(entry)))
                .map(|entry| entry.tags.as_slice()),
        ),
        trash_count: trash.len() as i32,
        trash: if *inputs.view == BookmarkView::Trash {
            trash
        } else {
            Vec::new()
        },
        rows,
        collections: sidebar,
        archived_collections: archived_rows,
        cards,
        empty_text,
        collection_archived,
    }
}

/// Characters of context a snippet keeps before the match; the row elides what runs past its end.
const SNIPPET_LEAD: usize = 30;
const SNIPPET_TAIL: usize = 120;

/// Why a search found `bookmark`, when the row's title, host and tags do not
/// show it: the full address, or the notes around the match.
fn search_snippet(bookmark: &CoreBookmark, site: &str, needle: &str) -> String {
    let shown = |text: &str| text.to_lowercase().contains(needle);
    if needle.is_empty() || shown(&bookmark.title) || bookmark.tags.iter().any(|tag| shown(tag)) {
        return String::new();
    }
    if shown(&bookmark.url) && !shown(site) {
        return bookmark.url.clone();
    }
    excerpt(&bookmark.notes, needle).unwrap_or_default()
}

/// `text` on one line around the first match of `needle` (already lower case),
/// with ellipses where it was cut.
fn excerpt(text: &str, needle: &str) -> Option<String> {
    let flat: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    // Lowering can change a character's length, so map each lowered byte back to its character.
    let mut lowered = String::new();
    let mut owner: Vec<usize> = Vec::new();
    for (index, character) in flat.iter().enumerate() {
        for low in character.to_lowercase() {
            let before = lowered.len();
            lowered.push(low);
            owner.resize(owner.len() + lowered.len() - before, index);
        }
    }
    let at = lowered.find(needle)?;
    let first = owner[at];
    let last = owner[at + needle.len() - 1];
    let start = first.saturating_sub(SNIPPET_LEAD);
    let end = (last + 1 + SNIPPET_TAIL).min(flat.len());
    let mut out = String::new();
    if start > 0 {
        out.push('\u{2026}');
    }
    out.extend(&flat[start..end]);
    if end < flat.len() {
        out.push('\u{2026}');
    }
    Some(out)
}

/// `tags` with what was typed added, commas separating several. A tag already
/// there in any case keeps its first spelling, and one the history knows takes
/// the history's.
pub fn add_tags(tags: &[String], typed: &str, history: &[String]) -> Vec<String> {
    let mut all = tags.to_vec();
    for part in typed.split(',') {
        let part = part.trim();
        let spelled = history
            .iter()
            .find(|known| known.to_lowercase() == part.to_lowercase())
            .map_or(part, String::as_str);
        all.push(spelled.to_string());
    }
    normalize_tags(&all)
}

/// Known tags matching what is being typed and not already added.
pub fn suggest_tags(tags: &[String], typed: &str, history: &[String]) -> Vec<String> {
    let needle = typed.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let have: HashSet<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
    history
        .iter()
        .filter(|known| {
            let known = known.to_lowercase();
            known.contains(&needle) && !have.contains(&known)
        })
        .take(MAX_TAG_SUGGESTIONS)
        .cloned()
        .collect()
}

/// `tags` with `tag` added, or `None` when it is already there or there is no room.
pub fn tag_added(tags: &[String], tag: &str) -> Option<Vec<String>> {
    let current = normalize_tags(tags);
    let mut next = current.clone();
    next.push(tag.to_string());
    let next = normalize_tags(&next);
    (next.len() != current.len()).then_some(next)
}

/// `tags` without `tag`, matched regardless of case, or `None` when it is not there.
pub fn tag_removed(tags: &[String], tag: &str) -> Option<Vec<String>> {
    let key = tag.trim().to_lowercase();
    let next: Vec<String> = tags
        .iter()
        .filter(|entry| entry.to_lowercase() != key)
        .cloned()
        .collect();
    (next.len() != tags.len()).then_some(next)
}

/// The draft a bulk "add tag" writes, or `None` when it would change nothing.
pub fn with_tag_added(bookmark: &CoreBookmark, tag: &str) -> Option<CoreBookmarkDraft> {
    tag_added(&bookmark.tags, tag).map(|tags| CoreBookmarkDraft {
        tags,
        ..bookmark.draft()
    })
}

/// As [`with_tag_added`], for taking a tag off, matched regardless of case.
pub fn with_tag_removed(bookmark: &CoreBookmark, tag: &str) -> Option<CoreBookmarkDraft> {
    tag_removed(&bookmark.tags, tag).map(|tags| CoreBookmarkDraft {
        tags,
        ..bookmark.draft()
    })
}

/// The draft that files a bookmark in `target`, or `None` when it is already there.
pub fn moved_to(bookmark: &CoreBookmark, target: &str) -> Option<CoreBookmarkDraft> {
    (resolve_collection_id(Some(bookmark.collection_id.clone())) != target).then(|| {
        CoreBookmarkDraft {
            collection_id: target.to_string(),
            ..bookmark.draft()
        }
    })
}

/// A change made to every picked bookmark.
#[derive(Clone, Debug, PartialEq)]
pub enum BulkEdit {
    AddTag(String),
    RemoveTag(String),
    MoveTo(String),
}

/// The drafts to write for `picked`, and how many were skipped because a newer
/// version of Sealbook saved them.
pub fn plan_bulk<'a>(
    picked: impl Iterator<Item = &'a CoreBookmark>,
    edit: &BulkEdit,
) -> (Vec<(String, CoreBookmarkDraft)>, usize) {
    let mut drafts = Vec::new();
    let mut skipped = 0;
    for bookmark in picked {
        let draft = match edit {
            BulkEdit::AddTag(tag) => with_tag_added(bookmark, tag),
            BulkEdit::RemoveTag(tag) => with_tag_removed(bookmark, tag),
            BulkEdit::MoveTo(target) => moved_to(bookmark, target),
        };
        match draft {
            Some(_) if !bookmark.readable => skipped += 1,
            Some(draft) => drafts.push((bookmark.id.clone(), draft)),
            None => {}
        }
    }
    (drafts, skipped)
}

/// The tags on any of `picked`, most used first.
pub fn tags_on<'a>(picked: impl Iterator<Item = &'a CoreBookmark>) -> Vec<(String, i32)> {
    tag_counts(picked.map(|bookmark| bookmark.tags.as_slice()))
}

/// What the detail pane shows for the selected bookmark.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailData {
    pub id: String,
    /// The listed title, for the pane's heading.
    pub heading: String,
    pub title: String,
    pub url: String,
    pub notes: String,
    pub tags: Vec<String>,
    pub collection_id: String,
    /// Whether the address may be opened in the browser.
    pub openable: bool,
}

/// What the detail pane's fields hold when the person saves.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Form {
    pub title: String,
    pub url: String,
    pub notes: String,
    pub tags: Vec<String>,
    pub collection_id: String,
}

pub fn detail(bookmark: &CoreBookmark) -> DetailData {
    DetailData {
        id: bookmark.id.clone(),
        heading: bookmark.title.clone(),
        title: bookmark.draft().title,
        url: bookmark.url.clone(),
        notes: bookmark.notes.clone(),
        tags: bookmark.tags.clone(),
        collection_id: resolve_collection_id(Some(bookmark.collection_id.clone())),
        openable: is_web_url(&bookmark.url),
    }
}

/// What two addresses are compared by: the scheme and host in lower case and a
/// trailing slash dropped, as neither changes the page. The path keeps its case.
fn address_key(url: &str) -> String {
    let normalized = normalize_url(url);
    let (scheme, rest) = normalized
        .split_once("://")
        .unwrap_or(("", normalized.as_str()));
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let tail = if tail.contains(['?', '#']) {
        tail
    } else {
        tail.strip_suffix('/').unwrap_or(tail)
    };
    format!(
        "{}://{}{tail}",
        scheme.to_ascii_lowercase(),
        authority.to_lowercase()
    )
}

/// Another bookmark already holding `url`, `own` being the one being edited.
pub fn same_address<'a>(
    mut bookmarks: impl Iterator<Item = &'a CoreBookmark>,
    url: &str,
    own: &str,
) -> Option<&'a CoreBookmark> {
    if !is_web_url(url) {
        return None;
    }
    let wanted = address_key(url);
    bookmarks.find(|entry| entry.id != own && address_key(&entry.url) == wanted)
}

/// The address as it is stored, or the sentence to show when it is not a web page.
pub fn checked_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Enter an address.".to_string());
    }
    if !is_web_url(url) {
        return Err(BOOKMARK_URL_SCHEME.to_string());
    }
    Ok(normalize_url(url))
}

/// The bookmark as the form would save it, or the sentence to show when a field
/// is not valid. An address left as it was is not rewritten.
pub fn apply_form(bookmark: &CoreBookmark, form: &Form) -> Result<CoreBookmarkDraft, String> {
    let unchanged = form.url.trim() == bookmark.url.trim();
    let url = checked_url(if unchanged { &bookmark.url } else { &form.url })?;
    Ok(CoreBookmarkDraft {
        url,
        ..form_draft(form, bookmark.draft())
    })
}

/// A bookmark about to be made from the form.
pub fn new_draft(form: &Form) -> Result<CoreBookmarkDraft, String> {
    Ok(CoreBookmarkDraft {
        url: checked_url(&form.url)?,
        ..form_draft(form, CoreBookmarkDraft::default())
    })
}

fn form_draft(form: &Form, base: CoreBookmarkDraft) -> CoreBookmarkDraft {
    CoreBookmarkDraft {
        title: form.title.trim().to_string(),
        notes: form.notes.trim_end().to_string(),
        tags: normalize_tags(&form.tags),
        collection_id: resolve_collection_id(Some(form.collection_id.clone())),
        ..base
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
