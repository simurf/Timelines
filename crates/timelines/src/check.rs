//! Checks on a session: whether its audio can be found and decoded and fits the clips that use
//! it ([`media_check`]), and a clip-by-clip comparison of two sessions ([`compare`]).

use std::collections::BTreeMap;

use crate::audio;
use crate::model::Essence;
use crate::session::{Clip, Session};

/// Spare audio before and after a clip in its source file, in seconds: (head, tail). The tail is
/// None when the length of the file is not known. None when the clip has no audio file.
pub fn handles_of(s: &Session, c: &Clip) -> Option<(f64, Option<f64>)> {
    let src = c.sources.iter().flatten().next()?;
    let f = &s.files[src.file];
    let tail = (f.rate > 0.0 && f.length > 0).then(|| f.length as f64 / f.rate - (c.offset + c.len));
    Some((c.offset, tail))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Problem,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    pub what: String,
}

#[derive(Debug, Clone)]
pub struct MediaRow {
    pub name: String,
    /// "embedded", "external", "AAF stream" or "offline".
    pub kind: &'static str,
    pub rate: f64,
    pub channels: u16,
    pub bits: u16,
    pub seconds: f64,
    pub used_by: usize,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Default)]
pub struct MediaReport {
    pub rows: Vec<MediaRow>,
    /// Problems that belong to clips rather than to one file.
    pub clip_findings: Vec<Finding>,
}

impl MediaReport {
    pub fn problems(&self) -> usize {
        self.count(Severity::Problem)
    }
    pub fn warnings(&self) -> usize {
        self.count(Severity::Warning)
    }
    fn count(&self, s: Severity) -> usize {
        self.rows.iter().flat_map(|r| &r.findings).chain(&self.clip_findings).filter(|f| f.severity == s).count()
    }
    pub fn is_clean(&self) -> bool {
        self.problems() == 0 && self.warnings() == 0
    }
    /// Plain text, one line per finding.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for r in &self.rows {
            s += &format!("{} [{}] {:.0} Hz, {} ch, {} bit, {:.2} s, used by {} clip{}\n", r.name, r.kind, r.rate, r.channels, r.bits, r.seconds, r.used_by, if r.used_by == 1 { "" } else { "s" });
            for f in &r.findings {
                s += &format!("    {:?}: {}\n", f.severity, f.what);
            }
        }
        for f in &self.clip_findings {
            s += &format!("{:?}: {}\n", f.severity, f.what);
        }
        s += &format!("{} file{}, {} problem{}, {} warning{}\n", self.rows.len(), if self.rows.len() == 1 { "" } else { "s" }, self.problems(), if self.problems() == 1 { "" } else { "s" }, self.warnings(), if self.warnings() == 1 { "" } else { "s" });
        s
    }
}

