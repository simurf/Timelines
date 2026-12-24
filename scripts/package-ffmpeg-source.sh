#!/bin/bash
# Packs the source of the ffmpeg and ffprobe programs that ship inside Timelines, to publish next to
# the apps as the LGPL asks: the exact source archives and the scripts that build them.
#   scripts/package-ffmpeg-source.sh <output folder>
set -euo pipefail
OUT=${1:?usage: package-ffmpeg-source.sh <output folder>}
cd "$(dirname "$0")/.."
source scripts/ffmpeg-common.sh

VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
NAME="Timelines-${VERSION}-ffmpeg-source"
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/$NAME/scripts"
fetch "$FFMPEG_URL" "$FFMPEG_SHA256" "$WORK/$NAME/FFmpeg-$FFMPEG_VERSION.tar.gz"
fetch "$ZLIB_URL" "$ZLIB_SHA256" "$WORK/$NAME/zlib-$ZLIB_VERSION.tar.gz"
cp scripts/ffmpeg-common.sh scripts/build-ffmpeg-mac.sh scripts/build-ffmpeg-windows.sh "$WORK/$NAME/scripts/"
cat > "$WORK/$NAME/README.txt" <<TXT
Source code of the ffmpeg and ffprobe programs inside Timelines $VERSION

You only need this if you want to look at, change or rebuild those two programs.
To use Timelines, download the Mac or Windows app instead.

FFmpeg-$FFMPEG_VERSION.tar.gz   FFmpeg, unmodified (LGPL 2.1 or later; $FFMPEG_URL)
zlib-$ZLIB_VERSION.tar.gz      zlib, unmodified, in the Windows programs only (zlib licence; $ZLIB_URL)
scripts/              the scripts that configure and build them for Mac and Windows

Timelines runs ffmpeg and ffprobe as separate programs. To use your own build, set the
TIMELINES_FFMPEG_DIR environment variable to its folder, or replace the two files next to
the Timelines program.
TXT
rm -f "$OUT/$NAME.zip"
(cd "$WORK" && zip -qr "$OUT/$NAME.zip" "$NAME")
ls -l "$OUT/$NAME.zip"
