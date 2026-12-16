//! The decoders themselves, which run in a picture helper. A small file can
//! claim huge dimensions, so they are checked before any pixels are decoded.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

use super::wire::{Limit, Pixels, Refusal};

impl From<image::ImageError> for Refusal {
    fn from(error: image::ImageError) -> Self {
        match error {
            image::ImageError::Limits(_) => Refusal::TooLarge,
            _ => Refusal::Unreadable,
        }
    }
}

/// PNG, JPEG, GIF and WebP.
pub fn raster(bytes: &[u8], limit: Limit) -> Result<Pixels, Refusal> {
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
    let picture = DynamicImage::from_decoder(decoder)?.into_rgba8();
    Ok(Pixels {
        width,
        height,
        rgba: picture.into_raw(),
    })
}

/// A camera's RAW file, through Apple's decoder.
#[cfg(target_os = "macos")]
pub fn raw(bytes: &[u8], limit: Limit) -> Result<Pixels, Refusal> {
    use std::ffi::c_void;
    use std::slice;

    unsafe extern "C" {
        fn sealbook_nef_decode(
            bytes: *const u8,
            count: usize,
            max_side: u32,
            max_pixels: u64,
            status: *mut i32,
            width: *mut u32,
            height: *mut u32,
        ) -> *mut u8;
        fn sealbook_nef_free(pixels: *mut c_void);
    }

    let (mut status, mut width, mut height) = (0, 0, 0);
    // SAFETY: the Swift decoder reads `bytes` for `count` bytes, writes the
    // three results to live pointers, and returns a buffer released by its
    // paired free function.
    let pixels = unsafe {
        sealbook_nef_decode(
            bytes.as_ptr(),
            bytes.len(),
            limit.max_side,
            limit.max_pixels,
            &mut status,
            &mut width,
            &mut height,
        )
    };
    if pixels.is_null() {
        return Err(if status == 1 {
            Refusal::TooLarge
        } else {
            Refusal::Unreadable
        });
    }
    let Some(length) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        unsafe { sealbook_nef_free(pixels.cast()) };
        return Err(Refusal::TooLarge);
    };
    let rgba = unsafe {
        let rgba = slice::from_raw_parts(pixels, length).to_vec();
        sealbook_nef_free(pixels.cast());
        rgba
    };
    Ok(Pixels {
        width,
        height,
        rgba,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn raw(_bytes: &[u8], _limit: Limit) -> Result<Pixels, Refusal> {
    Err(Refusal::Unreadable)
}
