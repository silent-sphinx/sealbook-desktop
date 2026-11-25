//! What the Bookmarks view shows, worked out from the vault's bookmarks and
//! collections with no Slint in sight, so it can be tested on its own.

use std::collections::{HashMap, HashSet};

use sealbook_core::{
    bookmark_collection_name_by_id, default_bookmark_collection_id, is_web_url, normalize_tags,
    normalize_url, order_bookmarks, order_containers, resolve_collection_id, CoreBookmark,
    CoreBookmarkCollection, CoreBookmarkDraft, CoreBookmarkOrderItem, CoreBookmarkSort,
    CoreOrderItem, BOOKMARK_URL_SCHEME, DEFAULT_BOOKMARK_COLLECTION_NAME,
};

/// The sorts the menu offers, in menu order.
pub const SORTS: [(CoreBookmarkSort, &str); 6] = [
    (CoreBookmarkSort::Updated, "Recently edited"),
    (CoreBookmarkSort::AddedNewest, "Newest added"),
    (CoreBookmarkSort::AddedOldest, "Oldest added"),
    (CoreBookmarkSort::TitleAsc, "Title A to Z"),
    (CoreBookmarkSort::TitleDesc, "Title Z to A"),
    (CoreBookmarkSort::Site, "Site"),
];

/// Most tags the tag menu lists, so it stays a menu rather than a scroll.
const MAX_TAG_CHOICES: usize = 12;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum BookmarkView {
    #[default]
    All,
    Collection(String),
}

