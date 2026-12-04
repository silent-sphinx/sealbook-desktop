//! Contact photos: any picture the person picks becomes a 256 pixel square JPEG
//! data URI, the same shape the web client stores, so a card looks the same on
//! every device and the encrypted card stays small.

use std::io::Cursor;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;

use crate::images::{self, Refusal};

const SIZE: u32 = 256;
const QUALITY: u8 = 82;
/// Files larger than this are refused before decoding.
pub const MAX_BYTES: usize = 25 * 1024 * 1024;

pub const TOO_LARGE: &str = "That picture is too large. Choose one under 25 MB.";

/// Centre-crops to a square, scales to 256 by 256 and encodes as a JPEG data URI.
pub fn avatar_uri(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_BYTES {
        return Err(TOO_LARGE.into());
    }
    let picture = images::decode(bytes, images::FULL).map_err(|refusal| match refusal {
        Refusal::TooLarge => "That picture's dimensions are too large. Choose a smaller one.",
        Refusal::Unreadable => "That file isn't a picture Sealbook can read.",
    })?;
    let (width, height) = (picture.width(), picture.height());
    let side = width.min(height);
    let square = picture.crop_imm((width - side) / 2, (height - side) / 2, side, side);
    let small = square
        .resize_exact(SIZE, SIZE, FilterType::Lanczos3)
        .to_rgb8();

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut Cursor::new(&mut jpeg), QUALITY)
        .encode_image(&small)
        .map_err(|error| format!("Could not prepare the picture: {error}"))?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        RgbaImage::from_pixel(width, height, Rgba([200, 40, 40, 255]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn decoded(uri: &str) -> image::DynamicImage {
        let body = uri.strip_prefix("data:image/jpeg;base64,").unwrap();
        image::load_from_memory(&STANDARD.decode(body).unwrap()).unwrap()
    }

    #[test]
    fn any_shape_becomes_a_256_square_jpeg() {
        for (width, height) in [(1000, 400), (300, 900), (64, 64)] {
            let picture = decoded(&avatar_uri(&png(width, height)).unwrap());
            assert_eq!((picture.width(), picture.height()), (256, 256));
        }
    }

    #[test]
    fn the_centre_is_kept() {
        let mut left_red = RgbaImage::from_pixel(300, 100, Rgba([255, 0, 0, 255]));
        for x in 100..200 {
            for y in 0..100 {
                left_red.put_pixel(x, y, Rgba([0, 0, 255, 255]));
            }
        }
        let mut bytes = Vec::new();
        left_red
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let pixel = decoded(&avatar_uri(&bytes).unwrap()).to_rgb8()[(128, 128)];
        assert!(pixel[2] > 200 && pixel[0] < 60);
    }

    #[test]
    fn the_uri_has_the_prefix_the_core_requires() {
        let uri = avatar_uri(&png(10, 10)).unwrap();
        assert!(uri.starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn rejects_pictures_with_oversized_dimensions() {
        let message = avatar_uri(&crate::images::tests::png(20_001, 1)).unwrap_err();
        assert!(message.contains("dimensions"), "{message}");
    }

    #[test]
    fn rejects_files_that_are_not_pictures() {
        assert!(avatar_uri(b"not a picture").is_err());
        assert!(avatar_uri(&vec![0; MAX_BYTES + 1]).is_err());
    }
}
