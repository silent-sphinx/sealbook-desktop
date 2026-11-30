# Sealbook Desktop

A native macOS prototype of the Sealbook, written in Rust with [Slint](https://slint.dev) 1.19.

## Requirements

- macOS on Apple Silicon. Intel works too; see below.
- Xcode Command Line Tools: `xcode-select --install`
- A current stable Rust toolchain: `rustup update stable`. It was built with rustc 1.100.

No other setup is needed. The Inter font, the icons and the placeholder photos are all in `assets/`,
so the app doesn't depend on fonts installed on the machine.

## Build and run

```sh
cargo run            # debug build
cargo run --release  # smoother resizing
cargo test           # display rules, mock data and state changes
```

### Intel Macs

For a universal binary, build both targets and join them with
`lipo -create -output sealbook-desktop target/{aarch64,x86_64}-apple-darwin/release/sealbook-desktop`.
The Intel build has not been tried here, because the target isn't installed on this machine.

## Package a DMG

```sh
./scripts/package-macos.sh
```

This makes a release build, then writes `target/package/Sealbook.app` and
`target/package/Sealbook-<version>-macos-<arch>.dmg`. It uses only tools that come with macOS and the
Command Line Tools. Each run replaces `target/package/`.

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

Slint is available under GPLv3, its Royalty-free licence (which requires attribution) or a commercial licence.
Choose one before distributing a build. Settings > About shows Slint's attribution badge. Inter is under the SIL Open Font License 1.1 (`assets/fonts/OFL.txt`).
