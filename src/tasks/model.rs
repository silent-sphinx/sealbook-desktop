//! What the Tasks view shows, worked out from the vault's tasks and lists with
//! no Slint in sight, so it can be tested on its own.

use std::collections::{HashMap, HashSet};

use std::sync::RwLock;

use jiff::tz::TimeZone;
use jiff::Zoned;
use sealbook_core::{
    default_task_list_id, flagged_with_descendants, name_key, order_tasks, task_agenda,
    task_complete, task_export, task_list_can_move, task_list_tone, CorePayloadKind,
    CoreRecurrence, CoreRecurrenceFrequency, CoreTask, CoreTaskAgendaItem, CoreTaskClock,
    CoreTaskDraft, CoreTaskImport, CoreTaskList, CoreTaskOrderItem, TrashRoot,
    DEFAULT_TASK_LIST_NAME as DEFAULT_LIST_NAME,
};

use crate::app::menu::{Section, Tone};
use crate::app::trash_list::{self, TrashRowData};
use crate::display::counted;

/// How many undated tasks Up next shows before asking.
const UNDATED_LIMIT: usize = 10;

/// How many past completions the read view lists.
const HISTORY_LIMIT: usize = 10;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const LONG_WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TaskView {
    /// Open tasks grouped by when they are due.
    #[default]
    UpNext,
    All,
    Completed,
    Trash,
    List(String),
}

impl TaskView {
    pub fn key(&self) -> String {
        match self {
            Self::UpNext => "upnext".into(),
            Self::All => "all".into(),
            Self::Completed => "completed".into(),
            Self::Trash => "trash".into(),
            Self::List(id) => id.clone(),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "upnext" => Self::UpNext,
            "all" => Self::All,
            "completed" => Self::Completed,
            "trash" => Self::Trash,
            id => Self::List(id.to_string()),
        }
    }
}

/// The parts of Up next that are folded away until asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Folds {
    pub later_open: bool,
    pub done_open: bool,
    pub all_undated: bool,
}

/// What the person has asked to see.
#[derive(Clone, Debug, Default)]
pub struct Showing {
    pub view: TaskView,
    pub query: String,
    pub tag: Option<String>,
    /// Parents whose subtasks are unfolded.
    pub expanded: HashSet<String>,
    pub folds: Folds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowKind {
    #[default]
    Task,
    /// A section label of the agenda.
    Header,
    /// A line of plain text under a section.
    Note,
    /// The link that shows the rest of a capped section.
    More,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowData {
    pub kind: RowKind,
    pub id: String,
    pub title: String,
    pub due: String,
    pub overdue: bool,
    pub done: bool,
    pub depth: i32,
    /// Empty where the row needs no list label.
    pub list_name: String,
    pub list_tone: String,
    /// Set in the agenda, which has no tree to show where a subtask belongs.
    pub parent_title: String,
    /// 0 none, 1 low, 2 medium, 3 high.
    pub priority: i32,
    pub repeats: bool,
    pub subtasks: String,
    pub tags: String,
    pub has_children: bool,
    /// For a parent, whether its subtasks show; for a section, whether it does.
    pub expanded: bool,
    pub foldable: bool,
    /// The section offers to add a task to itself.
    pub addable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListData {
    pub id: String,
    pub name: String,
    pub open_count: i32,
    pub depth: i32,
    pub hidden_from_all: bool,
    pub tone: String,
}

/// What a sidebar list's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAction {
    AddSub,
    Rename,
    Colour,
    Move,
    ToggleHidden,
    Archive,
    Unarchive,
    Delete,
}

impl crate::app::menu::MenuAction for ListAction {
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
            Self::Rename | Self::Colour | Self::Move | Self::ToggleHidden => Section::Change,
            Self::Archive | Self::Unarchive | Self::Delete => Section::Remove,
        }
    }
}

/// The default list can be neither renamed, moved, archived nor deleted, and an
/// archived one can only come back or go. Only a top-level list has a colour of
/// its own.
pub fn list_actions(
    id: &str,
    archived: bool,
    hidden: bool,
    top_level: bool,
) -> Vec<(ListAction, &'static str)> {
    use ListAction as Action;
    if archived {
        return vec![
            (Action::Unarchive, "Restore list"),
            (Action::Delete, "Delete list"),
        ];
    }
    let default = id == default_task_list_id();
    let mut actions = vec![(Action::AddSub, "Add sublist")];
    if !default {
        actions.push((Action::Rename, "Rename list"));
    }
    if top_level {
        actions.push((Action::Colour, "Change colour"));
    }
    if !default {
        actions.push((Action::Move, "Move list\u{2026}"));
    }
    actions.push((
        Action::ToggleHidden,
        if hidden {
            "Show in overview"
        } else {
            "Hide from overview"
        },
    ));
    if !default {
        actions.push((Action::Archive, "Archive list"));
        actions.push((Action::Delete, "Delete list"));
    }
    actions
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub title: String,
    pub rows: Vec<RowData>,
    pub lists: Vec<ListData>,
    pub archived_lists: Vec<ListData>,
    /// The number beside the title.
    pub shown_count: i32,
    pub list_archived: bool,
    pub open_count: i32,
    pub completed_count: i32,
    pub overdue_count: i32,
    pub empty_title: String,
    pub empty_detail: String,
    /// The tags on the tasks in view, with how many carry each.
    pub tags: Vec<(String, usize)>,
    /// The tag filtering the view, or "" for none.
    pub tag: String,
    pub trash: Vec<TrashRowData>,
}

