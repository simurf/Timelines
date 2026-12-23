#!/bin/bash
# Builds "Timelines.app" and the timelines command line tool on a Mac, once for Apple Silicon and
# once for Intel, each zipped with the chip in its name.
# Needs Rust (https://rustup.rs) and the Xcode command line tools (xcode-select --install).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
# Rust target and the label used in folder and file names, one pair per chip.
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
LABELS=(apple-silicon intel)

rustup target add "${TARGETS[@]}"
for t in "${TARGETS[@]}"; do
  MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --target "$t" -p timelines-app -p timelines
done

# ffmpeg and ffprobe for each chip, for the video import (built once, in ffmpeg-bin/<chip>).
FFMPEG_ARCHS=(arm64 x86_64)
for i in "${!LABELS[@]}"; do
  if [[ ! -x "ffmpeg-bin/${LABELS[$i]}/ffmpeg" || ! -x "ffmpeg-bin/${LABELS[$i]}/ffprobe" ]]; then
    scripts/build-ffmpeg-mac.sh "${FFMPEG_ARCHS[$i]}" "ffmpeg-bin/${LABELS[$i]}"
  fi
done

# Writes the app's Info.plist into the bundle given as $1.
write_info_plist() {
  cat > "$1/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Timelines</string>
  <key>CFBundleDisplayName</key><string>Timelines</string>
  <key>CFBundleExecutable</key><string>Timelines</string>
  <key>CFBundleIdentifier</key><string>local.timelines.app</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <!-- OMF and AAF files can be dropped on the app's icon (Dock or Finder) or opened with "Open With".
       Rank "Alternate" keeps whichever app already opens them by double-click (e.g. Nuendo). -->
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>OMF interchange file</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>local.timelines.omf</string></array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>AAF file</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>local.timelines.aaf</string></array>
    </dict>
    <!-- By extension too, for Macs where another app has already declared its own type for these files. -->
    <dict>
      <key>CFBundleTypeName</key><string>OMF or AAF file</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>CFBundleTypeExtensions</key><array><string>omf</string><string>omfi</string><string>aaf</string></array>
    </dict>
  </array>
  <key>UTImportedTypeDeclarations</key>
  <array>
    <dict>
      <key>UTTypeIdentifier</key><string>local.timelines.omf</string>
      <key>UTTypeDescription</key><string>OMF interchange file</string>
      <key>UTTypeConformsTo</key><array><string>public.data</string></array>
      <key>UTTypeTagSpecification</key>
      <dict><key>public.filename-extension</key><array><string>omf</string><string>omfi</string></array></dict>
    </dict>
    <dict>
      <key>UTTypeIdentifier</key><string>local.timelines.aaf</string>
      <key>UTTypeDescription</key><string>AAF file</string>
      <key>UTTypeConformsTo</key><array><string>public.data</string></array>
      <key>UTTypeTagSpecification</key>
      <dict><key>public.filename-extension</key><array><string>aaf</string></array></dict>
    </dict>
  </array>
</dict>
</plist>
PLIST
}

