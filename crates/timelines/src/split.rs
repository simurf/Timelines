//! Splits interleaved (stereo / multichannel) audio into mono, for DAWs that cannot read
//! interleaved files.
//!
//! Two things change:
//! * a track that carries a multichannel clip becomes one mono track per channel (the extra
//!   channels get extra tracks next to it), and
//! * every interleaved audio file becomes one mono WAV file per channel, and the clips that used
//!   a channel of it point at that mono file.

use std::collections::HashSet;
use std::sync::Arc;

use crate::audio;
use crate::export::{encode_wav, safe_name};
use crate::model::*;
use crate::session::MediaFile;
use crate::Error;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SplitStats {
    /// Tracks added for the extra channels.
    pub tracks_added: usize,
    /// Interleaved files that were replaced by mono files.
    pub files_split: usize,
    /// Mono files created.
    pub files_made: usize,
}

/// The suffix of channel `i` out of `n`: L and R for stereo, 1, 2, 3 ... otherwise.
pub fn channel_suffix(n: usize, i: usize) -> String {
    match (n, i) {
        (2, 0) => "L".into(),
        (2, 1) => "R".into(),
        _ => (i + 1).to_string(),
    }
}

fn width(seg: &Segment) -> usize {
    match seg {
        Segment::Channels { inputs, .. } => inputs.len().max(1),
        Segment::Sequence { items, .. } => items.iter().map(width).max().unwrap_or(1),
        Segment::Gain { input, .. } => width(input),
        _ => 1,
    }
}

/// Channel `c` of `seg` as a mono segment of the same length.
fn pick(seg: &Segment, c: usize) -> Segment {
    match seg {
        Segment::Channels { inputs, length } => match inputs.get(c) {
            Some(s) => s.clone(),
            None => Segment::Filler { kind: MediaKind::Sound, length: *length },
        },
        Segment::Sequence { kind, length, items } => Segment::Sequence { kind: *kind, length: *length, items: items.iter().map(|i| pick(i, c)).collect() },
        Segment::Gain { length, level, input } => Segment::Gain { length: *length, level: level.clone(), input: Box::new(pick(input, c)) },
        other => other.clone(),
    }
}

fn split_tracks(p: &mut Project) -> usize {
    let mut added = 0;
    for m in &mut p.mobs {
        if !matches!(m.kind, MobKind::Composition) {
            continue;
        }
        let mut next_id = m.slots.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let mut out = Vec::with_capacity(m.slots.len());
        for s in std::mem::take(&mut m.slots) {
            let n = if s.segment.kind() == MediaKind::Sound { width(&s.segment) } else { 1 };
            if n < 2 {
                out.push(s);
                continue;
            }
            let base = s.name.clone().filter(|b| !b.is_empty()).unwrap_or_else(|| format!("Track {}", s.id));
            for c in 0..n {
                let mut t = s.clone();
                t.segment = pick(&s.segment, c);
                t.name = Some(format!("{base} {}", channel_suffix(n, c)));
                if c > 0 {
                    t.id = next_id;
                    next_id += 1;
                    added += 1;
                }
                out.push(t);
            }
        }
        m.slots = out;
    }
    added
}

fn retarget(seg: &mut Segment, f: &mut dyn FnMut(&mut MobId, &mut u32)) {
    match seg {
        Segment::SourceClip { mob, slot, .. } => f(mob, slot),
        Segment::Sequence { items, .. } => items.iter_mut().for_each(|i| retarget(i, f)),
        Segment::Gain { input, .. } => retarget(input, f),
        Segment::Channels { inputs, .. } => inputs.iter_mut().for_each(|i| retarget(i, f)),
        _ => {}
    }
}

/// Which channel of a file mob a reference to `slot_id` means (same rule the session uses).
fn channel_of(m: &Mob, n: u16, slot_id: u32) -> u16 {
    let pos = m.slots.iter().position(|s| s.id == slot_id).unwrap_or(0) as u16;
    if m.slots.len() as u16 >= n { pos.min(n - 1) } else { (slot_id.saturating_sub(1) as u16).min(n - 1) }
}

