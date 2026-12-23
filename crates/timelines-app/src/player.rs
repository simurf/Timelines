//! Audio playback: mixes the session's clips (with clip gain, fades and track automation) to the
//! default stereo output, with mute, solo, loop and per-track peak meters.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use timelines::audio::Pcm;
use timelines::session::{Envelope, Session};

/// What the audio thread plays: a snapshot of the session with decoded audio.
pub struct Mix {
    pub tracks: Vec<TrackMix>,
}

pub struct TrackMix {
    pub clips: Vec<ClipMix>,
    pub automation: Vec<Envelope>,
    /// Left/right gain for each channel of the track.
    pub pan: Vec<(f32, f32)>,
}

pub struct ClipMix {
    pub start: f64,
    pub end: f64,
    pub offset: f64,
    pub clip: timelines::session::Clip,
    /// Per track channel: the decoded file and which of its channels to play.
    pub sources: Vec<Option<(Arc<Pcm>, usize)>>,
}

impl Mix {
    pub fn build(s: &Session, pcm: &[Option<Arc<Pcm>>]) -> Mix {
        let tracks = s
            .tracks
            .iter()
            .map(|t| {
                let clips = t
                    .clips
                    .iter()
                    .map(|c| ClipMix {
                        start: c.start,
                        end: c.end(),
                        offset: c.offset,
                        clip: c.clone(),
                        sources: c
                            .sources
                            .iter()
                            .map(|src| {
                                src.and_then(|s| {
                                    pcm.get(s.file).cloned().flatten().map(|p| {
                                        let ch = (s.channel as usize).min(p.channels.len().saturating_sub(1));
                                        (p, ch)
                                    })
                                })
                            })
                            .collect(),
                    })
                    .collect();
                TrackMix { clips, automation: t.automation.clone(), pan: pan_for(&t.name, t.channels) }
            })
            .collect();
        Mix { tracks }
    }
}

/// Mono tracks named like "Audio 1_L" / "Audio 1_R" (Premiere's split stereo) go hard left or
/// right; other mono tracks sit in the centre. Stereo tracks play left and right.
pub fn pan_for(name: &str, channels: usize) -> Vec<(f32, f32)> {
    const C: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let n = name.trim().to_ascii_lowercase();
    match channels {
        0 | 1 => {
            if n.ends_with("_l") || n.ends_with(".l") || n.ends_with(" l") || n.ends_with(" left") {
                vec![(1.0, 0.0)]
            } else if n.ends_with("_r") || n.ends_with(".r") || n.ends_with(" r") || n.ends_with(" right") {
                vec![(0.0, 1.0)]
            } else {
                vec![(C, C)]
            }
        }
        2 => vec![(1.0, 0.0), (0.0, 1.0)],
        n => (0..n)
            .map(|i| match i {
                0 => (1.0, 0.0),
                1 => (0.0, 1.0),
                2 => (C, C),
                3 => (0.0, 0.0), // LFE
                k if k % 2 == 0 => (C, 0.0),
                _ => (0.0, C),
            })
            .collect(),
    }
}

/// State shared between the UI and the audio thread.
pub struct Shared {
    pub playing: AtomicBool,
    pub looping: AtomicBool,
    /// Play position in seconds (f64 bits).
    pos: AtomicU64,
    /// End of the session in seconds (f64 bits), for looping and stopping.
    end: AtomicU64,
    pub mix: Mutex<Option<Arc<Mix>>>,
    pub mute: Mutex<Vec<bool>>,
    pub solo: Mutex<Vec<bool>>,
    /// Peak level per track since the UI last read it (f32 bits).
    pub meters: Mutex<Vec<f32>>,
    pub master: [AtomicU32; 2],
}

impl Shared {
    pub fn pos(&self) -> f64 {
        f64::from_bits(self.pos.load(Ordering::Relaxed))
    }
    pub fn set_pos(&self, t: f64) {
        self.pos.store(t.max(0.0).to_bits(), Ordering::Relaxed);
    }
    pub fn set_end(&self, t: f64) {
        self.end.store(t.to_bits(), Ordering::Relaxed);
    }
    fn end(&self) -> f64 {
        f64::from_bits(self.end.load(Ordering::Relaxed))
    }
}

pub struct Player {
    pub shared: Arc<Shared>,
    pub rate: f64,
    pub error: Option<String>,
    _stream: Option<cpal::Stream>,
}

impl Player {
    pub fn new() -> Player {
        let mut p = Player::silent();
        if let Err(e) = p.open() {
            p.error = Some(e);
        }
        p
    }

