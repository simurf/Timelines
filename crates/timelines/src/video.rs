//! Video import: probes a video file (size, frame rate, start timecode), decodes its audio and
//! streams its pictures. All of it is done by the `ffprobe` and `ffmpeg` programs that ship with
//! Timelines (next to the app, or in `Contents/Resources` of the Mac bundle), or failing that the
//! ones on the PATH.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};

use crate::audio::Pcm;
use crate::Error;

/// File extensions that are treated as video.
pub const EXTENSIONS: &[&str] = &["mov", "mp4", "m4v", "mxf", "avi", "mkv", "mpg", "mpeg", "mts", "m2ts", "ts", "webm", "dv", "wmv"];

pub fn is_video(p: &Path) -> bool {
    p.extension().map(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x))).unwrap_or(false)
}

/// Where to find `ffmpeg` / `ffprobe`: TIMELINES_FFMPEG_DIR, the folder of this program, its
/// `../Resources`, then the PATH.
pub fn find_tool(name: &str) -> PathBuf {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("TIMELINES_FFMPEG_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(me) = std::env::current_exe() {
        if let Some(dir) = me.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("../Resources"));
            dirs.push(dir.join("ffmpeg"));
        }
    }
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(exe))
}

fn command(name: &str) -> Command {
    let mut c = Command::new(find_tool(name));
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c
}

fn tool_error(name: &str, e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        Error::Unsupported(format!("{name} was not found. It should be installed next to Timelines; reinstall the app, or install ffmpeg"))
    } else {
        Error::Io(e)
    }
}

/// What is known about a video file.
#[derive(Debug, Clone)]
pub struct VideoInfo {
    pub path: PathBuf,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Shape of the picture as shown (width / height), allowing for non-square pixels.
    pub aspect: f64,
    pub fps_num: u32,
    pub fps_den: u32,
    /// Seconds.
    pub duration: f64,
    /// Start timecode as written in the file, e.g. "01:00:00:00" (";" before the frames: drop frame).
    pub timecode: Option<String>,
    pub has_audio: bool,
}

impl VideoInfo {
    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }
    pub fn drop_frame(&self) -> bool {
        self.timecode.as_deref().map(|t| t.contains(';')).unwrap_or(false)
    }
    /// The picture size to decode for preview, at most `max_w` wide, with even sides.
    pub fn preview_size(&self, max_w: u32) -> (u32, u32) {
        let w = max_w.min(self.width.max(2)).max(2) & !1;
        let h = ((w as f64 / self.aspect.max(0.1)).round() as u32).max(2) & !1;
        (w, h)
    }
}

fn ratio(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once(['/', ':'])?;
    let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a > 0 && b > 0).then_some((a, b))
}

/// Reads the sections of `ffprobe -show_format -show_streams` output as key/value lists.
fn sections(out: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut v: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if let Some(n) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if !n.starts_with('/') {
                v.push((n.to_string(), Vec::new()));
            }
        } else if let (Some(cur), Some((k, val))) = (v.last_mut(), line.split_once('=')) {
            cur.1.push((k.to_string(), val.to_string()));
        }
    }
    v
}

fn get<'a>(kv: &'a [(String, String)], key: &str) -> Option<&'a str> {
    kv.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
}

fn valid_tc(s: &str) -> bool {
    let d: Vec<&str> = s.split([':', ';', '.']).collect();
    d.len() == 4 && d.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit()))
}

