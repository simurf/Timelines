# Timelines

Views, plays and converts OMF 2.0 interchange files (for example from Adobe Premiere Pro) into
AAF files that Nuendo and other DAWs can import. It is written in Rust with no runtime dependencies.

* **Timelines** (Timelines.app on the Mac, Timelines.exe on Windows) has two tabs:
  * **Viewer and player** opens an OMF or AAF (Open file… or drop it on the window) and shows each
    track as a lane of clips with waveforms, fades and clip gain lines. **Handles** shows each clip's
    handles (the spare audio in its file before and after the part that is used) faintly around the
    clip, and hovering a clip shows its head and tail handle lengths. It plays the audio with
    go to start, stop, play/pause, go to end and loop, mute and solo per track, and level meters.
    The timecode display follows the playhead; the start timecode and frame rate (23.976 to 60,
    drop frame included) can be changed, or reset to the file's own timecode. Zoom with the
    buttons or Ctrl/Cmd + scroll, click the ruler or lanes to locate, Space to play, Left/Right
    to step a frame (Shift: a second). **Clip report (CSV)** saves every clip with its timecodes,
    offsets, gain and fades; **Diagnostics** shows what was read from the file; **Link audio
    files…** points missing external audio at files on disk; **Convert to AAF…** converts the
    open OMF.
  * **Open video…** (in the viewer, or drop a video on the window) adds a video to check sync against
    the picture. A Video window shows the frame for the play position (following play, stop and
    scrubbing), with the timeline timecode and the video's own timecode side by side. The video is
    placed by its start timecode (or at the start of the timeline), its audio appears as a last, muted
    lane with M and S, and an **Offset** in frames moves it against the session without touching any
    file. **Set session start to video timecode** copies the video's start timecode and rate. Video is
    read by ffmpeg and ffprobe, which ship inside the app (LGPL builds; their source is attached to
    each release).
  * **Prepare file…** (in the viewer) saves a copy of the open file with any of: the start
    timecode and rate set in the viewer, clips snapped to the nearest frame (each off-frame clip is
    moved by changing the gap in front of it; clips with no gap in front are left alone), and,
    for AAF files (and OMFs, which are converted to AAF as they are saved), video tracks, empty or
    chosen tracks removed, tracks renamed, **track volume** automation removed, **clip volume** (clip
    gain) removed, and **fades** removed. Removing fades takes out the fade in and out of every clip
    next to a gap and shortens that gap by the same length, so each clip stays exactly where it was;
    crossfades between clips that touch are kept. Fades can be combined with snapping (done as two
    steps in one save). The original is never
    changed. Every copy is read back and checked against the original (same tracks, clips and
    sources, positions within a frame) before it is kept; if the check fails nothing is saved.
  * **Tools** (menu in the viewer): **Export tracks as WAV…** writes one Broadcast WAV (with its timecode position, so a DAW can place it) per track from the
    start of the timeline with clip gain, fades and automation applied; **Export clips as WAV…**
    writes the untouched source audio of every clip (16, 24 or 32 bit). **Media check…** also reports delivery problems (audio that is not 48 kHz 16/24 bit, nested sequences, clips without handles, text that did not decode cleanly), and the clip report has head and tail handle columns. It lists
    every audio file with what is wrong with it: offline, a linked file that is missing, audio that
    cannot be decoded, a sample rate or length that disagrees with the file's description, or a
    clip that runs past the end of its audio. **Compare with another file…** shows the clip-by-clip
    differences (start, length, offset, gain, fades, names, timecode) between the open file and a
    second OMF or AAF, for example an OMF and the AAF made from it; the list can be saved as CSV.
  * **Batch convert to AAF**: drop OMF files (or folders of them) on the window, or click
    **Add OMF files…**, choose where the AAFs go, then press **Convert**. Files are converted one
    after another and each row shows what was carried over. Dropping several OMFs at once opens
    this tab.
  * **Drop on the app icon**: drop OMF or AAF files on the app's icon in the Dock or in Finder
    (or use Open With). The app starts if needed; one file opens in the viewer, several go to
    Batch convert.
* **`timelines`**: the same converter on the command line, for scripts and batch jobs:

  ```
  timelines edit.omf                      # writes edit.aaf next to it
  timelines -o ~/AAFs *.omf               # batch into a folder
  timelines --link-media edit.omf         # link the AAF to a 'edit Media' folder instead of embedding the audio
  timelines --split edit.omf              # stereo becomes mono: extra tracks, one mono file per channel
  timelines --dump edit.omf               # list the tracks and clips without converting
  timelines --export-wav ~/WAV edit.omf   # one WAV per track (add --clips for one per clip, --bits 16|24|32)
  timelines --check edit.omf              # check that the audio is present, readable and long enough
  timelines --compare edit.omf edit.aaf   # clip-by-clip differences (exit status 1 if there are any)
  ```

* **Embedded or linked audio**: AAF export is self-contained by default. Choose **Link media** (viewer) or the
  Converter's link option (CLI: `--link-media[=DIR]`) to write the audio as WAV/AIFF files into a `<name> Media`
  folder next to the AAF and link to it. Keep the folder beside the AAF when moving it.
* **Split stereo**: for DAWs that cannot read interleaved files. Tick **Split stereo** (viewer or Converter, CLI:
  `--split`) when converting to AAF: every multichannel track becomes one mono track per channel (named `Track L`,
  `Track R`, or `1`, `2`, `3` ...), and every interleaved audio file becomes one mono WAV per channel (`name_L`,
  `name_R`). It works with both embedded and linked audio. A mono track that used one channel of a stereo file
  keeps playing that channel, now from its own mono file.
