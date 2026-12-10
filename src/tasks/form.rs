//! The New task and Edit form: what its fields hold, and the task they save as.

use std::collections::HashSet;

use sealbook_core::{
    default_task_list_id, normalize_due_date, normalize_tags, resolve_task_list_id, subtree_ids,
    task_write, CoreRecurrence, CoreRecurrenceFrequency, CoreTask, CoreTaskDraft,
};

use super::model::{due_local, local_to_utc, priority_index};

const FREQUENCIES: [Option<CoreRecurrenceFrequency>; 5] = [
    None,
    Some(CoreRecurrenceFrequency::Daily),
    Some(CoreRecurrenceFrequency::Weekly),
    Some(CoreRecurrenceFrequency::Monthly),
    Some(CoreRecurrenceFrequency::Yearly),
];

pub const WEEKLY: i32 = 2;

/// The largest payload one object may hold.
const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

/// What the fields hold, as typed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Values {
    pub title: String,
    pub list_id: String,
    /// "" for a task at the top of its list.
    pub parent_id: String,
    /// `YYYY-MM-DD`, or "" for no due date.
    pub date: String,
    /// `HH:MM`, or "" for the whole day.
    pub time: String,
    /// 0 none, 1 low, 2 medium, 3 high.
    pub priority: i32,
    /// 0 never, 1 daily, 2 weekly, 3 monthly, 4 yearly; -1 for a rule this
    /// build cannot name, which the form leaves alone.
    pub repeat: i32,
    pub interval: String,
    /// Sunday first.
    pub weekdays: [bool; 7],
    pub until: String,
    pub tags: Vec<String>,
    pub notes: String,
}

impl Default for Values {
    fn default() -> Self {
        Self {
            title: String::new(),
            list_id: default_task_list_id(),
            parent_id: String::new(),
            date: String::new(),
            time: String::new(),
            priority: 0,
            repeat: 0,
            interval: "1".into(),
            weekdays: [false; 7],
            until: String::new(),
            tags: Vec::new(),
            notes: String::new(),
        }
    }
}

impl Values {
    pub fn of(task: &CoreTask) -> Self {
        let due = task.due_date.as_deref().unwrap_or_default();
        let local = due_local(due).unwrap_or_else(|| due.to_string());
        let (repeat, interval, weekdays, until) = match &task.recurrence {
            Some(rule) => {
                let mut days = [false; 7];
                for day in &rule.weekdays {
                    if let Some(slot) = days.get_mut(*day as usize) {
                        *slot = true;
                    }
                }
                (
                    FREQUENCIES
                        .iter()
                        .position(|entry| *entry == Some(rule.frequency))
                        .unwrap_or(0) as i32,
                    rule.interval.unwrap_or(1).to_string(),
                    days,
                    rule.until.clone().unwrap_or_default(),
                )
            }
            None => (
                if task.unreadable_recurrence.is_some() {
                    -1
                } else {
                    0
                },
                "1".into(),
                [false; 7],
                String::new(),
            ),
        };
        Self {
            title: if task.derived_title {
                String::new()
            } else {
                task.title.clone()
            },
            list_id: task.task_list_id.clone(),
            parent_id: task.parent_id.clone().unwrap_or_default(),
            date: local.get(..10).unwrap_or_default().to_string(),
            time: local.get(11..16).unwrap_or_default().to_string(),
            priority: priority_index(task.priority),
            repeat,
            interval,
            weekdays,
            until,
            tags: task.tags.clone(),
            notes: task.notes.clone(),
        }
    }

    fn due_fields(&self) -> (&str, &str) {
        (self.date.trim(), self.time.trim())
    }

    fn rule_fields(&self) -> (i32, &str, [bool; 7], &str) {
        let weekdays = if self.repeat == WEEKLY {
            self.weekdays
        } else {
            [false; 7]
        };
        let interval = match self.interval.trim() {
            "" => "1",
            text => text,
        };
        (self.repeat, interval, weekdays, self.until.trim())
    }
}