/// The deleted tasks and lists among `roots`.
pub fn trash_rows(
    roots: &[TrashRoot],
    tasks: &[&CoreTask],
    lists: &[&CoreTaskList],
) -> Vec<TrashRowData> {
    trash_list::rows(roots, |root| match root.kind {
        CorePayloadKind::Task => tasks
            .iter()
            .find(|task| task.id == root.id)
            .map(|task| task.title.clone()),
        CorePayloadKind::TaskList => lists
            .iter()
            .find(|list| list.id == root.id)
            .map(|list| format!("{}  (list)", list.name)),
        _ => None,
    })
}

/// `YYYY-MM-DD` of a stored due value, which may carry a time.
fn due_day(due: &str) -> &str {
    due.get(..10).unwrap_or(due)
}

/// The due value in the local wall clock (`YYYY-MM-DD` or `YYYY-MM-DDTHH:MM`),
/// named as the web names it: Today, Tomorrow, Yesterday, a weekday within the
/// coming week, else the date (with the year when it is not this one), and the
/// time of a timed value.
pub fn due_label(due: &str, today: &str) -> String {
    let Some(local) = due_local(due) else {
        return due_day(due).into();
    };
    let day = due_day(&local);
    let (Ok(date), Ok(now)) = (
        day.parse::<jiff::civil::Date>(),
        today.parse::<jiff::civil::Date>(),
    ) else {
        return day.into();
    };
    let delta = (date - now).get_days();
    let label = match delta {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        -1 => "Yesterday".to_string(),
        2..=6 => WEEKDAYS[date.weekday().to_sunday_zero_offset() as usize].to_string(),
        _ if date.year() == now.year() => {
            format!("{} {}", date.day(), MONTHS[date.month() as usize - 1])
        }
        _ => format!(
            "{} {} {}",
            date.day(),
            MONTHS[date.month() as usize - 1],
            date.year()
        ),
    };
    match local.get(11..16) {
        Some(time) => format!("{label} {time}"),
        None => label,
    }
}

/// "Wed, October 22, 2026", or `None` when `day` is not a date.
fn long_day(day: &str) -> Option<String> {
    let date: jiff::civil::Date = day.parse().ok()?;
    Some(format!(
        "{}, {} {}, {}",
        WEEKDAYS[date.weekday().to_sunday_zero_offset() as usize],
        LONG_MONTHS[date.month() as usize - 1],
        date.day(),
        date.year()
    ))
}

/// A stored moment written out in full, with its local time if it has one.
fn long_moment(value: &str) -> String {
    let local = due_local(value).unwrap_or_else(|| value.to_string());
    let day = long_day(due_day(&local)).unwrap_or_else(|| local.clone());
    match local.get(11..16) {
        Some(time) => format!("{day} at {time}"),
        None => day,
    }
}

/// The zone due times are read and written in: the one set for the calendar,
/// so a time means the same in Tasks and Calendar. Until one is set, the system's.
static ZONE: RwLock<Option<TimeZone>> = RwLock::new(None);

/// Sets the zone by name. A name this machine does not know leaves the system's.
pub fn set_zone(name: &str) {
    if let Ok(mut slot) = ZONE.write() {
        *slot = TimeZone::get(name).ok();
    }
}

pub fn zone() -> TimeZone {
    ZONE.read()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_else(TimeZone::system)
}

/// The time now in the tasks' zone.
pub fn now() -> Zoned {
    Zoned::now().with_time_zone(zone())
}

/// A stored due value in the local wall clock, as the recurrence rules want it:
/// a day stays a day, and a timed value is converted from its offset.
pub fn due_local(due: &str) -> Option<String> {
    due_local_in(due, &zone())
}

fn due_local_in(due: &str, zone: &TimeZone) -> Option<String> {
    if !due.contains('T') {
        return Some(due.to_string());
    }
    match due.parse::<jiff::Timestamp>() {
        Ok(moment) => Some(
            moment
                .to_zoned(zone.clone())
                .strftime("%Y-%m-%dT%H:%M")
                .to_string(),
        ),
        // No offset means the value is already a local time.
        Err(_) => due.get(..16).map(str::to_string),
    }
}

