//! Decoding pictures from outside the app. Other people made many of them, so
//! the decoders run in helper processes that hold no keys.

mod decoder;
mod helper;
// Unit tests decode in their own process.
#[cfg_attr(test, allow(dead_code))]
mod remote;
mod wire;

use std::panic::{self, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use image::DynamicImage;
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub use helper::run as decode_helper;
pub use remote::forget_helpers;
pub use wire::{Limit, Refusal, HELPER_FLAG, RAW_HELPER_FLAG};

use wire::Pixels;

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

/// A picture to search for a pairing code.
pub const CODE_PHOTO: Limit = Limit {
    max_side: 12_000,
    max_pixels: 64_000_000,
};

pub fn decode(bytes: &[u8], limit: Limit) -> Result<DynamicImage, Refusal> {
    #[cfg(not(test))]
    let decoded = remote::raster(bytes, limit);
    // There is no app to run as a helper; `tests/picture_helper.rs` covers that.
    #[cfg(test)]
    let decoded = decoder::raster(bytes, limit);
    picture(decoded?)
}

pub fn decode_named(bytes: &[u8], name: &str, limit: Limit) -> Result<DynamicImage, Refusal> {
    let is_nef = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("nef"));
    if !is_nef {
        return decode(bytes, limit);
    }
    #[cfg(not(test))]
    let decoded = remote::raw(bytes, limit);
    #[cfg(test)]
    let decoded = decoder::raw(bytes, limit);
    picture(decoded?)
}

fn picture(decoded: Pixels) -> Result<DynamicImage, Refusal> {
    image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or(Refusal::Unreadable)
}

/// The picture made to fit `max_width` and `max_pixels`, for one that stays in
/// memory while it is shown.
pub fn shrink(picture: DynamicImage, max_width: u32, max_pixels: u64) -> DynamicImage {
    let (width, height) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = (f64::from(max_width) / width).min((max_pixels as f64 / (width * height)).sqrt());
    if scale >= 1.0 {
        return picture;
    }
    let side = |full: f64| ((full * scale) as u32).max(1);
    picture.thumbnail_exact(side(width), side(height))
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
    fn a_picture_is_shrunk_to_both_limits_and_keeps_its_shape() {
        let size = |width, height, max_width, max_pixels| {
            let picture = shrink(
                DynamicImage::new_rgba8(width, height),
                max_width,
                max_pixels,
            );
            (picture.width(), picture.height())
        };
        assert_eq!(size(400, 300, 400, 120_000), (400, 300));
        assert_eq!(size(400, 300, 200, 120_000), (200, 150));
        assert_eq!(size(400, 300, 400, 30_000), (200, 150));
        assert_eq!(size(4_000, 1, 100, 120_000), (100, 1));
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
