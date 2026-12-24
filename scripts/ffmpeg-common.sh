# Shared by the ffmpeg scripts (sourced, not run): which source the ffmpeg and ffprobe inside the
# Mac and Windows apps are built from, and how they are configured.
#
# The licences depend on this file. FFmpeg's licence asks everyone who passes on the programs to
# offer the exact source as well, so scripts/package-ffmpeg-source.sh packs the archives named here
# and the workflow attaches them to every release. With only FFmpeg's own code the programs are under
# the LGPL 2.1 or later: --enable-gpl, --enable-version3, --enable-nonfree or another library would
# change that, and the text in tools/make_notices.py with it. After changing a version, run
# tools/make_notices.py again.

FFMPEG_VERSION=7.1.6
FFMPEG_URL="https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n$FFMPEG_VERSION.tar.gz"
FFMPEG_SHA256=49aad8687dbbe198ddedff319716fc6e2bbff34e8ed20b633c6ff174abaabc90
# Only for Windows: macOS has its own zlib.
ZLIB_VERSION=1.3.2
ZLIB_URL="https://github.com/madler/zlib/archive/refs/tags/v$ZLIB_VERSION.tar.gz"
ZLIB_SHA256=b99a0b86c0ba9360ec7e78c4f1e43b1cbdf1e6936c8fa0f6835c0cd694a495a1

# Only what Timelines uses: reading files, and raw pictures and raw sound on the output side.
FFMPEG_FLAGS=(
  --disable-debug --disable-doc --disable-ffplay --disable-autodetect --disable-network
  --enable-zlib
  --disable-avdevice --disable-indevs --disable-outdevs
  --disable-encoders --enable-encoder=rawvideo,pcm_f32le,pcm_s16le
  --disable-muxers --enable-muxer=rawvideo,pcm_f32le,pcm_s16le,null
  --disable-protocols --enable-protocol=file,pipe
  --enable-static --disable-shared
)

# fetch <url> <sha256> <file>: downloads the file and stops if it is not the expected one.
fetch() {
  echo "Fetching $1..."
  curl -fsSL --retry 3 "$1" -o "$3"
  local got
  if command -v sha256sum >/dev/null; then got=$(sha256sum "$3"); else got=$(shasum -a 256 "$3"); fi
  if [[ "${got%% *}" != "$2" ]]; then
    echo "$1 is not the expected file (sha256 ${got%% *}, expected $2)" >&2
    exit 1
  fi
}

# Run in the FFmpeg folder after configure, which ignores names it doesn't know. Stops if the licence is
# not the one in the notices, or if a part that Timelines needs was left out.
check_ffmpeg_config() {
  grep -q '^#define FFMPEG_LICENSE "LGPL version 2.1 or later"' config.h \
    || { echo "This ffmpeg is not under the LGPL 2.1 or later: the notices would be wrong" >&2; exit 1; }
  local part
  for part in RAWVIDEO_ENCODER PCM_F32LE_ENCODER RAWVIDEO_MUXER PCM_F32LE_MUXER FILE_PROTOCOL PIPE_PROTOCOL; do
    grep -q "^#define CONFIG_$part 1" config_components.h || { echo "ffmpeg was configured without $part" >&2; exit 1; }
  done
}