fn fresh_id(from: &MobId, taken: &mut HashSet<MobId>) -> MobId {
    let mut id = *from;
    loop {
        // Change the last four bytes (the unique part of the ids this app writes).
        let mut v = u32::from_be_bytes([id.0[28], id.0[29], id.0[30], id.0[31]]);
        v = v.wrapping_add(0x9e37_79b9).wrapping_add(1);
        id.0[28..32].copy_from_slice(&v.to_be_bytes());
        if taken.insert(id) {
            return id;
        }
    }
}

/// Production metadata chunks of a WAVE file (Broadcast WAV `bext`, `iXML`), to be kept on the
/// mono files made from it.
fn metadata_chunks(b: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = Vec::new();
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return out;
    }
    let mut i = 12;
    while i + 8 <= b.len() {
        let id: [u8; 4] = b[i..i + 4].try_into().unwrap();
        let n = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        let end = (i + 8 + n).min(b.len());
        if &id == b"bext" || &id == b"iXML" {
            out.push((id, b[i + 8..end].to_vec()));
        }
        i = i + 8 + n + (n & 1);
    }
    out
}

/// Channel names from the `TRACK_LIST` of an iXML chunk (`<TRACK><INTERLEAVE_INDEX>1</..><NAME>Boom</..>`).
fn ixml_channel_names(chunks: &[([u8; 4], Vec<u8>)], n: usize) -> Vec<Option<String>> {
    let mut names = vec![None; n];
    let Some((_, d)) = chunks.iter().find(|(id, _)| id == b"iXML") else { return names };
    let text = String::from_utf8_lossy(d);
    let tag = |s: &str, t: &str| -> Option<String> {
        let a = s.find(&format!("<{t}>"))? + t.len() + 2;
        let b = s[a..].find(&format!("</{t}>"))? + a;
        Some(s[a..b].trim().to_string())
    };
    for part in text.split("<TRACK>").skip(1) {
        let part = part.split("</TRACK>").next().unwrap_or(part);
        let idx = tag(part, "INTERLEAVE_INDEX").and_then(|v| v.parse::<usize>().ok());
        let name = tag(part, "NAME").filter(|v| !v.is_empty());
        if let (Some(i), Some(name)) = (idx, name) {
            if (1..=n).contains(&i) {
                names[i - 1] = Some(name);
            }
        }
    }
    names
}

/// Appends chunks after the data chunk of a WAVE file made by `encode_wav`.
fn add_chunks(wav: &mut Vec<u8>, chunks: &[([u8; 4], Vec<u8>)]) {
    if wav.len() & 1 == 1 {
        wav.push(0);
    }
    for (id, d) in chunks {
        wav.extend_from_slice(id);
        wav.extend_from_slice(&(d.len() as u32).to_le_bytes());
        wav.extend_from_slice(d);
        if d.len() & 1 == 1 {
            wav.push(0);
        }
    }
    let riff = (wav.len() - 8) as u32;
    wav[4..8].copy_from_slice(&riff.to_le_bytes());
}

