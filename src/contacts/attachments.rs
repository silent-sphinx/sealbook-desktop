//! Files kept on a contact, as the web keeps them: each upload becomes an entry
//! in the card's `sealbook:attachments`, an image gets a small preview that
//! rides inside the sealed card, and the card is always written before the
//! stored file is touched, so a failure leaves an orphan for a sweep rather
//! than a card pointing at bytes that are gone.

use std::io::Cursor;
use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use sealbook_client::UploadedAttachment;
use sealbook_core::{attachment_limits, CoreContact, CoreContactDraft, CoreNoteAttachment};

use crate::images;

/// The web's `THUMBNAIL_EDGE`: the longer side of a preview.
const THUMBNAIL_EDGE: u32 = 512;
const THUMBNAIL_QUALITY: u8 = 70;

/// The largest file an upload takes.
pub fn max_size() -> u64 {
    attachment_limits().max_size
}

/// `"a.mov" exceeds the 100 MB limit.`, naming every file that was too large.
pub fn oversized_message(names: &[String]) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let limit = (max_size() as f64 / (1024.0 * 1024.0)).round();
    let list: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    let verb = if names.len() == 1 {
        "exceeds"
    } else {
        "exceed"
    };
    Some(format!("{} {verb} the {limit} MB limit.", list.join(", ")))
}

/// The media type a browser would give the file, from its extension.
pub fn mime_for(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}

pub fn is_image(mime: &str) -> bool {
    mime.starts_with("image/")
}

/// A preview of a picture: a JPEG data URI fitting 512 pixels, and the
/// picture's own size. None for anything this build cannot or will not decode.
pub fn preview(bytes: &[u8]) -> Option<(String, u32, u32)> {
    let picture = images::decode(bytes, images::FULL).ok()?;
    let (width, height) = (picture.width(), picture.height());
    let scale = (THUMBNAIL_EDGE as f64 / width.max(height) as f64).min(1.0);
    let small = picture
        .resize(
            ((width as f64 * scale).round() as u32).max(1),
            ((height as f64 * scale).round() as u32).max(1),
            FilterType::Triangle,
        )
        .to_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut Cursor::new(&mut jpeg), THUMBNAIL_QUALITY)
        .encode_image(&small)
        .ok()?;
    Some((
        format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)),
        width,
        height,
    ))
}

/// The entry a card stores for an upload.
pub fn entry(
    name: &str,
    mime: &str,
    uploaded: &UploadedAttachment,
    preview: Option<(String, u32, u32)>,
) -> CoreNoteAttachment {
    let (thumbnail, width, height) = match preview {
        Some((uri, width, height)) => (Some(uri), Some(width), Some(height)),
        None => (None, None, None),
    };
    CoreNoteAttachment {
        id: uploaded.attachment_id.to_string(),
        filename: name.to_string(),
        mime_type: mime.to_string(),
        byte_size: uploaded.byte_size,
        width,
        height,
        adk: uploaded.key_b64.clone(),
        content_hash: uploaded.content_hash_b64.clone(),
        chunk_size: uploaded.chunk_size,
        chunk_count: uploaded.chunk_count,
        thumbnail,
        extra: "{}".to_string(),
        ..Default::default()
    }
}

/// What the vault needs to fetch an entry's bytes; None for an id that is not a UUID.
pub fn reference_of(entry: &CoreNoteAttachment) -> Option<UploadedAttachment> {
    Some(UploadedAttachment {
        attachment_id: entry.id.parse().ok()?,
        key_b64: entry.adk.clone(),
        content_hash_b64: entry.content_hash.clone(),
        chunk_size: entry.chunk_size,
        chunk_count: entry.chunk_count,
        byte_size: entry.byte_size,
    })
}

/// The card with `entry` added after its others, or None when it already has it.
pub fn with_added(card: &CoreContact, entry: CoreNoteAttachment) -> Option<CoreContactDraft> {
    if card.attachments.iter().any(|kept| kept.id == entry.id) {
        return None;
    }
    let mut draft = card.draft();
    draft.attachments.push(entry);
    Some(draft)
}

/// The card without the entry `id`, or None when it has no such entry.
pub fn with_removed(card: &CoreContact, id: &str) -> Option<CoreContactDraft> {
    let at = card.attachments.iter().position(|kept| kept.id == id)?;
    let mut draft = card.draft();
    draft.attachments.remove(at);
    Some(draft)
}

