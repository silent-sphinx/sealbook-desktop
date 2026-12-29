//! What the Messages screen shows, worked out from the vault's conversations
//! and the messages of the parts that have been read.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use crate::app::tree::{flagged, inherited_colours, pairs, Forest};
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use sealbook_core::{
    chat_collection_parse, chat_contact_matches, chat_people_matches, chat_seq_source,
    default_chat_collection_id, may_reparent, resolved_parents, subtree_ids, CoreChatCollection,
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

/// The app a conversation is from, falling back to what kind of export it was.
pub fn app_of(chat: &CoreChatConversation) -> String {
    chat.platform_key()
        .map(platform_name)
        .unwrap_or_else(|| source_name(&chat.source.format).to_string())
}

/// The app of each source of a merged thread, in the sources' order.
pub fn apps(sources: &[CoreChatConversation]) -> Vec<String> {
    sources.iter().map(app_of).collect()
}

/// The apps a thread spans, each once, or empty when it is not known.
pub fn platform_label(chat: &CoreChatConversation, sources: &[CoreChatConversation]) -> String {
    let mut names: Vec<String> = Vec::new();
    for each in sources.iter().chain(sources.is_empty().then_some(chat)) {
        if let Some(name) = each.platform_key().map(platform_name) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.join(", ")
}

/// The sources of each merged thread, by the thread's id.
pub type Merged<'a> = HashMap<&'a str, &'a [CoreChatConversation]>;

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
        Ok(instant) => Some(instant.to_zoned_datetime(zone.clone()).datetime()),
        Err(_) => at.parse().ok(),
    }
}

/// Whether the person has to say which zone an export's times are in.
/// Instagram's JSON gives instants, and its HTML does not.
pub fn needs_zone(read: &ExportRead) -> bool {
    read.csv.is_some()
        || read
            .import
            .chats
            .iter()
            .any(|chat| match chat.format.as_str() {
                "whatsapp" | "csv" => true,
                "instagram" => chat
                    .messages
                    .iter()
                    .any(|message| message.at.parse::<Timestamp>().is_err()),
                _ => false,
            })
}

/// What a CSV file's review should say about rows and chats it could not make
/// the most of.
pub fn csv_notes(read: &ExportRead) -> Vec<String> {
    const NAMED: usize = 3;
    let Some(csv) = &read.csv else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    let unnamed = read
        .import
        .chats
        .iter()
        .flat_map(|chat| &chat.messages)
        .filter(|message| message.kind == CoreChatMessageKind::Media && message.media.is_empty())
        .count();
    if unnamed > 0 {
        notes.push(format!(
            "{unnamed} message(s) are marked as having media but name no file."
        ));
    }
    if !csv.left_out.is_empty() {
        let named: Vec<String> = csv
            .left_out
            .iter()
            .take(NAMED)
            .map(|name| visible(name))
            .collect();
        let more = match csv.left_out.len().saturating_sub(NAMED) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        notes.push(format!(
            "Left out, as they are empty, unreadable or have different columns: {}{more}.",
            named.join(", ")
        ));
    }
    notes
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
    /// The thread's picture, empty for its title's initials.
    pub faces: Vec<Face>,
}

/// Someone as a picture: their initials and colour come from the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    pub name: String,
    /// The linked contact's photo, as stored.
    pub photo: Option<String>,
}

/// Photos by contact id, of the contacts that are shown.
pub type Photos<'a> = HashMap<&'a str, &'a str>;

pub fn face_of(person: &CoreChatParticipant, photos: &Photos<'_>) -> Face {
    Face {
        name: visible(person.shown_name()),
        photo: person
            .contact_id
            .as_deref()
            .and_then(|id| photos.get(id))
            .map(|uri| uri.to_string()),
    }
}

/// The picture for a thread: the other person's photo, or two faces for a
/// group led by those with photos. Empty when nobody has a photo, which leaves
/// the title's initials.
pub fn thread_faces(chat: &CoreChatConversation, photos: &Photos<'_>) -> Vec<Face> {
    let people = &chat.participants;
    let mut others: Vec<&CoreChatParticipant> =
        people.iter().filter(|person| !person.is_self).collect();
    // Nobody marked as the owner: of two people, the one linked to a contact is
    // taken to be the other.
    if others.len() == 2 && others.len() == people.len() {
        let linked: Vec<_> = others
            .iter()
            .copied()
            .filter(|person| person.contact_id.is_some())
            .collect();
        if linked.len() == 1 {
            others = linked;
        }
    }
    let faces: Vec<Face> = others
        .iter()
        .map(|person| face_of(person, photos))
        .collect();
    if !faces.iter().any(|face| face.photo.is_some()) {
        return Vec::new();
    }
    let (mut shown, rest): (Vec<Face>, Vec<Face>) =
        faces.into_iter().partition(|face| face.photo.is_some());
    shown.extend(rest);
    shown.truncate(2);
    shown
}