/// `9:05` or `09:05` as `09:05`.
fn clock_time(text: &str) -> Option<String> {
    let (hour, minute) = text.split_once(':')?;
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if !matches!(hour.len(), 1 | 2) || minute.len() != 2 || !digits(hour) || !digits(minute) {
        return None;
    }
    let (hour, minute): (u8, u8) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then(|| format!("{hour:02}:{minute:02}"))
}

fn full_day(text: &str) -> Option<String> {
    normalize_due_date(text).filter(|day| day.len() == 10)
}

/// The stored due value for the typed fields: a day, or a UTC moment.
fn due_value(values: &Values) -> Result<Option<String>, String> {
    let (date, time) = values.due_fields();
    if date.is_empty() {
        return Ok(None);
    }
    let day = full_day(date).ok_or("The due date needs a day, a month and a year.")?;
    if time.is_empty() {
        return Ok(Some(day));
    }
    let time = clock_time(time).ok_or("The due time must look like 09:30.")?;
    local_to_utc(&format!("{day}T{time}"), &super::model::zone())
        .map(Some)
        .ok_or_else(|| "That due time can't be read.".into())
}

struct Rule {
    recurrence: Option<CoreRecurrence>,
    unreadable: Option<String>,
}

fn rule_value(task: Option<&CoreTask>, values: &Values, has_due: bool) -> Result<Rule, String> {
    let untouched = task.filter(|task| Values::of(task).rule_fields() == values.rule_fields());
    // A rule the form did not change is kept whole, with all it cannot show.
    if let Some(task) = untouched.or(task.filter(|_| values.repeat < 0)) {
        if (task.recurrence.is_some() || task.unreadable_recurrence.is_some()) && !has_due {
            return Err("Set a due date to repeat a task.".into());
        }
        return Ok(Rule {
            recurrence: task.recurrence.clone(),
            unreadable: task.unreadable_recurrence.clone(),
        });
    }
    let (repeat, interval, weekdays, until) = values.rule_fields();
    let Some(Some(frequency)) = usize::try_from(repeat)
        .ok()
        .and_then(|index| FREQUENCIES.get(index))
    else {
        return Ok(Rule {
            recurrence: None,
            unreadable: None,
        });
    };
    let interval: u32 = interval
        .parse()
        .ok()
        .filter(|count| *count >= 1)
        .ok_or("Repeat every must be a whole number, 1 or more.")?;
    let until = if until.is_empty() {
        None
    } else {
        Some(full_day(until).ok_or("Repeat until needs a day, a month and a year.")?)
    };
    if !has_due {
        return Err("Set a due date to repeat a task.".into());
    }
    let mut rule = match task.and_then(|task| task.recurrence.as_ref()) {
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
    rule.weekdays = (0..7).filter(|day| weekdays[*day as usize]).collect();
    Ok(Rule {
        recurrence: Some(rule),
        unreadable: None,
    })
}

/// One open form. `task_id` is `None` for a task not made yet.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Editing {
    pub task_id: Option<String>,
    pub values: Values,
    opened_with: Values,
}

impl Editing {
    pub fn new(values: Values) -> Self {
        Self {
            task_id: None,
            opened_with: values.clone(),
            values,
        }
    }

    pub fn existing(task: &CoreTask) -> Self {
        let values = Values::of(task);
        Self {
            task_id: Some(task.id.clone()),
            opened_with: values.clone(),
            values,
        }
    }

    /// Whether leaving the form would lose something typed.
    pub fn dirty(&self) -> bool {
        self.values != self.opened_with
    }

