//! A flat, playable view of one composition: tracks of clips placed in seconds, each clip
//! pointing at channels of decoded audio files, with gain envelopes and fades.
//!
//! The mob chain (composition -> master -> file source) is resolved here, so a player or a
//! viewer only has to deal with "play this file channel from this offset at this time".

use std::collections::HashMap;

use crate::model::*;

/// A gain that applies over a span of the timeline (clip gain or track volume automation).
#[derive(Debug, Clone)]
pub struct Envelope {
    pub start: f64,
    pub len: f64,
    pub level: Level,
}

impl Envelope {
    /// Linear gain at timeline time `t` (seconds).
    pub fn at(&self, t: f64) -> f64 {
        let x = if self.len > 0.0 { ((t - self.start) / self.len).clamp(0.0, 1.0) } else { 0.0 };
        level_at(&self.level, x)
    }
    pub fn is_varying(&self) -> bool {
        matches!(self.level, Level::Varying { .. })
    }
}

/// Value of a level at a position 0..1 within its segment.
pub fn level_at(l: &Level, x: f64) -> f64 {
    match l {
        Level::Constant(r) => r.as_f64(),
        Level::Varying { interp, points } => {
            if points.is_empty() {
                return 1.0;
            }
            if x <= points[0].time.as_f64() {
                return points[0].value.as_f64();
            }
            for w in points.windows(2) {
                let (t0, t1) = (w[0].time.as_f64(), w[1].time.as_f64());
                if x >= t0 && x <= t1 {
                    let (v0, v1) = (w[0].value.as_f64(), w[1].value.as_f64());
                    if *interp == Interp::Constant || t1 <= t0 {
                        return v0;
                    }
                    let f = (x - t0) / (t1 - t0);
                    return v0 + f * (v1 - v0);
                }
            }
            points.last().unwrap().value.as_f64()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Source {
    /// Index into [`Session::files`].
    pub file: usize,
    pub channel: u16,
}

#[derive(Debug, Clone)]
pub struct Clip {
    pub name: String,
    /// Timeline position and length, in seconds.
    pub start: f64,
    pub len: f64,
    /// Where in the source audio the clip begins, in seconds.
    pub offset: f64,
    /// One source per channel of the track (None: offline).
    pub sources: Vec<Option<Source>>,
    /// Clip gain envelopes, applied in addition to the track's automation.
    pub gains: Vec<Envelope>,
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Clip {
    pub fn end(&self) -> f64 {
        self.start + self.len
    }
    /// Combined clip gain and fade at timeline time `t`.
    pub fn gain_at(&self, t: f64) -> f64 {
        let mut g: f64 = self.gains.iter().map(|e| e.at(t)).product();
        if self.fade_in > 0.0 && t < self.start + self.fade_in {
            g *= ((t - self.start) / self.fade_in).clamp(0.0, 1.0);
        }
        if self.fade_out > 0.0 && t > self.end() - self.fade_out {
            g *= ((self.end() - t) / self.fade_out).clamp(0.0, 1.0);
        }
        g
    }
}

#[derive(Debug, Clone)]
pub struct Track {
    pub name: String,
    pub channels: usize,
    pub clips: Vec<Clip>,
    /// Volume automation over the whole track (or long spans of it).
    pub automation: Vec<Envelope>,
}

impl Track {
    pub fn automation_at(&self, t: f64) -> f64 {
        self.automation.iter().filter(|e| t >= e.start && t <= e.start + e.len).map(|e| e.at(t)).product()
    }
}

#[derive(Debug, Clone)]
pub struct MediaFile {
    pub name: String,
    /// Where the source says the file is (URL or path), used to relink missing audio.
    pub locator: Option<String>,
    pub essence: Essence,
    pub container: AudioContainer,
    pub rate: f64,
    pub channels: u16,
    pub bits: u16,
    pub length: i64,
}

impl MediaFile {
    pub fn is_online(&self) -> bool {
        !matches!(self.essence, Essence::Missing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimecodeStart {
    /// Frames since midnight at the nominal rate.
    pub frames: i64,
    pub fps: u16,
    pub drop: bool,
    /// Edit rate of the timecode track (e.g. 30000/1001 for 29.97).
    pub rate: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    pub name: String,
    pub tracks: Vec<Track>,
    pub files: Vec<MediaFile>,
    pub timecode: Option<TimecodeStart>,
    pub duration: f64,
    pub warnings: Vec<String>,
    /// How many clips are nested sequences that were flattened into this session.
    pub nested: usize,
}

/// The compositions in a project that can be viewed: ones no other composition uses first
/// (the edit itself), then nested or sub-sequences.
pub fn compositions(p: &Project) -> Vec<(usize, String)> {
    fn refs(seg: &Segment, out: &mut std::collections::HashSet<MobId>) {
        match seg {
            Segment::SourceClip { mob, .. } => {
                out.insert(*mob);
            }
            Segment::Sequence { items, .. } => items.iter().for_each(|s| refs(s, out)),
            Segment::Channels { inputs, .. } => inputs.iter().for_each(|s| refs(s, out)),
            Segment::Gain { input, .. } => refs(input, out),
            _ => {}
        }
    }
    let mut used = std::collections::HashSet::new();
    for m in p.mobs.iter().filter(|m| matches!(m.kind, MobKind::Composition)) {
        m.slots.iter().for_each(|s| refs(&s.segment, &mut used));
    }
    let mut out: Vec<(usize, String, bool)> = p
        .mobs
        .iter()
        .enumerate()
        .filter(|(_, m)| matches!(m.kind, MobKind::Composition))
        .filter(|(_, m)| m.slots.iter().any(|s| s.segment.kind() == MediaKind::Sound))
        .map(|(i, m)| (i, m.name.clone().unwrap_or_else(|| format!("Sequence {}", i + 1)), used.contains(&m.id)))
        .collect();
    out.sort_by_key(|c| c.2);
    out.into_iter().map(|(i, n, _)| (i, n)).collect()
}

struct Builder<'a> {
    p: &'a Project,
    mobs: HashMap<MobId, usize>,
    files: HashMap<MobId, usize>,
    out_files: Vec<MediaFile>,
    warnings: Vec<String>,
    nested: usize,
}

struct Transition {
    start: f64,
    len: f64,
}

#[derive(Default)]
struct TrackBuild {
    clips: Vec<Clip>,
    automation: Vec<Envelope>,
    transitions: Vec<Transition>,
}

impl<'a> Builder<'a> {
    fn file_index(&mut self, mob: &Mob) -> usize {
        if let Some(&i) = self.files.get(&mob.id) {
            return i;
        }
        let MobKind::File { descriptor, essence, locator } = &mob.kind else { unreachable!() };
        let i = self.out_files.len();
        let mut rate = descriptor.sample_rate.as_f64();
        if rate <= 0.0 {
            rate = 48000.0;
        }
        self.out_files.push(MediaFile {
            name: mob.name.clone().unwrap_or_else(|| format!("Audio file {}", i + 1)),
            locator: locator.clone(),
            essence: essence.clone(),
            container: descriptor.container,
            rate,
            channels: descriptor.channels.max(1),
            bits: descriptor.bits,
            length: descriptor.length,
        });
        self.files.insert(mob.id, i);
        i
    }

    /// Follows a reference to `slot_id` of mob `id` at `t` seconds into that slot, down to an
    /// audio file. Returns the source, the file name of the master clip, and the time in the file.
    fn resolve(&mut self, id: MobId, slot_id: u32, t: f64, depth: usize) -> Option<(Source, f64)> {
        if depth > 16 || id.is_zero() {
            return None;
        }
        let mob = &self.p.mobs[*self.mobs.get(&id)?];
        if let MobKind::File { descriptor, .. } = &mob.kind {
            let n = descriptor.channels.max(1);
            let pos = mob.slots.iter().position(|s| s.id == slot_id).unwrap_or(0) as u16;
            let channel = if mob.slots.len() as u16 >= n { pos.min(n - 1) } else { (slot_id.saturating_sub(1) as u16).min(n - 1) };
            let origin = mob.slots.iter().find(|s| s.id == slot_id).map(|s| s.origin as f64 / s.edit_rate.as_f64().max(1e-9)).unwrap_or(0.0);
            let file = self.file_index(mob);
            return Some((Source { file, channel }, t + origin));
        }
        let slot = mob.slots.iter().find(|s| s.id == slot_id).or_else(|| mob.slots.first())?;
        let rate = slot.edit_rate.as_f64().max(1e-9);
        let (seg, local) = leaf_at(&slot.segment, t * rate)?;
        if let Segment::SourceClip { start, mob, slot, .. } = seg {
            let (m, s) = (*mob, *slot);
            return self.resolve(m, s, *start as f64 / rate + local / rate, depth + 1);
        }
        None
    }

    fn walk(&mut self, seg: &Segment, pos: f64, rate: f64, gains: &[Envelope], tb: &mut TrackBuild, channels: &mut usize, depth: usize) {
        if depth > 32 {
            return;
        }
        let len = seg.length() as f64 / rate;
        match seg {
            Segment::Sequence { items, .. } => {
                let mut cur = pos;
                for it in items {
                    if let Segment::Transition { length, .. } = it {
                        let l = *length as f64 / rate;
                        cur -= l;
                        tb.transitions.push(Transition { start: cur, len: l });
                        continue;
                    }
                    self.walk(it, cur, rate, gains, tb, channels, depth + 1);
                    cur += it.length() as f64 / rate;
                }
            }
            Segment::Gain { level, input, length } => {
                let env = Envelope { start: pos, len: *length as f64 / rate, level: level.clone() };
                // Gain over a sequence is track volume automation; over a clip it is clip gain.
                if matches!(**input, Segment::Sequence { .. }) {
                    tb.automation.push(env);
                    self.walk(input, pos, rate, gains, tb, channels, depth + 1);
                } else {
                    let mut g = gains.to_vec();
                    g.push(env);
                    self.walk(input, pos, rate, &g, tb, channels, depth + 1);
                }
            }
            Segment::SourceClip { start, mob, slot, fade_in, fade_out, length, .. } => {
                if *length <= 0 {
                    return;
                }
                let offset = *start as f64 / rate;
                // A clip of a nested sequence: place that sequence's clips here.
                if let Some(&mi) = self.mobs.get(mob) {
                    let m = &self.p.mobs[mi];
                    if matches!(m.kind, MobKind::Composition) {
                        self.nested += 1;
                        if let Some(s) = m.slots.iter().find(|s| s.id == *slot) {
                            let mut inner = TrackBuild::default();
                            let r = s.edit_rate.as_f64().max(1e-9);
                            self.walk(&s.segment.clone(), pos - offset, r, gains, &mut inner, channels, depth + 1);
                            apply_transitions(&mut inner);
                            for mut c in inner.clips {
                                let (a, b) = (c.start.max(pos), c.end().min(pos + len));
                                if b > a {
                                    c.offset += a - c.start;
                                    c.len = b - a;
                                    c.start = a;
                                    tb.clips.push(c);
                                }
                            }
                            tb.automation.extend(inner.automation);
                        }
                        return;
                    }
                }
                let (src, file_offset) = match self.resolve(*mob, *slot, offset, 0) {
                    Some((s, o)) => (Some(s), o),
                    None => (None, offset),
                };
                let name = self.clip_name(*mob, src);
                *channels = (*channels).max(1);
                tb.clips.push(Clip {
                    name,
                    start: pos,
                    len,
                    offset: file_offset,
                    sources: vec![src],
                    gains: gains.to_vec(),
                    fade_in: fade_in.map(|f| f.0 as f64 / rate).unwrap_or(0.0),
                    fade_out: fade_out.map(|f| f.0 as f64 / rate).unwrap_or(0.0),
                });
            }
            Segment::Channels { inputs, .. } => {
                let mut sources = Vec::new();
                let mut first: Option<Clip> = None;
                for i in inputs {
                    let mut tmp = TrackBuild::default();
                    let mut c = 1;
                    self.walk(i, pos, rate, gains, &mut tmp, &mut c, depth + 1);
                    let clip = tmp.clips.into_iter().next();
                    sources.push(clip.as_ref().and_then(|c| c.sources[0]));
                    if first.is_none() {
                        first = clip;
                    }
                }
                if let Some(mut c) = first {
                    *channels = (*channels).max(sources.len());
                    c.sources = sources;
                    tb.clips.push(c);
                }
            }
            Segment::Filler { .. } | Segment::Transition { .. } | Segment::Timecode { .. } => {}
        }
    }

    fn clip_name(&self, mob: MobId, src: Option<Source>) -> String {
        if let Some(n) = self.mobs.get(&mob).and_then(|&i| self.p.mobs[i].name.clone()) {
            return n;
        }
        src.map(|s| self.out_files[s.file].name.clone()).unwrap_or_else(|| "Offline clip".into())
    }
}

/// The source clip under edit-unit position `t` of a segment and the position within it.
fn leaf_at(seg: &Segment, t: f64) -> Option<(&Segment, f64)> {
    match seg {
        Segment::SourceClip { .. } => Some((seg, t)),
        Segment::Gain { input, .. } => leaf_at(input, t),
        Segment::Channels { inputs, .. } => inputs.first().and_then(|i| leaf_at(i, t)),
        Segment::Sequence { items, .. } => {
            let mut cur = 0.0;
            let mut last = None;
            for it in items {
                if let Segment::Transition { length, .. } = it {
                    cur -= *length as f64;
                    continue;
                }
                let l = it.length() as f64;
                if matches!(it, Segment::SourceClip { .. } | Segment::Gain { .. } | Segment::Sequence { .. }) {
                    if t >= cur && t < cur + l {
                        return leaf_at(it, t - cur);
                    }
                    last = Some((it, cur));
                }
                cur += l;
            }
            // Past the end (e.g. handles): use the last clip.
            last.and_then(|(it, c)| leaf_at(it, t - c))
        }
        _ => None,
    }
}

/// Turns transitions into fades on the clips that meet them.
fn apply_transitions(tb: &mut TrackBuild) {
    const EPS: f64 = 1e-6;
    for tr in &tb.transitions {
        let end = tr.start + tr.len;
        for c in &mut tb.clips {
            if (c.start - tr.start).abs() < EPS {
                c.fade_in = c.fade_in.max(tr.len);
            }
            if (c.end() - end).abs() < EPS {
                c.fade_out = c.fade_out.max(tr.len);
            }
        }
    }
}

impl Session {
    /// Builds the session for the composition at `mob_index` of the project.
    pub fn build(p: &Project, mob_index: usize) -> Session {
        let mut b = Builder {
            p,
            mobs: p.mobs.iter().enumerate().map(|(i, m)| (m.id, i)).collect(),
            files: HashMap::new(),
            out_files: Vec::new(),
            warnings: p.warnings.clone(),
            nested: 0,
        };
        let comp = &p.mobs[mob_index];
        let mut tracks = Vec::new();
        let mut timecode = None;
        for s in &comp.slots {
            let rate = s.edit_rate.as_f64().max(1e-9);
            match s.segment.kind() {
                MediaKind::Timecode => {
                    if timecode.is_none() {
                        timecode = find_tc(&s.segment).map(|t| TimecodeStart { rate, ..t });
                    }
                }
                MediaKind::Sound => {
                    let mut tb = TrackBuild::default();
                    let mut channels = 1;
                    // The slot origin is where the timeline's zero is within the slot.
                    let pos = if s.origin == 0 { 0.0 } else { -(s.origin as f64) / rate };
                    b.walk(&s.segment, pos, rate, &[], &mut tb, &mut channels, 0);
                    apply_transitions(&mut tb);
                    tb.clips.sort_by(|x, y| x.start.partial_cmp(&y.start).unwrap());
                    tracks.push(Track {
                        name: s.name.clone().unwrap_or_else(|| format!("Audio {}", tracks.len() + 1)),
                        channels,
                        clips: tb.clips,
                        automation: tb.automation,
                    });
                }
                _ => {}
            }
        }
        let duration = tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.end())).fold(0.0, f64::max);
        let offline = tracks.iter().flat_map(|t| &t.clips).filter(|c| c.sources.iter().all(|s| s.is_none())).count();
        if offline > 0 {
            b.warnings.push(format!("{offline} clips have no audio file in the source and stay silent"));
        }
        Session {
            name: comp.name.clone().unwrap_or_else(|| p.name.clone()),
            tracks,
            files: b.out_files,
            timecode,
            duration,
            warnings: b.warnings,
            nested: b.nested,
        }
    }

    /// Every clip as CSV rows: track, name, start, end, length, offset, gain, fades, file.
    pub fn clip_report(&self, tc: impl Fn(f64) -> String) -> String {
        let mut out = String::from("Track,Clip,Start TC,End TC,Start (s),Length (s),Source offset (s),Head handle (s),Tail handle (s),Clip gain (dB),Fade in (s),Fade out (s),Audio file,Status\n");
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        for t in &self.tracks {
            for c in &t.clips {
                let gain = if c.gains.iter().any(Envelope::is_varying) {
                    "envelope".to_string()
                } else {
                    let g: f64 = c.gains.iter().map(|e| e.at(c.start)).product();
                    format!("{:+.2}", 20.0 * g.max(1e-9).log10())
                };
                let (head, tail) = match crate::check::handles_of(self, c) {
                    Some((h, t)) => (format!("{h:.3}"), t.map(|t| format!("{t:.3}")).unwrap_or_default()),
                    None => (String::new(), String::new()),
                };
                let files: Vec<String> = c.sources.iter().flatten().map(|s| self.files[s.file].name.clone()).collect();
                let status = if c.sources.iter().all(|s| s.map(|s| self.files[s.file].is_online()).unwrap_or(false)) {
                    "online"
                } else {
                    "offline"
                };
                out += &format!(
                    "{},{},{},{},{:.6},{:.6},{:.6},{},{},{},{:.4},{:.4},{},{}\n",
                    q(&t.name),
                    q(&c.name),
                    tc(c.start),
                    tc(c.end()),
                    c.start,
                    c.len,
                    c.offset,
                    head,
                    tail,
                    gain,
                    c.fade_in,
                    c.fade_out,
                    q(&files.join(" + ")),
                    status
                );
            }
        }
        out
    }
}

fn find_tc(seg: &Segment) -> Option<TimecodeStart> {
    match seg {
        Segment::Timecode { start, fps, drop, .. } => Some(TimecodeStart { frames: *start, fps: *fps, drop: *drop, rate: *fps as f64 }),
        Segment::Sequence { items, .. } => items.iter().find_map(find_tc),
        _ => None,
    }
}
