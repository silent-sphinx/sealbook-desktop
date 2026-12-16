#!/usr/bin/env bash
# Builds the FFmpeg libraries that a packaged app links statically, into the
# directory given as the first argument. The build is LGPL only and has just the
# containers and decoders the media player uses (see FORMATS in
# src/media/reader.rs). Skips the build if that directory already holds it.
set -euo pipefail

VERSION="9.1"
SHA256="1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433"

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <install directory>" >&2
  exit 2
fi
DEST="$1"
MANIFEST="$(cd "$(dirname "$0")/.." && pwd)/Cargo.toml"

DEMUXERS="mov,matroska,ogg,mp3,wav,flac,aac,amr,avi,caf"
DECODERS="aac,aac_latm,alac,amrnb,amrwb,flac,mp3,mp3float,opus,vorbis,\
pcm_s16le,pcm_s16be,pcm_s24le,pcm_s32le,pcm_f32le,pcm_u8,pcm_alaw,pcm_mulaw,adpcm_ima_qt,\
h264,hevc,vp8,vp9,mpeg4,h263,mjpeg"
PARSERS="aac,amr,flac,h263,h264,hevc,mjpeg,mpeg4video,mpegaudio,opus,vorbis,vp8,vp9"

CONFIGURE=(
  --disable-everything
  --disable-autodetect
  --disable-programs
  --disable-doc
  --disable-network
  --disable-avdevice
  --disable-avfilter
  --enable-static
  --disable-shared
  --enable-pic
  --enable-pthreads
  --enable-zlib
  --enable-protocol=fd,file
  --enable-demuxer="$DEMUXERS"
  --enable-decoder="$DECODERS"
  --enable-parser="$PARSERS"
)
if [[ "$(uname -s)" == "Darwin" ]]; then
  MIN="-mmacosx-version-min=${MACOSX_DEPLOYMENT_TARGET:-11.0}"
  CONFIGURE+=(--extra-cflags="$MIN" --extra-ldflags="$MIN")
fi

# A changed version or option list makes the stamp differ, so it rebuilds.
STAMP_TEXT="$VERSION $SHA256 ${CONFIGURE[*]}"
if [[ -f "$DEST/.stamp" && "$(cat "$DEST/.stamp")" == "$STAMP_TEXT" ]]; then
  exit 0
fi

# FFmpeg's configure fails when the source path has a space in it, so it is
# built in the system temporary directory and then copied to DEST.
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

TARBALL="$WORK/ffmpeg-$VERSION.tar.xz"
curl --fail --silent --show-error --location --proto '=https' \
  "https://ffmpeg.org/releases/ffmpeg-$VERSION.tar.xz" -o "$TARBALL"
echo "$SHA256  $TARBALL" | shasum -a 256 -c - >/dev/null
tar -xf "$TARBALL" -C "$WORK"

cd "$WORK/ffmpeg-$VERSION"
./configure --prefix="$WORK/dist" "${CONFIGURE[@]}"
# --enable-gpl or --enable-nonfree would change this line. A GPL build must not ship.
if ! grep -q '^#define FFMPEG_LICENSE "LGPL version 2.1 or later"$' config.h; then
  echo "FFmpeg was configured with a license other than LGPL 2.1" >&2
  exit 1
fi
make -j"$(getconf _NPROCESSORS_ONLN)"
make install

rm -rf "$DEST"
mkdir -p "$DEST"
cp -R "$WORK/dist/include" "$WORK/dist/lib" "$DEST/"
cp COPYING.LGPLv2.1 "$DEST/"
# Cargo copies the libraries into ffmpeg-sys-next, and does not notice when the
# files at FFMPEG_DIR change, so a later build would keep the old ones.
cargo clean --manifest-path "$MANIFEST" -p ffmpeg-sys-next
cargo clean --manifest-path "$MANIFEST" -p ffmpeg-sys-next --release
# Written last, so that a failure above is retried.
echo "$STAMP_TEXT" > "$DEST/.stamp"
