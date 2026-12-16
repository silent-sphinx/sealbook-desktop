//! Decodes the fixtures through the real helper process, sandboxed as it ships.

// The app has no library to import from, and only its own side is used here.
#[allow(dead_code)]
#[path = "../src/isolate/mod.rs"]
mod isolate;
#[allow(dead_code)]
#[path = "../src/media/remote.rs"]
mod remote;
#[allow(dead_code)]
#[path = "../src/media/wire.rs"]
mod wire;

use std::io;
use std::path::{Path, PathBuf};

use isolate::Helper;
use remote::Decoder;
use wire::{Chunk, HELPER_FLAG};

const APP: &str = env!("CARGO_BIN_EXE_sealbook-desktop");

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/media")
        .join(name)
}

fn open(path: &Path) -> io::Result<(Helper, Decoder)> {
    let (helper, pipes) = isolate::spawn(Path::new(APP), HELPER_FLAG)?;
    Ok((helper, Decoder::open(pipes, path, 48_000, 1)?))
}

/// The seconds of sound, and each frame's size.
fn drain(decoder: &mut Decoder) -> (f64, Vec<(u32, u32)>) {
    let (mut samples, mut frames) = (0, Vec::new());
    while let Some(chunk) = decoder.next().expect("the helper answers") {
        match chunk {
            Chunk::Audio(more) => samples += more.len(),
            Chunk::Video { pixels, .. } => frames.push((pixels.width(), pixels.height())),
        }
    }
    (samples as f64 / 48_000.0, frames)
}

#[test]
fn sound_decodes_and_seeks() {
    let (_helper, mut decoder) = open(&fixture("voice.opus")).expect("opens");
    assert!(decoder.info.has_audio && !decoder.info.has_video);
    let (seconds, _) = drain(&mut decoder);
    assert!((seconds - 2.0).abs() < 0.1, "{seconds}");
    assert!(decoder.seek(1.5).expect("the helper answers"));
    let (seconds, _) = drain(&mut decoder);
    assert!((seconds - 0.5).abs() < 0.1, "{seconds}");
}

#[test]
fn video_frames_arrive_upright() {
    let (_helper, mut decoder) = open(&fixture("turned.mp4")).expect("opens");
    assert!(decoder.info.has_video);
    assert_eq!(drain(&mut decoder).1, vec![(32, 64); 10]);
}

#[test]
fn a_file_that_is_not_media_fails_to_open() {
    assert!(open(Path::new(env!("CARGO_MANIFEST_PATH"))).is_err());
}

#[test]
fn a_helper_that_is_stopped_answers_no_more() {
    let (helper, mut decoder) = open(&fixture("voice.opus")).expect("opens");
    drop(helper);
    assert!(decoder.next().is_err());
}
