//! Puts a tasks [`Snapshot`] on the screen through keyed models, so completing
//! one task redraws one row.

use slint::{ComponentHandle, SharedString};

use super::model::{DetailData, Snapshot};
use crate::app::keyed_model::KeyedModel;
use crate::{AppWindow, MenuItem, TaskForm, TaskListItem, TaskRow, TasksBridge, TrashRow};

pub struct TasksView {
    rows: KeyedModel<TaskRow, SharedString>,
    lists: KeyedModel<TaskListItem, SharedString>,
    archived: KeyedModel<TaskListItem, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
}

impl TasksView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            rows: KeyedModel::new(|row| row.id.clone()),
            lists: KeyedModel::new(|list| list.id.clone()),
            archived: KeyedModel::new(|list| list.id.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
        };
        let bridge = ui.global::<TasksBridge>();
        bridge.set_rows(view.rows.model());
        bridge.set_lists(view.lists.model());
        bridge.set_archived_lists(view.archived.model());
        bridge.set_trash(view.trash.model());
        view
    }

    pub fn show(&mut self, ui: &AppWindow, view_key: &str, snapshot: &Snapshot) {
        self.rows.apply(
            snapshot
                .rows
                .iter()
                .map(|row| TaskRow {
                    id: row.id.as_str().into(),
                    title: row.title.as_str().into(),
                    due: row.due.as_str().into(),
                    overdue: row.overdue,
                    done: row.done,
                    depth: row.depth,
                    list_name: row.list_name.as_str().into(),
                    header: row.header,
                })
                .collect(),
        );
        self.lists.apply(
            snapshot
                .lists
                .iter()
                .map(|list| TaskListItem {
                    id: list.id.as_str().into(),
                    name: list.name.as_str().into(),
                    open_count: list.open_count,
                    depth: list.depth,
                    hidden_from_all: list.hidden_from_all,
                })
                .collect(),
        );
        self.archived.apply(
            snapshot
                .archived_lists
                .iter()
                .map(|list| TaskListItem {
                    id: list.id.as_str().into(),
                    name: list.name.as_str().into(),
                    open_count: list.open_count,
                    depth: list.depth,
                    hidden_from_all: list.hidden_from_all,
                })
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
        bridge.set_empty_text(snapshot.empty_text.as_str().into());
        bridge.set_list_editable(snapshot.list_editable);
        bridge.set_list_name(snapshot.list_name.as_str().into());
        let choices: Vec<MenuItem> = snapshot
            .lists
            .iter()
            .map(|list| MenuItem {
                label: format!("{}{}", "  ".repeat(list.depth as usize), list.name).into(),
                danger: false,
                ..Default::default()
            })
            .collect();
        bridge.set_list_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
    }

    /// Opens the pane on `detail`, or closes it on `None`. Reloading the fields
    /// only when asked keeps a sync from overwriting what is being typed.
    pub fn show_detail(&self, ui: &AppWindow, detail: Option<&DetailData>, reload: bool) {
        let bridge = ui.global::<TasksBridge>();
        let Some(detail) = detail else {
            bridge.set_selected_id("".into());
            return;
        };
        bridge.set_selected_id(detail.id.as_str().into());
        bridge.set_detail_parent(detail.parent_title.as_str().into());
        bridge.set_detail_repeats(detail.repeats.as_str().into());
        bridge.set_detail_subtasks(detail.subtask_count);
        let mut choices = vec![MenuItem {
            label: "No parent".into(),
            danger: false,
            ..Default::default()
        }];
        choices.extend(detail.parent_candidates.iter().map(|(_, title)| MenuItem {
            label: title.as_str().into(),
            danger: false,
            ..Default::default()
        }));
        bridge.set_parent_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
        if reload {
            bridge.set_detail_error("".into());
            bridge.set_detail_list_name(detail.list_name.as_str().into());
            bridge.set_detail(TaskForm {
                id: detail.id.as_str().into(),
                title: detail.title.as_str().into(),
                notes: detail.notes.as_str().into(),
                due: detail.due.as_str().into(),
                priority: detail.priority,
                tags: detail.tags.as_str().into(),
                list_id: detail.list_id.as_str().into(),
                repeat: detail.repeat,
                interval: detail.interval.as_str().into(),
                until: detail.until.as_str().into(),
            });
            bridge.set_detail_revision(bridge.get_detail_revision() + 1);
        }
    }
}
