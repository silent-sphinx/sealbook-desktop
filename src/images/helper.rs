//! A picture helper: shuts itself in the sandbox, then decodes what the app
//! sends until the app closes the pipe.

use std::io;

use super::decoder;
use super::wire;
use crate::isolate::{self, sandbox};

/// The exit code of the helper process.
pub fn run(raw: bool) -> i32 {
    match serve(raw) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("decode picture: {error}");
            1
        }
    }
}

fn serve(raw: bool) -> io::Result<()> {
    let (mut from, mut to) = isolate::helper_pipes()?;
    // Before any picture arrives: the helper never needs to open one.
    sandbox::enter(if raw {
        sandbox::Profile::RawPictures
    } else {
        sandbox::Profile::Nothing
    })?;
    while let Some((bytes, limit)) = wire::read_request(&mut from)? {
        let decoded = if raw {
            decoder::raw(&bytes, limit)
        } else {
            decoder::raster(&bytes, limit)
        };
        wire::write_reply(&mut to, &decoded)?;
    }
    Ok(())
}
