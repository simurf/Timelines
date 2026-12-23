#!/bin/bash
# Builds ffmpeg and ffprobe for macOS, for the video import in Timelines.
#   scripts/build-ffmpeg-mac.sh <arm64|x86_64> <output folder>
# The programs are built from the official FFmpeg source with only LGPL code (no GPL libraries, no
# network), small and static: they use nothing but what ships with macOS. Timelines starts them as
# separate programs to read a video's details, decode its sound and show its pictures.
# Takes a few minutes. Needs the Xcode command line tools (and nasm for the Intel build, which this
# script installs with Homebrew if it is missing).
set -euo pipefail

VERSION=7.1.1
ARCH=${1:?usage: build-ffmpeg-mac.sh <arm64|x86_64> <output folder>}
OUT=${2:?usage: build-ffmpeg-mac.sh <arm64|x86_64> <output folder>}
case "$ARCH" in arm64|x86_64) ;; *) echo "unknown chip: $ARCH"; exit 1 ;; esac

mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Fetching FFmpeg $VERSION source..."
curl -fsSL "https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n$VERSION.tar.gz" -o "$WORK/ffmpeg.tar.gz"
tar -xzf "$WORK/ffmpeg.tar.gz" -C "$WORK"
cd "$WORK/FFmpeg-n$VERSION"

FLAGS=(
  --disable-debug --disable-doc --disable-ffplay --disable-autodetect --disable-network
  --enable-zlib
  --disable-avdevice --disable-indevs --disable-outdevs
  # Only what Timelines asks for on the output side: raw pictures and raw sound.
  --disable-encoders --enable-encoder=rawvideo,pcm_f32le,pcm_s16le
  --disable-muxers --enable-muxer=rawvideo,f32le,s16le,null
  --disable-protocols --enable-protocol=file,pipe
  --enable-static --disable-shared
  --extra-cflags=-mmacosx-version-min=11.0
  --extra-ldflags=-mmacosx-version-min=11.0
)
HOST=$(uname -m)
if [[ "$ARCH" != "$HOST" ]]; then
  FLAGS+=(--enable-cross-compile --target-os=darwin --arch="$ARCH" --cc="clang -arch $ARCH" --host-cc=clang)
fi
# The Intel build needs nasm whichever kind of Mac it is made on.
if [[ "$ARCH" == x86_64 ]] && ! command -v nasm >/dev/null; then brew install nasm; fi

./configure "${FLAGS[@]}"
make -j"$(sysctl -n hw.ncpu)" ffmpeg ffprobe
strip -x ffmpeg ffprobe
cp ffmpeg ffprobe "$OUT/"
cp COPYING.LGPLv2.1 "$OUT/FFMPEG-COPYING.LGPLv2.1"
echo "Built ffmpeg $VERSION for $ARCH:"
file "$OUT/ffmpeg" "$OUT/ffprobe"
ls -l "$OUT"
