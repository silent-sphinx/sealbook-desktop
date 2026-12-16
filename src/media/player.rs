//! Plays one file: a thread has the decode helper read ahead and feeds the sound
//! device, and the window asks for the frame that is due. The sound drives the
//! clock, so the picture follows what is heard.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use super::remote::Decoder;
use super::wire::{Chunk, HELPER_FLAG};
use crate::isolate::{self, Helper, Pipes};

/// How far ahead to decode, and the most to hold when the file keeps its sound
/// and picture far apart.
const SOUND_AHEAD: f64 = 0.5;
const SOUND_MOST: f64 = 6.0;
const FRAMES_AHEAD: usize = 8;
const FRAMES_MOST: usize = 48;

type Pixels = SharedPixelBuffer<Rgba8Pixel>;

#[derive(Default)]
struct State {
    samples: VecDeque<f32>,
    frames: VecDeque<(f64, Pixels)>,
    clock: f64,
    duration: f64,
    rate: u32,
    /// Samples a frame in `samples`.
    channels: usize,
    playing: bool,
    ready: bool,
    failed: bool,
    has_video: bool,
    /// Whether the sound device keeps the clock.
    audible: bool,
    /// The whole file has been decoded.
    drained: bool,
    seek: Option<f64>,
    /// Show the next frame at once, even while paused.
    still: bool,
    stop: bool,
}

impl State {
    fn sound_held(&self) -> f64 {
        self.samples.len() as f64 / (self.channels.max(1) as f64 * f64::from(self.rate.max(1)))
    }

    fn wants_more(&self) -> bool {
        let sound = self.audible
            && self.sound_held() < SOUND_AHEAD
            && (!self.has_video || self.frames.len() < FRAMES_MOST);
        let picture =
            self.has_video && self.frames.len() < FRAMES_AHEAD && self.sound_held() < SOUND_MOST;
        !self.drained && (sound || picture)
    }

    fn ended(&self) -> bool {
        self.drained
            && self.seek.is_none()
            && (!self.audible || self.samples.len() < self.channels.max(1))
            && self.frames.is_empty()
    }

    /// Fills the device's buffer of `device_channels` a frame.
    fn fill(&mut self, out: &mut [f32], device_channels: usize) {
        out.fill(0.0);
        if !self.playing || self.seek.is_some() {
            return;
        }
        let channels = self.channels.max(1);
        let wanted = out.len() / device_channels.max(1);
        let mut written = 0;
        for frame in out.chunks_mut(device_channels.max(1)) {
            if self.samples.len() < channels {
                break;
            }
            for (to, sample) in frame.iter_mut().zip(self.samples.drain(..channels)) {
                *to = sample;
            }
            written += 1;
        }
        // The picture goes on past the end of the sound, or past a long gap in it.
        if self.has_video && (self.drained || self.frames.len() >= FRAMES_MOST) {
            written = wanted;
        }
        self.clock += written as f64 / f64::from(self.rate.max(1));
    }
}

#[derive(Clone)]
struct Shared(Arc<Mutex<State>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Snapshot {
    pub ready: bool,
    pub failed: bool,
    pub playing: bool,
    pub has_video: bool,
    pub position: f64,
    pub duration: f64,
    /// The frame to show now, when it has changed.
    pub frame: Option<Pixels>,
}

pub struct Player {
    shared: Shared,
    thread: Thread,
    polled: Instant,
    helper: Option<Helper>,
}

impl Player {
    /// Starts playing `path`, which is deleted once the player is done with it.
    pub fn start(path: PathBuf) -> Self {
        let shared = Shared(Arc::new(Mutex::new(State {
            playing: true,
            still: true,
            ..State::default()
        })));
        let theirs = shared.clone();
        // Held here, not by the thread, so that stopping can end a helper that
        // the thread is waiting on.
        let (helper, pipes) = match std::env::current_exe()
            .and_then(|program| isolate::spawn(&program, HELPER_FLAG))
        {
            Ok((helper, pipes)) => (Some(helper), Some(pipes)),
            Err(error) => {
                eprintln!("start the decoder: {error}");
                (None, None)
            }
        };
        let thread = thread::spawn(move || {
            if pipes.and_then(|pipes| run(pipes, &path, &theirs)).is_none() {
                theirs.lock().failed = true;
            }
            if let Err(error) = std::fs::remove_file(&path) {
                // Locking wipes the folder, which may get there first.
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("remove a played copy: {error}");
                }
            }
        })
        .thread()
        .clone();
        Self {
            shared,
            thread,
            polled: Instant::now(),
            helper,
        }
    }

    pub fn toggle(&self) {
        let mut state = self.shared.lock();
        if !state.playing && state.ended() {
            seek(&mut state, 0.0);
        }
        state.playing = !state.playing;
        drop(state);
        self.thread.unpark();
    }

    /// Goes to a point from 0 to 1 of the whole.
    pub fn seek(&self, fraction: f64) {
        let mut state = self.shared.lock();
        if state.duration > 0.0 {
            let to = fraction.clamp(0.0, 1.0) * state.duration;
            seek(&mut state, to);
        }
        drop(state);
        self.thread.unpark();
    }

    pub fn poll(&mut self) -> Snapshot {
        let elapsed = self.polled.elapsed().as_secs_f64();
        self.polled = Instant::now();
        let mut state = self.shared.lock();
        // A silent video keeps its own time, waiting when decoding falls behind.
        if state.playing && !state.audible && (!state.frames.is_empty() || state.drained) {
            state.clock += elapsed;
        }
        let mut frame = None;
        while state
            .frames
            .front()
            .is_some_and(|(at, _)| state.still || *at <= state.clock)
        {
            frame = state.frames.pop_front().map(|(_, pixels)| pixels);
            state.still = false;
        }
        if state.playing && state.ready && state.ended() {
            state.playing = false;
            state.clock = state.duration.max(state.clock);
        }
        let position = if state.duration > 0.0 {
            state.clock.min(state.duration)
        } else {
            state.clock
        };
        Snapshot {
            ready: state.ready,
            failed: state.failed,
            playing: state.playing,
            has_video: state.has_video,
            position,
            duration: state.duration,
            frame,
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.stop = true;
        state.playing = false;
        drop(state);
        self.helper = None;
        self.thread.unpark();
    }
}

/// Stopping kills the helper, so a broken pipe then is expected.
fn report(shared: &Shared, error: &io::Error) {
    if !shared.lock().stop {
        eprintln!("play media: {error}");
    }
}

fn seek(state: &mut State, to: f64) {
    state.seek = Some(to);
    state.clock = to;
    state.samples.clear();
    state.frames.clear();
    state.drained = false;
    state.still = true;
}

fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: Shared,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels);
    let mut buffer = Vec::new();
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            buffer.resize(out.len(), 0.0);
            shared.lock().fill(&mut buffer, channels);
            for (to, sample) in out.iter_mut().zip(&buffer) {
                *to = T::from_sample(*sample);
            }
        },
        |error| eprintln!("sound output: {error}"),
        None,
    )
}

