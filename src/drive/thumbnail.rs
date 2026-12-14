//! The small picture stored beside an image file, so a folder can show it
//! without fetching the file.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;

use crate::images;

const SIDE: u32 = 320;
const QUALITY: u8 = 70;

/// A JPEG of at most 320 pixels a side, and its size, or `None` when the bytes
/// are not a picture this build reads or are too large to decode safely.
/// Re-encoding drops the original's metadata, GPS included.
pub fn make(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    make_named(bytes, "")
}

pub fn make_named(bytes: &[u8], name: &str) -> Option<(Vec<u8>, u32, u32)> {
    let picture = images::decode_named(bytes, name, images::FULL).ok()?;
    let small = picture.thumbnail(SIDE, SIDE).into_rgb8();
    let (width, height) = small.dimensions();
    let mut out = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode_image(&small)
        .ok()?;
    Some((out.into_inner(), width, height))
}

/// The MIME type to record for a file, by extension.
pub fn mime_for(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("nef") => "image/x-nikon-nef",
        Some("pdf") => "application/pdf",
        Some("txt" | "md" | "log") => "text/plain",
        Some("zip") => "application/zip",
        Some("mp4") => "video/mp4",
        Some("mp3") => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_picture_becomes_a_small_jpeg_and_junk_is_refused() {
        let big = images::tests::png(1000, 500);
        let (jpeg, width, height) = make(&big).expect("a thumbnail");
        assert_eq!((width, height), (320, 160));
        assert_eq!(&jpeg[..2], &[0xff, 0xd8], "a JPEG");
        assert!(make(b"not a picture").is_none());
    }
}