pub fn probe(path: &Path) -> Result<VideoInfo, Error> {
    let out = command("ffprobe")
        .args(["-v", "error", "-show_format", "-show_streams", "-of", "default"])
        .arg(path)
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| tool_error("ffprobe", e))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(Error::Unsupported(format!("could not read the video: {}", msg.trim().lines().last().unwrap_or("unknown format"))));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let secs = sections(&text);
    // The first real video stream (not a cover picture).
    let video = secs
        .iter()
        .filter(|(n, _)| n == "STREAM")
        .find(|(_, kv)| get(kv, "codec_type") == Some("video") && get(kv, "disposition:attached_pic") != Some("1"))
        .ok_or_else(|| Error::Unsupported("this file has no video".into()))?;
    let vkv = &video.1;
    let format = secs.iter().find(|(n, _)| n == "FORMAT").map(|(_, kv)| kv.as_slice()).unwrap_or(&[]);
    let (fps_num, fps_den) = get(vkv, "avg_frame_rate").and_then(ratio).or_else(|| get(vkv, "r_frame_rate").and_then(ratio)).unwrap_or((25, 1));
    let width: u32 = get(vkv, "width").and_then(|v| v.parse().ok()).unwrap_or(0);
    let height: u32 = get(vkv, "height").and_then(|v| v.parse().ok()).unwrap_or(0);
    if width == 0 || height == 0 {
        return Err(Error::Unsupported("the video has no picture size".into()));
    }
    let aspect = get(vkv, "display_aspect_ratio").and_then(ratio).map(|(a, b)| a as f64 / b as f64).unwrap_or(width as f64 / height as f64);
    let duration = get(vkv, "duration").and_then(|d| d.parse::<f64>().ok()).or_else(|| get(format, "duration").and_then(|d| d.parse().ok())).unwrap_or(0.0);
    // Start timecode: on the video stream, any other stream (a timecode track), or the container.
    let timecode = std::iter::once(vkv.as_slice())
        .chain(secs.iter().filter(|(n, _)| n == "STREAM").map(|(_, kv)| kv.as_slice()))
        .chain(std::iter::once(format))
        .find_map(|kv| get(kv, "TAG:timecode").filter(|t| valid_tc(t)))
        .map(|t| t.to_string());
    let has_audio = secs.iter().any(|(n, kv)| n == "STREAM" && get(kv, "codec_type") == Some("audio"));
    Ok(VideoInfo {
        path: path.to_path_buf(),
        codec: get(vkv, "codec_name").unwrap_or("?").to_string(),
        width,
        height,
        aspect,
        fps_num,
        fps_den,
        duration,
        timecode,
        has_audio,
    })
}

/// The audio of the video as mono floating point, at `rate` Hz. Leading silence is kept, so
/// the audio lines up with the picture even when the audio stream starts later.
pub fn decode_audio(path: &Path, rate: u32) -> Result<Pcm, Error> {
    let out = command("ffmpeg")
        .args(["-v", "error", "-nostats", "-i"])
        .arg(path)
        .args(["-vn", "-map", "0:a:0", "-af", "aresample=async=1:first_pts=0", "-ac", "1", "-ar"])
        .arg(rate.to_string())
        .args(["-f", "f32le", "-"])
        .stderr(Stdio::null())
        .output()
        .map_err(|e| tool_error("ffmpeg", e))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(Error::Unsupported("could not decode the audio of the video".into()));
    }
    let samples: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    Ok(Pcm { rate: rate as f64, channels: vec![samples] })
}

/// One decoded picture: RGB, 3 bytes a pixel.
pub struct Frame {
    /// Frame number in the video (0 is the first).
    pub index: i64,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Pictures streamed from ffmpeg, starting at a frame. Dropping it stops ffmpeg.
pub struct FrameStream {
    child: Child,
    rx: Receiver<Frame>,
    /// Frame number this stream started at.
    pub first: i64,
    /// A stream that was asked for one picture only.
    pub single: bool,
    done: bool,
}

impl FrameStream {
    /// Decodes pictures of size `size` from frame `first` on (or only that one, if `single`).
    pub fn start(info: &VideoInfo, first: i64, size: (u32, u32), single: bool) -> Result<FrameStream, Error> {
        let fps = info.fps();
        // A little before the frame, so that the frame itself is the first one that is kept.
        let ss = ((first as f64 - 0.25) / fps).max(0.0);
        let (w, h) = size;
        let mut cmd = command("ffmpeg");
        cmd.args(["-v", "error", "-nostats", "-ss"]).arg(format!("{ss:.6}")).arg("-i").arg(&info.path);
        cmd.args(["-an", "-sn", "-map", "0:v:0", "-vf"]).arg(format!("fps={}/{},scale={w}:{h}:flags=bilinear,setsar=1", info.fps_num, info.fps_den));
        if single {
            cmd.args(["-frames:v", "1"]);
        }
        cmd.args(["-pix_fmt", "rgb24", "-f", "rawvideo", "-"]).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn().map_err(|e| tool_error("ffmpeg", e))?;
        let mut out = child.stdout.take().ok_or_else(|| Error::Unsupported("no output from ffmpeg".into()))?;
        let (tx, rx) = sync_channel::<Frame>(if single { 1 } else { 6 });
        let size = (w * h * 3) as usize;
        std::thread::spawn(move || {
            let mut index = first;
            loop {
                let mut rgb = vec![0u8; size];
                if out.read_exact(&mut rgb).is_err() {
                    break;
                }
                if tx.send(Frame { index, width: w, height: h, rgb }).is_err() {
                    break;
                }
                index += 1;
            }
        });
        Ok(FrameStream { child, rx, first, single, done: false })
    }

