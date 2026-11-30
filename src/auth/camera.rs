//! Scanning a pairing QR code with the camera, on a Mac. A thread owns the
//! camera, looks for a code in each frame and reports what it sees. Frames are
//! only ever held in memory.

use std::io;
use std::panic;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::GrayImage;
use slint::{Rgb8Pixel, SharedPixelBuffer};

use super::qr;

/// Whether this build can use a camera at all.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// Wider than this is more than the preview can show.
const PREVIEW_WIDTH: u32 = 960;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Only the Mac half reports most of these.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Problem {
    Denied,
    NoCamera,
    Failed,
    /// The camera started but sends nothing, or stopped sending.
    NoPicture,
    /// Nobody showed it a code, so it is not left on.
    NothingFound,
}

impl Problem {
    pub fn message(self) -> &'static str {
        match self {
            Self::Denied => {
                "Sealbook may not use the camera. Allow it in System Settings, under Privacy & Security, Camera."
            }
            Self::NoCamera => "No camera was found.",
            Self::Failed => "The camera could not be started.",
            Self::NoPicture => "The camera is not sending a picture. Another app may be using it.",
            Self::NothingFound => "No pairing code was seen, so the camera was turned off.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum State {
    /// Including while macOS asks the person for permission.
    Starting,
    Running,
    Broken(Problem),
}

pub enum Scan {
    /// What the camera sees, mirrored as people expect of a camera facing them.
    Preview(SharedPixelBuffer<Rgb8Pixel>),
    /// The text of a pairing QR code. Nothing follows it.
    Found(String),
    /// Nothing follows this either.
    Failed(Problem),
}

trait Source {
    fn state(&self) -> State;
    /// A frame not handed out before.
    fn frame(&mut self) -> Option<GrayImage>;
}

#[derive(Clone, Copy)]
struct Limits {
    /// How long a running camera may go without a frame.
    silence: Duration,
    /// How long it stays on without finding a code.
    searching: Duration,
    pause: Duration,
}

const LIMITS: Limits = Limits {
    silence: Duration::from_secs(10),
    searching: Duration::from_secs(120),
    pause: Duration::from_millis(15),
};

fn preview(frame: &GrayImage) -> SharedPixelBuffer<Rgb8Pixel> {
    let step = frame.width().div_ceil(PREVIEW_WIDTH).max(1);
    let (width, height) = (
        (frame.width() / step).max(1),
        (frame.height() / step).max(1),
    );
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    for (index, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index as u32 % width, index as u32 / width);
        let level = frame.get_pixel((width - 1 - x) * step, y * step).0[0];
        *pixel = Rgb8Pixel::new(level, level, level);
    }
    buffer
}

fn watch(
    source: &mut impl Source,
    stop: &AtomicBool,
    limits: Limits,
    mut report: impl FnMut(Scan),
) {
    let mut running_since = None;
    let mut last_frame = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match source.state() {
            State::Broken(problem) => return report(Scan::Failed(problem)),
            State::Starting => {
                std::thread::sleep(limits.pause);
                continue;
            }
            State::Running => {}
        }
        let since = *running_since.get_or_insert_with(|| {
            last_frame = Instant::now();
            last_frame
        });
        if since.elapsed() >= limits.searching {
            return report(Scan::Failed(Problem::NothingFound));
        }
        let Some(frame) = source.frame() else {
            if last_frame.elapsed() >= limits.silence {
                return report(Scan::Failed(Problem::NoPicture));
            }
            std::thread::sleep(limits.pause);
            continue;
        };
        last_frame = Instant::now();
        report(Scan::Preview(preview(&frame)));
        // A decoder that panics on an odd picture should cost that frame, not the scan.
        if let Ok(Some(code)) = panic::catch_unwind(|| qr::in_frame(&frame)) {
            return report(Scan::Found(code));
        }
    }
}

/// A scan in progress. Dropping it turns the camera off.
pub struct Scanner {
    stop: Arc<AtomicBool>,
}

