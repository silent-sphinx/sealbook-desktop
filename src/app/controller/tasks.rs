//! The Tasks screen's half of the controller: what it shows and the writes its
//! actions make.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use jiff::tz::TimeZone;
use sealbook_core::{
    default_task_list_id, task_import, task_list_move_plan, task_move_plan, task_relist_plan,
    task_reopen, CoreTask, CoreTaskDraft, CoreTaskImport, CoreTaskList, CoreTaskListDraft,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::trash;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::bookmarks::colour_palette;
use super::{report, toast, toast_with_action, with_controller, Controller, Shared, Source};
use crate::app::menu::sectioned;
use crate::app::trash_list;
use crate::bookmarks::model as tags;
use crate::tasks::bridge::{form_of, form_values, list_choice, row_height};
use crate::tasks::bulk::{self, BulkEdit, RowAction, Selection};
use crate::tasks::form::{parent_candidates, Editing, Values, WEEKLY};
use crate::tasks::model::{self, ListAction, RowData, RowKind, Showing, TaskView};
use crate::{AppWindow, Choice, MenuItem, ShellBridge, TasksBridge};

/// The sidebar field naming a list: the one renamed, or the parent of a new one.
#[derive(Default)]
struct Naming {
    renaming: String,
    adding_under: String,
}

/// Where the person asked to go while a form held something unsaved.
#[derive(Clone)]
enum Leave {
    View(TaskView),
    Home,
    Open(String),
    Focus(String),
    New(Box<Values>),
    Close,
}

/// What the open confirmation would do.
enum Pending {
    Purge(Vec<String>),
    TrashList(String),
    TrashTasks(Vec<String>),
    Discard(Leave),
}

#[derive(Default)]
enum Pane {
    #[default]
    Closed,
    Open {
        id: String,
        /// Whether the vault has shown the task yet: one just made arrives a
        /// moment after the pane asks for it, and must not close it.
        seen: bool,
    },
    Form(Box<Editing>),
}

#[derive(Default)]
pub(super) struct TaskState {
    showing: Showing,
    selection: Selection,
    /// The ids of the task rows on screen, in order.
    listed: Vec<String>,
    rows: Vec<RowData>,
    pane: Pane,
    saving: bool,
    pending: Option<Pending>,
    naming: Naming,
    colouring: Option<String>,
    moving_list: Option<String>,
    /// The drafts that take back the last repeating task ticked.
    undo: Vec<(String, CoreTaskDraft)>,
    /// A task to scroll to once its row is listed.
    reveal: Option<String>,
}

/// What the Tasks screen reads, from the vault or the demo account.
struct TaskData<'a> {
    tasks: Vec<&'a CoreTask>,
    lists: Vec<&'a CoreTaskList>,
    hidden: HashSet<String>,
}

impl<'a> TaskData<'a> {
    fn kept(&self) -> Vec<&'a CoreTask> {
        self.tasks
            .iter()
            .copied()
            .filter(|task| !self.hidden.contains(&task.id))
            .collect()
    }

    fn owned(&self) -> Vec<CoreTask> {
        self.kept().into_iter().cloned().collect()
    }

    fn task(&self, id: &str) -> Option<&'a CoreTask> {
        self.tasks
            .iter()
            .copied()
            .find(|task| task.id == id && !self.hidden.contains(&task.id))
    }

    fn list(&self, id: &str) -> Option<&'a CoreTaskList> {
        self.lists.iter().copied().find(|list| list.id == id)
    }
}

impl Source {
    fn task_data(&self) -> TaskData<'_> {
        match self {
            Source::Demo(data) => TaskData {
                tasks: data.tasks.iter().collect(),
                lists: data.task_lists.iter().collect(),
                hidden: HashSet::new(),
            },
            Source::Live(vault) => TaskData {
                tasks: vault.tasks().collect(),
                lists: vault.task_lists().collect(),
                hidden: trash::hidden(vault),
            },
        }
    }
}

fn now_local() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M").to_string()
}

fn menu_model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// Runs `apply` once the controller is free again: a write can report from
/// inside the call that made it.
fn later(apply: impl FnOnce(&mut Controller) + 'static) {
    slint::Timer::single_shot(Duration::ZERO, move || with_controller(apply));
}

/// Largest import file read, as the web's.
pub(super) const MAX_IMPORT_BYTES: usize = 32 * 1024 * 1024;

impl Controller {
    fn with_tasks(&self, apply: impl FnOnce(TasksBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(ui.global::<TasksBridge>());
        }
    }

    pub(super) fn refresh_tasks(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let now = now_local();
        let data = self.source.task_data();
        let state = &mut self.task_state;
        // The list being viewed may have been trashed on another device.
        if let TaskView::List(id) = &state.showing.view {
            if data.hidden.contains(id) {
                state.showing.view = TaskView::All;
            }
        }
        let mut snapshot =
            model::build(&data.tasks, &data.lists, &data.hidden, &state.showing, &now);
        if let Source::Live(vault) = &self.source {
            let roots = trash::roots(vault, jiff::Timestamp::now().as_second());
            snapshot.trash = model::trash_rows(&roots, &data.tasks, &data.lists);
        }
        if state.showing.view == TaskView::Trash {
            snapshot.shown_count = snapshot.trash.len() as i32;
        }
        if snapshot.tag.is_empty() {
            state.showing.tag = None;
        }
        *self.tasks.known_tags.borrow_mut() = model::tag_counts(data.tasks.iter().copied())
            .into_iter()
            .map(|(tag, _)| tag)
            .collect();
        state.listed = snapshot
            .rows
            .iter()
            .filter(|row| row.kind == RowKind::Task)
            .map(|row| row.id.clone())
            .collect();
        state.selection.keep(&state.listed);

        let mut detail = None;
        match &mut state.pane {
            Pane::Open { id, seen } => match data.task(id) {
                Some(task) => {
                    *seen = true;
                    detail = Some(model::detail(task, &data.kept(), &data.lists, &now));
                }
                // A task trashed or purged elsewhere closes its pane.
                None if *seen => state.pane = Pane::Closed,
                None => {}
            },
            Pane::Form(editing) => {
                if editing
                    .task_id
                    .as_deref()
                    .is_some_and(|id| data.task(id).is_none())
                {
                    state.pane = Pane::Closed;
                }
            }
            Pane::Closed => {}
        }

        self.tasks.show(
            &ui,
            &state.showing.view.key(),
            &snapshot,
            &state.selection.picked,
            self.dark,
        );
        self.tasks.show_detail(&ui, detail.as_ref(), self.dark);

        let bridge = ui.global::<TasksBridge>();
        bridge.set_pane(match state.pane {
            Pane::Closed => 0,
            Pane::Open { .. } if detail.is_some() => 1,
            Pane::Open { .. } => 0,
            Pane::Form(_) => 2,
        });
        bridge.set_renaming_id(state.naming.renaming.as_str().into());
        bridge.set_adding_under(state.naming.adding_under.as_str().into());

        let picked: Vec<&CoreTask> = state
            .selection
            .ordered(&state.listed)
            .iter()
            .filter_map(|id| data.task(id))
            .collect();
        bridge.set_bulk_more(menu_model(
            bulk::more_actions(&picked)
                .into_iter()
                .map(|(_, label)| MenuItem {
                    label: label.into(),
                    ..Default::default()
                })
                .collect(),
        ));
        bridge.set_move_choices(menu_model(
            snapshot
                .lists
                .iter()
                .map(|list| list_choice(list, "", self.dark))
                .collect(),
        ));

        state.rows = snapshot.rows;
        drop(data);
        self.show_form_choices();
        self.reveal_task();
    }

