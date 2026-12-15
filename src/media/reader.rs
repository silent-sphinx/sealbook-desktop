//! Decodes one file with FFmpeg into interleaved samples and RGBA frames.

use std::collections::VecDeque;
use std::ffi::CString;
use std::io;
use std::path::Path;

use ffmpeg::format::sample::{Sample, Type};
use ffmpeg::format::Pixel;
use ffmpeg::software::{resampling, scaling};
use ffmpeg::{codec, decoder, ffi, frame, media, ChannelLayout, Dictionary, Packet, Rational};
use ffmpeg_next as ffmpeg;
use slint::{Rgba8Pixel, SharedPixelBuffer};

use super::wire::{Chunk, MAX_SIDE};

/// The containers voice notes and videos come in. Files here are from other
/// people, and FFmpeg's playlist formats can name other files and addresses.
const FORMATS: &str = "mov,matroska,ogg,mp3,wav,flac,aac,amr,avi,caf";
/// The decoders `scripts/build-ffmpeg.sh` builds. An installed FFmpeg has many
/// more, some old and little tested, which a file could otherwise ask for.
const CODECS: &str = "aac,aac_latm,alac,amrnb,amrwb,flac,mp3,mp3float,opus,vorbis,\
pcm_s16le,pcm_s16be,pcm_s24le,pcm_s32le,pcm_f32le,pcm_u8,pcm_alaw,pcm_mulaw,adpcm_ima_qt,\
h264,hevc,vp8,vp9,mpeg4,h263,mjpeg";
const MAX_PIXELS: i64 = 40_000_000;
/// Damaged packets are skipped, but not for ever.
const MAX_BAD_PACKETS: u32 = 200;

/// A file ready to decode. On Unix it is already open, since the sandbox lets
/// nothing be opened by name.
#[cfg(unix)]
pub type Source = std::fs::File;
#[cfg(not(unix))]
pub type Source = std::path::PathBuf;

#[cfg(unix)]
pub fn source(path: &Path) -> io::Result<Source> {
    std::fs::File::open(path)
}

#[cfg(not(unix))]
pub fn source(path: &Path) -> io::Result<Source> {
    Ok(path.to_path_buf())
}

#[cfg(unix)]
fn input(
    source: &Source,
    mut options: Dictionary,
) -> Result<ffmpeg::format::context::Input, ffmpeg::Error> {
    use std::os::fd::AsRawFd;

    options.set("protocol_whitelist", "fd");
    options.set("fd", &source.as_raw_fd().to_string());
    ffmpeg::format::input_with_dictionary("fd:", options)
}

#[cfg(not(unix))]
fn input(
    source: &Source,
    mut options: Dictionary,
) -> Result<ffmpeg::format::context::Input, ffmpeg::Error> {
    options.set("protocol_whitelist", "file");
    ffmpeg::format::input_with_dictionary(source, options)
}

struct Audio {
    stream: usize,
    decoder: decoder::Audio,
    time_base: Rational,
    resampler: Option<(resampling::Context, Sample, u32, i32)>,
}

struct Video {
    stream: usize,
    decoder: decoder::Video,
    time_base: Rational,
    scaler: Option<(scaling::Context, Pixel, u32, u32)>,
    /// Quarter turns clockwise to stand the picture up.
    turns: u8,
}

pub struct Reader {
    input: ffmpeg::format::context::Input,
    audio: Option<Audio>,
    video: Option<Video>,
    rate: u32,
    channels: u16,
    /// Where the file's own clock begins, in seconds.
    origin: f64,
    pub duration: f64,
    /// Anything earlier is decoded and dropped, after a seek.
    from: f64,
    ready: VecDeque<Chunk>,
    ended: bool,
    bad: u32,
    /// Kept open for as long as `input` reads it.
    _source: Source,
}

fn seconds(timestamp: i64, base: Rational) -> f64 {
    timestamp as f64 * f64::from(base.numerator()) / f64::from(base.denominator().max(1))
}

fn context_for(stream: &ffmpeg::format::stream::Stream) -> Result<codec::Context, ffmpeg::Error> {
    let mut context = codec::Context::from_parameters(stream.parameters())?;
    let codecs = CString::new(CODECS).map_err(|_| ffmpeg::Error::InvalidData)?;
    // SAFETY: the context is ours and not yet opened. It frees its own copy of
    // the list.
    unsafe {
        let codecs = ffi::av_strdup(codecs.as_ptr());
        if codecs.is_null() {
            return Err(ffmpeg::Error::Unknown);
        }
        (*context.as_mut_ptr()).codec_whitelist = codecs;
        (*context.as_mut_ptr()).max_pixels = MAX_PIXELS;
        (*context.as_mut_ptr()).pkt_timebase = stream.time_base().into();
        (*context.as_mut_ptr()).thread_count = 0;
    }
    Ok(context)
}

