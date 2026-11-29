//! The Tasks screen's half of the controller: what it shows and the writes its
//! actions make.

use std::collections::HashSet;
use std::rc::Rc;

use sealbook_core::{
    default_task_list_id, task_complete, task_export, task_import, task_move_plan,
    task_relist_plan, task_reopen, CoreTask, CoreTaskClock, CoreTaskDraft, CoreTaskList,
    CoreTaskListDraft,
};
use sealbook_vault::edits::new_id;
use sealbook_vault::trash;

use slint::{ComponentHandle, Model};

use super::{report, toast, with_controller, Controller, Shared, Source};
use crate::app::menu::sectioned;
use crate::app::trash_list;
use crate::tasks::model::{self, ListAction, TaskView};
use crate::{AppWindow, TaskForm, TasksBridge};

/// The sidebar field naming a list: the one renamed, or the parent of a new one.
#[derive(Default)]
pub(super) struct Naming {
    renaming: String,
    adding_under: String,
}

fn now_local() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M").to_string()
}

/// Largest import file read, as the web's.
const MAX_IMPORT_BYTES: usize = 32 * 1024 * 1024;

impl Controller {
    pub(super) fn refresh_tasks(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut detail = None;
        let snapshot = match &self.source {
            Source::Demo(_) => model::Snapshot::default(),
            Source::Live(vault) => {
                let tasks: Vec<&CoreTask> = vault.tasks().collect();
                let lists: Vec<&CoreTaskList> = vault.task_lists().collect();
                let hidden: HashSet<String> = trash::hidden(vault);
                // The list being viewed may have been trashed on another device.
                if let TaskView::List(id) = &self.task_view {
                    if hidden.contains(id) {
                        self.task_view = TaskView::Open;
                    }
                }
                if let Some(id) = &self.selected_task {
                    detail = tasks
                        .iter()
                        .find(|task| task.id == *id && !hidden.contains(&task.id))
                        .map(|task| model::detail(task, &tasks, &lists));
                }
                let mut snapshot = model::build(
                    &tasks,
                    &lists,
                    &hidden,
                    &self.task_view,
                    &self.task_query,
                    &now_local(),
                );
                let roots = trash::roots(vault, jiff::Timestamp::now().as_second());
                snapshot.trash = model::trash_rows(&roots, &tasks, &lists);
                if self.task_view == TaskView::Trash {
                    snapshot.shown_count = snapshot.trash.len() as i32;
                }
                snapshot
            }
        };
        // A task trashed or purged elsewhere closes its pane.
        if detail.is_none() {
            self.selected_task = None;
        }
        self.parent_choices = detail
            .as_ref()
            .map(|data| {
                data.parent_candidates
                    .iter()
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let reload = std::mem::take(&mut self.reload_task_detail);
        self.tasks.show(&ui, &self.task_view.key(), &snapshot);
        self.tasks.show_detail(&ui, detail.as_ref(), reload);
        let bridge = ui.global::<TasksBridge>();
        bridge.set_renaming_id(self.task_naming.renaming.as_str().into());
        bridge.set_adding_under(self.task_naming.adding_under.as_str().into());
    }

    pub(super) fn select_task(&mut self, id: String) {
        // Overview and Calendar open tasks from outside, whatever view was left.
        if self.task_view == TaskView::Trash {
            self.task_view = TaskView::Open;
        }
        self.selected_task = Some(id);
        self.reload_task_detail = true;
        self.refresh_tasks();
    }

    fn close_task_detail(&mut self) {
        self.selected_task = None;
        self.refresh_tasks();
    }

    fn save_task(&self, form: TaskForm) {
        let Source::Live(vault) = &self.source else {
            return;
        };
        let Some(task) = vault.tasks().find(|task| form.id == task.id) else {
            return;
        };
        let draft = match model::apply_form(
            task,
            &model::Form {
                title: form.title.into(),
                notes: form.notes.into(),
                due: form.due.into(),
                priority: form.priority,
                tags: form.tags.into(),
                list_id: form.list_id.into(),
                repeat: form.repeat,
                interval: form.interval.into(),
                until: form.until.into(),
            },
        ) {
            Ok(draft) => draft,
            Err(sentence) => {
                self.set_detail_error(&sentence);
                return;
            }
        };
        self.set_detail_error("");
        let id = form.id.to_string();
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
            report(&self.ui, "save the task"),
        );
    }

    fn set_detail_error(&self, text: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<TasksBridge>().set_detail_error(text.into());
        }
    }