impl BookmarkView {
    pub fn key(&self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Collection(id) => id.clone(),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "all" => Self::All,
            id => Self::Collection(id.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub id: String,
    pub title: String,
    pub host: String,
    pub tags: String,
    pub collection_name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CollectionData {
    pub id: String,
    pub name: String,
    pub count: i32,
    pub depth: i32,
    pub hidden_from_all: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub title: String,
    pub rows: Vec<RowData>,
    pub collections: Vec<CollectionData>,
    pub archived_collections: Vec<CollectionData>,
    pub all_count: i32,
    /// Tags the tag menu offers, most used first.
    pub tags: Vec<String>,
    pub empty_text: String,
    /// The viewed collection can be renamed, archived, hidden or trashed.
    pub editable: bool,
    pub collection_name: String,
    pub collection_archived: bool,
    pub collection_hidden: bool,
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

/// Collections that are archived, or sit under one that is.
fn away_ids(collections: &[&CoreBookmarkCollection]) -> HashSet<String> {
    let by_id: HashMap<&str, &CoreBookmarkCollection> = collections
        .iter()
        .map(|entry| (entry.id.as_str(), *entry))
        .collect();
    let mut away = HashSet::new();
    for collection in collections {
        let mut cursor = Some(*collection);
        let mut steps = 0;
        while let Some(current) = cursor {
            if current.archived {
                away.insert(collection.id.clone());
                break;
            }
            steps += 1;
            if steps > collections.len() {
                break;
            }
            cursor = current
                .parent_id
                .as_deref()
                .and_then(|parent| by_id.get(parent).copied());
        }
    }
    away
}

/// Collections kept out of "All bookmarks": marked, or under one that is.
fn kept_out_of_all(collections: &[&CoreBookmarkCollection]) -> HashSet<String> {
    let by_id: HashMap<&str, &CoreBookmarkCollection> = collections
        .iter()
        .map(|entry| (entry.id.as_str(), *entry))
        .collect();
    let mut hidden = HashSet::new();
    for collection in collections {
        let mut cursor = Some(*collection);
        let mut steps = 0;
        while let Some(current) = cursor {
            if current.hide_from_all {
                hidden.insert(collection.id.clone());
                break;
            }
            steps += 1;
            if steps > collections.len() {
                break;
            }
            cursor = current
                .parent_id
                .as_deref()
                .and_then(|parent| by_id.get(parent).copied());
        }
    }
    hidden
}

struct Stored<'a> {
    collection: &'a CoreBookmarkCollection,
}

/// The sidebar's collections, default first then by name, children after their parent.
fn collection_rows(
    collections: &[&CoreBookmarkCollection],
    away: &HashSet<String>,
    hidden_from_all: &HashSet<String>,
    counts: &HashMap<String, i32>,
) -> Vec<CollectionData> {
    let default_id = default_bookmark_collection_id();
    let shown: Vec<Stored> = collections
        .iter()
        .filter(|entry| !away.contains(&entry.id))
        .map(|collection| Stored { collection })
        .collect();
    let order = order_containers(
        &default_id,
        &shown
            .iter()
            .map(|entry| CoreOrderItem {
                id: entry.collection.id.clone(),
                name: entry.collection.name.clone(),
                pinned: false,
                stamp: String::new(),
            })
            .collect::<Vec<_>>(),
    );
    let by_id: HashMap<&str, &Stored> = shown
        .iter()
        .map(|entry| (entry.collection.id.as_str(), entry))
        .collect();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut roots: Vec<&str> = Vec::new();
    for id in &order {
        let entry = by_id[id.as_str()];
        match entry
            .collection
            .parent_id
            .as_deref()
            .filter(|parent| by_id.contains_key(parent) && *parent != id.as_str())
        {
            Some(parent) => children.entry(parent).or_default().push(id),
            None => roots.push(id),
        }
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<(&str, i32)> = roots.iter().rev().map(|id| (*id, 0)).collect();
    while let Some((id, depth)) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let entry = by_id[id];
        rows.push(CollectionData {
            id: id.to_string(),
            name: entry.collection.name.clone(),
            count: counts.get(id).copied().unwrap_or(0),
            depth,
            hidden_from_all: hidden_from_all.contains(id),
        });
        for child in children.get(id).into_iter().flatten().rev() {
            stack.push((child, depth + 1));
        }
    }
    rows
}

pub fn build(
    bookmarks: &[&CoreBookmark],
    collections: &[&CoreBookmarkCollection],
    trashed: &HashSet<String>,
    view: &BookmarkView,
    query: &str,
    tag: Option<&str>,
    sort: CoreBookmarkSort,
) -> Snapshot {
    let default_id = default_bookmark_collection_id();
    let live_collections: Vec<&CoreBookmarkCollection> = collections
        .iter()
        .copied()
        .filter(|collection| !trashed.contains(&collection.id))
        .collect();
    let live: Vec<&CoreBookmark> = bookmarks
        .iter()
        .copied()
        .filter(|bookmark| !trashed.contains(&bookmark.id))
        .collect();
    let away = away_ids(&live_collections);
    let hidden_from_all = kept_out_of_all(&live_collections);
    let home =
        |bookmark: &CoreBookmark| resolve_collection_id(Some(bookmark.collection_id.clone()));

    let mut counts: HashMap<String, i32> = HashMap::new();
    let mut all_count = 0;
    for bookmark in &live {
        let id = home(bookmark);
        *counts.entry(id.clone()).or_default() += 1;
        if !away.contains(&id) && !hidden_from_all.contains(&id) {
            all_count += 1;
        }
    }

    let searching = !query.trim().is_empty();
    let scoped: Vec<&CoreBookmark> = live
        .iter()
        .copied()
        .filter(|bookmark| {
            let id = home(bookmark);
            match view {
                BookmarkView::All => !away.contains(&id) && !hidden_from_all.contains(&id),
                BookmarkView::Collection(scope) => {
                    id == *scope && !(searching && away.contains(&id))
                }
            }
        })
        .collect();

    // A tag found only on archived bookmarks would filter to nothing.
    let mut tag_counts: HashMap<String, (String, i32)> = HashMap::new();
    for bookmark in live
        .iter()
        .filter(|bookmark| !away.contains(&home(bookmark)))
    {
        for entry in &bookmark.tags {
            let slot = tag_counts
                .entry(entry.to_lowercase())
                .or_insert_with(|| (entry.clone(), 0));
            slot.1 += 1;
        }
    }
    let mut tags: Vec<(String, i32)> = tag_counts.into_values().collect();
    tags.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
    let tags: Vec<String> = tags
        .into_iter()
        .take(MAX_TAG_CHOICES)
        .map(|(name, _)| name)
        .collect();

    let wanted_tag = tag.map(str::to_lowercase);
    let shown: Vec<&CoreBookmark> = scoped
        .into_iter()
        .filter(|bookmark| matches(bookmark, query))
        .filter(|bookmark| {
            wanted_tag.as_ref().is_none_or(|wanted| {
                bookmark
                    .tags
                    .iter()
                    .any(|entry| entry.to_lowercase() == *wanted)
            })
        })
        .collect();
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
        sort,
    );
    let owned: Vec<CoreBookmarkCollection> = live_collections
        .iter()
        .map(|entry| (*entry).clone())
        .collect();
    let rows: Vec<RowData> = order
        .iter()
        .filter_map(|position| position.parse::<usize>().ok())
        .map(|position| {
            let bookmark = shown[position];
            RowData {
                id: bookmark.id.clone(),
                title: bookmark.title.clone(),
                host: host(&bookmark.url),
                tags: bookmark.tags.join(", "),
                collection_name: bookmark_collection_name_by_id(
                    &owned,
                    Some(bookmark.collection_id.clone()),
                ),
            }
        })
        .collect();

    let name_of = |id: &str| {
        live_collections
            .iter()
            .find(|collection| collection.id == id)
            .map(|collection| collection.name.clone())
            .unwrap_or_else(|| {
                if id == default_id {
                    DEFAULT_BOOKMARK_COLLECTION_NAME.to_string()
                } else {
                    String::new()
                }
            })
    };
    let (title, collection_name, editable, archived, hidden) = match view {
        BookmarkView::All => (
            "All bookmarks".to_string(),
            String::new(),
            false,
            false,
            false,
        ),
        BookmarkView::Collection(id) => {
            let stored = live_collections
                .iter()
                .find(|collection| collection.id == *id);
            (
                name_of(id),
                name_of(id),
                *id != default_id && stored.is_some(),
                stored.is_some_and(|collection| collection.archived),
                stored.is_some_and(|collection| collection.hide_from_all),
            )
        }
    };
    let empty_text = if searching || tag.is_some() {
        "No bookmarks match".to_string()
    } else {
        "No bookmarks here yet".to_string()
    };

    let mut sidebar = collection_rows(&live_collections, &away, &hidden_from_all, &counts);
    if !sidebar.iter().any(|entry| entry.id == default_id) && !away.contains(&default_id) {
        sidebar.insert(
            0,
            CollectionData {
                id: default_id.clone(),
                name: DEFAULT_BOOKMARK_COLLECTION_NAME.to_string(),
                count: counts.get(&default_id).copied().unwrap_or(0),
                depth: 0,
                hidden_from_all: false,
            },
        );
    }
    let mut archived_collections: Vec<CollectionData> = live_collections
        .iter()
        .filter(|collection| collection.archived)
        .map(|collection| CollectionData {
            id: collection.id.clone(),
            name: collection.name.clone(),
            count: counts.get(&collection.id).copied().unwrap_or(0),
            depth: 0,
            hidden_from_all: false,
        })
        .collect();
    archived_collections.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    Snapshot {
        title,
        rows,
        collections: sidebar,
        archived_collections,
        all_count,
        tags,
        empty_text,
        editable,
        collection_name,
        collection_archived: archived,
        collection_hidden: hidden,
    }
}

/// What the detail pane shows for the selected bookmark.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailData {
    pub id: String,
    pub title: String,
    pub url: String,
    pub notes: String,
    pub tags: String,
    pub collection_id: String,
    pub collection_name: String,
    /// Whether the address may be opened in the browser.
    pub openable: bool,
}

/// What the detail pane's fields hold when the person saves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    pub title: String,
    pub url: String,
    pub notes: String,
    pub tags: String,
    pub collection_id: String,
}