fn matches(chat: &CoreChatConversation, needle: &str) -> bool {
    chat.title.to_lowercase().contains(needle)
        || chat.participants.iter().any(|person| {
            person.name.to_lowercase().contains(needle)
                || person.shown_name().to_lowercase().contains(needle)
                || person.addresses.iter().any(|a| a.contains(needle))
        })
}

/// The conversations to list, filtered by title and the people in them, each in
/// its collection's colour from `tones`. A merged thread is also found by what
/// went into it.
pub fn list(
    chats: &[&CoreChatConversation],
    tones: &HashMap<String, String>,
    merged: &Merged<'_>,
    photos: &Photos<'_>,
    query: &str,
    sort: &str,
    today: Date,
) -> Vec<ListRow> {
    let needle = query.trim().to_lowercase();
    let sources =
        |chat: &CoreChatConversation| merged.get(chat.id.as_str()).copied().unwrap_or_default();
    let mut shown: Vec<&&CoreChatConversation> = chats
        .iter()
        .filter(|chat| {
            needle.is_empty()
                || matches(chat, &needle)
                || sources(chat).iter().any(|each| matches(each, &needle))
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
            platform: platform_label(chat, sources(chat)),
            faces: thread_faces(chat, photos),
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

/// `root` and every collection under it.
pub fn within(collections: &[&CoreChatCollection], root: &str) -> HashSet<String> {
    let mut found: HashSet<String> = subtree_ids(&pairs(collections), root).into_iter().collect();
    found.insert(root.to_string());
    found
}

/// The colour each collection shows: its top-level collection's own. One under a
/// missing parent counts as top level, and an uncoloured one is absent.
pub fn tones(collections: &[&CoreChatCollection]) -> HashMap<String, String> {
    inherited_colours(collections)
}

/// The archived collections and every collection under them.
pub fn put_away(collections: &[&CoreChatCollection]) -> HashSet<String> {
    flagged(collections, |each| each.archived)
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
    let mut pairs = pairs(collections);
    if !pairs.iter().any(|(each, _)| *each == default) {
        pairs.push((default, None));
    }
    may_reparent(&pairs, id, parent)
}

pub fn is_top_level(collections: &[&CoreChatCollection], id: &str) -> bool {
    matches!(resolved_parents(&pairs(collections)).get(id), Some(None))
        || (id == default_chat_collection_id() && !collections.iter().any(|each| each.id == id))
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

/// How many conversations are filed directly in each collection.
fn filed<'a>(chats: &[&'a CoreChatConversation]) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for chat in chats {
        *counts.entry(chat.collection_id.as_str()).or_default() += 1;
    }
    counts
}

fn filed_in_any(counts: &HashMap<&str, usize>, collections: &HashSet<String>) -> usize {
    collections
        .iter()
        .filter_map(|id| counts.get(id.as_str()))
        .sum()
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
    let parents = resolved_parents(&pairs(collections));
    let shades = tones(collections);
    let away = put_away(collections);
    let mut shown: Vec<&CoreChatCollection> = collections
        .iter()
        .copied()
        .filter(|each| !away.contains(&each.id))
        .collect();
    shown.sort_by_cached_key(|each| {
        (
            each.id != default,
            each.name.to_lowercase(),
            each.id.clone(),
        )
    });
    let by_id: HashMap<&str, &CoreChatCollection> =
        shown.iter().map(|each| (each.id.as_str(), *each)).collect();
    let forest = Forest::new(shown.iter().map(|each| {
        let parent = parents.get(&each.id).and_then(Option::as_deref);
        (each.id.as_str(), parent)
    }));
    let counts = filed(chats);
    let mut rows = Vec::new();
    forest.walk(|id, depth| {
        let each = by_id[id];
        let open = !collapsed.contains(id);
        let inside = view_scope(collections, &away, id).unwrap_or_default();
        rows.push(CollectionRow {
            id: each.id.clone(),
            name: visible(&each.name),
            depth,
            count: filed_in_any(&counts, &inside),
            color: shades.get(id).cloned(),
            has_children: forest.has_children(id),
            expanded: open,
        });
        open
    });
    rows
}

/// The topmost archived collections, by name, each counting everything under it.
pub fn archived_rows(
    collections: &[&CoreChatCollection],
    chats: &[&CoreChatConversation],
) -> Vec<CollectionRow> {
    let parents = resolved_parents(&pairs(collections));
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
    tops.sort_by_cached_key(|each| (each.name.to_lowercase(), each.id.clone()));
    let counts = filed(chats);
    tops.into_iter()
        .map(|each| {
            let inside = within(collections, &each.id);
            CollectionRow {
                id: each.id.clone(),
                name: visible(&each.name),
                depth: 0,
                count: filed_in_any(&counts, &inside),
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
    /// The sender's picture, on the first of their messages in a row.
    pub face: Option<Face>,
    pub text: String,
    pub time: String,
    pub files: Vec<FileRef>,
    pub link: String,
    pub highlighted: bool,
    /// What it replies to, put in by [`add_quotes`].
    pub quote: Option<Quote>,
}

/// The message another one replies to, as shown above the reply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Quote {
    /// Empty when it is not known who wrote it.
    pub name: String,
    pub text: String,
    /// Whether there is a message to go to.
    pub reachable: bool,
}

const QUOTE_CHARS: usize = 160;

/// For each message a later import replaced, the `seq` of what replaced it.
pub type Versions = HashMap<u64, u64>;

pub fn versions(messages: &[CoreChatMessage]) -> Versions {
    messages
        .iter()
        .filter_map(|message| Some((message.replaces?, message.seq)))
        .collect()
}

/// The message showing for `seq`. A version only ever replaces an earlier one,
/// which also ends any loop a damaged transcript could make.
pub fn latest_version(versions: &Versions, mut seq: u64) -> u64 {
    while let Some(&newer) = versions.get(&seq).filter(|&&newer| newer > seq) {
        seq = newer;
    }
    seq
}

/// Gives each of `rows`, which show `window` of `messages`, what it replies to.
/// `more` is whether there is history that has not been read.
pub fn add_quotes(
    rows: &mut [ThreadRow],
    messages: &[CoreChatMessage],
    window: Range<usize>,
    chat: &CoreChatConversation,
    files: &HashMap<String, FileRef>,
    versions: &Versions,
    more: bool,
) {
    let original =
        |message: &CoreChatMessage| message.reply_to.map(|seq| latest_version(versions, seq));
    let wanted: HashSet<u64> = messages[window.clone()]
        .iter()
        .filter_map(original)
        .collect();
    if wanted.is_empty() {
        return;
    }
    let found: HashMap<u64, &CoreChatMessage> = messages
        .iter()
        .filter(|message| wanted.contains(&message.seq))
        .map(|message| (message.seq, message))
        .collect();
    for (row, message) in rows.iter_mut().zip(&messages[window]) {
        row.quote = original(message).map(|seq| match found.get(&seq) {
            Some(original) => quote(original, chat, files),
            None if more => Quote {
                text: "Earlier message".into(),
                reachable: true,
                ..Quote::default()
            },
            None => Quote {
                text: "The original message is not here".into(),
                ..Quote::default()
            },
        });
    }
}

fn quote(
    message: &CoreChatMessage,
    chat: &CoreChatConversation,
    files: &HashMap<String, FileRef>,
) -> Quote {
    let files = files_of(message, files);
    let mut text = words(message, &files);
    if text.is_empty() {
        text = files
            .first()
            .map(|file| file.name.clone())
            .unwrap_or_default();
    }
    Quote {
        name: match writer(message, chat) {
            Some(person) if person.is_self => "You".into(),
            Some(person) => visible(person.shown_name()),
            None => String::new(),
        },
        text: text.replace('\n', " ").chars().take(QUOTE_CHARS).collect(),
        reachable: true,
    }
}

fn writer<'a>(
    message: &CoreChatMessage,
    chat: &'a CoreChatConversation,
) -> Option<&'a CoreChatParticipant> {
    let from = message.from.as_deref()?;
    chat.participants.iter().find(|person| person.id == from)
}

fn files_of(message: &CoreChatMessage, files: &HashMap<String, FileRef>) -> Vec<FileRef> {
    message
        .media
        .iter()
        .filter_map(|id| files.get(id).cloned())
        .collect()
}

/// A message's text, or what stands in for it. `files` are the ones it shows.
fn words(message: &CoreChatMessage, files: &[FileRef]) -> String {
    match message.kind {
        CoreChatMessageKind::Deleted if message.text.is_empty() => {
            "This message was deleted".to_string()
        }
        CoreChatMessageKind::Media if message.text.is_empty() && files.is_empty() => {
            "File not in the export".to_string()
        }
        CoreChatMessageKind::Call if message.text.is_empty() => "Call".to_string(),
        _ => visible(&message.text),
    }
}

/// Several messages as text to paste elsewhere, each with when it was sent, who
/// by and its files' names.
pub fn copied(
    messages: &[&CoreChatMessage],
    chat: &CoreChatConversation,
    files: &HashMap<String, FileRef>,
) -> String {
    let zone = zone_of(chat);
    let lines: Vec<String> = messages
        .iter()
        .map(|message| {
            let when = local_time(&message.at, &zone)
                .map(|at| at.strftime("[%-d %b %Y, %H:%M] ").to_string())
                .unwrap_or_default();
            let who = writer(message, chat)
                .map(|person| format!("{}: ", visible(person.shown_name())))
                .unwrap_or_default();
            let files = files_of(message, files);
            let text = words(message, &files);
            let names = files.iter().map(|file| format!("<{}>", file.name));
            let said: Vec<String> = (!text.is_empty())
                .then_some(text)
                .into_iter()
                .chain(names)
                .collect();
            format!("{when}{who}{}", said.join("\n"))
        })
        .collect();
    lines.join("\n")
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

/// The messages of `window`, which is within `messages`. `apps` names each
/// source of a merged thread, and is empty otherwise.
pub fn thread(
    messages: &[CoreChatMessage],
    window: Range<usize>,
    chat: &CoreChatConversation,
    apps: &[String],
    files: &HashMap<String, FileRef>,
    photos: &Photos<'_>,
    highlight: Option<u64>,
) -> Vec<ThreadRow> {
    let zone = zone_of(chat);
    let people: HashMap<&str, &CoreChatParticipant> = chat
        .participants
        .iter()
        .map(|person| (person.id.as_str(), person))
        .collect();
    let grouped = chat.participants.len() > 2;
    // Saying which app a message came through only helps when they differ.
    let several = apps.iter().any(|app| *app != apps[0]);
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
            let shown = files_of(message, files);
            let text = words(message, &shown);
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
                face: person
                    .filter(|_| changed && !own && !system)
                    .map(|person| face_of(person, photos)),
                hue_of: name,
                link: first_link(&message.text)
                    .map(str::to_string)
                    .unwrap_or_default(),
                text,
                time: {
                    let clock = at
                        .map(|at| at.strftime("%H:%M").to_string())
                        .unwrap_or_default();
                    let clock = if message.edited {
                        format!("edited {clock}")
                    } else {
                        clock
                    };
                    match apps.get(chat_seq_source(message.seq)).filter(|_| several) {
                        Some(app) => format!("{clock} \u{b7} {app}"),
                        None => clock,
                    }
                },
                files: shown,
                highlighted: highlight == Some(message.seq),
                quote: None,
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

/// `kept`, what is left of a window after a deletion, topped up when it is too
/// little to scroll. It is not otherwise, as rows added above would move the view.
pub fn window_left(len: usize, kept: Range<usize>) -> Range<usize> {
    if kept.len() < WINDOW / 2 {
        window_ending(len, kept.end)
    } else {
        kept
    }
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

/// Someone in a thread being merged in, and who they are taken to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergePerson {
    pub thread: String,
    /// Their participant id in that thread.
    pub id: String,
    pub name: String,
    /// The title of the thread they are in.
    pub from: String,
    /// One of the kept thread's participant ids, or `None` for someone else.
    pub same_as: Option<String>,
}

/// The people of every one of `threads` but `kept`, each paired with who they
/// look to be there.
pub fn merge_people(
    kept: &CoreChatConversation,
    threads: &[&CoreChatConversation],
) -> Vec<MergePerson> {
    threads
        .iter()
        .filter(|thread| thread.id != kept.id)
        .flat_map(|thread| {
            let found = chat_people_matches(&kept.participants, &thread.participants);
            thread
                .participants
                .iter()
                .zip(found)
                .map(|(person, same_as)| MergePerson {
                    thread: thread.id.clone(),
                    id: person.id.clone(),
                    name: visible(person.shown_name()),
                    from: visible(&thread.title),
                    same_as,
                })
        })
        .collect()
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
