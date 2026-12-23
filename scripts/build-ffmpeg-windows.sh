#!/bin/bash
# Builds ffmpeg.exe and ffprobe.exe for Windows, for the video import in Timelines.
#   scripts/build-ffmpeg-windows.sh <x64|arm64> <output folder>
# The same FFmpeg source and options as the Mac build (scripts/ffmpeg-common.sh): only LGPL code,
# and no other library than zlib. Runs on 64-bit Intel/AMD Linux (GitHub's ubuntu runners), with a
# fixed version of the llvm-mingw compiler that it downloads. Needs make, nasm, curl and xz.
set -euo pipefail
source "$(dirname "$0")/ffmpeg-common.sh"

USAGE="usage: build-ffmpeg-windows.sh <x64|arm64> <output folder>"
CHIP=${1:?$USAGE}
OUT=${2:?$USAGE}
case "$CHIP" in
  x64) ARCH=x86_64 ;;
  arm64) ARCH=aarch64 ;;
  *) echo "unknown chip: $CHIP"; exit 1 ;;
esac

LLVM_MINGW=llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64
LLVM_MINGW_URL="https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/$LLVM_MINGW.tar.xz"
LLVM_MINGW_SHA256=7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be

mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

fetch "$LLVM_MINGW_URL" "$LLVM_MINGW_SHA256" "$WORK/llvm-mingw.tar.xz"
fetch "$ZLIB_URL" "$ZLIB_SHA256" "$WORK/zlib.tar.gz"
fetch "$FFMPEG_URL" "$FFMPEG_SHA256" "$WORK/ffmpeg.tar.gz"
for f in "$WORK"/*.tar.*; do tar -xf "$f" -C "$WORK"; done
export PATH="$WORK/$LLVM_MINGW/bin:$PATH"
CROSS="$ARCH-w64-mingw32-"

cd "$WORK/zlib-$ZLIB_VERSION"
make -j"$(nproc)" -f win32/Makefile.gcc PREFIX="$CROSS" libz.a
mkdir -p "$WORK/deps/include" "$WORK/deps/lib"
cp zlib.h zconf.h "$WORK/deps/include/"
cp libz.a "$WORK/deps/lib/"

cd "$WORK/FFmpeg-n$FFMPEG_VERSION"
./configure "${FFMPEG_FLAGS[@]}" \
  --enable-cross-compile --target-os=mingw32 --arch="$ARCH" --cross-prefix="$CROSS" --cc="${CROSS}clang" \
  --disable-pthreads --enable-w32threads \
  --extra-cflags="-I$WORK/deps/include" --extra-ldflags="-static -L$WORK/deps/lib"
grep -q '^#define FFMPEG_LICENSE "LGPL version 2.1 or later"' config.h \
  || { echo "This ffmpeg is not under the LGPL 2.1 or later: the notices would be wrong"; exit 1; }
make -j"$(nproc)" ffmpeg.exe ffprobe.exe
"${CROSS}strip" ffmpeg.exe ffprobe.exe
cp ffmpeg.exe ffprobe.exe "$OUT/"
cp COPYING.LGPLv2.1 "$OUT/FFMPEG-COPYING.LGPLv2.1"
echo "Built ffmpeg $FFMPEG_VERSION for Windows $CHIP:"
ls -l "$OUT"