pub fn detail(bookmark: &CoreBookmark, collections: &[&CoreBookmarkCollection]) -> DetailData {
    let owned: Vec<CoreBookmarkCollection> =
        collections.iter().map(|entry| (*entry).clone()).collect();
    DetailData {
        id: bookmark.id.clone(),
        title: if bookmark.derived_title {
            String::new()
        } else {
            bookmark.title.clone()
        },
        url: bookmark.url.clone(),
        notes: bookmark.notes.clone(),
        tags: bookmark.tags.join(", "),
        collection_id: resolve_collection_id(Some(bookmark.collection_id.clone())),
        collection_name: bookmark_collection_name_by_id(
            &owned,
            Some(bookmark.collection_id.clone()),
        ),
        openable: is_web_url(&bookmark.url),
    }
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
    let url = if form.url.trim() == bookmark.url.trim() {
        checked_url(&bookmark.url)?
    } else {
        checked_url(&form.url)?
    };
    let tags: Vec<String> = form.tags.split(',').map(str::to_string).collect();
    Ok(CoreBookmarkDraft {
        url,
        title: form.title.trim().to_string(),
        notes: form.notes.trim_end().to_string(),
        tags: normalize_tags(&tags),
        collection_id: resolve_collection_id(Some(form.collection_id.clone())),
        ..bookmark.draft()
    })
}