/// Looks at every audio file the session uses: is it there, does it decode, do the sample
/// rate and length agree with the file's description, and do the clips fit inside it.
/// With `decode` false only the descriptions are checked (fast; no audio is read).
pub fn media_check(s: &Session, decode: bool) -> MediaReport {
    let mut rep = MediaReport::default();
    let mut users = vec![0usize; s.files.len()];
    let mut longest = vec![0.0f64; s.files.len()]; // furthest source second any clip needs
    for t in &s.tracks {
        for c in &t.clips {
            for src in c.sources.iter().flatten() {
                users[src.file] += 1;
                longest[src.file] = longest[src.file].max(c.offset + c.len);
            }
        }
    }
    for (i, f) in s.files.iter().enumerate() {
        let kind = match &f.essence {
            Essence::Embedded { .. } | Essence::Memory { .. } => "embedded",
            Essence::External { .. } => "external",
            Essence::AafStream { .. } => "AAF stream",
            Essence::Missing => "offline",
        };
        let mut row = MediaRow { name: f.name.clone(), kind, rate: f.rate, channels: f.channels, bits: f.bits, seconds: if f.rate > 0.0 { f.length as f64 / f.rate } else { 0.0 }, used_by: users[i], findings: Vec::new() };
        let mut found: Vec<Finding> = Vec::new();
        let mut add = |severity, what: String| found.push(Finding { severity, what });
        match &f.essence {
            Essence::Missing => {
                let wanted = f.locator.as_deref().map(|l| format!(" (the file says: {l})")).unwrap_or_default();
                add(Severity::Problem, format!("audio is offline{wanted}"));
            }
            Essence::External { url } => {
                let p = crate::omf::url_to_path(url).unwrap_or_else(|| std::path::PathBuf::from(url));
                if !p.exists() {
                    add(Severity::Problem, format!("linked file not found at {}", p.display()));
                }
            }
            _ => {}
        }
        let found_problem = matches!(f.essence, Essence::Missing) || matches!(&f.essence, Essence::External { url } if !crate::omf::url_to_path(url).unwrap_or_else(|| std::path::PathBuf::from(url)).exists());
        if users[i] == 0 {
            add(Severity::Info, "no clip uses this file".into());
        }
        if f.is_online() && (decode || matches!(f.essence, Essence::External { .. })) && !found_problem {
            match audio::load(f) {
                Err(e) => add(Severity::Problem, format!("cannot be decoded: {e}")),
                Ok(p) => {
                    if f.rate > 0.0 && (p.rate - f.rate).abs() > 0.5 {
                        add(Severity::Warning, format!("sample rate is {:.0} Hz in the audio but {:.0} Hz in the description", p.rate, f.rate));
                    }
                    if f.channels > 0 && p.channels.len() != f.channels as usize {
                        add(Severity::Warning, format!("{} channel(s) in the audio but {} in the description", p.channels.len(), f.channels));
                    }
                    let secs = p.frames() as f64 / p.rate.max(1.0);
                    if f.length > 0 && f.rate > 0.0 && (secs - f.length as f64 / f.rate).abs() > 0.01 {
                        add(Severity::Warning, format!("audio is {:.3} s long but the description says {:.3} s", secs, f.length as f64 / f.rate));
                    }
                    if longest[i] > secs + 0.001 {
                        add(Severity::Problem, format!("a clip needs audio up to {:.3} s but the file is only {:.3} s long", longest[i], secs));
                    }
                }
            }
        } else if f.is_online() && f.rate > 0.0 && longest[i] > row.seconds + 0.001 && row.seconds > 0.0 {
            add(Severity::Problem, format!("a clip needs audio up to {:.3} s but the file is only {:.3} s long", longest[i], row.seconds));
        }
        drop(add);
        row.findings = found;
        rep.rows.push(row);
    }
    let rates: BTreeMap<i64, usize> = s.files.iter().filter(|f| f.is_online()).fold(BTreeMap::new(), |mut m, f| {
        *m.entry(f.rate.round() as i64).or_insert(0) += 1;
        m
    });
    if rates.len() > 1 {
        let list: Vec<String> = rates.iter().map(|(r, n)| format!("{r} Hz x{n}")).collect();
        rep.clip_findings.push(Finding { severity: Severity::Warning, what: format!("the audio files use different sample rates ({})", list.join(", ")) });
    }
    for t in &s.tracks {
        for (i, c) in t.clips.iter().enumerate() {
            if c.sources.iter().all(|x| x.is_none()) {
                rep.clip_findings.push(Finding { severity: Severity::Problem, what: format!("{} clip {} \"{}\" has no audio file", t.name, i + 1, c.name) });
            }
            if c.sources.len() > 1 && c.sources.iter().any(|x| x.is_none()) && c.sources.iter().any(|x| x.is_some()) {
                rep.clip_findings.push(Finding { severity: Severity::Warning, what: format!("{} clip {} \"{}\" is missing audio for some of its channels", t.name, i + 1, c.name) });
            }
        }
    }
    delivery_notes(s, &mut rep);
    rep
}

