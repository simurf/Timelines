//! AAF writer.
//!
//! AAF files are Microsoft Compound File Binary ("structured storage") containers in which
//! every object is a storage holding a `properties` stream, with child objects in
//! sub-storages. The class and type definitions (the "MetaDictionary") and the standard
//! definitions (data kinds, codecs, effects) are written from an embedded template that was
//! generated once with pyaaf2 (see `tools/make_template.py`); everything describing the
//! actual edit is generated here.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use uuid::Uuid;

use crate::bento;
use crate::model::*;
use crate::Error;

static TEMPLATE: &[u8] = include_bytes!("../assets/template.bin");

// Stored property formats.
const SF_DATA: u16 = 0x82;
const SF_DATA_STREAM: u16 = 0x42;
const SF_STRONG: u16 = 0x22;
const SF_STRONG_VECTOR: u16 = 0x32;
const SF_STRONG_SET: u16 = 0x3a;
const SF_WEAK: u16 = 0x02;

/// AAF signature written into the compound file header CLSID (4 KiB sector AAF files).
const AAF_SIGNATURE: [u8; 16] = [
    0x01, 0x02, 0x01, 0x0d, 0x00, 0x02, 0x00, 0x00, 0x06, 0x0e, 0x2b, 0x34, 0x03, 0x02, 0x01, 0x01,
];

fn auid(s: &str) -> Uuid {
    Uuid::parse_str(s).expect("valid AUID literal")
}
fn auid_le(s: &str) -> [u8; 16] {
    auid(s).to_bytes_le()
}

mod class {
    pub const ROOT: &str = "b3b398a5-1c90-11d4-8053-080036210804";
    pub const HEADER: &str = "0d010101-0101-2f00-060e-2b3402060101";
    pub const IDENTIFICATION: &str = "0d010101-0101-3000-060e-2b3402060101";
    pub const TAGGED_VALUE: &str = "0d010101-0101-3f00-060e-2b3402060101";
    pub const CONTENT: &str = "0d010101-0101-1800-060e-2b3402060101";
    pub const COMPOSITION_MOB: &str = "0d010101-0101-3500-060e-2b3402060101";
    pub const MASTER_MOB: &str = "0d010101-0101-3600-060e-2b3402060101";
    pub const SOURCE_MOB: &str = "0d010101-0101-3700-060e-2b3402060101";
    pub const TIMELINE_SLOT: &str = "0d010101-0101-3b00-060e-2b3402060101";
    pub const SEQUENCE: &str = "0d010101-0101-0f00-060e-2b3402060101";
    pub const FILLER: &str = "0d010101-0101-0900-060e-2b3402060101";
    pub const SOURCE_CLIP: &str = "0d010101-0101-1100-060e-2b3402060101";
    pub const TRANSITION: &str = "0d010101-0101-1700-060e-2b3402060101";
    pub const OPERATION_GROUP: &str = "0d010101-0101-0a00-060e-2b3402060101";
    pub const CONSTANT_VALUE: &str = "0d010101-0101-3d00-060e-2b3402060101";
    pub const VARYING_VALUE: &str = "0d010101-0101-3e00-060e-2b3402060101";
    pub const CONTROL_POINT: &str = "0d010101-0101-1900-060e-2b3402060101";
    pub const TIMECODE: &str = "0d010101-0101-1400-060e-2b3402060101";
    pub const AIFC_DESCRIPTOR: &str = "0d010101-0101-2600-060e-2b3402060101";
    pub const TAPE_DESCRIPTOR: &str = "0d010101-0101-2e00-060e-2b3402060101";
    pub const FILM_DESCRIPTOR: &str = "0d010101-0101-2d00-060e-2b3402060101";
    pub const WAVE_DESCRIPTOR: &str = "0d010101-0101-2c00-060e-2b3402060101";
    pub const NETWORK_LOCATOR: &str = "0d010101-0101-3200-060e-2b3402060101";
    pub const ESSENCE_DATA: &str = "0d010101-0101-2300-060e-2b3402060101";
}

