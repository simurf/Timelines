//! "Prepare file": saves a copy of an OMF or AAF with a new start timecode, clips snapped to
//! whole frames, tracks removed or renamed, and (AAF only) video tracks, automation or clip
//! gain removed. OMF values that change size are written after the end of the file and a
//! copy of the Bento TOC points at them.
//!
//! The original is never changed. The copy is edited in place (only the values and index
//! entries that change are rewritten), then read back and checked against what was asked for
//! before it replaces the output file.

use std::collections::{HashMap, HashSet};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::aaf_read::{AafFile, Node};
use crate::model::{MediaKind, MobId, MobKind, Project};
use crate::omf::{Obj, OmfFile};
use crate::session::{Envelope, Session};
use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NewTimecode {
    /// Start in frames at the nominal rate.
    pub start: i64,
    /// Nominal (counting) frames per second: 24, 25, 30, 60...
    pub fps: u16,
    pub drop: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub timecode: Option<NewTimecode>,
    /// Snap clip starts to the frame grid of this real frame rate (e.g. 29.97).
    pub snap_fps: Option<f64>,
    pub remove_video: bool,
    pub remove_automation: bool,
    pub remove_clip_gain: bool,
    /// Remove the fade in and out of clips that sit next to a gap. Crossfades between clips that
    /// touch are kept.
    pub remove_fades: bool,
    /// Remove audio tracks with no clips.
    pub remove_empty_tracks: bool,
    /// Audio tracks to remove, counted from 0 in the order the viewer shows them.
    pub remove_tracks: Vec<usize>,
    /// New names for the audio tracks, one per track in viewer order.
    pub track_names: Option<Vec<String>>,
}

/// What can be done to a file, with a reason when an option is not available.
#[derive(Debug, Clone)]
pub struct Availability {
    pub is_aaf: bool,
    pub timecode: Result<(), String>,
    pub snap: Result<(), String>,
    pub video: Result<usize, String>,
    pub automation: Result<usize, String>,
    pub clip_gain: Result<usize, String>,
    pub fades: Result<usize, String>,
    pub empty_tracks: Result<usize, String>,
    /// Removing chosen tracks and renaming tracks.
    pub tracks: Result<(), String>,
}

pub fn is_aaf(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 8];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok()
        && head == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

/// The file name the prepared copy gets by default: `name_prep.aaf` (a prepared copy is
/// always an AAF).
pub fn default_output(input: &Path) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    input.with_file_name(format!("{stem}_prep.aaf"))
}

// ---------------------------------------------------------------- frame snapping

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Seq,
    Filler,
    Trans,
    Op,
    Clip,
}

/// The tree a snapping pass edits: components with lengths.
trait Tree {
    type Id: Clone;
    fn kind(&mut self, id: &Self::Id) -> Kind;
    fn len(&mut self, id: &Self::Id) -> i64;
    fn set_len(&mut self, id: &Self::Id, v: i64) -> Result<(), Error>;
    fn children(&mut self, id: &Self::Id) -> Vec<Self::Id>;
    fn inner(&mut self, id: &Self::Id) -> Option<Self::Id>;
}

#[derive(Default, Debug, Clone, Copy)]
pub struct SnapStats {
    pub moved: usize,
    pub skipped: usize,
}

