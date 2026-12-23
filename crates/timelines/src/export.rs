//! Export the audio of a session as WAV files: either every clip as it is in the source audio
//! (trimmed to the clip, no gain or fades), or every track rendered along the timeline with clip
//! gain, fades and track automation applied.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::audio::{self, Pcm};
use crate::session::{Clip, Session, Track};
use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// One WAV per clip: the source audio between the clip's offset and end, untouched.
    Clips,
    /// One WAV per track: the whole track from the start of the timeline, gain and fades applied.
    Tracks,
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub mode: Mode,
    /// 16, 24 or 32 (integer PCM).
    pub bits: u16,
    /// Write each channel of a stereo or multichannel track or clip as its own mono file
    /// (`name_L.wav` and `name_R.wav`; `name_1`, `name_2`... for more than two channels),
    /// for DAWs that cannot read interleaved files. Mono stays one file with no suffix.
    pub split: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions { mode: Mode::Tracks, bits: 24, split: false }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExportReport {
    pub files: Vec<PathBuf>,
    pub notes: Vec<String>,
}

/// Encodes channels of samples (-1..1) as a RIFF/WAVE file with integer PCM.
pub fn encode_wav(channels: &[Vec<f32>], rate: u32, bits: u16) -> Vec<u8> {
    let bits = if matches!(bits, 16 | 24 | 32) { bits } else { 24 };
    let ch = channels.len().max(1);
    let frames = channels.first().map(Vec::len).unwrap_or(0);
    let bps = (bits / 8) as usize;
    let data_len = frames * ch * bps;
    let mut o = Vec::with_capacity(44 + data_len + 1);
    o.extend_from_slice(b"RIFF");
    o.extend_from_slice(&((36 + data_len + (data_len & 1)) as u32).to_le_bytes());
    o.extend_from_slice(b"WAVEfmt ");
    o.extend_from_slice(&16u32.to_le_bytes());
    o.extend_from_slice(&1u16.to_le_bytes());
    o.extend_from_slice(&(ch as u16).to_le_bytes());
    o.extend_from_slice(&rate.to_le_bytes());
    o.extend_from_slice(&(rate * (ch * bps) as u32).to_le_bytes());
    o.extend_from_slice(&((ch * bps) as u16).to_le_bytes());
    o.extend_from_slice(&bits.to_le_bytes());
    o.extend_from_slice(b"data");
    o.extend_from_slice(&(data_len as u32).to_le_bytes());
    for i in 0..frames {
        for c in 0..ch {
            let x = channels.get(c).map(|v| v[i]).unwrap_or(0.0).clamp(-1.0, 1.0) as f64;
            match bits {
                16 => o.extend_from_slice(&((x * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()),
                24 => {
                    let v = (x * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                    o.extend_from_slice(&v.to_le_bytes()[..3]);
                }
                _ => o.extend_from_slice(&((x * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32).to_le_bytes()),
            }
        }
    }
    if data_len & 1 == 1 {
        o.push(0);
    }
    o
}

/// Inserts a Broadcast Wave `bext` chunk (EBU Tech 3285 version 1) after the `fmt ` chunk so DAWs
/// can place the file at its timecode position. `time_ref` is samples since midnight.
pub fn add_bext(wav: Vec<u8>, time_ref: u64, description: &str) -> Vec<u8> {
    let mut b = vec![0u8; 602];
    let put = |b: &mut Vec<u8>, at: usize, max: usize, s: &str| {
        let t: Vec<u8> = s.chars().map(|c| if c.is_ascii() && !c.is_control() { c as u8 } else { b'_' }).take(max).collect();
        b[at..at + t.len()].copy_from_slice(&t);
    };
    put(&mut b, 0, 256, description);
    put(&mut b, 256, 32, "Timelines");
    b[338..342].copy_from_slice(&(time_ref as u32).to_le_bytes());
    b[342..346].copy_from_slice(&((time_ref >> 32) as u32).to_le_bytes());
    b[346..348].copy_from_slice(&1u16.to_le_bytes());
    let mut out = Vec::with_capacity(wav.len() + 610);
    out.extend_from_slice(&wav[..36]); // RIFF header and the 16-byte fmt chunk
    out.extend_from_slice(b"bext");
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(&b);
    out.extend_from_slice(&wav[36..]);
    let size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    out
}

/// Seconds from midnight to the start of the session's timecode (0 when it has none).
fn tc_start_seconds(s: &Session) -> f64 {
    s.timecode.map(|t| t.frames as f64 / if t.rate > 0.0 { t.rate } else { t.fps.max(1) as f64 }).unwrap_or(0.0)
}

/// Characters that are safe in a file name on every platform.
pub fn safe_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '+' | '(' | ')') { c } else { '_' }).collect();
    let t = t.trim().trim_matches('.').to_string();
    if t.is_empty() { "untitled".into() } else { t.chars().take(80).collect() }
}

/// A path in `dir` for `name.wav` that does not exist yet and was not used in this export.
fn unique(dir: &Path, name: &str, used: &mut HashMap<String, usize>) -> PathBuf {
    let base = safe_name(name);
    let n = used.entry(format!("{}/{}", dir.display(), base.to_lowercase())).or_insert(0);
    *n += 1;
    let stem = if *n == 1 { base } else { format!("{base} ({n})") };
    dir.join(format!("{stem}.wav"))
}

/// Writes `chans` as one interleaved WAV named `name`, or (`split`) as one mono WAV per channel.
/// Every file carries the same time reference. Returns the paths written.
fn write_wavs(dir: &Path, name: &str, chans: &[Vec<f32>], rate: f64, o: &ExportOptions, tref: u64, desc: &str, used: &mut HashMap<String, usize>) -> Result<Vec<PathBuf>, Error> {
    let mut out = Vec::new();
    let rate = rate.round() as u32;
    if o.split && chans.len() > 1 {
        for (i, ch) in chans.iter().enumerate() {
            let suffix = match (chans.len(), i) {
                (2, 0) => "L".to_string(),
                (2, _) => "R".to_string(),
                _ => (i + 1).to_string(),
            };
            let path = unique(dir, &format!("{name}_{suffix}"), used);
            std::fs::write(&path, add_bext(encode_wav(std::slice::from_ref(ch), rate, o.bits), tref, desc))?;
            out.push(path);
        }
    } else {
        let path = unique(dir, name, used);
        std::fs::write(&path, add_bext(encode_wav(chans, rate, o.bits), tref, desc))?;
        out.push(path);
    }
    Ok(out)
}

/// Decoded audio of the session's media files, loaded on first use.
struct Cache<'a> {
    s: &'a Session,
    pcm: HashMap<usize, Option<Pcm>>,
    notes: Vec<String>,
}

