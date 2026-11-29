//! What the Tasks view shows, worked out from the vault's tasks and lists with
//! no Slint in sight, so it can be tested on its own.

use std::collections::{HashMap, HashSet};

use sealbook_core::{
    default_task_list_id, normalize_due_date, normalize_tags, order_tasks, resolve_task_list_id,
    task_agenda, task_can_move, CorePayloadKind, CoreRecurrence, CoreRecurrenceFrequency, CoreTask,
    CoreTaskAgendaItem, CoreTaskDraft, CoreTaskImport, CoreTaskList, CoreTaskOrderItem, TrashRoot,
    DEFAULT_TASK_LIST_NAME as DEFAULT_LIST_NAME,
};

use crate::app::menu::{Section, Tone};
use crate::app::trash_list::{self, TrashRowData};

/// What the parent menu offers, so it stays a menu rather than a scroll.
const MAX_PARENT_CHOICES: usize = 12;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TaskView {
    #[default]
    Open,
    /// Open tasks grouped by when they are due.
    UpNext,
    Completed,
    Trash,
    List(String),
}

impl TaskView {
    pub fn key(&self) -> String {
        match self {
            Self::Open => "open".into(),
            Self::UpNext => "upnext".into(),
            Self::Completed => "completed".into(),
            Self::Trash => "trash".into(),
            Self::List(id) => id.clone(),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "open" => Self::Open,
            "upnext" => Self::UpNext,
            "completed" => Self::Completed,
            "trash" => Self::Trash,
            id => Self::List(id.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowData {
    pub id: String,
    pub title: String,
    pub due: String,
    pub overdue: bool,
    pub done: bool,
    pub depth: i32,
    pub list_name: String,
    /// A section label of the agenda rather than a task.
    pub header: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListData {
    pub id: String,
    pub name: String,
    pub open_count: i32,
    pub depth: i32,
    pub hidden_from_all: bool,
}

/// What a sidebar list's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAction {
    AddSub,
    Rename,
    ToggleHidden,
    Archive,
    Unarchive,
    Delete,
}

impl ListAction {
    pub fn tone(self) -> Tone {
        match self {
            Self::Delete => Tone::Danger,
            Self::Archive => Tone::Caution,
            _ => Tone::Plain,
        }
    }

    pub fn section(self) -> Section {
        match self {
            Self::AddSub => Section::Create,
            Self::Rename | Self::ToggleHidden => Section::Change,
            Self::Archive | Self::Unarchive | Self::Delete => Section::Remove,
        }
    }
}

/// The default list can be neither renamed, archived nor deleted, and an
/// archived one can only come back or go.
pub fn list_actions(id: &str, archived: bool, hidden: bool) -> Vec<(ListAction, &'static str)> {
    use ListAction as Action;
    if archived {
        return vec![
            (Action::Unarchive, "Unarchive list"),
            (Action::Delete, "Delete list"),
        ];
    }
    let default = id == default_task_list_id();
    let mut actions = vec![(Action::AddSub, "Add sublist")];
    if !default {
        actions.push((Action::Rename, "Rename list"));
    }
    actions.push((
        Action::ToggleHidden,
        if hidden {
            "Show in All tasks"
        } else {
            "Hide from All tasks"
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
    /// Tasks shown, not counting agenda headers.
    pub shown_count: i32,
    pub list_archived: bool,
    pub open_count: i32,
    pub completed_count: i32,
    pub empty_text: String,
    /// The viewed list can be renamed, archived or trashed.
    pub list_editable: bool,
    pub list_name: String,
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

/// A stored due value in the local wall clock, as the recurrence rules want it:
/// a day stays a day, and a timed value is converted from its offset.
pub fn due_local(due: &str) -> Option<String> {
    if !due.contains('T') {
        return Some(due.to_string());
    }
    match due.parse::<jiff::Timestamp>() {
        Ok(moment) => Some(
            moment
                .to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%dT%H:%M")
                .to_string(),
        ),
        // No offset means the value is already a local time.
        Err(_) => due.get(..16).map(str::to_string),
    }
}

fn due_seconds(due: &str) -> Option<f64> {
    let date: jiff::civil::Date = due_day(due).parse().ok()?;
    let zoned = date.at(0, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC).ok()?;
    Some(zoned.timestamp().as_second() as f64)
}

struct Stored {
    id: String,
    name: String,
    parent: Option<String>,
    hidden: bool,
}

/// Lists that appear in the sidebar, children after their parent. The default
/// list is added when nothing stored stands for it.
fn list_rows(
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    open: &HashMap<&str, i32>,
) -> Vec<ListData> {
    let default_id = default_task_list_id();
    let mut visible: Vec<Stored> = lists
        .iter()
        .filter(|list| !list.archived && !hidden.contains(&list.id))
        .map(|list| Stored {
            id: list.id.clone(),
            name: list.name.clone(),
            parent: list.parent_id.clone(),
            hidden: list.hide_from_all,
        })
        .collect();
    if !visible.iter().any(|list| list.id == default_id) {
        visible.push(Stored {
            id: default_id,
            name: DEFAULT_LIST_NAME.to_string(),
            parent: None,
            hidden: false,
        });
    }
    visible.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    let ids: HashSet<&str> = visible.iter().map(|list| list.id.as_str()).collect();
    let mut rows = Vec::new();
    let mut stack: Vec<(&Stored, i32)> = visible
        .iter()
        .rev()
        .filter(|list| {
            list.parent
                .as_deref()
                .is_none_or(|parent| !ids.contains(parent))
        })
        .map(|list| (list, 0))
        .collect();
    while let Some((list, depth)) = stack.pop() {
        rows.push(ListData {
            id: list.id.clone(),
            name: list.name.clone(),
            open_count: open.get(list.id.as_str()).copied().unwrap_or(0),
            depth,
            hidden_from_all: list.hidden,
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

/// Archived lists the sidebar offers a way back to, by name.
fn archived_rows(
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    open: &HashMap<&str, i32>,
) -> Vec<ListData> {
    let mut rows: Vec<ListData> = lists
        .iter()
        .filter(|list| list.archived && !hidden.contains(&list.id))
        .map(|list| ListData {
            id: list.id.clone(),
            name: list.name.clone(),
            open_count: open.get(list.id.as_str()).copied().unwrap_or(0),
            depth: 0,
            hidden_from_all: list.hide_from_all,
        })
        .collect();
    rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// `needle` is already lower case.
fn matches_query(task: &CoreTask, needle: &str) -> bool {
    let has = |text: &str| text.to_lowercase().contains(needle);
    has(&task.title) || task.tags.iter().any(|tag| has(tag)) || has(&task.notes)
}

pub fn build(
    tasks: &[&CoreTask],
    lists: &[&CoreTaskList],
    hidden: &HashSet<String>,
    view: &TaskView,
    query: &str,
    now_local: &str,
) -> Snapshot {
    let today = now_local.get(..10).unwrap_or(now_local);
    let default_id = default_task_list_id();
    let live: Vec<&CoreTask> = tasks
        .iter()
        .copied()
        .filter(|task| !hidden.contains(&task.id))
        .collect();
    let list_by_id: HashMap<&str, &CoreTaskList> =
        lists.iter().map(|list| (list.id.as_str(), *list)).collect();
    // A task in a list that is archived or kept out of "all" does not show in Open.
    let in_all = |task: &CoreTask| {
        list_by_id
            .get(task.task_list_id.as_str())
            .is_none_or(|list| !list.archived && !list.hide_from_all)
    };

    let mut open_counts: HashMap<&str, i32> = HashMap::new();
    let mut open_count = 0;
    let mut completed_count = 0;
    for task in &live {
        if task.done {
            completed_count += 1;
        } else {
            *open_counts.entry(task.task_list_id.as_str()).or_default() += 1;
            if in_all(task) {
                open_count += 1;
            }
        }
    }

    let needle = query.trim().to_lowercase();
    let searching = !needle.is_empty();
    let archived = |task: &CoreTask| {
        list_by_id
            .get(task.task_list_id.as_str())
            .is_some_and(|list| list.archived)
    };
    // As on the web, a search reaches lists kept out of "all" but never an archived one.
    let reachable = |task: &CoreTask| {
        if searching {
            !archived(task)
        } else {
            in_all(task)
        }
    };
    let shown: Vec<&CoreTask> = live
        .iter()
        .copied()
        .filter(|task| match view {
            TaskView::Open | TaskView::UpNext => !task.done && reachable(task),
            TaskView::Completed => task.done && !(searching && archived(task)),
            TaskView::Trash => false,
            TaskView::List(id) => task.task_list_id == *id && !(searching && archived(task)),
        })
        .filter(|task| !searching || matches_query(task, &needle))
        .collect();
    let order = order_tasks(
        &shown
            .iter()
            .map(|task| CoreTaskOrderItem {
                id: task.id.clone(),
                title: task.title.clone(),
                done: task.done,
                due_at: task.due_date.as_deref().and_then(due_seconds),
                priority: task.priority,
            })
            .collect::<Vec<_>>(),
    );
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
    let name_of = |id: &str| {
        if id == default_id {
            list_by_id
                .get(id)
                .map(|list| list.name.clone())
                .unwrap_or_else(|| DEFAULT_LIST_NAME.to_string())
        } else {
            list_by_id
                .get(id)
                .map(|list| list.name.clone())
                .unwrap_or_default()
        }
    };
    let row_of = |task: &CoreTask, depth: i32| {
        let due = task.due_date.as_deref().unwrap_or_default();
        RowData {
            id: task.id.clone(),
            title: task.title.clone(),
            due: if due.is_empty() {
                String::new()
            } else {
                due_label(due, today)
            },
            overdue: !task.done && is_overdue(due, now_local),
            done: task.done,
            depth,
            list_name: name_of(&task.task_list_id),
            header: false,
        }
    };
    let mut rows = Vec::new();
    // Results are a plain tree, not grouped by day.
    if *view == TaskView::UpNext && !searching {
        let all_by_id: HashMap<&str, &CoreTask> =
            live.iter().map(|task| (task.id.as_str(), *task)).collect();
        let items: Vec<CoreTaskAgendaItem> = live
            .iter()
            .filter(|task| task.done || in_all(task))
            .map(|task| CoreTaskAgendaItem {
                id: task.id.clone(),
                title: task.title.clone(),
                done: task.done,
                due_local: task.due_date.as_deref().and_then(due_local),
                completed_local: task.completed_at.as_deref().and_then(due_local),
                priority: task.priority,
            })
            .collect();
        let agenda = task_agenda(&items, now_local);
        let sections = [
            ("Overdue", agenda.overdue),
            ("Today", agenda.today),
            ("Tomorrow", agenda.tomorrow),
            ("This week", agenda.week),
            ("Later", agenda.later),
            ("No date", agenda.undated),
            ("Done today", agenda.done_today),
        ];
        for (label, ids) in sections {
            if ids.is_empty() {
                continue;
            }
            rows.push(RowData {
                id: format!("header:{label}"),
                title: format!("{label} ({})", ids.len()),
                due: String::new(),
                overdue: label == "Overdue",
                done: false,
                depth: 0,
                list_name: String::new(),
                header: true,
            });
            rows.extend(
                ids.iter()
                    .filter_map(|id| all_by_id.get(id.as_str()))
                    .map(|task| row_of(task, 0)),
            );
        }
    } else {
        let mut stack: Vec<(&str, i32)> = roots.iter().rev().map(|id| (*id, 0)).collect();
        while let Some((id, depth)) = stack.pop() {
            rows.push(row_of(by_id[id], depth));
            for child in children.get(id).into_iter().flatten().rev() {
                stack.push((child, depth + 1));
            }
        }
    }

    let (title, empty_text) = match view {
        TaskView::Open => ("All tasks".to_string(), "Nothing to do".to_string()),
        TaskView::UpNext => ("Up next".to_string(), "All clear".to_string()),
        TaskView::Completed => ("Completed".to_string(), "Nothing completed yet".to_string()),
        TaskView::Trash => ("Trash".to_string(), "The trash is empty".to_string()),
        TaskView::List(id) => (name_of(id), "No tasks in this list".to_string()),
    };
    let empty_text = if searching {
        "No tasks match that search".to_string()
    } else {
        empty_text
    };
    let list_name = match view {
        TaskView::List(id) => name_of(id),
        _ => String::new(),
    };
    Snapshot {
        list_editable: matches!(view, TaskView::List(id) if *id != default_id),
        list_archived: matches!(view, TaskView::List(id) if list_by_id.get(id.as_str()).is_some_and(|list| list.archived)),
        shown_count: rows.iter().filter(|row| !row.header).count() as i32,
        archived_lists: archived_rows(lists, hidden, &open_counts),
        list_name,
        trash: Vec::new(),
        title,
        rows,
        lists: list_rows(lists, hidden, &open_counts),
        open_count,
        completed_count,
        empty_text,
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

/// What the detail pane shows for the selected task.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailData {
    pub id: String,
    pub title: String,
    pub notes: String,
    pub due: String,
    /// 0 none, 1 low, 2 medium, 3 high. A higher stored value shows as high.
    pub priority: i32,
    pub tags: String,
    pub list_id: String,
    pub list_name: String,
    pub parent_title: String,
    pub repeats: String,
    pub done: bool,
    pub subtask_count: i32,
    /// 0 never, 1 daily, 2 weekly, 3 monthly, 4 yearly; -1 for a rule this
    /// build cannot name, which the form leaves alone.
    pub repeat: i32,
    pub interval: String,
    pub until: String,
    /// Tasks this one could go under, in the same list, by title.
    pub parent_candidates: Vec<(String, String)>,
}

/// What the detail pane's fields hold when the person saves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    pub title: String,
    pub notes: String,
    pub due: String,
    pub priority: i32,
    pub tags: String,
    pub list_id: String,
    pub repeat: i32,
    pub interval: String,
    pub until: String,
}

const FREQUENCIES: [Option<CoreRecurrenceFrequency>; 5] = [
    None,
    Some(CoreRecurrenceFrequency::Daily),
    Some(CoreRecurrenceFrequency::Weekly),
    Some(CoreRecurrenceFrequency::Monthly),
    Some(CoreRecurrenceFrequency::Yearly),
];

/// The repeat choice, interval and end day a task's rule shows as.
fn repeat_fields(task: &CoreTask) -> (i32, String, String) {
    match &task.recurrence {
        Some(rule) => (
            FREQUENCIES
                .iter()
                .position(|entry| *entry == Some(rule.frequency))
                .unwrap_or(0) as i32,
            rule.interval.unwrap_or(1).to_string(),
            rule.until.clone().unwrap_or_default(),
        ),
        None if task.unreadable_recurrence.is_some() => (-1, "1".into(), String::new()),
        None => (0, "1".into(), String::new()),
    }
}

fn priority_index(priority: Option<u32>) -> i32 {
    priority.map_or(0, |value| value.min(3) as i32)
}

pub fn detail(task: &CoreTask, tasks: &[&CoreTask], lists: &[&CoreTaskList]) -> DetailData {
    let default_id = default_task_list_id();
    let list_name = if task.task_list_id == default_id {
        lists
            .iter()
            .find(|list| list.id == default_id)
            .map_or(DEFAULT_LIST_NAME, |list| list.name.as_str())
            .to_string()
    } else {
        lists
            .iter()
            .find(|list| list.id == task.task_list_id)
            .map(|list| list.name.clone())
            .unwrap_or_default()
    };
    let repeats = match (&task.recurrence, &task.unreadable_recurrence) {
        (Some(rule), _) => {
            let every = rule.interval.filter(|interval| *interval > 1);
            let unit = format!("{:?}", rule.frequency).to_lowercase();
            match every {
                Some(count) => format!("Repeats every {count} ({unit})"),
                None => format!("Repeats {unit}"),
            }
        }
        (None, Some(_)) => "Repeats (set by a newer app)".to_string(),
        (None, None) => String::new(),
    };
    let (repeat, interval, until) = repeat_fields(task);
    let owned: Vec<CoreTask> = tasks.iter().map(|entry| (*entry).clone()).collect();
    let mut parent_candidates: Vec<(String, String)> = tasks
        .iter()
        .filter(|entry| {
            entry.id != task.id
                && !entry.done
                && Some(entry.id.as_str()) != task.parent_id.as_deref()
                && entry.task_list_id == task.task_list_id
                && task_can_move(&owned, &task.id, Some(entry.id.clone()))
        })
        .map(|entry| (entry.id.clone(), entry.title.clone()))
        .collect();
    parent_candidates.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    parent_candidates.truncate(MAX_PARENT_CHOICES);
    DetailData {
        repeat,
        interval,
        until,
        parent_candidates,
        id: task.id.clone(),
        title: if task.derived_title {
            String::new()
        } else {
            task.title.clone()
        },
        notes: task.notes.clone(),
        due: task.due_date.clone().unwrap_or_default(),
        priority: priority_index(task.priority),
        tags: task.tags.join(", "),
        list_id: task.task_list_id.clone(),
        list_name,
        parent_title: task
            .parent_id
            .as_deref()
            .and_then(|parent| tasks.iter().find(|entry| entry.id == parent))
            .map(|parent| parent.title.clone())
            .unwrap_or_default(),
        repeats,
        done: task.done,
        subtask_count: tasks
            .iter()
            .filter(|entry| entry.parent_id.as_deref() == Some(task.id.as_str()))
            .count() as i32,
    }
}

struct RuleFields {
    recurrence: Option<CoreRecurrence>,
    unreadable: Option<String>,
    anchor: Option<String>,
}

/// The rule the form leaves on the task. One it did not change is kept whole,
/// with its weekdays and anchor; a changed one counts from the due date again.
fn repeat_rule(task: &CoreTask, form: &Form, has_due: bool) -> Result<RuleFields, String> {
    let kept = || RuleFields {
        recurrence: task.recurrence.clone(),
        unreadable: task.unreadable_recurrence.clone(),
        anchor: task.recurrence_anchor.clone(),
    };
    let interval_text = form.interval.trim();
    let interval_text = if interval_text.is_empty() {
        "1"
    } else {
        interval_text
    };
    let until = form.until.trim().to_string();
    if form.repeat < 0
        || (form.repeat, interval_text.to_string(), until.clone()) == repeat_fields(task)
    {
        return Ok(kept());
    }
    let Some(Some(frequency)) = usize::try_from(form.repeat)
        .ok()
        .and_then(|index| FREQUENCIES.get(index))
    else {
        return Ok(RuleFields {
            recurrence: None,
            unreadable: None,
            anchor: None,
        });
    };
    let interval: u32 = interval_text
        .parse()
        .ok()
        .filter(|count| *count >= 1)
        .ok_or_else(|| "Repeat every must be a whole number, 1 or more.".to_string())?;
    let until = if until.is_empty() {
        None
    } else {
        Some(
            normalize_due_date(&until)
                .filter(|day| day.len() == 10)
                .ok_or_else(|| "The end day must look like 2026-12-31.".to_string())?,
        )
    };
    if !has_due {
        return Err("A repeating task needs a due date.".to_string());
    }
    let mut rule = match &task.recurrence {
        Some(existing) if existing.frequency == *frequency => existing.clone(),
        _ => CoreRecurrence {
            frequency: *frequency,
            interval: None,
            until: None,
            count: None,
            weekdays: Vec::new(),
            day_of_month: None,
            nth_weekday: None,
            extra: None,
        },
    };
    rule.interval = (interval > 1).then_some(interval);
    rule.until = until;
    Ok(RuleFields {
        recurrence: Some(rule),
        unreadable: None,
        anchor: None,
    })
}

/// The task as the form would save it, or the sentence to show when a field is
/// not valid. Fields the form cannot show (a rule from a newer build, the stored
/// priority above high) are kept unless the person changed them.
pub fn apply_form(task: &CoreTask, form: &Form) -> Result<CoreTaskDraft, String> {
    let due = form.due.trim();
    let due_date = if due.is_empty() {
        None
    } else {
        Some(normalize_due_date(due).ok_or_else(|| {
            "The due date must look like 2026-11-25 or 2026-11-25T09:30.".to_string()
        })?)
    };
    let priority = if form.priority == priority_index(task.priority) {
        task.priority
    } else {
        u32::try_from(form.priority).ok().filter(|value| *value > 0)
    };
    let tags: Vec<String> = form.tags.split(',').map(str::to_string).collect();
    let list = resolve_task_list_id(Some(form.list_id.clone()));
    let relisted = list != resolve_task_list_id(Some(task.task_list_id.clone()));
    let rule = repeat_rule(task, form, due_date.is_some())?;
    Ok(CoreTaskDraft {
        recurrence: rule.recurrence,
        unreadable_recurrence: rule.unreadable,
        recurrence_anchor: rule.anchor,
        title: form.title.trim().to_string(),
        notes: form.notes.trim_end().to_string(),
        due_date,
        priority,
        tags: normalize_tags(&tags),
        // A task moved to another list leaves its parent, which lives in the old one.
        parent_id: if relisted {
            None
        } else {
            task.parent_id.clone()
        },
        task_list_id: list,
        ..task.draft()
    })
}

#[cfg(test)]
mod tests {
    use sealbook_core::{task_list_parse, task_parse};

    use super::*;

    const NOW: &str = "2026-11-25T10:00";

    #[test]
    fn a_list_menu_protects_the_default_and_limits_an_archived_one() {
        let kinds = |id: &str, archived| -> Vec<ListAction> {
            list_actions(id, archived, false)
                .into_iter()
                .map(|(action, _)| action)
                .collect()
        };
        use ListAction as Action;
        assert_eq!(
            kinds(&default_task_list_id(), false),
            [Action::AddSub, Action::ToggleHidden]
        );
        assert_eq!(kinds("work", true), [Action::Unarchive, Action::Delete]);
    }

    fn task(id: &str, title: &str) -> CoreTask {
        let raw = serde_json::json!({ "title": title }).to_string();
        task_parse(id, &raw)
    }

    fn list(id: &str, name: &str) -> CoreTaskList {
        let raw = serde_json::json!({ "name": name }).to_string();
        task_list_parse(id, &raw)
    }

    fn titles(snapshot: &Snapshot) -> Vec<&str> {
        snapshot.rows.iter().map(|row| row.title.as_str()).collect()
    }

    fn build_all(tasks: &[CoreTask], lists: &[CoreTaskList], view: &TaskView) -> Snapshot {
        let tasks: Vec<&CoreTask> = tasks.iter().collect();
        let lists: Vec<&CoreTaskList> = lists.iter().collect();
        build(&tasks, &lists, &HashSet::new(), view, "", NOW)
    }

    #[test]
    fn a_search_matches_title_tags_and_notes_outside_archived_lists() {
        let found = at("a", serde_json::json!({ "title": "Buy Milk" }));
        let tagged = at("b", serde_json::json!({ "title": "b", "tags": ["milk"] }));
        let noted = at(
            "c",
            serde_json::json!({ "title": "c", "notes": "oat MILK" }),
        );
        let other = at("d", serde_json::json!({ "title": "Bread" }));
        let hidden = at(
            "e",
            serde_json::json!({ "title": "milk hidden", "taskListId": "quiet" }),
        );
        let away = at(
            "f",
            serde_json::json!({ "title": "milk archived", "taskListId": "old" }),
        );
        let quiet = task_list_parse("quiet", r#"{"name":"Quiet","hideFromAll":true}"#);
        let old = task_list_parse("old", r#"{"name":"Old","archived":true}"#);
        let tasks = [&found, &tagged, &noted, &other, &hidden, &away];
        for view in [TaskView::Open, TaskView::UpNext] {
            let snapshot = build(
                &tasks,
                &[&quiet, &old],
                &HashSet::new(),
                &view,
                " milk ",
                NOW,
            );
            let mut ids: Vec<&str> = snapshot.rows.iter().map(|row| row.id.as_str()).collect();
            ids.sort_unstable();
            assert_eq!(ids, ["a", "b", "c", "e"]);
        }
    }

    #[test]
    fn open_view_hides_done_and_orders_by_due() {
        let mut later = task("a", "Later");
        later.due_date = Some("2026-12-01".into());
        let mut soon = task("b", "Soon");
        soon.due_date = Some("2026-11-26".into());
        let mut done = task("c", "Done");
        done.done = true;
        let snapshot = build_all(&[later, soon, done], &[], &TaskView::Open);
        assert_eq!(titles(&snapshot), ["Soon", "Later"]);
        assert_eq!((snapshot.open_count, snapshot.completed_count), (2, 1));
        assert_eq!(snapshot.rows[0].due, "Tomorrow");
        // 1 Dec is six days out, so it is named by weekday like the web does.
        assert_eq!(snapshot.rows[1].due, "Tue");
    }

    #[test]
    fn the_trash_lists_only_tasks_and_lists() {
        let root = |id: &str, kind| TrashRoot {
            id: id.into(),
            kind,
            trashed_at: "2026-11-24T10:00:00Z".into(),
            days_left: None,
            contained: 0,
        };
        let roots = [
            root("w", CorePayloadKind::TaskList),
            root("a", CorePayloadKind::Task),
            root("a", CorePayloadKind::Note),
        ];
        let (milk, work) = (task("a", "Milk"), list("w", "Work"));
        let rows = trash_rows(&roots, &[&milk], &[&work]);
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["Work  (list)", "Milk"]);
    }

    #[test]
    fn overdue_is_marked_until_done() {
        let mut late = task("a", "Late");
        late.due_date = Some("2026-11-20T09:00".into());
        let snapshot = build_all(&[late.clone()], &[], &TaskView::Open);
        assert!(snapshot.rows[0].overdue);
        late.done = true;
        let snapshot = build_all(&[late], &[], &TaskView::Completed);
        assert!(!snapshot.rows[0].overdue);
    }

    #[test]
    fn subtasks_follow_their_parent_with_depth() {
        let parent = task("p", "Parent");
        let mut child = task("c", "Child");
        child.parent_id = Some("p".into());
        let other = task("o", "Other");
        let snapshot = build_all(&[child, other, parent], &[], &TaskView::Open);
        assert_eq!(titles(&snapshot), ["Other", "Parent", "Child"]);
        assert_eq!(snapshot.rows[2].depth, 1);
    }

    #[test]
    fn a_subtask_whose_parent_is_not_shown_is_a_root() {
        let mut parent = task("p", "Parent");
        parent.done = true;
        let mut child = task("c", "Child");
        child.parent_id = Some("p".into());
        let snapshot = build_all(&[parent, child], &[], &TaskView::Open);
        assert_eq!(titles(&snapshot), ["Child"]);
        assert_eq!(snapshot.rows[0].depth, 0);
    }

    #[test]
    fn list_view_shows_done_tasks_and_the_list_name() {
        let mut work = task("a", "Report");
        work.task_list_id = "w".into();
        let mut finished = task("b", "Filed");
        finished.task_list_id = "w".into();
        finished.done = true;
        let elsewhere = task("c", "Elsewhere");
        let snapshot = build_all(
            &[work, finished, elsewhere],
            &[list("w", "Work")],
            &TaskView::List("w".into()),
        );
        assert_eq!(titles(&snapshot), ["Report", "Filed"]);
        assert_eq!(snapshot.title, "Work");
        assert_eq!(snapshot.rows[0].list_name, "Work");
    }

    #[test]
    fn hidden_and_archived_lists_stay_out_of_open() {
        let mut quiet = task("a", "Quiet");
        quiet.task_list_id = "q".into();
        let mut gone = task("b", "Gone");
        gone.task_list_id = default_task_list_id();
        let mut quiet_list = list("q", "Quiet");
        quiet_list.hide_from_all = true;
        let tasks = [quiet, gone];
        let lists = [quiet_list];
        let task_refs: Vec<&CoreTask> = tasks.iter().collect();
        let list_refs: Vec<&CoreTaskList> = lists.iter().collect();
        let hidden: HashSet<String> = ["b".to_string()].into();
        let snapshot = build(&task_refs, &list_refs, &hidden, &TaskView::Open, "", NOW);
        assert!(snapshot.rows.is_empty());
        assert_eq!(snapshot.open_count, 0);
    }

    #[test]
    fn sidebar_always_has_the_default_list_and_nests_children() {
        let work = list("w", "Work");
        let mut sub = list("s", "Sub");
        sub.parent_id = Some("w".into());
        let snapshot = build_all(&[], &[sub, work], &TaskView::Open);
        let names: Vec<(&str, i32)> = snapshot
            .lists
            .iter()
            .map(|entry| (entry.name.as_str(), entry.depth))
            .collect();
        assert_eq!(names, [(DEFAULT_LIST_NAME, 0), ("Work", 0), ("Sub", 1)]);
    }

    #[test]
    fn local_due_keeps_days_and_floating_times() {
        assert_eq!(due_local("2026-11-25").as_deref(), Some("2026-11-25"));
        assert_eq!(
            due_local("2026-11-25T09:30:00").as_deref(),
            Some("2026-11-25T09:30")
        );
    }

    fn form_of(task: &CoreTask) -> Form {
        let data = detail(task, &[task], &[]);
        Form {
            title: data.title,
            notes: data.notes,
            due: data.due,
            priority: data.priority,
            tags: data.tags,
            list_id: data.list_id,
            repeat: data.repeat,
            interval: data.interval,
            until: data.until,
        }
    }

    #[test]
    fn an_untouched_form_writes_the_task_back_unchanged() {
        let raw = serde_json::json!({
            "title": "Pay rent", "notes": "Flat 4", "dueDate": "2026-12-01",
            "priority": 7, "tags": ["home"],
        })
        .to_string();
        let task = task_parse("t", &raw);
        let draft = apply_form(&task, &form_of(&task)).unwrap();
        assert_eq!(draft, task.draft());
    }

    #[test]
    fn the_form_edits_the_fields_it_owns() {
        let task = task("t", "Old");
        let form = Form {
            title: "  New  ".into(),
            notes: "Body\n\n".into(),
            due: "2026-12-24".into(),
            priority: 3,
            tags: "a, b, A, ,c".into(),
            list_id: default_task_list_id(),
            repeat: 0,
            interval: "1".into(),
            until: String::new(),
        };
        let draft = apply_form(&task, &form).unwrap();
        assert_eq!(draft.title, "New");
        assert_eq!(draft.notes, "Body");
        assert_eq!(draft.due_date.as_deref(), Some("2026-12-24"));
        assert_eq!(draft.priority, Some(3));
        assert_eq!(draft.tags, ["a", "b", "c"]);
        let mut cleared = form;
        cleared.due = " ".into();
        cleared.priority = 0;
        let draft = apply_form(&task, &cleared).unwrap();
        assert_eq!((draft.due_date, draft.priority), (None, None));
    }

    #[test]
    fn a_bad_due_date_is_refused() {
        let task = task("t", "x");
        let mut form = form_of(&task);
        form.due = "tomorrow".into();
        assert!(apply_form(&task, &form).is_err());
        form.due = "2026-02-30".into();
        assert!(apply_form(&task, &form).is_err());
    }

    #[test]
    fn moving_to_another_list_drops_the_parent() {
        let mut child = task("c", "Child");
        child.parent_id = Some("p".into());
        let mut form = form_of(&child);
        let same = apply_form(&child, &form).unwrap();
        assert_eq!(same.parent_id.as_deref(), Some("p"));
        form.list_id = "other".into();
        let moved = apply_form(&child, &form).unwrap();
        assert_eq!(
            (moved.parent_id, moved.task_list_id.as_str()),
            (None, "other")
        );
    }

    #[test]
    fn detail_names_the_parent_list_and_subtasks() {
        let parent = task("p", "Parent");
        let mut child = task("c", "Child");
        child.parent_id = Some("p".into());
        child.task_list_id = "w".into();
        let work = list("w", "Work");
        let all = [&parent, &child];
        let data = detail(&child, &all, &[&work]);
        assert_eq!(
            (data.parent_title.as_str(), data.list_name.as_str()),
            ("Parent", "Work")
        );
        assert_eq!(detail(&parent, &all, &[&work]).subtask_count, 1);
    }

    fn at(id: &str, json: serde_json::Value) -> CoreTask {
        task_parse(id, &json.to_string())
    }

    #[test]
    fn due_labels_name_the_days_around_today() {
        let today = "2026-10-22";
        assert_eq!(due_label("2026-10-22", today), "Today");
        assert_eq!(due_label("2026-10-23", today), "Tomorrow");
        assert_eq!(due_label("2026-10-21", today), "Yesterday");
        // 24 Oct 2026 is a Saturday and 28 Oct a Wednesday, both within the coming week.
        assert_eq!(due_label("2026-10-24", today), "Sat");
        assert_eq!(due_label("2026-10-28", today), "Wed");
        assert_eq!(due_label("2026-10-29", today), "29 Oct");
        assert_eq!(due_label("2027-01-02", today), "2 Jan 2027");
    }

    #[test]
    fn a_timed_due_label_adds_the_time() {
        assert_eq!(
            due_label("2026-10-23T08:30", "2026-10-22"),
            "Tomorrow 08:30"
        );
    }

    #[test]
    fn up_next_groups_by_the_local_day() {
        let tasks = [
            at(
                "today",
                serde_json::json!({"title": "Today", "dueDate": "2026-11-25"}),
            ),
            at(
                "passed",
                serde_json::json!({"title": "Passed", "dueDate": "2026-11-25T08:00"}),
            ),
            at(
                "later",
                serde_json::json!({"title": "Later today", "dueDate": "2026-11-25T18:00"}),
            ),
            at(
                "soon",
                serde_json::json!({"title": "Soon", "dueDate": "2026-11-27"}),
            ),
            at(
                "far",
                serde_json::json!({"title": "Far", "dueDate": "2027-02-01"}),
            ),
            at("none", serde_json::json!({"title": "No date"})),
            at(
                "done",
                serde_json::json!({"title": "Done", "done": true, "completedAt": "2026-11-25T09:00"}),
            ),
            at(
                "old",
                serde_json::json!({"title": "Old", "done": true, "completedAt": "2026-11-20T09:00"}),
            ),
        ];
        let snapshot = build_all(&tasks, &[], &TaskView::UpNext);
        let shape: Vec<(bool, &str)> = snapshot
            .rows
            .iter()
            .map(|row| (row.header, row.title.as_str()))
            .collect();
        assert_eq!(
            shape,
            [
                (true, "Overdue (1)"),
                (false, "Passed"),
                (true, "Today (2)"),
                (false, "Today"),
                (false, "Later today"),
                (true, "This week (1)"),
                (false, "Soon"),
                (true, "Later (1)"),
                (false, "Far"),
                (true, "No date (1)"),
                (false, "No date"),
                (true, "Done today (1)"),
                (false, "Done"),
            ]
        );
        assert_eq!(snapshot.shown_count, 7);
        assert!(snapshot.rows[1].overdue);
    }

    #[test]
    fn archived_lists_are_offered_for_restoring() {
        let mut shelved = list("a", "Shelved");
        shelved.archived = true;
        let snapshot = build_all(&[], &[shelved.clone()], &TaskView::List("a".into()));
        assert_eq!(snapshot.archived_lists.len(), 1);
        assert!(snapshot.list_archived && snapshot.list_editable);
        assert!(snapshot.lists.iter().all(|entry| entry.id != "a"));
        let snapshot = build_all(&[], &[shelved], &TaskView::Open);
        assert!(!snapshot.list_archived);
    }

    #[test]
    fn repeating_needs_a_due_date_and_resets_the_anchor() {
        let plain = task("t", "Water plants");
        let mut form = form_of(&plain);
        form.repeat = 2;
        form.interval = "2".into();
        assert!(apply_form(&plain, &form).is_err());
        form.due = "2026-12-01".into();
        let draft = apply_form(&plain, &form).unwrap();
        let rule = draft.recurrence.unwrap();
        assert_eq!(rule.frequency, CoreRecurrenceFrequency::Weekly);
        assert_eq!(rule.interval, Some(2));
        assert_eq!(draft.recurrence_anchor, None);
        form.interval = "0".into();
        assert!(apply_form(&plain, &form).is_err());
        form.interval = "1".into();
        form.until = "never".into();
        assert!(apply_form(&plain, &form).is_err());
    }

    #[test]
    fn a_rule_the_form_did_not_change_keeps_its_weekdays_and_anchor() {
        let repeating = at(
            "t",
            serde_json::json!({
                "title": "Gym", "dueDate": "2026-12-01", "recurrenceAnchor": "2026-11-24",
                "recurrence": {"frequency": "weekly", "weekdays": [1, 3]},
            }),
        );
        let form = form_of(&repeating);
        assert_eq!((form.repeat, form.interval.as_str()), (2, "1"));
        assert_eq!(apply_form(&repeating, &form).unwrap(), repeating.draft());
        let mut every_other = form.clone();
        every_other.interval = "2".into();
        let rule = apply_form(&repeating, &every_other)
            .unwrap()
            .recurrence
            .unwrap();
        assert_eq!((rule.weekdays, rule.interval), (vec![1, 3], Some(2)));
        let mut never = form;
        never.repeat = 0;
        let draft = apply_form(&repeating, &never).unwrap();
        assert_eq!((draft.recurrence, draft.recurrence_anchor), (None, None));
    }

    #[test]
    fn a_rule_from_a_newer_build_is_left_alone() {
        let strange = at(
            "t",
            serde_json::json!({
                "title": "Odd", "dueDate": "2026-12-01",
                "recurrence": {"frequency": "hourly"},
            }),
        );
        let form = form_of(&strange);
        assert_eq!(form.repeat, -1);
        assert_eq!(apply_form(&strange, &form).unwrap(), strange.draft());
    }

    #[test]
    fn parent_choices_leave_out_descendants_done_tasks_and_other_lists() {
        let root = task("r", "Root");
        let mut child = task("c", "Child");
        child.parent_id = Some("r".into());
        let sibling = task("s", "Sibling");
        let mut finished = task("f", "Finished");
        finished.done = true;
        let mut elsewhere = task("e", "Elsewhere");
        elsewhere.task_list_id = "w".into();
        let all = [&root, &child, &sibling, &finished, &elsewhere];
        let names = |of: &CoreTask| -> Vec<String> {
            detail(of, &all, &[])
                .parent_candidates
                .into_iter()
                .map(|entry| entry.1)
                .collect()
        };
        assert_eq!(names(&root), ["Sibling"]);
        assert_eq!(names(&sibling), ["Child", "Root"]);
        // Child already sits under Root, so only Sibling is a change.
        assert_eq!(names(&child), ["Sibling"]);
    }

    #[test]
    fn an_import_lands_in_one_list_with_parents_remapped() {
        let source = [
            at("p", serde_json::json!({"title": "Parent"})),
            at("c", serde_json::json!({"title": "Child", "parentId": "p"})),
        ];
        let text = sealbook_core::task_export(&source, &[], "2026-11-25T10:00:00Z");
        let import = sealbook_core::task_import(&text).unwrap();
        let mut counter = 0;
        let writes = import_drafts(import, "work", || {
            counter += 1;
            format!("new{counter}")
        });
        let shape: Vec<(&str, &str, Option<&str>, &str)> = writes
            .iter()
            .map(|(id, draft)| {
                (
                    id.as_str(),
                    draft.title.as_str(),
                    draft.parent_id.as_deref(),
                    draft.task_list_id.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("new1", "Parent", None, "work"),
                ("new2", "Child", Some("new1"), "work")
            ]
        );
    }

    #[test]
    fn view_keys_round_trip() {
        for view in [
            TaskView::Open,
            TaskView::UpNext,
            TaskView::Completed,
            TaskView::Trash,
            TaskView::List("x".into()),
        ] {
            assert_eq!(TaskView::from_key(&view.key()), view);
        }
    }
}