/// Moves each clip in a sequence onto the frame grid by lengthening or shortening the filler
/// in front of it. A clip with no filler before it is left where it is.
fn snap<T: Tree>(t: &mut T, roots: &[(T::Id, f64)]) -> Result<SnapStats, Error> {
    let mut st = SnapStats::default();
    fn seq<T: Tree>(t: &mut T, s: &T::Id, chain: &[T::Id], upf: f64, st: &mut SnapStats) -> Result<(), Error> {
        let comps = t.children(s);
        let q = |x: i64| ((x as f64 / upf).round() * upf).round() as i64;
        let (mut p, mut shift) = (0i64, 0i64);
        let mut filler: Option<(usize, i64)> = None;
        for (i, c) in comps.iter().enumerate() {
            let k = t.kind(c);
            let l = t.len(c);
            match k {
                Kind::Trans => {
                    p -= l;
                    continue;
                }
                Kind::Filler => {
                    filler = Some((i, l));
                    p += l;
                    continue;
                }
                _ => {}
            }
            let cur = p + shift;
            let d = q(cur) - cur;
            if d != 0 {
                let min_len = match filler.and_then(|(fi, _)| comps.get(fi + 1)) {
                    Some(n) if t.kind(n) == Kind::Trans => t.len(n),
                    _ => 0,
                };
                match filler {
                    Some((fi, fl)) if fl + d >= min_len => {
                        t.set_len(&comps[fi], fl + d)?;
                        shift += d;
                        st.moved += 1;
                    }
                    _ => st.skipped += 1,
                }
            }
            filler = None;
            p += l;
        }
        if shift != 0 {
            let l = t.len(s);
            t.set_len(s, l + shift)?;
            for o in chain {
                let l = t.len(o);
                t.set_len(o, l + shift)?;
            }
        }
        Ok(())
    }
    fn walk<T: Tree>(t: &mut T, o: &T::Id, chain: &mut Vec<T::Id>, upf: f64, depth: usize, st: &mut SnapStats) -> Result<(), Error> {
        if depth > 6 {
            return Ok(());
        }
        match t.kind(o) {
            Kind::Seq => seq(t, o, chain, upf, st),
            Kind::Op => {
                if let Some(i) = t.inner(o) {
                    chain.push(o.clone());
                    walk(t, &i, chain, upf, depth + 1, st)?;
                    chain.pop();
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    for (r, upf) in roots {
        walk(t, r, &mut Vec::new(), *upf, 0, &mut st)?;
    }
    Ok(st)
}

// ---------------------------------------------------------------- AAF

const SF_DATA: u16 = 0x82;

struct AafTree<'a> {
    f: &'a mut AafFile,
    nodes: HashMap<String, Node>,
    changed: HashSet<String>,
}

impl AafTree<'_> {
    fn get(&mut self, p: &str) -> Option<Node> {
        if let Some(n) = self.nodes.get(p) {
            return Some(n.clone());
        }
        let n = self.f.node(p).ok()?;
        self.nodes.insert(p.to_string(), n.clone());
        Some(n)
    }
}

impl Tree for AafTree<'_> {
    type Id = String;
    fn kind(&mut self, id: &String) -> Kind {
        let Some(n) = self.get(id) else { return Kind::Clip };
        if n.props.contains_key(&0x1001) {
            Kind::Seq
        } else if n.props.contains_key(&0x1801) {
            Kind::Trans
        } else if n.props.contains_key(&0x0b02) {
            Kind::Op
        } else if n.class == "0d010101-0101-0900-060e-2b3402060101"
            || !(n.props.contains_key(&0x1101) || n.props.contains_key(&0x1502) || n.props.contains_key(&0x0c01) || n.props.contains_key(&0x0f01) || n.props.contains_key(&0x0501))
        {
            Kind::Filler
        } else {
            Kind::Clip
        }
    }
    fn len(&mut self, id: &String) -> i64 {
        self.get(id).and_then(|n| n.data(0x0202).filter(|d| d.len() >= 8).map(|d| i64::from_le_bytes(d[..8].try_into().unwrap()))).unwrap_or(0)
    }
    fn set_len(&mut self, id: &String, v: i64) -> Result<(), Error> {
        let mut n = self.get(id).ok_or_else(|| Error::Corrupt("component missing".into()))?;
        if n.data(0x0202).map(|d| d.len()) != Some(8) {
            return Err(Error::Unsupported("a component length is not stored as a 64-bit value".into()));
        }
        n.set(0x0202, SF_DATA, v.to_le_bytes().to_vec());
        self.nodes.insert(id.clone(), n);
        self.changed.insert(id.clone());
        Ok(())
    }
    fn children(&mut self, id: &String) -> Vec<String> {
        let Some(n) = self.get(id) else { return Vec::new() };
        let kids: Vec<Node> = self.f.collection(&n, 0x1001);
        kids.into_iter().map(|k| k.path).collect()
    }
    fn inner(&mut self, id: &String) -> Option<String> {
        let n = self.get(id)?;
        self.f.collection(&n, 0x0b02).into_iter().next().map(|k| k.path)
    }
}

#[derive(Default)]
struct FadeStats {
    /// Fade settings on source clips, and transitions to a gap: both removable.
    clip_fades: usize,
    transitions: usize,
    /// Transitions between clips that touch.
    crossfades: usize,
    skipped: usize,
}

/// Finds the fades below `id` and, when `apply`, removes them: the fade settings of source clips
/// are dropped, and a transition next to a filler is taken out of its sequence while the filler is
/// shortened by the same length, so every clip keeps its place. (A transition overlaps its
/// neighbours, so the filler beside it counts the fade as well as the gap.) Fillers that end up
/// empty are removed too.
fn plan_fades(t: &mut AafTree, id: &str, depth: usize, apply: bool, st: &mut FadeStats, writes: &mut Vec<(String, Vec<u8>)>) -> Result<(), Error> {
    if depth > 24 {
        return Ok(());
    }
    let Some(n) = t.get(id) else { return Ok(()) };
    let key = id.to_string();
    match t.kind(&key) {
        Kind::Seq => {
            let Some((ix_path, ix, first, stride, comps)) = t.f.collection_entries(&n, 0x1001) else { return Ok(()) };
            for c in comps.iter().flatten() {
                plan_fades(t, &c.path, depth + 1, apply, st, writes)?;
            }
            let paths: Vec<Option<String>> = comps.iter().map(|c| c.as_ref().map(|c| c.path.clone())).collect();
            let kinds: Vec<Kind> = paths.iter().map(|p| p.as_ref().map(|p| t.kind(p)).unwrap_or(Kind::Clip)).collect();
            let mut new_len: HashMap<usize, i64> = HashMap::new();
            let mut drop: HashSet<String> = HashSet::new();
            for i in 0..paths.len() {
                if kinds[i] != Kind::Trans {
                    continue;
                }
                let (prev_f, next_f) = (i > 0 && kinds[i - 1] == Kind::Filler, i + 1 < paths.len() && kinds[i + 1] == Kind::Filler);
                if !prev_f && !next_f {
                    st.crossfades += 1;
                    continue;
                }
                let fi = if prev_f { i - 1 } else { i + 1 };
                let (Some(tp), Some(fp)) = (paths[i].clone(), paths[fi].clone()) else { continue };
                let l = t.len(&tp);
                let cur = new_len.get(&fi).copied().unwrap_or_else(|| t.len(&fp));
                if cur - l < 0 {
                    st.skipped += 1;
                    continue;
                }
                new_len.insert(fi, cur - l);
                drop.insert(tp);
                st.transitions += 1;
            }
            if apply && !drop.is_empty() {
                for (fi, l) in new_len {
                    let fp = paths[fi].clone().unwrap();
                    if l == 0 {
                        drop.insert(fp);
                    } else {
                        t.set_len(&fp, l)?;
                    }
                }
                let (new_ix, _) = filter_index(&ix, first, stride, &comps, |nd| drop.contains(&nd.path));
                writes.push((ix_path, new_ix));
            }
        }
        Kind::Op => {
            let kids: Vec<Node> = t.f.collection(&n, 0x0b02);
            for c in kids {
                plan_fades(t, &c.path, depth + 1, apply, st, writes)?;
            }
        }
        _ => {
            let has = |pid: u16| n.i64(pid).map(|l| l > 0).unwrap_or(false);
            let k = has(0x1202) as usize + has(0x1204) as usize;
            if k > 0 {
                st.clip_fades += k;
                if apply {
                    let mut m = n.clone();
                    for pid in [0x1202u16, 0x1203, 0x1204, 0x1205] {
                        m.props.remove(&pid);
                    }
                    t.nodes.insert(key.clone(), m);
                    t.changed.insert(key);
                }
            }
        }
    }
    Ok(())
}

/// Stream rewrites for an AAF: path -> new contents.
struct AafPlan {
    writes: Vec<(String, Vec<u8>)>,
    notes: Vec<String>,
    video: usize,
    automation: usize,
    clip_gain: usize,
    /// Fades that can be removed, and crossfades that are kept.
    fades: usize,
    crossfades: usize,
    empty: usize,
    has_tc: bool,
}

const PICTURE: [&str; 4] = [
    "01030202-0100-0000-060e-2b3404010101",
    "6f3c8ce1-6cef-11d2-807d-006008143e6f",
    "05cba731-1daa-11d3-80ad-006008143e6f",
    "05cba732-1daa-11d3-80ad-006008143e6f",
];
const AMPLITUDE: &str = "e4962321-2267-11d3-8a4c-0050040ef7d2";

/// The composition mob and all composition mobs of the file by id (for nested sequences).
fn find_comp_node(f: &mut AafFile, comp: MobId) -> Result<(Node, HashMap<MobId, Node>), Error> {
    let header = f.node("/Header-2")?;
    let content = f.strong(&header, 0x3b03).ok_or_else(|| Error::Corrupt("no content".into()))?;
    let comps: HashMap<MobId, Node> = f
        .collection(&content, 0x1901)
        .into_iter()
        .filter(|m| !m.props.contains_key(&0x4701))
        .filter_map(|m| m.mob_id(0x4401).map(|id| (id, m)))
        .collect();
    let mob = comps.get(&comp).cloned().ok_or_else(|| Error::Corrupt("the sequence was not found in the file".into()))?;
    Ok((mob, comps))
}

/// Removes the entries of an index whose element matches `drop`; returns the new index.
fn filter_index(ix: &[u8], first: usize, stride: usize, nodes: &[Option<Node>], drop: impl Fn(&Node) -> bool) -> (Vec<u8>, usize) {
    let mut out = ix[..first].to_vec();
    let mut removed = 0;
    for (i, n) in nodes.iter().enumerate() {
        let o = first + i * stride;
        if n.as_ref().map(&drop).unwrap_or(false) {
            removed += 1;
        } else {
            out.extend_from_slice(&ix[o..o + stride]);
        }
    }
    let count = (nodes.len() - removed) as u32;
    out[0..4].copy_from_slice(&count.to_le_bytes());
    (out, removed)
}

/// `empty` says, for each audio track in viewer order, whether it has no clips.
fn plan_aaf(f: &mut AafFile, comp: MobId, o: &Options, empty: &[bool]) -> Result<AafPlan, Error> {
    let (mob, comps) = find_comp_node(f, comp)?;
    let mut plan = AafPlan { writes: Vec::new(), notes: Vec::new(), video: 0, automation: 0, clip_gain: 0, fades: 0, crossfades: 0, empty: 0, has_tc: false };
    let Some((slots_ix_path, slots_ix, first, stride, slots)) = f.collection_entries(&mob, 0x4403) else {
        return Err(Error::Corrupt("the sequence has no tracks".into()));
    };
    let mut segs: Vec<(Node, Node)> = Vec::new(); // (slot, segment)
    for s in slots.iter().flatten() {
        if let Some(seg) = f.strong(s, 0x4803) {
            segs.push((s.clone(), seg));
        }
    }

    // Timecode.
    let mut tc_nodes = Vec::new();
    for (_, seg) in &segs {
        if f.kind_of(seg) != MediaKind::Timecode {
            continue;
        }
        if seg.props.contains_key(&0x1502) {
            tc_nodes.push(seg.clone());
        } else {
            for c in f.collection(seg, 0x1001) {
                if c.props.contains_key(&0x1502) {
                    tc_nodes.push(c);
                    break;
                }
            }
        }
    }
    plan.has_tc = !tc_nodes.is_empty();
    if let Some(tc) = o.timecode {
        if tc_nodes.is_empty() {
            return Err(Error::Unsupported("this sequence has no timecode track to change".into()));
        }
        for mut n in tc_nodes {
            n.set(0x1501, SF_DATA, tc.start.to_le_bytes().to_vec());
            n.set(0x1502, SF_DATA, tc.fps.to_le_bytes().to_vec());
            n.set(0x1503, SF_DATA, vec![tc.drop as u8]);
            plan.writes.push((format!("{}/properties", n.path), n.encode()));
        }
    }

    // Video tracks.
    let is_video = |f: &mut AafFile, slot: &Node| f.strong(slot, 0x4803).and_then(|seg| seg.weak(0x0201)).map(|k| PICTURE.contains(&k.as_str())).unwrap_or(false);
    let video_flags: Vec<bool> = slots.iter().map(|s| s.as_ref().map(|s| is_video(f, s)).unwrap_or(false)).collect();
    plan.video = video_flags.iter().filter(|&&v| v).count();
    if o.remove_video && plan.video == 0 {
        plan.notes.push("no video track to remove".into());
    }
    // Audio tracks in viewer order: the slots whose segment is sound.
    let sound: Vec<Option<usize>> = {
        let mut k = 0;
        slots
            .iter()
            .map(|s| {
                let is = s.as_ref().and_then(|s| f.strong(s, 0x4803)).map(|seg| f.kind_of(&seg) == MediaKind::Sound).unwrap_or(false);
                is.then(|| {
                    k += 1;
                    k - 1
                })
            })
            .collect()
    };
    let n_sound = sound.iter().flatten().count();
    plan.empty = empty.iter().filter(|&&e| e).count();
    if o.remove_empty_tracks && plan.empty == 0 {
        plan.notes.push("no empty track to remove".into());
    }
    let drop_track = |k: usize| (o.remove_empty_tracks && empty.get(k).copied().unwrap_or(false)) || o.remove_tracks.contains(&k);
    let mut flagged: HashSet<String> = HashSet::new();
    let (mut rm_video, mut rm_empty, mut rm_chosen) = (0, 0, 0);
    for (i, s) in slots.iter().enumerate() {
        let Some(s) = s else { continue };
        if o.remove_video && video_flags[i] {
            flagged.insert(s.path.clone());
            rm_video += 1;
        } else if let Some(k) = sound[i] {
            if drop_track(k) {
                flagged.insert(s.path.clone());
                if o.remove_tracks.contains(&k) {
                    rm_chosen += 1;
                } else {
                    rm_empty += 1;
                }
            }
        }
    }
    if rm_empty + rm_chosen >= n_sound && n_sound > 0 && (rm_empty + rm_chosen) > 0 {
        return Err(Error::Unsupported("that would remove every audio track; keep at least one".into()));
    }
    if !flagged.is_empty() {
        let (ix, _) = filter_index(&slots_ix, first, stride, &slots, |n| flagged.contains(&n.path));
        plan.writes.push((slots_ix_path.clone(), ix));
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    if rm_video > 0 {
        plan.notes.push(format!("{rm_video} video track{} removed", plural(rm_video)));
    }
    if rm_empty > 0 {
        plan.notes.push(format!("{rm_empty} empty track{} removed", plural(rm_empty)));
    }
    if rm_chosen > 0 {
        plan.notes.push(format!("{rm_chosen} chosen track{} removed", plural(rm_chosen)));
    }

    // Track names.
    if let Some(names) = &o.track_names {
        let mut renamed = 0;
        for (i, s) in slots.iter().enumerate() {
            let (Some(s), Some(k)) = (s, sound[i]) else { continue };
            let Some(new) = names.get(k).map(|n| n.trim()) else { continue };
            if new.is_empty() || flagged.contains(&s.path) {
                continue;
            }
            let old = s.data(0x4802).map(utf16_string);
            if old.as_deref() == Some(new) {
                continue;
            }
            let mut n = s.clone();
            let mut d: Vec<u8> = new.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            d.extend([0, 0]);
            n.set(0x4802, SF_DATA, d);
            plan.writes.push((format!("{}/properties", n.path), n.encode()));
            renamed += 1;
        }
        plan.notes.push(if renamed == 0 { "track names already as typed".into() } else { format!("{renamed} track{} renamed", plural(renamed)) });
    }

    // Automation and clip gain: parameters of operation groups under the audio tracks.
    let mut ops: Vec<Node> = Vec::new();
    let mut seen = HashSet::new();
    // Nested sequences (clips of other compositions) are included, so that what plays is
    // free of the removed settings.
    fn visit(f: &mut AafFile, n: &Node, comps: &HashMap<MobId, Node>, ops: &mut Vec<Node>, seen: &mut HashSet<String>, depth: usize) {
        if depth > 24 || !seen.insert(n.path.clone()) {
            return;
        }
        if n.props.contains_key(&0x1001) {
            for c in f.collection(n, 0x1001) {
                visit(f, &c, comps, ops, seen, depth + 1);
            }
        } else if n.props.contains_key(&0x0c01) {
            for c in f.collection(n, 0x0c01) {
                if let Some(seg) = f.strong(&c, 0x4803) {
                    visit(f, &seg, comps, ops, seen, depth + 1);
                } else {
                    visit(f, &c, comps, ops, seen, depth + 1);
                }
            }
        } else if n.props.contains_key(&0x0b02) {
            for c in f.collection(n, 0x0b02) {
                visit(f, &c, comps, ops, seen, depth + 1);
            }
            ops.push(n.clone());
        } else if let Some(m) = n.mob_id(0x1101).and_then(|id| comps.get(&id)) {
            if seen.insert(m.path.clone()) {
                for slot in f.collection(m, 0x4403) {
                    if let Some(seg) = f.strong(&slot, 0x4803) {
                        if f.kind_of(&seg) == MediaKind::Sound {
                            visit(f, &seg, comps, ops, seen, depth + 1);
                        }
                    }
                }
            }
        }
    }
    for (_, seg) in &segs {
        if f.kind_of(seg) == MediaKind::Sound {
            visit(f, seg, &comps, &mut ops, &mut seen, 0);
        }
    }
    let is_auto = |p: &Node| p.props.contains_key(&0x4e02);
    let is_gain = |p: &Node| p.props.contains_key(&0x4d01) && p.auid(0x4c01).as_deref() == Some(AMPLITUDE);
    let (mut rm_auto, mut rm_gain) = (0, 0);
    for op in &ops {
        let Some((path, ix, first, stride, params)) = f.collection_entries(op, 0x0b03) else { continue };
        let na = params.iter().flatten().filter(|p| is_auto(p)).count();
        let ng = params.iter().flatten().filter(|p| is_gain(p)).count();
        plan.automation += na;
        plan.clip_gain += ng;
        let drop_auto = o.remove_automation && na > 0;
        let drop_gain = o.remove_clip_gain && ng > 0;
        if drop_auto || drop_gain {
            let (new_ix, _) = filter_index(&ix, first, stride, &params, |p| (drop_auto && is_auto(p)) || (drop_gain && is_gain(p)));
            plan.writes.push((path, new_ix));
            if drop_auto {
                rm_auto += na;
            }
            if drop_gain {
                rm_gain += ng;
            }
        }
    }
    if o.remove_automation {
        plan.notes.push(format!("{rm_auto} automation curve{} removed", if rm_auto == 1 { "" } else { "s" }));
    }
    if o.remove_clip_gain {
        plan.notes.push(format!("{rm_gain} clip gain setting{} removed", if rm_gain == 1 { "" } else { "s" }));
    }

    // Fades: the fade settings of source clips, and the transitions between a clip and a gap.
    {
        if o.remove_fades && o.snap_fps.is_some() {
            return Err(Error::Unsupported("remove fades and snap to frames are done one after the other".into()));
        }
        let roots: Vec<String> = segs.iter().filter(|(_, seg)| f.kind_of(seg) == MediaKind::Sound).map(|(_, seg)| seg.path.clone()).collect();
        let mut t = AafTree { f, nodes: HashMap::new(), changed: HashSet::new() };
        let mut st = FadeStats::default();
        let mut writes = Vec::new();
        for r in &roots {
            plan_fades(&mut t, r, 0, o.remove_fades, &mut st, &mut writes)?;
        }
        plan.fades = st.clip_fades + st.transitions;
        plan.crossfades = st.crossfades;
        if o.remove_fades {
            for p in &t.changed {
                plan.writes.push((format!("{p}/properties"), t.nodes[p].encode()));
            }
            plan.writes.extend(writes);
            // The count shown to the person is worked out from the sessions, once the copy exists.
            let mut note = String::from("fades:");
            if st.crossfades > 0 {
                note += &format!(", {} crossfade{} between touching clips kept", st.crossfades, if st.crossfades == 1 { "" } else { "s" });
            }
            if st.skipped > 0 {
                note += &format!(", {} left alone (the gap was too short)", st.skipped);
            }
            plan.notes.push(note);
        }
    }

    // Frame snapping.
    if let Some(fps) = o.snap_fps {
        let roots: Vec<(String, f64)> = segs
            .iter()
            .filter(|(_, seg)| f.kind_of(seg) == MediaKind::Sound)
            .map(|(slot, seg)| {
                let rate = slot.rational(0x4b01).map(|r| r.as_f64()).unwrap_or(48000.0);
                (seg.path.clone(), rate / fps)
            })
            .collect();
        let mut t = AafTree { f, nodes: HashMap::new(), changed: HashSet::new() };
        let st = snap(&mut t, &roots)?;
        for p in &t.changed {
            plan.writes.push((format!("{p}/properties"), t.nodes[p].encode()));
        }
        plan.notes.push(snap_note(st));
    }
    Ok(plan)
}

fn utf16_string(d: &[u8]) -> String {
    let u: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&u)
}

fn snap_note(st: SnapStats) -> String {
    if st.moved == 0 && st.skipped == 0 {
        "clips already on frames".into()
    } else {
        let mut s = format!("{} clip{} snapped to frames", st.moved, if st.moved == 1 { "" } else { "s" });
        if st.skipped > 0 {
            s += &format!(" ({} left alone: no gap in front)", st.skipped);
        }
        s
    }
}

fn write_aaf(input: &Path, tmp: &Path, writes: &[(String, Vec<u8>)]) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for (p, _) in writes {
        if !seen.insert(p) {
            return Err(Error::Unsupported("two of the selected changes touch the same data in this file; save them one at a time".into()));
        }
    }
    std::fs::copy(input, tmp)?;
    // Fix a badly closed DIFAT in the copy, so the saved AAF is valid structured storage.
    crate::cfb_repair::repair_in_place(tmp)?;
    let mut cf = cfb::open_rw(tmp)?;
    for (p, data) in writes {
        let mut s = cf.open_stream(p)?;
        s.set_len(0)?;
        s.seek(SeekFrom::Start(0))?;
        s.write_all(data)?;
    }
    cf.flush()?;
    Ok(())
}

