//! Calendar settings on this device, and the data dialog: bulk edit, import
//! and export. As the web's Settings → Calendar.

use crate::DialogOwner;

use jiff::Timestamp;
use sealbook_core::{
    CoreCalendar, CoreCalendarDraft, CoreCalendarEventDraft, CALENDAR_EVENT_CONTENT_TYPE,
};
use sealbook_vault::calendar::{event_day, event_draft, utc_offset_label};
use sealbook_vault::edits::new_id;

use slint::{ComponentHandle, SharedString};
use zeroize::Zeroizing;

use super::calendar::Confirm;
use super::{toast, with_controller, Controller, Shared};
use crate::app::menu::plain;
use crate::app::models::strings;
use crate::auth::{hand_over, secret};
use crate::calendar::bridge::hex_color;
use crate::calendar::bulk::{self, BulkForm, LISTED_MATCHES, MATCH_KINDS, TITLE_ACTIONS};
use crate::calendar::io::{self, Import};
use crate::calendar::model;
use crate::calendar::prefs::{system_timezone, DATE_LEADS, DATE_TIMES};
use crate::display::counted;
use crate::files;
use crate::images;
use crate::{AppWindow, BulkFields, BulkRow, CalendarBridge, DialogKind, ShellBridge};

/// Time zones listed under the search field.
const ZONE_MATCHES: usize = 6;

#[derive(Default)]
pub struct DataState {
    tab: i32,
    bulk: BulkForm,
    busy: bool,
    notice: Option<(String, bool)>,
    import: Option<Import>,
    /// The chosen target; `None` creates a calendar.
    import_target: Option<String>,
    import_name: String,
    export_source: Option<String>,
    export_json: bool,
}

fn zone_label(name: &str) -> String {
    format!("{name}  [{}]", utc_offset_label(name, Timestamp::now()))
}

fn zone_matches(query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase().replace(' ', "_");
    if query.is_empty() {
        return Vec::new();
    }
    let mut names: Vec<String> = jiff::tz::db()
        .available()
        .map(|name| name.to_string())
        .filter(|name| name.to_lowercase().contains(&query))
        .collect();
    names.sort();
    names.truncate(ZONE_MATCHES);
    names
}

/// Calendars in the order the menus list them, archived included.
fn menu_calendars<'a>(calendars: &[&'a CoreCalendar]) -> Vec<&'a CoreCalendar> {
    model::sort_calendars(calendars)
}

impl Controller {
    pub(super) fn show_calendar_settings(&self) {
        let prefs = &self.calendar.prefs;
        let label = match &prefs.timezone {
            Some(name) => zone_label(name),
            None => format!("System: {}", zone_label(&system_timezone())),
        };
        self.with_calendar(|bridge| {
            bridge.set_week_start_index(i32::from(prefs.week_start));
            bridge.set_zone_label(label.into());
            bridge.set_notifications(prefs.notifications);
            bridge.set_date_reminders(prefs.date_reminders);
            bridge.set_date_lead_index(
                DATE_LEADS
                    .iter()
                    .position(|days| *days == prefs.date_lead_days)
                    .map_or(-1, |at| at as i32),
            );
            bridge.set_date_time_index(
                DATE_TIMES
                    .iter()
                    .position(|minutes| *minutes == prefs.date_minutes)
                    .map_or(-1, |at| at as i32),
            );
        });
    }

    fn changed_calendar_prefs(&mut self) {
        self.save_prefs();
        self.show_calendar_settings();
        self.refill_reminders();
        self.calendar_view.reset();
        self.refresh_calendar();
    }

    fn set_week_start(&mut self, index: i32) {
        self.calendar.prefs.week_start = u8::from(index == 1);
        self.changed_calendar_prefs();
    }

    fn search_zone(&mut self, query: &str) {
        self.calendar.zone_matches = zone_matches(query);
        let labels: Vec<String> = self
            .calendar
            .zone_matches
            .iter()
            .map(|name| zone_label(name))
            .collect();
        self.with_calendar(|bridge| bridge.set_zone_matches(strings(&labels)));
    }