    fn add_subtask(&self, parent: String, title: String) {
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        self.write(
            "add subtask",
            move |ctx| {
                let Some(parent_task) = ctx.model.tasks().find(|task| task.id == parent) else {
                    return Ok(Vec::new());
                };
                let draft = CoreTaskDraft {
                    title,
                    task_list_id: parent_task.task_list_id.clone(),
                    parent_id: Some(parent),
                    ..Default::default()
                };
                Ok(vec![ctx.editor.task(&new_id(), &draft)?])
            },
            report(&self.ui, "add the subtask"),
        );
    }

    /// Moves the open task under the `index`th menu entry: 0 is no parent.
    fn set_task_parent(&self, index: usize) {
        let Some(id) = self.selected_task.clone() else {
            return;
        };
        let parent = index
            .checked_sub(1)
            .and_then(|slot| self.parent_choices.get(slot))
            .cloned();
        self.write(
            "move task",
            move |ctx| {
                let all: Vec<CoreTask> = ctx.model.tasks().cloned().collect();
                let plan = task_move_plan(&all, &id, parent);
                plan.tasks
                    .iter()
                    .map(|write| ctx.editor.task(&write.id, &write.draft))
                    .collect()
            },
            report(&self.ui, "move the task"),
        );
    }

    fn viewed_list(&self) -> Option<String> {
        match &self.task_view {
            TaskView::List(id) if *id != default_task_list_id() => Some(id.clone()),
            _ => None,
        }
    }

    fn rename_task_list(&self, id: String, name: String) {
        let name = name.trim().to_string();
        if id == default_task_list_id() || name.is_empty() {
            return;
        }
        self.edit_task_list(id, "rename the list", |draft| draft.name = name);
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

    fn task_list(&self, id: &str) -> Option<&CoreTaskList> {
        match &self.source {
            Source::Live(vault) => vault.task_lists().find(|list| list.id == id),
            Source::Demo(_) => None,
        }
    }

    /// Steps out of the list if it is on screen and about to leave the sidebar.
    fn leave_task_list(&mut self, id: &str) {
        if matches!(&self.task_view, TaskView::List(viewed) if viewed == id) {
            self.task_view = TaskView::Open;
        }
    }

    fn set_task_list_archived(&mut self, id: String, archived: bool) {
        if id == default_task_list_id() {
            return;
        }
        if archived {
            self.leave_task_list(&id);
        }
        let failure = if archived {
            "archive the list"
        } else {
            "restore the list"
        };
        self.edit_task_list(id, failure, move |draft| draft.archived = archived);
        self.refresh_tasks();
    }

    /// Archives the viewed list, or brings an archived one back.
    fn archive_viewed_list(&mut self) {
        let Some(id) = self.viewed_list() else { return };
        let archived = self.task_list(&id).is_some_and(|list| list.archived);
        self.set_task_list_archived(id, !archived);
    }

    fn trash_task_list(&mut self, id: String) {
        if id == default_task_list_id() {
            return;
        }
        self.leave_task_list(&id);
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
        let Some(name) = self.task_list(&id).map(|list| list.name.clone()) else {
            return;
        };
        self.task_list_trash = Some(id);
        self.show_task_confirm(
            &format!("Move \u{201c}{name}\u{201d} to the trash?"),
            "The list and everything inside it can be restored from the trash for 30 days.",
            "Move to trash",
        );
    }

    fn list_menu(&self, id: &str) -> Vec<(ListAction, &'static str)> {
        if matches!(self.source, Source::Demo(_)) {
            return Vec::new();
        }
        let list = self.task_list(id);
        model::list_actions(
            id,
            list.is_some_and(|list| list.archived),
            list.is_some_and(|list| list.hide_from_all),
        )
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
            ListAction::ToggleHidden => {
                self.edit_task_list(id, "change the list", |draft| {
                    draft.hide_from_all = !draft.hide_from_all;
                });
            }
            ListAction::Archive => self.set_task_list_archived(id, true),
            ListAction::Unarchive => self.set_task_list_archived(id, false),
            ListAction::Delete => self.ask_trash_task_list(id),
        }
    }