    /// Scrolls to the task waiting to be shown, once it has a row.
    fn reveal_task(&mut self) {
        let Some(id) = self.task_state.reveal.clone() else {
            return;
        };
        let mut offset = 0.0;
        for row in &self.task_state.rows {
            if row.id == id {
                self.task_state.reveal = None;
                self.with_tasks(|bridge| {
                    bridge.set_reveal_offset(offset);
                    bridge.set_reveal_request(bridge.get_reveal_request() + 1);
                });
                return;
            }
            offset += row_height(row.kind);
        }
    }

    /// The form's list and parent menus, which follow the vault and the list chosen.
    fn show_form_choices(&self) {
        let Pane::Form(editing) = &self.task_state.pane else {
            return;
        };
        let data = self.source.task_data();
        let no_one = HashMap::new();
        let lists = model::list_rows(&data.lists, &data.hidden, &no_one);
        let current = &editing.values.list_id;
        let list_label = data.list(current).map_or_else(
            || sealbook_core::DEFAULT_TASK_LIST_NAME.to_string(),
            |list| list.name.clone(),
        );
        let list_choices: Vec<Choice> = lists
            .iter()
            .map(|list| list_choice(list, current, self.dark))
            .collect();
        let kept = data.kept();
        let candidates = parent_candidates(editing, &kept);
        let parent = &editing.values.parent_id;
        let parent_label = data
            .task(parent)
            .map_or_else(|| "No parent".to_string(), |task| task.title.clone());
        let mut parents = vec![Choice {
            label: "No parent".into(),
            current: parent.is_empty(),
            ..Default::default()
        }];
        parents.extend(candidates.iter().map(|task| Choice {
            key: task.id.as_str().into(),
            label: task.title.as_str().into(),
            current: task.id == *parent,
            ..Default::default()
        }));
        let (is_new, saving) = (editing.task_id.is_none(), self.task_state.saving);
        self.with_tasks(|bridge| {
            bridge.set_form_is_new(is_new);
            bridge.set_form_saving(saving);
            bridge.set_form_list_label(list_label.into());
            bridge.set_form_parent_label(parent_label.into());
            bridge.set_form_lists(menu_model(list_choices));
            bridge.set_form_parents(menu_model(parents));
        });
    }

    /// The open form, when it holds something typed that was not saved.
    pub(super) fn unsaved_task_form(&self) -> Option<Editing> {
        match &self.task_state.pane {
            Pane::Form(editing) if editing.dirty() => Some((**editing).clone()),
            _ => None,
        }
    }

    /// Opens a form kept from an earlier session, unless the task it edits is
    /// gone or another form is open. Whether it opened.
    pub(super) fn restore_task_form(&mut self, editing: Editing) -> bool {
        if matches!(self.task_state.pane, Pane::Form(_)) {
            return false;
        }
        if let Some(id) = &editing.task_id {
            if self.source.task_data().task(id).is_none() {
                return false;
            }
        }
        self.open_form(editing);
        true
    }

    /// Opens the form on `editing`, rebuilding its fields.
    fn open_form(&mut self, editing: Editing) {
        let form = form_of(&editing.values);
        self.task_state.pane = Pane::Form(Box::new(editing));
        self.task_state.saving = false;
        self.with_tasks(|bridge| {
            bridge.set_form(form);
            bridge.set_form_error("".into());
            bridge.set_tag_typed("".into());
            bridge.set_form_revision(bridge.get_form_revision() + 1);
        });
        self.refresh_tasks();
    }

    /// Whether the form, if one is open, can be left now. One holding something
    /// unsaved asks first, and goes to `to` if the person lets it go.
    fn may_leave_form(&mut self, to: Leave) -> bool {
        let typed = self
            .ui
            .upgrade()
            .is_some_and(|ui| !ui.global::<TasksBridge>().get_tag_typed().is_empty());
        match &self.task_state.pane {
            Pane::Form(editing) if editing.dirty() || typed => {
                self.task_state.pending = Some(Pending::Discard(to));
                self.show_task_confirm(
                    "Discard your changes?",
                    "What you typed in this task has not been saved.",
                    "Discard",
                );
                false
            }
            Pane::Form(_) => {
                self.task_state.pane = Pane::Closed;
                true
            }
            _ => true,
        }
    }

    fn leave_for(&mut self, to: Leave) {
        if !self.may_leave_form(to.clone()) {
            return;
        }
        match to {
            Leave::View(view) => self.show_task_view(view),
            Leave::Home => {
                self.task_state.showing.tag = None;
                self.show_task_view(TaskView::UpNext);
            }
            Leave::Open(id) => self.show_task(id),
            Leave::Focus(id) => self.show_focused(id),
            Leave::New(values) => self.open_form(Editing::new(*values)),
            Leave::Close => {
                self.task_state.pane = Pane::Closed;
                self.refresh_tasks();
            }
        }
    }

    fn show_task_view(&mut self, view: TaskView) {
        self.task_state.showing.view = view;
        self.task_state.selection.clear();
        self.task_state.pane = Pane::Closed;
        self.set_task_search(String::new());
        self.refresh_tasks();
    }

    fn show_task(&mut self, id: String) {
        self.task_state.pane = Pane::Open { id, seen: false };
        self.refresh_tasks();
    }

    /// Opens a task from another screen: in its own list, unfiltered, with the
    /// parents above it unfolded and the row scrolled to.
    pub(super) fn focus_task(&mut self, id: String) {
        self.leave_for(Leave::Focus(id));
    }