fn open_output(shared: &Shared) -> Option<(cpal::Device, cpal::SupportedStreamConfig, Stream)> {
    let device = cpal::default_host().default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let config = supported.config();
    let shared = shared.clone();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, shared),
        SampleFormat::I16 => build::<i16>(&device, config, shared),
        SampleFormat::I32 => build::<i32>(&device, config, shared),
        SampleFormat::U16 => build::<u16>(&device, config, shared),
        other => {
            eprintln!("sound output: unsupported sample format {other}");
            return None;
        }
    };
    match stream {
        Ok(stream) => Some((device, supported, stream)),
        Err(error) => {
            eprintln!("sound output: {error}");
            None
        }
    }
}

/// Reads ahead until told to stop. `None` when the file cannot be played.
fn run(pipes: Pipes, path: &Path, shared: &Shared) -> Option<()> {
    let output = open_output(shared);
    let (rate, channels) = output.as_ref().map_or((48_000, 2), |(_, supported, _)| {
        let config = supported.config();
        (config.sample_rate, config.channels.min(2))
    });
    let mut decoder = Decoder::open(pipes, path, rate, channels)
        .map_err(|error| report(shared, &error))
        .ok()?;
    let info = decoder.info;
    let stream = output.map(|(.., stream)| stream).filter(|_| info.has_audio);
    if stream.is_none() && !info.has_video {
        return None;
    }
    {
        let mut state = shared.lock();
        state.rate = rate;
        state.channels = usize::from(channels);
        state.duration = info.duration;
        state.has_video = info.has_video;
        state.audible = stream.is_some();
        state.ready = true;
    }
    let mut sounding = None;
    loop {
        let (playing, to, wanted) = {
            let state = shared.lock();
            if state.stop {
                return Some(());
            }
            (state.playing, state.seek, state.wants_more())
        };
        if let Some(stream) = &stream {
            if sounding != Some(playing) {
                let changed = if playing {
                    stream.play()
                } else {
                    stream.pause()
                };
                if let Err(error) = changed {
                    eprintln!("sound output: {error}");
                }
                sounding = Some(playing);
            }
        }
        if let Some(to) = to {
            let found = decoder
                .seek(to)
                .map_err(|error| report(shared, &error))
                .ok()?;
            let mut state = shared.lock();
            // A newer seek may have arrived meanwhile.
            if state.seek == Some(to) {
                state.seek = None;
                state.drained = !found;
            }
        } else if wanted {
            let chunk = decoder
                .next()
                .map_err(|error| report(shared, &error))
                .ok()?;
            let mut state = shared.lock();
            if state.seek.is_some() {
                continue;
            }
            match chunk {
                Some(Chunk::Audio(samples)) if state.audible => state.samples.extend(samples),
                Some(Chunk::Audio(_)) => {}
                Some(Chunk::Video { at, pixels }) => state.frames.push_back((at, pixels)),
                None => state.drained = true,
            }
        } else {
            thread::park_timeout(Duration::from_millis(if playing { 5 } else { 50 }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            rate: 10,
            channels: 1,
            playing: true,
            audible: true,
            ..State::default()
        }
    }

    #[test]
    fn the_clock_follows_the_sound_and_waits_when_it_runs_out() {
        let mut state = state();
        state.samples.extend([0.5; 5]);
        let mut out = [9.0; 20];
        state.fill(&mut out, 2);
        assert_eq!(state.clock, 0.5);
        assert_eq!(out[..2], [0.5, 0.0]);
        assert_eq!(out[10..], [0.0; 10]);
        assert!(!state.ended());
        state.drained = true;
        assert!(state.ended());
    }

    #[test]
    fn a_picture_outlasting_its_sound_keeps_time() {
        let mut state = state();
        state.has_video = true;
        state.drained = true;
        state.fill(&mut [0.0; 10], 1);
        assert_eq!(state.clock, 1.0);
        state.playing = false;
        state.fill(&mut [0.0; 10], 1);
        assert_eq!(state.clock, 1.0);
    }
}