impl<'a> Cache<'a> {
    fn new(s: &'a Session) -> Self {
        Cache { s, pcm: HashMap::new(), notes: Vec::new() }
    }
    fn get(&mut self, file: usize) -> Option<&Pcm> {
        if !self.pcm.contains_key(&file) {
            let f = &self.s.files[file];
            let r = audio::load(f);
            if let Err(e) = &r {
                self.notes.push(format!("{}: {e}", f.name));
            }
            self.pcm.insert(file, r.ok());
        }
        self.pcm[&file].as_ref()
    }
}

/// Source sample for a position given in (fractional) source frames, linear interpolation.
fn sample_at(v: &[f32], pos: f64) -> f32 {
    if pos < 0.0 {
        return 0.0;
    }
    let i = pos.floor() as usize;
    if i >= v.len() {
        return 0.0;
    }
    let f = (pos - i as f64) as f32;
    let a = v[i];
    let b = if i + 1 < v.len() { v[i + 1] } else { a };
    a + (b - a) * f
}

fn clip_channels(c: &Clip, cache: &mut Cache, rate: Option<f64>) -> (Vec<Vec<f32>>, f64) {
    let n_ch = c.sources.len().max(1);
    let mut out_rate = rate.unwrap_or(0.0);
    if out_rate == 0.0 {
        out_rate = c.sources.iter().flatten().filter_map(|s| cache.get(s.file).map(|p| p.rate)).next().unwrap_or(48000.0);
    }
    let frames = (c.len * out_rate).round() as usize;
    let mut chans = vec![vec![0.0f32; frames]; n_ch];
    for (ci, src) in c.sources.iter().enumerate() {
        let Some(src) = src else { continue };
        let Some(p) = cache.get(src.file) else { continue };
        let Some(v) = p.channels.get(src.channel as usize).or_else(|| p.channels.first()) else { continue };
        let src_rate = p.rate;
        for (i, o) in chans[ci].iter_mut().enumerate() {
            *o = sample_at(v, (c.offset + i as f64 / out_rate) * src_rate);
        }
    }
    (chans, out_rate)
}

