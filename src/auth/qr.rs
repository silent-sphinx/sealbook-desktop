//! A pairing code's QR: drawn as an image for another device to scan, and read
//! back from a picture of one. Scanners want dark modules on white whatever the
//! app's theme is, so the colours are fixed.

use std::io::Cursor;
use std::path::Path;

use image::{GrayImage, ImageReader, Limits};
use qrcode::{Color, QrCode};
use sealbook_core::PAIR_QR_PREFIX;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const QUIET_MODULES: usize = 4;
const PIXELS_PER_MODULE: usize = 6;

/// A picture is refused past these before it is decoded, because a small file
/// can claim huge dimensions.
const MAX_BYTES: u64 = 25 * 1024 * 1024;
const MAX_SIDE: u32 = 12_000;
const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;
/// A noisy photo often reads better once shrunk to this.
const SHRUNK_SIDE: u32 = 1600;

const TOO_LARGE: &str = "That picture is too large. Choose one under 25 MB.";
const UNREADABLE: &str = "That file isn't a picture Sealbook can read.";
const NO_CODE: &str = "No Sealbook pairing code was found in that picture.";

fn is_pairing_text(text: &str) -> bool {
    text.get(..PAIR_QR_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(PAIR_QR_PREFIX))
}

/// The first pairing code in one greyscale picture, as it is.
pub fn in_frame(picture: &GrayImage) -> Option<String> {
    let (width, height) = picture.dimensions();
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(width as usize, height as usize, |x, y| {
            picture.get_pixel(x as u32, y as u32).0[0]
        });
    prepared
        .detect_grids()
        .into_iter()
        .filter_map(|grid| grid.decode().ok())
        .map(|(_, text)| text)
        .find(|text| is_pairing_text(text))
}

/// The text of the first pairing QR code in a picture.
fn read(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(TOO_LARGE.into());
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| UNREADABLE.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let picture = reader.decode().map_err(|_| UNREADABLE.to_string())?;
    if let Some(text) = in_frame(&picture.to_luma8()) {
        return Ok(text);
    }
    if picture.width().max(picture.height()) > SHRUNK_SIDE {
        let shrunk = picture.thumbnail(SHRUNK_SIDE, SHRUNK_SIDE).to_luma8();
        if let Some(text) = in_frame(&shrunk) {
            return Ok(text);
        }
    }
    Err(NO_CODE.into())
}

pub fn read_file(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path)
        .map_err(|_| UNREADABLE.to_string())?
        .len();
    if size > MAX_BYTES {
        return Err(TOO_LARGE.into());
    }
    read(&std::fs::read(path).map_err(|_| UNREADABLE.to_string())?)
}

/// The modules row by row, with the quiet zone included, `true` where dark.
fn modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let inner = code.width();
    let side = inner + 2 * QUIET_MODULES;
    let mut grid = vec![false; side * side];
    for (index, colour) in code.to_colors().into_iter().enumerate() {
        let (x, y) = (index % inner, index / inner);
        grid[(y + QUIET_MODULES) * side + x + QUIET_MODULES] = colour == Color::Dark;
    }
    Some((side, grid))
}

pub fn image(text: &str) -> Option<Image> {
    let (side, grid) = modules(text)?;
    let size = side * PIXELS_PER_MODULE;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(size as u32, size as u32);
    let pixels = buffer.make_mut_slice();
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (index % size, index / size);
        let dark = grid[(y / PIXELS_PER_MODULE) * side + x / PIXELS_PER_MODULE];
        let level = if dark { 0 } else { 255 };
        *pixel = Rgba8Pixel::new(level, level, level, 255);
    }
    Some(Image::from_rgba8(buffer))
}

/// A code drawn on a white square of at least `page` pixels.
#[cfg(test)]
pub fn test_picture(text: &str, page: u32) -> GrayImage {
    let (side, grid) = modules(text).unwrap();
    let size = (side * PIXELS_PER_MODULE) as u32;
    let canvas = size.max(page);
    GrayImage::from_fn(canvas, canvas, |x, y| {
        let dark = x < size
            && y < size
            && grid[(y as usize / PIXELS_PER_MODULE) * side + x as usize / PIXELS_PER_MODULE];
        image::Luma([if dark { 0 } else { 255 }])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quiet_zone_is_light_and_a_finder_corner_is_dark() {
        let (side, grid) = modules("sealbook:pair:example").unwrap();
        assert!(grid[..side * QUIET_MODULES].iter().all(|dark| !dark));
        assert!(grid[QUIET_MODULES * side + QUIET_MODULES]);
    }

    /// A PNG of the code, drawn on a white page of at least `page` pixels.
    fn picture(text: &str, page: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        test_picture(text, page)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    const PAIRING: &str = "SEALBOOK-PAIR:ABANDON ABILITY ABLE ABOUT ABOVE ABSENT ABSORB ABSTRACT";

    #[test]
    fn a_pairing_code_is_read_back_from_a_picture() {
        assert_eq!(read(&picture(PAIRING, 0)).unwrap(), PAIRING);
        // Small within a large picture, as in a screenshot of a whole display.
        assert_eq!(read(&picture(PAIRING, 2400)).unwrap(), PAIRING);
        let lower = PAIRING.to_lowercase();
        assert_eq!(read(&picture(&lower, 0)).unwrap(), lower);
    }

    #[test]
    fn another_qr_code_is_not_a_pairing_code() {
        assert_eq!(
            read(&picture("https://example.com", 0)).unwrap_err(),
            NO_CODE
        );
    }

    #[test]
    fn a_file_that_is_not_a_usable_picture_is_refused() {
        assert_eq!(read(b"not a picture").unwrap_err(), UNREADABLE);
        assert_eq!(
            read(&vec![0; MAX_BYTES as usize + 1]).unwrap_err(),
            TOO_LARGE
        );
        let wide = GrayImage::new(MAX_SIDE + 1, 1);
        let mut bytes = Vec::new();
        wide.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(read(&bytes).unwrap_err(), UNREADABLE);
    }

    #[test]
    fn the_image_is_square_and_scaled() {
        let (side, _) = modules("sealbook:pair:example").unwrap();
        let image = image("sealbook:pair:example").unwrap();
        assert_eq!(image.size().width as usize, side * PIXELS_PER_MODULE);
        assert_eq!(image.size().width, image.size().height);
    }
}
