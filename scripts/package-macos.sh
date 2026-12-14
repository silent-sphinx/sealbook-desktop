#!/usr/bin/env bash
# Builds Sealbook.app and a .dmg for this Mac's architecture, ad-hoc signed with
# the hardened runtime.
set -euo pipefail

cd "$(dirname "$0")/.."

APP_NAME="Sealbook"
BUNDLE_ID="app.sealbook.desktop"
export MACOSX_DEPLOYMENT_TARGET="11.0"

CARGO_VERSION=$(sed -n '/^\[package\]/,/^\[dependencies\]/s/^version = "\(.*\)"/\1/p' Cargo.toml)
export SEALBOOK_VERSION="${SEALBOOK_VERSION:-$CARGO_VERSION}"
VERSION="$SEALBOOK_VERSION"
# The bundle's version keys only take numbers, so a pre-release suffix is left off.
BUNDLE_VERSION="${VERSION%%-*}"
ARCH=$(uname -m)
OUT="target/package"
APP="$OUT/$APP_NAME.app"
DMG="$OUT/$APP_NAME-$VERSION-macos-$ARCH.dmg"

# FFmpeg is linked into the binary, so the app needs nothing installed. Its build
# is kept between runs, outside $OUT.
export FFMPEG_DIR="$PWD/target/ffmpeg/$ARCH"
scripts/build-ffmpeg.sh "$FFMPEG_DIR"
cargo build --release --locked --features ffmpeg-static

rm -rf "$OUT"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/sealbook-desktop "$APP/Contents/MacOS/"
strip "$APP/Contents/MacOS/sealbook-desktop"
# Anything outside the system's libraries would be missing on another Mac, and the
# hardened runtime refuses libraries signed by anyone else.
if otool -L "$APP/Contents/MacOS/sealbook-desktop" | tail -n +2 | grep -v -E '^[[:space:]]+(/usr/lib/|/System/)'; then
  echo "the binary links the libraries above, which are not part of macOS" >&2
  exit 1
fi

cp ../sealbook/LICENSE ../sealbook/NOTICE "$APP/Contents/Resources/"
cp assets/fonts/OFL.txt "$APP/Contents/Resources/Fonts-OFL.txt"
cp "$FFMPEG_DIR/COPYING.LGPLv2.1" "$APP/Contents/Resources/FFmpeg-LGPL.txt"

ICONSET="$OUT/$APP_NAME.iconset"
mkdir "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z $size $size packaging/icon.png --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) packaging/icon.png --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/$APP_NAME.icns"
rm -rf "$ICONSET"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>sealbook-desktop</string>
  <key>CFBundleIconFile</key><string>$APP_NAME</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$BUNDLE_VERSION</string>
  <key>CFBundleVersion</key><string>$BUNDLE_VERSION</string>
  <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSCameraUsageDescription</key><string>$APP_NAME uses the camera to scan the pairing code of a device you are adding.</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist"

# "-" is an ad-hoc signature: it seals the bundle without needing a certificate.
# The hardened runtime stops other code being injected into the app, which holds
# vault keys. It also blocks the camera unless the entitlements ask for it.
codesign --force --options runtime --entitlements packaging/macos/entitlements.plist --sign - "$APP"
codesign --verify --deep --strict "$APP"
if ! codesign --display --verbose "$APP" 2>&1 | grep 'flags=.*runtime' >/dev/null; then
  echo "$APP was signed without the hardened runtime" >&2
  exit 1
fi

STAGE="$OUT/dmg"
mkdir "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
# hdiutil's own estimate can be too small for the app, which fails with "No space
# left on device". Unused space compresses to almost nothing.
STAGE_KB=$(du -sk "$STAGE" | cut -f1)
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -size "$((STAGE_KB * 2 + 20480))k" \
  -format UDZO "$DMG"
rm -rf "$STAGE"
hdiutil verify "$DMG"

echo "Built $DMG"