fn quarter_turns(stream: &ffmpeg::format::stream::Stream) -> u8 {
    // SAFETY: the parameters live as long as the stream, and a display matrix
    // is nine 32-bit integers, which its size is checked for.
    let degrees = unsafe {
        let parameters = stream.parameters().as_ptr();
        let data = ffi::av_packet_side_data_get(
            (*parameters).coded_side_data,
            (*parameters).nb_coded_side_data,
            ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        );
        if data.is_null() || (*data).size < 9 * 4 {
            return 0;
        }
        ffi::av_display_rotation_get((*data).data.cast())
    };
    if !degrees.is_finite() {
        return 0;
    }
    // FFmpeg measures anticlockwise.
    (-degrees / 90.0).round().rem_euclid(4.0) as u8
}

impl Reader {
    /// Sound comes out at `rate` with `channels` (1 or 2) a frame.
    pub fn open(source: Source, rate: u32, channels: u16) -> Result<Self, ffmpeg::Error> {
        ffmpeg::init()?;
        ffmpeg::log::set_level(ffmpeg::log::Level::Quiet);
        let mut options = Dictionary::new();
        options.set("format_whitelist", FORMATS);
        // Opening decodes a little to learn what the streams are.
        options.set("codec_whitelist", CODECS);
        let input = input(&source, options)?;

        let audio = input.streams().best(media::Type::Audio).and_then(|stream| {
            let decoder = context_for(&stream).ok()?.decoder().audio().ok()?;
            Some(Audio {
                stream: stream.index(),
                decoder,
                time_base: stream.time_base(),
                resampler: None,
            })
        });
        let video = input.streams().best(media::Type::Video).and_then(|stream| {
            // A song's cover art is a video stream of one picture.
            if stream
                .disposition()
                .contains(ffmpeg::format::stream::Disposition::ATTACHED_PIC)
            {
                return None;
            }
            let decoder = context_for(&stream).ok()?.decoder().video().ok()?;
            Some(Video {
                stream: stream.index(),
                decoder,
                time_base: stream.time_base(),
                scaler: None,
                turns: quarter_turns(&stream),
            })
        });
        if audio.is_none() && video.is_none() {
            return Err(ffmpeg::Error::StreamNotFound);
        }
        // SAFETY: reads one field of the open input.
        let start = unsafe { (*input.as_ptr()).start_time };
        let base = f64::from(ffi::AV_TIME_BASE);
        let origin = if start == ffi::AV_NOPTS_VALUE {
            0.0
        } else {
            start as f64 / base
        };
        let duration = (input.duration() as f64 / base).max(0.0);
        Ok(Self {
            input,
            audio,
            video,
            rate,
            channels: channels.clamp(1, 2),
            origin,
            duration,
            from: 0.0,
            ready: VecDeque::new(),
            ended: false,
            bad: 0,
            _source: source,
        })
    }

    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    pub fn has_video(&self) -> bool {
        self.video.is_some()
    }

    pub fn seek(&mut self, to: f64) -> Result<(), ffmpeg::Error> {
        let to = to.max(0.0);
        let target = ((to + self.origin) * f64::from(ffi::AV_TIME_BASE)) as i64;
        self.input.seek(target, ..target)?;
        if let Some(audio) = &mut self.audio {
            audio.decoder.flush();
            audio.resampler = None;
        }
        if let Some(video) = &mut self.video {
            video.decoder.flush();
        }
        self.ready.clear();
        self.ended = false;
        self.from = to;
        Ok(())
    }

    /// The next stretch of sound or picture, or `None` at the end.
    pub fn next(&mut self) -> Option<Chunk> {
        loop {
            if let Some(chunk) = self.ready.pop_front() {
                return Some(chunk);
            }
            if self.ended {
                return None;
            }
            let mut packet = Packet::empty();
            match packet.read(&mut self.input) {
                Ok(()) => self.take(&packet),
                Err(ffmpeg::Error::Eof) => self.finish(),
                Err(_) => {
                    self.bad += 1;
                    if self.bad > MAX_BAD_PACKETS {
                        self.finish();
                    }
                }
            }
        }
    }

    fn take(&mut self, packet: &Packet) {
        let stream = packet.stream();
        if self.audio.as_ref().is_some_and(|a| a.stream == stream) {
            let sent = self.audio.as_mut().map(|a| a.decoder.send_packet(packet));
            self.bad += u32::from(matches!(sent, Some(Err(_))));
            self.drain_audio();
        } else if self.video.as_ref().is_some_and(|v| v.stream == stream) {
            let sent = self.video.as_mut().map(|v| v.decoder.send_packet(packet));
            self.bad += u32::from(matches!(sent, Some(Err(_))));
            self.drain_video();
        }
    }

