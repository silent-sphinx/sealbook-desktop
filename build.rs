use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::{env, fs};

fn main() {
    // `fluent` follows `Palette.color-scheme`, which the app sets from `Theme.dark`.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        build_swift();
    }

    if env::var_os("CARGO_FEATURE_FFMPEG_STATIC").is_some() {
        link_ffmpeg_dependencies();
    }
}

/// With `static`, `ffmpeg-sys-next` links FFmpeg's own libraries from
/// `FFMPEG_DIR` but not the system libraries and frameworks they call, which
/// FFmpeg lists in its pkg-config files.
fn link_ffmpeg_dependencies() {
    const FFMPEG_LIBRARIES: [&str; 7] = [
        "avcodec",
        "avdevice",
        "avfilter",
        "avformat",
        "avutil",
        "swresample",
        "swscale",
    ];
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    let dir = env::var_os("FFMPEG_DIR")
        .expect("the ffmpeg-static feature needs FFMPEG_DIR; see scripts/build-ffmpeg.sh");
    let pkgconfig = PathBuf::from(dir).join("lib/pkgconfig");
    let entries =
        fs::read_dir(&pkgconfig).unwrap_or_else(|e| panic!("read {}: {e}", pkgconfig.display()));

    let mut links = BTreeSet::new();
    for entry in entries {
        let path = entry.expect("list FFmpeg's pkg-config files").path();
        if path.extension().is_none_or(|ext| ext != "pc") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let text =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let flags = text.lines().filter_map(|line| {
            line.strip_prefix("Libs:")
                .or(line.strip_prefix("Libs.private:"))
        });
        for line in flags {
            let mut words = line.split_whitespace();
            while let Some(word) = words.next() {
                if word == "-framework" {
                    let name = words.next().expect("-framework is followed by a name");
                    links.insert(format!("framework={name}"));
                } else if let Some(name) = word.strip_prefix("-l") {
                    if !FFMPEG_LIBRARIES.contains(&name) {
                        links.insert(name.to_string());
                    }
                }
            }
        }
    }
    for link in links {
        println!("cargo:rustc-link-lib={link}");
    }
}

/// Compiles the Swift helpers into a static library and links it.
fn build_swift() {
    const SOURCES: [&str; 4] = [
        "src/auth/touch_id.swift",
        "src/auth/enclave.swift",
        "src/auth/camera.swift",
        "src/images_nef.swift",
    ];
    for source in SOURCES {
        println!("cargo:rerun-if-changed={source}");
    }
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
            "-whole-module-optimization",
        ])
        .args(["-module-name", "SealbookNative"])
        .arg("-target")
        .arg(format!("{arch}-apple-macosx{minimum}"))
        .arg("-module-cache-path")
        .arg(&modules)
        .arg("-o")
        .arg(out.join("libsealbook_native.a"))
        .args(SOURCES)
        .status()
        .expect("run swiftc; install the Xcode command line tools");
    assert!(status.success(), "swiftc could not compile {SOURCES:?}");

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=sealbook_native");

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
