//! What the Messages screen shows, worked out from the vault's conversations
//! and the messages of the parts that have been read.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use sealbook_core::{
    chat_collection_parse, chat_contact_matches, default_chat_collection_id,
    flagged_with_descendants, may_reparent, resolved_parents, subtree_ids, CoreChatCollection,
    CoreChatConversation, CoreChatMessage, CoreChatMessageKind, CoreChatParticipant, CoreChatRow,
    CoreContact, CHAT_PLATFORMS,
};
use sealbook_vault::chats::{ChatChoice, ExportRead, ImportRequest, ReadOptions};

pub const SORTS: [(&str, &str); 2] = [("recent", "Last message"), ("title", "Title")];

/// The most messages on screen at once, which keeps a long history responsive.
pub const WINDOW: usize = 200;
/// How far scrolling to an end moves the window. At most a quarter of it, or
/// the rows on screen are rebuilt rather than kept and the place is lost.
pub const STEP: usize = 50;

/// Text from another app, with the characters that reorder what follows them
/// shown instead of obeyed, so a name or a link cannot read as something else.
pub fn visible(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '\u{FFFD}',
            _ => c,
        })
        .collect()
}

pub fn source_name(format: &str) -> &'static str {
    match format {
        "whatsapp" => "WhatsApp",
        "telegram" => "Telegram",
        "instagram" => "Instagram",
        "sms-backup" => "SMS",
        "csv" => "CSV file",
        _ => "Another app",
    }
}

/// The label for a stored platform key. One this build does not know is shown
/// as it is stored.
pub fn platform_name(key: &str) -> String {
    CHAT_PLATFORMS
        .iter()
        .find(|(each, _)| *each == key)
        .map_or_else(|| visible(key), |(_, label)| label.to_string())
}

/// The platforms to offer as key and label: the known apps, then any name typed
/// on another conversation so it need not be typed again.
pub fn platform_choices(chats: &[&CoreChatConversation]) -> Vec<(String, String)> {
    let known = |key: &str| CHAT_PLATFORMS.iter().any(|(each, _)| *each == key);
    let typed: BTreeMap<String, &str> = chats
        .iter()
        .filter_map(|chat| chat.platform.as_deref())
        .filter(|key| !known(key))
        .map(|key| (key.to_lowercase(), key))
        .collect();
    CHAT_PLATFORMS
        .iter()
        .map(|(key, label)| (key.to_string(), label.to_string()))
        .chain(
            typed
                .into_values()
                .map(|key| (key.to_string(), platform_name(key))),
        )
        .collect()
}

/// A message's time as a wall clock in the conversation's zone. A time without
/// an offset is already one.
pub fn local_time(at: &str, zone: &TimeZone) -> Option<DateTime> {
    match at.parse::<Timestamp>() {
        Ok(instant) => Some(instant.to_zoned(zone.clone()).datetime()),
        Err(_) => at.parse().ok(),
    }
}

pub fn zone_of(chat: &CoreChatConversation) -> TimeZone {
    chat.time_zone
        .as_deref()
        .and_then(|name| TimeZone::get(name).ok())
        .unwrap_or_else(TimeZone::system)
}

fn day_label(date: Date) -> String {
    date.strftime("%a %-d %b %Y").to_string()
}

