//! Playing a voice note, song or video from a conversation, Drive or a contact.
//! One thing plays at a time.

use std::path::PathBuf;
use std::time::Duration;

use sealbook_client::UploadedAttachment;
use sealbook_vault::transfers::{DownloadTarget, TransferInfo};
use slint::{ComponentHandle, TimerMode};
use uuid::Uuid;

use super::{toast, with_controller, Controller, Shared};
use crate::contacts::attachments::reference_of;
use crate::media::{clock, Player};
use crate::{AppWindow, MediaBridge, NoticeTone};

#[derive(Default)]
pub(super) struct MediaState {
    /// The file being played or fetched, empty for none.
    id: String,
    /// Tells a fetch that finishes late that something else was asked for.
    request: u32,
    /// The transfer fetching it.
    download: Option<Uuid>,
    player: Option<Player>,
    ticks: slint::Timer,
}

impl Controller {
    fn media_source(&self, id: &str) -> Option<(String, UploadedAttachment)> {
        if let Some(source) = self.drive_file_source(id) {
            return Some(source);
        }
        let (_, _, entry) = self.viewed_attachment()?;
        let reference = reference_of(&entry).filter(|_| entry.id == id)?;
        Some((entry.filename, reference))
    }

    fn with_media(&self, apply: impl FnOnce(MediaBridge)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(ui.global::<MediaBridge>());
        }
    }

    pub(super) fn play_media(&mut self, id: String) {
        if self.media.id == id {
            if let Some(player) = &self.media.player {
                player.toggle();
                return;
            }
        }
        self.start_media(id);
    }

    /// Fetches a private copy and plays it. Nothing changes when `id` is already on.
    pub(super) fn start_media(&mut self, id: String) {
        let on = self.media.player.is_some();
        if self.media.id == id && on {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let Some((name, reference)) = self.media_source(&id) else {
            toast(
                &self.ui,
                "This file cannot be played on this device.",
                NoticeTone::Error,
            );
            return;
        };
        if !self.can_fetch(&reference) {
            return;
        }
        self.stop_media();
        self.media.id = id.clone();
        let request = self.media.request;
        self.with_media(|bridge| {
            bridge.set_current(id.into());
            bridge.set_loading(true);
        });
        let download = Uuid::new_v4();
        self.media.download = Some(download);
        self.remember_opening(download, &self.media.id.clone());
        let _ = slint::spawn_local(async move {
            let path = match vault
                .drive_download_as(download, name, reference, DownloadTarget::Open)
                .await
            {
                Ok(Ok(path)) => Some(path),
                Ok(Err(error)) => {
                    eprintln!("play media: {error}");
                    None
                }
                Err(_) => None,
            };
            with_controller(|controller| controller.fetched_media(request, path));
        });
    }

    /// Moves the loading bar on when `info` is the fetch of the file being opened.
    pub(super) fn show_media_fetch(&self, info: &TransferInfo) {
        if self.media.download == Some(info.id) {
            self.with_media(|bridge| bridge.set_fetched(super::drive::fraction(info)));
        }
    }

    fn fetched_media(&mut self, request: u32, path: Option<PathBuf>) {
        if request != self.media.request {
            if let Some(path) = path {
                if let Err(error) = std::fs::remove_file(path) {
                    eprintln!("remove an unplayed copy: {error}");
                }
            }
            return;
        }
        let Some(path) = path else {
            self.fail_media();
            return;
        };
        self.media.player = Some(Player::start(path));
        self.media
            .ticks
            .start(TimerMode::Repeated, Duration::from_millis(16), || {
                with_controller(Controller::tick_media);
            });
    }

    fn fail_media(&mut self) {
        self.media.ticks.stop();
        self.media.player = None;
        self.with_media(|bridge| {
            bridge.set_loading(false);
            bridge.set_playing(false);
            bridge.set_failed(true);
        });
    }

    fn tick_media(&mut self) {
        let Some(player) = &mut self.media.player else {
            return;
        };
        let now = player.poll();
        if now.failed {
            self.fail_media();
            return;
        }
        if !now.ready {
            return;
        }
        self.with_media(|bridge| {
            bridge.set_loading(false);
            bridge.set_playing(now.playing);
            bridge.set_has_video(now.has_video);
            let progress = if now.duration > 0.0 {
                now.position / now.duration
            } else {
                0.0
            };
            bridge.set_progress(progress as f32);
            let time = if now.duration > 0.0 {
                format!("{} / {}", clock(now.position), clock(now.duration))
            } else {
                clock(now.position)
            };
            bridge.set_time(time.into());
            if let Some(frame) = now.frame {
                bridge.set_frame(slint::Image::from_rgba8(frame));
                bridge.set_has_frame(true);
            }
        });
    }

    pub(super) fn seek_media(&mut self, fraction: f32) {
        if let Some(player) = &self.media.player {
            player.seek(f64::from(fraction));
        }
    }

    pub(super) fn stop_media(&mut self) {
        self.media.request = self.media.request.wrapping_add(1);
        self.media.ticks.stop();
        self.media.player = None;
        self.media.id.clear();
        self.media.download = None;
        self.with_media(|bridge| {
            bridge.set_current("".into());
            bridge.set_loading(false);
            bridge.set_fetched(0.0);
            bridge.set_failed(false);
            bridge.set_playing(false);
            bridge.set_progress(0.0);
            bridge.set_time("".into());
            bridge.set_has_video(false);
            bridge.set_has_frame(false);
            bridge.set_frame(slint::Image::default());
        });
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<MediaBridge>();
    let shared = controller.clone();
    bridge.on_play(move |id| shared.borrow_mut().play_media(id.into()));
    let shared = controller.clone();
    bridge.on_seek(move |fraction| shared.borrow_mut().seek_media(fraction));
    let shared = controller.clone();
    bridge.on_stop(move || shared.borrow_mut().stop_media());
}

#[cfg(test)]
mod tests {
    use sealbook_vault::transfers::{Direction, TransferState};

    use super::super::live::Live;
    use super::super::lock_tests::headless_window;
    use super::super::{Source, ViewState};
    use super::*;

    #[test]
    fn the_player_shows_how_much_of_its_own_file_has_arrived() {
        let (_screen, ui) = headless_window();
        let source = Source::Live(Live::default());
        let mut controller = Controller::new(&ui, source, None, None, ViewState::default(), false);
        let bridge = ui.global::<MediaBridge>();
        let info = |id, chunks_done| TransferInfo {
            id,
            direction: Direction::Download,
            name: "a.mp4".into(),
            bytes_total: 10,
            chunks_done,
            chunks_total: 4,
            state: TransferState::Running,
        };
        let playing = Uuid::new_v4();
        controller.media.download = Some(playing);
        controller.on_drive_transfer(info(playing, 2));
        assert_eq!(bridge.get_fetched(), 0.5);
        controller.on_drive_transfer(info(Uuid::new_v4(), 3));
        assert_eq!(bridge.get_fetched(), 0.5, "another file's");

        controller.stop_media();
        assert_eq!(bridge.get_fetched(), 0.0);
        controller.on_drive_transfer(info(playing, 3));
        assert_eq!(bridge.get_fetched(), 0.0, "stopped");
    }
}
