//! Puts an [`Overview`] on the screen.

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};

use super::model::{DateRowData, DayData, Overview, RecentRowData, StatData, TaskGroupData};
use crate::calendar::bridge::hex_color;
use crate::contacts::bridge::{avatar, PhotoCache};
use crate::{
    AppWindow, OverviewBridge, OverviewDate, OverviewDay, OverviewEvent, OverviewRecent,
    OverviewStat, OverviewTask, OverviewTaskGroup,
};

#[derive(Default)]
pub struct OverviewView {
    photos: PhotoCache,
    /// What is on screen. An unchanged summary is not set again, which would
    /// rebuild every row under the pointer.
    shown: Option<(Overview, bool)>,
}

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn count(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn text(value: &str) -> SharedString {
    value.into()
}

fn stat(data: &StatData) -> OverviewStat {
    OverviewStat {
        key: text(data.key),
        label: text(data.label),
        value: count(data.value),
        detail: text(&data.detail),
        warn: data.warn,
    }
}

fn day(data: &DayData) -> OverviewDay {
    OverviewDay {
        heading: text(&data.heading),
        rows: list(
            data.rows
                .iter()
                .map(|row| OverviewEvent {
                    id: text(&row.event_id),
                    day: text(&row.day),
                    title: text(&row.title),
                    time: text(&row.time),
                    has_color: row.color.is_some(),
                    color: row.color.as_deref().map_or(Color::default(), hex_color),
                })
                .collect(),
        ),
    }
}

fn task_group(data: &TaskGroupData) -> OverviewTaskGroup {
    OverviewTaskGroup {
        label: text(data.label),
        overdue: data.overdue,
        rows: list(
            data.rows
                .iter()
                .map(|row| OverviewTask {
                    id: text(&row.id),
                    title: text(&row.title),
                    due: text(&row.due),
                })
                .collect(),
        ),
    }
}

fn recent(data: &RecentRowData) -> OverviewRecent {
    OverviewRecent {
        id: text(&data.id),
        title: text(&data.title),
        detail: text(&data.detail),
        date: text(&data.date),
    }
}

impl OverviewView {
    fn date(&mut self, data: &DateRowData, dark: bool) -> OverviewDate {
        OverviewDate {
            contact_id: text(&data.contact_id),
            name: text(&data.name),
            detail: text(&data.detail),
            when: text(&data.when),
            today: data.today,
            avatar: avatar(&mut self.photos, &data.avatar, dark),
        }
    }

    pub fn show(&mut self, ui: &AppWindow, overview: Overview, dark: bool) {
        if self
            .shown
            .as_ref()
            .is_some_and(|(shown, was_dark)| *shown == overview && *was_dark == dark)
        {
            return;
        }
        let dates = overview
            .dates
            .iter()
            .map(|data| self.date(data, dark))
            .collect();
        self.photos.sweep();
        let bridge = ui.global::<OverviewBridge>();
        bridge.set_greeting(text(&overview.greeting));
        bridge.set_date_line(text(&overview.date_line));
        bridge.set_stats(list(overview.stats.iter().map(stat).collect()));
        bridge.set_days(list(overview.days.iter().map(day).collect()));
        bridge.set_more_events(count(overview.more_events));
        bridge.set_task_groups(list(overview.task_groups.iter().map(task_group).collect()));
        bridge.set_more_tasks(count(overview.more_tasks));
        bridge.set_dates(list(dates));
        bridge.set_more_dates(count(overview.more_dates));
        bridge.set_notes(list(overview.notes.iter().map(recent).collect()));
        bridge.set_bookmarks(list(overview.bookmarks.iter().map(recent).collect()));
        bridge.set_files(list(overview.files.iter().map(recent).collect()));
        self.shown = Some((overview, dark));
    }
}
