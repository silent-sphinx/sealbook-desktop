//! The Overview screen's half of the controller: what it summarises and where
//! its rows lead.

use std::rc::Rc;
use std::time::Duration;

use sealbook_core::{is_web_url, CorePayloadKind};
use sealbook_vault::ChangeSet;
use slint::ComponentHandle;

use super::{Controller, Shared, Source};
use crate::bookmarks::model::BookmarkView;
use crate::notes::model::NotesView;
use crate::overview::model::{self, Features};
use crate::{AppWindow, OverviewBridge, Route, ShellBridge};

/// How often the clock is looked at, so the greeting, the overdue line and the
/// day itself keep up while the screen is left open.
const CLOCK: Duration = Duration::from_secs(60);

/// Whether any of these changes can show on the Overview. Nearly every kind can,
/// containers included, since trashing one hides what is in it.
pub(super) fn reaches_overview(changes: &ChangeSet) -> bool {
    changes.everything
        || changes.changes.iter().any(|change| {
            !matches!(
                change.kind,
                CorePayloadKind::ChatPart | CorePayloadKind::DeviceLabel
            )
        })
}

fn route_of(feature: &str) -> Option<Route> {
    match feature {
        "contacts" => Some(Route::Contacts),
        "calendar" => Some(Route::Calendar),
        "notes" => Some(Route::Notes),
        "bookmarks" => Some(Route::Bookmarks),
        "drive" => Some(Route::Drive),
        "tasks" => Some(Route::Tasks),
        "chats" => Some(Route::Chats),
        _ => None,
    }
}

impl Controller {
    /// Does nothing while another screen is up: arriving on the Overview asks again.
    pub(super) fn refresh_overview(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.global::<ShellBridge>().get_route() != Route::Overview {
            return;
        }
        let settings = self.account_settings();
        let features = Features {
            contacts: settings.is_enabled("contacts"),
            calendar: settings.is_enabled("calendar"),
            notes: settings.is_enabled("notes"),
            bookmarks: settings.is_enabled("bookmarks"),
            tasks: settings.is_enabled("tasks"),
            drive: settings.is_enabled("drive"),
            chats: settings.is_enabled("chats"),
        };
        let mut overview = model::build(
            &self.source.live_view(),
            features,
            &crate::tasks::model::now(),
            &self.calendar.prefs.zone(),
        );
        let username = self.account.as_ref().map(|account| &account.username);
        if let Some(name) = settings.display_name.as_ref().or(username) {
            overview.greeting = format!("{}, {name}", overview.greeting);
        }
        self.overview.show(&ui, overview, self.dark);
        self.fetch_overview_photos();
    }

    /// Decodes the date-row photos off the UI thread, then redraws the Overview.
    fn fetch_overview_photos(&mut self) {
        let uris = self.overview.take_wanted_photos();
        if uris.is_empty() {
            return;
        }
        let _ = slint::spawn_local(async move {
            let decoded = crate::images::off_thread({
                let uris = uris.clone();
                move || {
                    uris.iter()
                        .map(|uri| crate::contacts::bridge::decode_photo_pixels(uri))
                        .collect::<Vec<_>>()
                }
            })
            .await
            .unwrap_or_default();
            super::with_controller(|controller| {
                controller.overview.store_photos(uris, decoded);
                controller.refresh_overview();
            });
        });
    }

    pub(super) fn go_to(&self, route: Route) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<ShellBridge>().set_route(route);
        }
    }

    fn open_overview_feature(&mut self, feature: &str) {
        if let Some(route) = route_of(feature) {
            self.go_to(route);
        }
    }

    /// Shows the day the row was listed under and opens the event over it.
    fn open_overview_event(&mut self, id: &str, day: &str) {
        self.go_to(Route::Calendar);
        self.select_calendar_day(day);
        self.open_calendar_event(id);
    }

    pub(super) fn open_overview_task(&mut self, id: String) {
        self.go_to(Route::Tasks);
        self.focus_task(id);
    }

    pub(super) fn open_overview_contact(&mut self, id: &str) {
        self.go_to(Route::Contacts);
        self.open_linked(id);
    }

    /// Shows the folder the file is in, with the file there to open.
    fn open_overview_file(&mut self, id: &str) {
        self.go_to(Route::Drive);
        self.focus_drive_file(id);
    }

    fn open_overview_note(&mut self, id: String) {
        self.go_to(Route::Notes);
        self.note_state.view = NotesView::Overview;
        self.open_note(id);
    }

    fn open_overview_bookmark(&mut self, id: String) {
        let openable = match &self.source {
            Source::Live(vault) => vault
                .bookmarks()
                .any(|bookmark| bookmark.id == id && is_web_url(&bookmark.url)),
            Source::Demo(_) => false,
        };
        if openable {
            self.open_bookmark_link(&id);
            return;
        }
        self.go_to(Route::Bookmarks);
        self.bookmark_state.view = BookmarkView::All;
        self.select_bookmark(id);
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<OverviewBridge>();
    // Deferred: the screen can be built while the controller is still borrowed by
    // whatever changed the route.
    let shared = Rc::downgrade(controller);
    bridge.on_shown(move || {
        let shared = shared.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(shared) = shared.upgrade() {
                if let Ok(mut controller) = shared.try_borrow_mut() {
                    controller.refresh_overview();
                }
            }
        });
    });
    let shared = Rc::clone(controller);
    bridge.on_open_feature(move |feature| shared.borrow_mut().open_overview_feature(&feature));
    let shared = Rc::clone(controller);
    bridge.on_open_event(move |id, day| shared.borrow_mut().open_overview_event(&id, &day));
    let shared = Rc::clone(controller);
    bridge.on_open_task(move |id| shared.borrow_mut().open_overview_task(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_open_contact(move |id| shared.borrow_mut().open_overview_contact(&id));
    let shared = Rc::clone(controller);
    bridge.on_open_note(move |id| shared.borrow_mut().open_overview_note(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_open_bookmark(move |id| shared.borrow_mut().open_overview_bookmark(id.into()));
    let shared = Rc::clone(controller);
    bridge.on_open_file(move |id| shared.borrow_mut().open_overview_file(&id));

    let shared = Rc::downgrade(controller);
    let clock = slint::Timer::default();
    clock.start(slint::TimerMode::Repeated, CLOCK, move || {
        if let Some(shared) = shared.upgrade() {
            // A native file dialog can run the event loop while the controller is borrowed.
            if let Ok(mut controller) = shared.try_borrow_mut() {
                controller.refresh_overview();
            }
        }
    });
    controller.borrow_mut().overview_clock = Some(clock);
}

#[cfg(test)]
mod tests {
    use sealbook_vault::{Change, ChangeKind};

    use super::*;

    #[test]
    fn only_message_history_and_device_names_leave_the_overview_alone() {
        let of = |kinds: &[CorePayloadKind]| ChangeSet {
            changes: kinds
                .iter()
                .map(|&kind| Change {
                    id: "x".into(),
                    kind,
                    change: ChangeKind::Updated,
                })
                .collect(),
            everything: false,
        };
        use CorePayloadKind::{ChatCollection, ChatPart, DeviceLabel, DriveFolder, Note};
        assert!(!reaches_overview(&of(&[ChatPart, DeviceLabel])));
        for shown in [Note, DriveFolder, ChatCollection] {
            assert!(reaches_overview(&of(&[ChatPart, shown])));
        }
        assert!(reaches_overview(&ChangeSet {
            changes: Vec::new(),
            everything: true,
        }));
    }
}
