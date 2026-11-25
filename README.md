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

## Licensing note

Slint is available under GPLv3, its Royalty-free licence (which requires attribution) or a commercial licence.
Choose one before distributing a build. Inter is under the SIL Open Font License 1.1 (`assets/fonts/OFL.txt`).