    fn start_naming_list(&mut self, naming: Naming) {
        self.task_naming = naming;
        self.refresh_tasks();
    }

    // The field reports again as it loses focus, so only the first report counts.
    fn commit_list_name(&mut self, id: String, name: String) {
        if self.task_naming.renaming != id {
            return;
        }
        self.task_naming.renaming.clear();
        if self
            .task_list(&id)
            .is_some_and(|list| list.name != name.trim())
        {
            self.rename_task_list(id, name);
        }
        self.refresh_tasks();
    }

    fn commit_sublist(&mut self, name: String) {
        let parent = std::mem::take(&mut self.task_naming.adding_under);
        if !parent.is_empty() {
            self.add_task_list(name, Some(parent));
        }
        self.refresh_tasks();
    }

    pub(super) fn set_task_search(&mut self, query: String) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<TasksBridge>().set_query(query.as_str().into());
        }
        self.task_query = query;
    }

    fn select_task_view(&mut self, key: &str) {
        self.task_view = TaskView::from_key(key);
        self.set_task_search(String::new());
        if self.task_view == TaskView::Trash {
            self.selected_task = None;
        }
        self.refresh_tasks();
    }

    fn add_task(&self, title: String) {
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        let task_list_id = match &self.task_view {
            TaskView::List(id) => id.clone(),
            _ => default_task_list_id(),
        };
        self.write(
            "add task",
            move |ctx| {
                let draft = CoreTaskDraft {
                    title,
                    task_list_id,
                    ..Default::default()
                };
                Ok(vec![ctx.editor.task(&new_id(), &draft)?])
            },
            report(&self.ui, "add the task"),
        );
    }

    fn toggle_task(&self, id: String) {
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
                let clock = CoreTaskClock {
                    now: ctx.now.to_string(),
                    today: now_local()[..10].to_string(),
                    due_local: task.due_date.as_deref().and_then(model::due_local),
                    anchor_local: task.recurrence_anchor.as_deref().and_then(model::due_local),
                };
                let completion = task_complete(task, &all, &clock);
                let mut writes = vec![ctx.editor.task(&id, &completion.task)?];
                for reopened in &completion.reopened {
                    writes.push(ctx.editor.task(&reopened.id, &reopened.draft)?);
                }
                Ok(writes)
            },
            report(&self.ui, "update the task"),
        );
    }

    fn trash_task(&self, id: String) {
        self.write(
            "trash task",
            move |ctx| {
                Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "delete the task"),
        );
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
        self.task_purge = ids;
        let (title, body, confirm) = trash_list::forever_prompt(everything);
        self.show_task_confirm(title, body, confirm);
    }

    fn show_task_confirm(&self, title: &str, body: &str, confirm: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<TasksBridge>();
        bridge.set_confirm_title(title.into());
        bridge.set_confirm_body(body.into());
        bridge.set_confirm_text(confirm.into());
        bridge.set_confirm_open(true);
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
        self.task_purge.clear();
        self.task_list_trash = None;
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<TasksBridge>().set_confirm_open(false);
        }
    }

    fn confirm_task_dialog(&mut self) {
        if let Some(list) = self.task_list_trash.take() {
            self.cancel_task_confirm();
            self.trash_task_list(list);
            return;
        }
        let ids = std::mem::take(&mut self.task_purge);
        self.cancel_task_confirm();
        if ids.is_empty() {
            return;
        }
        self.write(
            "purge tasks",
            move |ctx| Ok(trash_list::purge_writes(ctx, &ids)),
            report(&self.ui, "delete it"),
        );
    }

    fn add_task_list(&self, name: String, parent_id: Option<String>) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.write(
            "add task list",
            move |ctx| {
                let draft = CoreTaskListDraft {
                    name,
                    parent_id,
                    ..Default::default()
                };
                Ok(vec![ctx.editor.task_list(&new_id(), &draft)?])
            },
            report(&self.ui, "add the list"),
        );
    }
}