#[cfg(test)]
mod tests {
    use sealbook_core::{bookmark_collection_parse, bookmark_parse};

    use super::*;

    fn at(id: &str, json: serde_json::Value) -> CoreBookmark {
        bookmark_parse(id, &json.to_string())
    }

    fn bookmark(id: &str, title: &str, url: &str) -> CoreBookmark {
        at(id, serde_json::json!({"title": title, "url": url}))
    }

    fn collection(id: &str, name: &str) -> CoreBookmarkCollection {
        bookmark_collection_parse(id, &serde_json::json!({"name": name}).to_string())
    }

    fn view_of(
        bookmarks: &[CoreBookmark],
        collections: &[CoreBookmarkCollection],
        view: &BookmarkView,
        query: &str,
        tag: Option<&str>,
    ) -> Snapshot {
        let bookmarks: Vec<&CoreBookmark> = bookmarks.iter().collect();
        let collections: Vec<&CoreBookmarkCollection> = collections.iter().collect();
        build(
            &bookmarks,
            &collections,
            &HashSet::new(),
            view,
            query,
            tag,
            CoreBookmarkSort::TitleAsc,
        )
    }

    fn titles(snapshot: &Snapshot) -> Vec<&str> {
        snapshot.rows.iter().map(|row| row.title.as_str()).collect()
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
        let mut quiet = collection("q", "Quiet");
        quiet.hide_from_all = true;
        let mut under_quiet = collection("u", "Under");
        under_quiet.parent_id = Some("q".into());
        let mut shelved = collection("s", "Shelved");
        shelved.archived = true;
        let b = |id: &str, home: &str| {
            at(
                id,
                serde_json::json!({"title": id, "url": "https://x.example", "collectionId": home}),
            )
        };
        let items = [b("shown", ""), b("a", "q"), b("b", "u"), b("c", "s")];
        let snapshot = view_of(
            &items,
            &[quiet, under_quiet, shelved],
            &BookmarkView::All,
            "",
            None,
        );
        assert_eq!(titles(&snapshot), ["shown"]);
        assert_eq!(snapshot.all_count, 1);
        let quiet_row = snapshot
            .collections
            .iter()
            .find(|entry| entry.id == "q")
            .unwrap();
        assert!(quiet_row.hidden_from_all);
        assert!(snapshot
            .collections
            .iter()
            .any(|entry| entry.id == "u" && entry.hidden_from_all));
        assert!(snapshot.collections.iter().all(|entry| entry.id != "s"));
        assert_eq!(snapshot.archived_collections.len(), 1);
    }

    #[test]
    fn a_collection_shows_only_its_own_bookmarks_even_when_hidden() {
        let mut quiet = collection("q", "Quiet");
        quiet.hide_from_all = true;
        let items = [
            at(
                "a",
                serde_json::json!({"title": "In", "url": "https://x.example", "collectionId": "q"}),
            ),
            bookmark("b", "Out", "https://y.example"),
        ];
        let snapshot = view_of(
            &items,
            &[quiet],
            &BookmarkView::Collection("q".into()),
            "",
            None,
        );
        assert_eq!(titles(&snapshot), ["In"]);
        assert!(snapshot.editable);
        assert!(snapshot.collection_hidden);
    }