mod def {
    pub const DATA_SOUND: &str = "01030202-0200-0000-060e-2b3404010101";
    pub const DATA_PICTURE: &str = "01030202-0100-0000-060e-2b3404010101";
    pub const DATA_TIMECODE: &str = "01030201-0100-0000-060e-2b3404010101";
    pub const OP_MONO_AUDIO_GAIN: &str = "9d2ea894-0968-11d3-8a38-0050040ef7d2";
    pub const OP_MONO_AUDIO_DISSOLVE: &str = "0c3bea41-fc05-11d2-8a29-0050040ef7d2";
    pub const PARAM_AMPLITUDE: &str = "e4962321-2267-11d3-8a4c-0050040ef7d2";
    pub const PARAM_LEVEL: &str = "e4962320-2267-11d3-8a4c-0050040ef7d2";
    pub const INTERP_LINEAR: &str = "5b6c85a4-0ede-11d3-80a9-006008143e6f";
    pub const INTERP_CONSTANT: &str = "5b6c85a5-0ede-11d3-80a9-006008143e6f";
    pub const INTERP_LOG: &str = "15829ec3-1f24-458a-960d-c65bb23c2aa1";
    pub const INTERP_POWER: &str = "c09153f7-bd18-4e5a-ad09-cbdd654fa001";
    pub const CONTAINER_AAF: &str = "4313b571-d8ba-11d2-809b-006008143e6f";
    pub const CONTAINER_EXTERNAL: &str = "4313b572-d8ba-11d2-809b-006008143e6f";
    pub const CODEC_AIFC: &str = "4b1c1a45-03f2-11d4-80fb-006008143e6f";
    pub const CODEC_WAVE: &str = "820f09b1-eb9b-11d2-809f-006008143e6f";
    pub const TYPE_RATIONAL: &str = "03010100-0000-0000-060e-2b3401040101";
    pub const USAGE_TOP_LEVEL: &str = "0d010102-0101-0007-060e-2b3404010101";
    pub const OP_PATTERN_EDIT_PROTOCOL: &str = "0d011201-0100-0000-060e-2b3404010105";
}

/// Dictionary property ids (pid paths of weak reference targets).
const PID_HEADER: u16 = 0x0002;
const PID_DICTIONARY: u16 = 0x3b04;
const PID_OPERATION_DEFS: u16 = 0x2603;
const PID_DATA_DEFS: u16 = 0x2605;
const PID_CODEC_DEFS: u16 = 0x2607;
const PID_CONTAINER_DEFS: u16 = 0x2608;
const PID_INTERP_DEFS: u16 = 0x2609;
const PID_DEF_IDENTIFICATION: u16 = 0x1b01;

