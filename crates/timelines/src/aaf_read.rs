//! Reads AAF files (structured storage) into the format-neutral model, so that the viewer can
//! show and play AAFs as well as OMFs.
//!
//! Only what a timeline needs is read: compositions, master and source mobs, sequences, clips,
//! fillers, transitions, gain operations, timecode and the audio essence (embedded or linked).
//! Objects are recognised by the properties they carry, so files that use extension classes
//! (Avid, Pro Tools) still open.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::model::*;
use crate::Error;

type Cf = cfb::CompoundFile<crate::cfb_repair::Reader>;

const SF_STREAM: u16 = 0x42;
const SF_STRONG: u16 = 0x22;
const SF_STRONG_VECTOR: u16 = 0x32;
const SF_STRONG_SET: u16 = 0x3a;
const SF_WEAK: u16 = 0x02;

/// One AAF object: its storage path, class id and raw properties.
#[derive(Clone)]
pub struct Node {
    pub path: String,
    pub class: String,
    pub props: HashMap<u16, (u16, Vec<u8>)>,
    /// Property ids in the order they are stored.
    pub order: Vec<u16>,
}

impl Node {
    /// The properties stream for this node's current properties.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0x4c, 0x20];
        let pids: Vec<u16> = self.order.iter().copied().filter(|p| self.props.contains_key(p)).collect();
        out.extend((pids.len() as u16).to_le_bytes());
        for p in &pids {
            let (fmt, d) = &self.props[p];
            out.extend(p.to_le_bytes());
            out.extend(fmt.to_le_bytes());
            out.extend((d.len() as u16).to_le_bytes());
        }
        for p in &pids {
            out.extend(&self.props[p].1);
        }
        out
    }
    pub fn set(&mut self, pid: u16, fmt: u16, data: Vec<u8>) {
        if !self.props.contains_key(&pid) {
            self.order.push(pid);
        }
        self.props.insert(pid, (fmt, data));
    }
    pub fn data(&self, pid: u16) -> Option<&[u8]> {
        self.props.get(&pid).map(|(_, d)| d.as_slice())
    }
    pub(crate) fn has(&self, pid: u16) -> bool {
        self.props.contains_key(&pid)
    }
    pub(crate) fn u8(&self, pid: u16) -> Option<u8> {
        self.data(pid).and_then(|d| d.first().copied())
    }
    pub(crate) fn u16(&self, pid: u16) -> Option<u16> {
        let d = self.data(pid)?;
        (d.len() >= 2).then(|| u16::from_le_bytes([d[0], d[1]]))
    }
    pub(crate) fn u32(&self, pid: u16) -> Option<u32> {
        let d = self.data(pid)?;
        (d.len() >= 4).then(|| u32::from_le_bytes([d[0], d[1], d[2], d[3]]))
    }
    pub(crate) fn i64(&self, pid: u16) -> Option<i64> {
        let d = self.data(pid)?;
        match d.len() {
            8.. => Some(i64::from_le_bytes(d[..8].try_into().unwrap())),
            4 => Some(i32::from_le_bytes(d[..4].try_into().unwrap()) as i64),
            _ => None,
        }
    }
    pub(crate) fn rational(&self, pid: u16) -> Option<Rational> {
        let d = self.data(pid)?;
        rational_at(d)
    }
    pub(crate) fn string(&self, pid: u16) -> Option<String> {
        self.data(pid).map(utf16z).filter(|s| !s.is_empty())
    }
    pub(crate) fn auid(&self, pid: u16) -> Option<String> {
        let d = self.data(pid)?;
        (d.len() >= 16).then(|| Uuid::from_bytes_le(d[..16].try_into().unwrap()).to_string())
    }
    /// The identification (AUID) a weak reference points at.
    pub(crate) fn weak(&self, pid: u16) -> Option<String> {
        let (fmt, d) = self.props.get(&pid)?;
        if *fmt != SF_WEAK || d.len() < 5 {
            return None;
        }
        let size = d[4] as usize;
        (size == 16 && d.len() >= 21).then(|| Uuid::from_bytes_le(d[5..21].try_into().unwrap()).to_string())
    }
    pub(crate) fn mob_id(&self, pid: u16) -> Option<MobId> {
        let d = self.data(pid)?;
        (d.len() >= 32).then(|| MobId(d[..32].try_into().unwrap()))
    }
    /// Class code of the standard AAF classes ("0d010101-0101-XX00-...") or 0.
    pub(crate) fn code(&self) -> u8 {
        let c = &self.class;
        if c.starts_with("0d010101-0101-") && c.ends_with("-060e-2b3402060101") {
            u8::from_str_radix(&c[14..16], 16).unwrap_or(0)
        } else {
            0
        }
    }
}