/// "14:05" today, "3 Mar" this year, "3 Mar 2024" before.
fn short_when(at: DateTime, today: Date) -> String {
    let date = at.date();
    if date == today {
        at.strftime("%H:%M").to_string()
    } else if date.year() == today.year() {
        date.strftime("%-d %b").to_string()
    } else {
        date.strftime("%-d %b %Y").to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRow {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub when: String,
    pub color: Option<String>,
    /// Empty when it is not known which app the thread is from.
    pub platform: String,
}

/// The conversations to list, filtered by title and the people in them, each in
/// its collection's colour from `tones`.
pub fn list(
    chats: &[&CoreChatConversation],
    tones: &HashMap<String, String>,
    query: &str,
    sort: &str,
    today: Date,
) -> Vec<ListRow> {
    let needle = query.trim().to_lowercase();
    let mut shown: Vec<&&CoreChatConversation> = chats
        .iter()
        .filter(|chat| {
            needle.is_empty()
                || chat.title.to_lowercase().contains(&needle)
                || chat.participants.iter().any(|person| {
                    person.name.to_lowercase().contains(&needle)
                        || person.shown_name().to_lowercase().contains(&needle)
                        || person.addresses.iter().any(|a| a.contains(&needle))
                })
        })
        .collect();
    match sort {
        "title" => shown.sort_by_key(|chat| (chat.title.to_lowercase(), chat.id.clone())),
        _ => shown.sort_by(|a, b| b.last_at.cmp(&a.last_at).then_with(|| a.id.cmp(&b.id))),
    }
    shown
        .into_iter()
        .map(|chat| ListRow {
            id: chat.id.clone(),
            title: visible(&chat.title),
            preview: match chat.last_preview.as_deref() {
                Some(text) => visible(&text.replace('\n', " ")),
                None => format!("{} messages", chat.message_count),
            },
            when: chat
                .last_at
                .as_deref()
                .and_then(|at| local_time(at, &zone_of(chat)))
                .map(|at| short_when(at, today))
                .unwrap_or_default(),
            color: tones.get(&chat.collection_id).cloned(),
            platform: chat.platform_key().map(platform_name).unwrap_or_default(),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionRow {
    pub id: String,
    pub name: String,
    pub depth: i32,
    /// Conversations in it and in the collections under it.
    pub count: usize,
    pub color: Option<String>,
    pub has_children: bool,
    pub expanded: bool,
}

fn tree_pairs(collections: &[&CoreChatCollection]) -> Vec<(String, Option<String>)> {
    collections
        .iter()
        .map(|each| (each.id.clone(), each.parent_id.clone()))
        .collect()
}

/// `root` and every collection under it.
pub fn within(collections: &[&CoreChatCollection], root: &str) -> HashSet<String> {
    let mut found: HashSet<String> = subtree_ids(&tree_pairs(collections), root)
        .into_iter()
        .collect();
    found.insert(root.to_string());
    found
}

/// The colour each collection shows: its top-level collection's own. One under a
/// missing parent counts as top level, and an uncoloured one is absent.
pub fn tones(collections: &[&CoreChatCollection]) -> HashMap<String, String> {
    let parents = resolved_parents(&tree_pairs(collections));
    let own: HashMap<&str, &str> = collections
        .iter()
        .filter_map(|each| {
            let color = each.color.as_deref()?.trim();
            (!color.is_empty()).then_some((each.id.as_str(), color))
        })
        .collect();
    parents
        .keys()
        .filter_map(|id| {
            let mut top = id.as_str();
            // resolved_parents breaks cycles, so this walk ends.
            while let Some(Some(parent)) = parents.get(top) {
                top = parent;
            }
            Some((id.clone(), own.get(top)?.to_string()))
        })
        .collect()
}

/// The archived collections and every collection under them.
pub fn put_away(collections: &[&CoreChatCollection]) -> HashSet<String> {
    let items: Vec<(String, Option<String>, bool)> = collections
        .iter()
        .map(|each| (each.id.clone(), each.parent_id.clone(), each.archived))
        .collect();
    flagged_with_descendants(&items)
}

/// The collections whose conversations a view lists: "" for all, else a
/// collection and those under it. Archived ones are left out, unless the view
/// is itself archived.
fn view_scope(
    collections: &[&CoreChatCollection],
    away: &HashSet<String>,
    view: &str,
) -> Option<HashSet<String>> {
    if view.is_empty() {
        return None;
    }
    let mut inside = within(collections, view);
    if !away.contains(view) {
        inside.retain(|id| !away.contains(id));
    }
    Some(inside)
}

/// The conversations a view lists. Those in archived collections show only
/// when one of those is being looked at.
pub fn in_view<'a>(
    collections: &[&CoreChatCollection],
    chats: &[&'a CoreChatConversation],
    view: &str,
) -> Vec<&'a CoreChatConversation> {
    let away = put_away(collections);
    let scope = view_scope(collections, &away, view);
    chats
        .iter()
        .copied()
        .filter(|chat| match &scope {
            None => !away.contains(&chat.collection_id),
            Some(inside) => inside.contains(&chat.collection_id),
        })
        .collect()
}

/// Whether collection `id` may go under `parent`, or to the top level with
/// `None`. The default collection stays at the top level, and nothing moves
/// into, out of or within the archive.
pub fn can_move_collection(
    collections: &[&CoreChatCollection],
    id: &str,
    parent: Option<&str>,
) -> bool {
    let default = default_chat_collection_id();
    if id == default {
        return parent.is_none();
    }
    let away = put_away(collections);
    if away.contains(id) || parent.is_some_and(|parent| away.contains(parent)) {
        return false;
    }
    let mut pairs = tree_pairs(collections);
    if !pairs.iter().any(|(each, _)| *each == default) {
        pairs.push((default, None));
    }
    may_reparent(&pairs, id, parent)
}

pub fn is_top_level(collections: &[&CoreChatCollection], id: &str) -> bool {
    matches!(
        resolved_parents(&tree_pairs(collections)).get(id),
        Some(None)
    ) || (id == default_chat_collection_id() && !collections.iter().any(|each| each.id == id))
}

/// A collection's name, the default one's included before it has been stored.
/// Empty for one that is not there.
pub fn collection_name(collections: &[&CoreChatCollection], id: &str) -> String {
    match collections.iter().find(|each| each.id == id) {
        Some(each) => visible(&each.name),
        None if id == default_chat_collection_id() => chat_collection_parse(id, "{}").name,
        None => String::new(),
    }
}

/// The collections as a tree, the default one first and then by name, leaving
/// out what is under a folded one.
pub fn collection_rows(
    collections: &[&CoreChatCollection],
    chats: &[&CoreChatConversation],
    collapsed: &HashSet<String>,
) -> Vec<CollectionRow> {
    let default = default_chat_collection_id();
    // Every account has it, whether or not its object has arrived yet.
    let unstored = (!collections.iter().any(|each| each.id == default))
        .then(|| chat_collection_parse(&default, "{}"));
    let mut collections = collections.to_vec();
    collections.extend(unstored.as_ref());
    let collections = collections.as_slice();
    let parents = resolved_parents(&tree_pairs(collections));
    let shades = tones(collections);
    let away = put_away(collections);
    let mut children: HashMap<Option<&str>, Vec<&CoreChatCollection>> = HashMap::new();
    for each in collections.iter().filter(|each| !away.contains(&each.id)) {
        let parent = parents.get(&each.id).and_then(Option::as_deref);
        children.entry(parent).or_default().push(each);
    }
    for siblings in children.values_mut() {
        siblings.sort_by_key(|each| {
            (
                each.id != default,
                each.name.to_lowercase(),
                each.id.clone(),
            )
        });
    }
    let mut rows = Vec::new();
    let mut stack: Vec<(&CoreChatCollection, i32)> = children
        .get(&None)
        .into_iter()
        .flatten()
        .rev()
        .map(|each| (*each, 0))
        .collect();
    while let Some((each, depth)) = stack.pop() {
        let below = children.get(&Some(each.id.as_str()));
        let open = !collapsed.contains(&each.id);
        let inside = view_scope(collections, &away, &each.id).unwrap_or_default();
        rows.push(CollectionRow {
            id: each.id.clone(),
            name: visible(&each.name),
            depth,
            count: chats
                .iter()
                .filter(|chat| inside.contains(&chat.collection_id))
                .count(),
            color: shades.get(&each.id).cloned(),
            has_children: below.is_some(),
            expanded: open,
        });
        if open {
            stack.extend(
                below
                    .into_iter()
                    .flatten()
                    .rev()
                    .map(|child| (*child, depth + 1)),
            );
        }
    }
    rows
}

/// The topmost archived collections, by name, each counting everything under it.
pub fn archived_rows(
    collections: &[&CoreChatCollection],
    chats: &[&CoreChatConversation],
) -> Vec<CollectionRow> {
    let parents = resolved_parents(&tree_pairs(collections));
    let away = put_away(collections);
    let shades = tones(collections);
    let mut tops: Vec<&CoreChatCollection> = collections
        .iter()
        .copied()
        .filter(|each| each.archived)
        .filter(
            |each| !matches!(parents.get(&each.id), Some(Some(parent)) if away.contains(parent)),
        )
        .collect();
    tops.sort_by_key(|each| (each.name.to_lowercase(), each.id.clone()));
    tops.into_iter()
        .map(|each| {
            let inside = within(collections, &each.id);
            CollectionRow {
                id: each.id.clone(),
                name: visible(&each.name),
                depth: 0,
                count: chats
                    .iter()
                    .filter(|chat| inside.contains(&chat.collection_id))
                    .count(),
                color: shades.get(&each.id).cloned(),
                has_children: false,
                expanded: false,
            }
        })
        .collect()
}

/// A stored file as the thread shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    /// The id of its read-only entry in Drive.
    pub id: String,
    pub name: String,
    pub image: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadRow {
    pub seq: u64,
    /// The date, on the first message of a day.
    pub day: String,
    pub system: bool,
    pub own: bool,
    /// Set where the sender changes, in a conversation of more than two.
    pub sender: String,
    /// The sender's name for their colour, set on every message of theirs.
    pub hue_of: String,
    pub text: String,
    pub time: String,
    pub files: Vec<FileRef>,
    pub link: String,
    pub highlighted: bool,
}

/// The first web address in a message.
pub fn first_link(text: &str) -> Option<&str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
        .find_map(|word| {
            let start = word.find("https://").or_else(|| word.find("http://"))?;
            let link = word[start..].trim_end_matches(['.', ',', ')', ']', '!', '?', ';', ':']);
            let host = link.split_once("//")?.1;
            (!host.is_empty()).then_some(link)
        })
}

/// The messages of `window`, which is within `messages`.
pub fn thread(
    messages: &[CoreChatMessage],
    window: Range<usize>,
    chat: &CoreChatConversation,
    files: &HashMap<String, FileRef>,
    highlight: Option<u64>,
) -> Vec<ThreadRow> {
    let zone = zone_of(chat);
    let people: HashMap<&str, &CoreChatParticipant> = chat
        .participants
        .iter()
        .map(|person| (person.id.as_str(), person))
        .collect();
    let grouped = chat.participants.len() > 2;
    let mut day = None;
    let mut last_from: Option<&str> = None;
    messages[window]
        .iter()
        .map(|message| {
            let at = local_time(&message.at, &zone);
            let date = at.map(|at| at.date());
            let new_day = date != day;
            day = date;
            let system = message.kind == CoreChatMessageKind::System;
            let person = message.from.as_deref().and_then(|id| people.get(id));
            let from = if system {
                None
            } else {
                message.from.as_deref()
            };
            let changed = from != last_from || new_day;
            last_from = from;
            let own = person.is_some_and(|person| person.is_self);
            let name = person
                .map(|person| visible(person.shown_name()))
                .unwrap_or_default();
            let shown: Vec<FileRef> = message
                .media
                .iter()
                .filter_map(|id| files.get(id).cloned())
                .collect();
            let text = match message.kind {
                CoreChatMessageKind::Deleted if message.text.is_empty() => {
                    "This message was deleted".to_string()
                }
                CoreChatMessageKind::Media if message.text.is_empty() && shown.is_empty() => {
                    "File not in the export".to_string()
                }
                CoreChatMessageKind::Call if message.text.is_empty() => "Call".to_string(),
                _ => visible(&message.text),
            };
            ThreadRow {
                seq: message.seq,
                day: match date {
                    Some(date) if new_day => day_label(date),
                    _ => String::new(),
                },
                system,
                own,
                sender: if grouped && changed && !own && !system {
                    name.clone()
                } else {
                    String::new()
                },
                hue_of: name,
                link: first_link(&message.text)
                    .map(str::to_string)
                    .unwrap_or_default(),
                text,
                time: {
                    let clock = at
                        .map(|at| at.strftime("%H:%M").to_string())
                        .unwrap_or_default();
                    if message.edited {
                        format!("edited {clock}")
                    } else {
                        clock
                    }
                },
                files: shown,
                highlighted: highlight == Some(message.seq),
            }
        })
        .collect()
}

/// The oldest part to read on opening, given each part's message count: parts
/// are of any size after later imports, so enough are taken to fill the window.
pub fn first_part_to_load(counts: &[u32]) -> usize {
    let mut held = 0;
    for (at, count) in counts.iter().enumerate().rev() {
        held += *count as usize;
        if held >= WINDOW {
            return at;
        }
    }
    0
}

/// A window of at most [`WINDOW`] messages ending at `end`.
pub fn window_ending(len: usize, end: usize) -> Range<usize> {
    let end = end.clamp(WINDOW.min(len), len);
    end.saturating_sub(WINDOW)..end
}

/// A window with `index` near its middle.
pub fn window_around(len: usize, index: usize) -> Range<usize> {
    window_ending(len, index.saturating_add(WINDOW / 2))
}

/// The first message on or after `date`, or the last one when all are before.
pub fn index_of_date(
    messages: &[CoreChatMessage],
    chat: &CoreChatConversation,
    date: Date,
) -> Option<usize> {
    let zone = zone_of(chat);
    messages
        .iter()
        .position(|message| local_time(&message.at, &zone).is_some_and(|at| at.date() >= date))
        .or_else(|| messages.len().checked_sub(1))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub contact_id: String,
    pub name: String,
    /// A shared number or address, not only the same name.
    pub exact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPerson {
    pub id: String,
    pub name: String,
    pub address: String,
    pub own: bool,
    pub contact: Option<Suggestion>,
    pub link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewChat {
    pub key: String,
    pub title: String,
    pub messages: usize,
    pub include: bool,
    /// The archived conversations these messages could join, as id and title:
    /// those from the same kind of export.
    pub targets: Vec<(String, String)>,
    /// The one of `targets` to add to, or `None` to make a new conversation.
    pub into: Option<String>,
    pub people: Vec<ReviewPerson>,
}

/// What the review dialog offers for an export.
pub fn review(
    read: &ExportRead,
    archived: &[&CoreChatConversation],
    contacts: &[&CoreContact],
) -> Vec<ReviewChat> {
    let rows: Vec<CoreChatRow> = contacts
        .iter()
        .map(|contact| CoreChatRow {
            id: contact.id.clone(),
            raw: contact.raw.clone(),
        })
        .collect();
    let names: HashMap<&str, &str> = contacts
        .iter()
        .map(|contact| (contact.id.as_str(), contact.display_name.as_str()))
        .collect();
    read.import
        .chats
        .iter()
        .map(|chat| {
            let matches = chat_contact_matches(&chat.participants, &rows);
            let alike = || {
                archived
                    .iter()
                    .filter(|found| found.source.format == chat.format)
            };
            let into = alike()
                .filter(|found| found.source.key == chat.key)
                .max_by(|a, b| a.last_at.cmp(&b.last_at))
                .map(|found| found.id.clone());
            let mut targets: Vec<(String, String)> = alike()
                .map(|found| (found.id.clone(), found.title.clone()))
                .collect();
            targets.sort_by_key(|(id, title)| (title.to_lowercase(), id.clone()));
            ReviewChat {
                key: chat.key.clone(),
                title: chat.title.clone(),
                messages: chat.messages.len(),
                include: true,
                targets,
                into,
                people: chat
                    .participants
                    .iter()
                    .map(|person| {
                        let contact = matches
                            .iter()
                            .find(|found| found.participant_id == person.id)
                            .map(|found| Suggestion {
                                contact_id: found.contact_id.clone(),
                                name: names
                                    .get(found.contact_id.as_str())
                                    .copied()
                                    .unwrap_or_default()
                                    .to_string(),
                                exact: found.exact,
                            });
                        ReviewPerson {
                            id: person.id.clone(),
                            name: visible(&person.name),
                            address: person.addresses.first().cloned().unwrap_or_default(),
                            own: person.is_self,
                            link: contact.as_ref().is_some_and(|found| found.exact),
                            contact,
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Sets where one chat of the export goes. Two cannot join the same
/// conversation, so the choice is taken from any other that had it.
pub fn set_target(chats: &mut [ReviewChat], index: usize, id: &str) {
    if index >= chats.len() {
        return;
    }
    let into = (!id.is_empty()).then(|| id.to_string());
    for chat in chats.iter_mut() {
        if into.is_some() && chat.into == into {
            chat.into = None;
        }
    }
    chats[index].into = into;
}

/// The import the review settled on, or `None` with nothing ticked.
pub fn request(
    path: PathBuf,
    options: ReadOptions,
    time_zone: &str,
    chats: &[ReviewChat],
) -> Option<ImportRequest> {
    let chosen: Vec<ChatChoice> = chats
        .iter()
        .filter(|chat| chat.include)
        .map(|chat| ChatChoice {
            key: chat.key.clone(),
            title: None,
            into: chat.into.clone(),
            own: chat
                .people
                .iter()
                .find(|person| person.own)
                .map(|person| person.id.clone()),
            contacts: chat
                .people
                .iter()
                .filter(|person| person.link && !person.own)
                .filter_map(|person| {
                    Some((
                        person.id.clone(),
                        person.contact.as_ref()?.contact_id.clone(),
                    ))
                })
                .collect(),
        })
        .collect();
    let time_zone = time_zone.trim();
    (!chosen.is_empty()).then(|| ImportRequest {
        path,
        options,
        time_zone: (!time_zone.is_empty()).then(|| time_zone.to_string()),
        chats: chosen,
    })
}
