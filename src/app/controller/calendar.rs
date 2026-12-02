//! The Calendar screen's half of the controller: what it shows, the event
//! dialog, and the writes its actions make.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::Zoned;
use sealbook_core::{
    alert_label, alert_presets, default_calendar_id, CoreCalendar, CoreCalendarEvent, CoreTask,
    MAX_EVENT_ALERTS,
};
use sealbook_vault::calendar::{due_task_marks, resolve_event, search_events, TaskMark};
use sealbook_vault::edits::new_id;
use sealbook_vault::trash;

use slint::{ComponentHandle, ModelRc, VecModel};

use super::calendar_data::DataState;
use super::{report, toast, Controller, Shared, Source};
use crate::app::menu::sectioned;
use crate::app::trash_list::{self, TrashRowData};
use crate::calendar::bridge::{entries, hex_color, menu_items, strings};
use crate::calendar::layout::{day_key, parse_day};
use crate::calendar::model::{
    self, CalendarAction, Context, Cursor, DayEntry, Editing, Mode, Repeat, RepeatEnd, FREQUENCIES,
    FREQUENCY_LABELS,
};
use crate::calendar::prefs::CalendarPrefs;
use crate::contacts::books::PALETTE;
use crate::{AccentOption, AppWindow, CalendarBridge, EventForm};

/// Suggestions the participant field offers at once, as the web's.
const MAX_SUGGESTIONS: usize = 6;

/// A confirmation the calendar screen is asking for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Confirm {
    Purge(String),
    Delete(String),
    BulkDelete(Vec<String>),
    /// Delete these from the trash for good.
    Forever(Vec<String>),
}

/// What the Calendar screen is looking at, kept on the controller.
pub struct CalendarState {
    pub(super) prefs: CalendarPrefs,
    cursor: Option<Cursor>,
    trash_open: bool,
    editing: Option<Editing>,
    saving: bool,
    hover: Option<Date>,
    query: String,
    /// The last search's results, as (stored event id, day).
    results: Vec<(String, String)>,
    pub(super) confirm: Option<Confirm>,
    pub(super) data: Option<DataState>,
    pub(super) zone_matches: Vec<String>,
    /// The default calendar has been checked for this session.
    ensured_default: bool,
    /// A sync round has finished since unlocking, so the model is the server's.
    pub(super) synced: bool,
}

impl CalendarState {
    pub fn new(data_root: Option<&Path>) -> Self {
        Self {
            prefs: data_root.map(CalendarPrefs::load).unwrap_or_default(),
            cursor: None,
            trash_open: false,
            editing: None,
            saving: false,
            hover: None,
            query: String::new(),
            results: Vec::new(),
            confirm: None,
            data: None,
            zone_matches: Vec::new(),
            ensured_default: false,
            synced: false,
        }
    }

    /// Drops what belongs to the session that just locked, keeping device prefs.
    pub fn locked(&mut self) {
        let prefs = std::mem::take(&mut self.prefs);
        *self = Self {
            prefs,
            ..Self::new(None)
        };
    }
}

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or(TimeZone::UTC)
}

/// The calendar's clock: today and the minute of the day in its zone.
fn clock(timezone: &str) -> (Date, i32) {
    let now = Zoned::now().with_time_zone(zone(timezone));
    (
        now.date(),
        i32::from(now.hour()) * 60 + i32::from(now.minute()),
    )
}

pub(super) fn short_date(day: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    parse_day(day)
        .map(|d| {
            format!(
                "{} {} {}",
                d.day(),
                MONTHS[d.month() as usize - 1],
                d.year()
            )
        })
        .unwrap_or_else(|| day.to_string())
}

impl Controller {
    /// The calendars and events not in the trash, and the open tasks' marks.
    pub(super) fn calendar_data(
        &self,
    ) -> (Vec<&CoreCalendarEvent>, Vec<&CoreCalendar>, Vec<&CoreTask>) {
        match &self.source {
            Source::Demo(data) => (
                data.events.iter().collect(),
                data.calendars.iter().collect(),
                Vec::new(),
            ),
            Source::Live(vault) => {
                let hidden: HashSet<String> = trash::hidden(vault);
                (
                    vault.events().filter(|e| !hidden.contains(&e.id)).collect(),
                    vault
                        .calendars()
                        .filter(|c| !hidden.contains(&c.id))
                        .collect(),
                    vault.tasks().filter(|t| !hidden.contains(&t.id)).collect(),
                )
            }
        }
    }

    fn calendar_trash(&self) -> Vec<TrashRowData> {
        let Source::Live(vault) = &self.source else {
            return Vec::new();
        };
        let events: Vec<&CoreCalendarEvent> = vault.events().collect();
        let calendars: Vec<&CoreCalendar> = vault.calendars().collect();
        let roots = trash::roots(vault, jiff::Timestamp::now().as_second());
        model::trash_rows(&roots, &events, &calendars)
    }

    fn tasks_enabled(&self) -> bool {
        match &self.source {
            Source::Demo(_) => false,
            Source::Live(vault) => vault
                .settings()
                .features
                .iter()
                .find(|flag| flag.key == "tasks")
                .is_none_or(|flag| flag.enabled),
        }
    }