    fn show_focused(&mut self, id: String) {
        let data = self.source.task_data();
        let Some(task) = data.task(&id) else {
            return;
        };
        let list = task.task_list_id.clone();
        let above = ancestors(&data, task);
        drop(data);
        let showing = &mut self.task_state.showing;
        showing.view = TaskView::List(list);
        showing.tag = None;
        showing.expanded.extend(above);
        self.set_task_search(String::new());
        self.task_state.selection.clear();
        self.task_state.reveal = Some(id.clone());
        self.show_task(id);
    }

    pub(super) fn set_task_search(&mut self, query: String) {
        self.with_tasks(|bridge| bridge.set_query(query.as_str().into()));
        self.task_state.showing.query = query;
    }

    fn pick_task_tag(&mut self, tag: String) {
        let current = self.task_state.showing.tag.as_deref();
        let clears = tag.is_empty() || current.is_some_and(|now| now.eq_ignore_ascii_case(&tag));
        self.task_state.showing.tag = (!clears).then_some(tag);
        self.refresh_tasks();
    }

    /// Everything about Tasks goes back to how a new session starts.
    pub(super) fn lock_tasks(&mut self) {
        self.task_state = TaskState::default();
        self.set_task_search(String::new());
        self.with_tasks(|bridge| {
            bridge.set_confirm_open(false);
            bridge.set_colour_open(false);
            bridge.set_due_open(false);
            bridge.set_drag_id("".into());
            bridge.set_form(form_of(&Values::default()));
            bridge.set_detail(Default::default());
            bridge.set_tag_typed("".into());
        });
        self.tasks.forget_detail();
    }

    fn press_task(&mut self, id: String, command: bool, shift: bool) {
        let state = &mut self.task_state;
        if shift || command || !state.selection.is_empty() {
            let open = match &state.pane {
                Pane::Open { id, .. } => Some(id.as_str()),
                _ => None,
            };
            state.selection.press(&state.listed, open, &id, shift);
            self.refresh_tasks();
        } else {
            self.leave_for(Leave::Open(id));
        }
    }

    fn select_all_tasks(&mut self) {
        let state = &mut self.task_state;
        state.selection.toggle_all(&state.listed);
        self.refresh_tasks();
    }

    fn clear_task_selection(&mut self) {
        self.task_state.selection.clear();
        self.refresh_tasks();
    }

    fn expand_task(&mut self, id: String) {
        let expanded = &mut self.task_state.showing.expanded;
        if !expanded.remove(&id) {
            expanded.insert(id);
        }
        self.refresh_tasks();
    }

    fn toggle_task_section(&mut self, id: &str) {
        let folds = &mut self.task_state.showing.folds;
        match id {
            "header:later" => folds.later_open = !folds.later_open,
            "header:done" => folds.done_open = !folds.done_open,
            _ => return,
        }
        self.refresh_tasks();
    }

    fn show_all_undated(&mut self) {
        self.task_state.showing.folds.all_undated = true;
        self.refresh_tasks();
    }

    /// The list a new task goes into from the view on screen.
    fn new_task_list(&self) -> String {
        match &self.task_state.showing.view {
            TaskView::List(id) => id.clone(),
            _ => default_task_list_id(),
        }
    }

    fn new_task(&mut self) {
        let values = Values {
            list_id: self.new_task_list(),
            ..Default::default()
        };
        self.leave_for(Leave::New(Box::new(values)));
    }

    fn new_task_in_section(&mut self, header: &str) {
        let today = jiff::Zoned::now().date();
        let day = match header {
            "header:tomorrow" => today.tomorrow().unwrap_or(today),
            _ => today,
        };
        self.leave_for(Leave::New(Box::new(Values {
            date: day.to_string(),
            ..Default::default()
        })));
    }

    fn add_subtask(&mut self, parent: String) {
        let data = self.source.task_data();
        let Some(task) = data.task(&parent) else {
            return;
        };
        let values = Values {
            list_id: task.task_list_id.clone(),
            parent_id: parent.clone(),
            ..Default::default()
        };
        drop(data);
        self.task_state.showing.expanded.insert(parent);
        self.leave_for(Leave::New(Box::new(values)));
    }

    fn edit_open_task(&mut self) {
        let Pane::Open { id, .. } = &self.task_state.pane else {
            return;
        };
        let id = id.clone();
        let editing = self.source.task_data().task(&id).map(Editing::existing);
        if let Some(editing) = editing {
            self.open_form(editing);
        }
    }

    /// Takes the fields as the screen holds them.
    fn read_form(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if let Pane::Form(editing) = &mut self.task_state.pane {
            editing.values = form_values(&ui.global::<TasksBridge>().get_form());
        }
    }

    /// A change made outside the fields themselves, which the form is then shown.
    fn change_form(&mut self, change: impl FnOnce(&mut Values)) {
        self.read_form();
        let Pane::Form(editing) = &mut self.task_state.pane else {
            return;
        };
        change(&mut editing.values);
        let form = form_of(&editing.values);
        self.with_tasks(|bridge| bridge.set_form(form));
        self.show_form_choices();
    }

    fn pick_form_list(&mut self, list: String) {
        self.change_form(|values| {
            if values.list_id != list {
                // The parent lives in the list being left.
                values.parent_id.clear();
                values.list_id = list;
            }
        });
    }

    fn new_form_list(&mut self, name: String) {
        let Some(id) = self.add_task_list(name, None) else {
            return;
        };
        self.pick_form_list(id);
    }

    fn pick_form_parent(&mut self, parent: String) {
        self.change_form(|values| values.parent_id = parent);
    }

    fn toggle_form_weekday(&mut self, day: usize) {
        self.change_form(|values| {
            if values.repeat == WEEKLY {
                if let Some(slot) = values.weekdays.get_mut(day) {
                    *slot = !*slot;
                }
            }
        });
    }

    fn set_form_error(&self, text: &str) {
        self.with_tasks(|bridge| bridge.set_form_error(text.into()));
    }

    /// Closes the form without saving, going back to the task it was editing.
    fn cancel_form(&mut self) {
        let Pane::Form(editing) = &self.task_state.pane else {
            return;
        };
        self.task_state.pane = match &editing.task_id {
            Some(id) => Pane::Open {
                id: id.clone(),
                seen: true,
            },
            None => Pane::Closed,
        };
        self.with_tasks(|bridge| bridge.set_tag_typed("".into()));
        self.refresh_tasks();
    }

