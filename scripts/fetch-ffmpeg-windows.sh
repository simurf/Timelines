#!/bin/bash
# Fetches ffmpeg.exe and ffprobe.exe for Windows, for the video import in Timelines.
#   scripts/fetch-ffmpeg-windows.sh <win64|winarm64> <output folder>
# These are the LGPL builds from https://github.com/BtbN/FFmpeg-Builds (static, no GPL code).
# Needs the GitHub CLI (gh, with GH_TOKEN set) and 7z, as on the GitHub Actions Windows runners.
set -euo pipefail

PLATFORM=${1:?usage: fetch-ffmpeg-windows.sh <win64|winarm64> <output folder>}
OUT=${2:?usage: fetch-ffmpeg-windows.sh <win64|winarm64> <output folder>}

mkdir -p "$OUT"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
# The newest release series offered as a static LGPL build for this platform (not "-shared"),
# else the master build.
ASSETS=$(gh release view latest --repo BtbN/FFmpeg-Builds --json assets --jq '.assets[].name')
echo "$ASSETS" | grep -- "-${PLATFORM}-" || true
NAME=$(echo "$ASSETS" | grep -E "^ffmpeg-n[0-9.]+-latest-${PLATFORM}-lgpl-[0-9.]+\.zip$" | sort -V | tail -1 || true)
[[ -n "$NAME" ]] || NAME=$(echo "$ASSETS" | grep -E "^ffmpeg-master-latest-${PLATFORM}-lgpl\.zip$" | head -1 || true)
[[ -n "$NAME" ]] || { echo "No LGPL ffmpeg build for $PLATFORM found in BtbN/FFmpeg-Builds"; exit 1; }
echo "Fetching $NAME..."
gh release download latest --repo BtbN/FFmpeg-Builds --pattern "$NAME" --dir "$WORK"
7z x -y -o"$WORK/x" "$WORK/$NAME" > /dev/null
BIN=$(dirname "$(find "$WORK/x" -name ffmpeg.exe | head -1)")
cp "$BIN/ffmpeg.exe" "$BIN/ffprobe.exe" "$OUT/"
LIC=$(find "$WORK/x" -maxdepth 2 -iname 'LICENSE*' | head -1)
[[ -n "$LIC" ]] && cp "$LIC" "$OUT/FFMPEG-LICENSE.txt"
cat "$WORK/x"/*/BUILDINFO* > "$OUT/FFMPEG-BUILDINFO.txt" 2>/dev/null || true
ls -l "$OUT"