/// Renders a track along the timeline at `rate`, applying clip gain, fades and automation.
pub fn render_track(t: &Track, duration: f64, cache_files: &mut impl FnMut(usize) -> Option<Pcm>, rate: f64) -> Vec<Vec<f32>> {
    let frames = (duration * rate).ceil() as usize;
    let mut out = vec![vec![0.0f32; frames]; t.channels.max(1)];
    let mut local: HashMap<usize, Option<Pcm>> = HashMap::new();
    for c in &t.clips {
        let first = (c.start * rate).round().max(0.0) as usize;
        let n = ((c.len * rate).round() as usize).min(frames.saturating_sub(first));
        for (ci, src) in c.sources.iter().enumerate().take(out.len()) {
            let Some(src) = src else { continue };
            let p = local.entry(src.file).or_insert_with(|| cache_files(src.file));
            let Some(p) = p else { continue };
            let Some(v) = p.channels.get(src.channel as usize).or_else(|| p.channels.first()) else { continue };
            for i in 0..n {
                let tl = (first + i) as f64 / rate;
                let g = c.gain_at(tl) * if t.automation.is_empty() { 1.0 } else { t.automation_at(tl) };
                let s = sample_at(v, (c.offset + i as f64 / rate) * p.rate);
                out[ci][first + i] += s * g as f32;
            }
        }
    }
    out
}