    /// The draft to save, or the sentence to show when a field is not valid.
    /// `task` is the stored task being edited, as it is now. Fields the form
    /// cannot show are kept unless the person changed what holds them.
    pub fn finish(&self, task: Option<&CoreTask>) -> Result<CoreTaskDraft, String> {
        let values = &self.values;
        let title = values.title.trim();
        if title.is_empty() {
            return Err("Give the task a title.".into());
        }
        let due_kept = task.filter(|task| Values::of(task).due_fields() == values.due_fields());
        let due_date = match due_kept {
            Some(task) => task.due_date.clone(),
            None => due_value(values)?,
        };
        let priority = match task {
            Some(task) if values.priority == priority_index(task.priority) => task.priority,
            _ => u32::try_from(values.priority)
                .ok()
                .filter(|value| *value > 0),
        };
        let rule = rule_value(task, values, due_date.is_some())?;
        // The anchor holds only while both the rule and the date it counts from do.
        let anchor = task
            .filter(|task| due_kept.is_some() && task.recurrence == rule.recurrence)
            .and_then(|task| task.recurrence_anchor.clone());
        let draft = CoreTaskDraft {
            title: title.to_string(),
            notes: values.notes.trim_end().to_string(),
            due_date,
            priority,
            tags: normalize_tags(&values.tags),
            task_list_id: resolve_task_list_id(Some(values.list_id.clone())),
            parent_id: (!values.parent_id.is_empty()).then(|| values.parent_id.clone()),
            recurrence: rule.recurrence,
            unreadable_recurrence: rule.unreadable,
            recurrence_anchor: anchor,
            ..task.map(CoreTask::draft).unwrap_or_default()
        };
        let written = task_write(&draft, "2026-01-01T00:00:00.000Z").map_err(|e| e.to_string())?;
        if written.len() > MAX_PAYLOAD_BYTES {
            return Err("This task is too large to store. One task can hold about 8 MB.".into());
        }
        Ok(draft)
    }
}

/// The tasks the form's task could go under: open ones in the chosen list that
/// are not the task itself or below it, by title. The present parent stays in
/// even when it is done.
pub fn parent_candidates<'a>(editing: &Editing, tasks: &[&'a CoreTask]) -> Vec<&'a CoreTask> {
    let links: Vec<(String, Option<String>)> = tasks
        .iter()
        .map(|task| (task.id.clone(), task.parent_id.clone()))
        .collect();
    // The task and everything below it: moving under any of those would loop.
    let own_branch: HashSet<String> = editing
        .task_id
        .as_deref()
        .map(|id| subtree_ids(&links, id).into_iter().collect())
        .unwrap_or_default();
    let mut found: Vec<&CoreTask> = tasks
        .iter()
        .copied()
        .filter(|entry| {
            let present = entry.id == editing.values.parent_id;
            !own_branch.contains(&entry.id)
                && entry.task_list_id == editing.values.list_id
                && (!entry.done || present)
        })
        .collect();
    found.sort_by_cached_key(|task| (task.title.to_lowercase(), task.id.clone()));
    found
}

#[cfg(test)]
mod tests {
    use sealbook_core::task_parse;

    use super::*;

    fn task(json: serde_json::Value) -> CoreTask {
        task_parse("a", &json.to_string())
    }

    fn finish(task: &CoreTask, change: impl FnOnce(&mut Values)) -> Result<CoreTaskDraft, String> {
        let mut editing = Editing::existing(task);
        change(&mut editing.values);
        editing.finish(Some(task))
    }

    #[test]
    fn an_untouched_form_writes_the_task_back_unchanged() {
        let stored = task(serde_json::json!({
            "title": "Report", "notes": "n", "dueDate": "2026-11-26T09:30:15Z",
            "priority": 7, "tags": ["a", "b"], "parentId": "p",
            "recurrence": { "frequency": "weekly", "weekdays": [1, 4], "count": 3 },
            "recurrenceAnchor": "2026-11-19",
        }));
        assert_eq!(finish(&stored, |_| {}).unwrap(), stored.draft());
        assert!(!Editing::existing(&stored).dirty());
    }

    #[test]
    fn a_title_is_required() {
        let stored = task(serde_json::json!({ "title": "x" }));
        let refused = finish(&stored, |values| values.title = "  ".into());
        assert_eq!(refused.unwrap_err(), "Give the task a title.");
    }

