#!/usr/bin/env bash
# Fails when FFmpeg has published a fix release for the version that
# build-ffmpeg.sh pins. Nothing else watches it: cargo audit only knows crates.
# A newer series is only mentioned, since moving to one can need code changes.
set -euo pipefail

cd "$(dirname "$0")"
PINNED=$(sed -n 's/^VERSION="\([0-9.]*\)"$/\1/p' build-ffmpeg.sh)
if [[ ! "$PINNED" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
  echo "no FFmpeg version found in build-ffmpeg.sh" >&2
  exit 1
fi
SERIES=$(cut -d. -f1,2 <<<"$PINNED")

RELEASES=$(curl --fail --silent --show-error --location --proto '=https' --retry 3 \
  https://ffmpeg.org/releases/ |
  sed -n 's/.*href="ffmpeg-\([0-9][0-9.]*\)\.tar\.xz".*/\1/p' | sort -uV)
if ! grep -qxF "$PINNED" <<<"$RELEASES"; then
  echo "FFmpeg $PINNED is not in the release list, so the list cannot be trusted" >&2
  exit 1
fi

NEWEST=$(tail -n 1 <<<"$RELEASES")
FIXED=$(grep -E "^${SERIES//./\\.}(\.|$)" <<<"$RELEASES" | tail -n 1)
if [[ "$FIXED" != "$PINNED" ]]; then
  echo "FFmpeg $FIXED replaces the pinned $PINNED. See https://ffmpeg.org/security.html," \
    "then update VERSION and SHA256 in scripts/build-ffmpeg.sh." >&2
  exit 1
fi
echo "FFmpeg $PINNED is the latest $SERIES release."
if [[ "$(cut -d. -f1,2 <<<"$NEWEST")" != "$SERIES" ]]; then
  echo "A newer series is out: $NEWEST. Fixes for $SERIES will stop at some point."
fi
