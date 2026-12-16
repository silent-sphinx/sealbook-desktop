//! Shuts a helper off from all but what it already holds open.

use std::io;

/// What a helper may still do once it is shut in.
#[derive(Clone, Copy, Debug)]
pub enum Profile {
    /// Read system facts: FFmpeg asks how many processors there are.
    Nothing,
    /// What Apple's RAW decoder needs on top: the system's own frameworks and
    /// camera profiles, and the GPU with its shader compiler.
    RawPictures,
}

/// No network, writes, other programs or user files in either profile.
///
/// `sandbox_init` is marked deprecated by Apple. Its supported replacement, the
/// App Sandbox, would let a helper read the clipboard and run programs, so this
/// is kept. Should it ever stop working, helpers fail and decode nothing.
#[cfg(target_os = "macos")]
pub fn enter(profile: Profile) -> io::Result<()> {
    use std::ffi::{c_char, c_int, CStr};

    const NOTHING: &CStr = c"(version 1)(deny default)(allow sysctl-read)";

    // The GPU's driver classes differ between Intel Macs, so all are allowed
    // there. Looking at a file's details is not narrowed: ImageIO crashes, and
    // without a way out, what it sees goes nowhere.
    #[cfg(target_arch = "aarch64")]
    const GPU: &str = r#"(allow iokit-open (iokit-user-client-class "IOSurfaceRootUserClient" "AGXDeviceUserClient"))"#;
    #[cfg(not(target_arch = "aarch64"))]
    const GPU: &str = "(allow iokit-open)";
    const RAW: &str = r#"(version 1)
(deny default)
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read* (subpath "/System/Library"))
(allow mach-lookup
    (global-name "com.apple.MTLCompilerService")
    (xpc-service-name "com.apple.MTLCompilerService"))
"#;

    // Marked deprecated, see above.
    extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
        fn sandbox_free_error(error: *mut c_char);
    }

    let raw;
    let rules = match profile {
        Profile::Nothing => NOTHING,
        Profile::RawPictures => {
            raw = std::ffi::CString::new(format!("{RAW}{GPU}")).map_err(io::Error::other)?;
            &raw
        }
    };
    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is a C string, and no flags means it holds the rules
    // themselves. On failure `error` is a C string to be freed by the caller.
    unsafe {
        if sandbox_init(rules.as_ptr(), 0, &mut error) == 0 {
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

/// Linux and Windows builds are not released yet; there a helper is only a
/// separate process.
#[cfg(not(target_os = "macos"))]
pub fn enter(_profile: Profile) -> io::Result<()> {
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
    fn nothing_of_the_users_can_be_reached_from_inside() {
        if let Some(name) = std::env::var_os(INSIDE) {
            let profile = if name == "raw" {
                Profile::RawPictures
            } else {
                Profile::Nothing
            };
            let mine = std::env::temp_dir().join(format!("sealbook-sandbox-{name:?}"));
            std::fs::write(&mine, b"secret").expect("written before");
            let mut held = File::open(&mine).expect("opens before");
            enter(profile).expect("enters");
            assert!(held.read(&mut [0; 1]).is_ok(), "an open file still reads");
            assert!(File::open(&mine).is_err(), "opens a file");
            assert!(File::open("/etc/hosts").is_err(), "reads a system setting");
            assert!(File::create(&mine).is_err(), "writes a file");
            assert!(TcpListener::bind("127.0.0.1:0").is_err(), "listens");
            assert!(
                Command::new("/usr/bin/true").status().is_err(),
                "runs a program"
            );
            return;
        }
        let (_, module) = module_path!().split_once("::").expect("inside the crate");
        for name in ["nothing", "raw"] {
            let output = Command::new(std::env::current_exe().expect("the test binary"))
                .args(["--exact", "--test-threads=1"])
                .arg(format!(
                    "{module}::nothing_of_the_users_can_be_reached_from_inside"
                ))
                .env(INSIDE, name)
                .output()
                .expect("runs");
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && said.contains("1 passed"),
                "{name}: {said}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            // It could not remove its own file from inside.
            let _ = std::fs::remove_file(
                std::env::temp_dir().join(format!("sealbook-sandbox-{name:?}")),
            );
        }
    }
}