    /// A player with no output device: the mix is built but nothing is sent to a sound card.
    pub fn silent() -> Player {
        let shared = Arc::new(Shared {
            playing: AtomicBool::new(false),
            looping: AtomicBool::new(false),
            pos: AtomicU64::new(0f64.to_bits()),
            end: AtomicU64::new(0f64.to_bits()),
            mix: Mutex::new(None),
            mute: Mutex::new(Vec::new()),
            solo: Mutex::new(Vec::new()),
            meters: Mutex::new(Vec::new()),
            master: [AtomicU32::new(0), AtomicU32::new(0)],
        });
        Player { shared, rate: 48000.0, error: None, _stream: None }
    }

    fn open(&mut self) -> Result<(), String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no audio output device was found")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        self.rate = config.sample_rate() as f64;
        let fmt = config.sample_format();
        let cfg: cpal::StreamConfig = config.into();
        let stream = match fmt {
            cpal::SampleFormat::F32 => self.build::<f32>(&device, cfg),
            cpal::SampleFormat::I16 => self.build::<i16>(&device, cfg),
            cpal::SampleFormat::I32 => self.build::<i32>(&device, cfg),
            cpal::SampleFormat::U16 => self.build::<u16>(&device, cfg),
            cpal::SampleFormat::F64 => self.build::<f64>(&device, cfg),
            other => return Err(format!("unsupported audio output format {other}")),
        }?;
        stream.play().map_err(|e| e.to_string())?;
        self._stream = Some(stream);
        Ok(())
    }

    fn build<T: SizedSample + FromSample<f32>>(&self, device: &cpal::Device, cfg: cpal::StreamConfig) -> Result<cpal::Stream, String> {
        let shared = self.shared.clone();
        let channels = cfg.channels as usize;
        let rate = cfg.sample_rate as f64;
        let mut buf: Vec<[f32; 2]> = Vec::new();
        device
            .build_output_stream(
                cfg,
                move |data: &mut [T], _| {
                    let frames = data.len() / channels.max(1);
                    buf.clear();
                    buf.resize(frames, [0.0; 2]);
                    render(&shared, rate, &mut buf);
                    for (f, out) in data.chunks_mut(channels.max(1)).enumerate() {
                        let [l, r] = buf[f];
                        for (c, s) in out.iter_mut().enumerate() {
                            *s = T::from_sample(match c {
                                0 => l,
                                1 => r,
                                _ => 0.0,
                            });
                        }
                    }
                },
                |e| eprintln!("audio output error: {e}"),
                None,
            )
            .map_err(|e| e.to_string())
    }
}

/// Mixes the next `out.len()` frames.
fn render(sh: &Shared, rate: f64, out: &mut [[f32; 2]]) {
    if !sh.playing.load(Ordering::Relaxed) {
        return;
    }
    let mix = match sh.mix.try_lock() {
        Ok(m) => m.clone(),
        Err(_) => None,
    };
    let Some(mix) = mix else { return };
    let (mute, solo) = match (sh.mute.try_lock(), sh.solo.try_lock()) {
        (Ok(m), Ok(s)) => (m.clone(), s.clone()),
        _ => return,
    };
    let any_solo = solo.iter().any(|&s| s);
    let mut t0 = sh.pos();
    let end = sh.end();
    let looping = sh.looping.load(Ordering::Relaxed);
    let n = out.len();
    let mut peaks = vec![0f32; mix.tracks.len()];
    let mut done = 0;
    while done < n {
        // Render up to the loop/end point, then wrap or stop.
        let left = ((end - t0) * rate).ceil().max(0.0) as usize;
        let chunk = (n - done).min(left);
        if chunk == 0 {
            if looping && end > 0.0 {
                t0 = 0.0;
                continue;
            }
            sh.playing.store(false, Ordering::Relaxed);
            break;
        }
        let part = &mut out[done..done + chunk];
        for (ti, tr) in mix.tracks.iter().enumerate() {
            let audible = if any_solo { solo.get(ti).copied().unwrap_or(false) } else { !mute.get(ti).copied().unwrap_or(false) };
            if !audible {
                continue;
            }
            let t1 = t0 + chunk as f64 / rate;
            for c in &tr.clips {
                if c.end <= t0 || c.start >= t1 {
                    continue;
                }
                let first = (((c.start - t0) * rate).ceil().max(0.0) as usize).min(chunk);
                let last = (((c.end - t0) * rate).ceil().max(0.0) as usize).min(chunk);
                let mut i = first;
                while i < last {
                    // Gains are evaluated every 32 frames.
                    let blk = (last - i).min(32);
                    let t = t0 + i as f64 / rate;
                    let g = (c.clip.gain_at(t) * tr.automation.iter().filter(|e| t >= e.start && t <= e.start + e.len).map(|e| e.at(t)).product::<f64>()) as f32;
                    for (ch, src) in c.sources.iter().enumerate() {
                        let Some((pcm, pch)) = src else { continue };
                        let data = &pcm.channels[*pch];
                        let (pl, pr) = tr.pan.get(ch).copied().unwrap_or((0.7, 0.7));
                        let step = pcm.rate / rate;
                        let mut sp = (c.offset + (t - c.start)) * pcm.rate;
                        for f in part[i..i + blk].iter_mut() {
                            let k = sp as usize;
                            let v = if sp >= 0.0 && k + 1 < data.len() {
                                let fr = (sp - k as f64) as f32;
                                data[k] + (data[k + 1] - data[k]) * fr
                            } else if sp >= 0.0 && k < data.len() {
                                data[k]
                            } else {
                                0.0
                            } * g;
                            f[0] += v * pl;
                            f[1] += v * pr;
                            let a = v.abs();
                            if a > peaks[ti] {
                                peaks[ti] = a;
                            }
                            sp += step;
                        }
                    }
                    i += blk;
                }
            }
        }
        t0 += chunk as f64 / rate;
        done += chunk;
    }
    sh.set_pos(t0);
    let (mut ml, mut mr) = (0f32, 0f32);
    for f in out.iter() {
        ml = ml.max(f[0].abs());
        mr = mr.max(f[1].abs());
    }
    for (m, v) in sh.master.iter().zip([ml, mr]) {
        if v > f32::from_bits(m.load(Ordering::Relaxed)) {
            m.store(v.to_bits(), Ordering::Relaxed);
        }
    }
    if let Ok(mut m) = sh.meters.try_lock() {
        m.resize(peaks.len(), 0.0);
        for (a, b) in m.iter_mut().zip(peaks) {
            *a = a.max(b);
        }
    }
}

