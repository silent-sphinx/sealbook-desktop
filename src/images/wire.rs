//! The messages between the app and a picture helper. A picture that takes over
//! the decoder can make the helper send anything, so the app reads replies as
//! untrusted input.

use std::io::{self, Read, Write};

/// The first argument that starts the app as a helper for ordinary pictures.
pub const HELPER_FLAG: &str = "--decode-pictures";
/// And as one for camera RAW, which needs a looser sandbox.
pub const RAW_HELPER_FLAG: &str = "--decode-raw";

#[derive(Clone, Copy)]
pub struct Limit {
    pub max_side: u32,
    pub max_pixels: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    TooLarge,
    Unreadable,
}

/// A decoded picture as RGBA, four bytes a pixel.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn array<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn write_request(to: &mut impl Write, bytes: &[u8], limit: Limit) -> io::Result<()> {
    to.write_all(&limit.max_side.to_ne_bytes())?;
    to.write_all(&limit.max_pixels.to_ne_bytes())?;
    to.write_all(&(bytes.len() as u64).to_ne_bytes())?;
    to.write_all(bytes)?;
    to.flush()
}

/// `None` once the app has closed the pipe.
pub fn read_request(from: &mut impl Read) -> io::Result<Option<(Vec<u8>, Limit)>> {
    let max_side = match array(from) {
        Ok(bytes) => u32::from_ne_bytes(bytes),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    };
    let max_pixels = u64::from_ne_bytes(array(from)?);
    let length = u64::from_ne_bytes(array(from)?) as usize;
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes)?;
    let limit = Limit {
        max_side,
        max_pixels,
    };
    Ok(Some((bytes, limit)))
}

pub fn write_reply(to: &mut impl Write, reply: &Result<Pixels, Refusal>) -> io::Result<()> {
    match reply {
        Ok(picture) => {
            to.write_all(&[0])?;
            to.write_all(&picture.width.to_ne_bytes())?;
            to.write_all(&picture.height.to_ne_bytes())?;
            to.write_all(&picture.rgba)?;
        }
        Err(Refusal::TooLarge) => to.write_all(&[1])?,
        Err(Refusal::Unreadable) => to.write_all(&[2])?,
    }
    to.flush()
}

/// A picture larger than `limit`, which was asked for, is an error.
pub fn read_reply(from: &mut impl Read, limit: Limit) -> io::Result<Result<Pixels, Refusal>> {
    let invalid = |what| io::Error::new(io::ErrorKind::InvalidData, what);
    match array::<1>(from)?[0] {
        0 => {}
        1 => return Ok(Err(Refusal::TooLarge)),
        2 => return Ok(Err(Refusal::Unreadable)),
        _ => return Err(invalid("an unknown reply")),
    }
    let width = u32::from_ne_bytes(array(from)?);
    let height = u32::from_ne_bytes(array(from)?);
    let sides = 1..=limit.max_side;
    let pixels = u64::from(width) * u64::from(height);
    if !sides.contains(&width) || !sides.contains(&height) || pixels > limit.max_pixels {
        return Err(invalid("a picture of the wrong size"));
    }
    let mut rgba = vec![0; pixels as usize * 4];
    from.read_exact(&mut rgba)?;
    Ok(Ok(Pixels {
        width,
        height,
        rgba,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_larger_than_was_asked_for_is_refused() {
        let limit = Limit {
            max_side: 100,
            max_pixels: 400,
        };
        for (width, height) in [(0u32, 1u32), (101, 1), (21, 20), (u32::MAX, u32::MAX)] {
            let mut reply = vec![0];
            reply.extend(width.to_ne_bytes());
            reply.extend(height.to_ne_bytes());
            let read = read_reply(&mut &reply[..], limit);
            assert!(
                matches!(read, Err(error) if error.kind() == io::ErrorKind::InvalidData),
                "{width}x{height}"
            );
        }
    }
}
