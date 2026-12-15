//! The app's side of the decode helper. FFmpeg reads files that other people
//! made, so it runs in a process of its own, which holds no keys.

use std::io::{self, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use super::wire::{self, Chunk, Info, Open, Reply, HELPER_FLAG};

/// The running helper, killed when dropped.
pub struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        // Both fail only when it has already gone.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Pipes {
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}

/// Starts `program`, which is this app, as a decode helper.
pub fn spawn(program: &Path) -> io::Result<(Helper, Pipes)> {
    let mut command = Command::new(program);
    command
        .arg(HELPER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    #[cfg(unix)]
    command.env_clear();
    // Whatever takes over the decoder could write to a terminal through it.
    if !cfg!(debug_assertions) {
        command.stderr(Stdio::null());
    }
    let mut child = command.spawn()?;
    let to = child.stdin.take();
    let from = child.stdout.take();
    let helper = Helper(child);
    let (Some(to), Some(from)) = (to, from) else {
        return Err(io::Error::other("the decode helper has no pipes"));
    };
    let from = BufReader::new(from);
    Ok((helper, Pipes { to, from }))
}

fn unexpected() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "a reply that was not asked for")
}

/// One file, open in the helper.
pub struct Decoder {
    pipes: Pipes,
    pub info: Info,
}

impl Decoder {
    /// Sound comes out at `rate` with `channels` (1 or 2) a frame.
    pub fn open(mut pipes: Pipes, path: &Path, rate: u32, channels: u16) -> io::Result<Self> {
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::other("the path is not text"))?;
        let open = Open {
            path: path.into(),
            rate,
            channels,
        };
        wire::write_open(&mut pipes.to, &open)?;
        match wire::read_reply(&mut pipes.from)? {
            Reply::Opened(info) => Ok(Self { pipes, info }),
            _ => Err(unexpected()),
        }
    }

    fn ask(&mut self, command: &wire::Command) -> io::Result<Reply> {
        wire::write_command(&mut self.pipes.to, command)?;
        wire::read_reply(&mut self.pipes.from)
    }

    /// The next stretch of sound or picture, or `None` at the end.
    pub fn next(&mut self) -> io::Result<Option<Chunk>> {
        let info = self.info;
        match self.ask(&wire::Command::Next)? {
            // The player only bounds what it holds of the streams it was told of.
            Reply::Chunk(chunk @ Chunk::Audio(_)) if info.has_audio => Ok(Some(chunk)),
            Reply::Chunk(chunk @ Chunk::Video { .. }) if info.has_video => Ok(Some(chunk)),
            Reply::End => Ok(None),
            _ => Err(unexpected()),
        }
    }

    /// Whether there is anything to decode from `to`.
    pub fn seek(&mut self, to: f64) -> io::Result<bool> {
        match self.ask(&wire::Command::Seek(to))? {
            Reply::Sought(found) => Ok(found),
            _ => Err(unexpected()),
        }
    }
}