fn rational_at(d: &[u8]) -> Option<Rational> {
    (d.len() >= 8).then(|| {
        Rational::new(i32::from_le_bytes(d[0..4].try_into().unwrap()), i32::from_le_bytes(d[4..8].try_into().unwrap()))
    })
}

fn utf16z(d: &[u8]) -> String {
    let units: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// Indirect values: byte order, the value's type AUID, then the value.
fn indirect_rational(d: &[u8]) -> Option<Rational> {
    if d.len() >= 25 && d[0] == 0x4c {
        rational_at(&d[17..])
    } else if d.len() >= 25 && d[0] == 0x42 {
        let b = &d[17..];
        Some(Rational::new(i32::from_be_bytes(b[0..4].try_into().unwrap()), i32::from_be_bytes(b[4..8].try_into().unwrap())))
    } else {
        None
    }
}

mod ids {
    pub const SOUND: [&str; 2] = ["01030202-0200-0000-060e-2b3404010101", "78e1ebe1-6cef-11d2-807d-006008143e6f"];
    pub const PICTURE: [&str; 4] = [
        "01030202-0100-0000-060e-2b3404010101",
        "6f3c8ce1-6cef-11d2-807d-006008143e6f",
        "05cba731-1daa-11d3-80ad-006008143e6f",
        "05cba732-1daa-11d3-80ad-006008143e6f",
    ];
    pub const TIMECODE: [&str; 2] = ["01030201-0100-0000-060e-2b3404010101", "7f275e81-77e5-11d2-807f-006008143e6f"];
    pub const PARAM_AMPLITUDE: &str = "e4962321-2267-11d3-8a4c-0050040ef7d2";
    pub const PARAM_LEVEL: &str = "e4962320-2267-11d3-8a4c-0050040ef7d2";
    pub const INTERP_CONSTANT: &str = "5b6c85a5-0ede-11d3-80a9-006008143e6f";
    pub const INTERP_LOG: &str = "15829ec3-1f24-458a-960d-c65bb23c2aa1";
    pub const INTERP_POWER: &str = "c09153f7-bd18-4e5a-ad09-cbdd654fa001";
    pub const USAGE_TOP_LEVEL: &str = "0d010102-0101-0007-060e-2b3404010101";
    pub const USAGE_LOWER_LEVEL: &str = "0d010102-0101-0006-060e-2b3404010101";
}

pub struct AafFile {
    path: PathBuf,
    cf: Cf,
    warnings: Vec<String>,
    warned: std::collections::HashSet<String>,
    /// Operation names seen, by AUID (filled from the dictionary for diagnostics).
    op_names: HashMap<String, String>,
}

impl AafFile {
    pub fn open(path: &Path) -> Result<AafFile, Error> {
        let (cf, repaired) = crate::cfb_repair::open_read(path)
            .map_err(|e| Error::NotOmf(format!("not an AAF (structured storage) file: {e}")))?;
        let mut a = AafFile {
            path: path.to_path_buf(),
            cf,
            warnings: Vec::new(),
            warned: Default::default(),
            op_names: HashMap::new(),
        };
        if !a.cf.exists("/Header-2") {
            return Err(Error::NotOmf("this structured storage file is not an AAF (no header)".into()));
        }
        if repaired {
            a.warn("the file's FAT index (DIFAT) was not closed off properly by the program that wrote it; read it anyway".into());
        }
        Ok(a)
    }

    fn warn(&mut self, msg: String) {
        if self.warned.insert(msg.clone()) {
            self.warnings.push(msg);
        }
    }

    pub fn node(&mut self, path: &str) -> Result<Node, Error> {
        let class = self.cf.entry(path).map(|e| e.clsid().to_string()).unwrap_or_default();
        let ppath = if path == "/" { "/properties".to_string() } else { format!("{path}/properties") };
        let mut buf = Vec::new();
        self.cf
            .open_stream(&ppath)
            .and_then(|mut s| s.read_to_end(&mut buf))
            .map_err(|e| Error::Corrupt(format!("cannot read {ppath}: {e}")))?;
        let mut props = HashMap::new();
        let mut order = Vec::new();
        if buf.len() >= 4 && buf[0] == 0x4c {
            let count = u16::from_le_bytes([buf[2], buf[3]]) as usize;
            let mut off = 4 + count * 6;
            for i in 0..count {
                let e = 4 + i * 6;
                if e + 6 > buf.len() {
                    break;
                }
                let pid = u16::from_le_bytes([buf[e], buf[e + 1]]);
                let fmt = u16::from_le_bytes([buf[e + 2], buf[e + 3]]);
                let size = u16::from_le_bytes([buf[e + 4], buf[e + 5]]) as usize;
                let end = (off + size).min(buf.len());
                props.insert(pid, (fmt, buf[off.min(end)..end].to_vec()));
                order.push(pid);
                off += size;
            }
        }
        Ok(Node { path: path.to_string(), class, props, order })
    }

    pub(crate) fn child_path(parent: &Node, name: &str) -> String {
        if parent.path == "/" { format!("/{name}") } else { format!("{}/{name}", parent.path) }
    }

    pub(crate) fn strong(&mut self, n: &Node, pid: u16) -> Option<Node> {
        let (fmt, d) = n.props.get(&pid)?;
        if *fmt != SF_STRONG {
            return None;
        }
        let p = Self::child_path(n, &utf16z(d));
        self.node(&p).ok()
    }

    pub(crate) fn index(&mut self, n: &Node, name: &str) -> Option<Vec<u8>> {
        let mut buf = Vec::new();
        self.cf.open_stream(Self::child_path(n, &format!("{name} index"))).ok()?.read_to_end(&mut buf).ok()?;
        Some(buf)
    }

    /// The index stream of a strong reference vector or set: its path, its bytes, where the
    /// entries start, their size, and each entry's element (None if it cannot be read).
    pub(crate) fn collection_entries(&mut self, n: &Node, pid: u16) -> Option<(String, Vec<u8>, usize, usize, Vec<Option<Node>>)> {
        let (fmt, d) = n.props.get(&pid).cloned()?;
        let name = utf16z(&d);
        let ix = self.index(n, &name)?;
        if ix.len() < 12 {
            return None;
        }
        let (first, stride) = match fmt {
            SF_STRONG_VECTOR => (12, 4),
            SF_STRONG_SET if ix.len() >= 15 => (15, 8 + ix[14] as usize),
            _ => return None,
        };
        let count = u32::from_le_bytes(ix[0..4].try_into().unwrap()) as usize;
        let mut nodes = Vec::new();
        for i in 0..count {
            let o = first + i * stride;
            if o + 4 > ix.len() {
                break;
            }
            let k = u32::from_le_bytes(ix[o..o + 4].try_into().unwrap());
            let p = Self::child_path(n, &format!("{name}{{{k:x}}}"));
            nodes.push(self.node(&p).ok());
        }
        Some((Self::child_path(n, &format!("{name} index")), ix, first, stride, nodes))
    }

    /// Elements of a strong reference vector or set, in order.
    pub(crate) fn collection(&mut self, n: &Node, pid: u16) -> Vec<Node> {
        let Some((fmt, d)) = n.props.get(&pid).cloned() else { return Vec::new() };
        let name = utf16z(&d);
        let Some(ix) = self.index(n, &name) else { return Vec::new() };
        if ix.len() < 12 {
            return Vec::new();
        }
        let count = u32::from_le_bytes(ix[0..4].try_into().unwrap()) as usize;
        let mut keys = Vec::new();
        match fmt {
            SF_STRONG_VECTOR => {
                for i in 0..count {
                    let o = 12 + i * 4;
                    if o + 4 <= ix.len() {
                        keys.push(u32::from_le_bytes(ix[o..o + 4].try_into().unwrap()));
                    }
                }
            }
            SF_STRONG_SET => {
                if ix.len() < 15 {
                    return Vec::new();
                }
                let key_size = ix[14] as usize;
                let stride = 8 + key_size;
                for i in 0..count {
                    let o = 15 + i * stride;
                    if o + 4 <= ix.len() {
                        keys.push(u32::from_le_bytes(ix[o..o + 4].try_into().unwrap()));
                    }
                }
            }
            _ => return Vec::new(),
        }
        keys.into_iter()
            .filter_map(|k| {
                let p = Self::child_path(n, &format!("{name}{{{k:x}}}"));
                self.node(&p).ok()
            })
            .collect()
    }

    pub(crate) fn stream_path(&self, n: &Node, pid: u16) -> Option<String> {
        let (fmt, d) = n.props.get(&pid)?;
        if *fmt != SF_STREAM || d.is_empty() {
            return None;
        }
        Some(Self::child_path(n, &utf16z(&d[1..])))
    }

    pub(crate) fn kind_of(&self, n: &Node) -> MediaKind {
        match n.weak(0x0201) {
            Some(k) if ids::SOUND.contains(&k.as_str()) => MediaKind::Sound,
            Some(k) if ids::PICTURE.contains(&k.as_str()) => MediaKind::Picture,
            Some(k) if ids::TIMECODE.contains(&k.as_str()) => MediaKind::Timecode,
            _ => MediaKind::Other,
        }
    }

    fn level(&mut self, p: &Node) -> Option<Level> {
        if let Some(d) = p.data(0x4d01) {
            return indirect_rational(d).map(Level::Constant);
        }
        if p.has(0x4e02) {
            let interp = match p.weak(0x4e01).as_deref() {
                Some(ids::INTERP_CONSTANT) => Interp::Constant,
                Some(ids::INTERP_LOG) => Interp::Log,
                Some(ids::INTERP_POWER) => Interp::Power,
                _ => Interp::Linear,
            };
            let mut points = Vec::new();
            for cp in self.collection(p, 0x4e02) {
                if let (Some(time), Some(value)) = (cp.rational(0x1a03), cp.data(0x1a02).and_then(indirect_rational)) {
                    points.push(ControlPoint { time, value });
                }
            }
            if points.is_empty() {
                return None;
            }
            return Some(Level::Varying { interp, points });
        }
        None
    }

    fn params(&mut self, op: &Node) -> Vec<(String, Level)> {
        let mut out = Vec::new();
        for p in self.collection(op, 0x0b03) {
            if let (Some(def), Some(l)) = (p.auid(0x4c01), self.level(&p)) {
                out.push((def, l));
            }
        }
        out
    }

    fn segment(&mut self, n: &Node, depth: usize) -> Result<Segment, Error> {
        if depth > 64 {
            return Err(Error::Corrupt("segments nested too deeply".into()));
        }
        let kind = self.kind_of(n);
        let length = n.i64(0x0202).unwrap_or(0);
        // Sequence
        if n.has(0x1001) {
            let mut items = Vec::new();
            for c in self.collection(n, 0x1001) {
                let s = self.segment(&c, depth + 1)?;
                items.push(s);
            }
            return Ok(Segment::Sequence { kind, length, items });
        }
        // Source clip (also catches extension subclasses)
        if n.has(0x1101) || n.has(0x1201) || n.code() == 0x11 {
            let fade = |len: Option<i64>, ty: Option<u8>| {
                len.filter(|l| *l > 0).map(|l| {
                    (l, match ty {
                        Some(0) => FadeType::None,
                        Some(2) => FadeType::Power,
                        _ => FadeType::Linear,
                    })
                })
            };
            return Ok(Segment::SourceClip {
                kind,
                length,
                start: n.i64(0x1201).unwrap_or(0),
                mob: n.mob_id(0x1101).unwrap_or(MobId::ZERO),
                slot: n.u32(0x1102).unwrap_or(0),
                fade_in: fade(n.i64(0x1202), n.u8(0x1203)),
                fade_out: fade(n.i64(0x1204), n.u8(0x1205)),
            });
        }
        // Transition
        if n.has(0x1801) {
            let cut_point = n.i64(0x1802).unwrap_or(0);
            let level = match self.strong(n, 0x1801) {
                Some(op) => self.params(&op).into_iter().find(|(d, _)| d == ids::PARAM_LEVEL).map(|(_, l)| l),
                None => None,
            };
            return Ok(Segment::Transition { kind, length, cut_point, level });
        }
        // Timecode
        if n.has(0x1502) {
            return Ok(Segment::Timecode {
                length,
                start: n.i64(0x1501).unwrap_or(0),
                fps: n.u16(0x1502).unwrap_or(25),
                drop: n.u8(0x1503).unwrap_or(0) != 0,
            });
        }
        // Operation group (gain, pan and other effects)
        if n.has(0x0b01) || n.has(0x0b02) {
            let inputs = self.collection(n, 0x0b02);
            let params = self.params(n);
            let gain = params.into_iter().find(|(d, _)| d == ids::PARAM_AMPLITUDE).map(|(_, l)| l);
            let Some(first) = inputs.first() else {
                return Ok(Segment::Filler { kind, length });
            };
            if gain.is_none() && kind == MediaKind::Sound && inputs.len() > 1 {
                // Audio Channel Combiner: one mono input per channel of a multichannel clip.
                let mut segs = Vec::new();
                for i in &inputs {
                    segs.push(self.segment(i, depth + 1)?);
                }
                return Ok(Segment::Channels { length, inputs: segs });
            }
            let input = self.segment(first, depth + 1)?;
            return Ok(match gain {
                Some(level) => Segment::Gain { length, level, input: Box::new(input) },
                None => {
                    if kind != MediaKind::Sound {
                        let name = n.weak(0x0b01).unwrap_or_default();
                        let name = self.op_names.get(&name).cloned().unwrap_or(name);
                        self.warn(format!("effect {name} is shown without its processing"));
                    }
                    input
                }
            });
        }
        // Nested scope: the last slot is the result
        if n.has(0x0c01) {
            let slots = self.collection(n, 0x0c01);
            if let Some(last) = slots.last() {
                return self.segment(last, depth + 1);
            }
        }
        // Selector: the selected segment
        if n.has(0x0f01) {
            if let Some(sel) = self.strong(n, 0x0f01) {
                return self.segment(&sel, depth + 1);
            }
        }
        // Essence group: the first choice
        if n.has(0x0501) {
            if let Some(c) = self.collection(n, 0x0501).first().cloned() {
                return self.segment(&c, depth + 1);
            }
        }
        // Pulldown: its input
        if n.has(0x0d01) {
            if let Some(i) = self.strong(n, 0x0d01) {
                return self.segment(&i, depth + 1);
            }
        }
        Ok(Segment::Filler { kind, length })
    }

    fn descriptor(&mut self, mob: &Node, ess: &HashMap<MobId, String>) -> Option<MobKind> {
        let mut d = self.strong(mob, 0x4701)?;
        // A multiple descriptor holds one descriptor per track; use the first audio one.
        if d.has(0x3f01) {
            let subs = self.collection(&d, 0x3f01);
            d = subs.into_iter().find(|s| s.has(0x3d07) || s.has(0x3101) || s.has(0x3801))?;
        }
        let (container, summary) = if let Some(s) = d.data(0x3101) {
            (AudioContainer::Aifc, s.to_vec())
        } else if let Some(s) = d.data(0x3801) {
            (AudioContainer::Wave, s.to_vec())
        } else if d.has(0x3d07) || d.has(0x3d03) || d.has(0x3d01) {
            (AudioContainer::Pcm, Vec::new())
        } else {
            return None; // tape, import, picture or other non-audio source
        };
        let (mut channels, mut bits, mut rate) = (1u16, 16u16, 0f64);
        let parsed = match container {
            AudioContainer::Aifc => crate::omf::parse_aifc(&summary),
            AudioContainer::Wave => crate::omf::parse_wave(&summary),
            AudioContainer::Pcm => None,
        };
        if let Some((c, b, r, _)) = parsed {
            channels = c;
            bits = b;
            rate = r;
        }
        if let Some(c) = d.u32(0x3d07) {
            channels = c as u16;
        }
        if let Some(b) = d.u32(0x3d01) {
            bits = b as u16;
        }
        let sample_rate = d
            .rational(0x3001)
            .or_else(|| d.rational(0x3d03))
            .unwrap_or_else(|| Rational::new(rate as i32, 1));
        let length = d.i64(0x3002).unwrap_or(0);
        let mut locs = Vec::new();
        for l in self.collection(&d, 0x2f01) {
            if let Some(u) = l.string(0x4001) {
                locs.push(u);
            }
        }
        let id = mob.mob_id(0x4401).unwrap_or(MobId::ZERO);
        let essence = if let Some(p) = ess.get(&id) {
            Essence::AafStream { file: self.path.clone(), stream: p.clone() }
        } else {
            let dir = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
            match crate::omf::find_external(&locs, &dir, mob.string(0x4402).as_deref()) {
                Some(p) => Essence::External { url: crate::omf::path_to_url(&p) },
                None => Essence::Missing,
            }
        };
        Some(MobKind::File {
            descriptor: AudioDescriptor { container, summary, sample_rate, length, channels, bits },
            essence,
            locator: locs.into_iter().next(),
        })
    }

    pub fn to_project(&mut self) -> Result<Project, Error> {
        let header = self.node("/Header-2")?;
        // Operation names for messages.
        if let Some(dict) = self.strong(&header, 0x3b04) {
            for od in self.collection(&dict, 0x2603) {
                if let (Some(id), Some(name)) = (od.auid(0x1b01), od.string(0x1b02)) {
                    self.op_names.insert(id, name);
                }
            }
        }
        let content = self.strong(&header, 0x3b03).ok_or_else(|| Error::Corrupt("AAF has no content".into()))?;

        let mut ess = HashMap::new();
        for e in self.collection(&content, 0x1902) {
            if let (Some(id), Some(p)) = (e.mob_id(0x2701), self.stream_path(&e, 0x2702)) {
                ess.insert(id, p);
            }
        }

        let mut mobs = Vec::new();
        let mut usage = HashMap::new();
        for m in self.collection(&content, 0x1901) {
            let id = m.mob_id(0x4401).unwrap_or(MobId::ZERO);
            let kind = if m.has(0x4701) {
                match self.descriptor(&m, &ess) {
                    Some(k) => k,
                    None => continue,
                }
            } else if m.code() == 0x36 {
                MobKind::Master
            } else {
                MobKind::Composition
            };
            if let Some(u) = m.auid(0x4408) {
                usage.insert(id, u);
            }
            let mut slots = Vec::new();
            for s in self.collection(&m, 0x4403) {
                let Some(seg) = self.strong(&s, 0x4803) else { continue };
                let segment = self.segment(&seg, 0)?;
                slots.push(Slot {
                    id: s.u32(0x4801).unwrap_or(slots.len() as u32 + 1),
                    name: s.string(0x4802),
                    edit_rate: s.rational(0x4b01).unwrap_or(Rational::new(25, 1)),
                    origin: s.i64(0x4b02).unwrap_or(0),
                    physical_track: s.u32(0x4804),
                    segment,
                });
            }
            mobs.push(Mob { id, name: m.string(0x4402), kind, slots, comments: Vec::new() });
        }
        if !mobs.iter().any(|m| matches!(m.kind, MobKind::Composition)) {
            return Err(Error::Unsupported("the AAF contains no composition (sequence)".into()));
        }
        // Put top-level compositions first; lower-level ones are usually nested sequences.
        mobs.sort_by_key(|m| match (&m.kind, usage.get(&m.id).map(String::as_str)) {
            (MobKind::Composition, Some(ids::USAGE_TOP_LEVEL)) => 0,
            (MobKind::Composition, Some(ids::USAGE_LOWER_LEVEL)) => 2,
            (MobKind::Composition, _) => 1,
            (MobKind::Master, _) => 3,
            _ => 4,
        });
        let name = mobs
            .iter()
            .find(|m| matches!(m.kind, MobKind::Composition))
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
        Ok(Project { origin: None, name, mobs, warnings: std::mem::take(&mut self.warnings) })
    }

    /// Reads a whole stream (used for embedded essence).
    pub fn read_stream(path: &Path, stream: &str) -> Result<Vec<u8>, Error> {
        let (mut cf, _) = crate::cfb_repair::open_read(path)?;
        let mut buf = Vec::new();
        cf.open_stream(stream)?.read_to_end(&mut buf)?;
        Ok(buf)
    }
}