// ---------------------------------------------------------------- OMF

struct OmfTree<'a> {
    f: &'a OmfFile,
    lens: HashMap<u32, i64>,
    patches: Vec<(u64, Vec<u8>)>,
}

impl Tree for OmfTree<'_> {
    type Id = u32;
    fn kind(&mut self, id: &u32) -> Kind {
        match self.f.obj(*id).map(|o| o.class.as_str()) {
            Some("SEQU") => Kind::Seq,
            Some("FILL") => Kind::Filler,
            Some("TRAN") => Kind::Trans,
            _ => Kind::Clip,
        }
    }
    fn len(&mut self, id: &u32) -> i64 {
        if let Some(v) = self.lens.get(id) {
            return *v;
        }
        self.f.obj(*id).and_then(|o| self.f.int(o, "OMFI:CPNT:Length")).unwrap_or(0)
    }
    fn set_len(&mut self, id: &u32, v: i64) -> Result<(), Error> {
        let o = self.f.obj(*id).ok_or_else(|| Error::Corrupt("component missing".into()))?;
        let locs = o.locs.get("OMFI:CPNT:Length").cloned().unwrap_or_default();
        let [(at, n)] = locs[..] else {
            return Err(Error::Unsupported("a component length is not stored in a place that can be changed".into()));
        };
        let be = self.f.big_endian;
        let bytes = match n {
            4 => {
                let v = i32::try_from(v).map_err(|_| Error::Unsupported("length too large".into()))?;
                if be { v.to_be_bytes().to_vec() } else { v.to_le_bytes().to_vec() }
            }
            8 => {
                if be { v.to_be_bytes().to_vec() } else { v.to_le_bytes().to_vec() }
            }
            _ => return Err(Error::Unsupported(format!("unexpected length size {n}"))),
        };
        self.patches.push((at, bytes));
        self.lens.insert(*id, v);
        Ok(())
    }
    fn children(&mut self, id: &u32) -> Vec<u32> {
        self.f.obj(*id).map(|o| self.f.objref_array(o, "OMFI:SEQU:Components")).unwrap_or_default()
    }
    fn inner(&mut self, _: &u32) -> Option<u32> {
        None
    }
}