    /// Tasks read their due times in the calendar's zone.
    pub(super) fn sync_task_zone(&self) {
        crate::tasks::model::set_zone(&self.calendar.prefs.zone());
    }

    /// Drive and contacts show their dates in the same zone.
    fn changed_zone(&mut self) {
        self.sync_task_zone();
        self.search_zone("");
        self.changed_calendar_prefs();
        self.refresh();
        self.refresh_drive();
    }

    fn pick_zone(&mut self, index: i32) {
        let Some(name) = usize::try_from(index)
            .ok()
            .and_then(|i| self.calendar.zone_matches.get(i).cloned())
        else {
            return;
        };
        self.calendar.prefs.timezone = Some(name);
        self.changed_zone();
    }

    fn use_system_zone(&mut self) {
        self.calendar.prefs.timezone = None;
        self.changed_zone();
    }

    fn set_notifications(&mut self, on: bool) {
        self.calendar.prefs.notifications = on;
        self.changed_calendar_prefs();
    }

    /// A change to the date reminders touches nothing the calendar draws, so it
    /// saves and rebuilds the queue and leaves the grid alone.
    fn changed_date_reminders(&mut self) {
        self.save_prefs();
        self.show_calendar_settings();
        self.refill_reminders();
    }

    pub(super) fn set_date_reminders(&mut self, on: bool) {
        self.calendar.prefs.date_reminders = on;
        self.changed_date_reminders();
    }

    pub(super) fn set_date_lead(&mut self, index: i32) {
        let Some(days) = usize::try_from(index)
            .ok()
            .and_then(|at| DATE_LEADS.get(at))
        else {
            return;
        };
        self.calendar.prefs.date_lead_days = *days;
        self.changed_date_reminders();
    }

    fn set_date_time(&mut self, index: i32) {
        let Some(minutes) = usize::try_from(index)
            .ok()
            .and_then(|at| DATE_TIMES.get(at))
        else {
            return;
        };
        self.calendar.prefs.date_minutes = *minutes;
        self.changed_date_reminders();
    }

    // The data dialog.