    pub(super) fn with_calendar(&self, apply: impl FnOnce(&CalendarBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<CalendarBridge>());
        }
    }

    pub(super) fn refresh_calendar(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let timezone = self.calendar.prefs.zone();
        let (today, now_minutes) = clock(&timezone);
        let cursor = self
            .calendar
            .cursor
            .get_or_insert_with(|| Cursor::at(today))
            .clone();
        let tasks_enabled = self.tasks_enabled();
        let (events, calendars, tasks) = self.calendar_data();
        let marks: Option<BTreeMap<String, Vec<TaskMark>>> =
            (tasks_enabled && self.calendar.prefs.task_overlay).then(|| {
                let now = jiff::Timestamp::now().to_string();
                due_task_marks(tasks.iter().copied(), &now, &timezone)
            });
        let shown_archived: HashSet<String> =
            self.calendar.prefs.shown_archived.iter().cloned().collect();
        let context = Context {
            week_start: self.calendar.prefs.week_start,
            timezone: &timezone,
            today,
            now_minutes,
            shown_archived: &shown_archived,
            task_marks: marks.as_ref(),
        };
        let snapshot = model::build(&events, &calendars, &cursor, &context);
        let hover = self.calendar.hover.map(|day| {
            (
                day,
                model::day_entries(&events, &calendars, day, &context),
                marks
                    .as_ref()
                    .and_then(|marks| marks.get(&day_key(day)).cloned())
                    .unwrap_or_default(),
            )
        });
        // The event being edited may have been deleted on another device.
        let editing_gone = self
            .calendar
            .editing
            .as_ref()
            .and_then(|editing| editing.source.as_ref())
            .is_some_and(|source| !events.iter().any(|event| event.id == source.id));
        let editable = self.vault.is_some();
        drop((events, calendars, tasks));
        let trash = self.calendar_trash();
        self.calendar_view.show_trash(&ui, &trash);
        ui.global::<CalendarBridge>()
            .set_trash_open(self.calendar.trash_open);

        self.calendar_view
            .show(&ui, cursor.mode.index(), &snapshot, self.dark);
        let bridge = ui.global::<CalendarBridge>();
        bridge.set_tasks_enabled(tasks_enabled);
        bridge.set_task_overlay(self.calendar.prefs.task_overlay);
        bridge.set_editable(editable);
        match hover {
            Some((day, list, marks)) => {
                bridge.set_hover_key(day_key(day).into());
                bridge.set_hover_title(
                    model::heading(
                        &Cursor {
                            mode: Mode::Day,
                            selected: day,
                            month: day,
                        },
                        0,
                    )
                    .into(),
                );
                bridge.set_hover_entries(entries(&list));
                let tasks: Vec<DayEntry> = marks
                    .iter()
                    .map(|mark| DayEntry {
                        id: mark.id.clone(),
                        source_id: mark.id.clone(),
                        title: mark.title.clone(),
                        time: mark.time.clone().unwrap_or_else(|| "Due".into()),
                        color: if mark.overdue {
                            "#d27a7a".into()
                        } else {
                            "#8f8f8f".into()
                        },
                    })
                    .collect();
                bridge.set_hover_tasks(entries(&tasks));
            }
            None => bridge.set_hover_key("".into()),
        }
        self.refresh_calendar_search();
        self.show_calendar_settings();
        if self.calendar.data.is_some() {
            self.show_data(false);
        }
        if editing_gone {
            self.close_event_dialog();
        }
    }

    fn calendar_cursor(&mut self) -> &mut Cursor {
        let timezone = self.calendar.prefs.zone();
        self.calendar
            .cursor
            .get_or_insert_with(|| Cursor::at(clock(&timezone).0))
    }

    /// The screen was opened: make sure there is a calendar to put events in.
    fn calendar_opened(&mut self) {
        self.ensure_default_calendar();
        self.calendar_view.reset();
        self.refresh_calendar();
    }

    /// Writes the default calendar if the account has none. Only once a sync
    /// round has finished, since before that the model may simply not have
    /// heard of it yet, and this write to a fixed id would undo its name and
    /// colour everywhere.
    pub(super) fn ensure_default_calendar(&mut self) {
        if self.calendar.ensured_default || !self.calendar.synced {
            return;
        }
        let Source::Live(vault) = &self.source else {
            return;
        };
        self.calendar.ensured_default = true;
        let id = default_calendar_id();
        if vault.calendars().any(|calendar| calendar.id == id) {
            return;
        }
        let draft = model::default_calendar_draft();
        self.write(
            "create the default calendar",
            move |ctx| Ok(vec![ctx.editor.calendar(&id, &draft)?]),
            report(&self.ui, "create the default calendar"),
        );
    }

    fn select_calendar_mode(&mut self, index: i32) {
        self.calendar_cursor().mode = Mode::from_index(index);
        self.refresh_calendar();
    }

    fn step_calendar(&mut self, direction: i32) {
        self.calendar.hover = None;
        self.calendar_cursor().step(i64::from(direction.signum()));
        self.refresh_calendar();
    }

    fn calendar_today(&mut self) {
        let (today, _) = clock(&self.calendar.prefs.zone());
        self.calendar_cursor().select(today);
        if let Some(cursor) = &mut self.calendar.cursor {
            cursor.month = today.first_of_month();
        }
        self.refresh_calendar();
    }

    fn toggle_calendar_trash(&mut self) {
        self.calendar.trash_open = !self.calendar.trash_open;
        // The search results hang over the grid the trash replaces.
        self.calendar.query.clear();
        self.calendar.hover = None;
        self.with_calendar(|bridge| bridge.set_search_query("".into()));
        self.refresh_calendar();
    }

    fn restore_from_calendar_trash(&self, id: String) {
        self.write(
            "restore from the calendar trash",
            move |ctx| trash_list::restore_writes(ctx, &id),
            report(&self.ui, "restore it"),
        );
    }

    fn ask_calendar_purge(&mut self, ids: Vec<String>, everything: bool) {
        if ids.is_empty() {
            return;
        }
        self.calendar.confirm = Some(Confirm::Forever(ids));
        let (title, body, action) = trash_list::forever_prompt(everything);
        self.with_calendar(|bridge| {
            bridge.set_confirm_title(title.into());
            bridge.set_confirm_body(body.into());
            bridge.set_confirm_text(action.into());
            bridge.set_confirm_open(true);
        });
    }

    fn ask_empty_calendar_trash(&mut self) {
        let ids = self
            .calendar_trash()
            .into_iter()
            .map(|row| row.id)
            .collect();
        self.ask_calendar_purge(ids, true);
    }

    /// The sidebar title: this month from today, with the search cleared.
    fn calendar_home(&mut self) {
        self.calendar.trash_open = false;
        let (today, _) = clock(&self.calendar.prefs.zone());
        self.calendar.cursor = Some(Cursor::at(today));
        self.calendar.query.clear();
        self.calendar.hover = None;
        self.with_calendar(|bridge| bridge.set_search_query("".into()));
        self.refresh_calendar();
    }

    pub(super) fn select_calendar_day(&mut self, key: &str) {
        let Some(day) = parse_day(key) else { return };
        self.calendar.trash_open = false;
        self.calendar_cursor().select(day);
        self.refresh_calendar();
    }

    /// Opens an event from search: its next day from today, with the editor over it.
    pub(super) fn focus_event(&mut self, id: &str) {
        let Some(day) = self.event_search_days(&[id]).remove(id) else {
            return;
        };
        self.calendar.query.clear();
        self.calendar.hover = None;
        self.with_calendar(|bridge| bridge.set_search_query("".into()));
        self.select_calendar_day(&day);
        self.open_calendar_event(id);
    }

    /// The day search shows each of these events on: its own, or for a repeating
    /// one the next from today.
    pub(super) fn event_search_days(&self, ids: &[&str]) -> HashMap<String, String> {
        if ids.is_empty() {
            return HashMap::new();
        }
        let timezone = self.calendar.prefs.zone();
        let today = day_key(clock(&timezone).0);
        let (events, calendars, _) = self.calendar_data();
        events
            .iter()
            .filter(|event| ids.contains(&event.id.as_str()))
            .map(|event| {
                let found = resolve_event(event, &calendars, &today, &timezone);
                (event.id.clone(), found.day)
            })
            .collect()
    }

    /// A year view day opens in the day view.
    fn open_calendar_day(&mut self, key: &str) {
        let Some(day) = parse_day(key) else { return };
        let cursor = self.calendar_cursor();
        cursor.select(day);
        cursor.mode = Mode::Day;
        self.refresh_calendar();
    }

    fn hover_calendar_day(&mut self, key: &str) {
        self.calendar.hover = parse_day(key);
        self.refresh_calendar();
    }

    fn refresh_calendar_search(&mut self) {
        let query = self.calendar.query.clone();
        let timezone = self.calendar.prefs.zone();
        let today = day_key(clock(&timezone).0);
        let (events, calendars, _) = self.calendar_data();
        // An archived calendar's events stay out of search, as out of the grid.
        let archived: HashSet<&str> = calendars
            .iter()
            .filter(|c| c.archived)
            .map(|c| c.id.as_str())
            .collect();
        let searchable = events.iter().copied().filter(|e| {
            !e.calendar_id
                .as_deref()
                .is_some_and(|id| archived.contains(id))
        });
        let found = search_events(searchable, &calendars, &query, &today, &timezone);
        let rows: Vec<DayEntry> = found
            .iter()
            .map(|result| DayEntry {
                id: result.event.id.clone(),
                source_id: result.event.id.split(':').next().unwrap_or("").to_string(),
                title: result.event.title.clone(),
                time: match &result.time {
                    Some(time) => format!("{} · {time}", short_date(&result.day)),
                    None => short_date(&result.day),
                },
                color: result.color.clone(),
            })
            .collect();
        self.calendar.results = rows
            .iter()
            .zip(&found)
            .map(|(row, result)| (row.source_id.clone(), result.day.clone()))
            .collect();
        self.with_calendar(|bridge| bridge.set_search_results(entries(&rows)));
    }

    fn search_calendar(&mut self, query: String) {
        self.calendar.query = query;
        self.refresh_calendar_search();
    }

    fn pick_calendar_result(&mut self, source_id: &str) {
        let Some((_, day)) = self
            .calendar
            .results
            .iter()
            .find(|(id, _)| id == source_id)
            .cloned()
        else {
            return;
        };
        if let Some(day) = parse_day(&day) {
            self.calendar_cursor().select(day);
        }
        self.calendar.query.clear();
        self.with_calendar(|bridge| bridge.set_search_query("".into()));
        self.refresh_calendar();
        self.open_calendar_event(source_id);
    }

    // The event dialog.

    fn new_calendar_event(&mut self, key: &str, hour: i32) {
        if self.vault.is_none() {
            toast(&self.ui, "This is demo data, so it can't be changed.", true);
            return;
        }
        // The header's button names no day: it means the selected one.
        let day = parse_day(key).unwrap_or_else(|| self.calendar_cursor().selected);
        self.calendar_cursor().select(day);
        let (_, calendars, _) = self.calendar_data();
        let calendar_id = model::first_active(&calendars).unwrap_or_else(default_calendar_id);
        let hour = (hour >= 0).then_some(hour);
        self.calendar.editing = Some(model::new_event(day, hour, &calendar_id));
        self.show_event_dialog(true);
        self.refresh_calendar();
    }

    /// Opens the stored event behind an occurrence: a repeating event's
    /// occurrences carry `<event>:<day>` ids, and an edit changes the series.
    pub(super) fn open_calendar_event(&mut self, id: &str) {
        let timezone = self.calendar.prefs.zone();
        let (events, calendars, _) = self.calendar_data();
        let Some(event) = events.iter().find(|e| {
            e.id == id
                || id
                    .strip_prefix(e.id.as_str())
                    .is_some_and(|rest| rest.starts_with(':'))
        }) else {
            return;
        };
        let fallback = model::first_active(&calendars).unwrap_or_else(default_calendar_id);
        let editing = model::open_event(event, &timezone, &fallback);
        // Reminders open events from outside, whatever the screen was left on.
        if std::mem::take(&mut self.calendar.trash_open) {
            self.with_calendar(|bridge| bridge.set_trash_open(false));
        }
        self.calendar.editing = Some(editing);
        self.show_event_dialog(true);
    }

    /// The open event dialog, when it holds something typed that was not saved.
    pub(super) fn unsaved_event_form(&self) -> Option<Editing> {
        let editing = self.calendar.editing.as_ref()?;
        let form = &editing.form;
        let changed = match &editing.source {
            Some(source) => {
                let (_, calendars, _) = self.calendar_data();
                let fallback = model::first_active(&calendars).unwrap_or_else(default_calendar_id);
                let opened = model::open_event(source, &self.calendar.prefs.zone(), &fallback);
                opened.form != *form
            }
            // A new event starts with times and a calendar, so only typing counts.
            None => {
                !form.title.trim().is_empty()
                    || !form.location.trim().is_empty()
                    || !form.notes.trim().is_empty()
                    || !form.participants.is_empty()
                    || !form.alerts.is_empty()
            }
        };
        changed.then(|| editing.clone())
    }

    /// Opens the dialog on an event kept from an earlier session, unless the
    /// event it edits is gone or a dialog is open. Whether it opened.
    pub(super) fn restore_event_form(&mut self, editing: Editing) -> bool {
        if self.calendar.editing.is_some() {
            return false;
        }
        if let Some(source) = &editing.source {
            let (events, _, _) = self.calendar_data();
            if !events.iter().any(|event| event.id == source.id) {
                return false;
            }
        }
        self.calendar.editing = Some(editing);
        self.show_event_dialog(true);
        self.refresh_calendar();
        true
    }

    fn close_event_dialog(&mut self) {
        if self.calendar.saving {
            return;
        }
        self.calendar.editing = None;
        self.with_calendar(|bridge| {
            bridge.set_dialog_open(false);
            bridge.set_form_error("".into());
        });
    }

    /// Puts the dialog's lists and colour on screen, and its fields when `reload`.
    fn show_event_dialog(&self, reload: bool) {
        let Some(editing) = &self.calendar.editing else {
            return;
        };
        let (_, calendars, _) = self.calendar_data();
        let form = &editing.form;
        let choices = model::calendar_choices(&calendars, &form.calendar_id);
        let calendar_index = choices
            .iter()
            .position(|c| c.id == form.calendar_id)
            .map_or(-1, |i| i as i32);
        let colour = choices
            .iter()
            .find(|c| c.id == form.calendar_id)
            .map(|c| c.color.clone());
        let calendar_labels: Vec<String> = choices.iter().map(|c| c.name.clone()).collect();
        let all_day = form.all_day;
        let alerts: Vec<String> = form
            .alerts
            .iter()
            .map(|a| alert_label(a.minutes_before, all_day))
            .collect();
        let offered: Vec<String> = if form.alerts.len() >= MAX_EVENT_ALERTS {
            Vec::new()
        } else {
            alert_presets(all_day)
                .into_iter()
                .filter(|m| !form.alerts.iter().any(|a| a.minutes_before == *m))
                .map(|m| alert_label(m, all_day))
                .collect()
        };
        let start_day = parse_day(form.start.get(..10).unwrap_or(""));
        let split = |value: &str| -> (String, String) {
            match value.split_once('T') {
                Some((day, time)) => (day.to_string(), time.get(..5).unwrap_or(time).to_string()),
                None => (value.to_string(), String::new()),
            }
        };
        let (start_date, start_time) = split(&form.start);
        let (end_date, end_time) = split(&form.end);
        let fields = EventForm {
            title: form.title.as_str().into(),
            all_day,
            start_date: start_date.into(),
            start_time: start_time.into(),
            end_date: end_date.into(),
            end_time: end_time.into(),
            repeat: form.repeat.index(),
            custom_frequency: FREQUENCIES
                .iter()
                .position(|f| *f == form.custom_frequency)
                .unwrap_or(1) as i32,
            custom_interval: form.custom_interval.to_string().into(),
            repeat_end: form.repeat_end.index(),
            repeat_count: form.repeat_count.to_string().into(),
            repeat_until: form.repeat_until.as_str().into(),
            calendar_index,
            location: form.location.as_str().into(),
            notes: form.notes.as_str().into(),
        };
        let editing_existing = editing.source.is_some();
        let participants = form.participants.clone();
        self.with_calendar(|bridge| {
            bridge.set_dialog_open(true);
            bridge.set_dialog_editing(editing_existing);
            bridge.set_form_color(
                colour
                    .as_deref()
                    .map(hex_color)
                    .unwrap_or_else(|| hex_color(sealbook_core::DEFAULT_CALENDAR_COLOR)),
            );
            bridge.set_repeat_choices(menu_items(model::repeat_labels(start_day)));
            bridge
                .set_frequency_choices(menu_items(FREQUENCY_LABELS.iter().map(|s| s.to_string())));
            bridge.set_repeat_end_choices(menu_items(
                RepeatEnd::LABELS.iter().map(|s| s.to_string()),
            ));
            bridge.set_calendar_choices(menu_items(calendar_labels));
            bridge.set_alerts(strings(&alerts));
            bridge.set_alert_choices(menu_items(offered));
            bridge.set_participants(strings(&participants));
            if reload {
                bridge.set_form(fields.clone());
                bridge.set_form_error("".into());
                bridge.set_form_revision(bridge.get_form_revision() + 1);
            } else {
                // Keep what is on screen, but the fields Rust works out (the end
                // after the start moved) must follow.
                let mut current = bridge.get_form();
                current.calendar_index = fields.calendar_index;
                current.all_day = fields.all_day;
                current.repeat = fields.repeat;
                current.repeat_end = fields.repeat_end;
                current.custom_frequency = fields.custom_frequency;
                if current.end_date != fields.end_date || current.end_time != fields.end_time {
                    current.end_date = fields.end_date.clone();
                    current.end_time = fields.end_time.clone();
                    bridge.set_end_revision(bridge.get_end_revision() + 1);
                }
                bridge.set_form(current);
            }
        });
    }

    /// One typed field changed. Start moves keep the event's length.
    fn edit_event_field(&mut self, field: &str, value: String) {
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        let form = &mut editing.form;
        let join = |date: &str, time: &str, all_day: bool| {
            if all_day || time.trim().is_empty() {
                date.trim().to_string()
            } else {
                format!("{}T{}", date.trim(), time.trim())
            }
        };
        let (start_date, start_time) = match form.start.split_once('T') {
            Some((d, t)) => (d.to_string(), t.to_string()),
            None => (form.start.clone(), String::new()),
        };
        let (end_date, end_time) = match form.end.split_once('T') {
            Some((d, t)) => (d.to_string(), t.to_string()),
            None => (form.end.clone(), String::new()),
        };
        let mut derived = false;
        match field {
            "title" => form.title = value,
            "location" => form.location = value,
            "notes" => form.notes = value,
            "start-date" | "start-time" => {
                let next = if field == "start-date" {
                    join(&value, &start_time, form.all_day)
                } else {
                    join(&start_date, &value, form.all_day)
                };
                // Only a start that reads as a day or time moves the end, so a
                // half-typed value leaves it alone.
                let complete = parse_day(&next).is_some()
                    && (form.all_day || next.len() == 16 && next[11..].contains(':'));
                if complete && parse_day(&form.start).is_some() {
                    form.end = crate::calendar::layout::shift_end_with_start(
                        &form.start,
                        &form.end,
                        &next,
                        form.all_day,
                    );
                }
                form.start = next;
                // The repeat menu names the start's weekday and date.
                derived = true;
            }
            "end-date" => form.end = join(&value, &end_time, form.all_day),
            "end-time" => form.end = join(&end_date, &value, form.all_day),
            "custom-interval" => {
                editing.repeat_touched = true;
                form.custom_interval = value.trim().parse().unwrap_or(1).clamp(1, 99);
            }
            "repeat-count" => {
                editing.repeat_touched = true;
                form.repeat_count = value.trim().parse().unwrap_or(1).clamp(1, 999);
            }
            "repeat-until" => {
                editing.repeat_touched = true;
                form.repeat_until = value.trim().to_string();
            }
            _ => return,
        }
        if derived {
            self.show_event_dialog(false);
        }
    }

    fn set_event_all_day(&mut self, all_day: bool) {
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        let form = &mut editing.form;
        if form.all_day == all_day {
            return;
        }
        model::set_all_day(form, all_day);
        let day = form.start.get(..10).unwrap_or("").to_string();
        let end_day = form.end.get(..10).unwrap_or("").to_string();
        if all_day {
            form.start = day;
            form.end = end_day;
        } else {
            form.start = format!("{day}T09:00");
            let end_day = if end_day.is_empty() { day } else { end_day };
            form.end = format!("{end_day}T10:00");
        }
        self.show_event_dialog(true);
    }

    /// A menu in the dialog picked `index`.
    fn choose_event_option(&mut self, what: &str, index: i32) {
        let calendars: Vec<String> = {
            let Some(editing) = &self.calendar.editing else {
                return;
            };
            let (_, calendars, _) = self.calendar_data();
            model::calendar_choices(&calendars, &editing.form.calendar_id)
                .iter()
                .map(|c| c.id.clone())
                .collect()
        };
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        let form = &mut editing.form;
        match what {
            "repeat" => {
                editing.repeat_touched = true;
                form.repeat = Repeat::from_index(index);
            }
            "frequency" => {
                editing.repeat_touched = true;
                if let Some(frequency) =
                    usize::try_from(index).ok().and_then(|i| FREQUENCIES.get(i))
                {
                    form.custom_frequency = *frequency;
                }
            }
            "repeat-end" => {
                editing.repeat_touched = true;
                form.repeat_end = RepeatEnd::from_index(index);
            }
            "calendar" => {
                if let Some(id) = usize::try_from(index).ok().and_then(|i| calendars.get(i)) {
                    form.calendar_id = id.clone();
                }
            }
            _ => return,
        }
        self.show_event_dialog(false);
    }

    fn add_event_alert(&mut self, index: i32) {
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        let form = &mut editing.form;
        let offered: Vec<i32> = alert_presets(form.all_day)
            .into_iter()
            .filter(|m| !form.alerts.iter().any(|a| a.minutes_before == *m))
            .collect();
        if let Some(minutes) = usize::try_from(index).ok().and_then(|i| offered.get(i)) {
            model::add_alert(form, *minutes);
        }
        self.show_event_dialog(false);
    }

    fn remove_event_alert(&mut self, index: i32) {
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        if let Ok(index) = usize::try_from(index) {
            if index < editing.form.alerts.len() {
                editing.form.alerts.remove(index);
            }
        }
        self.show_event_dialog(false);
    }

    fn add_event_participant(&mut self, name: String) {
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        let name = name.trim().trim_end_matches(',').trim().to_string();
        if name.is_empty() || editing.form.participants.contains(&name) {
            return;
        }
        editing.form.participants.push(name);
        self.with_calendar(|bridge| bridge.set_participant_suggestions(ModelRc::default()));
        self.show_event_dialog(false);
    }

    fn remove_event_participant(&mut self, index: i32) {
        let Some(editing) = &mut self.calendar.editing else {
            return;
        };
        if let Ok(index) = usize::try_from(index) {
            if index < editing.form.participants.len() {
                editing.form.participants.remove(index);
            }
        }
        self.show_event_dialog(false);
    }

    /// Names from contacts not archived, matching name or email.
    fn suggest_participants(&self, text: String) {
        let query = text.trim().to_lowercase();
        let taken: Vec<String> = self
            .calendar
            .editing
            .as_ref()
            .map(|e| e.form.participants.clone())
            .unwrap_or_default();
        let names: Vec<String> = if query.is_empty() {
            Vec::new()
        } else {
            let contacts: Vec<&sealbook_core::CoreContact> = match &self.source {
                Source::Demo(data) => data.contacts.iter().collect(),
                Source::Live(vault) => vault.contacts().collect(),
            };
            contacts
                .into_iter()
                .filter(|c| !c.archived)
                .filter(|c| {
                    c.display_name.to_lowercase().contains(&query)
                        || c.emails
                            .iter()
                            .any(|e| e.value.to_lowercase().contains(&query))
                })
                .map(|c| c.display_name.clone())
                .filter(|name| !name.trim().is_empty() && !taken.contains(name))
                .take(MAX_SUGGESTIONS)
                .collect()
        };
        self.with_calendar(|bridge| bridge.set_participant_suggestions(strings(&names)));
    }

    fn save_calendar_event(&mut self) {
        if self.calendar.saving {
            return;
        }
        let Some(editing) = &self.calendar.editing else {
            return;
        };
        let timezone = self.calendar.prefs.zone();
        {
            let (_, calendars, _) = self.calendar_data();
            if !calendars.iter().any(|c| c.id == editing.form.calendar_id) {
                self.with_calendar(|b| b.set_form_error("Choose a calendar for the event.".into()));
                return;
            }
        }
        let draft = match model::apply_form(editing, &timezone) {
            Ok(draft) => draft,
            Err(message) => {
                self.with_calendar(|bridge| bridge.set_form_error(message.into()));
                return;
            }
        };
        let id = editing
            .source
            .as_ref()
            .map(|event| event.id.clone())
            .unwrap_or_else(new_id);
        self.calendar.saving = true;
        self.with_calendar(|bridge| {
            bridge.set_form_busy(true);
            bridge.set_form_error("".into());
        });
        self.write(
            "save event",
            move |ctx| Ok(vec![ctx.editor.event(&id, &draft)?]),
            move |error| {
                super::with_controller(|controller| {
                    controller.calendar.saving = false;
                    controller.with_calendar(|bridge| bridge.set_form_busy(false));
                    match error {
                        Some(error) => controller.with_calendar(|bridge| {
                            bridge
                                .set_form_error(format!("Could not save the event: {error}").into())
                        }),
                        None => controller.close_event_dialog(),
                    }
                });
            },
        );
    }

    /// Moves the stored event to the trash, where it can be restored.
    fn delete_calendar_event(&mut self) {
        if self.calendar.saving {
            return;
        }
        let Some(id) = self
            .calendar
            .editing
            .as_ref()
            .and_then(|e| e.source.as_ref())
            .map(|e| e.id.clone())
        else {
            return;
        };
        self.calendar.saving = true;
        self.with_calendar(|bridge| bridge.set_form_busy(true));
        self.write(
            "delete event",
            move |ctx| {
                Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                    .into_iter()
                    .collect())
            },
            move |error| {
                super::with_controller(|controller| {
                    controller.calendar.saving = false;
                    controller.with_calendar(|bridge| bridge.set_form_busy(false));
                    match error {
                        Some(error) => controller.with_calendar(|bridge| {
                            bridge.set_form_error(
                                format!("Could not delete the event: {error}").into(),
                            )
                        }),
                        None => controller.close_event_dialog(),
                    }
                });
            },
        );
    }

    // Calendars.

    fn find_calendar(&self, id: &str) -> Option<CoreCalendar> {
        let (_, calendars, _) = self.calendar_data();
        calendars.into_iter().find(|c| c.id == id).cloned()
    }

    pub(super) fn save_calendar_prefs(&self) {
        if let Some(root) = &self.data_root {
            if let Err(error) = self.calendar.prefs.save(root) {
                toast(
                    &self.ui,
                    &format!("Could not save calendar settings: {error}"),
                    true,
                );
            }
        }
    }

    /// Writes `calendar` with `change` applied, keeping every other field.
    fn change_calendar(
        &self,
        calendar: &CoreCalendar,
        what: &'static str,
        change: impl FnOnce(&mut sealbook_core::CoreCalendarDraft),
    ) {
        let mut draft = model::calendar_draft(calendar);
        change(&mut draft);
        let id = calendar.id.clone();
        self.write(
            what,
            move |ctx| Ok(vec![ctx.editor.calendar(&id, &draft)?]),
            report(&self.ui, what),
        );
    }

    /// The swatch: shows or hides a calendar. Hiding one in play is stored on it
    /// and follows the account; an archived one is shown here only, for a look.
    fn toggle_calendar(&mut self, id: &str) {
        let Some(calendar) = self.find_calendar(id) else {
            return;
        };
        if calendar.archived {
            let shown = &mut self.calendar.prefs.shown_archived;
            match shown.iter().position(|s| s == id) {
                Some(index) => {
                    shown.remove(index);
                }
                None => shown.push(id.to_string()),
            }
            self.save_calendar_prefs();
            self.refresh_calendar();
            return;
        }
        if self.vault.is_none() {
            return;
        }
        let hide = !calendar.hide_from_all;
        self.change_calendar(&calendar, "change what the calendar shows", move |d| {
            d.hide_from_all = hide;
        });
    }

    fn show_all_calendars(&self) {
        let (_, calendars, _) = self.calendar_data();
        let hidden: Vec<CoreCalendar> = calendars
            .into_iter()
            .filter(|c| !c.archived && c.hide_from_all)
            .cloned()
            .collect();
        if hidden.is_empty() {
            return;
        }
        let drafts: Vec<(String, sealbook_core::CoreCalendarDraft)> = hidden
            .iter()
            .map(|c| {
                let mut draft = model::calendar_draft(c);
                draft.hide_from_all = false;
                (c.id.clone(), draft)
            })
            .collect();
        self.write(
            "show every calendar",
            move |ctx| {
                drafts
                    .iter()
                    .map(|(id, draft)| ctx.editor.calendar(id, draft))
                    .collect()
            },
            report(&self.ui, "show every calendar"),
        );
    }

    fn toggle_task_overlay(&mut self) {
        self.calendar.prefs.task_overlay = !self.calendar.prefs.task_overlay;
        self.save_calendar_prefs();
        self.refresh_calendar();
    }

    fn open_calendar_editor(&self, id: &str) {
        let calendar = self.find_calendar(id);
        if calendar.is_none() && !id.is_empty() {
            return;
        }
        let colour = calendar.as_ref().map_or_else(
            || model::next_calendar_color(&self.calendar_data().1),
            |c| c.color.to_lowercase(),
        );
        self.with_calendar(|bridge| {
            bridge.set_editor_id(id.into());
            bridge.set_editor_name(calendar.as_ref().map_or("", |c| c.name.as_str()).into());
            bridge.set_editor_color(colour.into());
            bridge.set_editor_favourite(calendar.as_ref().is_some_and(|c| c.favorite));
            bridge.set_editor_archived(calendar.as_ref().is_some_and(|c| c.archived));
            bridge.set_editor_default(id == default_calendar_id());
            bridge.set_editor_error("".into());
            bridge.set_editor_open(true);
        });
    }

    fn close_calendar_editor(&self) {
        self.with_calendar(|bridge| bridge.set_editor_open(false));
    }

    /// Creates a calendar when `id` is empty, otherwise changes that one.
    fn save_calendar(&self, id: &str, name: String, colour: String, favourite: bool) {
        let name = name.trim().to_string();
        if name.is_empty() {
            self.with_calendar(|bridge| {
                bridge.set_editor_error("Give the calendar a name.".into())
            });
            return;
        }
        self.close_calendar_editor();
        if id.is_empty() {
            let colour = if colour.is_empty() {
                model::next_calendar_color(&self.calendar_data().1)
            } else {
                colour
            };
            let draft = sealbook_core::CoreCalendarDraft {
                name,
                color: colour,
                favorite: favourite,
                ..Default::default()
            };
            let id = new_id();
            self.write(
                "create the calendar",
                move |ctx| Ok(vec![ctx.editor.calendar(&id, &draft)?]),
                report(&self.ui, "create the calendar"),
            );
            return;
        }
        let Some(calendar) = self.find_calendar(id) else {
            return;
        };
        let recoloured = !colour.is_empty() && !colour.eq_ignore_ascii_case(&calendar.color);
        if name == calendar.name && favourite == calendar.favorite && !recoloured {
            return;
        }
        self.change_calendar(&calendar, "save the calendar", move |d| {
            d.name = name;
            d.favorite = favourite;
            if recoloured {
                d.color = colour;
            }
        });
    }

    fn calendar_menu(&self, id: &str) -> Vec<(CalendarAction, &'static str)> {
        if self.vault.is_none() {
            return Vec::new();
        }
        let (events, calendars, _) = self.calendar_data();
        let Some(calendar) = calendars.into_iter().find(|c| c.id == id) else {
            return Vec::new();
        };
        let shown = if calendar.archived {
            self.calendar.prefs.shown_archived.iter().any(|s| s == id)
        } else {
            !calendar.hide_from_all
        };
        let events = events
            .iter()
            .filter(|e| e.calendar_id.as_deref() == Some(id))
            .count();
        model::calendar_actions(calendar, shown, events)
    }

    fn calendar_menu_chosen(&mut self, id: &str, index: usize) {
        let Some((action, _)) = self.calendar_menu(id).get(index).copied() else {
            return;
        };
        match action {
            CalendarAction::Edit => self.open_calendar_editor(id),
            CalendarAction::ToggleShown => self.toggle_calendar(id),
            CalendarAction::ToggleFavourite => {
                if let Some(calendar) = self.find_calendar(id) {
                    let favourite = !calendar.favorite;
                    self.change_calendar(&calendar, "change your favourites", move |d| {
                        d.favorite = favourite;
                    });
                }
            }
            CalendarAction::Archive | CalendarAction::Unarchive => {
                // The editor has its own place for a refusal; a menu has only the toast.
                let refusal = (action == CalendarAction::Archive)
                    .then(|| model::archive_refusal(&self.calendar_data().1, id))
                    .flatten();
                match refusal {
                    Some(refusal) => toast(&self.ui, &refusal, true),
                    None => self.toggle_calendar_archive(id),
                }
            }
            CalendarAction::PurgeEvents => self.purge_calendar(id),
            CalendarAction::Delete => self.delete_calendar(id),
        }
    }

    fn toggle_calendar_archive(&mut self, id: &str) {
        let Some(calendar) = self.find_calendar(id) else {
            return;
        };
        let archive = !calendar.archived;
        if archive {
            let (_, calendars, _) = self.calendar_data();
            if let Some(refusal) = model::archive_refusal(&calendars, id) {
                self.with_calendar(|bridge| bridge.set_editor_error(refusal.into()));
                return;
            }
        }
        self.close_calendar_editor();
        self.forget_shown_archived(id);
        let what = if archive {
            "archive the calendar"
        } else {
            "restore the calendar"
        };
        self.change_calendar(&calendar, what, move |d| d.archived = archive);
    }

    fn purge_calendar(&mut self, id: &str) {
        if let Some(calendar) = self.find_calendar(id) {
            self.close_calendar_editor();
            self.ask_calendar(Confirm::Purge(id.to_string()), &calendar);
        }
    }

    fn delete_calendar(&mut self, id: &str) {
        // The default calendar holds events nothing else claims, so it stays.
        if id == default_calendar_id() {
            return;
        }
        if let Some(calendar) = self.find_calendar(id) {
            self.close_calendar_editor();
            self.ask_calendar(Confirm::Delete(id.to_string()), &calendar);
        }
    }

    /// A change of archive state ends any look this device had of it.
    fn forget_shown_archived(&mut self, id: &str) {
        let before = self.calendar.prefs.shown_archived.len();
        self.calendar.prefs.shown_archived.retain(|s| s != id);
        if self.calendar.prefs.shown_archived.len() != before {
            self.save_calendar_prefs();
        }
    }

    fn ask_calendar(&mut self, confirm: Confirm, calendar: &CoreCalendar) {
        let (events, _, _) = self.calendar_data();
        let count = events
            .iter()
            .filter(|e| e.calendar_id.as_deref() == Some(calendar.id.as_str()))
            .count();
        let plural = |n: usize| if n == 1 { "event" } else { "events" };
        let (title, body, action) = match &confirm {
            Confirm::Purge(_) => (
                format!("Move every event in \u{201c}{}\u{201d} to the trash?", calendar.name),
                format!(
                    "All {count} {} in this calendar move to the trash, where they can be restored for 30 days. The calendar itself will remain.",
                    plural(count)
                ),
                "Move to trash",
            ),
            Confirm::Delete(_) => (
                format!("Delete \u{201c}{}\u{201d}?", calendar.name),
                if count == 0 {
                    "It can be restored from the trash for 30 days.".to_string()
                } else {
                    format!(
                        "The calendar and its {count} {} can be restored from the trash for 30 days.",
                        plural(count)
                    )
                },
                "Delete calendar",
            ),
            // The data dialog words its own prompt.
            Confirm::BulkDelete(_) | Confirm::Forever(_) => return,
        };
        self.calendar.confirm = Some(confirm);
        self.with_calendar(|bridge| {
            bridge.set_confirm_title(title.into());
            bridge.set_confirm_body(body.into());
            bridge.set_confirm_text(action.into());
            bridge.set_confirm_open(true);
        });
    }

    fn cancel_calendar_confirm(&mut self) {
        self.calendar.confirm = None;
        self.with_calendar(|bridge| bridge.set_confirm_open(false));
    }

    fn confirm_calendar_action(&mut self) {
        let Some(confirm) = self.calendar.confirm.take() else {
            return;
        };
        self.with_calendar(|bridge| bridge.set_confirm_open(false));
        match confirm {
            Confirm::BulkDelete(ids) => self.bulk_delete_confirmed(ids),
            Confirm::Forever(ids) => self.write(
                "delete from the calendar trash",
                move |ctx| Ok(trash_list::purge_writes(ctx, &ids)),
                report(&self.ui, "delete it"),
            ),
            Confirm::Purge(id) => {
                let ids: Vec<String> = {
                    let (events, _, _) = self.calendar_data();
                    events
                        .iter()
                        .filter(|e| e.calendar_id.as_deref() == Some(id.as_str()))
                        .map(|e| e.id.clone())
                        .collect()
                };
                if ids.is_empty() {
                    return;
                }
                self.write(
                    "move the events to the trash",
                    move |ctx| {
                        let mut writes = Vec::new();
                        for id in &ids {
                            writes.extend(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?);
                        }
                        Ok(writes)
                    },
                    report(&self.ui, "move the events to the trash"),
                );
            }
            Confirm::Delete(id) => {
                self.forget_shown_archived(&id);
                // Core's trash plan takes the calendar's events with it.
                self.write(
                    "delete the calendar",
                    move |ctx| {
                        Ok(trash::trash(&ctx.editor, ctx.model, &id, ctx.now)?
                            .into_iter()
                            .collect())
                    },
                    report(&self.ui, "delete the calendar"),
                );
            }
        }
    }

    /// A task mark opens the task on the Tasks screen.
    fn open_calendar_task(&mut self, id: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<crate::ShellBridge>()
                .set_route(crate::Route::Tasks);
        }
        self.focus_task(id.to_string());
    }

    pub(super) fn calendar_palette() -> ModelRc<ModelRc<AccentOption>> {
        let swatch = |hex: &&str| AccentOption {
            label: "".into(),
            key: (*hex).into(),
            color: hex_color(hex),
        };
        let rows: Vec<ModelRc<AccentOption>> = PALETTE
            .iter()
            .map(|shade| ModelRc::new(VecModel::from(shade.iter().map(swatch).collect::<Vec<_>>())))
            .collect();
        ModelRc::new(VecModel::from(rows))
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<CalendarBridge>();
    bridge.set_palette(Controller::calendar_palette());
    macro_rules! on {
        ($setter:ident, || $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$setter(move || {
                #[allow(unused_mut)]
                let mut c = shared.borrow_mut();
                ($body)(&mut *c)
            });
        }};
        ($setter:ident, |$($arg:ident),*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$setter(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut c = shared.borrow_mut();
                ($body)(&mut *c)
            });
        }};
    }
    on!(on_toggle_trash, || |c: &mut Controller| c
        .toggle_calendar_trash());
    on!(on_restore, |id| |c: &mut Controller| c
        .restore_from_calendar_trash(id.into()));
    on!(on_ask_purge, |id| |c: &mut Controller| c
        .ask_calendar_purge(vec![id.into()], false));
    on!(on_ask_empty_trash, || |c: &mut Controller| c
        .ask_empty_calendar_trash());
    on!(on_opened, || |c: &mut Controller| c.calendar_opened());
    on!(on_select_mode, |index| |c: &mut Controller| c
        .select_calendar_mode(index));
    on!(on_step, |direction| |c: &mut Controller| c
        .step_calendar(direction));
    on!(on_go_today, || |c: &mut Controller| c.calendar_today());
    on!(on_go_home, || |c: &mut Controller| c.calendar_home());
    on!(on_select_day, |key| |c: &mut Controller| c
        .select_calendar_day(&key));
    on!(on_open_day, |key| |c: &mut Controller| c
        .open_calendar_day(&key));
    on!(on_new_event, |key, hour| |c: &mut Controller| c
        .new_calendar_event(&key, hour));
    on!(on_open_event, |id| |c: &mut Controller| c
        .open_calendar_event(&id));
    on!(on_open_task, |id| |c: &mut Controller| c
        .open_calendar_task(&id));
    on!(on_hover_day, |key| |c: &mut Controller| c
        .hover_calendar_day(&key));
    on!(on_search, |query| |c: &mut Controller| c
        .search_calendar(query.into()));
    on!(on_pick_result, |id| |c: &mut Controller| c
        .pick_calendar_result(&id));
    on!(on_toggle_calendar, |id| |c: &mut Controller| c
        .toggle_calendar(&id));
    on!(on_show_all, || |c: &mut Controller| c.show_all_calendars());
    on!(on_toggle_task_overlay, || |c: &mut Controller| c
        .toggle_task_overlay());
    on!(on_new_calendar, || |c: &mut Controller| c
        .open_calendar_editor(""));
    on!(on_edit_calendar, |id| |c: &mut Controller| c
        .open_calendar_editor(&id));
    on!(on_save_calendar, |id, name, colour, favourite| {
        |c: &mut Controller| c.save_calendar(&id, name.into(), colour.into(), favourite)
    });
    on!(on_toggle_calendar_archive, |id| |c: &mut Controller| c
        .toggle_calendar_archive(&id));
    on!(on_purge_calendar, |id| |c: &mut Controller| c
        .purge_calendar(&id));
    on!(on_delete_calendar, |id| |c: &mut Controller| c
        .delete_calendar(&id));
    on!(on_close_editor, || |c: &mut Controller| c
        .close_calendar_editor());
    on!(on_calendar_menu_chosen, |id, index| |c: &mut Controller| c
        .calendar_menu_chosen(
            &id,
            usize::try_from(index).unwrap_or(usize::MAX)
        ));
    let shared = Rc::clone(controller);
    bridge.on_calendar_menu(move |id| {
        sectioned(
            shared
                .borrow()
                .calendar_menu(&id)
                .into_iter()
                .map(|(action, label)| (label, action.tone(), action.section())),
        )
    });
    on!(on_confirm_action, || |c: &mut Controller| c
        .confirm_calendar_action());
    on!(on_cancel_confirm, || |c: &mut Controller| c
        .cancel_calendar_confirm());
    on!(on_edit_field, |field, value| |c: &mut Controller| c
        .edit_event_field(&field, value.into()));
    on!(on_set_all_day, |all_day| |c: &mut Controller| c
        .set_event_all_day(all_day));
    on!(on_choose, |what, index| |c: &mut Controller| c
        .choose_event_option(&what, index));
    on!(on_add_alert, |index| |c: &mut Controller| c
        .add_event_alert(index));
    on!(on_remove_alert, |index| |c: &mut Controller| c
        .remove_event_alert(index));
    on!(on_add_participant, |name| |c: &mut Controller| c
        .add_event_participant(name.into()));
    on!(on_remove_participant, |index| |c: &mut Controller| c
        .remove_event_participant(index));
    on!(on_suggest, |text| |c: &mut Controller| c
        .suggest_participants(text.into()));
    on!(on_save_event, || |c: &mut Controller| c
        .save_calendar_event());
    on!(on_delete_event, || |c: &mut Controller| c
        .delete_calendar_event());
    on!(on_close_dialog, || |c: &mut Controller| c
        .close_event_dialog());
}