struct OmfPlan {
    patches: Vec<(u64, Vec<u8>)>,
    /// Values given new contents of a different size: (TOC code, TOC argument position,
    /// new bytes). They are written after the end of the file and a copy of the TOC points
    /// at them.
    relocs: Vec<(Vec<(u8, u64)>, Vec<u8>)>,
    notes: Vec<String>,
    has_tc: bool,
    empty: usize,
}

/// A new value for a property of `o`, to be written at the end of the file. A value stored in
/// several pieces keeps its pieces: the first holds the new bytes and the rest become empty.
fn omf_reloc(f: &OmfFile, o: &Obj, name: &str, data: Vec<u8>, what: &str) -> Result<(Vec<(u8, u64)>, Vec<u8>), Error> {
    if !f.toc_v2 {
        return Err(Error::Unsupported(format!("{what} can't be changed in this older kind of OMF file")));
    }
    let pieces = o.toc.get(name).cloned().unwrap_or_default();
    if pieces.is_empty() {
        return Err(Error::Unsupported(format!("{what} is not stored in the file")));
    }
    if pieces.iter().any(|(c, _)| (9..=14).contains(c)) {
        return Err(Error::Unsupported(format!("{what} is too short to change in an OMF file (3 characters or fewer)")));
    }
    if !pieces.iter().all(|(c, _)| matches!(c, 5 | 6 | 7 | 8 | 25 | 26)) {
        return Err(Error::Unsupported(format!("{what} is not stored in a way that can be changed")));
    }
    Ok((pieces, data))
}

