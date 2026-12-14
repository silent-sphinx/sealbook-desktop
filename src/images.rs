//! Decoding pictures from outside the app. A small file can claim huge
//! dimensions, so they are checked before any pixels are decoded.

use std::io::Cursor;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use slint::{Rgba8Pixel, SharedPixelBuffer};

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

pub fn decode_named(bytes: &[u8], name: &str, limit: Limit) -> Result<DynamicImage, Refusal> {
    let is_nef = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("nef"));
    if !is_nef {
        return decode(bytes, limit);
    }

    #[cfg(target_os = "macos")]
    {
        return decode_nef(bytes, limit);
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bytes, limit);
        Err(Refusal::Unreadable)
    }
}

#[cfg(target_os = "macos")]
fn decode_nef(bytes: &[u8], limit: Limit) -> Result<DynamicImage, Refusal> {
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
    image::RgbaImage::from_raw(width, height, rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or(Refusal::Unreadable)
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

/// How many jobs run at once. More would only have a folder of pictures decoding
/// all together, each holding its pixels.
const WORKERS: usize = 4;

type Job = Box<dyn FnOnce() + Send>;

/// The queue the worker threads take from. They start with the first job and
/// last as long as the app.
fn queue() -> &'static mpsc::Sender<Job> {
    static QUEUE: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Job>();
        let receiver = Arc::new(Mutex::new(receiver));
        for _ in 0..WORKERS {
            let receiver = Arc::clone(&receiver);
            std::thread::spawn(move || loop {
                // Unlocked again before the job runs, so the others can take the next.
                let job = receiver.lock().map(|jobs| jobs.recv());
                let Ok(Ok(job)) = job else { return };
                // The panic is already reported, and its caller sees no answer.
                // The worker has to live on for the next job.
                let _ = panic::catch_unwind(AssertUnwindSafe(job));
            });
        }
        sender
    })
}

/// Runs `work` on a worker thread and waits for it without holding up the
/// window, for decoding and file reads that can take seconds on a large picture.
/// `None` if the work panicked.
pub async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let job = Box::new(move || {
        let _ = sender.send(work());
    });
    queue().send(job).ok()?;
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

    #[test]
    fn named_nef_files_use_the_raw_decoder() {
        assert_eq!(
            decode_named(b"not a NEF", "camera.NEF", FULL).err(),
            Some(Refusal::Unreadable)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "set SEALBOOK_NEF_TEST_FILE to a camera RAW file and run with --ignored"]
    fn real_nef_renders_at_high_resolution() {
        let path = std::env::var_os("SEALBOOK_NEF_TEST_FILE").expect("NEF test file path");
        let bytes = std::fs::read(path).expect("read NEF test file");
        let picture = decode_named(&bytes, "camera.nef", FULL).expect("decode NEF");
        assert!(picture.width() >= 1_000 && picture.height() >= 1_000);
        assert!(picture.width() <= 3_000 && picture.height() <= 3_000);
    }
}

#[cfg(test)]
mod off_thread_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::{off_thread, WORKERS};

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    }

    #[test]
    fn work_runs_on_another_thread_and_its_result_comes_back() {
        let here = std::thread::current().id();
        let result = runtime().block_on(off_thread(move || std::thread::current().id()));
        assert!(result.is_some_and(|there| there != here));
    }

    #[test]
    fn only_so_many_jobs_run_at_once_and_all_of_them_finish() {
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        runtime().block_on(async {
            let jobs: Vec<_> = (0..WORKERS * 3)
                .map(|_| {
                    tokio::spawn(off_thread(|| {
                        let running = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
                        MOST.fetch_max(running, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(10));
                        RUNNING.fetch_sub(1, Ordering::SeqCst);
                    }))
                })
                .collect();
            for job in jobs {
                assert!(job.await.unwrap().is_some());
            }
        });
        assert!(MOST.load(Ordering::SeqCst) <= WORKERS);
    }

    #[test]
    fn work_that_panics_answers_nothing_and_costs_no_worker() {
        let runtime = runtime();
        for _ in 0..=WORKERS {
            let result: Option<()> = runtime.block_on(off_thread(|| panic!("expected")));
            assert!(result.is_none());
        }
        assert_eq!(runtime.block_on(off_thread(|| 1)), Some(1));
    }
}