impl Scanner {
    /// `report` is called on the scanning thread.
    pub fn start(report: impl FnMut(Scan) + Send + 'static) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("sealbook-camera".into())
            .spawn(move || {
                // Opened and closed on this thread, because both can block.
                watch(&mut sys::Camera::start(), &stopped, LIMITS, report);
            })?;
        Ok(Self { stop })
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use image::GrayImage;

    use super::{Problem, Source, State};

    extern "C" {
        fn sealbook_camera_start() -> *mut c_void;
        fn sealbook_camera_state(camera: *mut c_void) -> i32;
        fn sealbook_camera_frame(
            camera: *mut c_void,
            buffer: *mut u8,
            capacity: usize,
            width: *mut usize,
            height: *mut usize,
        ) -> bool;
        fn sealbook_camera_stop(camera: *mut c_void);
    }

    /// Room for a 1080p frame. A larger one makes the buffer grow.
    const USUAL_FRAME: usize = 1920 * 1080;

    pub struct Camera {
        handle: NonNull<c_void>,
        buffer: Vec<u8>,
    }

    impl Camera {
        pub fn start() -> Self {
            // SAFETY: takes nothing, and returns a camera that `drop` gives back.
            let handle = unsafe { sealbook_camera_start() };
            Self {
                handle: NonNull::new(handle).expect("Swift always returns a camera"),
                buffer: vec![0; USUAL_FRAME],
            }
        }
    }

    impl Source for Camera {
        fn state(&self) -> State {
            // SAFETY: the handle is live until `drop`.
            match unsafe { sealbook_camera_state(self.handle.as_ptr()) } {
                0 => State::Starting,
                1 => State::Running,
                2 => State::Broken(Problem::Denied),
                3 => State::Broken(Problem::NoCamera),
                _ => State::Broken(Problem::Failed),
            }
        }

        fn frame(&mut self) -> Option<GrayImage> {
            let (mut width, mut height) = (0, 0);
            // SAFETY: the handle is live, and Swift writes at most `capacity`
            // bytes into the buffer.
            let copied = unsafe {
                sealbook_camera_frame(
                    self.handle.as_ptr(),
                    self.buffer.as_mut_ptr(),
                    self.buffer.len(),
                    &mut width,
                    &mut height,
                )
            };
            let size = width.checked_mul(height)?;
            if !copied {
                // Too big to copy: make room for the next try.
                if size > self.buffer.len() {
                    self.buffer.resize(size, 0);
                }
                return None;
            }
            GrayImage::from_raw(
                u32::try_from(width).ok()?,
                u32::try_from(height).ok()?,
                self.buffer.get(..size)?.to_vec(),
            )
        }
    }

    impl Drop for Camera {
        fn drop(&mut self) {
            // SAFETY: this is the one place the handle is given back.
            unsafe { sealbook_camera_stop(self.handle.as_ptr()) }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    use image::GrayImage;

    use super::{Problem, Source, State};

    pub struct Camera;

    impl Camera {
        pub fn start() -> Self {
            Self
        }
    }

    impl Source for Camera {
        fn state(&self) -> State {
            State::Broken(Problem::NoCamera)
        }

        fn frame(&mut self) -> Option<GrayImage> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct Fake {
        state: State,
        frames: VecDeque<GrayImage>,
    }

    impl Fake {
        fn running(frames: impl IntoIterator<Item = GrayImage>) -> Self {
            Self {
                state: State::Running,
                frames: frames.into_iter().collect(),
            }
        }
    }

    impl Source for Fake {
        fn state(&self) -> State {
            self.state
        }

        fn frame(&mut self) -> Option<GrayImage> {
            self.frames.pop_front()
        }
    }

    const QUICK: Limits = Limits {
        silence: Duration::from_millis(40),
        searching: Duration::from_secs(5),
        pause: Duration::from_millis(1),
    };

    const PAIRING: &str = "SEALBOOK-PAIR:ABANDON ABILITY ABLE ABOUT ABOVE ABSENT ABSORB ABSTRACT";

    /// What a scan reported, with each preview counted and not kept.
    fn run(source: &mut Fake, limits: Limits) -> (usize, Vec<Result<String, Problem>>) {
        let (mut previews, mut ends) = (0, Vec::new());
        watch(source, &AtomicBool::new(false), limits, |scan| match scan {
            Scan::Preview(_) => previews += 1,
            Scan::Found(code) => ends.push(Ok(code)),
            Scan::Failed(problem) => ends.push(Err(problem)),
        });
        (previews, ends)
    }

    #[test]
    fn the_first_pairing_code_seen_ends_the_scan() {
        let blank = GrayImage::from_pixel(640, 480, image::Luma([200]));
        let code = qr::test_picture(PAIRING, 640);
        let mut camera = Fake::running([blank.clone(), code, blank]);
        let (previews, ends) = run(&mut camera, QUICK);
        assert_eq!(previews, 2);
        assert_eq!(ends, [Ok(PAIRING.to_string())]);
        assert_eq!(camera.frames.len(), 1);
    }

    #[test]
    fn a_camera_that_cannot_run_says_why() {
        let mut camera = Fake::running([]);
        camera.state = State::Broken(Problem::Denied);
        assert_eq!(run(&mut camera, QUICK).1, [Err(Problem::Denied)]);
    }

    #[test]
    fn a_silent_camera_is_given_up_on() {
        assert_eq!(
            run(&mut Fake::running([]), QUICK).1,
            [Err(Problem::NoPicture)]
        );
    }

    #[test]
    fn the_camera_is_not_left_on_with_nothing_to_find() {
        let limits = Limits {
            searching: Duration::from_millis(20),
            silence: Duration::from_secs(5),
            ..QUICK
        };
        assert_eq!(
            run(&mut Fake::running([]), limits).1,
            [Err(Problem::NothingFound)]
        );
    }

    #[test]
    fn a_stopped_scan_reports_nothing() {
        let mut camera = Fake::running([qr::test_picture(PAIRING, 0)]);
        watch(&mut camera, &AtomicBool::new(true), QUICK, |_| {
            panic!("a stopped scan reported something")
        });
    }

    #[test]
    fn the_preview_is_mirrored_and_no_wider_than_it_needs_to_be() {
        let frame = GrayImage::from_fn(1280, 720, |x, _| image::Luma([u8::from(x < 640) * 255]));
        let small = preview(&frame);
        assert_eq!((small.width(), small.height()), (640, 360));
        let row = &small.as_slice()[..640];
        assert_eq!(row[0].r, 0);
        assert_eq!(row[639].r, 255);
    }
}