    /// The next picture if one is ready. `None` when there is none yet or the stream has ended.
    pub fn poll(&mut self) -> Option<Frame> {
        match self.rx.try_recv() {
            Ok(f) => Some(f),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.done = true;
                None
            }
        }
    }

    /// True once ffmpeg has finished and every picture has been taken.
    pub fn ended(&self) -> bool {
        self.done
    }
}

impl Drop for FrameStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a short test video with a timecode, if ffmpeg is installed.
    fn make(dir: &Path, name: &str, tc: &str, fps: &str, tone_delay_ms: u32) -> Option<PathBuf> {
        let out = dir.join(name);
        let st = command("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size=320x180:rate={fps}:duration=2"))
            .args(["-f", "lavfi", "-i", "sine=frequency=1000:duration=1:sample_rate=48000"])
            .args(["-af"])
            .arg(format!("adelay={tone_delay_ms}:all=1,apad=whole_dur=2"))
            .args(["-timecode", tc, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-t", "2"])
            .arg(&out)
            .status()
            .ok()?;
        st.success().then_some(out)
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tl-video-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn probes_timecode_and_rate() {
        let d = tmp("probe");
        let Some(f) = make(&d, "a.mov", "01:00:00:00", "25", 0) else { return };
        let i = probe(&f).unwrap();
        assert_eq!((i.width, i.height, i.fps_num, i.fps_den), (320, 180, 25, 1));
        assert_eq!(i.timecode.as_deref(), Some("01:00:00:00"));
        assert!(i.has_audio && !i.drop_frame());
        assert!((i.duration - 2.0).abs() < 0.1);
        assert_eq!(i.preview_size(160), (160, 90));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn drop_frame_timecode_is_recognised() {
        let d = tmp("df");
        let Some(f) = make(&d, "df.mov", "00:10:00;02", "30000/1001", 0) else { return };
        let i = probe(&f).unwrap();
        assert_eq!(i.timecode.as_deref(), Some("00:10:00;02"));
        assert!(i.drop_frame());
        assert_eq!((i.fps_num, i.fps_den), (30000, 1001));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn audio_keeps_its_position() {
        let d = tmp("audio");
        // The tone starts 500 ms in.
        let Some(f) = make(&d, "t.mov", "00:00:00:00", "25", 500) else { return };
        let pcm = decode_audio(&f, 24000).unwrap();
        assert_eq!(pcm.channels.len(), 1);
        let first = pcm.channels[0].iter().position(|v| v.abs() > 0.1).unwrap() as f64 / pcm.rate;
        assert!((first - 0.5).abs() < 0.03, "tone starts at {first}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn frames_have_the_right_numbers() {
        let d = tmp("frames");
        let Some(f) = make(&d, "f.mov", "00:00:00:00", "25", 0) else { return };
        let info = probe(&f).unwrap();
        let size = info.preview_size(160);
        // One picture, then a run: the numbers count up from the requested frame.
        let mut one = FrameStream::start(&info, 10, size, true).unwrap();
        let t = std::time::Instant::now();
        let fr = loop {
            if let Some(fr) = one.poll() {
                break fr;
            }
            assert!(t.elapsed().as_secs() < 20, "no picture");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(fr.index, 10);
        assert_eq!(fr.rgb.len(), (size.0 * size.1 * 3) as usize);
        let mut run = FrameStream::start(&info, 10, size, false).unwrap();
        let mut got = Vec::new();
        let t = std::time::Instant::now();
        while got.len() < 5 && t.elapsed().as_secs() < 20 {
            match run.poll() {
                Some(fr) => got.push((fr.index, fr.rgb.iter().map(|&v| v as u64).sum::<u64>())),
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), vec![10, 11, 12, 13, 14]);
        // The single picture of frame 10 is the same picture as frame 10 of the run.
        assert_eq!(got[0].1, fr.rgb.iter().map(|&v| v as u64).sum::<u64>());
        // And later frames differ (testsrc2 moves).
        assert_ne!(got[0].1, got[4].1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
