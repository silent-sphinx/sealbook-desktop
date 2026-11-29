use std::path::PathBuf;
use std::process::Command;
use std::{env, fs};

fn main() {
    // `fluent` follows `Palette.color-scheme`, which the app sets from `Theme.dark`.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        build_touch_id();
    }
}

/// Compiles the Swift half of Touch ID unlock into a static library and links it.
fn build_touch_id() {
    const SOURCE: &str = "src/auth/touch_id.swift";
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("no Swift target for {other:?}"),
    };
    // The same floor as the packaging script.
    let minimum = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into());
    let modules = out.join("swift-modules");
    fs::create_dir_all(&modules).expect("create the Swift module cache");

    let status = Command::new("xcrun")
        .args([
            "swiftc",
            "-emit-library",
            "-static",
            "-parse-as-library",
            "-O",
        ])
        .args(["-module-name", "SealbookTouchId"])
        .arg("-target")
        .arg(format!("{arch}-apple-macosx{minimum}"))
        .arg("-module-cache-path")
        .arg(&modules)
        .arg("-o")
        .arg(out.join("libsealbook_touch_id.a"))
        .arg(SOURCE)
        .status()
        .expect("run swiftc; install the Xcode command line tools");
    assert!(status.success(), "swiftc could not compile {SOURCE}");

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=sealbook_touch_id");

    // The static library names the Swift runtime libraries it needs, but the
    // linker is not told where the toolchain and the SDK keep them.
    let swiftc = xcrun(&["--find", "swiftc"]);
    if let Some(toolchain) = PathBuf::from(swiftc).parent().and_then(|bin| bin.parent()) {
        println!(
            "cargo:rustc-link-search=native={}",
            toolchain.join("lib/swift/macosx").display()
        );
    }
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        xcrun(&["--sdk", "macosx", "--show-sdk-path"])
    );
    // The runtime ships with macOS, so nothing is added to the bundle.
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}

fn xcrun(args: &[&str]) -> String {
    let output = Command::new("xcrun")
        .args(args)
        .output()
        .expect("run xcrun");
    assert!(output.status.success(), "xcrun {args:?} failed");
    String::from_utf8(output.stdout)
        .expect("xcrun prints a path")
        .trim()
        .to_string()
}