fn split_files(p: &mut Project) -> (usize, usize) {
    let mut taken: HashSet<MobId> = p.mobs.iter().map(|m| m.id).collect();
    let mut made: Vec<Mob> = Vec::new();
    // (file mob id) -> (channel count, source mob slots, new ids per channel)
    let mut map: Vec<(MobId, u16, Mob, Vec<MobId>)> = Vec::new();
    let mut warnings = Vec::new();
    let mut split = 0;
    for m in &mut p.mobs {
        let MobKind::File { descriptor, essence, locator } = &m.kind else { continue };
        if descriptor.channels < 2 || matches!(essence, Essence::Missing) {
            continue;
        }
        let name = m.name.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "Audio".into());
        let hint = MediaFile {
            name: name.clone(),
            locator: locator.clone(),
            essence: essence.clone(),
            container: descriptor.container,
            rate: descriptor.sample_rate.as_f64(),
            channels: descriptor.channels,
            bits: descriptor.bits,
            length: descriptor.length,
        };
        let pcm = match audio::load(&hint) {
            Ok(p) if p.channels.len() >= 2 => p,
            Ok(_) => continue,
            Err(e) => {
                warnings.push(format!("{name}: could not be split into mono ({e}); it stays interleaved"));
                continue;
            }
        };
        let n = pcm.channels.len();
        let chunks = audio::essence_bytes(essence).map(|b| metadata_chunks(&b)).unwrap_or_default();
        let labels = ixml_channel_names(&chunks, n);
        let bits = if matches!(descriptor.bits, 16 | 24 | 32) { descriptor.bits } else { 24 };
        let rate = pcm.rate.round().max(1.0) as u32;
        let mut ids = Vec::new();
        for (c, samples) in pcm.channels.iter().enumerate() {
            let c_idx = c;
            let mut wav = encode_wav(std::slice::from_ref(samples), rate, bits);
            let header = wav[..44.min(wav.len())].to_vec();
            add_chunks(&mut wav, &chunks);
            let mut slot = m
                .slots
                .get(c.min(m.slots.len().saturating_sub(1)))
                .cloned()
                .unwrap_or(Slot { id: 1, name: None, edit_rate: descriptor.sample_rate, origin: 0, physical_track: Some(1), segment: Segment::Filler { kind: MediaKind::Sound, length: descriptor.length } });
            slot.id = 1;
            slot.physical_track = Some(1);
            slot.name = None;
            let id = fresh_id(&m.id, &mut taken);
            ids.push(id);
            made.push(Mob {
                id,
                name: Some(format!("{}_{}", safe_name(&name), channel_suffix(n, c))),
                kind: MobKind::File {
                    descriptor: AudioDescriptor {
                        container: AudioContainer::Wave,
                        summary: header,
                        sample_rate: Rational::new(rate as i32, 1),
                        length: samples.len() as i64,
                        channels: 1,
                        bits,
                    },
                    essence: Essence::Memory { data: Arc::new(wav) },
                    locator: None,
                },
                slots: vec![slot],
                comments: {
                    let mut c = m.comments.clone();
                    if let Some(l) = &labels[c_idx] {
                        c.push(("Channel label".into(), l.clone()));
                    }
                    c
                },
            });
        }
        map.push((m.id, descriptor.channels, m.clone(), ids));
        split += 1;
    }
    if map.is_empty() {
        p.warnings.extend(warnings);
        return (0, 0);
    }
    let count = made.len();
    // Point every reference to a split file at the mono file of the channel it used.
    for m in &mut p.mobs {
        for s in &mut m.slots {
            retarget(&mut s.segment, &mut |mob, slot| {
                if let Some((_, n, fm, ids)) = map.iter().find(|(id, ..)| id == mob) {
                    let c = (channel_of(fm, *n, *slot) as usize).min(ids.len() - 1);
                    *mob = ids[c];
                    *slot = 1;
                }
            });
        }
    }
    // The interleaved files are no longer used.
    let gone: HashSet<MobId> = map.iter().map(|(id, ..)| *id).collect();
    p.mobs.retain(|m| !gone.contains(&m.id));
    p.mobs.extend(made);
    p.warnings.extend(warnings);
    (split, count)
}

/// Replaces interleaved audio by mono: extra tracks for the extra channels, one mono file per
/// channel.
pub fn split_interleaved(p: &mut Project) -> Result<SplitStats, Error> {
    let tracks_added = split_tracks(p);
    let (files_split, files_made) = split_files(p);
    Ok(SplitStats { tracks_added, files_split, files_made })
}