# dist/<label>/Timelines.app and dist/timelines-<label> for each chip.
rm -rf dist && mkdir -p dist
for i in "${!TARGETS[@]}"; do
  t=${TARGETS[$i]}; label=${LABELS[$i]}
  APP="dist/$label/Timelines.app"
  mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/Licences"
  cp "target/$t/release/timelines-app" "$APP/Contents/MacOS/Timelines"
  cp "target/$t/release/timelines" "dist/timelines-$label"
  # The programs that read video, next to the app's own (Timelines looks there first).
  cp "ffmpeg-bin/$label/ffmpeg" "ffmpeg-bin/$label/ffprobe" "$APP/Contents/MacOS/"
  cp "ffmpeg-bin/$label/FFMPEG-COPYING.LGPLv2.1" "$APP/Contents/Resources/Licences/"
  # Licences of the fonts built into the app, and of every font, library and data file in it
  # (the same text as About > Licences; made by tools/make_notices.py).
  cp crates/timelines-app/assets/fonts/*-LICENSE.txt crates/timelines-app/assets/THIRD-PARTY-NOTICES.txt "$APP/Contents/Resources/Licences/"
  write_info_plist "$APP"
done

# Signing. With MACOS_SIGN_IDENTITY set (a "Developer ID Application: ..." certificate in a keychain)
# the apps and tools are signed with the hardened runtime and a secure timestamp. Without it they get
# an ad-hoc signature, which Apple Silicon Macs need to run them at all (not notarised).
# The app only plays audio, so the hardened runtime needs no extra entitlements.
if [[ -n "${MACOS_SIGN_IDENTITY:-}" ]]; then
  echo "Signing with: $MACOS_SIGN_IDENTITY"
else
  echo "No MACOS_SIGN_IDENTITY: ad-hoc signing (not notarised)."
fi
for label in "${LABELS[@]}"; do
  APP="dist/$label/Timelines.app"; TOOL="dist/timelines-$label"
  if [[ -n "${MACOS_SIGN_IDENTITY:-}" ]]; then
    # The bundled programs are signed first, each on its own, then the app that holds them.
    for bin in ffmpeg ffprobe; do
      codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$APP/Contents/MacOS/$bin"
    done
    codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$TOOL"
    codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$APP"
    codesign --verify --strict --verbose=2 "$APP"
    codesign --verify --strict --verbose=2 "$TOOL"
  else
    for bin in ffmpeg ffprobe; do
      codesign --force --sign - "$APP/Contents/MacOS/$bin"
    done
    codesign --force --deep --sign - "$APP"
    codesign --force --sign - "$TOOL"
  fi
done

# Notarising. Needs a Developer ID signature plus APPLE_ID, APPLE_APP_PASSWORD (an app-specific
# password) and APPLE_TEAM_ID. Both apps and both tools go to Apple in one zip, so there is one wait;
# each app then gets the ticket stapled to it so it opens offline. A bare tool can't hold a ticket:
# Gatekeeper looks it up online the first time it runs.
if [[ -n "${MACOS_SIGN_IDENTITY:-}" && -n "${APPLE_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  SUBMIT="dist/notarise.zip"
  rm -rf dist/notarise && mkdir dist/notarise
  for label in "${LABELS[@]}"; do
    mkdir "dist/notarise/$label"
    ditto "dist/$label/Timelines.app" "dist/notarise/$label/Timelines.app"
    cp "dist/timelines-$label" "dist/notarise/$label/"
  done
  (cd dist/notarise && ditto -c -k --sequesterRsrc . ../notarise.zip)
  rm -rf dist/notarise
  echo "Sending to Apple for notarising (this usually takes a few minutes)..."
  OUT=$(xcrun notarytool submit "$SUBMIT" --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" \
        --team-id "$APPLE_TEAM_ID" --wait --timeout 1h --output-format json) || true
  echo "$OUT"
  ID=$(echo "$OUT" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))' 2>/dev/null || true)
  STATUS=$(echo "$OUT" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("status",""))' 2>/dev/null || true)
  rm -f "$SUBMIT"
  if [[ "$STATUS" != "Accepted" ]]; then
    echo "Notarising failed (status: ${STATUS:-unknown})."
    if [[ -n "$ID" ]]; then
      xcrun notarytool log "$ID" --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$APPLE_TEAM_ID" || true
    fi
    exit 1
  fi
  for label in "${LABELS[@]}"; do
    APP="dist/$label/Timelines.app"
    xcrun stapler staple "$APP"
    xcrun stapler validate "$APP"
    # Gatekeeper checks the signature and ticket, so either kind of Mac can assess both apps.
    spctl --assess --type execute --verbose=4 "$APP"
  done
  echo "Notarised and stapled."
elif [[ -n "${MACOS_SIGN_IDENTITY:-}" ]]; then
  echo "Signed but not notarised: APPLE_ID, APPLE_APP_PASSWORD or APPLE_TEAM_ID is missing."
fi

for label in "${LABELS[@]}"; do
  ZIP="Timelines-${VERSION}-mac-${label}.zip"
  (cd "dist/$label" && ditto -c -k --keepParent "Timelines.app" "../$ZIP")
  echo "Built: dist/$ZIP and dist/timelines-$label"
done