    fn open_calendar_data(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<ShellBridge>().set_dialog(DialogKind::None);
        }
        self.calendar.data = Some(DataState::default());
        self.show_data(true);
    }

    fn close_calendar_data(&mut self) {
        if self.calendar.data.as_ref().is_some_and(|data| data.busy) {
            return;
        }
        self.calendar.data = None;
        self.with_calendar(|bridge| bridge.set_data_open(false));
    }

    /// Redraws the dialog; `reload` also refills the typed fields.
    pub(super) fn show_data(&mut self, reload: bool) {
        let timezone = self.calendar.prefs.zone();
        let Some(data) = &self.calendar.data else {
            return;
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let (events, calendars, _) = self.calendar_data();
        let listed = menu_calendars(&calendars);
        let active: Vec<&&CoreCalendar> = listed.iter().filter(|c| !c.archived).collect();
        let name_of = |id: Option<&str>| {
            id.and_then(|id| calendars.iter().find(|c| c.id == id))
                .map_or("Unknown calendar".to_string(), |c| c.name.clone())
        };

        let bridge = ui.global::<CalendarBridge>();
        bridge.set_data_open(true);
        bridge.set_data_tab(data.tab);
        bridge.set_data_busy(data.busy);
        let (notice, error) = data.notice.clone().unwrap_or_default();
        bridge.set_data_notice(notice.into());
        bridge.set_data_notice_error(error);

        let form = &data.bulk;
        let plan = bulk::plan(&events, form, &timezone);
        let selected = plan.selected_count();
        let rows: Vec<BulkRow> = plan
            .rows
            .iter()
            .take(LISTED_MATCHES)
            .map(|(on, change)| {
                let from = name_of(change.event.calendar_id.as_deref());
                let moved = change.calendar_id != change.event.calendar_id;
                let calendar = if moved {
                    format!("{from} → {}", name_of(change.calendar_id.as_deref()))
                } else {
                    from
                };
                let colour = change
                    .event
                    .calendar_id
                    .as_deref()
                    .and_then(|id| calendars.iter().find(|c| c.id == id))
                    .map_or(sealbook_core::DEFAULT_CALENDAR_COLOR, |c| c.color.as_str());
                BulkRow {
                    id: change.event.id.as_str().into(),
                    selected: *on,
                    title: change.event.title.as_str().into(),
                    new_title: if *on && change.title != change.event.title {
                        change.title.as_str().into()
                    } else {
                        SharedString::new()
                    },
                    detail: format!("{} · {calendar}", event_day(&change.event, &timezone)).into(),
                    color: hex_color(colour),
                }
            })
            .collect();
        let mut summary = String::new();
        if form.filtering() {
            summary = format!("{selected} of {} selected", plan.rows.len());
            if plan.rows.len() > LISTED_MATCHES {
                summary.push_str(&format!(" · first {LISTED_MATCHES} listed"));
            }
            if plan.unreadable > 0 {
                summary.push_str(&format!(
                    " · {} from a newer app version left out",
                    plan.unreadable
                ));
            }
        }
        let changes = plan.changes().count();
        bridge.set_bulk_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
        bridge.set_bulk_summary(summary.into());
        bridge.set_bulk_all_selected(selected > 0 && selected == plan.rows.len());
        bridge.set_bulk_some_selected(selected > 0 && selected < plan.rows.len());
        bridge.set_bulk_selected_count(selected as i32);
        bridge.set_bulk_change_count(changes as i32);

        let position = |list: &[&CoreCalendar], id: &Option<String>| {
            id.as_ref()
                .and_then(|id| list.iter().position(|c| &c.id == id))
                .map_or(0, |i| i as i32 + 1)
        };
        let active: Vec<&CoreCalendar> = active.into_iter().copied().collect();
        bridge.set_match_choices(plain(MATCH_KINDS.iter().map(|m| m.1.to_string())));
        bridge.set_bulk_calendar_choices(plain(
            std::iter::once("All calendars".to_string())
                .chain(listed.iter().map(|c| c.name.clone())),
        ));
        bridge.set_title_choices(plain(TITLE_ACTIONS.iter().map(|s| s.to_string())));
        bridge.set_target_choices(plain(
            std::iter::once("Leave where they are".to_string())
                .chain(active.iter().map(|c| c.name.clone())),
        ));
        let mut fields = BulkFields {
            text: form.text.as_str().into(),
            match_index: form.match_index as i32,
            case_sensitive: form.case_sensitive,
            calendar_index: position(&listed, &form.calendar),
            from: form.from.as_str().into(),
            to: form.to.as_str().into(),
            title_action: form.title_action as i32,
            find: form.find.as_str().into(),
            replace: form.replace.as_str().into(),
            title_text: form.title_text.as_str().into(),
            target_index: position(&active, &form.target),
        };
        // "Remove the matched text" lapses when there is no match to remove.
        if form.title_action == 1 && !form.can_strip() {
            fields.title_action = 0;
        }
        bridge.set_bulk(fields);

        let import = data.import.as_ref();
        bridge.set_import_count(import.map_or(0, |i| i.events.len()) as i32);
        if let Some(import) = import {
            let mut summary = format!(
                "Detected {} · {} found",
                import.format,
                counted(import.events.len(), "event")
            );
            if import.skipped > 0 {
                summary.push_str(&format!(" · {} unreadable and skipped", import.skipped));
            }
            if import.dropped_rules > 0 {
                summary.push_str(&format!(
                    " · {} not supported",
                    counted(import.dropped_rules as usize, "repeat rule")
                ));
            }
            bridge.set_import_summary(summary.into());
            let preview: Vec<String> = import
                .events
                .iter()
                .take(3)
                .map(|e| {
                    let start: String = e.start.chars().take(16).collect();
                    format!("{} · {}", e.title, start.replace('T', " "))
                })
                .collect();
            bridge.set_import_preview(strings(&preview));
        }
        bridge.set_import_target_choices(plain(
            active
                .iter()
                .map(|c| c.name.clone())
                .chain(std::iter::once("New calendar...".to_string())),
        ));
        let target_index = data
            .import_target
            .as_ref()
            .and_then(|id| active.iter().position(|c| &c.id == id));
        bridge.set_import_target_index(target_index.unwrap_or(active.len()) as i32);
        bridge.set_import_creating(target_index.is_none());
        bridge.set_import_new_name(data.import_name.as_str().into());

        let count = |id: Option<&str>| {
            events
                .iter()
                .filter(|e| id.is_none() || e.calendar_id.as_deref() == id)
                .count()
        };
        bridge.set_export_source_choices(plain(
            std::iter::once(format!("All calendars ({})", count(None))).chain(
                listed
                    .iter()
                    .map(|c| format!("{} ({})", c.name, count(Some(&c.id)))),
            ),
        ));
        bridge.set_export_source_index(position(&listed, &data.export_source));
        bridge.set_export_format_index(i32::from(data.export_json));
        bridge.set_export_count(count(data.export_source.as_deref()) as i32);
        if reload {
            bridge.set_data_revision(bridge.get_data_revision() + 1);
        }
    }

    fn change_data(&mut self, change: impl FnOnce(&mut DataState)) {
        if let Some(data) = &mut self.calendar.data {
            change(data);
            self.show_data(false);
        }
    }

    fn select_data_tab(&mut self, tab: i32) {
        self.change_data(|data| {
            data.tab = tab;
            data.notice = None;
        });
        self.show_data(true);
    }

    /// A new search starts with every match ticked.
    fn bulk_text(&mut self, field: &str, value: String) {
        self.change_data(|data| {
            let form = &mut data.bulk;
            let target = match field {
                "text" => &mut form.text,
                "from" => &mut form.from,
                "to" => &mut form.to,
                "find" => &mut form.find,
                "replace" => &mut form.replace,
                "title-text" => &mut form.title_text,
                _ => return,
            };
            *target = value;
            if matches!(field, "text" | "from" | "to") {
                form.excluded.clear();
                data.notice = None;
            }
        });
    }

    fn bulk_choose(&mut self, what: &str, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let (_, calendars, _) = self.calendar_data();
        let listed = menu_calendars(&calendars);
        let pick = |list: Vec<&CoreCalendar>| {
            index
                .checked_sub(1)
                .and_then(|i| list.get(i).map(|c| c.id.clone()))
        };
        let source = pick(listed.clone());
        let target = pick(listed.into_iter().filter(|c| !c.archived).collect());
        self.change_data(|data| match what {
            "match" => {
                data.bulk.match_index = index;
                data.bulk.excluded.clear();
            }
            "calendar" => {
                data.bulk.calendar = source;
                data.bulk.excluded.clear();
            }
            "title" => data.bulk.title_action = index,
            "target" => data.bulk.target = target,
            _ => {}
        });
    }

    fn bulk_toggle(&mut self, id: String) {
        self.change_data(|data| {
            if !data.bulk.excluded.remove(&id) {
                data.bulk.excluded.insert(id);
            }
        });
    }

    fn bulk_toggle_all(&mut self) {
        let timezone = self.calendar.prefs.zone();
        let Some(data) = &self.calendar.data else {
            return;
        };
        let (events, _, _) = self.calendar_data();
        let plan = bulk::plan(&events, &data.bulk, &timezone);
        let all = plan.selected_count() == plan.rows.len();
        let excluded = if all {
            plan.rows.iter().map(|(_, c)| c.event.id.clone()).collect()
        } else {
            Default::default()
        };
        self.change_data(|data| data.bulk.excluded = excluded);
    }

    /// The writes are done: say how it went.
    fn data_finished(&mut self, error: Option<String>, success: String, failure: &str) {
        let ok = error.is_none();
        let notice = match error {
            Some(error) => (format!("{failure}: {error}"), true),
            None => (success, false),
        };
        self.change_data(|data| {
            data.busy = false;
            data.notice = Some(notice);
            if ok {
                data.bulk.excluded.clear();
                data.import = None;
                data.import_name.clear();
            }
        });
        self.show_data(true);
    }

    fn bulk_apply(&mut self) {
        let timezone = self.calendar.prefs.zone();
        let Some(data) = &self.calendar.data else {
            return;
        };
        if data.busy {
            return;
        }
        let (events, _, _) = self.calendar_data();
        let writes: Vec<(String, CoreCalendarEventDraft)> =
            bulk::plan(&events, &data.bulk, &timezone)
                .changes()
                .map(|change| {
                    let mut draft = event_draft(change.event.clone());
                    draft.title = change.title.clone();
                    draft.calendar_id = change.calendar_id.clone();
                    (change.event.id.clone(), draft)
                })
                .collect();
        if writes.is_empty() {
            return;
        }
        let done = format!("Updated {}.", counted(writes.len(), "event"));
        self.change_data(|data| data.busy = true);
        self.write(
            "bulk edit events",
            move |ctx| {
                writes
                    .iter()
                    .map(|(id, draft)| ctx.editor.event(id, draft))
                    .collect()
            },
            move |error| {
                with_controller(|c| c.data_finished(error, done, "Nothing was updated"));
            },
        );
    }

    fn bulk_selection(&self) -> Vec<String> {
        let timezone = self.calendar.prefs.zone();
        let Some(data) = &self.calendar.data else {
            return Vec::new();
        };
        let (events, _, _) = self.calendar_data();
        bulk::plan(&events, &data.bulk, &timezone)
            .selected()
            .map(|change| change.event.id.clone())
            .collect()
    }

    fn ask_bulk_delete(&mut self) {
        let ids = self.bulk_selection();
        if ids.is_empty() {
            return;
        }
        let count = counted(ids.len(), "event");
        self.calendar.confirm = Some(Confirm::BulkDelete(ids));
        self.ask(
            DialogOwner::Calendar,
            &format!("Delete {count}?"),
            "They are removed from your vault on every device. This does not go through the trash and cannot be undone.",
            &format!("Delete {count}"),
            true,
        );
    }

    /// Deletes for good, as the web's bulk delete does.
    pub(super) fn bulk_delete_confirmed(&mut self, ids: Vec<String>) {
        let done = format!("Deleted {}.", counted(ids.len(), "event"));
        self.change_data(|data| data.busy = true);
        self.write(
            "bulk delete events",
            move |ctx| {
                Ok(ids
                    .iter()
                    .map(|id| ctx.editor.delete(id, CALENDAR_EVENT_CONTENT_TYPE))
                    .collect())
            },
            move |error| {
                with_controller(|c| c.data_finished(error, done, "Nothing was deleted"));
            },
        );
    }

    fn pick_calendar_import(&self) {
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Import events")
                .add_filter("Calendar", &io::EXTENSIONS)
                .pick_file()
                .await
            else {
                return;
            };
            let name = file.file_name();
            let path = file.path().to_path_buf();
            let read =
                images::off_thread(move || files::read_capped(&path, io::MAX_FILE_BYTES as u64))
                    .await;
            let bytes = match read {
                Some(Ok(Some(bytes))) => bytes,
                // One byte over, so the parser refuses it in its own words.
                Some(Ok(None)) => vec![0; io::MAX_FILE_BYTES + 1],
                Some(Err(_)) | None => {
                    let message = format!("Could not read \"{name}\".");
                    with_controller(|c| {
                        c.change_data(|data| {
                            data.import = None;
                            data.notice = Some((message, true));
                        });
                    });
                    return;
                }
            };
            with_controller(|c| c.load_calendar_import(&name, &bytes));
        });
    }

    pub(super) fn load_calendar_import(&mut self, name: &str, bytes: &[u8]) {
        let parsed = io::read_import(name, bytes, &self.calendar.prefs.zone());
        let first = {
            let (_, calendars, _) = self.calendar_data();
            model::first_active(&calendars)
        };
        self.change_data(|data| match parsed {
            Ok(import) => {
                data.import = Some(import);
                data.import_target = first;
                data.notice = None;
            }
            Err(message) => {
                data.import = None;
                data.notice = Some((message, true));
            }
        });
    }

    fn cancel_calendar_import(&mut self) {
        self.change_data(|data| {
            data.import = None;
            data.import_name.clear();
            data.notice = None;
        });
    }

    fn choose_import_target(&mut self, index: i32) {
        let (_, calendars, _) = self.calendar_data();
        let id = usize::try_from(index).ok().and_then(|i| {
            menu_calendars(&calendars)
                .into_iter()
                .filter(|c| !c.archived)
                .nth(i)
                .map(|c| c.id.clone())
        });
        self.change_data(|data| data.import_target = id);
    }

    /// Writes the events, and the new calendar if there is one, in a single
    /// edit, so a failure leaves nothing behind.
    pub(super) fn run_calendar_import(&mut self) {
        let Some(data) = &self.calendar.data else {
            return;
        };
        if data.busy {
            return;
        }
        let Some(import) = &data.import else { return };
        let (_, calendars, _) = self.calendar_data();
        let (calendar_id, new_calendar, name) = match &data.import_target {
            Some(id) => {
                let name = calendars
                    .iter()
                    .find(|c| &c.id == id)
                    .map_or("your calendar".to_string(), |c| c.name.clone());
                (id.clone(), None, name)
            }
            None => {
                let name = data.import_name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                let draft = CoreCalendarDraft {
                    name: name.clone(),
                    color: model::next_calendar_color(&calendars),
                    ..CoreCalendarDraft::default()
                };
                (new_id(), Some(draft), name)
            }
        };
        let events: Vec<CoreCalendarEventDraft> = import
            .events
            .iter()
            .map(|event| CoreCalendarEventDraft {
                calendar_id: Some(calendar_id.clone()),
                ..event.clone()
            })
            .collect();
        let mut done = format!(
            "Imported {} into \"{name}\".",
            counted(events.len(), "event")
        );
        if import.skipped > 0 {
            done.push_str(&format!(
                " {} could not be read and were skipped.",
                import.skipped
            ));
        }
        if import.dropped_rules > 0 {
            done.push_str(&format!(
                " {} repeated by a rule that is not supported and came in once.",
                import.dropped_rules
            ));
        }
        self.change_data(|data| data.busy = true);
        self.write(
            "import events",
            move |ctx| {
                let mut writes = Vec::with_capacity(events.len() + 1);
                if let Some(draft) = &new_calendar {
                    writes.push(ctx.editor.calendar(&calendar_id, draft)?);
                }
                for event in &events {
                    writes.push(ctx.editor.event(&new_id(), event)?);
                }
                Ok(writes)
            },
            move |error| {
                with_controller(|c| c.data_finished(error, done, "Import failed"));
            },
        );
    }

    fn choose_export(&mut self, what: &str, index: i32) {
        let (_, calendars, _) = self.calendar_data();
        let source = usize::try_from(index)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| menu_calendars(&calendars).get(i).map(|c| c.id.clone()));
        self.change_data(|data| match what {
            "source" => data.export_source = source,
            "format" => data.export_json = index == 1,
            _ => {}
        });
    }

    /// The text to save and its suggested file name.
    pub(super) fn calendar_export_document(&self) -> Option<(String, String, usize)> {
        let data = self.calendar.data.as_ref()?;
        let (events, calendars, _) = self.calendar_data();
        let source = data.export_source.as_deref();
        let chosen: Vec<_> = events
            .into_iter()
            .filter(|e| source.is_none() || e.calendar_id.as_deref() == source)
            .collect();
        if chosen.is_empty() {
            return None;
        }
        let name = source
            .and_then(|id| calendars.iter().find(|c| c.id == id))
            .map_or("Sealbook".to_string(), |c| c.name.clone());
        let now = Timestamp::now().to_string();
        let (extension, text) = if data.export_json {
            ("json", io::export_json(&chosen))
        } else {
            ("ics", io::export_ics(&chosen, &name, &now))
        };
        Some((
            text,
            io::export_file_name(&name, &now[..10], extension),
            chosen.len(),
        ))
    }

    /// Writing decrypted events to a file takes the password, checked on this
    /// device, so it is not one click on a session someone else is sitting at.
    fn run_calendar_export(&mut self, password: Zeroizing<String>) {
        let Some(vault) = &self.vault else {
            self.change_data(|data| {
                data.notice = Some(("This is demo data, so it can't be exported.".into(), true));
            });
            return;
        };
        if password.is_empty() {
            return;
        }
        let check = vault.check_password(hand_over(password));
        let session = self.session();
        self.change_data(|data| {
            data.busy = true;
            data.notice = None;
        });
        let _ = slint::spawn_local(async move {
            let right = check.await.unwrap_or(false);
            let mut document = None;
            with_controller(|c| {
                c.change_data(|data| data.busy = false);
                if right {
                    document = c.calendar_export_document();
                } else {
                    c.change_data(|data| data.notice = Some(("Wrong password.".into(), true)));
                }
            });
            let Some((text, name, count)) = document else {
                return;
            };
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Export events")
                .set_file_name(&name)
                .save_file()
                .await
            else {
                return;
            };
            let result = super::export::write_export(&session, &file, &text).await;
            with_controller(|c| {
                let notice = match result {
                    Ok(()) => (
                        format!(
                            "Exported {} as \"{}\".",
                            counted(count, "event"),
                            file.file_name()
                        ),
                        false,
                    ),
                    Err(error) => (format!("Export failed: {error}"), true),
                };
                if c.calendar.data.is_some() {
                    c.change_data(|data| data.notice = Some(notice));
                } else {
                    toast(&c.ui, &notice.0, notice.1);
                }
            });
        });
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<CalendarBridge>();
    define_on!(bridge, controller);
    on!(on_set_week_start, |c, index| c.set_week_start(index));
    on!(on_search_zone, |c, query| c.search_zone(&query));
    on!(on_pick_zone, |c, index| c.pick_zone(index));
    on!(on_use_system_zone, |c| c.use_system_zone());
    on!(on_set_notifications, |c, on| c.set_notifications(on));
    on!(on_set_date_reminders, |c, on| c.set_date_reminders(on));
    on!(on_set_date_lead, |c, index| c.set_date_lead(index));
    on!(on_set_date_time, |c, index| c.set_date_time(index));
    on!(on_open_data, |c| c.open_calendar_data());
    on!(on_close_data, |c| c.close_calendar_data());
    on!(on_select_data_tab, |c, tab| c.select_data_tab(tab));
    on!(on_bulk_text, |c, field, value| c
        .bulk_text(&field, value.into()));
    on!(on_bulk_choose, |c, what, index| c.bulk_choose(&what, index));
    on!(on_bulk_toggle_case, |c| c.change_data(|d| {
        d.bulk.case_sensitive = !d.bulk.case_sensitive;
        d.bulk.excluded.clear();
    }));
    on!(on_bulk_toggle, |c, id| c.bulk_toggle(id.into()));
    on!(on_bulk_toggle_all, |c| c.bulk_toggle_all());
    on!(on_bulk_apply, |c| c.bulk_apply());
    on!(on_bulk_delete, |c| c.ask_bulk_delete());
    on!(on_pick_import, |c| c.pick_calendar_import());
    on!(on_cancel_import, |c| c.cancel_calendar_import());
    on!(on_choose_import_target, |c, index| c
        .choose_import_target(index));
    on!(on_name_import_calendar, |c, name| c
        .change_data(|d| d.import_name = name.into()));
    on!(on_run_import, |c| c.run_calendar_import());
    on!(on_choose_export, |c, what, index| c
        .choose_export(&what, index));
    on!(on_run_export, |c, password| c
        .run_calendar_export(secret(&password)));
}