    #[test]
    fn a_search_never_reaches_an_archived_collection() {
        let mut shelved = collection("s", "Shelved");
        shelved.archived = true;
        let items = [at(
            "a",
            serde_json::json!({"title": "Needle", "url": "https://x.example", "collectionId": "s"}),
        )];
        let view = BookmarkView::Collection("s".into());
        assert_eq!(
            titles(&view_of(&items, &[shelved.clone()], &view, "", None)),
            ["Needle"]
        );
        assert!(view_of(&items, &[shelved], &view, "needle", None)
            .rows
            .is_empty());
    }

    #[test]
    fn tags_filter_and_the_menu_skips_archived_bookmarks() {
        let mut shelved = collection("s", "Shelved");
        shelved.archived = true;
        let items = [
            at(
                "a",
                serde_json::json!({"title": "A", "url": "https://a.example", "tags": ["Rust", "web"]}),
            ),
            at(
                "b",
                serde_json::json!({"title": "B", "url": "https://b.example", "tags": ["rust"]}),
            ),
            at(
                "c",
                serde_json::json!({"title": "C", "url": "https://c.example", "tags": ["old"], "collectionId": "s"}),
            ),
        ];
        let all = view_of(&items, &[shelved.clone()], &BookmarkView::All, "", None);
        assert_eq!(all.tags, ["Rust", "web"]);
        let filtered = view_of(&items, &[shelved], &BookmarkView::All, "", Some("RUST"));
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
            let bookmarks: Vec<&CoreBookmark> = items.iter().collect();
            let snapshot = build(
                &bookmarks,
                &[],
                &HashSet::new(),
                &BookmarkView::All,
                "",
                None,
                sort,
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
    fn the_sidebar_always_has_the_default_collection_and_nests_children() {
        let work = collection("w", "Work");
        let mut sub = collection("s", "Sub");
        sub.parent_id = Some("w".into());
        let snapshot = view_of(&[], &[sub, work], &BookmarkView::All, "", None);
        let names: Vec<(&str, i32)> = snapshot
            .collections
            .iter()
            .map(|entry| (entry.name.as_str(), entry.depth))
            .collect();
        assert_eq!(
            names,
            [
                (DEFAULT_BOOKMARK_COLLECTION_NAME, 0),
                ("Work", 0),
                ("Sub", 1)
            ]
        );
    }

    #[test]
    fn trashed_bookmarks_and_collections_are_left_out() {
        let items = [
            bookmark("a", "Kept", "https://a.example"),
            bookmark("b", "Gone", "https://b.example"),
        ];
        let bookmarks: Vec<&CoreBookmark> = items.iter().collect();
        let trashed: HashSet<String> = ["b".to_string()].into();
        let snapshot = build(
            &bookmarks,
            &[],
            &trashed,
            &BookmarkView::All,
            "",
            None,
            CoreBookmarkSort::TitleAsc,
        );
        assert_eq!(titles(&snapshot), ["Kept"]);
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
        let data = detail(&stored, &[]);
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
            tags: "a, b, A".into(),
            collection_id: "c".into(),
        };
        let draft = apply_form(&stored, &edited).unwrap();
        assert_eq!(draft.title, "New");
        assert_eq!(draft.url, "https://new.example");
        assert_eq!(draft.notes, "Body");
        assert_eq!(draft.tags, ["a", "b"]);
        assert_eq!(draft.collection_id, "c");
        assert_eq!(draft.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        let bad = Form {
            url: "ftp://x".into(),
            ..edited
        };
        assert!(apply_form(&stored, &bad).is_err());
    }

    #[test]
    fn view_keys_round_trip() {
        for view in [BookmarkView::All, BookmarkView::Collection("x".into())] {
            assert_eq!(BookmarkView::from_key(&view.key()), view);
        }
    }
}