impl Controller {
    /// Every visible task as an export file, and how many tasks it holds.
    pub(super) fn export_document(&self) -> Option<(String, usize)> {
        let Source::Live(vault) = &self.source else {
            return None;
        };
        let hidden = trash::hidden(vault);
        let tasks: Vec<CoreTask> = vault
            .tasks()
            .filter(|task| !hidden.contains(&task.id))
            .cloned()
            .collect();
        let lists: Vec<CoreTaskList> = vault
            .task_lists()
            .filter(|list| !hidden.contains(&list.id))
            .cloned()
            .collect();
        let now = jiff::Timestamp::now().to_string();
        Some((task_export(&tasks, &lists, &now), tasks.len()))
    }

    /// Asks where to save, then writes the export file.
    fn export_tasks(&self) {
        let Some((text, count)) = self.export_document() else {
            return;
        };
        let name = format!(
            "sealbook-tasks-{}.json",
            &jiff::Timestamp::now().to_string()[..10]
        );
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Export tasks")
                .set_file_name(name)
                .add_filter("JSON", &["json"])
                .save_file()
                .await
            else {
                return;
            };
            match file.write(text.as_bytes()).await {
                Ok(()) => toast(&ui, &format!("Exported {count} tasks"), false),
                Err(error) => toast(&ui, &format!("Could not export the tasks: {error}"), true),
            }
        });
    }

    fn pick_task_import(&self) {
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Import tasks")
                .add_filter("JSON", &["json"])
                .pick_file()
                .await
            else {
                return;
            };
            let bytes = file.read().await;
            with_controller(|controller| controller.import_tasks(&bytes));
        });
    }

    /// Reads an export file and adds its tasks to the viewed list.
    fn import_tasks(&self, bytes: &[u8]) {
        if bytes.len() > MAX_IMPORT_BYTES {
            toast(&self.ui, "Import files must be 32 MB or smaller.", true);
            return;
        }
        let parsed = std::str::from_utf8(bytes)
            .map_err(|_| "That file is not text.".to_string())
            .and_then(|text| task_import(text).map_err(|error| error.to_string()));
        let import = match parsed {
            Ok(import) if !import.tasks.is_empty() => import,
            Ok(_) => {
                toast(&self.ui, "No tasks could be read from that file.", true);
                return;
            }
            Err(message) => {
                toast(&self.ui, &message, true);
                return;
            }
        };
        let target = match &self.task_view {
            TaskView::List(id) => id.clone(),
            _ => default_task_list_id(),
        };
        let count = import.tasks.len();
        let skipped = import.skipped;
        let ui = self.ui.clone();
        self.write(
            "import tasks",
            move |ctx| {
                model::import_drafts(import, &target, new_id)
                    .iter()
                    .map(|(id, draft)| ctx.editor.task(id, draft))
                    .collect()
            },
            move |error| match error {
                Some(error) => toast(&ui, &format!("Could not import the tasks: {error}"), true),
                None => {
                    let skipped_note = match skipped {
                        0 => String::new(),
                        n => format!(" {n} had no title and were skipped."),
                    };
                    toast(
                        &ui,
                        &format!("Imported {count} tasks.{skipped_note}"),
                        false,
                    );
                }
            },
        );
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<TasksBridge>();
    let shared = Rc::clone(controller);
    bridge.on_select_view(move |key| shared.borrow_mut().select_task_view(&key));
    let shared = Rc::clone(controller);
    bridge.on_set_search(move |query| {
        let mut controller = shared.borrow_mut();
        controller.task_query = query.into();
        controller.refresh_tasks();
    });
    let shared = Rc::clone(controller);
    bridge.on_add_task(move |title| shared.borrow().add_task(title.into()));
    let shared = Rc::clone(controller);
    bridge.on_toggle(move |id| shared.borrow().toggle_task(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_trash_task(move |id| shared.borrow().trash_task(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_select_task(move |id| shared.borrow_mut().select_task(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_close_detail(move || shared.borrow_mut().close_task_detail());
    let shared = Rc::clone(controller);
    bridge.on_save_task(move |form| shared.borrow().save_task(form));
    let shared = Rc::clone(controller);
    bridge.on_add_subtask(move |parent, title| {
        shared.borrow().add_subtask(parent.into(), title.into());
    });
    let shared = Rc::clone(controller);
    bridge.on_set_parent(move |index| {
        shared
            .borrow()
            .set_task_parent(usize::try_from(index).unwrap_or(0))
    });
    let shared = Rc::clone(controller);
    bridge.on_import_tasks(move || shared.borrow().pick_task_import());
    let shared = Rc::clone(controller);
    bridge.on_export_tasks(move || shared.borrow().export_tasks());
    let shared = Rc::clone(controller);
    bridge.on_rename_list(move |name| {
        let controller = shared.borrow();
        if let Some(id) = controller.viewed_list() {
            controller.rename_task_list(id, name.into());
        }
    });
    let shared = Rc::clone(controller);
    bridge.on_archive_list(move || shared.borrow_mut().archive_viewed_list());
    let shared = Rc::clone(controller);
    bridge.on_trash_list(move || {
        let mut controller = shared.borrow_mut();
        if let Some(id) = controller.viewed_list() {
            controller.ask_trash_task_list(id);
        }
    });
    let shared = Rc::clone(controller);
    bridge.on_list_menu(move |id| {
        sectioned(
            shared
                .borrow()
                .list_menu(&id)
                .into_iter()
                .map(|(action, label)| (label, action.tone(), action.section())),
        )
    });
    let shared = Rc::clone(controller);
    bridge.on_list_menu_chosen(move |id, index| {
        shared
            .borrow_mut()
            .list_menu_chosen(id.into(), usize::try_from(index).unwrap_or(usize::MAX));
    });
    let shared = Rc::clone(controller);
    bridge.on_commit_list_name(move |id, name| {
        shared.borrow_mut().commit_list_name(id.into(), name.into());
    });
    let shared = Rc::clone(controller);
    bridge.on_commit_sublist(move |name| shared.borrow_mut().commit_sublist(name.into()));
    let shared = Rc::clone(controller);
    bridge.on_cancel_naming(move || shared.borrow_mut().start_naming_list(Naming::default()));
    let shared = Rc::clone(controller);
    bridge.on_restore(move |id| shared.borrow().restore_task(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_ask_purge(move |id| shared.borrow_mut().ask_purge_tasks(vec![id.into()], false));
    let shared = Rc::clone(controller);
    bridge.on_ask_empty_trash(move || shared.borrow_mut().ask_empty_task_trash());
    let shared = Rc::clone(controller);
    bridge.on_confirm(move || shared.borrow_mut().confirm_task_dialog());
    let shared = Rc::clone(controller);
    bridge.on_cancel_confirm(move || shared.borrow_mut().cancel_task_confirm());
    let shared = Rc::clone(controller);
    bridge.on_add_list(move |name| shared.borrow().add_task_list(name.into(), None));
}

/// Debug-only helpers for `--drive`, which has no file dialog to press.
#[cfg(debug_assertions)]
pub fn export_text() -> String {
    let mut text = String::new();
    with_controller(|controller| {
        text = controller
            .export_document()
            .map(|doc| doc.0)
            .unwrap_or_default();
    });
    text
}

#[cfg(debug_assertions)]
pub fn import_bytes(bytes: &[u8]) {
    with_controller(|controller| controller.import_tasks(bytes));
}
