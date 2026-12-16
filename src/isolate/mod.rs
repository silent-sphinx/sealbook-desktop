//! Running this app again as a helper process, so that other people's files are
//! decoded away from the vault's keys.

pub mod sandbox;

use std::fs::File;
use std::io::{self, BufReader, BufWriter, StdinLock};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// A running helper, killed when dropped.
pub struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        // Both fail only when it has already gone.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The app's ends of a helper's standard input and output.
pub struct Pipes {
    pub to: ChildStdin,
    pub from: BufReader<ChildStdout>,
}

/// Starts `program`, which is this app, as the helper that `flag` names.
pub fn spawn(program: &Path, flag: &str) -> io::Result<(Helper, Pipes)> {
    let mut command = Command::new(program);
    command
        .arg(flag)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    #[cfg(unix)]
    command.env_clear();
    // Whatever takes over a decoder could write to a terminal through it.
    if !cfg!(debug_assertions) {
        command.stderr(Stdio::null());
    }
    let mut child = command.spawn()?;
    let to = child.stdin.take();
    let from = child.stdout.take();
    let helper = Helper(child);
    let (Some(to), Some(from)) = (to, from) else {
        return Err(io::Error::other("the helper has no pipes"));
    };
    let from = BufReader::new(from);
    Ok((helper, Pipes { to, from }))
}

/// The helper's side of the pipes. Call before anything else is opened.
pub fn helper_pipes() -> io::Result<(StdinLock<'static>, BufWriter<File>)> {
    #[cfg(unix)]
    close_inherited();
    Ok((io::stdin().lock(), BufWriter::new(replies()?)))
}

/// Standard output as a plain file: Rust's own handle breaks it at newlines.
/// Anything else that prints goes to standard error, clear of the replies.
fn replies() -> io::Result<File> {
    #[cfg(unix)]
    {
        let handle = std::os::fd::AsFd::as_fd(&io::stdout()).try_clone_to_owned()?;
        // SAFETY: both are standard descriptors, open for as long as the process.
        if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(handle.into())
    }
    #[cfg(windows)]
    {
        let handle =
            std::os::windows::io::AsHandle::as_handle(&io::stdout()).try_clone_to_owned()?;
        Ok(handle.into())
    }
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
