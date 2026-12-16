//! Decodes through real helper processes, sandboxed as they ship.

// The app has no library to import from, and only its own side is used here.
#[allow(dead_code)]
#[path = "../src/isolate/mod.rs"]
mod isolate;
#[allow(dead_code)]
#[path = "../src/images/remote.rs"]
mod remote;
#[allow(dead_code)]
#[path = "../src/images/wire.rs"]
mod wire;

use std::io::Cursor;
use std::path::Path;

use remote::Worker;
use wire::{Limit, Refusal, HELPER_FLAG, RAW_HELPER_FLAG};

const APP: &str = env!("CARGO_BIN_EXE_sealbook-desktop");
const LIMIT: Limit = Limit {
    max_side: 20_000,
    max_pixels: 64_000_000,
};

fn worker(flag: &str) -> Worker {
    Worker::start(Path::new(APP), flag).expect("starts")
}

#[test]
fn every_format_decodes_and_one_helper_takes_them_in_turn() {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};

    let picture = image::RgbaImage::from_pixel(40, 30, image::Rgba([255, 0, 0, 255]));
    let mut helper = worker(HELPER_FLAG);
    for format in [Png, Jpeg, Gif, WebP] {
        let picture = image::DynamicImage::ImageRgba8(picture.clone());
        let picture = match format {
            Jpeg => image::DynamicImage::ImageRgb8(picture.into_rgb8()),
            _ => picture,
        };
        let mut file = Cursor::new(Vec::new());
        picture.write_to(&mut file, format).expect("encoded");
        let decoded = helper
            .decode(file.get_ref(), LIMIT)
            .expect("the helper answers")
            .unwrap_or_else(|refusal| panic!("{format:?}: {refusal:?}"));
        assert_eq!((decoded.width, decoded.height), (40, 30), "{format:?}");
        assert!(decoded.rgba[0] > 240 && decoded.rgba[1] < 15, "{format:?}");
    }
}

#[test]
fn refusals_come_back_and_the_helper_carries_on() {
    let mut helper = worker(HELPER_FLAG);
    let mut file = Cursor::new(Vec::new());
    image::GrayImage::new(50, 50)
        .write_to(&mut file, image::ImageFormat::Png)
        .expect("encoded");
    let small = Limit {
        max_side: 100,
        max_pixels: 400,
    };
    for (bytes, limit, refusal) in [
        (file.get_ref().as_slice(), small, Refusal::TooLarge),
        (b"not a picture".as_slice(), LIMIT, Refusal::Unreadable),
    ] {
        let answer = helper.decode(bytes, limit).expect("the helper answers");
        assert_eq!(answer.err(), Some(refusal));
    }
    assert!(helper
        .decode(file.get_ref(), LIMIT)
        .is_ok_and(|a| a.is_ok()));
}

#[cfg(target_os = "macos")]
#[test]
fn a_raw_file_that_is_not_one_is_refused() {
    let answer = worker(RAW_HELPER_FLAG)
        .decode(b"not a NEF", LIMIT)
        .expect("the helper answers");
    assert_eq!(answer.err(), Some(Refusal::Unreadable));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "set SEALBOOK_NEF_TEST_FILE to a camera RAW file and run with --ignored"]
fn a_real_nef_renders_at_high_resolution() {
    let path = std::env::var_os("SEALBOOK_NEF_TEST_FILE").expect("NEF test file path");
    let bytes = std::fs::read(path).expect("read NEF test file");
    let mut helper = worker(RAW_HELPER_FLAG);
    for _ in 0..2 {
        let picture = helper
            .decode(&bytes, LIMIT)
            .expect("the helper answers")
            .expect("decodes");
        assert!(picture.width >= 1_000 && picture.height >= 1_000);
        assert!(picture.width <= 3_000 && picture.height <= 3_000);
    }
}