    #[test]
    fn a_typed_time_is_stored_in_utc() {
        let stored = task(serde_json::json!({ "title": "x" }));
        let draft = finish(&stored, |values| {
            values.date = "2026-11-27".into();
            values.time = "9:05".into();
        })
        .unwrap();
        let due = draft.due_date.unwrap();
        assert!(due.ends_with(":00.000Z"), "{due}");
        assert_eq!(due_local(&due).as_deref(), Some("2026-11-27T09:05"));
    }

    #[test]
    fn a_partial_date_or_bad_time_is_refused() {
        let stored = task(serde_json::json!({ "title": "x" }));
        assert!(finish(&stored, |values| values.date = "2026-11".into()).is_err());
        let late = finish(&stored, |values| {
            values.date = "2026-11-27".into();
            values.time = "25:00".into();
        });
        assert!(late.is_err());
    }

    #[test]
    fn repeating_needs_a_due_date() {
        let stored = task(serde_json::json!({ "title": "x" }));
        let refused = finish(&stored, |values| values.repeat = 1);
        assert_eq!(refused.unwrap_err(), "Set a due date to repeat a task.");
    }

    #[test]
    fn weekdays_are_saved_for_a_weekly_rule_and_the_count_is_kept() {
        let stored = task(serde_json::json!({
            "title": "x", "dueDate": "2026-11-27",
            "recurrence": { "frequency": "weekly", "count": 4 },
            "recurrenceAnchor": "2026-11-20",
        }));
        let draft = finish(&stored, |values| {
            values.weekdays[4] = true;
            values.weekdays[1] = true;
        })
        .unwrap();
        let rule = draft.recurrence.unwrap();
        assert_eq!((rule.weekdays, rule.count), (vec![1, 4], Some(4)));
        // A changed rule counts from the due date again.
        assert_eq!(draft.recurrence_anchor, None);
    }

    #[test]
    fn changing_the_due_date_drops_the_anchor() {
        let stored = task(serde_json::json!({
            "title": "x", "dueDate": "2026-11-27",
            "recurrence": { "frequency": "daily" },
            "recurrenceAnchor": "2026-11-20",
        }));
        let kept = finish(&stored, |values| values.title = "y".into()).unwrap();
        assert_eq!(kept.recurrence_anchor.as_deref(), Some("2026-11-20"));
        let moved = finish(&stored, |values| values.date = "2026-11-28".into()).unwrap();
        assert_eq!(moved.recurrence_anchor, None);
    }

    #[test]
    fn a_rule_from_a_newer_build_is_left_alone() {
        let stored = task(serde_json::json!({
            "title": "x", "dueDate": "2026-11-27",
            "recurrence": { "frequency": "fortnightly" },
        }));
        assert_eq!(Values::of(&stored).repeat, -1);
        let draft = finish(&stored, |values| values.title = "y".into()).unwrap();
        assert_eq!(draft.unreadable_recurrence, stored.unreadable_recurrence);
    }

    #[test]
    fn parent_choices_leave_out_descendants_done_tasks_and_other_lists() {
        let make = |id: &str, extra: serde_json::Value| {
            let mut json = serde_json::json!({ "title": id });
            for (key, value) in extra.as_object().unwrap() {
                json[key] = value.clone();
            }
            task_parse(id, &json.to_string())
        };
        let tasks = [
            make("me", serde_json::json!({})),
            make("child", serde_json::json!({ "parentId": "me" })),
            make("done", serde_json::json!({ "done": true })),
            make("away", serde_json::json!({ "taskListId": "w" })),
            make("ok", serde_json::json!({})),
        ];
        let refs: Vec<&CoreTask> = tasks.iter().collect();
        let found: Vec<&str> = parent_candidates(&Editing::existing(&tasks[0]), &refs)
            .iter()
            .map(|task| task.id.as_str())
            .collect();
        assert_eq!(found, ["ok"]);
    }
}
