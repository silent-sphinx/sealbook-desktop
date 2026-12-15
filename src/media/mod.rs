//! Playing voice notes, audio and video inside the app.

mod helper;
mod player;
mod reader;
mod remote;
mod sandbox;
mod wire;

pub use helper::run as decode_helper;
pub use player::Player;
pub use wire::HELPER_FLAG;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Audio,
    Video,
}

/// By the name's extension, since the stored type is whatever the sender said.
pub fn kind_of(name: &str) -> Option<MediaKind> {
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "mp3" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "wav" | "flac" | "amr" | "caf" => {
            Some(MediaKind::Audio)
        }
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "3gp" | "avi" => Some(MediaKind::Video),
        _ => None,
    }
}

/// How the screens are told what a file plays as: "audio", "video" or "".
pub fn screen_name(kind: Option<MediaKind>) -> &'static str {
    match kind {
        Some(MediaKind::Audio) => "audio",
        Some(MediaKind::Video) => "video",
        None => "",
    }
}

/// `1:05`, or `1:02:03` from an hour.
pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_can_be_played() {
        assert_eq!(kind_of("PTT-20240101-WA0001.OPUS"), Some(MediaKind::Audio));
        assert_eq!(kind_of("clip.mov"), Some(MediaKind::Video));
        assert_eq!(kind_of("list.m3u8"), None);
        assert_eq!(kind_of("mp4"), None);
    }

    #[test]
    fn times_read_like_a_player() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(65.9), "1:05");
        assert_eq!(clock(3723.0), "1:02:03");
    }
}