/// Things that commonly go wrong when a Premiere OMF/AAF reaches a DAW: audio that is not 48 kHz
/// 16 or 24 bit, nested sequences (which are only flattened here, not in the file), clips with no
/// handles, and text that did not decode cleanly (AAF stores text as 16-bit UCS-2/UTF-16).
fn delivery_notes(s: &Session, rep: &mut MediaReport) {
    let mut note = |severity, what: String| rep.clip_findings.push(Finding { severity, what });
    let odd_rate: Vec<String> = s.files.iter().filter(|f| f.is_online() && f.rate > 0.0 && (f.rate - 48000.0).abs() > 0.5).map(|f| format!("{} ({:.0} Hz)", f.name, f.rate)).collect();
    if !odd_rate.is_empty() {
        note(Severity::Warning, format!("{} audio file(s) are not 48 kHz; for a 48 kHz session recreate the media at 48 kHz: {}", odd_rate.len(), odd_rate.iter().take(5).cloned().collect::<Vec<_>>().join(", ")));
    }
    let odd_bits: Vec<String> = s.files.iter().filter(|f| f.is_online() && f.bits > 0 && !matches!(f.bits, 16 | 24)).map(|f| format!("{} ({} bit)", f.name, f.bits)).collect();
    if !odd_bits.is_empty() {
        note(Severity::Warning, format!("{} audio file(s) are not 16 or 24 bit: {}", odd_bits.len(), odd_bits.iter().take(5).cloned().collect::<Vec<_>>().join(", ")));
    }
    if s.nested > 0 {
        note(Severity::Warning, format!("{} clip(s) are nested sequences (nested, merged or multicam clips). They are shown flattened here; flatten and decompile them in the editor before exporting, or the DAW may get the wrong audio on the wrong tracks", s.nested));
    }
    // Handles: spare source audio before and after each clip.
    let (mut total, mut no_head, mut no_tail, mut known_tail) = (0usize, 0usize, 0usize, 0usize);
    for t in &s.tracks {
        for c in &t.clips {
            if let Some((h, tail)) = handles_of(s, c) {
                total += 1;
                if h < 0.001 {
                    no_head += 1;
                }
                if let Some(tl) = tail {
                    known_tail += 1;
                    if tl < 0.001 {
                        no_tail += 1;
                    }
                }
            }
        }
    }
    if total > 0 && (no_head > 0 || no_tail > 0) {
        note(Severity::Info, format!("handles: {no_head} of {total} clips have none at the start{}; clips without handles cannot be extended or crossfaded in the DAW (export with handles if that is needed)", if known_tail > 0 { format!(", {no_tail} of {known_tail} none at the end") } else { String::new() }));
    }
    // Text that did not decode cleanly.
    let bad = |x: &str| x.chars().any(|c| c == '\u{fffd}' || (c.is_control() && c != '\t'));
    let mut names: Vec<&str> = s.tracks.iter().map(|t| t.name.as_str()).chain(s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.name.as_str()))).chain(s.files.iter().map(|f| f.name.as_str())).filter(|x| bad(x)).collect();
    names.dedup();
    if !names.is_empty() {
        note(Severity::Warning, format!("{} name(s) contain characters that did not decode cleanly (text encoding), e.g. {:?}", names.len(), names[0]));
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Difference {
    /// Track name (from the first session), or empty for whole-session differences.
    pub track: String,
    /// 1-based clip number within the track, 0 when the difference is not about one clip.
    pub clip: usize,
    pub what: String,
    pub a: String,
    pub b: String,
}

#[derive(Debug, Clone, Default)]
pub struct Comparison {
    pub diffs: Vec<Difference>,
    pub tracks: (usize, usize),
    pub clips: (usize, usize),
}

impl Comparison {
    pub fn is_same(&self) -> bool {
        self.diffs.is_empty()
    }
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for d in &self.diffs {
            let at = match (d.track.is_empty(), d.clip) {
                (true, _) => String::new(),
                (false, 0) => format!("{}: ", d.track),
                (false, n) => format!("{} clip {}: ", d.track, n),
            };
            s += &format!("{at}{} ({} / {})\n", d.what, d.a, d.b);
        }
        s += &if self.is_same() { "No differences found.\n".to_string() } else { format!("{} difference{}.\n", self.diffs.len(), if self.diffs.len() == 1 { "" } else { "s" }) };
        s
    }
    pub fn to_csv(&self) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut s = String::from("Track,Clip,Difference,First file,Second file\n");
        for d in &self.diffs {
            s += &format!("{},{},{},{},{}\n", q(&d.track), if d.clip == 0 { String::new() } else { d.clip.to_string() }, q(&d.what), q(&d.a), q(&d.b));
        }
        s
    }
}

