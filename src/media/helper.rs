//! The decode helper: opens one file, shuts itself in the sandbox, then decodes
//! as the app asks until the app closes the pipe.

use std::io::{self, Read, Write};
use std::path::Path;

use super::reader::{self, Reader};
use super::wire::{self, Command, Info, Reply};
use crate::isolate::{self, sandbox};

/// The exit code of the helper process.
pub fn run() -> i32 {
    match serve() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("decode media: {error}");
            1
        }
    }
}

fn serve() -> io::Result<()> {
    let (mut from, mut to) = isolate::helper_pipes()?;
    let open = wire::read_open(&mut from)?;
    let source = reader::source(Path::new(&open.path))?;
    // Before anything looks at what is in the file.
    sandbox::enter(sandbox::Profile::Nothing)?;
    let reader = Reader::open(source, open.rate, open.channels).map_err(io::Error::other)?;
    answer(reader, &mut from, &mut to)
}

fn answer(mut reader: Reader, from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let info = Info {
        has_audio: reader.has_audio(),
        has_video: reader.has_video(),
        duration: reader.duration,
    };
    wire::write_reply(to, &Reply::Opened(info))?;
    loop {
        let reply = match wire::read_command(from) {
            Ok(Command::Next) => reader.next().map_or(Reply::End, Reply::Chunk),
            Ok(Command::Seek(at)) => Reply::Sought(reader.seek(at).is_ok()),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        };
        wire::write_reply(to, &reply)?;
    }
}