/// Writes WAV files for the session into `dir` (created if needed).
pub fn export(s: &Session, dir: &Path, o: &ExportOptions) -> Result<ExportReport, Error> {
    std::fs::create_dir_all(dir)?;
    let mut rep = ExportReport::default();
    let mut used = HashMap::new();
    let mut cache = Cache::new(s);
    match o.mode {
        Mode::Clips => {
            for t in &s.tracks {
                let sub = dir.join(safe_name(&t.name));
                let mut any = false;
                for (i, c) in t.clips.iter().enumerate() {
                    if c.sources.iter().all(|x| x.is_none()) {
                        rep.notes.push(format!("{} / {}: offline, skipped", t.name, c.name));
                        continue;
                    }
                    let (chans, rate) = clip_channels(c, &mut cache, None);
                    if chans.iter().all(|v| v.is_empty()) {
                        continue;
                    }
                    if !any {
                        std::fs::create_dir_all(&sub)?;
                        any = true;
                    }
                    let name = format!("{:02} {}", i + 1, if c.name.is_empty() { "clip" } else { &c.name });
                    let tref = ((tc_start_seconds(s) + c.start) * rate).round().max(0.0) as u64;
                    rep.files.extend(write_wavs(&sub, &name, &chans, rate, o, tref, &format!("{} / {}", t.name, c.name), &mut used)?);
                }
            }
        }
        Mode::Tracks => {
            for t in &s.tracks {
                if t.clips.iter().all(|c| c.sources.iter().all(|x| x.is_none())) {
                    rep.notes.push(format!("{}: no audio, skipped", t.name));
                    continue;
                }
                // Render at the rate of the track's first online file.
                let rate = t
                    .clips
                    .iter()
                    .flat_map(|c| c.sources.iter().flatten())
                    .map(|src| s.files[src.file].rate)
                    .find(|r| *r > 0.0)
                    .unwrap_or(48000.0);
                let mut load = |f: usize| cache.get(f).cloned();
                let chans = render_track(t, s.duration, &mut load, rate);
                let tref = (tc_start_seconds(s) * rate).round().max(0.0) as u64;
                rep.files.extend(write_wavs(dir, &t.name, &chans, rate, o, tref, &t.name, &mut used)?);
            }
        }
    }
    rep.notes.extend(cache.notes);
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_and_samples() {
        let w = encode_wav(&[vec![0.0, 0.5, -0.5], vec![1.0, -1.0, 0.0]], 48000, 16);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([w[22], w[23]]), 2);
        assert_eq!(u32::from_le_bytes([w[24], w[25], w[26], w[27]]), 48000);
        assert_eq!(u32::from_le_bytes([w[40], w[41], w[42], w[43]]), 12);
        // frame 1, channel 0 is +0.5 = 16384; channel 1 clips to 32767
        assert_eq!(i16::from_le_bytes([w[48], w[49]]), 16384);
        assert_eq!(i16::from_le_bytes([w[50], w[51]]), -32768);
    }

    #[test]
    fn bext_chunk_carries_the_time_reference() {
        let w = add_bext(encode_wav(&[vec![0.1, 0.2]], 48000, 16), 48000 * 3600, "Kick");
        assert_eq!(&w[36..40], b"bext");
        assert_eq!(u32::from_le_bytes([w[40], w[41], w[42], w[43]]), 602);
        let t = 44 + 338;
        assert_eq!(u32::from_le_bytes([w[t], w[t + 1], w[t + 2], w[t + 3]]), 48000 * 3600);
        assert_eq!(&w[44..48], b"Kick");
        assert_eq!(u32::from_le_bytes([w[4], w[5], w[6], w[7]]) as usize, w.len() - 8);
        assert_eq!(&w[36 + 8 + 602..36 + 8 + 602 + 4], b"data");
    }

    #[test]
    fn split_writes_one_mono_file_per_channel() {
        let dir = std::env::temp_dir().join(format!("tl-split-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = vec![vec![0.5f32; 100], vec![-0.5f32; 100]];
        let mut used = HashMap::new();
        let o = ExportOptions { mode: Mode::Tracks, bits: 24, split: true };
        let f = write_wavs(&dir, "Music", &st, 48000.0, &o, 1000, "t", &mut used).unwrap();
        let names: Vec<String> = f.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["Music_L.wav", "Music_R.wav"]);
        for p in &f {
            let b = std::fs::read(p).unwrap();
            assert_eq!(u16::from_le_bytes([b[22], b[23]]), 1, "mono");
        }
        // The same time reference in both.
        let tr = |p: &PathBuf| { let b = std::fs::read(p).unwrap(); let k = b.windows(4).position(|w| w == b"bext").unwrap(); u64::from_le_bytes(b[k + 8 + 338..k + 8 + 346].try_into().unwrap()) };
        assert_eq!((tr(&f[0]), tr(&f[1])), (1000, 1000));
        // Interleaved is one stereo file; mono and 3 channels behave.
        let o2 = ExportOptions { split: false, ..o.clone() };
        let f2 = write_wavs(&dir, "Pair", &st, 48000.0, &o2, 0, "t", &mut used).unwrap();
        assert_eq!(f2.len(), 1);
        assert_eq!(u16::from_le_bytes([std::fs::read(&f2[0]).unwrap()[22], 0]), 2);
        let mono = write_wavs(&dir, "Solo", &st[..1], 48000.0, &o, 0, "t", &mut used).unwrap();
        assert_eq!(mono[0].file_name().unwrap(), "Solo.wav");
        let three = write_wavs(&dir, "Surround", &[st[0].clone(), st[1].clone(), st[0].clone()], 48000.0, &o, 0, "t", &mut used).unwrap();
        assert_eq!(three[2].file_name().unwrap(), "Surround_3.wav");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wav_24_bit_is_three_bytes_per_sample() {
        let w = encode_wav(&[vec![0.25]], 44100, 24);
        assert_eq!(w.len(), 44 + 3 + 1); // padded to an even length
        assert_eq!(&w[44..47], &0x200000i32.to_le_bytes()[..3]);
    }

    #[test]
    fn names_are_safe_and_unique() {
        assert_eq!(safe_name("a/b:c"), "a_b_c");
        assert_eq!(safe_name("  "), "untitled");
        let mut used = HashMap::new();
        let d = Path::new("x");
        assert_eq!(unique(d, "Kick", &mut used), Path::new("x/Kick.wav"));
        assert_eq!(unique(d, "kick", &mut used), Path::new("x/kick (2).wav"));
    }
}