    fn finish(&mut self) {
        self.ended = true;
        if let Some(audio) = &mut self.audio {
            let _ = audio.decoder.send_eof();
        }
        if let Some(video) = &mut self.video {
            let _ = video.decoder.send_eof();
        }
        self.drain_audio();
        self.drain_video();
    }

    fn drain_audio(&mut self) {
        let Some(audio) = &mut self.audio else { return };
        let mut decoded = frame::Audio::empty();
        while audio.decoder.receive_frame(&mut decoded).is_ok() {
            let at = decoded
                .timestamp()
                .map(|t| seconds(t, audio.time_base) - self.origin);
            let length = decoded.samples() as f64 / f64::from(decoded.rate().max(1));
            if at.is_some_and(|at| at + length <= self.from) {
                continue;
            }
            let channels = i32::from(decoded.channels());
            // Some WAV files say how many channels but not which they are.
            if decoded.channel_layout().is_empty() {
                decoded.set_channel_layout(ChannelLayout::default(channels));
            }
            let key = (decoded.format(), decoded.rate(), channels);
            let stale = audio
                .resampler
                .as_ref()
                .is_none_or(|(_, format, rate, count)| (*format, *rate, *count) != key);
            if stale {
                let made = resampling::Context::get(
                    decoded.format(),
                    decoded.channel_layout(),
                    decoded.rate(),
                    Sample::F32(Type::Packed),
                    ChannelLayout::default(i32::from(self.channels)),
                    self.rate,
                );
                let Ok(made) = made else { continue };
                audio.resampler = Some((made, key.0, key.1, key.2));
            }
            let Some((resampler, ..)) = &mut audio.resampler else {
                continue;
            };
            let mut out = frame::Audio::empty();
            // Room for the rate change and what the filter held back.
            let room = (length * f64::from(self.rate)) as usize + 256;
            out.set_channel_layout(ChannelLayout::default(i32::from(self.channels)));
            // SAFETY: the frame is empty, and is given the format it is converted to.
            unsafe {
                out.alloc(
                    Sample::F32(Type::Packed),
                    room,
                    ChannelLayout::default(i32::from(self.channels)),
                );
            }
            if resampler.run(&decoded, &mut out).is_err() {
                continue;
            }
            let bytes = out.samples() * usize::from(self.channels) * 4;
            let samples = out.data(0)[..bytes]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_ne_bytes(*bytes))
                .collect();
            self.ready.push_back(Chunk::Audio(samples));
        }
    }

    fn drain_video(&mut self) {
        let Some(video) = &mut self.video else { return };
        let mut decoded = frame::Video::empty();
        while video.decoder.receive_frame(&mut decoded).is_ok() {
            let at = decoded
                .timestamp()
                .map_or(self.from, |t| seconds(t, video.time_base) - self.origin);
            if at + 0.001 < self.from {
                continue;
            }
            if let Some(pixels) = picture(video, &decoded) {
                self.ready.push_back(Chunk::Video { at, pixels });
            }
        }
    }
}

fn picture(video: &mut Video, decoded: &frame::Video) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return None;
    }
    let shrink = (f64::from(MAX_SIDE) / f64::from(width.max(height))).min(1.0);
    let to_width = ((f64::from(width) * shrink) as u32).max(1);
    let to_height = ((f64::from(height) * shrink) as u32).max(1);
    let key = (decoded.format(), width, height);
    let stale = video
        .scaler
        .as_ref()
        .is_none_or(|(_, format, w, h)| (*format, *w, *h) != key);
    if stale {
        let made = scaling::Context::get(
            key.0,
            width,
            height,
            Pixel::RGBA,
            to_width,
            to_height,
            scaling::Flags::BILINEAR,
        )
        .ok()?;
        video.scaler = Some((made, key.0, key.1, key.2));
    }
    let mut rgba = frame::Video::empty();
    video.scaler.as_mut()?.0.run(decoded, &mut rgba).ok()?;
    Some(turned(
        rgba.data(0),
        rgba.stride(0),
        to_width,
        to_height,
        video.turns,
    ))
}