/// `empty` says, for each audio track in viewer order, whether it has no clips.
fn plan_omf(f: &OmfFile, comp: MobId, o: &Options, empty: &[bool]) -> Result<OmfPlan, Error> {
    let mob = f
        .objects
        .values()
        .find(|m| m.class == "CMOB" && f.uid(m, "OMFI:MOBJ:MobID").map(|u| u.to_mob_id()) == Some(comp))
        .ok_or_else(|| Error::Corrupt("the sequence was not found in the file".into()))?;
    let mut plan = OmfPlan { patches: Vec::new(), relocs: Vec::new(), notes: Vec::new(), has_tc: false, empty: 0 };
    let mut segs = Vec::new(); // (segment id, edit rate)
    for s in f.objref_array(mob, "OMFI:MOBJ:Slots") {
        let Some(so) = f.obj(s) else { continue };
        let Some(seg) = f.objref(so, "OMFI:MSLT:Segment") else { continue };
        let rate = f.rational(so, "OMFI:MSLT:EditRate").map(|r| r.as_f64()).unwrap_or(48000.0);
        segs.push((seg, rate));
    }
    // Timecode objects.
    let mut tcs = Vec::new();
    for (seg, _) in &segs {
        let Some(so) = f.obj(*seg) else { continue };
        if so.class == "TCCP" {
            tcs.push(*seg);
        } else if so.class == "SEQU" {
            if let Some(c) = f.objref_array(so, "OMFI:SEQU:Components").into_iter().find(|c| f.obj(*c).map(|x| x.class == "TCCP").unwrap_or(false)) {
                tcs.push(c);
            }
        }
    }
    plan.has_tc = !tcs.is_empty();
    let be = f.big_endian;
    if let Some(tc) = o.timecode {
        if tcs.is_empty() {
            return Err(Error::Unsupported("this sequence has no timecode track to change".into()));
        }
        for id in tcs {
            let t = f.obj(id).unwrap();
            let put = |plan: &mut OmfPlan, name: &str, value: i64, required: bool| -> Result<(), Error> {
                let locs = t.locs.get(name).cloned().unwrap_or_default();
                let [(at, n)] = locs[..] else {
                    if required {
                        return Err(Error::Unsupported(format!("{name} is not stored in a place that can be changed")));
                    }
                    return Ok(());
                };
                let b = match (n, be) {
                    (1, _) => vec![value as u8],
                    (2, false) => (value as u16).to_le_bytes().to_vec(),
                    (2, true) => (value as u16).to_be_bytes().to_vec(),
                    (4, false) => (value as i32).to_le_bytes().to_vec(),
                    (4, true) => (value as i32).to_be_bytes().to_vec(),
                    (8, false) => value.to_le_bytes().to_vec(),
                    (8, true) => value.to_be_bytes().to_vec(),
                    _ => return Err(Error::Unsupported(format!("{name} has an unexpected size"))),
                };
                plan.patches.push((at, b));
                Ok(())
            };
            put(&mut plan, "OMFI:TCCP:Start", tc.start, true)?;
            let cur_fps = f.int(t, "OMFI:TCCP:FPS").unwrap_or(0);
            put(&mut plan, "OMFI:TCCP:FPS", tc.fps as i64, cur_fps != tc.fps as i64)?;
            let cur_drop = f.boolean(t, "OMFI:TCCP:Drop").unwrap_or(false);
            put(&mut plan, "OMFI:TCCP:Drop", tc.drop as i64, cur_drop != tc.drop)?;
        }
    }
    if o.remove_video || o.remove_automation || o.remove_clip_gain || o.remove_fades {
        return Err(Error::Unsupported("removing video, automation, clip gain or fades works on AAF files only".into()));
    }

    // Audio tracks in viewer order: the slots whose segment is sound.
    let slot_ids = f.objref_array(mob, "OMFI:MOBJ:Slots");
    let sound: Vec<Option<usize>> = {
        let mut k = 0;
        slot_ids
            .iter()
            .map(|id| {
                let is = f.obj(*id).and_then(|so| f.objref(so, "OMFI:MSLT:Segment")).and_then(|s| f.obj(s)).map(|s| f.datakind(s) == MediaKind::Sound).unwrap_or(false);
                is.then(|| {
                    k += 1;
                    k - 1
                })
            })
            .collect()
    };
    let n_sound = sound.iter().flatten().count();
    plan.empty = empty.iter().filter(|&&e| e).count();
    if o.remove_empty_tracks && plan.empty == 0 {
        plan.notes.push("no empty track to remove".into());
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let (mut rm_empty, mut rm_chosen) = (0, 0);
    let mut keep = Vec::new();
    for (i, id) in slot_ids.iter().enumerate() {
        match sound[i] {
            Some(k) if o.remove_tracks.contains(&k) => rm_chosen += 1,
            Some(k) if o.remove_empty_tracks && empty.get(k).copied().unwrap_or(false) => rm_empty += 1,
            _ => keep.push(*id),
        }
    }
    if rm_empty + rm_chosen > 0 {
        if rm_empty + rm_chosen >= n_sound {
            return Err(Error::Unsupported("that would remove every audio track; keep at least one".into()));
        }
        let be = f.big_endian;
        let mut d: Vec<u8> = if be { (keep.len() as u16).to_be_bytes().to_vec() } else { (keep.len() as u16).to_le_bytes().to_vec() };
        for id in &keep {
            d.extend(if be { id.to_be_bytes() } else { id.to_le_bytes() });
        }
        plan.relocs.push(omf_reloc(f, mob, "OMFI:MOBJ:Slots", d, "the track list")?);
        if rm_empty > 0 {
            plan.notes.push(format!("{rm_empty} empty track{} removed", plural(rm_empty)));
        }
        if rm_chosen > 0 {
            plan.notes.push(format!("{rm_chosen} chosen track{} removed", plural(rm_chosen)));
        }
    }

    // Track names: the track descriptor's TrackName.
    if let Some(names) = &o.track_names {
        let mut renamed = 0;
        for (i, id) in slot_ids.iter().enumerate() {
            let Some(k) = sound[i] else { continue };
            if !keep.contains(id) {
                continue;
            }
            let Some(new) = names.get(k).map(|n| n.trim()).filter(|n| !n.is_empty()) else { continue };
            let Some(trkd) = f.obj(*id).and_then(|so| f.objref(so, "OMFI:MSLT:TrackDesc")).and_then(|t| f.obj(t)) else {
                return Err(Error::Unsupported(format!("track {} has no track description to hold a name", k + 1)));
            };
            if f.string(trkd, "OMFI:TRKD:TrackName").as_deref() == Some(new) {
                continue;
            }
            if !trkd.props.contains_key("OMFI:TRKD:TrackName") {
                return Err(Error::Unsupported(format!("track {} has no stored name to change", k + 1)));
            }
            let mut d = new.as_bytes().to_vec();
            d.push(0);
            plan.relocs.push(omf_reloc(f, trkd, "OMFI:TRKD:TrackName", d, &format!("the name of track {}", k + 1))?);
            renamed += 1;
        }
        plan.notes.push(if renamed == 0 { "track names already as typed".into() } else { format!("{renamed} track{} renamed", plural(renamed)) });
    }
    if let Some(fps) = o.snap_fps {
        let roots: Vec<(u32, f64)> = segs
            .iter()
            .filter(|(s, _)| f.obj(*s).map(|x| f.datakind(x) == MediaKind::Sound).unwrap_or(false))
            .map(|(s, r)| (*s, r / fps))
            .collect();
        let mut t = OmfTree { f, lens: HashMap::new(), patches: Vec::new() };
        let st = snap(&mut t, &roots)?;
        plan.patches.extend(t.patches);
        plan.notes.push(snap_note(st));
    }
    Ok(plan)
}

fn write_omf(input: &Path, tmp: &Path, plan: &OmfPlan, src: &OmfFile) -> Result<(), Error> {
    use std::io::Read;
    // Two different edits must never write the same bytes (the same edit may, last one wins).
    std::fs::copy(input, tmp)?;
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(tmp)?;
    for (at, b) in &plan.patches {
        f.seek(SeekFrom::Start(*at))?;
        f.write_all(b)?;
    }
    if !plan.relocs.is_empty() {
        // New values go after the end of the file, followed by an edited copy of the TOC and a
        // new label pointing at it. Everything already in the file stays where it is.
        let be = src.toc_big_endian;
        let file_len = f.metadata()?.len();
        let mut toc = vec![0u8; src.toc_len as usize];
        f.seek(SeekFrom::Start(src.toc_off))?;
        f.read_exact(&mut toc)?;
        let mut tail = [0u8; 48];
        f.seek(SeekFrom::Start(file_len - 48))?;
        f.read_exact(&mut tail)?;
        let u32b = |v: u64| -> Result<[u8; 4], Error> {
            let v = u32::try_from(v).map_err(|_| Error::Unsupported("the file is too large for this change".into()))?;
            Ok(if be { v.to_be_bytes() } else { v.to_le_bytes() })
        };
        let u64b = |v: u64| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        let mut at = file_len;
        f.seek(SeekFrom::Start(at))?;
        for (pieces, data) in &plan.relocs {
            for (i, (code, arg)) in pieces.iter().enumerate() {
                let a = *arg as usize;
                let (off, len) = if i == 0 { (at, data.len() as u64) } else { (at + data.len() as u64, 0) };
                match code {
                    5 | 6 => {
                        toc[a..a + 4].copy_from_slice(&u32b(off)?);
                        toc[a + 4..a + 8].copy_from_slice(&u32b(len)?);
                    }
                    7 | 8 => {
                        toc[a..a + 8].copy_from_slice(&u64b(off));
                        toc[a + 8..a + 12].copy_from_slice(&u32b(len)?);
                    }
                    25 | 26 => {
                        toc[a..a + 8].copy_from_slice(&u64b(off));
                        toc[a + 8..a + 16].copy_from_slice(&u64b(len));
                    }
                    _ => return Err(Error::Unsupported("a value is stored in a way that can't be moved".into())),
                }
            }
            f.write_all(data)?;
            at += data.len() as u64;
        }
        let toc_at = at;
        f.write_all(&toc)?;
        let extra_magic: [u8; 8] = [0xa5, 0x43, 0x4d, 0xa5, 0x48, 0x64, 0x72, 0xd7];
        let label = &mut tail[24..];
        let std_len = u32::from_le_bytes([label[20], label[21], label[22], label[23]]);
        if std_len == 0 && tail[..8] == extra_magic {
            tail[8..16].copy_from_slice(&u64b(toc_at));
        } else {
            tail[24 + 16..24 + 20].copy_from_slice(&u32b(toc_at)?);
        }
        if tail[..8] == extra_magic {
            f.write_all(&tail)?;
        } else {
            f.write_all(&tail[24..])?;
        }
    }
    f.flush()?;
    Ok(())
}

// ---------------------------------------------------------------- public API

fn count_video(p: &Project, comp: MobId) -> usize {
    p.mobs.iter().find(|m| m.id == comp).map(|m| m.slots.iter().filter(|s| s.segment.kind() == MediaKind::Picture).count()).unwrap_or(0)
}

/// What the prepare options can do for the composition `comp` of a file.
pub fn availability(path: &Path, comp: MobId) -> Availability {
    let aaf = is_aaf(path);
    let all = Options::default();
    if aaf {
        let empty = empty_flags(path, comp);
        let plan = empty.and_then(|empty| AafFile::open(path).and_then(|mut f| plan_aaf(&mut f, comp, &all, &empty)));
        match plan {
            Ok(p) => Availability {
                is_aaf: true,
                timecode: if p.has_tc { Ok(()) } else { Err("this sequence has no timecode track".into()) },
                snap: Ok(()),
                video: if p.video > 0 { Ok(p.video) } else { Err("no video track in this file".into()) },
                automation: if p.automation > 0 { Ok(p.automation) } else { Err("no automation in this file".into()) },
                clip_gain: if p.clip_gain > 0 { Ok(p.clip_gain) } else { Err("no clip gain in this file".into()) },
                fades: if p.fades > 0 { Ok(session_fades(path, comp).max(1)) } else if p.crossfades > 0 { Err("only crossfades between touching clips, which are kept".into()) } else { Err("no fades in this file".into()) },
                empty_tracks: if p.empty > 0 { Ok(p.empty) } else { Err("no empty tracks in this sequence".into()) },
                tracks: Ok(()),
            },
            Err(e) => unavailable(true, e.to_string()),
        }
    } else {
        let omf_counts = omf_counts(path, comp);
        let empty = empty_flags(path, comp);
        match empty.and_then(|empty| OmfFile::open(path).and_then(|f| plan_omf(&f, comp, &all, &empty).map(|p| (p, f.toc_v2)))) {
            Ok((p, v2)) => Availability {
                is_aaf: false,
                timecode: if p.has_tc { Ok(()) } else { Err("this sequence has no timecode track".into()) },
                snap: Ok(()),
                video: omf_counts.0,
                automation: omf_counts.1,
                clip_gain: omf_counts.2,
                fades: omf_counts.3,
                empty_tracks: if !v2 { Err("not possible in this older kind of OMF file".into()) } else if p.empty > 0 { Ok(p.empty) } else { Err("no empty tracks in this sequence".into()) },
                tracks: if v2 { Ok(()) } else { Err("not possible in this older kind of OMF file".into()) },
            },
            Err(e) => unavailable(false, e.to_string()),
        }
    }
}

fn unavailable(is_aaf: bool, why: String) -> Availability {
    Availability {
        is_aaf,
        timecode: Err(why.clone()),
        snap: Err(why.clone()),
        video: Err(why.clone()),
        automation: Err(why.clone()),
        clip_gain: Err(why.clone()),
        fades: Err(why.clone()),
        empty_tracks: Err(why.clone()),
        tracks: Err(why),
    }
}

/// Saves a prepared copy of `input` to `output`. Returns what was done, one note per change.
pub fn prepare(input: &Path, output: &Path, comp: MobId, o: &Options) -> Result<Vec<String>, Error> {
    if input.canonicalize().ok() == output.canonicalize().ok() && output.exists() {
        return Err(Error::Unsupported("choose a different name: the original is never overwritten".into()));
    }
    // Removing fades and snapping both change the gaps between clips, so they are done one after
    // the other: fades first, then everything else on that result.
    if o.remove_fades && o.snap_fps.is_some() && is_aaf(input) {
        let mid = output.with_extension("fades-step.aaf");
        let mut notes = prepare(input, &mid, comp, &Options { remove_fades: true, ..Options::default() })?;
        let rest = prepare(&mid, output, comp, &Options { remove_fades: false, ..o.clone() });
        let _ = std::fs::remove_file(&mid);
        notes.extend(rest?);
        return Ok(notes);
    }
    let tmp = output.with_extension(format!("{}.part", output.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default()));
    let aaf = is_aaf(input);
    let mut notes = Vec::new();
    if let Some(tc) = o.timecode {
        notes.push(format!("start timecode set ({} frames at {} fps{})", tc.start, tc.fps, if tc.drop { " drop frame" } else { "" }));
    }
    let result = (|| {
        if aaf {
            let empty = empty_flags(input, comp)?;
            let mut f = AafFile::open(input)?;
            let plan = plan_aaf(&mut f, comp, o, &empty)?;
            drop(f);
            notes.extend(plan.notes);
            write_aaf(input, &tmp, &plan.writes)?;
        } else {
            let empty = empty_flags(input, comp)?;
            let f = OmfFile::open(input)?;
            let plan = plan_omf(&f, comp, o, &empty)?;
            write_omf(input, &tmp, &plan, &f)?;
            notes.extend(plan.notes);
        }
        if o.remove_fades {
            let removed = session_fades(input, comp).saturating_sub(session_fades(&tmp, comp));
            for n in notes.iter_mut() {
                if let Some(extra) = n.strip_prefix("fades:") {
                    *n = format!("{removed} fade{} removed{extra}", if removed == 1 { "" } else { "s" });
                }
            }
        }
        if let Some(n) = verify(input, &tmp, comp, o)? {
            if n > 0 {
                notes.push(format!("{n} clip{} still off the frame grid", if n == 1 { "" } else { "s" }));
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            std::fs::rename(&tmp, output)?;
            Ok(notes)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Saves a prepared copy of `input` (OMF or AAF) as an AAF at `output`.
///
/// An OMF is first edited as an OMF (timecode, snapping, tracks, names), then converted to
/// AAF, then the AAF-only options (video, automation, clip gain) are applied to the AAF.
/// Every step is read back and checked; the intermediate files are removed.
pub fn prepare_to_aaf(input: &Path, output: &Path, comp: MobId, o: &Options) -> Result<Vec<String>, Error> {
    if input.canonicalize().ok() == output.canonicalize().ok() && output.exists() {
        return Err(Error::Unsupported("choose a different name: the original is never overwritten".into()));
    }
    if is_aaf(input) {
        return prepare(input, output, comp, o);
    }
    let part = |ext: &str| output.with_extension(format!("{ext}.part"));
    let (omf_tmp, aaf_tmp) = (part("prep-omf"), part("prep-aaf"));
    let result = (|| {
        let omf_opts = Options { remove_video: false, remove_automation: false, remove_clip_gain: false, remove_fades: false, ..o.clone() };
        let aaf_opts = Options { remove_video: o.remove_video, remove_automation: o.remove_automation, remove_clip_gain: o.remove_clip_gain, remove_fades: o.remove_fades, ..Options::default() };
        let omf_changes = omf_opts.timecode.is_some() || omf_opts.snap_fps.is_some() || omf_opts.remove_empty_tracks || !omf_opts.remove_tracks.is_empty() || omf_opts.track_names.is_some();
        let aaf_changes = aaf_opts.remove_video || aaf_opts.remove_automation || aaf_opts.remove_clip_gain || aaf_opts.remove_fades;
        let mut notes = Vec::new();
        let src = if omf_changes {
            notes.extend(prepare(input, &omf_tmp, comp, &omf_opts)?);
            omf_tmp.clone()
        } else {
            input.to_path_buf()
        };
        let converted = if aaf_changes { aaf_tmp.clone() } else { output.to_path_buf() };
        let r = crate::convert_file(&src, &converted)?;
        notes.push(format!("converted to AAF ({} tracks, {} clips)", r.tracks, r.clips));
        if aaf_changes {
            // The converted file keeps the sequence's id; fall back to its first sequence.
            let p = crate::read_any(&converted)?;
            let comp2 = if p.mobs.iter().any(|m| m.id == comp && matches!(m.kind, MobKind::Composition)) {
                comp
            } else {
                crate::session::compositions(&p).first().map(|c| p.mobs[c.0].id).ok_or_else(|| Error::Corrupt("the converted file has no sequence".into()))?
            };
            notes.extend(prepare(&converted, output, comp2, &aaf_opts)?);
        }
        Ok(notes)
    })();
    let _ = std::fs::remove_file(&omf_tmp);
    let _ = std::fs::remove_file(&aaf_tmp);
    result
}

/// Video tracks, automation curves and clip gain settings of an OMF's sequence: these are
/// removed after converting to AAF.
fn omf_counts(path: &Path, comp: MobId) -> (Result<usize, String>, Result<usize, String>, Result<usize, String>, Result<usize, String>) {
    let read = || -> Result<(usize, usize, usize, usize), Error> {
        let p = crate::read_any(path)?;
        let i = p.mobs.iter().position(|m| m.id == comp && matches!(m.kind, MobKind::Composition)).ok_or_else(|| Error::Corrupt("the sequence was not found in the file".into()))?;
        let s = Session::build(&p, i);
        let auto = s.tracks.iter().map(|t| t.automation.len()).sum();
        let gain = s.tracks.iter().flat_map(|t| &t.clips).filter(|c| !c.gains.is_empty()).count();
        let fades = s.tracks.iter().flat_map(|t| &t.clips).map(|c| (c.fade_in > 0.0) as usize + (c.fade_out > 0.0) as usize).sum();
        Ok((count_video(&p, comp), auto, gain, fades))
    };
    match read() {
        Ok((v, a, g, fd)) => (
            if v > 0 { Ok(v) } else { Err("no video track in this file".into()) },
            if a > 0 { Ok(a) } else { Err("no automation in this file".into()) },
            if g > 0 { Ok(g) } else { Err("no clip gain in this file".into()) },
            if fd > 0 { Ok(fd) } else { Err("no fades in this file".into()) },
        ),
        Err(e) => (Err(e.to_string()), Err(e.to_string()), Err(e.to_string()), Err(e.to_string())),
    }
}

/// How many fades (fade ins and fade outs of clips) the sequence shows.
fn session_fades(path: &Path, comp: MobId) -> usize {
    let Ok(p) = crate::read_any(path) else { return 0 };
    let Some(i) = p.mobs.iter().position(|m| m.id == comp && matches!(m.kind, MobKind::Composition)) else { return 0 };
    Session::build(&p, i).tracks.iter().flat_map(|t| &t.clips).map(|c| (c.fade_in > 0.0) as usize + (c.fade_out > 0.0) as usize).sum()
}

/// For each audio track of the sequence, in viewer order, whether it has no clips.
fn empty_flags(path: &Path, comp: MobId) -> Result<Vec<bool>, Error> {
    let p = crate::read_any(path)?;
    let i = p.mobs.iter().position(|m| m.id == comp && matches!(m.kind, MobKind::Composition)).ok_or_else(|| Error::Corrupt("the sequence was not found in the file".into()))?;
    Ok(Session::build(&p, i).tracks.iter().map(|t| t.clips.is_empty()).collect())
}

/// How many clips do not start on a frame boundary.
pub fn off_grid(s: &Session, fps: f64) -> usize {
    s.tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| {
            let f = c.start * fps;
            (f - f.round()).abs() > 1e-3
        })
        .count()
}

/// Reads the new file back and checks it says what was intended and nothing else changed.
/// Returns how many clips are off the frame grid after snapping.
fn verify(before: &Path, after: &Path, comp: MobId, o: &Options) -> Result<Option<usize>, Error> {
    let p0 = crate::read_any(before)?;
    let p1 = crate::read_any(after).map_err(|e| Error::Unsupported(format!("the new file could not be read back ({e}), so nothing was saved")))?;
    let idx = |p: &Project| p.mobs.iter().position(|m| m.id == comp && matches!(m.kind, MobKind::Composition));
    let (Some(i0), Some(i1)) = (idx(&p0), idx(&p1)) else {
        return Err(Error::Unsupported("the check of the new file failed (sequence missing), so nothing was saved".into()));
    };
    let (s0, s1) = (Session::build(&p0, i0), Session::build(&p1, i1));
    let mut bad: Vec<&str> = Vec::new();
    let gone = |k: usize| (o.remove_empty_tracks && s0.tracks[k].clips.is_empty()) || o.remove_tracks.contains(&k);
    let kept: Vec<(usize, &crate::session::Track)> = s0.tracks.iter().enumerate().filter(|(k, _)| !gone(*k)).collect();
    let clips0 = kept.iter().map(|(_, t)| t.clips.len()).sum::<usize>();
    let clips1 = s1.tracks.iter().map(|t| t.clips.len()).sum::<usize>();
    if kept.len() != s1.tracks.len() || clips0 != clips1 {
        bad.push("track or clip count");
    }
    if let Some(names) = &o.track_names {
        for ((k, t0), t1) in kept.iter().zip(&s1.tracks) {
            let want = names.get(*k).map(|n| n.trim()).filter(|n| !n.is_empty()).unwrap_or(&t0.name);
            if t1.name != want {
                bad.push("track names");
            }
        }
    }
    match o.timecode {
        Some(tc) => match s1.timecode {
            Some(t) if t.frames == tc.start && t.fps == tc.fps && t.drop == tc.drop => {}
            _ => bad.push("timecode"),
        },
        None => {
            if s0.timecode.map(|t| (t.frames, t.fps, t.drop)) != s1.timecode.map(|t| (t.frames, t.fps, t.drop)) {
                bad.push("timecode changed");
            }
        }
    }
    let v0 = count_video(&p0, comp);
    let v1 = count_video(&p1, comp);
    if (o.remove_video && v1 != 0) || (!o.remove_video && v0 != v1) {
        bad.push("video track");
    }
    let left = o.snap_fps.map(|fps| off_grid(&s1, fps));
    let varying = |t: &crate::session::Track| t.automation.iter().filter(|e| e.is_varying()).count() + t.clips.iter().flat_map(|c| &c.gains).filter(|e| e.is_varying()).count();
    let constant_gain = |c: &crate::session::Clip| c.gains.iter().filter(|e: &&Envelope| !e.is_varying()).map(|e| e.at(c.start)).product::<f64>();
    for ((_, t0), t1) in kept.iter().zip(&s1.tracks) {
        let (a0, a1) = (varying(t0), varying(t1));
        if (o.remove_automation && a1 != 0) || (!o.remove_automation && a0 != a1) {
            bad.push("automation");
        }
        for (c0, c1) in t0.clips.iter().zip(&t1.clips) {
            let same_src = c0.sources.iter().map(|s| s.map(|s| s0.files[s.file].name.clone())).collect::<Vec<_>>()
                == c1.sources.iter().map(|s| s.map(|s| s1.files[s.file].name.clone())).collect::<Vec<_>>();
            if !same_src || (c0.len - c1.len).abs() > 1e-6 || (c0.offset - c1.offset).abs() > 1e-6 {
                bad.push("clip content");
            }
            if o.snap_fps.is_none() && (c0.start - c1.start).abs() > 1e-6 {
                bad.push("clip position");
            }
            if let Some(fps) = o.snap_fps {
                if (c0.start - c1.start).abs() > 1.0 / fps + 1e-6 {
                    bad.push("clip moved more than a frame");
                }
            }
            let want = if o.remove_clip_gain { 1.0 } else { constant_gain(c0) };
            if (constant_gain(c1) - want).abs() > 1e-6 {
                bad.push("clip gain");
            }
        }
    }
    if o.remove_fades {
        // Clips next to a gap have no fade left; crossfades between touching clips are as before.
        for ((_, t0), t1) in kept.iter().zip(&s1.tracks) {
            let touching = |a: &crate::session::Clip, b: &crate::session::Clip| b.start <= a.end() + 1e-6;
            for (i, (c0, c1)) in t0.clips.iter().zip(&t1.clips).enumerate() {
                let prev = i.checked_sub(1).map(|k| &t1.clips[k]);
                let next = t1.clips.get(i + 1);
                if prev.map(|p| touching(p, c1)).unwrap_or(false) {
                    if (c1.fade_in - c0.fade_in).abs() > 1e-6 {
                        bad.push("crossfade changed");
                    }
                } else if c1.fade_in > 1e-9 {
                    bad.push("fade in left");
                }
                if next.map(|n| touching(c1, n)).unwrap_or(false) {
                    if (c1.fade_out - c0.fade_out).abs() > 1e-6 {
                        bad.push("crossfade changed");
                    }
                } else if c1.fade_out > 1e-9 {
                    bad.push("fade out left");
                }
            }
        }
    }
    if bad.is_empty() {
        Ok(left)
    } else {
        bad.dedup();
        Err(Error::Unsupported(format!("the check of the new file failed ({}), so nothing was saved", bad.join(", "))))
    }
}