* **Metadata on conversion**: the original application's identification record is kept in the AAF identification
  list; mob user comments and attributes become AAF user comments; OMF tape and film source mobs, with their
  timecode slots, are written as AAF source mobs so clips keep their source timecode; BWF `bext` (recording start
  time) and `iXML` stay in the audio, including on mono files made by Split stereo, where iXML channel names also
  become a "Channel label" comment. Creation and modified times of OMF files are not carried over (Nuendo's OMF
  timestamps do not decode to real dates), so they get the conversion time.
* **`timelines` library crate**: `timelines::convert_file(input, output)` or `convert_file_with` (with `ConvertOptions`) for use from other Rust code.

Timelines started from the OMF to AAF converter and viewer in simurf/omf2aaf (MIT licence).

## What carries over

| OMF | AAF | Notes |
| --- | --- | --- |
| Sequence name | Composition name | |
| Audio tracks and names | Audio tracks with the same names and order | Premiere's split stereo tracks (`Audio 1_L` / `Audio 1_R`) stay as mono pairs, as they are in the OMF |
| Clip positions, lengths and source offsets | The same, at the audio sample rate | |
| Embedded audio (AIFC or WAV) | Embedded audio, copied byte for byte | |
| External (linked) audio | Linked audio, with a file:// location | Looked for at the OMF's path, then next to the OMF and in its subfolders. Not tested yet: no sample file |
| Clip volume (Premiere "Mono Audio Gain") | Clip gain | Unity gain is left out |
| Crossfades and fades (transitions) | Transitions with a Mono Audio Dissolve | |
| Timecode track | Timecode track with the start time | |
| Pan | Not carried over | |
| Volume automation on tracks, other effects, video | Not carried over | Noted in the conversion notes |

OMF 1.0 files are not supported (Premiere writes OMF 2.0).

## Building

On a Mac with [Rust](https://rustup.rs) and the Xcode command line tools:

```
scripts/build-mac-app.sh
```

That builds the app and the command line tool twice, once for Apple Silicon and once for Intel Macs:
`dist/Timelines-<version>-mac-apple-silicon.zip` and `dist/Timelines-<version>-mac-intel.zip`, plus
the tools `dist/timelines-apple-silicon` and `dist/timelines-intel`. With no signing details the app is signed ad hoc, not notarised,
so the first time it is opened from a download macOS asks: right-click it and choose **Open**.

To sign with a Developer ID certificate, set `MACOS_SIGN_IDENTITY` to the certificate's name (for
example `Developer ID Application: Your Name (TEAMID)`). Also set `APPLE_ID`, `APPLE_APP_PASSWORD`
(an app-specific password from account.apple.com) and `APPLE_TEAM_ID` to have the script send the
build to Apple for notarising and staple the ticket to the app.

The GitHub Actions workflow in `.github/workflows/mac.yml` runs the same script on a macOS runner.
It signs and notarises when the repository has these secrets, and otherwise signs ad hoc:

| Secret | What it holds |
| --- | --- |
| `MACOS_CERT_P12_BASE64` | The Developer ID Application certificate and its private key, exported as .p12, base64 encoded |
| `MACOS_CERT_PASSWORD` | The password set when exporting the .p12 |
| `APPLE_ID` | The Apple ID email of the developer account |
| `APPLE_APP_PASSWORD` | An app-specific password for that Apple ID |
| `APPLE_TEAM_ID` | The 10-character Team ID |

### Windows

The GitHub Actions workflow in `.github/workflows/windows.yml` builds on a Windows runner and
makes two zips, `Timelines-<version>-windows-x64.zip` for Intel and AMD PCs and
`Timelines-<version>-windows-arm64.zip` for Windows on ARM (such as Snapdragon laptops). Each holds
a Timelines folder with `Timelines.exe` (the app) and `timelines-cli.exe` (the command line tool). Tag builds attach both to the release next to the Mac
zips. To build it yourself on Windows with [Rust](https://rustup.rs): `cargo build --release`.

The .exe is not signed, so the first time it runs Windows SmartScreen may say it protected your PC:
choose **More info**, then **Run anyway**. Nothing is installed: unzip the folder anywhere and run
`Timelines.exe`. Files dropped on `Timelines.exe` (or a shortcut to it) or opened with **Open with**
follow the same rule as on the Mac: one file opens in the viewer, several go to Batch convert. If
Timelines is already open, the files go to that window. Settings are kept in
`%APPDATA%\Timelines\settings.txt`.

Other platforms: `cargo build --release` builds both binaries for the machine you are on.

## How it works

* `bento.rs` reads the Bento container that OMF 2.0 files are stored in.
* `omf.rs` walks the OMF objects (composition, master and source mobs, sequences, clips, effects,
  transitions) into a small format-neutral model (`model.rs`).
* `aaf_read.rs` reads AAF files into the same model, for the viewer.
* `session.rs` flattens one composition into tracks of clips in seconds (resolving master and
  source mobs, nested sequences, multichannel clips, transitions as fades, clip gain and track
  automation), and `audio.rs` decodes AIFF/AIFC/WAV/PCM audio for playback and waveforms.
* `aaf.rs` writes that model as an AAF structured storage file. The AAF dictionary comes from a
  template (`assets/template.bin`, made with pyaaf2 by `tools/make_template.py` and
  `tools/dump_template.py`), so the output has the definitions DAWs expect.

Format references: the OMF Interchange Specification 2.1, the AAF Object Specification 1.1,
the Omfoo and Ardour OMF readers, and pyaaf2 and LibAAF for the AAF side.

## Third-party licences

The app shows the licences of every font, library and data file built into it under **About**, and
the release zips carry the same text in their `Licences` folder
(`crates/timelines-app/assets/THIRD-PARTY-NOTICES.txt`). After changing dependencies, run
`python3 tools/make_notices.py` and commit the result; the Mac workflow warns when it is out of date.