/// A local `YYYY-MM-DDTHH:MM` as the web stores it, in UTC. A time the clocks
/// skip or repeat resolves as a browser's `Date` does.
pub(super) fn local_to_utc(local: &str, zone: &TimeZone) -> Option<String> {
    let wall: jiff::civil::DateTime = local.parse().ok()?;
    let moment = wall.to_zoned(zone.clone()).ok()?.timestamp();
    Some(moment.strftime("%Y-%m-%dT%H:%M:%S.000Z").to_string())
}

/// The due moment in epoch milliseconds, as core's task order wants it: local
/// midnight for an all-day task.
fn due_millis(due: &str, zone: &TimeZone) -> Option<f64> {
    let local = due_local_in(due, zone)?;
    let wall: jiff::civil::DateTime = if local.contains('T') {
        local.parse().ok()?
    } else {
        local.parse::<jiff::civil::Date>().ok()?.at(0, 0, 0, 0)
    };
    let moment = wall.to_zoned(zone.clone()).ok()?.timestamp();
    Some(moment.as_millisecond() as f64)
}

/// The writes that tick `task`, the task itself first. A repeating one moves to
/// its next date and reopens its done subtasks.
pub fn complete_writes(
    task: &CoreTask,
    all: &[CoreTask],
    now: &str,
    zone: &TimeZone,
) -> Vec<(String, CoreTaskDraft)> {
    let local = |value: &str| due_local_in(value, zone);
    let today = local(now).unwrap_or_else(|| now.to_string());
    let clock = CoreTaskClock {
        now: now.to_string(),
        today: due_day(&today).to_string(),
        due_local: task.due_date.as_deref().and_then(local),
        anchor_local: task.recurrence_anchor.as_deref().and_then(local),
    };
    let completion = task_complete(task, all, &clock);
    let mut draft = completion.task;
    // Core hands a timed occurrence back in local time for the host to convert.
    if let Some(next) = completion.local_due {
        draft.due_date = local_to_utc(&next, zone).or(Some(next));
    }
    let mut writes = vec![(task.id.clone(), draft)];
    writes.extend(
        completion
            .reopened
            .into_iter()
            .map(|write| (write.id, write.draft)),
    );
    writes
}

/// A due value that has passed: a day before today, or a time before now.
fn is_overdue(due: &str, now_local: &str) -> bool {
    if due.is_empty() {
        return false;
    }
    let Some(local) = due_local(due) else {
        return false;
    };
    match local.get(..16).filter(|_| local.contains('T')) {
        Some(minute) => minute < now_local.get(..16).unwrap_or(now_local),
        None => due_day(&local) < now_local.get(..10).unwrap_or(now_local),
    }
}

/// 0 none, 1 low, 2 medium, 3 high. A higher stored value reads as high.
pub(super) fn priority_index(priority: Option<u32>) -> i32 {
    priority.map_or(0, |value| value.min(3) as i32)
}

struct Stored {
    id: String,
    name: String,
    parent: Option<String>,
    hidden: bool,
}

/// The lists flagged by `flag`, and everything nested under one: archiving or
/// hiding a list covers its sublists.
pub fn flagged(lists: &[&CoreTaskList], flag: impl Fn(&CoreTaskList) -> bool) -> HashSet<String> {
    let items: Vec<_> = lists
        .iter()
        .map(|list| (list.id.clone(), list.parent_id.clone(), flag(list)))
        .collect();
    flagged_with_descendants(&items)
}

/// Lists that appear in the sidebar, children after their parent, the default
/// list first. It is added when nothing stored stands for it.
pub fn list_rows(
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    open: &HashMap<&str, i32>,
) -> Vec<ListData> {
    let default_id = default_task_list_id();
    let owned: Vec<CoreTaskList> = lists.iter().map(|list| (*list).clone()).collect();
    let away = flagged(lists, |list| list.archived);
    let left_out = flagged(lists, |list| list.hide_from_all);
    let mut visible: Vec<Stored> = lists
        .iter()
        .filter(|list| !away.contains(&list.id) && !hidden.contains(&list.id))
        .map(|list| Stored {
            id: list.id.clone(),
            name: list.name.clone(),
            parent: list.parent_id.clone(),
            hidden: left_out.contains(&list.id),
        })
        .collect();
    if !lists.iter().any(|list| list.id == default_id) {
        visible.push(Stored {
            id: default_id.clone(),
            name: DEFAULT_LIST_NAME.to_string(),
            parent: None,
            hidden: false,
        });
    }
    visible.sort_by(|a, b| {
        (a.id != default_id)
            .cmp(&(b.id != default_id))
            .then_with(|| name_key(&a.name).cmp(&name_key(&b.name)))
            .then_with(|| a.id.cmp(&b.id))
    });
    let present: HashSet<&str> = visible.iter().map(|list| list.id.as_str()).collect();
    let mut stack: Vec<(&Stored, i32)> = visible
        .iter()
        .rev()
        .filter(|list| {
            list.parent
                .as_deref()
                .is_none_or(|parent| !present.contains(parent))
        })
        .map(|list| (list, 0))
        .collect();
    let mut rows = Vec::with_capacity(visible.len());
    while let Some((list, depth)) = stack.pop() {
        rows.push(ListData {
            id: list.id.clone(),
            name: list.name.clone(),
            open_count: open.get(list.id.as_str()).copied().unwrap_or(0),
            depth,
            hidden_from_all: list.hidden,
            tone: task_list_tone(&owned, &list.id),
        });
        for child in visible
            .iter()
            .rev()
            .filter(|child| child.parent.as_deref() == Some(list.id.as_str()))
        {
            stack.push((child, depth + 1));
        }
    }
    rows
}