    fn save_form(&mut self) {
        if self.task_state.saving {
            return;
        }
        self.read_form();
        let typed = self
            .ui
            .upgrade()
            .map(|ui| ui.global::<TasksBridge>().get_tag_typed().to_string())
            .unwrap_or_default();
        let Pane::Form(editing) = &mut self.task_state.pane else {
            return;
        };
        // A tag still in the field counts, as if Enter had been pressed on it.
        if !typed.trim().is_empty() {
            editing
                .values
                .tags
                .extend(typed.split(',').map(str::to_string));
        }
        let editing = editing.as_ref().clone();
        let data = self.source.task_data();
        let task = editing.task_id.as_deref().and_then(|id| data.task(id));
        let draft = match editing.finish(task) {
            Ok(draft) => draft,
            Err(message) => return self.set_form_error(&message),
        };
        drop(data);
        let id = editing.task_id.clone().unwrap_or_else(new_id);
        let parent = draft.parent_id.clone();
        self.task_state.saving = true;
        self.set_form_error("");
        self.show_form_choices();
        let saved = id.clone();
        self.write(
            "save task",
            move |ctx| {
                let all: Vec<CoreTask> = ctx.model.tasks().cloned().collect();
                let relisted = all
                    .iter()
                    .find(|task| task.id == id)
                    .is_some_and(|task| task.task_list_id != draft.task_list_id);
                let mut writes = vec![ctx.editor.task(&id, &draft)?];
                // Subtasks go along with a task that changes list.
                if relisted {
                    for follower in task_relist_plan(&all, &id, &draft.task_list_id).tasks {
                        writes.push(ctx.editor.task(&follower.id, &follower.draft)?);
                    }
                }
                Ok(writes)
            },
            move |error| later(move |controller| controller.form_saved(saved, parent, error)),
        );
    }

    fn form_saved(&mut self, id: String, parent: Option<String>, error: Option<String>) {
        if !std::mem::take(&mut self.task_state.saving) {
            return;
        }
        if let Some(error) = error {
            self.set_form_error(&format!("Could not save the task: {error}"));
            self.show_form_choices();
            return;
        }
        self.task_state.showing.expanded.extend(parent);
        self.with_tasks(|bridge| bridge.set_tag_typed("".into()));
        self.show_task(id);
    }

    fn toggle_task(&mut self, id: String) {
        let data = self.source.task_data();
        let Some(task) = data.task(&id) else { return };
        let now = jiff::Timestamp::now().to_string();
        // What a repeating tick moves on, so it can be said and taken back.
        let mut rolled = None;
        if !task.done {
            let all = data.owned();
            let writes = model::complete_writes(task, &all, &now, &TimeZone::system());
            let next = writes.first().filter(|(_, draft)| !draft.done);
            if let Some(due) = next.and_then(|(_, draft)| draft.due_date.clone()) {
                let label = model::due_label(&due, &now_local()[..10]);
                let before: Vec<(String, CoreTaskDraft)> = writes
                    .iter()
                    .filter_map(|(id, _)| Some((id.clone(), data.task(id)?.draft())))
                    .collect();
                rolled = Some((
                    format!("\u{201c}{}\u{201d} is next due {label}.", task.title),
                    before,
                ));
            }
        }
        drop(data);
        let ui = self.ui.clone();
        self.write(
            "toggle task",
            move |ctx| {
                let Some(task) = ctx.model.tasks().find(|task| task.id == id) else {
                    return Ok(Vec::new());
                };
                if task.done {
                    return Ok(vec![ctx.editor.task(&id, &task_reopen(task))?]);
                }
                let all: Vec<CoreTask> = ctx.model.tasks().cloned().collect();
                model::complete_writes(task, &all, ctx.now, &TimeZone::system())
                    .iter()
                    .map(|(id, draft)| ctx.editor.task(id, draft))
                    .collect()
            },
            move |error| match (error, rolled) {
                (Some(error), _) => {
                    toast(&ui, &format!("Could not update the task: {error}"), true)
                }
                (None, Some((message, before))) => later(move |controller| {
                    controller.task_state.undo = before;
                    toast_with_action(&controller.ui, &message, "Undo");
                }),
                (None, None) => {}
            },
        );
    }

    fn undo_roll(&mut self) {
        let before = std::mem::take(&mut self.task_state.undo);
        if before.is_empty() {
            return;
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<ShellBridge>().set_toast_text("".into());
        }
        self.write(
            "undo completing a task",
            move |ctx| {
                before
                    .iter()
                    .map(|(id, draft)| ctx.editor.task(id, draft))
                    .collect()
            },
            report(&self.ui, "undo that"),
        );
    }

    fn trash_tasks(&mut self, ids: Vec<String>) {
        let data = self.source.task_data();
        let all = data.owned();
        let ids = bulk::outermost(&all, &ids);
        // Deleting the open task, or one above it, opens what is left above.
        let next_open = match &self.task_state.pane {
            Pane::Open { id, .. } => data.task(id).and_then(|task| {
                let mut line = vec![id.clone()];
                line.extend(ancestors(&data, task));
                let gone = line.iter().rposition(|each| ids.contains(each))?;
                Some(line.get(gone + 1).cloned())
            }),
            _ => None,
        };
        drop(data);
        if let Some(parent) = next_open {
            self.task_state.pane = match parent {
                Some(id) => Pane::Open { id, seen: true },
                None => Pane::Closed,
            };
        }
        self.task_state.selection.clear();
        self.write(
            "trash tasks",
            move |ctx| {
                let mut writes = Vec::new();
                for id in &ids {
                    writes.extend(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?);
                }
                Ok(writes)
            },
            report(&self.ui, "delete the task"),
        );
        self.refresh_tasks();
    }

    fn ask_trash_task(&mut self, id: String) {
        let Some(title) = self
            .source
            .task_data()
            .task(&id)
            .map(|task| task.title.clone())
        else {
            return;
        };
        self.task_state.pending = Some(Pending::TrashTasks(vec![id]));
        self.show_task_confirm(
            &format!("Move \u{201c}{title}\u{201d} to the trash?"),
            "The task and its subtasks can be restored from the trash for 30 days.",
            "Move to trash",
        );
    }

    fn picked_tasks(&self) -> Vec<String> {
        self.task_state.selection.ordered(&self.task_state.listed)
    }

    fn ask_trash_picked(&mut self) {
        let picked = self.picked_tasks();
        if picked.is_empty() {
            return;
        }
        let count = picked.len();
        let noun = if count == 1 { "task" } else { "tasks" };
        self.task_state.pending = Some(Pending::TrashTasks(picked));
        self.show_task_confirm(
            &format!("Move {count} {noun} to the trash?"),
            "They and their subtasks can be restored from the trash for 30 days.",
            "Move to trash",
        );
    }

