//! The picture of an imported video: follows the transport, showing the frame that belongs to the
//! play position. While playing it keeps one ffmpeg running and takes frames from it as time
//! passes; when stopped or scrubbing it asks for single frames.

use std::time::{Duration, Instant};

use eframe::egui;
use timelines::video::{Frame, FrameStream, VideoInfo};

/// Preview width in pixels.
const PREVIEW_W: u32 = 720;

pub struct VideoView {
    pub info: VideoInfo,
    size: (u32, u32),
    tex: Option<egui::TextureHandle>,
    stream: Option<FrameStream>,
    started: Instant,
    /// A picture taken from the stream that is later than the play position.
    held: Option<Frame>,
    /// The frame number on the texture.
    pub shown: Option<i64>,
    /// The newest frame number the current stream has delivered.
    delivered: Option<i64>,
    /// The last frame number that exists, once a stream has run to its end.
    last_frame: Option<i64>,
    pub error: Option<String>,
}

impl VideoView {
    pub fn new(info: VideoInfo) -> VideoView {
        let size = info.preview_size(PREVIEW_W);
        VideoView { info, size, tex: None, stream: None, started: Instant::now(), held: None, shown: None, delivered: None, last_frame: None, error: None }
    }

    pub fn texture(&self) -> Option<&egui::TextureHandle> {
        self.tex.as_ref()
    }

    fn upload(&mut self, ctx: &egui::Context, f: Frame) {
        let img = egui::ColorImage::from_rgb([f.width as usize, f.height as usize], &f.rgb);
        match &mut self.tex {
            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
            None => self.tex = Some(ctx.load_texture("video-frame", img, egui::TextureOptions::LINEAR)),
        }
        self.shown = Some(f.index);
    }

    fn start(&mut self, first: i64, single: bool) {
        self.held = None;
        self.delivered = None;
        self.started = Instant::now();
        match FrameStream::start(&self.info, first, self.size, single) {
            Ok(s) => self.stream = Some(s),
            Err(e) => {
                self.stream = None;
                self.error = Some(e.to_string());
            }
        }
    }

    /// Brings the picture up to date for video time `vt` (seconds from the video's first frame,
    /// which may be before or after the video). Returns the frame number shown for that time,
    /// or None when the time is outside the video.
    pub fn update(&mut self, ctx: &egui::Context, vt: f64, playing: bool) -> Option<i64> {
        let fps = self.info.fps();
        if vt < 0.0 || vt >= self.info.duration || self.error.is_some() {
            self.stream = None;
            self.held = None;
            self.shown = None;
            return None;
        }
        let n = (vt * fps + 1e-6).floor() as i64;
        // A seek of more than this many frames restarts the stream.
        let jump = ((fps * 0.5) as i64).max(6);

        // Take what has arrived.
        if let Some(mut st) = self.stream.take() {
            let single = st.single;
            let mut newest: Option<Frame> = None;
            loop {
                let f = match self.held.take() {
                    Some(f) => f,
                    None => match st.poll() {
                        Some(f) => f,
                        None => break,
                    },
                };
                self.delivered = Some(f.index);
                if single || f.index <= n {
                    newest = Some(f);
                    if single {
                        break;
                    }
                } else {
                    self.held = Some(f);
                    break;
                }
            }
            let got = newest.is_some();
            if let Some(f) = newest {
                self.upload(ctx, f);
            }
            if st.ended() && self.held.is_none() {
                // A run that has ended: the video has no frames past the last one delivered.
                if !single {
                    self.last_frame = self.delivered;
                } else if !got {
                    self.last_frame = Some(st.first - 1);
                }
            } else if !(single && got) {
                self.stream = Some(st);
            }
        }

        if playing {
            let stale = match &self.stream {
                None => true,
                Some(st) if st.single => true,
                Some(st) => {
                    let age = self.started.elapsed().as_secs_f64();
                    match self.delivered {
                        // Behind the start of the run, or further ahead than it has decoded.
                        Some(d) => n < st.first || n > d + jump,
                        None => n < st.first || n as f64 > st.first as f64 + (age + 1.0) * fps + jump as f64,
                    }
                }
            };
            let at_end = self.last_frame.map(|l| n > l).unwrap_or(false);
            if stale && !at_end {
                if self.last_frame.map(|l| n <= l).unwrap_or(false) {
                    self.last_frame = None;
                }
                self.start(n, false);
            }
        } else {
            if matches!(&self.stream, Some(st) if !st.single) {
                self.stream = None;
                self.held = None;
            }
            let at_end = self.last_frame.map(|l| n > l).unwrap_or(false);
            if self.stream.is_none() && self.shown != Some(n) && !at_end {
                self.start(n, true);
            }
        }
        if self.stream.is_some() {
            ctx.request_repaint_after(Duration::from_millis(12));
        }
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(ctx: &egui::Context, v: &mut VideoView, vt: f64, playing: bool, want: i64) {
        let t = Instant::now();
        while v.shown != Some(want) {
            v.update(ctx, vt, playing);
            assert!(t.elapsed().as_secs() < 15, "frame {want} never came (shown {:?})", v.shown);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn follows_the_play_position() {
        let dir = std::env::temp_dir().join(format!("tl-videoview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let vid = dir.join("v.mov");
        let st = std::process::Command::new(timelines::video::find_tool("ffmpeg"))
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=25:duration=3", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&vid)
            .status();
        if !matches!(st, Ok(s) if s.success()) {
            return;
        }
        let ctx = egui::Context::default();
        let mut v = VideoView::new(timelines::video::probe(&vid).unwrap());
        // Stopped: the frame for the position, 0.4 s is frame 10.
        assert_eq!(v.update(&ctx, -1.0, false), None);
        wait_for(&ctx, &mut v, 0.4, false, 10);
        assert!(v.texture().is_some());
        // Scrubbing to another place shows that frame.
        wait_for(&ctx, &mut v, 2.0, false, 50);
        // Playing from 1.0 s with a clock: the frame keeps up, never runs ahead, never goes back.
        let t0 = Instant::now();
        let mut last = -1;
        let mut synced = false;
        while t0.elapsed().as_secs_f64() < 1.2 {
            let vt = 1.0 + t0.elapsed().as_secs_f64();
            v.update(&ctx, vt, true);
            if let Some(s) = v.shown {
                let want = (vt * 25.0) as i64;
                // The old picture stays up until the first frame of the new run arrives.
                synced |= s <= want && s >= 25;
                if !synced {
                    continue;
                }
                assert!(s <= want, "frame {s} is ahead of {want}");
                assert!(s >= last, "went back from {last} to {s}");
                last = s;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        let want = ((1.0 + t0.elapsed().as_secs_f64()) * 25.0) as i64;
        assert!(want - last <= 4, "lagging: showing {last}, wanted {want}");
        // A jump while playing restarts at the new place.
        let t1 = Instant::now();
        loop {
            v.update(&ctx, 0.2 + t1.elapsed().as_secs_f64(), true);
            let want = ((0.2 + t1.elapsed().as_secs_f64()) * 25.0) as i64;
            if v.shown.map(|s| (want - s).abs() <= 3).unwrap_or(false) {
                break;
            }
            assert!(t1.elapsed().as_secs() < 15, "did not follow the jump");
            std::thread::sleep(Duration::from_millis(8));
        }
        // Past the end shows nothing, and playing into the end does not spin up ffmpeg forever.
        assert_eq!(v.update(&ctx, 5.0, true), None);
        assert_eq!(v.shown, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