/// Copies rows out of a padded plane, turned `turns` quarters clockwise.
fn turned(
    plane: &[u8],
    stride: usize,
    width: u32,
    height: u32,
    turns: u8,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = (width as usize, height as usize);
    let (out_w, out_h) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(out_w as u32, out_h as u32);
    let bytes = out.make_mut_bytes();
    if turns == 0 {
        for (row, to) in bytes.chunks_exact_mut(w * 4).enumerate() {
            to.copy_from_slice(&plane[row * stride..row * stride + w * 4]);
        }
        return out;
    }
    for y in 0..h {
        for x in 0..w {
            let (to_x, to_y) = match turns {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (y, w - 1 - x),
            };
            let from = y * stride + x * 4;
            let to = (to_y * out_w + to_x) * 4;
            bytes[to..to + 4].copy_from_slice(&plane[from..from + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn open(path: &Path, rate: u32, channels: u16) -> Result<Reader, ffmpeg::Error> {
        Reader::open(source(path).expect("the file is there"), rate, channels)
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/media")
            .join(name)
    }

    #[derive(Default)]
    struct Read {
        samples: usize,
        /// Each frame's time and size.
        frames: Vec<(f64, u32, u32)>,
        /// The first frame's top left colour.
        corner: Option<[u8; 3]>,
    }

    fn drain(reader: &mut Reader) -> Read {
        let mut read = Read::default();
        while let Some(chunk) = reader.next() {
            match chunk {
                Chunk::Audio(more) => read.samples += more.len(),
                Chunk::Video { at, pixels } => {
                    let first = pixels.as_bytes();
                    read.corner.get_or_insert([first[0], first[1], first[2]]);
                    read.frames.push((at, pixels.width(), pixels.height()));
                }
            }
        }
        read
    }

    #[test]
    fn a_voice_note_decodes_to_the_asked_rate() {
        let mut reader = open(&fixture("voice.opus"), 44_100, 2).expect("opens");
        assert!(reader.has_audio() && !reader.has_video());
        assert!((reader.duration - 2.0).abs() < 0.1, "{}", reader.duration);
        let samples = drain(&mut reader).samples;
        let seconds = samples as f64 / 2.0 / 44_100.0;
        assert!((seconds - 2.0).abs() < 0.1, "{seconds}");
    }

    #[test]
    fn seeking_drops_what_came_before() {
        let mut reader = open(&fixture("voice.opus"), 48_000, 1).expect("opens");
        drain(&mut reader);
        reader.seek(1.5).expect("seeks back from the end");
        let samples = drain(&mut reader).samples;
        let seconds = samples as f64 / 48_000.0;
        assert!((seconds - 0.5).abs() < 0.1, "{seconds}");
    }

    #[test]
    fn a_phone_video_stands_upright() {
        // 64x32, red on the left half and blue on the right, marked to be
        // shown a quarter turn anticlockwise, which puts blue on top.
        let mut reader = open(&fixture("turned.mp4"), 48_000, 2).expect("opens");
        let Read {
            samples,
            frames,
            corner,
        } = drain(&mut reader);
        assert!(samples > 0);
        assert_eq!(frames.len(), 10);
        assert!(frames.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!((frames[0].1, frames[0].2), (32, 64));
        let [red, _, blue] = corner.expect("a frame");
        assert!(blue > 150 && red < 100, "{red} {blue}");
    }

    #[test]
    fn the_lists_match_what_the_packaged_build_holds() {
        let script = include_str!("../../scripts/build-ffmpeg.sh").replace("\\\n", "");
        for (name, list) in [("DEMUXERS", FORMATS), ("DECODERS", CODECS)] {
            assert!(
                script.contains(&format!("\n{name}=\"{list}\"\n")),
                "{name} differs from build-ffmpeg.sh"
            );
        }
    }

    /// A WAV file of silence in the given format.
    fn wav(tag: u16, bytes_a_sample: u16) -> Vec<u8> {
        let data = vec![0; 4_800 * usize::from(bytes_a_sample)];
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(tag.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(48_000u32.to_le_bytes());
        file.extend((48_000 * u32::from(bytes_a_sample)).to_le_bytes());
        file.extend(bytes_a_sample.to_le_bytes());
        file.extend((bytes_a_sample * 8).to_le_bytes());
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        file
    }

    #[test]
    fn a_decoder_off_the_list_is_refused() {
        let dir = std::env::temp_dir().join(format!("sealbook-codecs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let path = dir.join("voice.wav");
        // 32-bit floats are on the list, and 64-bit ones are not.
        std::fs::write(&path, wav(3, 4)).expect("written");
        let listed = open(&path, 48_000, 1).is_ok();
        std::fs::write(&path, wav(3, 8)).expect("written");
        let unlisted = open(&path, 48_000, 1).is_ok();
        std::fs::remove_dir_all(&dir).expect("removed");
        assert_eq!((listed, unlisted), (true, false));
    }

    #[test]
    fn a_playlist_is_refused() {
        let dir = std::env::temp_dir().join(format!("sealbook-media-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let path = dir.join("voice.opus");
        std::fs::write(
            &path,
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nfile:///etc/hosts\n#EXT-X-ENDLIST\n",
        )
        .expect("written");
        let opened = open(&path, 48_000, 2);
        std::fs::remove_dir_all(&dir).expect("removed");
        assert!(opened.is_err());
    }
}
