//! Puts a tasks [`Snapshot`] on the screen through keyed models, so completing
//! one task redraws one row.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::form::Values;
use super::model::{DetailData, ListData, RowData, RowKind, Snapshot};
use crate::app::keyed_model::KeyedModel;
use crate::bookmarks::bridge::tone;
use crate::{
    AppWindow, Choice, TaskDetailData, TaskForm, TaskListItem, TaskRow, TaskSubtask, TasksBridge,
    TrashRow,
};

/// The row heights `task-row.slint` draws, for scrolling a row into view.
pub fn row_height(kind: RowKind) -> f32 {
    match kind {
        RowKind::Task => 52.0,
        RowKind::Header => 34.0,
        RowKind::Note | RowKind::More => 36.0,
    }
}

fn list_of<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn shared(items: &[String]) -> ModelRc<SharedString> {
    list_of(items.iter().map(SharedString::from).collect())
}

fn colour(hex: &str, dark: bool) -> slint::Color {
    if hex.is_empty() {
        Default::default()
    } else {
        tone(hex, dark)
    }
}

fn row(row: &RowData, picked: &HashSet<String>, dark: bool) -> TaskRow {
    TaskRow {
        kind: match row.kind {
            RowKind::Task => 0,
            RowKind::Header => 1,
            RowKind::Note => 2,
            RowKind::More => 3,
        },
        id: row.id.as_str().into(),
        title: row.title.as_str().into(),
        due: row.due.as_str().into(),
        overdue: row.overdue,
        done: row.done,
        depth: row.depth,
        list_name: row.list_name.as_str().into(),
        list_tone: colour(&row.list_tone, dark),
        parent_title: row.parent_title.as_str().into(),
        priority: row.priority,
        repeats: row.repeats,
        subtasks: row.subtasks.as_str().into(),
        tags: row.tags.as_str().into(),
        has_children: row.has_children,
        expanded: row.expanded,
        picked: picked.contains(&row.id),
        foldable: row.foldable,
        addable: row.addable,
    }
}

fn list_item(list: &ListData, dark: bool) -> TaskListItem {
    TaskListItem {
        id: list.id.as_str().into(),
        name: list.name.as_str().into(),
        open_count: list.open_count,
        depth: list.depth,
        hidden_from_all: list.hidden_from_all,
        tone: colour(&list.tone, dark),
    }
}

/// A list as a menu choice, indented under its parent.
pub fn list_choice(list: &ListData, current: &str, dark: bool) -> Choice {
    Choice {
        key: list.id.as_str().into(),
        label: list.name.as_str().into(),
        tone: colour(&list.tone, dark),
        has_tone: true,
        depth: list.depth,
        current: list.id == current,
        ..Default::default()
    }
}

pub fn form_values(form: &TaskForm) -> Values {
    let mut weekdays = [false; 7];
    for (slot, ticked) in weekdays.iter_mut().zip(form.weekdays.iter()) {
        *slot = ticked;
    }
    Values {
        title: form.title.to_string(),
        list_id: form.list_id.to_string(),
        parent_id: form.parent_id.to_string(),
        date: form.date.to_string(),
        time: form.time.to_string(),
        priority: form.priority,
        repeat: form.repeat,
        interval: form.interval.to_string(),
        weekdays,
        until: form.until.to_string(),
        tags: form.tags.iter().map(|tag| tag.to_string()).collect(),
        notes: form.notes.to_string(),
    }
}

pub fn form_of(values: &Values) -> TaskForm {
    TaskForm {
        title: values.title.as_str().into(),
        list_id: values.list_id.as_str().into(),
        parent_id: values.parent_id.as_str().into(),
        date: values.date.as_str().into(),
        time: values.time.as_str().into(),
        priority: values.priority,
        repeat: values.repeat,
        interval: values.interval.as_str().into(),
        weekdays: list_of(values.weekdays.to_vec()),
        until: values.until.as_str().into(),
        tags: shared(&values.tags),
        notes: values.notes.as_str().into(),
    }
}