/// Renders `frames` frames of the mix from `start` seconds, for tests.
#[cfg(test)]
pub(crate) fn render_offline(mix: Arc<Mix>, mute: Vec<bool>, solo: Vec<bool>, start: f64, frames: usize, rate: f64) -> Vec<[f32; 2]> {
    let n = mix.tracks.len();
    let sh = Shared {
        playing: AtomicBool::new(true),
        looping: AtomicBool::new(false),
        pos: AtomicU64::new(start.to_bits()),
        end: AtomicU64::new(1e9f64.to_bits()),
        mix: Mutex::new(Some(mix)),
        mute: Mutex::new(mute),
        solo: Mutex::new(solo),
        meters: Mutex::new(vec![0.0; n]),
        master: [AtomicU32::new(0), AtomicU32::new(0)],
    };
    let mut buf = vec![[0f32; 2]; frames];
    render(&sh, rate, &mut buf);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the session of the OMF/AAF in TIMELINES_TEST_FILE offline and checks the mix.
    #[test]
    fn renders_session() {
        let Ok(path) = std::env::var("TIMELINES_TEST_FILE") else { return };
        let p = timelines::read_any(path.as_ref()).unwrap();
        let s = Session::build(&p, timelines::session::compositions(&p)[0].0);
        let pcm: Vec<Option<Arc<Pcm>>> = s.files.iter().map(|f| timelines::audio::load(f).ok().map(Arc::new)).collect();
        let sh = Shared {
            playing: AtomicBool::new(true),
            looping: AtomicBool::new(false),
            pos: AtomicU64::new(1.0f64.to_bits()),
            end: AtomicU64::new(s.duration.to_bits()),
            mix: Mutex::new(Some(Arc::new(Mix::build(&s, &pcm)))),
            mute: Mutex::new(vec![false; s.tracks.len()]),
            solo: Mutex::new(vec![false; s.tracks.len()]),
            meters: Mutex::new(Vec::new()),
            master: [AtomicU32::new(0), AtomicU32::new(0)],
        };
        let mut buf = vec![[0f32; 2]; 48000];
        render(&sh, 48000.0, &mut buf);
        let rms = |c: usize| (buf.iter().map(|f| f[c] * f[c]).sum::<f32>() / buf.len() as f32).sqrt();
        println!("rms L {:.4} R {:.4} pos {:.3} meters {:?}", rms(0), rms(1), sh.pos(), sh.meters.lock().unwrap());
        assert!(rms(0) > 0.001 && rms(1) > 0.001);
        assert!((sh.pos() - 2.0).abs() < 1e-6);
        // Solo the first track: only the left channel should play (Audio 1_L).
        *sh.solo.lock().unwrap() = { let mut v = vec![false; s.tracks.len()]; v[0] = true; v };
        let mut buf = vec![[0f32; 2]; 4800];
        render(&sh, 48000.0, &mut buf);
        assert!(buf.iter().all(|f| f[1] == 0.0));
    }
}
