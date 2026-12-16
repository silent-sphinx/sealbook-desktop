//! The messages between the app and its decode helper. A file that takes over
//! the decoder can make the helper send anything, so the app reads replies as
//! untrusted input.

use std::io::{self, Read, Write};

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// The first argument that starts the app as a decode helper.
pub const HELPER_FLAG: &str = "--decode-media";
/// The longer side of a frame as shown.
pub const MAX_SIDE: u32 = 1280;
/// Far more than one decoded packet makes, at any rate a sound device uses.
const MAX_SAMPLES: usize = 1 << 23;
const MAX_PATH_BYTES: usize = 16 * 1024;

pub struct Open {
    pub path: String,
    /// What the sound device takes.
    pub rate: u32,
    pub channels: u16,
}

pub enum Command {
    Next,
    Seek(f64),
}

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub has_audio: bool,
    pub has_video: bool,
    pub duration: f64,
}

pub enum Chunk {
    /// Interleaved, at the rate and channel count asked for.
    Audio(Vec<f32>),
    Video {
        at: f64,
        pixels: SharedPixelBuffer<Rgba8Pixel>,
    },
}

pub enum Reply {
    Opened(Info),
    Chunk(Chunk),
    End,
    Sought(bool),
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn array<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn byte(from: &mut impl Read) -> io::Result<u8> {
    Ok(array::<1>(from)?[0])
}

fn u16_from(from: &mut impl Read) -> io::Result<u16> {
    array(from).map(u16::from_ne_bytes)
}

fn u32_from(from: &mut impl Read) -> io::Result<u32> {
    array(from).map(u32::from_ne_bytes)
}

fn finite(from: &mut impl Read) -> io::Result<f64> {
    let value = f64::from_ne_bytes(array(from)?);
    if value.is_finite() {
        Ok(value)
    } else {
        Err(invalid("a time that is not a number"))
    }
}

pub fn write_open(to: &mut impl Write, open: &Open) -> io::Result<()> {
    to.write_all(&(open.path.len() as u32).to_ne_bytes())?;
    to.write_all(open.path.as_bytes())?;
    to.write_all(&open.rate.to_ne_bytes())?;
    to.write_all(&open.channels.to_ne_bytes())?;
    to.flush()
}

pub fn read_open(from: &mut impl Read) -> io::Result<Open> {
    let length = u32_from(from)? as usize;
    if length > MAX_PATH_BYTES {
        return Err(invalid("a path that is too long"));
    }
    let mut path = vec![0; length];
    from.read_exact(&mut path)?;
    Ok(Open {
        path: String::from_utf8(path).map_err(|_| invalid("a path that is not text"))?,
        rate: u32_from(from)?,
        channels: u16_from(from)?,
    })
}

pub fn write_command(to: &mut impl Write, command: &Command) -> io::Result<()> {
    match command {
        Command::Next => to.write_all(b"N")?,
        Command::Seek(at) => {
            to.write_all(b"S")?;
            to.write_all(&at.to_ne_bytes())?;
        }
    }
    to.flush()
}

pub fn read_command(from: &mut impl Read) -> io::Result<Command> {
    match byte(from)? {
        b'N' => Ok(Command::Next),
        b'S' => finite(from).map(Command::Seek),
        _ => Err(invalid("an unknown command")),
    }
}

pub fn write_reply(to: &mut impl Write, reply: &Reply) -> io::Result<()> {
    match reply {
        Reply::Opened(info) => {
            to.write_all(&[b'O', info.has_audio.into(), info.has_video.into()])?;
            to.write_all(&info.duration.to_ne_bytes())?;
        }
        Reply::Chunk(Chunk::Audio(samples)) => {
            to.write_all(b"A")?;
            to.write_all(&(samples.len() as u32).to_ne_bytes())?;
            for sample in samples {
                to.write_all(&sample.to_ne_bytes())?;
            }
        }
        Reply::Chunk(Chunk::Video { at, pixels }) => {
            to.write_all(b"V")?;
            to.write_all(&at.to_ne_bytes())?;
            to.write_all(&pixels.width().to_ne_bytes())?;
            to.write_all(&pixels.height().to_ne_bytes())?;
            to.write_all(pixels.as_bytes())?;
        }
        Reply::End => to.write_all(b"E")?,
        Reply::Sought(found) => to.write_all(&[b'S', (*found).into()])?,
    }
    to.flush()
}

pub fn read_reply(from: &mut impl Read) -> io::Result<Reply> {
    Ok(match byte(from)? {
        b'O' => Reply::Opened(Info {
            has_audio: byte(from)? != 0,
            has_video: byte(from)? != 0,
            duration: finite(from)?.max(0.0),
        }),
        b'A' => {
            let count = u32_from(from)? as usize;
            if count > MAX_SAMPLES {
                return Err(invalid("too much sound at once"));
            }
            let mut bytes = vec![0; count * 4];
            from.read_exact(&mut bytes)?;
            let samples = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_ne_bytes(*bytes))
                .collect();
            Reply::Chunk(Chunk::Audio(samples))
        }
        b'V' => {
            let at = finite(from)?;
            let (width, height) = (u32_from(from)?, u32_from(from)?);
            let sides = 1..=MAX_SIDE;
            if !sides.contains(&width) || !sides.contains(&height) {
                return Err(invalid("a frame of the wrong size"));
            }
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
            from.read_exact(pixels.make_mut_bytes())?;
            Reply::Chunk(Chunk::Video { at, pixels })
        }
        b'E' => Reply::End,
        b'S' => Reply::Sought(byte(from)? != 0),
        _ => return Err(invalid("an unknown reply")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(bytes: &[u8]) -> bool {
        matches!(read_reply(&mut &bytes[..]), Err(error) if error.kind() == io::ErrorKind::InvalidData)
    }

    #[test]
    fn a_reply_larger_than_the_app_takes_is_refused() {
        let mut sound = b"A".to_vec();
        sound.extend(u32::MAX.to_ne_bytes());
        assert!(refused(&sound));
        for (width, height) in [(0, 1), (MAX_SIDE + 1, 1), (1, u32::MAX)] {
            let mut frame = b"V".to_vec();
            frame.extend(0.0f64.to_ne_bytes());
            frame.extend(width.to_ne_bytes());
            frame.extend(height.to_ne_bytes());
            assert!(refused(&frame), "{width}x{height}");
        }
    }

    #[test]
    fn a_time_that_is_not_a_number_is_refused() {
        let mut opened = vec![b'O', 1, 0];
        opened.extend(f64::NAN.to_ne_bytes());
        assert!(refused(&opened));
    }
}