    /// One write for the whole change, so it lands or fails together. `list`
    /// makes the list a move goes into, when it is a new one.
    fn bulk_edit(&mut self, edit: BulkEdit, list: Option<CoreTaskListDraft>) {
        let ids = self.picked_tasks();
        if ids.is_empty() {
            return;
        }
        let data = self.source.task_data();
        let skipped = bulk::unwritable(ids.iter().filter_map(|id| data.task(id)));
        drop(data);
        self.task_state.selection.clear();
        let ui = self.ui.clone();
        self.write(
            "edit tasks",
            move |ctx| {
                let all: Vec<CoreTask> = ctx.model.tasks().cloned().collect();
                let mut writes = Vec::new();
                if let (Some(draft), BulkEdit::MoveTo(id)) = (&list, &edit) {
                    writes.push(ctx.editor.task_list(id, draft)?);
                }
                for (id, draft) in &bulk::plan(&all, &ids, &edit, ctx.now, &TimeZone::system()) {
                    writes.push(ctx.editor.task(id, draft)?);
                }
                Ok(writes)
            },
            move |error| match error {
                Some(error) => toast(&ui, &format!("Could not change the tasks: {error}"), true),
                None if skipped > 0 => toast(&ui, &bulk::skipped_note(skipped), true),
                None => {}
            },
        );
        self.refresh_tasks();
    }

    fn bulk_move_to_new(&mut self, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let list = CoreTaskListDraft {
            name,
            ..Default::default()
        };
        self.bulk_edit(BulkEdit::MoveTo(new_id()), Some(list));
    }

    fn run_row_action(&mut self, action: RowAction, id: String) {
        match action {
            RowAction::Edit => {
                if self.may_leave_form(Leave::Open(id.clone())) {
                    self.show_task(id);
                    self.edit_open_task();
                }
            }
            RowAction::AddSubtask => self.add_subtask(id),
            RowAction::Select => {
                let state = &mut self.task_state;
                state.selection.press(&state.listed, None, &id, false);
                self.refresh_tasks();
            }
            RowAction::Delete => self.ask_trash_task(id),
            RowAction::Complete => self.bulk_edit(BulkEdit::Complete, None),
            RowAction::Reopen => self.bulk_edit(BulkEdit::Reopen, None),
            RowAction::ClearDue => self.bulk_edit(BulkEdit::Due(None), None),
            RowAction::DeletePicked => self.ask_trash_picked(),
        }
    }

    fn task_row_menu(&self, id: &str) -> Vec<(RowAction, String)> {
        let data = self.source.task_data();
        let picked: Vec<&CoreTask> = self
            .picked_tasks()
            .iter()
            .filter_map(|id| data.task(id))
            .collect();
        bulk::row_actions(&picked, self.task_state.selection.picked.contains(id))
    }

    fn task_row_menu_chosen(&mut self, id: String, index: usize) {
        if let Some((action, _)) = self.task_row_menu(&id).get(index) {
            let action = *action;
            self.run_row_action(action, id);
        }
    }

    fn bulk_more_chosen(&mut self, index: usize) {
        let data = self.source.task_data();
        let picked: Vec<&CoreTask> = self
            .picked_tasks()
            .iter()
            .filter_map(|id| data.task(id))
            .collect();
        let action = bulk::more_actions(&picked)
            .get(index)
            .map(|(action, _)| *action);
        drop(data);
        if let Some(action) = action {
            self.run_row_action(action, String::new());
        }
    }

    fn apply_bulk_due(&mut self, day: &str) {
        let day = day.trim();
        if day.len() != 10 || sealbook_core::normalize_due_date(day).is_none() {
            toast(
                &self.ui,
                "The due date needs a day, a month and a year.",
                true,
            );
            return;
        }
        self.with_tasks(|bridge| bridge.set_due_open(false));
        self.bulk_edit(BulkEdit::Due(Some(day.to_string())), None);
    }

    fn restore_task(&self, id: String) {
        self.write(
            "restore task",
            move |ctx| trash_list::restore_writes(ctx, &id),
            report(&self.ui, "restore it"),
        );
    }

    fn ask_purge_tasks(&mut self, ids: Vec<String>, everything: bool) {
        if ids.is_empty() {
            return;
        }
        self.task_state.pending = Some(Pending::Purge(ids));
        let (title, body, confirm) = trash_list::forever_prompt(everything);
        self.show_task_confirm(title, body, confirm);
    }

    fn show_task_confirm(&self, title: &str, body: &str, confirm: &str) {
        self.with_tasks(|bridge| {
            bridge.set_confirm_title(title.into());
            bridge.set_confirm_body(body.into());
            bridge.set_confirm_text(confirm.into());
            bridge.set_confirm_open(true);
        });
    }

    /// Everything the trash view lists now, so nothing trashed after the
    /// question was asked is deleted with it.
    fn ask_empty_task_trash(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ids = ui
            .global::<TasksBridge>()
            .get_trash()
            .iter()
            .map(|row| row.id.into())
            .collect();
        self.ask_purge_tasks(ids, true);
    }

    fn cancel_task_confirm(&mut self) {
        self.task_state.pending = None;
        self.with_tasks(|bridge| bridge.set_confirm_open(false));
    }

    fn confirm_task_dialog(&mut self) {
        let pending = self.task_state.pending.take();
        self.cancel_task_confirm();
        match pending {
            Some(Pending::TrashList(id)) => self.trash_task_list(id),
            Some(Pending::TrashTasks(ids)) => self.trash_tasks(ids),
            Some(Pending::Discard(to)) => {
                self.task_state.pane = Pane::Closed;
                self.with_tasks(|bridge| bridge.set_tag_typed("".into()));
                self.leave_for(to);
            }
            Some(Pending::Purge(ids)) => self.write(
                "purge tasks",
                move |ctx| Ok(trash_list::purge_writes(ctx, &ids)),
                report(&self.ui, "delete it"),
            ),
            None => {}
        }
    }

