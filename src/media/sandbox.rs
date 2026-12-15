//! Shuts the decode helper off from all but what it already holds open.

use std::io;

/// No files, network, other processes or system services. FFmpeg asks the
/// system how many processors there are.
#[cfg(target_os = "macos")]
pub fn enter() -> io::Result<()> {
    use std::ffi::{c_char, c_int, CStr};

    const PROFILE: &CStr = c"(version 1)(deny default)(allow sysctl-read)";

    // Marked deprecated by Apple, which offers no other way to do this without
    // a separate signed helper. Browsers rely on it.
    extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
        fn sandbox_free_error(error: *mut c_char);
    }

    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is a C string, and no flags means it holds the rules
    // themselves. On failure `error` is a C string to be freed by the caller.
    unsafe {
        if sandbox_init(PROFILE.as_ptr(), 0, &mut error) == 0 {
            return Ok(());
        }
        let mut message = String::from("the sandbox could not be entered");
        if !error.is_null() {
            message = format!("{message}: {}", CStr::from_ptr(error).to_string_lossy());
            sandbox_free_error(error);
        }
        Err(io::Error::other(message))
    }
}

/// Linux and Windows builds are not released yet; there the helper is only a
/// separate process.
#[cfg(not(target_os = "macos"))]
pub fn enter() -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::fs::File;
    use std::io::Read;
    use std::net::TcpListener;
    use std::process::Command;

    use super::*;

    const INSIDE: &str = "SEALBOOK_SANDBOX_TEST";

    /// A sandbox cannot be left, so this test runs itself again to enter one.
    #[test]
    fn nothing_new_can_be_reached_from_inside() {
        if std::env::var_os(INSIDE).is_some() {
            let mut held = File::open("/etc/hosts").expect("opens before");
            enter().expect("enters");
            assert!(held.read(&mut [0; 1]).is_ok(), "an open file still reads");
            assert!(File::open("/etc/hosts").is_err(), "opens a file");
            let new = std::env::temp_dir().join(format!("sealbook-sandbox-{}", std::process::id()));
            assert!(File::create(new).is_err(), "writes a file");
            assert!(TcpListener::bind("127.0.0.1:0").is_err(), "listens");
            assert!(
                Command::new("/usr/bin/true").status().is_err(),
                "runs a program"
            );
            return;
        }
        let (_, module) = module_path!().split_once("::").expect("inside the crate");
        let output = Command::new(std::env::current_exe().expect("the test binary"))
            .args(["--exact", "--test-threads=1"])
            .arg(format!("{module}::nothing_new_can_be_reached_from_inside"))
            .env(INSIDE, "1")
            .output()
            .expect("runs");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
