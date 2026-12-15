//! The decode helper: opens one file, shuts itself in the sandbox, then decodes
//! as the app asks until the app closes the pipe.

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use super::reader::{self, Reader};
use super::sandbox;
use super::wire::{self, Command, Info, Reply};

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
    #[cfg(unix)]
    close_inherited();
    let mut from = io::stdin().lock();
    let mut to = BufWriter::new(replies()?);
    let open = wire::read_open(&mut from)?;
    let source = reader::source(Path::new(&open.path))?;
    // Before anything looks at what is in the file.
    sandbox::enter()?;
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

/// Standard output as a plain file: Rust's own handle breaks it at newlines.
fn replies() -> io::Result<File> {
    #[cfg(unix)]
    let handle = std::os::fd::AsFd::as_fd(&io::stdout()).try_clone_to_owned()?;
    #[cfg(windows)]
    let handle = std::os::windows::io::AsHandle::as_handle(&io::stdout()).try_clone_to_owned()?;
    Ok(handle.into())
}

/// The app may hold files open that are not marked to close in a new process.
#[cfg(unix)]
fn close_inherited() {
    // SAFETY: this process has opened nothing yet, so no Rust value owns a
    // descriptor above standard error.
    unsafe {
        for descriptor in 3..libc::getdtablesize() {
            libc::close(descriptor);
        }
    }
}