    /// Writes a new list and returns its id, or `None` for a blank name.
    fn add_task_list(&self, name: String, parent_id: Option<String>) -> Option<String> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let id = new_id();
        let written = id.clone();
        self.write(
            "add task list",
            move |ctx| {
                let draft = CoreTaskListDraft {
                    name,
                    parent_id,
                    ..Default::default()
                };
                Ok(vec![ctx.editor.task_list(&written, &draft)?])
            },
            report(&self.ui, "add the list"),
        );
        Some(id)
    }

    fn edit_task_list(
        &self,
        id: String,
        failure: &'static str,
        change: impl FnOnce(&mut CoreTaskListDraft) + Send + 'static,
    ) {
        self.write(
            "edit list",
            move |ctx| {
                let stored = ctx.model.task_lists().find(|list| list.id == id);
                let mut draft = match stored {
                    Some(list) => list.draft(),
                    // The default list is shown before it is ever written.
                    None if id == default_task_list_id() => CoreTaskListDraft {
                        name: sealbook_core::DEFAULT_TASK_LIST_NAME.into(),
                        ..Default::default()
                    },
                    None => return Ok(Vec::new()),
                };
                change(&mut draft);
                Ok(vec![ctx.editor.task_list(&id, &draft)?])
            },
            report(&self.ui, failure),
        );
    }

    fn task_list_field<T>(&self, id: &str, read: impl FnOnce(&CoreTaskList) -> T) -> Option<T> {
        self.source.task_data().list(id).map(read)
    }

    fn viewing_list(&self, id: &str) -> bool {
        matches!(&self.task_state.showing.view, TaskView::List(viewed) if viewed == id)
    }

    /// Whether the list on screen is `id` or one of its sublists.
    fn viewing_within(&self, id: &str) -> bool {
        let TaskView::List(viewed) = &self.task_state.showing.view else {
            return false;
        };
        let data = self.source.task_data();
        model::flagged(&data.lists, |list| list.id == id).contains(viewed)
    }

    fn set_task_list_archived(&mut self, id: String, archived: bool) {
        if id == default_task_list_id() {
            return;
        }
        if archived && self.viewing_within(&id) {
            self.leave_for(Leave::View(TaskView::All));
        }
        let failure = if archived {
            "archive the list"
        } else {
            "restore the list"
        };
        self.edit_task_list(id, failure, move |draft| draft.archived = archived);
        self.refresh_tasks();
    }

    fn trash_task_list(&mut self, id: String) {
        if id == default_task_list_id() {
            return;
        }
        if self.viewing_list(&id) {
            let parent = self
                .task_list_field(&id, |list| list.parent_id.clone())
                .flatten();
            self.show_task_view(parent.map_or(TaskView::All, TaskView::List));
        }
        self.write(
            "trash list",
            move |ctx| {
                Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "delete the list"),
        );
        self.refresh_tasks();
    }

    fn ask_trash_task_list(&mut self, id: String) {
        let Some(name) = self.task_list_field(&id, |list| list.name.clone()) else {
            return;
        };
        self.task_state.pending = Some(Pending::TrashList(id));
        self.show_task_confirm(
            &format!("Move \u{201c}{name}\u{201d} to the trash?"),
            "The list and everything inside it can be restored from the trash for 30 days.",
            "Move to trash",
        );
    }

    fn list_menu(&self, id: &str) -> Vec<(ListAction, &'static str)> {
        let archived =
            model::flagged(&self.source.task_data().lists, |list| list.archived).contains(id);
        let (hidden, top_level) = self
            .task_list_field(id, |list| (list.hide_from_all, list.parent_id.is_none()))
            .unwrap_or((false, true));
        model::list_actions(id, archived, hidden, top_level)
    }

    /// The list whose archive flag puts `id` away: itself, or one above it.
    fn archived_root(&self, id: String) -> String {
        let data = self.source.task_data();
        let mut seen = HashSet::new();
        let mut next = data.list(&id);
        while let Some(list) = next.filter(|list| seen.insert(list.id.clone())) {
            if list.archived {
                return list.id.clone();
            }
            next = list
                .parent_id
                .as_deref()
                .and_then(|parent| data.list(parent));
        }
        id
    }

    fn list_menu_chosen(&mut self, id: String, index: usize) {
        let Some((action, _)) = self.list_menu(&id).get(index).copied() else {
            return;
        };
        match action {
            ListAction::AddSub => self.start_naming_list(Naming {
                adding_under: id,
                ..Default::default()
            }),
            ListAction::Rename => self.start_naming_list(Naming {
                renaming: id,
                ..Default::default()
            }),
            ListAction::Colour => self.open_list_colour(id),
            ListAction::Move => self.ask_move_list(id),
            ListAction::ToggleHidden => {
                self.edit_task_list(id, "change the list", |draft| {
                    draft.hide_from_all = !draft.hide_from_all;
                });
            }
            ListAction::Archive => self.set_task_list_archived(id, true),
            ListAction::Unarchive => {
                let root = self.archived_root(id);
                self.set_task_list_archived(root, false);
            }
            ListAction::Delete => self.ask_trash_task_list(id),
        }
    }

    fn open_list_colour(&mut self, id: String) {
        let data = self.source.task_data();
        let owned: Vec<CoreTaskList> = data.lists.iter().map(|list| (*list).clone()).collect();
        let current = sealbook_core::task_list_tone(&owned, &id).to_lowercase();
        drop(data);
        self.task_state.colouring = Some(id);
        self.with_tasks(|bridge| {
            bridge.set_palette(colour_palette());
            bridge.set_colour_current(current.into());
            bridge.set_colour_open(true);
        });
    }

    fn close_list_colour(&mut self) {
        self.task_state.colouring = None;
        self.with_tasks(|bridge| bridge.set_colour_open(false));
    }

    fn pick_list_colour(&mut self, picked: String) {
        let Some(id) = self.task_state.colouring.clone() else {
            return;
        };
        let shown = self
            .ui
            .upgrade()
            .map(|ui| ui.global::<TasksBridge>().get_colour_current().to_string());
        self.close_list_colour();
        // Picking the swatch already shown writes nothing, so a derived tone is not pinned.
        if shown.is_some_and(|shown| shown.eq_ignore_ascii_case(&picked)) {
            return;
        }
        self.edit_task_list(id, "change the colour", move |draft| {
            draft.color = Some(picked);
        });
    }

    fn ask_move_list(&mut self, id: String) {
        let data = self.source.task_data();
        let rows = model::list_rows(&data.lists, &data.hidden, &HashMap::new());
        let mut choices: Vec<Choice> = Vec::new();
        if data.list(&id).is_some_and(|list| list.parent_id.is_some()) {
            choices.push(Choice {
                key: "top".into(),
                label: "Top level".into(),
                ..Default::default()
            });
        }
        choices.extend(
            model::list_move_targets(&data.lists, &rows, &id)
                .iter()
                .map(|list| list_choice(list, "", self.dark)),
        );
        drop(data);
        self.task_state.moving_list = Some(id);
        self.with_tasks(|bridge| {
            bridge.set_list_move_choices(menu_model(choices));
            bridge.set_list_move_request(bridge.get_list_move_request() + 1);
        });
    }

    fn move_task_list(&mut self, id: String, target: &str) {
        let parent = (target != "top").then(|| target.to_string());
        let data = self.source.task_data();
        let lists: Vec<CoreTaskList> = data.lists.iter().map(|list| (*list).clone()).collect();
        drop(data);
        let plan = task_list_move_plan(&lists, &id, parent);
        if let Some(refusal) = plan.refusal {
            toast(&self.ui, &refusal, true);
            return;
        }
        self.write(
            "move task list",
            move |ctx| {
                plan.lists
                    .iter()
                    .map(|write| ctx.editor.task_list(&write.id, &write.draft))
                    .collect()
            },
            report(&self.ui, "move the list"),
        );
    }

    fn start_naming_list(&mut self, naming: Naming) {
        self.task_state.naming = naming;
        self.refresh_tasks();
    }

    // The field reports again as it loses focus, so only the first report counts.
    fn commit_list_name(&mut self, id: String, name: String) {
        if self.task_state.naming.renaming != id {
            return;
        }
        self.task_state.naming.renaming.clear();
        let name = name.trim().to_string();
        let changed = self
            .task_list_field(&id, |list| list.name != name)
            .unwrap_or(false);
        if changed && !name.is_empty() && id != default_task_list_id() {
            self.edit_task_list(id, "rename the list", |draft| draft.name = name);
        }
        self.refresh_tasks();
    }

    fn commit_sublist(&mut self, name: String) {
        let parent = std::mem::take(&mut self.task_state.naming.adding_under);
        if !parent.is_empty() {
            self.add_task_list(name, Some(parent));
        }
        self.refresh_tasks();
    }

    /// A new top-level list opens straight away.
    fn add_top_list(&mut self, name: String) {
        if let Some(id) = self.add_task_list(name, None) {
            self.leave_for(Leave::View(TaskView::List(id)));
        }
    }

    fn drag_started(&mut self, id: &str, list: bool) -> String {
        let data = self.source.task_data();
        let label = if list {
            data.list(id).map(|list| list.name.clone())
        } else {
            data.task(id).map(|task| task.title.clone())
        };
        label.unwrap_or_default()
    }

    /// Where a drop on `target` would put the dragged task: its new parent, or
    /// `None` where the drop means nothing.
    fn drop_parent(data: &TaskData<'_>, target: &str) -> Option<Option<String>> {
        if target == "top" {
            return Some(None);
        }
        if let Some(id) = target.strip_prefix("into:") {
            return Some(Some(id.to_string()));
        }
        let id = target.strip_prefix("beside:")?;
        data.task(id).map(|task| task.parent_id.clone())
    }

    fn can_drop_task(&self, target: &str) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        let bridge = ui.global::<TasksBridge>();
        let id = bridge.get_drag_id().to_string();
        let data = self.source.task_data();
        if bridge.get_drag_is_list() {
            let lists: Vec<CoreTaskList> = data.lists.iter().map(|list| (*list).clone()).collect();
            let parent = match target {
                "top" => None,
                _ => match target.strip_prefix("into:") {
                    Some(parent) => Some(parent.to_string()),
                    None => return false,
                },
            };
            let plan = task_list_move_plan(&lists, &id, parent);
            return plan.refusal.is_none() && !plan.lists.is_empty();
        }
        if target.ends_with(&format!(":{id}")) {
            return false;
        }
        let Some(parent) = Self::drop_parent(&data, target) else {
            return false;
        };
        let plan = task_move_plan(&data.owned(), &id, parent);
        plan.refusal.is_none() && !plan.tasks.is_empty()
    }

    fn drop_dragged(&mut self, target: &str) {
        if !self.can_drop_task(target) {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<TasksBridge>();
        let id = bridge.get_drag_id().to_string();
        if bridge.get_drag_is_list() {
            let parent = target.strip_prefix("into:").unwrap_or("top");
            self.move_task_list(id, parent);
            return;
        }
        let Some(parent) = Self::drop_parent(&self.source.task_data(), target) else {
            return;
        };
        self.task_state.showing.expanded.extend(parent.clone());
        self.write(
            "move task",
            move |ctx| {
                let all: Vec<CoreTask> = ctx.model.tasks().cloned().collect();
                task_move_plan(&all, &id, parent)
                    .tasks
                    .iter()
                    .map(|write| ctx.editor.task(&write.id, &write.draft))
                    .collect()
            },
            report(&self.ui, "move the task"),
        );
        self.refresh_tasks();
    }

    /// The lists Settings can export from or import into, with how many tasks
    /// each holds.
    pub(super) fn task_list_options(&self) -> Vec<(String, String, usize)> {
        let data = self.source.task_data();
        let rows = model::list_rows(&data.lists, &data.hidden, &HashMap::new());
        let kept = data.kept();
        rows.into_iter()
            .map(|row| {
                let count = kept
                    .iter()
                    .filter(|task| task.task_list_id == row.id)
                    .count();
                let name = format!("{}{}", "  ".repeat(row.depth as usize), row.name);
                (row.id, name, count)
            })
            .collect()
    }

    /// The export file for one list or, with `None`, every task, and how many
    /// tasks it holds. `None` for demo data, which can't be exported.
    pub(super) fn export_document(&self, list: Option<&str>) -> Option<(String, usize)> {
        if matches!(self.source, Source::Demo(_)) {
            return None;
        }
        let data = self.source.task_data();
        let now = jiff::Timestamp::now().to_string();
        Some(model::export(
            &data.kept(),
            &data.lists,
            &data.hidden,
            list,
            &now,
        ))
    }

    /// Adds an import's tasks to `list`, first making it when `new_list` is given.
    pub(super) fn import_tasks(
        &mut self,
        import: CoreTaskImport,
        list: String,
        new_list: Option<CoreTaskListDraft>,
        done: impl FnOnce(Option<String>) + 'static,
    ) {
        self.write(
            "import tasks",
            move |ctx| {
                let mut writes = Vec::new();
                if let Some(draft) = &new_list {
                    writes.push(ctx.editor.task_list(&list, draft)?);
                }
                for (id, draft) in model::import_drafts(import, &list, new_id) {
                    writes.push(ctx.editor.task(&id, &draft)?);
                }
                Ok(writes)
            },
            done,
        );
    }
}