fn mean_gain_db(c: &Clip) -> f64 {
    let g: f64 = c.gains.iter().map(|e| e.at(c.start + c.len * 0.5)).product();
    20.0 * g.max(1e-9).log10()
}

fn secs(x: f64) -> String {
    format!("{x:.4} s")
}

/// Compares two sessions track by track and clip by clip (in timeline order). `tol` is the
/// largest difference in seconds, for positions and lengths, that still counts as the same.
pub fn compare(a: &Session, b: &Session, tol: f64) -> Comparison {
    let mut c = Comparison { tracks: (a.tracks.len(), b.tracks.len()), clips: (a.tracks.iter().map(|t| t.clips.len()).sum(), b.tracks.iter().map(|t| t.clips.len()).sum()), ..Default::default() };
    let mut d = |track: &str, clip: usize, what: &str, x: String, y: String| c.diffs.push(Difference { track: track.into(), clip, what: what.into(), a: x, b: y });
    match (&a.timecode, &b.timecode) {
        (Some(x), Some(y)) => {
            if x.frames != y.frames || x.fps != y.fps || x.drop != y.drop {
                let f = |t: &crate::session::TimecodeStart| format!("{} frames at {}{}", t.frames, t.fps, if t.drop { " DF" } else { "" });
                d("", 0, "start timecode differs", f(x), f(y));
            }
        }
        (None, None) => {}
        (x, y) => d("", 0, "timecode present in only one file", if x.is_some() { "yes" } else { "no" }.into(), if y.is_some() { "yes" } else { "no" }.into()),
    }
    if a.tracks.len() != b.tracks.len() {
        d("", 0, "number of tracks differs", a.tracks.len().to_string(), b.tracks.len().to_string());
    }
    for (ti, (ta, tb)) in a.tracks.iter().zip(&b.tracks).enumerate() {
        if ta.name != tb.name {
            d(&ta.name, 0, &format!("track {} has a different name", ti + 1), ta.name.clone(), tb.name.clone());
        }
        if ta.channels != tb.channels {
            d(&ta.name, 0, "different channel count", ta.channels.to_string(), tb.channels.to_string());
        }
        if ta.clips.len() != tb.clips.len() {
            d(&ta.name, 0, "different number of clips", ta.clips.len().to_string(), tb.clips.len().to_string());
        }
        for (ci, (x, y)) in ta.clips.iter().zip(&tb.clips).enumerate() {
            let n = ci + 1;
            if (x.start - y.start).abs() > tol {
                d(&ta.name, n, "starts at a different time", secs(x.start), secs(y.start));
            }
            if (x.len - y.len).abs() > tol {
                d(&ta.name, n, "different length", secs(x.len), secs(y.len));
            }
            if (x.offset - y.offset).abs() > tol {
                d(&ta.name, n, "different source offset", secs(x.offset), secs(y.offset));
            }
            if (mean_gain_db(x) - mean_gain_db(y)).abs() > 0.05 {
                d(&ta.name, n, "different clip gain", format!("{:+.2} dB", mean_gain_db(x)), format!("{:+.2} dB", mean_gain_db(y)));
            }
            if (x.fade_in - y.fade_in).abs() > tol {
                d(&ta.name, n, "different fade in", secs(x.fade_in), secs(y.fade_in));
            }
            if (x.fade_out - y.fade_out).abs() > tol {
                d(&ta.name, n, "different fade out", secs(x.fade_out), secs(y.fade_out));
            }
            if x.name != y.name {
                d(&ta.name, n, "different clip name", x.name.clone(), y.name.clone());
            }
            let off = |s: &Session, c: &Clip| c.sources.iter().all(|z| z.map(|z| !s.files[z.file].is_online()).unwrap_or(true));
            if off(a, x) != off(b, y) {
                d(&ta.name, n, "audio online in only one file", if off(a, x) { "offline" } else { "online" }.into(), if off(b, y) { "offline" } else { "online" }.into());
            }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Clip, Session, Track};

    fn clip(start: f64, len: f64) -> Clip {
        Clip { name: "c".into(), start, len, offset: 0.0, sources: vec![None], gains: vec![], fade_in: 0.0, fade_out: 0.0 }
    }
    fn session(clips: Vec<Clip>) -> Session {
        Session { name: "s".into(), tracks: vec![Track { name: "T".into(), channels: 1, clips, automation: vec![] }], ..Default::default() }
    }

    #[test]
    fn identical_sessions_have_no_differences() {
        let a = session(vec![clip(0.0, 1.0), clip(2.0, 1.0)]);
        assert!(compare(&a, &a.clone(), 0.001).is_same());
    }

    #[test]
    fn moved_and_missing_clips_are_reported() {
        let a = session(vec![clip(0.0, 1.0), clip(2.0, 1.0)]);
        let b = session(vec![clip(0.5, 1.0)]);
        let c = compare(&a, &b, 0.001);
        assert!(c.diffs.iter().any(|d| d.what.contains("different number of clips")));
        assert!(c.diffs.iter().any(|d| d.what.contains("starts at a different time") && d.clip == 1));
        assert!(c.to_csv().lines().count() > 2);
    }

    #[test]
    fn delivery_notes_flag_rate_and_nesting() {
        use crate::model::{AudioContainer, Essence};
        use crate::session::MediaFile;
        let mut s = session(vec![clip(0.0, 1.0)]);
        s.nested = 2;
        s.files.push(MediaFile { name: "a".into(), locator: None, essence: Essence::External { url: "/nonexistent.wav".into() }, container: AudioContainer::Wave, rate: 44100.0, channels: 1, bits: 16, length: 44100 });
        let r = media_check(&s, false);
        let text = r.to_text();
        assert!(text.contains("not 48 kHz"), "{text}");
        assert!(text.contains("nested sequences"), "{text}");
    }

    #[test]
    fn handles_are_the_spare_audio_around_a_clip() {
        use crate::model::{AudioContainer, Essence};
        use crate::session::{MediaFile, Source};
        let mut s = session(vec![clip(5.0, 1.0)]);
        s.files.push(MediaFile { name: "a".into(), locator: None, essence: Essence::Missing, container: AudioContainer::Wave, rate: 48000.0, channels: 1, bits: 24, length: 48000 * 4 });
        s.tracks[0].clips[0].offset = 1.0;
        s.tracks[0].clips[0].sources = vec![Some(Source { file: 0, channel: 0 })];
        let (h, t) = handles_of(&s, &s.tracks[0].clips[0]).unwrap();
        assert_eq!(h, 1.0);
        assert_eq!(t, Some(2.0));
    }

    #[test]
    fn clips_without_audio_are_problems() {
        let r = media_check(&session(vec![clip(0.0, 1.0)]), true);
        assert_eq!(r.problems(), 1);
        assert!(!r.is_clean());
    }
}