/// Where the viewer lands after the entry at `index` is deleted from a list of
/// `len` (before the delete): the one that took its place, or the new last.
pub fn index_after_delete(index: usize, len: usize) -> Option<usize> {
    let left = len.checked_sub(1)?;
    (left > 0).then(|| index.min(left - 1))
}

/// One step through the viewer, wrapping at either end.
pub fn step(index: usize, delta: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (index as i64 + delta as i64).rem_euclid(len as i64) as usize
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgba, RgbaImage};
    use sealbook_core::contact_parse;

    use super::*;

    fn uploaded() -> UploadedAttachment {
        UploadedAttachment {
            attachment_id: "00000000-0000-0000-0000-000000000007".parse().unwrap(),
            key_b64: "key".into(),
            content_hash_b64: "hash".into(),
            chunk_size: 1024,
            chunk_count: 2,
            byte_size: 1500,
        }
    }

    fn card() -> CoreContact {
        contact_parse("ada", r#"{"@type":"Card","name":{"full":"Ada"}}"#)
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        RgbaImage::from_pixel(width, height, Rgba([20, 120, 200, 255]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn oversized_pictures_get_no_preview() {
        assert!(preview(&crate::images::tests::png(20_001, 1)).is_none());
    }

    #[test]
    fn oversized_files_are_all_named() {
        assert_eq!(oversized_message(&[]), None);
        let one = oversized_message(&["a.mov".into()]).unwrap();
        assert!(one.starts_with("\"a.mov\" exceeds the "), "{one}");
        let two = oversized_message(&["a.mov".into(), "b.iso".into()]).unwrap();
        assert!(two.starts_with("\"a.mov\", \"b.iso\" exceed the "), "{two}");
        assert!(two.ends_with(" MB limit."));
    }

    #[test]
    fn a_preview_fits_512_and_keeps_the_real_size() {
        let (uri, width, height) = preview(&png(1600, 800)).unwrap();
        assert_eq!((width, height), (1600, 800));
        let body = STANDARD
            .decode(uri.strip_prefix("data:image/jpeg;base64,").unwrap())
            .unwrap();
        let small = image::load_from_memory(&body).unwrap();
        assert_eq!((small.width(), small.height()), (512, 256));
        assert!(preview(b"not a picture").is_none());
    }

    #[test]
    fn an_entry_round_trips_through_the_card() {
        let entry = entry(
            "photo.png",
            "image/png",
            &uploaded(),
            Some(("data:x".into(), 4, 2)),
        );
        let back = reference_of(&entry).unwrap();
        assert_eq!(back.attachment_id, uploaded().attachment_id);
        assert_eq!(
            (back.key_b64.as_str(), back.chunk_count, back.byte_size),
            ("key", 2, 1500)
        );
        let draft = with_added(&card(), entry.clone()).unwrap();
        let raw = sealbook_core::contact_write(&draft, "2026-01-01T00:00:00Z").unwrap();
        let stored = contact_parse("ada", &raw);
        assert_eq!(stored.attachments.len(), 1);
        assert_eq!(stored.attachments[0].filename, "photo.png");
        assert_eq!(stored.attachments[0].thumbnail.as_deref(), Some("data:x"));
        assert!(with_added(&stored, entry.clone()).is_none(), "added once");
        let draft = with_removed(&stored, &entry.id).unwrap();
        assert!(draft.attachments.is_empty());
        assert!(with_removed(&card(), &entry.id).is_none());
    }

    #[test]
    fn the_viewer_wraps_and_lands_on_a_neighbour_after_a_delete() {
        assert_eq!(step(0, -1, 3), 2);
        assert_eq!(step(2, 1, 3), 0);
        assert_eq!(step(0, 1, 0), 0);
        assert_eq!(index_after_delete(1, 3), Some(1));
        assert_eq!(index_after_delete(2, 3), Some(1));
        assert_eq!(index_after_delete(0, 1), None);
    }

    #[test]
    fn media_types_follow_the_extension() {
        assert_eq!(mime_for(Path::new("a/B.JPG")), "image/jpeg");
        assert_eq!(mime_for(Path::new("notes.pdf")), "application/pdf");
        assert_eq!(mime_for(Path::new("blob")), "application/octet-stream");
        assert!(is_image("image/webp") && !is_image("application/pdf"));
    }
}