/// The tag field's helpers. They only work on what they are given, so they
/// never need the controller, which may be mid-refresh when a field asks.
fn wire_tags(bridge: &TasksBridge<'_>, known: Rc<RefCell<Vec<String>>>) {
    fn strings(model: &ModelRc<SharedString>) -> Vec<String> {
        model.iter().map(|text| text.to_string()).collect()
    }
    fn shared(tags: Vec<String>) -> ModelRc<SharedString> {
        menu_model(tags.into_iter().map(SharedString::from).collect())
    }
    let history = known.clone();
    bridge.on_add_tags(move |tags, typed| {
        shared(tags::add_tags(&strings(&tags), &typed, &history.borrow()))
    });
    bridge.on_suggest_tags(move |tags, typed| {
        shared(tags::suggest_tags(&strings(&tags), &typed, &known.borrow()))
    });
    bridge.on_remove_tag(|tags, index| {
        let mut tags = strings(&tags);
        if let Ok(index) = usize::try_from(index) {
            if index < tags.len() {
                tags.remove(index);
            }
        }
        shared(tags)
    });
}

/// The ids above `task`, its parent first.
fn ancestors(data: &TaskData<'_>, task: &CoreTask) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut next = task.parent_id.clone();
    while let Some(id) = next.filter(|id| !found.contains(id)) {
        let Some(parent) = data.task(&id) else { break };
        next = parent.parent_id.clone();
        found.push(id);
    }
    found
}