fn detail_data(detail: &DetailData, dark: bool) -> TaskDetailData {
    TaskDetailData {
        id: detail.id.as_str().into(),
        title: detail.title.as_str().into(),
        done: detail.done,
        list_name: detail.list_name.as_str().into(),
        list_tone: colour(&detail.list_tone, dark),
        due_label: detail.due_label.as_str().into(),
        overdue: detail.overdue,
        parent_id: detail.parent_id.as_str().into(),
        parent_title: detail.parent_title.as_str().into(),
        due_long: detail.due_long.as_str().into(),
        priority: detail.priority,
        repeats: detail.repeats.as_str().into(),
        tags: shared(&detail.tags),
        completed: detail.completed.as_str().into(),
        notes: detail.notes.as_str().into(),
        subtasks: list_of(
            detail
                .subtasks
                .iter()
                .map(|child| TaskSubtask {
                    id: child.id.as_str().into(),
                    title: child.title.as_str().into(),
                    due: child.due.as_str().into(),
                    overdue: child.overdue,
                    done: child.done,
                })
                .collect(),
        ),
        subtasks_done: detail.subtasks_done,
        history: shared(&detail.history),
        added: detail.added.as_str().into(),
        changed_at: detail.changed.as_str().into(),
    }
}

pub struct TasksView {
    rows: KeyedModel<TaskRow, SharedString>,
    lists: KeyedModel<TaskListItem, SharedString>,
    archived: KeyedModel<TaskListItem, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
    shown_detail: Option<(DetailData, bool)>,
    /// Every tag in use, which the form's tag field suggests from.
    pub known_tags: Rc<RefCell<Vec<String>>>,
}

impl TasksView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            lists: KeyedModel::new(|list| list.id.clone()),
            archived: KeyedModel::new(|list| list.id.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
            shown_detail: None,
            known_tags: Default::default(),
        };
        let bridge = ui.global::<TasksBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_lists(view.lists.model());
        bridge.set_archived_lists(view.archived.model());
        bridge.set_trash(view.trash.model());
        view
    }

    pub fn show(
        &mut self,
        ui: &AppWindow,
        view_key: &str,
        snapshot: &Snapshot,
        picked: &HashSet<String>,
        dark: bool,
    ) {
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|entry| row(entry, picked, dark))
                .collect(),
        );
        self.lists.apply(
            snapshot
                .lists
                .iter()
                .map(|list| list_item(list, dark))
                .collect(),
        );
        self.archived.apply(
            snapshot
                .archived_lists
                .iter()
                .map(|list| list_item(list, dark))
                .collect(),
        );
        self.trash
            .apply(snapshot.trash.iter().map(Into::into).collect());
        let bridge = ui.global::<TasksBridge>();
        bridge.set_trash_count(snapshot.trash.len() as i32);
        bridge.set_shown_count(snapshot.shown_count);
        bridge.set_list_archived(snapshot.list_archived);
        bridge.set_view_key(view_key.into());
        bridge.set_title(snapshot.title.as_str().into());
        bridge.set_open_count(snapshot.open_count);
        bridge.set_completed_count(snapshot.completed_count);
        bridge.set_overdue_count(snapshot.overdue_count);
        bridge.set_empty_title(snapshot.empty_title.as_str().into());
        bridge.set_empty_detail(snapshot.empty_detail.as_str().into());
        bridge.set_tag(snapshot.tag.as_str().into());
        bridge.set_tag_choices(list_of(
            snapshot
                .tags
                .iter()
                .map(|(tag, count)| Choice {
                    key: tag.as_str().into(),
                    label: format!("#{tag}").into(),
                    detail: count.to_string().into(),
                    current: *tag == snapshot.tag,
                    ..Default::default()
                })
                .collect(),
        ));
        bridge.set_selected_count(picked.len() as i32);
        bridge.set_listed_count(
            snapshot
                .rows
                .iter()
                .filter(|row| row.kind == RowKind::Task)
                .count() as i32,
        );
    }

    /// Drops what was drawn, so the next account starts with a fresh pane.
    pub fn forget_detail(&mut self) {
        self.shown_detail = None;
    }

    /// The read view, redrawn only when what it shows changes so its scroll holds.
    pub fn show_detail(&mut self, ui: &AppWindow, detail: Option<&DetailData>, dark: bool) {
        let bridge = ui.global::<TasksBridge>();
        let Some(detail) = detail else {
            bridge.set_selected_id("".into());
            return;
        };
        bridge.set_selected_id(detail.id.as_str().into());
        let next = (detail.clone(), dark);
        if self.shown_detail.as_ref() != Some(&next) {
            bridge.set_detail(detail_data(detail, dark));
            self.shown_detail = Some(next);
        }
    }
}
