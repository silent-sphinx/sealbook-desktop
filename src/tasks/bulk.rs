//! Ticking several tasks and acting on them at once, after the web's
//! `taskBulk.ts`.

use std::collections::{HashMap, HashSet};

use jiff::tz::TimeZone;
use sealbook_core::{resolve_task_list_id, task_relist_plan, task_reopen, CoreTask, CoreTaskDraft};

use super::model::complete_writes;
use crate::app::menu::{Section, Tone};

/// The ticked rows, and the one a Shift click extends from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub picked: HashSet<String>,
    anchor: Option<String>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// A press that ticks. With nothing ticked, the open task is where the
    /// selection starts: Shift takes the run to the pressed row, Ctrl/Cmd the two.
    pub fn press(&mut self, listed: &[String], open: Option<&str>, id: &str, shift: bool) {
        let starting = self.picked.is_empty();
        if starting {
            self.anchor = open
                .filter(|open| *open != id && listed.iter().any(|row| row == open))
                .map(str::to_string);
            if let Some(open) = &self.anchor {
                self.picked.insert(open.clone());
            }
        }
        let at = |wanted: &str| listed.iter().position(|row| row == wanted);
        let range = self
            .anchor
            .as_deref()
            .filter(|_| shift)
            .and_then(|anchor| Some((at(anchor)?, at(id)?)));
        match range {
            Some((from, to)) => {
                let run = from.min(to)..=from.max(to);
                self.picked.extend(listed[run].iter().cloned());
            }
            None => {
                if !self.picked.remove(id) {
                    self.picked.insert(id.to_string());
                }
                self.anchor = Some(id.to_string());
            }
        }
    }

    /// Ticks every row, or unticks them when they all are.
    pub fn toggle_all(&mut self, listed: &[String]) {
        if !listed.is_empty() && listed.iter().all(|id| self.picked.contains(id)) {
            self.clear();
        } else {
            self.picked = listed.iter().cloned().collect();
        }
    }

    /// Unticks rows that have left the view.
    pub fn keep(&mut self, listed: &[String]) {
        let present: HashSet<&String> = listed.iter().collect();
        self.picked.retain(|id| present.contains(id));
        if self.picked.is_empty() {
            self.anchor = None;
        }
    }

    /// The ticked ids in the order they are listed.
    pub fn ordered(&self, listed: &[String]) -> Vec<String> {
        listed
            .iter()
            .filter(|id| self.picked.contains(*id))
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BulkEdit {
    Complete,
    Reopen,
    /// A day as `YYYY-MM-DD`, or `None` to clear it.
    Due(Option<String>),
    MoveTo(String),
}

/// How many of the picked tasks a newer version of Sealbook saved. A bulk edit
/// leaves those alone.
pub fn unwritable<'a>(picked: impl IntoIterator<Item = &'a CoreTask>) -> usize {
    picked.into_iter().filter(|task| !task.readable).count()
}

pub fn skipped_note(skipped: usize) -> String {
    let noun = if skipped == 1 { "task" } else { "tasks" };
    format!("{skipped} {noun} left alone: written by a newer version of Sealbook.")
}

fn has_picked_ancestor(
    task: &CoreTask,
    by_id: &HashMap<&str, &CoreTask>,
    picked: &HashSet<&str>,
) -> bool {
    let mut seen = HashSet::new();
    let mut next = task.parent_id.as_deref();
    while let Some(id) = next.filter(|id| seen.insert(*id)) {
        if picked.contains(id) {
            return true;
        }
        next = by_id.get(id).and_then(|parent| parent.parent_id.as_deref());
    }
    false
}

/// The picked tasks that are not below another picked one, which is what a move
/// or a delete acts on: the rest go with them.
pub fn outermost(all: &[CoreTask], ids: &[String]) -> Vec<String> {
    let by_id: HashMap<&str, &CoreTask> = all.iter().map(|task| (task.id.as_str(), task)).collect();
    let picked: HashSet<&str> = ids.iter().map(String::as_str).collect();
    ids.iter()
        .filter(|id| {
            by_id
                .get(id.as_str())
                .is_some_and(|task| !has_picked_ancestor(task, &by_id, &picked))
        })
        .cloned()
        .collect()
}

