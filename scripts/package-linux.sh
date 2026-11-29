#!/usr/bin/env bash
# Builds a .deb and a .tar.gz for this machine's architecture into target/package.
set -euo pipefail

cd "$(dirname "$0")/.."

CARGO_VERSION=$(sed -n '/^\[package\]/,/^\[dependencies\]/s/^version = "\(.*\)"/\1/p' Cargo.toml)
export SEALBOOK_VERSION="${SEALBOOK_VERSION:-$CARGO_VERSION}"
VERSION="$SEALBOOK_VERSION"
ARCH=$(dpkg --print-architecture)
OUT="target/package"
ROOT="$OUT/root"
NAME="Sealbook-$VERSION-linux-$ARCH"

cargo build --release --locked

rm -rf "$OUT"
install -Dm755 target/release/sealbook-desktop "$ROOT/usr/bin/sealbook-desktop"
strip "$ROOT/usr/bin/sealbook-desktop"
install -Dm644 packaging/icon.png "$ROOT/usr/share/pixmaps/sealbook.png"
install -Dm644 packaging/linux/sealbook.desktop "$ROOT/usr/share/applications/sealbook.desktop"
install -Dm644 ../sealbook/LICENSE "$ROOT/usr/share/doc/sealbook/LICENSE"
install -Dm644 ../sealbook/NOTICE "$ROOT/usr/share/doc/sealbook/NOTICE"
install -Dm644 assets/fonts/OFL.txt "$ROOT/usr/share/doc/sealbook/Inter-OFL.txt"

tar -C "$ROOT" -czf "$OUT/$NAME.tar.gz" usr

mkdir "$ROOT/DEBIAN"
# Most of the windowing libraries are loaded at run time, so they cannot be
# discovered from the binary and are listed by hand.
cat > "$ROOT/DEBIAN/control" <<CONTROL
Package: sealbook
Version: ${VERSION/-/\~}
Architecture: $ARCH
Maintainer: Sealbook <noreply@users.noreply.github.com>
Section: utils
Priority: optional
Depends: libc6, libgcc-s1, libfontconfig1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2, libgl1, libegl1
Recommends: xdg-desktop-portal
Description: Desktop app for Sealbook
 Contacts, calendar, notes, bookmarks and tasks, encrypted on your devices.
CONTROL
dpkg-deb --root-owner-group --build "$ROOT" "$OUT/$NAME.deb"
rm -rf "$ROOT"

echo "Built $OUT/$NAME.deb and $OUT/$NAME.tar.gz"