/// Reads an export file, or says why it can't be.
pub(super) fn read_import(name: &str, bytes: &[u8]) -> Result<CoreTaskImport, String> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err("Import files must be 32 MB or smaller.".into());
    }
    if bytes.is_empty() {
        return Err(format!("File \u{201c}{name}\u{201d} is empty."));
    }
    let unknown = "Unrecognised format. Expected a Sealbook task export or a JSON array of tasks.";
    let import = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| task_import(text).ok())
        .ok_or(unknown)?;
    if !import.tasks.is_empty() {
        return Ok(import);
    }
    Err(if import.skipped > 0 {
        format!("Every entry in \u{201c}{name}\u{201d} was missing a title.")
    } else {
        format!("No tasks could be read from \u{201c}{name}\u{201d}.")
    })
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<TasksBridge>();

    macro_rules! on {
        ($setter:ident, || $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$setter(move || {
                let run: fn(&mut Controller) = $body;
                run(&mut shared.borrow_mut())
            });
        }};
        ($setter:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$setter(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }

    on!(on_go_home, |c| c.leave_for(Leave::Home));
    on!(on_select_view, |c, key| c
        .leave_for(Leave::View(TaskView::from_key(&key))));
    on!(on_set_search, |c, query| {
        c.task_state.showing.query = query.into();
        c.refresh_tasks();
    });
    on!(on_pick_tag, |c, tag| c.pick_task_tag(tag.into()));
    on!(on_press_row, |c, id, command, shift| c.press_task(
        id.into(),
        command,
        shift
    ));
    on!(on_toggle, |c, id| c.toggle_task(id.into()));
    on!(on_expand, |c, id| c.expand_task(id.into()));
    on!(on_toggle_section, |c, id| c.toggle_task_section(&id));
    on!(on_show_all, |c| c.show_all_undated());
    on!(on_open_task, |c, id| c.leave_for(Leave::Open(id.into())));
    on!(on_new_task, |c| c.new_task());
    on!(on_new_in_section, |c, id| c.new_task_in_section(&id));
    on!(on_add_subtask, |c, id| c.add_subtask(id.into()));
    on!(on_trash_task, |c, id| c.ask_trash_task(id.into()));
    on!(on_row_menu, |c, id| sectioned(
        c.task_row_menu(&id).into_iter().map(|(action, label)| (
            label,
            action.tone(),
            action.section()
        ))
    ));
    on!(on_row_menu_chosen, |c, id, index| c.task_row_menu_chosen(
        id.into(),
        usize::try_from(index).unwrap_or(usize::MAX)
    ));
    on!(on_edit_task, |c| c.edit_open_task());
    on!(on_close_detail, |c| c.leave_for(Leave::Close));
    on!(on_form_changed, |c| {
        c.read_form();
    });
    on!(on_form_pick_list, |c, key| c.pick_form_list(key.into()));
    on!(on_form_new_list, |c, name| c.new_form_list(name.into()));
    on!(on_form_pick_parent, |c, key| c.pick_form_parent(key.into()));
    on!(on_form_toggle_weekday, |c, day| c.toggle_form_weekday(
        usize::try_from(day).unwrap_or(usize::MAX)
    ));
    on!(on_save_form, |c| c.save_form());
    on!(on_cancel_form, |c| c.cancel_form());
    on!(on_select_all, |c| c.select_all_tasks());
    on!(on_clear_selection, |c| c.clear_task_selection());
    on!(on_bulk_move, |c, key| c
        .bulk_edit(BulkEdit::MoveTo(key.into()), None));
    on!(on_bulk_move_new, |c, name| c.bulk_move_to_new(name.into()));
    on!(on_bulk_more_chosen, |c, index| c.bulk_more_chosen(
        usize::try_from(index).unwrap_or(usize::MAX)
    ));
    on!(on_bulk_trash, |c| c.ask_trash_picked());
    on!(on_ask_due, |c| c.with_tasks(|b| b.set_due_open(true)));
    on!(on_apply_due, |c, day| c.apply_bulk_due(&day));
    on!(on_close_due, |c| c.with_tasks(|b| b.set_due_open(false)));
    on!(on_restore, |c, id| c.restore_task(id.into()));
    on!(on_ask_purge, |c, id| c
        .ask_purge_tasks(vec![id.into()], false));
    on!(on_ask_empty_trash, |c| c.ask_empty_task_trash());
    on!(on_confirm, |c| c.confirm_task_dialog());
    on!(on_cancel_confirm, |c| c.cancel_task_confirm());
    on!(on_add_list, |c, name| c.add_top_list(name.into()));
    on!(on_list_menu, |c, id| sectioned(
        c.list_menu(&id).into_iter().map(|(action, label)| (
            label,
            action.tone(),
            action.section()
        ))
    ));
    on!(on_list_menu_chosen, |c, id, index| c.list_menu_chosen(
        id.into(),
        usize::try_from(index).unwrap_or(usize::MAX)
    ));
    on!(on_commit_list_name, |c, id, name| c
        .commit_list_name(id.into(), name.into()));
    on!(on_commit_sublist, |c, name| c.commit_sublist(name.into()));
    on!(on_cancel_naming, |c| c.start_naming_list(Naming::default()));
    on!(on_move_list, |c, key| {
        if let Some(id) = c.task_state.moving_list.take() {
            c.move_task_list(id, &key);
        }
    });
    on!(on_pick_colour, |c, key| c.pick_list_colour(key.into()));
    on!(on_close_colour, |c| c.close_list_colour());
    on!(on_drag_started, |c, id, list| c
        .drag_started(&id, list)
        .into());
    on!(on_can_drop, |c, target| c.can_drop_task(&target));
    on!(on_dropped, |c, target| c.drop_dragged(&target));

    wire_tags(&bridge, controller.borrow().tasks.known_tags.clone());

    let shared = Rc::clone(controller);
    ui.global::<ShellBridge>()
        .on_toast_action(move || shared.borrow_mut().undo_roll());
}
