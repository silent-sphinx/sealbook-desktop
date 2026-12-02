//! Decoding pictures from outside the app. A small file can claim huge
//! dimensions, so they are checked before any pixels are decoded.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

#[derive(Clone, Copy)]
pub struct Limit {
    max_side: u32,
    max_pixels: u64,
}

/// Contact photos and attachment previews, which this app and the web store
/// small. It still takes a phone photo imported whole.
pub const SMALL: Limit = Limit {
    max_side: 8_192,
    max_pixels: 16_000_000,
};

/// Whole photos and pictures the person picks, up to what a 50 megapixel camera
/// or a long panorama makes.
pub const FULL: Limit = Limit {
    max_side: 20_000,
    max_pixels: 64_000_000,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    TooLarge,
    Unreadable,
}

impl From<image::ImageError> for Refusal {
    fn from(error: image::ImageError) -> Self {
        match error {
            image::ImageError::Limits(_) => Refusal::TooLarge,
            _ => Refusal::Unreadable,
        }
    }
}

pub fn decode(bytes: &[u8], limit: Limit) -> Result<DynamicImage, Refusal> {
    // Screens and previews hold four bytes a pixel.
    let max_bytes = limit.max_pixels * 4;
    let mut limits = Limits::default();
    limits.max_image_width = Some(limit.max_side);
    limits.max_image_height = Some(limit.max_side);
    limits.max_alloc = Some(max_bytes);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Refusal::Unreadable)?;
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    // `max_alloc` alone would let a one byte greyscale picture grow fourfold
    // when converted, and `into_decoder` does not hold the output to it.
    if u64::from(width) * u64::from(height) > limit.max_pixels || decoder.total_bytes() > max_bytes
    {
        return Err(Refusal::TooLarge);
    }
    Ok(DynamicImage::from_decoder(decoder)?)
}

/// The picture as pixels Slint can show. Unlike an [`Image`], the buffer can
/// be made on another thread and handed to the window.
pub fn to_pixels(picture: DynamicImage) -> SharedPixelBuffer<Rgba8Pixel> {
    let pixels = picture.into_rgba8();
    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
    )
}

pub fn to_slint(picture: DynamicImage) -> Image {
    Image::from_rgba8(to_pixels(picture))
}

/// Runs `work` on a thread of its own and waits for it without holding up the
/// window, for decoding and file reads that can take seconds on a large picture.
/// `None` if the thread died.
pub async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver.await.ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use super::*;

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::GrayImage::new(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn refusal(bytes: &[u8], limit: Limit) -> Option<Refusal> {
        decode(bytes, limit).err()
    }

    #[test]
    fn each_limit_is_enforced() {
        let limit = Limit {
            max_side: 100,
            max_pixels: 400,
        };
        assert_eq!(refusal(&png(20, 20), limit), None);
        assert_eq!(refusal(&png(101, 1), limit), Some(Refusal::TooLarge));
        assert_eq!(refusal(&png(21, 20), limit), Some(Refusal::TooLarge));
        assert_eq!(refusal(b"not a picture", limit), Some(Refusal::Unreadable));
    }

    #[test]
    fn deep_pixels_count_by_their_size() {
        let limit = Limit {
            max_side: 100,
            max_pixels: 400,
        };
        let mut bytes = Cursor::new(Vec::new());
        image::ImageBuffer::<image::Rgba<u16>, _>::new(20, 20)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(refusal(bytes.get_ref(), limit), Some(Refusal::TooLarge));
    }

    #[test]
    fn full_pictures_take_more_than_small_ones() {
        let wide = png(8_193, 1);
        assert_eq!(refusal(&wide, SMALL), Some(Refusal::TooLarge));
        assert_eq!(refusal(&wide, FULL), None);
    }
}

#[cfg(test)]
mod off_thread_tests {
    use super::off_thread;

    #[test]
    fn work_runs_on_another_thread_and_its_result_comes_back() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let here = std::thread::current().id();
        let result = runtime.block_on(off_thread(move || std::thread::current().id()));
        assert!(result.is_some_and(|there| there != here));
    }
}