pub fn plan(
    all: &[CoreTask],
    ids: &[String],
    edit: &BulkEdit,
    now: &str,
    zone: &TimeZone,
) -> Vec<(String, CoreTaskDraft)> {
    let by_id: HashMap<&str, &CoreTask> = all.iter().map(|task| (task.id.as_str(), task)).collect();
    let readable: Vec<&CoreTask> = ids
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .filter(|task| task.readable)
        .collect();
    let mut writes: Vec<(String, CoreTaskDraft)> = Vec::new();
    match edit {
        BulkEdit::Complete => {
            let own: HashSet<&str> = readable.iter().map(|task| task.id.as_str()).collect();
            for task in readable.iter().filter(|task| !task.done) {
                let mut ticked = complete_writes(task, all, now, zone).into_iter();
                writes.extend(ticked.next());
                // A subtask a roll reopens is only written when it is not itself picked.
                writes.extend(ticked.filter(|(id, _)| !own.contains(id.as_str())));
            }
        }
        BulkEdit::Reopen => writes.extend(
            readable
                .iter()
                .filter(|task| task.done)
                .map(|task| (task.id.clone(), task_reopen(task))),
        ),
        BulkEdit::Due(day) => writes.extend(readable.iter().map(|task| {
            let draft = CoreTaskDraft {
                due_date: day.clone(),
                ..task.draft()
            };
            (task.id.clone(), draft)
        })),
        BulkEdit::MoveTo(target) => {
            let target = resolve_task_list_id(Some(target.clone()));
            let moving: Vec<String> = readable
                .iter()
                .filter(|task| task.task_list_id != target)
                .map(|task| task.id.clone())
                .collect();
            for id in outermost(all, &moving) {
                let task = by_id[id.as_str()];
                writes.push((
                    id.clone(),
                    CoreTaskDraft {
                        task_list_id: target.clone(),
                        parent_id: None,
                        ..task.draft()
                    },
                ));
                writes.extend(
                    task_relist_plan(all, &id, &target)
                        .tasks
                        .into_iter()
                        .map(|write| (write.id, write.draft)),
                );
            }
        }
    }
    writes
}

/// What a task row's right-click menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Edit,
    AddSubtask,
    Select,
    Delete,
    Complete,
    Reopen,
    ClearDue,
    DeletePicked,
}

impl RowAction {
    pub fn tone(self) -> Tone {
        match self {
            Self::Delete | Self::DeletePicked => Tone::Danger,
            _ => Tone::Plain,
        }
    }

    pub fn section(self) -> Section {
        match self {
            Self::Edit | Self::AddSubtask => Section::Create,
            Self::Delete | Self::DeletePicked => Section::Remove,
            _ => Section::Change,
        }
    }
}

fn tasks_word(count: usize) -> String {
    if count == 1 {
        "1 task".into()
    } else {
        format!("{count} tasks")
    }
}

/// The bulk bar's More entries for the picked tasks.
pub fn more_actions(picked: &[&CoreTask]) -> Vec<(RowAction, String)> {
    let open = picked.iter().filter(|task| !task.done).count();
    let done = picked.len() - open;
    let mut actions = Vec::new();
    if open > 0 {
        actions.push((
            RowAction::Complete,
            format!("Complete {}", tasks_word(open)),
        ));
    }
    if done > 0 {
        actions.push((RowAction::Reopen, format!("Reopen {}", tasks_word(done))));
    }
    if picked.iter().any(|task| task.due_date.is_some()) {
        actions.push((RowAction::ClearDue, "Clear due date".into()));
    }
    actions
}

/// A ticked row's menu, with several ticked, acts on them all.
pub fn row_actions(picked: &[&CoreTask], on_picked: bool) -> Vec<(RowAction, String)> {
    if on_picked && picked.len() > 1 {
        let mut actions = more_actions(picked);
        actions.push((
            RowAction::DeletePicked,
            format!("Delete {}", tasks_word(picked.len())),
        ));
        return actions;
    }
    vec![
        (RowAction::Edit, "Edit task".into()),
        (RowAction::AddSubtask, "Add subtask".into()),
        (RowAction::Select, "Select task".into()),
        (RowAction::Delete, "Delete task".into()),
    ]
}

#[cfg(test)]
mod tests {
    use sealbook_core::task_parse;

    use super::*;

    const NOW: &str = "2026-11-25T10:00:00.000Z";

    fn task(id: &str, extra: serde_json::Value) -> CoreTask {
        let mut json = serde_json::json!({ "title": id });
        for (key, value) in extra.as_object().unwrap() {
            json[key] = value.clone();
        }
        task_parse(id, &json.to_string())
    }

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn run(all: &[CoreTask], picked: &[&str], edit: BulkEdit) -> Vec<(String, CoreTaskDraft)> {
        plan(all, &ids(picked), &edit, NOW, &TimeZone::UTC)
    }

    fn written(writes: &[(String, CoreTaskDraft)]) -> Vec<&str> {
        writes.iter().map(|(id, _)| id.as_str()).collect()
    }

