# Sealbook Desktop

A quantum-ready native desktop client for Sealbook, written in Rust. Save, edit, and work offline on your Contacts, Calendar, Notes, Bookmarks and More.

> [!IMPORTANT]
> Sealbook Desktop is currently in beta.
> 
> This beta build is designed for macOS, it is also compatible with Windows and Linux but these operating systems are currently untested and will lack some features.

![A screenshot of the Sealbook Desktop contacts page.](Overview.png)

> [!IMPORTANT]
> This is a client only. A working [sealbook](https://github.com/silent-sphinx/sealbook) server is required for operation. Host your own today!

## Development

- macOS on Apple Silicon. Intel works too.
- Xcode Command Line Tools: `xcode-select --install`
- A current stable Rust toolchain: `rustup update stable`. It was built with rustc 1.100.
- FFmpeg 7 or later, which plays voice notes and video: `brew install ffmpeg pkg-config`

No other setup is needed. The Inter and JetBrains Mono fonts, the icons and the placeholder photos are all in `assets/`,
so the app doesn't depend on fonts installed on the machine.

On macOS 12 and newer, Drive renders Nikon RAW `.nef` photos at screen resolution for faster loading.
Older macOS versions may show an embedded preview; other platforms open NEF files with their
configured system viewer.

### Build and run

```sh
cargo run            # debug build
cargo run --release  # smoother resizing
cargo test           # display rules, mock data and state changes
```

### Package a DMG (for macOS)

```sh
./scripts/package-macos.sh
```

On macOS the script first runs `scripts/build-ffmpeg.sh`, which downloads a pinned FFmpeg release,
checks its hash and builds an LGPL-only copy with just the formats the player reads into
`target/ffmpeg/`. The app links it statically, so it needs nothing installed. The first run takes
about a minute longer; later runs reuse the build. On Intel Macs this needs `nasm` (`brew install nasm`).
Homebrew's FFmpeg, which `cargo run` uses, is a GPL build and must never be packaged.

The Linux and Windows package scripts do not yet ship FFmpeg, so those packages only start on a
machine that has it.

This makes a release build, then writes `target/package/Sealbook.app` and
`target/package/Sealbook-<version>-macos-<arch>.dmg`. It uses only tools that come with macOS and the
Command Line Tools, plus `nasm` on Intel. Each run replaces `target/package/`.

The app is ad-hoc signed with the hardened runtime. If it needs another protected resource, such as the
microphone, add the entitlement to `packaging/macos/entitlements.plist`, or macOS will refuse it.

`scripts/package-linux.sh` (Debian or Ubuntu) and `scripts/package-windows.ps1` do the same for those
platforms. All three use `SEALBOOK_VERSION` if set, otherwise the version in `Cargo.toml`.

## Releases

Publishing a GitHub release runs [`release.yml`](.github/workflows/release.yml), which tests and
builds each platform, then attaches these files and `SHA256SUMS.txt` to the release:

| Platform | Files |
| --- | --- |
| macOS, Apple Silicon and Intel | a `.dmg` for each |
| Linux x64 | `.deb` and `.tar.gz` |
| Windows x64 | portable `.zip` |

1. If the app needs newer code from `../sealbook`, push that code, then put its full commit SHA in
   `.sealbook-ref` and commit it. CI builds against that commit.
2. Publish a release with a tag such as `v1.2.3` or `v1.2.3-beta.1`.

The tag, without its `v`, is the version shown on the sign-in screen, in Settings > About and in the
file names.

To run it by hand, use Actions > Release > Run workflow:

- **Version only:** a test build. The files are kept as workflow artifacts and no release changes.
- **Tag:** rebuilds that release and replaces its files. A version, if also given, overrides the tag's.

Test builds that attach nothing cache compiled dependencies. Builds for a release start from scratch,
so they take longer, and a tampered cache cannot get into one.

Actions in the workflow are pinned to commit SHAs. To update one, change both the SHA and the version
comment beside it.

While the repository is public, each release file, including `SHA256SUMS.txt`, also gets a signed
record that the workflow produced it. To check a download:

```sh
gh attestation verify <file> --repo silent-sphinx/sealbook-desktop
```

A private repository needs GitHub Enterprise Cloud for this, so the step is skipped and the files and
checksums are unsigned.

A tag must include the workflow's scripts and `.sealbook-ref`, so older commits cannot be built.
Nothing is attached unless every build passes. The builds have no publisher signature, so expect
warnings from macOS Gatekeeper and Windows SmartScreen.

## Licensing note

Sealbook Desktop is under the Apache License 2.0 (`LICENSE`, `NOTICE`).

Slint is available under GPLv3, its Royalty-free licence (which requires attribution) or a commercial licence.
This app uses the Royalty-free licence, which is why Settings > About shows Slint's attribution badge. The GPLv3 option would make a distributed build GPLv3 as a whole, so it is not used. Inter and JetBrains Mono are under the SIL Open Font License 1.1 (`assets/fonts/OFL.txt`). Notes are set in "Sealbook Text", which is Inter with taller lines, made by `scripts/build-note-fonts.py`.