enum Prop {
    Data(Vec<u8>),
    Strong(&'static str, Obj),
    /// Strong reference to a child that the template already provides.
    StrongExisting(&'static str),
    Vector(&'static str, Vec<Obj>),
    /// Set of objects keyed by a 32-byte MobID property.
    Set { name: &'static str, key_pid: u16, items: Vec<([u8; 32], Obj)> },
    Weak { table: u16, key: [u8; 16] },
    Stream(&'static str, StreamSource),
}

enum StreamSource {
    Omf { path: std::path::PathBuf, value: bento::Value },
    Bytes(std::sync::Arc<Vec<u8>>),
}

struct Obj {
    class: Uuid,
    props: Vec<(u16, Prop)>,
}

impl Obj {
    fn new(class: &str) -> Obj {
        Obj { class: auid(class), props: Vec::new() }
    }
    fn data(mut self, pid: u16, d: impl Into<Vec<u8>>) -> Self {
        self.props.push((pid, Prop::Data(d.into())));
        self
    }
    fn prop(mut self, pid: u16, p: Prop) -> Self {
        self.props.push((pid, p));
        self
    }
}

fn utf16z(s: &str) -> Vec<u8> {
    let mut v: Vec<u8> = s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    v.extend_from_slice(&[0, 0]);
    v
}

fn squeeze(name: &str, size: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= size {
        return name.to_string();
    }
    let half = size / 2;
    let mut out = String::new();
    for i in 0..size {
        if i < half {
            out.push(chars[i]);
        } else if i == half {
            out.push('-');
        } else {
            out.push(chars[chars.len() - (size - i)]);
        }
    }
    out
}

/// Storage/stream name for a property, as the AAF SDK and pyaaf2 derive it.
fn mangle(name: &str, pid: u16, size: usize) -> String {
    let p = format!("{pid:x}");
    let max = size - p.len() - 2;
    format!("{}-{}", squeeze(name, max), p)
}

fn i64le(v: i64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}
fn u32le(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}
fn rational(r: Rational) -> Vec<u8> {
    let mut v = r.num.to_le_bytes().to_vec();
    v.extend_from_slice(&r.den.to_le_bytes());
    v
}
fn indirect_rational(r: Rational) -> Vec<u8> {
    let mut v = vec![0x4c];
    v.extend_from_slice(&auid_le(def::TYPE_RATIONAL));
    v.extend_from_slice(&rational(r));
    v
}

/// AAF TimeStamp: date (year u16, month, day) + time (hour, minute, second, 1/100 s).
fn timestamp(t: std::time::SystemTime) -> Vec<u8> {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil-from-days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let mut v = (y as u16).to_le_bytes().to_vec();
    v.extend_from_slice(&[m as u8, d as u8, (rem / 3600) as u8, (rem % 3600 / 60) as u8, (rem % 60) as u8, 0]);
    v
}

struct Template {
    weakrefs: Vec<Vec<u16>>,
    /// (is_stream, path, clsid bytes_le, data)
    entries: Vec<(bool, String, [u8; 16], &'static [u8])>,
}

fn load_template() -> Template {
    let t = TEMPLATE;
    assert_eq!(&t[..4], b"O2AT", "corrupt embedded AAF template");
    let mut i = 8;
    let rd16 = |i: &mut usize| {
        let v = u16::from_le_bytes([t[*i], t[*i + 1]]);
        *i += 2;
        v
    };
    let rd32 = |i: &mut usize| {
        let v = u32::from_le_bytes([t[*i], t[*i + 1], t[*i + 2], t[*i + 3]]);
        *i += 4;
        v
    };
    let n_paths = rd16(&mut i);
    let mut weakrefs = Vec::new();
    for _ in 0..n_paths {
        let n = rd16(&mut i);
        weakrefs.push((0..n).map(|_| rd16(&mut i)).collect());
    }
    let n = rd32(&mut i);
    let mut entries = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let kind = t[i];
        i += 1;
        let plen = rd16(&mut i) as usize;
        let path = std::str::from_utf8(&t[i..i + plen]).unwrap().to_string();
        i += plen;
        let mut clsid = [0u8; 16];
        clsid.copy_from_slice(&t[i..i + 16]);
        i += 16;
        let data: &'static [u8] = if kind == 1 {
            let l = rd32(&mut i) as usize;
            let d = &t[i..i + l];
            i += l;
            d
        } else {
            &[]
        };
        entries.push((kind == 1, path, clsid, data));
    }
    Template { weakrefs, entries }
}

/// Builds the AAF object tree for a project.
struct Builder {
    weakrefs: Vec<Vec<u16>>,
}

impl Builder {
    fn table_index(&mut self, path: &[u16]) -> u16 {
        if let Some(i) = self.weakrefs.iter().position(|p| p == path) {
            return i as u16;
        }
        self.weakrefs.push(path.to_vec());
        (self.weakrefs.len() - 1) as u16
    }

    fn weak_def(&mut self, dict_pid: u16, key: &str) -> Prop {
        let table = self.table_index(&[PID_HEADER, PID_DICTIONARY, dict_pid]);
        Prop::Weak { table, key: auid_le(key) }
    }

    fn datadef(&mut self, kind: MediaKind) -> Prop {
        let key = match kind {
            MediaKind::Picture => def::DATA_PICTURE,
            MediaKind::Timecode => def::DATA_TIMECODE,
            MediaKind::Sound | MediaKind::Other => def::DATA_SOUND,
        };
        self.weak_def(PID_DATA_DEFS, key)
    }

    fn component(&mut self, class: &str, kind: MediaKind, length: i64) -> Obj {
        let dd = self.datadef(kind);
        Obj::new(class).prop(0x0201, dd).data(0x0202, i64le(length))
    }

    fn level_param(&mut self, param: &str, level: &Level) -> Obj {
        match level {
            Level::Constant(r) => Obj::new(class::CONSTANT_VALUE)
                .data(0x4c01, auid_le(param).to_vec())
                .data(0x4d01, indirect_rational(*r)),
            Level::Varying { interp, points } => {
                let key = match interp {
                    Interp::Linear => def::INTERP_LINEAR,
                    Interp::Constant => def::INTERP_CONSTANT,
                    Interp::Log => def::INTERP_LOG,
                    Interp::Power => def::INTERP_POWER,
                };
                let w = self.weak_def(PID_INTERP_DEFS, key);
                let pts = points
                    .iter()
                    .map(|p| {
                        Obj::new(class::CONTROL_POINT)
                            .data(0x1a02, indirect_rational(p.value))
                            .data(0x1a03, rational(p.time))
                    })
                    .collect();
                Obj::new(class::VARYING_VALUE)
                    .data(0x4c01, auid_le(param).to_vec())
                    .prop(0x4e01, w)
                    .prop(0x4e02, Prop::Vector("PointList", pts))
            }
        }
    }

    fn segment(&mut self, seg: &Segment) -> Obj {
        match seg {
            Segment::Sequence { kind, length, items } => {
                let comps = items.iter().map(|s| self.segment(s)).collect();
                self.component(class::SEQUENCE, *kind, *length)
                    .prop(0x1001, Prop::Vector("Components", comps))
            }
            Segment::Filler { kind, length } => self.component(class::FILLER, *kind, *length),
            Segment::SourceClip { kind, length, start, mob, slot, .. } => {
                self.component(class::SOURCE_CLIP, *kind, *length)
                    .data(0x1101, mob.0.to_vec())
                    .data(0x1102, u32le(*slot))
                    .data(0x1201, i64le(*start))
            }
            Segment::Gain { length, level, input } => {
                let op = self.weak_def(PID_OPERATION_DEFS, def::OP_MONO_AUDIO_GAIN);
                let inp = self.segment(input);
                let param = self.level_param(def::PARAM_AMPLITUDE, level);
                self.component(class::OPERATION_GROUP, input.kind(), *length)
                    .prop(0x0b01, op)
                    .prop(0x0b02, Prop::Vector("InputSegments", vec![inp]))
                    .prop(0x0b03, Prop::Vector("Parameters", vec![param]))
            }
            Segment::Transition { kind, length, cut_point, level } => {
                let op = self.weak_def(PID_OPERATION_DEFS, def::OP_MONO_AUDIO_DISSOLVE);
                let level = level.clone().unwrap_or(Level::Varying {
                    interp: Interp::Linear,
                    points: vec![
                        ControlPoint { time: Rational::new(0, 1), value: Rational::new(0, 1) },
                        ControlPoint { time: Rational::new(1, 1), value: Rational::new(1, 1) },
                    ],
                });
                let param = self.level_param(def::PARAM_LEVEL, &level);
                let group = self
                    .component(class::OPERATION_GROUP, *kind, *length)
                    .prop(0x0b01, op)
                    .prop(0x0b03, Prop::Vector("Parameters", vec![param]));
                self.component(class::TRANSITION, *kind, *length)
                    .prop(0x1801, Prop::Strong("OperationGroup", group))
                    .data(0x1802, i64le(*cut_point))
            }
            Segment::Channels { inputs, length } => match inputs.first() {
                Some(first) => self.segment(first),
                None => self.component(class::FILLER, MediaKind::Sound, *length),
            },
            Segment::Timecode { length, start, fps, drop } => {
                self.component(class::TIMECODE, MediaKind::Timecode, *length)
                    .data(0x1501, i64le(*start))
                    .data(0x1502, fps.to_le_bytes().to_vec())
                    .data(0x1503, vec![*drop as u8])
            }
        }
    }

    fn slot(&mut self, s: &Slot, physical: Option<u32>) -> Obj {
        let seg = self.segment(&s.segment);
        let mut o = Obj::new(class::TIMELINE_SLOT)
            .data(0x4801, u32le(s.id))
            .prop(0x4803, Prop::Strong("Segment", seg))
            .data(0x4b01, rational(s.edit_rate))
            .data(0x4b02, i64le(s.origin));
        if let Some(n) = &s.name {
            o = o.data(0x4802, utf16z(n));
        }
        if let Some(p) = physical {
            o = o.data(0x4804, u32le(p));
        }
        o
    }

    fn mob(&mut self, m: &Mob, now: &[u8], essence: &mut Vec<([u8; 32], Obj)>) -> Obj {
        let class = match m.kind {
            MobKind::Composition => class::COMPOSITION_MOB,
            MobKind::Master => class::MASTER_MOB,
            MobKind::File { .. } | MobKind::Source(_) => class::SOURCE_MOB,
        };
        // Physical track numbers: sound tracks are numbered 1..n in order (that is how
        // DAWs map them to tracks/channels); timecode gets 1.
        let mut next_audio = 1;
        let mut slots = Vec::new();
        for s in &m.slots {
            let physical = match (&m.kind, s.segment.kind()) {
                (MobKind::Composition, MediaKind::Sound) => {
                    let n = next_audio;
                    next_audio += 1;
                    Some(n)
                }
                (MobKind::Composition, _) => Some(1),
                (_, MediaKind::Sound) => s.physical_track.or(Some(1)),
                _ => s.physical_track,
            };
            slots.push(self.slot(s, physical));
        }
        let comments: Vec<Obj> = m
            .comments
            .iter()
            .map(|(k, v)| {
                let mut value = vec![0x4c];
                value.extend_from_slice(&auid_le("01100200-0000-0000-060e-2b3401040101"));
                value.extend_from_slice(&utf16z(v));
                Obj::new(class::TAGGED_VALUE).data(0x5001, utf16z(k)).data(0x5003, value)
            })
            .collect();
        let mut o = Obj::new(class)
            .data(0x4401, m.id.0.to_vec())
            .prop(0x4403, Prop::Vector("Slots", slots))
            .data(0x4404, now.to_vec())
            .data(0x4405, now.to_vec());
        if let Some(n) = &m.name {
            o = o.data(0x4402, utf16z(n));
        }
        if !comments.is_empty() {
            o = o.prop(0x4406, Prop::Vector("UserComments", comments));
        }
        match &m.kind {
            MobKind::Composition => {
                o = o.data(0x4408, auid_le(def::USAGE_TOP_LEVEL).to_vec());
            }
            MobKind::Master => {}
            MobKind::Source(k) => {
                let dclass = if *k == SourceKind::Tape { class::TAPE_DESCRIPTOR } else { class::FILM_DESCRIPTOR };
                o = o.prop(0x4701, Prop::Strong("EssenceDescription", Obj::new(dclass)));
            }
            MobKind::File { descriptor, essence: ess, locator } => {
                let (dclass, summary_pid, codec) = match descriptor.container {
                    AudioContainer::Aifc => (class::AIFC_DESCRIPTOR, 0x3101, def::CODEC_AIFC),
                    AudioContainer::Wave | AudioContainer::Pcm => (class::WAVE_DESCRIPTOR, 0x3801, def::CODEC_WAVE),
                };
                let container = match ess {
                    Essence::Embedded { .. } | Essence::Memory { .. } => def::CONTAINER_AAF,
                    _ => def::CONTAINER_EXTERNAL,
                };
                let cw = self.weak_def(PID_CONTAINER_DEFS, container);
                let cd = self.weak_def(PID_CODEC_DEFS, codec);
                let mut d = Obj::new(dclass)
                    .data(0x3001, rational(descriptor.sample_rate))
                    .data(0x3002, i64le(descriptor.length))
                    .prop(0x3004, cw)
                    .prop(0x3005, cd)
                    .data(summary_pid, descriptor.summary.clone());
                if let Some(url) = locator {
                    let loc = Obj::new(class::NETWORK_LOCATOR).data(0x4001, utf16z(url));
                    d = d.prop(0x2f01, Prop::Vector("Locator", vec![loc]));
                }
                o = o.prop(0x4701, Prop::Strong("EssenceDescription", d));
                if let Essence::Embedded { omf, value } = ess {
                    let e = Obj::new(class::ESSENCE_DATA).data(0x2701, m.id.0.to_vec()).prop(
                        0x2702,
                        Prop::Stream("Data", StreamSource::Omf { path: omf.clone(), value: value.clone() }),
                    );
                    essence.push((m.id.0, e));
                }
                if let Essence::Memory { data } = ess {
                    let e = Obj::new(class::ESSENCE_DATA)
                        .data(0x2701, m.id.0.to_vec())
                        .prop(0x2702, Prop::Stream("Data", StreamSource::Bytes(data.clone())));
                    essence.push((m.id.0, e));
                }
            }
        }
        o
    }
}

fn product_version() -> Vec<u8> {
    let mut parts = env!("CARGO_PKG_VERSION").split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    let mut v = Vec::new();
    for _ in 0..4 {
        v.extend_from_slice(&parts.next().unwrap_or(0).to_le_bytes());
    }
    v.push(1); // VersionReleased
    v
}

struct Writer<'a, F: std::io::Read + Write + Seek> {
    cf: &'a mut cfb::CompoundFile<F>,
}

impl<F: std::io::Read + Write + Seek> Writer<'_, F> {
    fn write_obj(&mut self, path: &str, obj: &Obj) -> Result<(), Error> {
        self.write_obj_at(path, obj, true)
    }

    /// Writes an object into a storage; `create` is false when the storage already exists
    /// (the header storage comes from the template).
    fn write_obj_at(&mut self, path: &str, obj: &Obj, create: bool) -> Result<(), Error> {
        if create && path != "/" {
            self.cf.create_storage(path)?;
        }
        self.cf.set_storage_clsid(path, obj.class)?;
        let base = if path == "/" { String::new() } else { path.to_string() };

        let mut entries: Vec<(u16, u16, Vec<u8>)> = Vec::new();
        for (pid, p) in &obj.props {
            let pid = *pid;
            match p {
                Prop::Data(d) => entries.push((pid, SF_DATA, d.clone())),
                Prop::Strong(name, child) => {
                    let n = mangle(name, pid, 32);
                    self.write_obj(&format!("{base}/{n}"), child)?;
                    entries.push((pid, SF_STRONG, utf16z(&n)));
                }
                Prop::StrongExisting(name) => {
                    entries.push((pid, SF_STRONG, utf16z(&mangle(name, pid, 32))));
                }
                Prop::Vector(name, items) => {
                    let n = mangle(name, pid, 22);
                    let mut idx = Vec::new();
                    idx.extend_from_slice(&(items.len() as u32).to_le_bytes());
                    idx.extend_from_slice(&(items.len() as u32).to_le_bytes());
                    idx.extend_from_slice(&u32::MAX.to_le_bytes());
                    for (i, item) in items.iter().enumerate() {
                        idx.extend_from_slice(&(i as u32).to_le_bytes());
                        self.write_obj(&format!("{base}/{n}{{{i:x}}}"), item)?;
                    }
                    self.cf.create_stream(format!("{base}/{n} index"))?.write_all(&idx)?;
                    entries.push((pid, SF_STRONG_VECTOR, utf16z(&n)));
                }
                Prop::Set { name, key_pid, items } => {
                    let n = mangle(name, pid, 22);
                    let mut idx = Vec::new();
                    idx.extend_from_slice(&(items.len() as u32).to_le_bytes());
                    idx.extend_from_slice(&(items.len() as u32).to_le_bytes());
                    idx.extend_from_slice(&u32::MAX.to_le_bytes());
                    idx.extend_from_slice(&key_pid.to_le_bytes());
                    idx.push(32);
                    for (i, (key, item)) in items.iter().enumerate() {
                        idx.extend_from_slice(&(i as u32).to_le_bytes());
                        idx.extend_from_slice(&1u32.to_le_bytes());
                        idx.extend_from_slice(key);
                        self.write_obj(&format!("{base}/{n}{{{i:x}}}"), item)?;
                    }
                    self.cf.create_stream(format!("{base}/{n} index"))?.write_all(&idx)?;
                    entries.push((pid, SF_STRONG_SET, utf16z(&n)));
                }
                Prop::Weak { table, key } => {
                    let mut d = table.to_le_bytes().to_vec();
                    d.extend_from_slice(&PID_DEF_IDENTIFICATION.to_le_bytes());
                    d.push(16);
                    d.extend_from_slice(key);
                    entries.push((pid, SF_WEAK, d));
                }
                Prop::Stream(name, src) => {
                    let n = mangle(name, pid, 32);
                    let mut s = self.cf.create_stream(format!("{base}/{n}"))?;
                    match src {
                        StreamSource::Bytes(b) => s.write_all(b)?,
                        StreamSource::Omf { path, value } => {
                            let mut w = std::io::BufWriter::with_capacity(1 << 20, &mut s);
                            bento::copy_value(path, value, &mut w)?;
                            w.flush()?;
                        }
                    }
                    let mut d = vec![0x55];
                    d.extend_from_slice(&utf16z(&n));
                    entries.push((pid, SF_DATA_STREAM, d));
                }
            }
        }

        let mut props = vec![0x4c, 32];
        props.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (pid, fmt, d) in &entries {
            if d.len() > u16::MAX as usize {
                return Err(Error::Unsupported(format!("property {pid:#x} is too large for AAF")));
            }
            props.extend_from_slice(&pid.to_le_bytes());
            props.extend_from_slice(&fmt.to_le_bytes());
            props.extend_from_slice(&(d.len() as u16).to_le_bytes());
        }
        for (_, _, d) in &entries {
            props.extend_from_slice(d);
        }
        self.cf.create_stream(format!("{base}/properties"))?.write_all(&props)?;
        Ok(())
    }
}

/// Writes `project` as an AAF file at `out`.
pub fn write(project: &Project, out: &Path) -> Result<(), Error> {
    let template = load_template();
    let now_t = std::time::SystemTime::now();
    let now = timestamp(now_t);
    let mut b = Builder { weakrefs: template.weakrefs.clone() };

    // Mobs and their essence, ordered compositions first (like most AAF writers).
    let mut order: Vec<&Mob> = project.mobs.iter().collect();
    order.sort_by_key(|m| match m.kind {
        MobKind::Composition => 0,
        MobKind::Master => 1,
        MobKind::File { .. } => 2,
        MobKind::Source(_) => 3,
    });
    let mut essence = Vec::new();
    let mut mobs: BTreeMap<usize, ([u8; 32], Obj)> = BTreeMap::new();
    for (i, m) in order.iter().enumerate() {
        let o = b.mob(m, &now, &mut essence);
        mobs.insert(i, (m.id.0, o));
    }

    let mut content = Obj::new(class::CONTENT).prop(
        0x1901,
        Prop::Set { name: "Mobs", key_pid: 0x4401, items: mobs.into_values().collect() },
    );
    if !essence.is_empty() {
        content = content.prop(0x1902, Prop::Set { name: "EssenceData", key_pid: 0x2701, items: essence });
    }

    let ident = Obj::new(class::IDENTIFICATION)
        .data(0x3c01, utf16z("timelines"))
        .data(0x3c02, utf16z("Timelines"))
        .data(0x3c03, product_version())
        .data(0x3c04, utf16z(env!("CARGO_PKG_VERSION")))
        .data(0x3c05, auid_le("7a6f6d66-3261-4166-8f00-6f6d66326161").to_vec())
        .data(0x3c06, now.clone())
        .data(0x3c08, utf16z(std::env::consts::OS))
        .data(0x3c09, Uuid::new_v4().to_bytes_le().to_vec());

    let mut idents = Vec::new();
    if let Some(o) = project.origin.as_ref().filter(|o| !o.product.is_empty() || !o.company.is_empty()) {
        idents.push(
            Obj::new(class::IDENTIFICATION)
                .data(0x3c01, utf16z(&o.company))
                .data(0x3c02, utf16z(&o.product))
                .data(0x3c04, utf16z(&o.version))
                .data(0x3c05, auid_le("7a6f6d66-3261-4166-8f00-6f6d66326162").to_vec())
                .data(0x3c06, now.clone())
                .data(0x3c08, utf16z(&o.platform))
                .data(0x3c09, Uuid::new_v4().to_bytes_le().to_vec()),
        );
    }
    idents.push(ident);

    let header = Obj::new(class::HEADER)
        .data(0x3b01, vec![0x49, 0x49])
        .data(0x3b02, now.clone())
        .prop(0x3b03, Prop::Strong("Content", content))
        .prop(0x3b04, Prop::StrongExisting("Dictionary"))
        .data(0x3b05, vec![1, 2])
        .prop(0x3b06, Prop::Vector("IdentificationList", idents))
        .data(0x3b07, u32le(1))
        .data(0x3b09, auid_le(def::OP_PATTERN_EDIT_PROTOCOL).to_vec());

    // Write to a temporary file next to the target, then move it into place.
    let tmp = out.with_extension("aaf.part");
    let result = (|| -> Result<(), Error> {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp)?;
        let mut cf = cfb::CompoundFile::create_with_version(cfb::Version::V4, file)?;
        cf.set_storage_clsid("/", auid(class::ROOT))?;
        for (is_stream, path, clsid, data) in &template.entries {
            if *is_stream {
                cf.create_stream(path)?.write_all(data)?;
            } else {
                cf.create_storage(path)?;
                cf.set_storage_clsid(path, Uuid::from_bytes_le(*clsid))?;
            }
        }
        {
            let mut w = Writer { cf: &mut cf };
            // The header storage itself comes from the template; write its properties and
            // the generated children into it.
            w.write_obj_at("/Header-2", &header, false)?;
        }
        // Weak reference table.
        let mut t = vec![0x4c];
        t.extend_from_slice(&(b.weakrefs.len() as u16).to_le_bytes());
        let count: usize = b.weakrefs.iter().map(|p| p.len() + 1).sum();
        t.extend_from_slice(&(count as u32).to_le_bytes());
        for p in &b.weakrefs {
            for pid in p {
                t.extend_from_slice(&pid.to_le_bytes());
            }
            t.extend_from_slice(&[0, 0]);
        }
        cf.create_stream("/referenced properties")?.write_all(&t)?;
        cf.flush()?;
        let mut file = cf.into_inner();
        // Mark the compound file as AAF (header CLSID), as the AAF SDK expects.
        file.seek(SeekFrom::Start(8))?;
        file.write_all(&AAF_SIGNATURE)?;
        file.sync_all()?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            std::fs::rename(&tmp, out)?;
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