    #[test]
    fn completing_leaves_done_tasks_and_does_not_reopen_a_picked_subtask() {
        let all = [
            task(
                "weekly",
                serde_json::json!({
                    "dueDate": "2026-11-25", "recurrence": { "frequency": "weekly" },
                }),
            ),
            task(
                "picked",
                serde_json::json!({ "parentId": "weekly", "done": true }),
            ),
            task(
                "other",
                serde_json::json!({ "parentId": "weekly", "done": true }),
            ),
        ];
        let plan = run(&all, &["weekly", "picked"], BulkEdit::Complete);
        assert_eq!(written(&plan), ["weekly", "other"]);
        assert!(!plan[1].1.done);
    }

    #[test]
    fn reopening_touches_only_done_tasks() {
        let all = [
            task("a", serde_json::json!({ "done": true })),
            task("b", serde_json::json!({})),
        ];
        assert_eq!(written(&run(&all, &["a", "b"], BulkEdit::Reopen)), ["a"]);
    }

    #[test]
    fn a_due_change_leaves_the_rest_of_the_task() {
        let all = [task(
            "a",
            serde_json::json!({
                "dueDate": "2026-11-25", "recurrence": { "frequency": "daily" },
            }),
        )];
        let plan = run(&all, &["a"], BulkEdit::Due(None));
        assert_eq!(plan[0].1.due_date, None);
        assert_eq!(plan[0].1.recurrence, all[0].recurrence);
    }

    #[test]
    fn a_move_takes_subtrees_once_and_lifts_the_moved_task() {
        let all = [
            task("p", serde_json::json!({ "parentId": "root" })),
            task("c", serde_json::json!({ "parentId": "p" })),
            task("root", serde_json::json!({})),
            task("there", serde_json::json!({ "taskListId": "w" })),
        ];
        let plan = run(&all, &["p", "c", "there"], BulkEdit::MoveTo("w".into()));
        assert_eq!(written(&plan), ["p", "c"]);
        assert_eq!(plan[0].1.parent_id, None);
        assert_eq!(plan[1].1.parent_id.as_deref(), Some("p"));
        assert!(plan.iter().all(|(_, draft)| draft.task_list_id == "w"));
    }

    #[test]
    fn a_task_from_a_newer_version_is_left_alone() {
        let all = [task("a", serde_json::json!({ "version": "99.0" }))];
        let plan = run(&all, &["a"], BulkEdit::Complete);
        assert_eq!((plan.len(), unwritable(&all)), (0, 1));
    }

    #[test]
    fn a_delete_takes_only_the_outermost_picked_tasks() {
        let all = [
            task("p", serde_json::json!({})),
            task("c", serde_json::json!({ "parentId": "p" })),
            task("g", serde_json::json!({ "parentId": "c" })),
        ];
        assert_eq!(outermost(&all, &ids(&["g", "p"])), ids(&["p"]));
    }

    #[test]
    fn a_selection_starts_from_the_open_task() {
        let listed = ids(&["a", "b", "c", "d"]);
        let mut run = Selection::default();
        run.press(&listed, Some("a"), "c", true);
        assert_eq!(run.ordered(&listed), ids(&["a", "b", "c"]));
        let mut pair = Selection::default();
        pair.press(&listed, Some("a"), "c", false);
        assert_eq!(pair.ordered(&listed), ids(&["a", "c"]));
        pair.press(&listed, Some("a"), "d", true);
        assert_eq!(pair.ordered(&listed), ids(&["a", "c", "d"]));
    }

    #[test]
    fn select_all_toggles_and_hidden_rows_drop_out() {
        let listed = ids(&["a", "b"]);
        let mut selection = Selection::default();
        selection.toggle_all(&listed);
        assert_eq!(selection.picked.len(), 2);
        selection.keep(&ids(&["b"]));
        assert_eq!(selection.ordered(&listed), ids(&["b"]));
        selection.toggle_all(&ids(&["b"]));
        assert!(selection.is_empty());
    }

    #[test]
    fn a_menu_on_several_picked_rows_acts_on_them_all() {
        let (open, done) = (
            task("a", serde_json::json!({})),
            task("b", serde_json::json!({ "done": true })),
        );
        let labels: Vec<String> = row_actions(&[&open, &done], true)
            .into_iter()
            .map(|(_, label)| label)
            .collect();
        assert_eq!(
            labels,
            ["Complete 1 task", "Reopen 1 task", "Delete 2 tasks"]
        );
        assert_eq!(row_actions(&[&open, &done], false).len(), 4);
    }
}
