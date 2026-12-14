//! Puts an [`Overview`] on the screen.

use slint::{Color, ComponentHandle, SharedString};

use super::model::{DateRowData, DayData, Overview, RecentRowData, StatData, TaskGroupData};
use crate::app::models::vec_model;
use crate::calendar::bridge::hex_color;
use crate::contacts::bridge::{avatar, PhotoCache};
use crate::{
    AppWindow, OverviewBridge, OverviewDate, OverviewDay, OverviewEvent, OverviewRecent,
    OverviewStat, OverviewTask, OverviewTaskGroup,
};
use slint::{Rgba8Pixel, SharedPixelBuffer};

#[derive(Default)]
pub struct OverviewView {
    photos: PhotoCache,
    /// What is on screen. An unchanged summary is not set again, which would
    /// rebuild every row under the pointer.
    shown: Option<(Overview, bool)>,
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
        rows: vec_model(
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
        rows: vec_model(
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
    pub fn take_wanted_photos(&mut self) -> Vec<String> {
        self.photos.take_wanted()
    }

    pub fn store_photos(
        &mut self,
        uris: Vec<String>,
        decoded: Vec<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    ) {
        let mut decoded = decoded.into_iter();
        for uri in uris {
            self.photos.store(uri, decoded.next().flatten());
        }
        self.shown = None;
    }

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
        bridge.set_stats(vec_model(overview.stats.iter().map(stat).collect()));
        bridge.set_days(vec_model(overview.days.iter().map(day).collect()));
        bridge.set_more_events(count(overview.more_events));
        bridge.set_task_groups(vec_model(
            overview.task_groups.iter().map(task_group).collect(),
        ));
        bridge.set_more_tasks(count(overview.more_tasks));
        bridge.set_dates(vec_model(dates));
        bridge.set_more_dates(count(overview.more_dates));
        bridge.set_notes(vec_model(overview.notes.iter().map(recent).collect()));
        bridge.set_bookmarks(vec_model(overview.bookmarks.iter().map(recent).collect()));
        bridge.set_files(vec_model(overview.files.iter().map(recent).collect()));
        self.shown = Some((overview, dark));
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;
    use crate::contacts::model::AvatarData as ContactAvatar;

    #[test]
    fn date_rows_show_photos_after_they_are_decoded() {
        let uri = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(crate::images::tests::png(4, 4))
        );
        let date = DateRowData {
            contact_id: "ada".into(),
            name: "Ada".into(),
            detail: "Birthday".into(),
            when: "Today".into(),
            today: true,
            avatar: ContactAvatar {
                initials: "A".into(),
                name: "Ada".into(),
                photo: Some(uri),
            },
        };
        let mut view = OverviewView::default();

        assert!(!view.date(&date, false).avatar.has_photo);
        let wanted = view.take_wanted_photos();
        let decoded = wanted
            .iter()
            .map(|uri| crate::contacts::bridge::decode_photo_pixels(uri))
            .collect();
        view.shown = Some((Overview::default(), false));
        view.store_photos(wanted, decoded);

        assert!(view.shown.is_none());
        assert!(view.date(&date, false).avatar.has_photo);
    }
}