/// Archived lists the sidebar offers a way back to, by name. Only the topmost
/// are listed: each carries its sublists back when restored.
fn archived_rows(
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    open: &HashMap<&str, i32>,
) -> Vec<ListData> {
    let owned: Vec<CoreTaskList> = lists.iter().map(|list| (*list).clone()).collect();
    let away = flagged(lists, |list| list.archived);
    let mut rows: Vec<ListData> = lists
        .iter()
        .filter(|list| {
            list.archived
                && !hidden.contains(&list.id)
                && !list
                    .parent_id
                    .as_ref()
                    .is_some_and(|parent| away.contains(parent))
        })
        .map(|list| ListData {
            id: list.id.clone(),
            name: list.name.clone(),
            open_count: open.get(list.id.as_str()).copied().unwrap_or(0),
            depth: 0,
            hidden_from_all: list.hide_from_all,
            tone: task_list_tone(&owned, &list.id),
        })
        .collect();
    rows.sort_by(|a, b| {
        name_key(&a.name)
            .cmp(&name_key(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// The lists `id` may be moved under, in sidebar order. Its present parent is
/// left out, since choosing it would change nothing.
pub fn list_move_targets(lists: &[&CoreTaskList], rows: &[ListData], id: &str) -> Vec<ListData> {
    let owned: Vec<CoreTaskList> = lists.iter().map(|list| (*list).clone()).collect();
    let current = lists
        .iter()
        .find(|list| list.id == id)
        .and_then(|list| list.parent_id.as_deref());
    rows.iter()
        .filter(|row| {
            Some(row.id.as_str()) != current
                && row.id != id
                && task_list_can_move(&owned, id, Some(row.id.clone()))
        })
        .cloned()
        .collect()
}

/// `needle` is already lower case.
fn matches_query(task: &CoreTask, needle: &str) -> bool {
    let has = |text: &str| text.to_lowercase().contains(needle);
    has(&task.title) || task.tags.iter().any(|tag| has(tag)) || has(&task.notes)
}

fn has_tag(task: &CoreTask, tag: &str) -> bool {
    let wanted = tag.to_lowercase();
    task.tags.iter().any(|own| own.to_lowercase() == wanted)
}

/// Each tag on `tasks` with how many carry it, by name. Spellings that differ
/// only in case are one tag, under the first one seen.
pub fn tag_counts<'a>(tasks: impl IntoIterator<Item = &'a CoreTask>) -> Vec<(String, usize)> {
    let mut found: HashMap<String, (String, usize)> = HashMap::new();
    for task in tasks {
        for tag in &task.tags {
            found
                .entry(tag.to_lowercase())
                .or_insert_with(|| (tag.clone(), 0))
                .1 += 1;
        }
    }
    let mut tags: Vec<(String, usize)> = found.into_values().collect();
    tags.sort_by(|a, b| name_key(&a.0).cmp(&name_key(&b.0)).then(a.0.cmp(&b.0)));
    tags
}

/// The ids of `tasks` in list order.
fn ordered(tasks: &[&CoreTask]) -> Vec<String> {
    let zone = zone();
    order_tasks(
        &tasks
            .iter()
            .map(|task| CoreTaskOrderItem {
                id: task.id.clone(),
                title: task.title.clone(),
                done: task.done,
                due_at: task
                    .due_date
                    .as_deref()
                    .and_then(|due| due_millis(due, &zone)),
                priority: task.priority,
            })
            .collect::<Vec<_>>(),
    )
}

/// Everything a task row is drawn from besides the task itself.
struct RowContext<'a> {
    now_local: &'a str,
    list_by_id: HashMap<&'a str, &'a CoreTaskList>,
    lists: Vec<CoreTaskList>,
    /// Direct subtasks of each task, as (done, all).
    progress: HashMap<&'a str, (usize, usize)>,
    label_lists: bool,
}

impl RowContext<'_> {
    fn row(&self, task: &CoreTask, depth: i32) -> RowData {
        let due = task.due_date.as_deref().unwrap_or_default();
        let today = self.now_local.get(..10).unwrap_or(self.now_local);
        let (list_name, list_tone) = if self.label_lists {
            (
                list_name(&self.list_by_id, &task.task_list_id),
                task_list_tone(&self.lists, &task.task_list_id),
            )
        } else {
            Default::default()
        };
        RowData {
            id: task.id.clone(),
            title: task.title.clone(),
            due: if due.is_empty() {
                String::new()
            } else {
                due_label(due, today)
            },
            overdue: !task.done && is_overdue(due, self.now_local),
            done: task.done,
            depth,
            list_name,
            list_tone,
            priority: priority_index(task.priority),
            repeats: task.recurrence.is_some() || task.unreadable_recurrence.is_some(),
            subtasks: self
                .progress
                .get(task.id.as_str())
                .map(|(done, all)| format!("{done}/{all} subtasks"))
                .unwrap_or_default(),
            tags: task
                .tags
                .iter()
                .map(|tag| format!("#{tag}"))
                .collect::<Vec<_>>()
                .join("  "),
            ..Default::default()
        }
    }
}

/// A list that is gone shows the default list's name rather than nothing.
fn list_name(lists: &HashMap<&str, &CoreTaskList>, id: &str) -> String {
    lists
        .get(id)
        .map_or(DEFAULT_LIST_NAME, |list| list.name.as_str())
        .to_string()
}

fn header(section: &str, title: &str, count: usize) -> RowData {
    RowData {
        kind: RowKind::Header,
        id: format!("header:{section}"),
        title: format!("{title} ({count})"),
        overdue: section == "overdue",
        expanded: true,
        ..Default::default()
    }
}

/// The rows of Up next: `live` holds the tasks of the lists it covers.
fn agenda_rows(
    live: &[&CoreTask],
    all_by_id: &HashMap<&str, &CoreTask>,
    folds: Folds,
    context: &RowContext<'_>,
) -> Vec<RowData> {
    let items: Vec<CoreTaskAgendaItem> = live
        .iter()
        .map(|task| CoreTaskAgendaItem {
            id: task.id.clone(),
            title: task.title.clone(),
            done: task.done,
            due_local: task.due_date.as_deref().and_then(due_local),
            completed_local: task.completed_at.as_deref().and_then(due_local),
            priority: task.priority,
        })
        .collect();
    let agenda = task_agenda(&items, context.now_local);
    let sections = [
        ("overdue", "Overdue", agenda.overdue),
        ("today", "Today", agenda.today),
        ("tomorrow", "Tomorrow", agenda.tomorrow),
        ("week", "This week", agenda.week),
        ("later", "Later", agenda.later),
        ("undated", "No date", agenda.undated),
        ("done", "Done today", agenda.done_today),
    ];
    let mut rows = Vec::new();
    for (key, title, ids) in sections {
        if ids.is_empty() && key != "today" {
            continue;
        }
        let mut heading = header(key, title, ids.len());
        heading.foldable = matches!(key, "later" | "done");
        heading.addable = matches!(key, "today" | "tomorrow");
        heading.expanded = match key {
            "later" => folds.later_open,
            "done" => folds.done_open,
            _ => true,
        };
        let open = heading.expanded;
        rows.push(heading);
        if !open {
            continue;
        }
        if ids.is_empty() {
            rows.push(RowData {
                kind: RowKind::Note,
                id: format!("note:{key}"),
                title: "Nothing due today.".into(),
                ..Default::default()
            });
        }
        let limit = if key == "undated" && !folds.all_undated {
            UNDATED_LIMIT
        } else {
            ids.len()
        };
        rows.extend(
            ids.iter()
                .take(limit)
                .filter_map(|id| all_by_id.get(id.as_str()))
                .map(|task| {
                    let mut row = context.row(task, 0);
                    row.parent_title = task
                        .parent_id
                        .as_deref()
                        .and_then(|parent| all_by_id.get(parent))
                        .map(|parent| parent.title.clone())
                        .unwrap_or_default();
                    row
                }),
        );
        if ids.len() > limit {
            rows.push(RowData {
                kind: RowKind::More,
                id: format!("more:{key}"),
                title: format!("Show all {}", ids.len()),
                ..Default::default()
            });
        }
    }
    rows
}

/// The shown tasks as a tree, folded parents keeping their subtasks away. A task
/// whose parent is not shown sits at the top.
fn tree_rows(
    shown: &[&CoreTask],
    expanded: &HashSet<String>,
    context: &RowContext<'_>,
) -> Vec<RowData> {
    let order = ordered(shown);
    let by_id: HashMap<&str, &CoreTask> =
        shown.iter().map(|task| (task.id.as_str(), *task)).collect();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut roots: Vec<&str> = Vec::new();
    for id in &order {
        let task = by_id[id.as_str()];
        match task
            .parent_id
            .as_deref()
            .filter(|parent| by_id.contains_key(parent))
        {
            Some(parent) => children.entry(parent).or_default().push(id),
            None => roots.push(id),
        }
    }
    let mut rows = Vec::new();
    let mut stack: Vec<(&str, i32)> = roots.iter().rev().map(|id| (*id, 0)).collect();
    while let Some((id, depth)) = stack.pop() {
        let mut row = context.row(by_id[id], depth);
        let below = children.get(id);
        row.has_children = below.is_some();
        row.expanded = row.has_children && expanded.contains(id);
        let open = row.expanded;
        rows.push(row);
        if open {
            for child in below.into_iter().flatten().rev() {
                stack.push((child, depth + 1));
            }
        }
    }
    rows
}

pub fn build(
    tasks: &[&CoreTask],
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    showing: &Showing,
    now_local: &str,
) -> Snapshot {
    let view = &showing.view;
    let default_id = default_task_list_id();
    let live: Vec<&CoreTask> = tasks
        .iter()
        .copied()
        .filter(|task| !hidden.contains(&task.id))
        .collect();
    let list_by_id: HashMap<&str, &CoreTaskList> =
        lists.iter().map(|list| (list.id.as_str(), *list)).collect();
    let away = flagged(lists, |list| list.archived);
    let left_out = flagged(lists, |list| list.hide_from_all);
    let archived = |task: &CoreTask| away.contains(&task.task_list_id);
    // The smart views leave out lists that are archived or hidden from them.
    let in_all = |task: &CoreTask| !archived(task) && !left_out.contains(&task.task_list_id);
    let covered: Vec<&CoreTask> = live.iter().copied().filter(|task| in_all(task)).collect();

    let mut open_counts: HashMap<&str, i32> = HashMap::new();
    for task in live.iter().filter(|task| !task.done) {
        *open_counts.entry(task.task_list_id.as_str()).or_default() += 1;
    }
    let open_count = covered.iter().filter(|task| !task.done).count() as i32;
    let completed_count = covered.iter().filter(|task| task.done).count() as i32;
    let overdue_count = covered
        .iter()
        .filter(|task| {
            !task.done && is_overdue(task.due_date.as_deref().unwrap_or_default(), now_local)
        })
        .count() as i32;

    let needle = showing.query.trim().to_lowercase();
    let searching = !needle.is_empty();
    // A search reaches lists hidden from the smart views, but never an archived one.
    let in_scope = |task: &CoreTask, searching: bool| {
        let reachable = if searching {
            !archived(task)
        } else {
            in_all(task)
        };
        match view {
            TaskView::UpNext => !task.done && reachable,
            TaskView::All => reachable,
            TaskView::Completed => task.done && reachable,
            TaskView::Trash => false,
            TaskView::List(id) => task.task_list_id == *id && !(searching && archived(task)),
        }
    };
    let tags = tag_counts(live.iter().copied().filter(|task| in_scope(task, false)));
    // A filter no task in view carries is treated as off.
    let tag = showing.tag.as_deref().and_then(|wanted| {
        let wanted = wanted.to_lowercase();
        tags.iter()
            .find(|(tag, _)| tag.to_lowercase() == wanted)
            .map(|(tag, _)| tag.clone())
    });
    let shown: Vec<&CoreTask> = live
        .iter()
        .copied()
        .filter(|task| in_scope(task, searching))
        .filter(|task| !searching || matches_query(task, &needle))
        .filter(|task| tag.as_deref().is_none_or(|tag| has_tag(task, tag)))
        .collect();
    let filtered = searching || tag.is_some();

    let mut progress: HashMap<&str, (usize, usize)> = HashMap::new();
    for task in &live {
        if let Some(parent) = task.parent_id.as_deref() {
            let counts = progress.entry(parent).or_default();
            counts.0 += usize::from(task.done);
            counts.1 += 1;
        }
    }
    let sidebar = list_rows(lists, hidden, &open_counts);
    let context = RowContext {
        now_local,
        lists: lists.iter().map(|list| (*list).clone()).collect(),
        progress,
        label_lists: !matches!(view, TaskView::List(_)) && sidebar.len() > 1,
        list_by_id: list_by_id.clone(),
    };
    // Filtered results are a plain tree, not grouped by day.
    let agenda = *view == TaskView::UpNext && !filtered;
    let rows = if agenda {
        if open_count == 0 {
            Vec::new()
        } else {
            let by_id = live.iter().map(|task| (task.id.as_str(), *task)).collect();
            agenda_rows(&covered, &by_id, showing.folds, &context)
        }
    } else {
        tree_rows(&shown, &showing.expanded, &context)
    };

    let title = match view {
        TaskView::UpNext => "Up next".to_string(),
        TaskView::All => "All tasks".to_string(),
        TaskView::Completed => "Completed".to_string(),
        TaskView::Trash => "Trash".to_string(),
        TaskView::List(id) => list_name(&list_by_id, id),
    };
    let private = "Tasks are encrypted on this device before they leave it.";
    let (empty_title, empty_detail) = if searching {
        ("No tasks match that search.".to_string(), String::new())
    } else if tag.is_some() {
        ("No tasks have that tag.".to_string(), String::new())
    } else {
        match view {
            TaskView::UpNext => {
                let finished = {
                    let today = now_local.get(..10).unwrap_or(now_local);
                    covered
                        .iter()
                        .filter(|task| {
                            task.done
                                && task
                                    .completed_at
                                    .as_deref()
                                    .and_then(due_local)
                                    .is_some_and(|at| due_day(&at) == today)
                        })
                        .count()
                };
                match finished {
                    0 => ("No open tasks".to_string(), private.to_string()),
                    count => (
                        "All clear".to_string(),
                        format!(
                            "{} done today. Nothing else is open.",
                            counted(count, "task")
                        ),
                    ),
                }
            }
            TaskView::List(_) => ("No tasks in this list yet".to_string(), private.to_string()),
            TaskView::All | TaskView::Completed => (
                "No tasks here".to_string(),
                "Tasks you add to a list appear here.".to_string(),
            ),
            TaskView::Trash => ("The trash is empty".to_string(), String::new()),
        }
    };
    Snapshot {
        list_archived: matches!(view, TaskView::List(id) if away.contains(id)),
        shown_count: if agenda {
            open_count
        } else {
            shown.len() as i32
        },
        archived_lists: archived_rows(lists, hidden, &open_counts),
        lists: sidebar,
        title: if matches!(view, TaskView::List(id) if *id == default_id)
            && !list_by_id.contains_key(default_id.as_str())
        {
            DEFAULT_LIST_NAME.to_string()
        } else {
            title
        },
        trash: Vec::new(),
        tag: tag.unwrap_or_default(),
        tags,
        rows,
        open_count,
        completed_count,
        overdue_count,
        empty_title,
        empty_detail,
    }
}

/// The writes an import makes: each task under a fresh id, in `list`, with its
/// parent pointed at the fresh id of the task the file named. `import` already
/// has every parent before its subtasks.
pub fn import_drafts(
    import: CoreTaskImport,
    list: &str,
    mut fresh_id: impl FnMut() -> String,
) -> Vec<(String, CoreTaskDraft)> {
    let mut new_ids: HashMap<String, String> = HashMap::new();
    let mut writes = Vec::with_capacity(import.tasks.len());
    for entry in import.tasks {
        let id = fresh_id();
        if let Some(source) = entry.source_id {
            new_ids.insert(source, id.clone());
        }
        let parent_id = entry
            .draft
            .parent_id
            .as_ref()
            .and_then(|parent| new_ids.get(parent).cloned());
        writes.push((
            id,
            CoreTaskDraft {
                task_list_id: list.to_string(),
                parent_id,
                ..entry.draft
            },
        ));
    }
    writes
}

/// The export file for one list or, with `None`, every task, and how many
/// tasks it holds. `tasks` leaves out the trashed ones.
pub fn export(
    tasks: &[&CoreTask],
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    list: Option<&str>,
    now: &str,
) -> (String, usize) {
    let wanted = |id: &str| list.is_none_or(|list| list == id);
    let tasks: Vec<CoreTask> = tasks
        .iter()
        .filter(|task| wanted(&task.task_list_id))
        .map(|task| (*task).clone())
        .collect();
    let lists: Vec<CoreTaskList> = lists
        .iter()
        .filter(|entry| !hidden.contains(&entry.id) && wanted(&entry.id))
        .map(|entry| (*entry).clone())
        .collect();
    (task_export(&tasks, &lists, now), tasks.len())
}

/// A rule in words, as the web says it: "Every 2 weeks on Monday, Thursday".
pub fn repeat_sentence(rule: &CoreRecurrence) -> String {
    let unit = match rule.frequency {
        CoreRecurrenceFrequency::Daily => "day",
        CoreRecurrenceFrequency::Weekly => "week",
        CoreRecurrenceFrequency::Monthly => "month",
        CoreRecurrenceFrequency::Yearly => "year",
    };
    let mut parts = vec![match rule.interval.filter(|interval| *interval > 1) {
        Some(interval) => format!("Every {interval} {unit}s"),
        None => format!("Every {unit}"),
    }];
    let days: Vec<&str> = rule
        .weekdays
        .iter()
        .filter_map(|day| LONG_WEEKDAYS.get(*day as usize).copied())
        .collect();
    if !days.is_empty() {
        parts.push(format!("on {}", days.join(", ")));
    }
    if let Some(until) = &rule.until {
        parts.push(format!(
            "until {}",
            long_day(until).unwrap_or_else(|| until.clone())
        ));
    }
    if let Some(count) = rule.count {
        parts.push(format!("{count} times"));
    }
    parts.join(" ")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubtaskData {
    pub id: String,
    pub title: String,
    pub due: String,
    pub overdue: bool,
    pub done: bool,
}

/// What the read view shows for the selected task.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailData {
    pub id: String,
    pub title: String,
    pub done: bool,
    pub list_name: String,
    pub list_tone: String,
    pub due_label: String,
    pub overdue: bool,
    pub parent_id: String,
    pub parent_title: String,
    pub due_long: String,
    pub priority: i32,
    pub repeats: String,
    pub tags: Vec<String>,
    pub completed: String,
    pub notes: String,
    pub subtasks: Vec<SubtaskData>,
    pub subtasks_done: i32,
    pub history: Vec<String>,
    pub added: String,
    pub changed: String,
}

/// `tasks` leaves out the trashed ones, so neither parent nor subtasks show them.
pub fn detail(
    task: &CoreTask,
    tasks: &[&CoreTask],
    lists: &[&CoreTaskList],
    now_local: &str,
) -> DetailData {
    let today = now_local.get(..10).unwrap_or(now_local);
    let owned: Vec<CoreTaskList> = lists.iter().map(|list| (*list).clone()).collect();
    let by_list: HashMap<&str, &CoreTaskList> =
        lists.iter().map(|list| (list.id.as_str(), *list)).collect();
    let due = task.due_date.as_deref().unwrap_or_default();
    let children: Vec<&CoreTask> = tasks
        .iter()
        .copied()
        .filter(|entry| entry.parent_id.as_deref() == Some(task.id.as_str()))
        .collect();
    let by_id: HashMap<&str, &CoreTask> = children
        .iter()
        .map(|child| (child.id.as_str(), *child))
        .collect();
    let subtasks: Vec<SubtaskData> = ordered(&children)
        .iter()
        .filter_map(|id| by_id.get(id.as_str()))
        .map(|child| {
            let due = child.due_date.as_deref().unwrap_or_default();
            SubtaskData {
                id: child.id.clone(),
                title: child.title.clone(),
                due: if due.is_empty() {
                    String::new()
                } else {
                    due_label(due, today)
                },
                overdue: !child.done && is_overdue(due, now_local),
                done: child.done,
            }
        })
        .collect();
    let parent = task
        .parent_id
        .as_deref()
        .and_then(|parent| tasks.iter().find(|entry| entry.id == parent));
    let stamp = |value: &Option<String>| value.as_deref().map(long_moment).unwrap_or_default();
    DetailData {
        id: task.id.clone(),
        title: task.title.clone(),
        done: task.done,
        list_name: list_name(&by_list, &task.task_list_id),
        list_tone: task_list_tone(&owned, &task.task_list_id),
        due_label: if due.is_empty() {
            String::new()
        } else {
            due_label(due, today)
        },
        overdue: !task.done && is_overdue(due, now_local),
        parent_id: parent.map(|parent| parent.id.clone()).unwrap_or_default(),
        parent_title: parent
            .map(|parent| parent.title.clone())
            .unwrap_or_default(),
        due_long: if due.is_empty() {
            "No due date".into()
        } else {
            long_moment(due)
        },
        priority: priority_index(task.priority),
        repeats: match (&task.recurrence, &task.unreadable_recurrence) {
            (Some(rule), _) => repeat_sentence(rule),
            (None, Some(_)) => "Set by a newer version of Sealbook".into(),
            (None, None) => String::new(),
        },
        tags: task.tags.clone(),
        completed: stamp(&task.completed_at),
        notes: task.notes.clone(),
        subtasks_done: subtasks.iter().filter(|child| child.done).count() as i32,
        subtasks,
        history: task
            .completions
            .iter()
            .take(HISTORY_LIMIT)
            .map(|at| long_moment(at))
            .collect(),
        added: stamp(&task.created_at),
        changed: stamp(&task.updated_at),
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;

#[cfg(test)]
mod zone_tests {
    use super::*;

    #[test]
    fn a_name_this_machine_does_not_know_leaves_the_system_zone() {
        set_zone("Not/A_Zone");
        assert_eq!(zone().iana_name(), TimeZone::system().iana_name());
    }
}
