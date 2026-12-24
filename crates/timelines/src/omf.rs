//! OMF Interchange 2.x object model on top of the Bento container, and extraction of the
//! edit into the format-neutral [`crate::model`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::bento::{self, Bento, Value};
use crate::model::*;
use crate::Error;

/// One OMF object: its four-letter class and named properties.
pub struct Obj {
    pub id: u32,
    pub class: String,
    pub props: HashMap<String, (String, Value)>,
    /// File locations of each property's bytes (see [`bento::Property::locs`]).
    pub locs: HashMap<String, Vec<(u64, u64)>>,
    /// TOC entries of each property's pieces (see [`bento::Property::toc`]).
    pub toc: HashMap<String, Vec<(u8, u64)>>,
}

pub struct OmfFile {
    pub path: PathBuf,
    pub big_endian: bool,
    pub objects: HashMap<u32, Obj>,
    pub head: u32,
    /// Byte order of the Bento container itself (the TOC and label).
    pub toc_big_endian: bool,
    pub toc_off: u64,
    pub toc_len: u64,
    pub toc_v2: bool,
}

/// OMF unique mob identifier (prefix, major, minor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uid(pub u32, pub u32, pub u32);

impl Uid {
    pub fn is_zero(&self) -> bool {
        self.0 == 0 && self.1 == 0 && self.2 == 0
    }
    /// Deterministic AAF MobID (SMPTE UMID) for an OMF UID.
    pub fn to_mob_id(&self) -> MobId {
        if self.is_zero() {
            return MobId::ZERO;
        }
        let mut b = [0u8; 32];
        b[..12].copy_from_slice(&[0x06, 0x0a, 0x2b, 0x34, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x0f, 0x00]);
        b[12] = 0x13;
        b[16..20].copy_from_slice(&self.0.to_le_bytes());
        b[20..24].copy_from_slice(&self.1.to_le_bytes());
        b[24..28].copy_from_slice(&self.2.to_le_bytes());
        b[28..32].copy_from_slice(b"OMF2");
        MobId(b)
    }
}

impl OmfFile {
    pub fn open(path: &Path) -> Result<OmfFile, Error> {
        let bento = Bento::open(path)?;
        let mut objects = HashMap::new();
        for (id, props) in &bento.objects {
            let mut named = HashMap::new();
            let mut locs = HashMap::new();
            let mut toc = HashMap::new();
            for p in props {
                let (Some(pn), Some(tn)) = (bento.name(p.prop_id), bento.name(p.type_id)) else {
                    continue;
                };
                named.insert(pn.to_string(), (tn.to_string(), p.value.clone()));
                locs.insert(pn.to_string(), p.locs.clone());
                toc.insert(pn.to_string(), p.toc.clone());
            }
            let class = match named.get("OMFI:OOBJ:ObjClass") {
                Some((_, Value::Bytes(b))) if b.len() >= 4 => {
                    String::from_utf8_lossy(&b[..4]).into_owned()
                }
                _ => String::new(),
            };
            if named.is_empty() {
                continue;
            }
            objects.insert(*id, Obj { id: *id, class, props: named, locs, toc });
        }
        let head = objects
            .values()
            .find(|o| o.class == "HEAD")
            .map(|o| o.id)
            .ok_or_else(|| {
                let omf1 = objects.values().any(|o| o.props.keys().any(|k| k == "OMFI:ObjID"));
                if omf1 {
                    Error::Unsupported("this is an OMF 1.x file; only OMF 2.0 is supported".into())
                } else {
                    Error::NotOmf("no OMF header object found".into())
                }
            })?;
        // The data byte order comes from the header ('II' little endian, 'MM' big endian).
        let mut big_endian = bento.big_endian;
        if let Some((_, Value::Bytes(b))) = objects[&head].props.get("OMFI:HEAD:ByteOrder") {
            if b.len() >= 2 {
                big_endian = &b[..2] == b"MM";
            }
        }
        Ok(OmfFile { path: path.to_path_buf(), big_endian, objects, head, toc_big_endian: bento.big_endian, toc_off: bento.toc_off, toc_len: bento.toc_len, toc_v2: bento.toc_v2 })
    }

    pub fn obj(&self, id: u32) -> Option<&Obj> {
        self.objects.get(&id)
    }

    fn bytes<'a>(&'a self, o: &'a Obj, name: &str) -> Option<&'a [u8]> {
        match o.props.get(name) {
            Some((_, Value::Bytes(b))) => Some(b),
            _ => None,
        }
    }

    fn u16_at(&self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.big_endian { u16::from_be_bytes(a) } else { u16::from_le_bytes(a) }
    }
    fn u32_at(&self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self.big_endian { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) }
    }
    fn i64_at(&self, b: &[u8]) -> i64 {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[..8]);
        if self.big_endian { i64::from_be_bytes(a) } else { i64::from_le_bytes(a) }
    }

    /// Integer property of any OMF integer type (8 to 64 bit). Signed for Int/Position types.
    pub fn int(&self, o: &Obj, name: &str) -> Option<i64> {
        let (tn, v) = o.props.get(name)?;
        let b = v.bytes()?;
        let signed = tn.contains("Int") && !tn.contains("UInt") || tn.contains("Position") || tn.contains("ArgID");
        Some(match b.len() {
            0 => return None,
            1 => if signed { b[0] as i8 as i64 } else { b[0] as i64 },
            2 | 3 => {
                let v = self.u16_at(b);
                if signed { v as i16 as i64 } else { v as i64 }
            }
            4..=7 => {
                let v = self.u32_at(b);
                if signed { v as i32 as i64 } else { v as i64 }
            }
            _ => self.i64_at(b),
        })
    }

    pub fn boolean(&self, o: &Obj, name: &str) -> Option<bool> {
        self.bytes(o, name).and_then(|b| b.first()).map(|&b| b != 0)
    }

    pub fn string(&self, o: &Obj, name: &str) -> Option<String> {
        let b = self.bytes(o, name)?;
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        let raw = &b[..end];
        Some(match std::str::from_utf8(raw) {
            Ok(s) => s.to_string(),
            // Pre-unicode Mac and Windows exports use 8-bit code pages; map Mac Roman's
            // common characters and fall back to Latin-1 for the rest.
            Err(_) => raw.iter().map(|&c| mac_roman(c)).collect(),
        })
    }

    /// Free text attached to a mob: its string properties other than the name, and the name/value
    /// pairs of attribute objects it points at (OMF "attributes" and "comments").
    pub fn comments(&self, o: &Obj) -> Vec<(String, String)> {
        let short = |k: &str| k.rsplit(':').next().unwrap_or(k).to_string();
        let mut out = Vec::new();
        let mut keys: Vec<&String> = o.props.keys().collect();
        keys.sort();
        for k in keys {
            let (t, _) = &o.props[k];
            if k == "OMFI:MOBJ:Name" {
                continue;
            }
            match t.as_str() {
                "omfi:String" => {
                    if let Some(v) = self.string(o, k).filter(|v| !v.is_empty()) {
                        out.push((short(k), v));
                    }
                }
                "omfi:ObjRef" | "omfi:ObjRefArray" if !k.ends_with(":Slots") && !k.ends_with(":MediaDescription") => {
                    let ids = if t == "omfi:ObjRef" { self.objref(o, k).into_iter().collect() } else { self.objref_array(o, k) };
                    for id in ids {
                        if let Some(a) = self.obj(id).filter(|a| is_attribute_class(&a.class)) {
                            self.attribute(a, 0, &mut out);
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn attribute(&self, a: &Obj, depth: usize, out: &mut Vec<(String, String)>) {
        if depth > 3 {
            return;
        }
        let mut name = None;
        let mut texts = Vec::new();
        let mut keys: Vec<&String> = a.props.keys().collect();
        keys.sort();
        for k in keys {
            let (t, _) = &a.props[k];
            match t.as_str() {
                "omfi:String" => {
                    let v = self.string(a, k).unwrap_or_default();
                    if k.ends_with(":Name") || k.ends_with(":Tag") {
                        name = Some(v);
                    } else if !v.is_empty() {
                        texts.push((k.rsplit(':').next().unwrap_or(k).to_string(), v));
                    }
                }
                "omfi:ObjRef" | "omfi:ObjRefArray" => {
                    let ids = if t == "omfi:ObjRef" { self.objref(a, k).into_iter().collect() } else { self.objref_array(a, k) };
                    for id in ids {
                        if let Some(c) = self.obj(id).filter(|c| is_attribute_class(&c.class)) {
                            self.attribute(c, depth + 1, out);
                        }
                    }
                }
                _ => {}
            }
        }
        for (k, v) in texts {
            out.push((name.clone().filter(|n| !n.is_empty()).unwrap_or(k), v));
        }
    }

    pub fn rational(&self, o: &Obj, name: &str) -> Option<Rational> {
        let b = self.bytes(o, name)?;
        self.rational_bytes(b)
    }

    fn rational_bytes(&self, b: &[u8]) -> Option<Rational> {
        if b.len() < 8 {
            return None;
        }
        Some(Rational::new(self.u32_at(b) as i32, self.u32_at(&b[4..]) as i32))
    }

    pub fn uid(&self, o: &Obj, name: &str) -> Option<Uid> {
        let b = self.bytes(o, name)?;
        if b.len() < 12 {
            return None;
        }
        Some(Uid(self.u32_at(b), self.u32_at(&b[4..]), self.u32_at(&b[8..])))
    }

    pub fn objref(&self, o: &Obj, name: &str) -> Option<u32> {
        let b = self.bytes(o, name)?;
        if b.len() < 4 {
            return None;
        }
        Some(self.u32_at(b))
    }

    pub fn objref_array(&self, o: &Obj, name: &str) -> Vec<u32> {
        let Some(b) = self.bytes(o, name) else { return Vec::new() };
        if b.len() < 2 {
            return Vec::new();
        }
        // 16-bit count followed by 32-bit object ids.
        let n = self.u16_at(b) as usize;
        let mut out = Vec::with_capacity(n);
        let mut i = 2;
        while out.len() < n && i + 4 <= b.len() {
            out.push(self.u32_at(&b[i..]));
            i += 4;
        }
        out
    }

    pub(crate) fn datakind(&self, o: &Obj) -> MediaKind {
        let name = self
            .objref(o, "OMFI:CPNT:DataKind")
            .and_then(|id| self.obj(id))
            .and_then(|d| self.string(d, "OMFI:DDEF:DataKindID"))
            .unwrap_or_default();
        match name.as_str() {
            "omfi:data:Sound" | "omfi:data:StereoSound" => MediaKind::Sound,
            "omfi:data:Picture" | "omfi:data:PictureWithMatte" | "omfi:data:Matte" => MediaKind::Picture,
            "omfi:data:Timecode" => MediaKind::Timecode,
            _ => MediaKind::Other,
        }
    }

    fn length(&self, o: &Obj) -> i64 {
        self.int(o, "OMFI:CPNT:Length").unwrap_or(0)
    }
}

fn is_attribute_class(c: &str) -> bool {
    matches!(c, "ATTR" | "ATTB" | "TAGD" | "ATTRIBUTE")
}

fn mac_roman(c: u8) -> char {
    const HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
    if c < 0x80 {
        c as char
    } else {
        HIGH.chars().nth((c - 0x80) as usize).unwrap_or('?')
    }
}

/// Scope stack entry for resolving OMF scope references inside nested scopes.
#[derive(Clone)]
struct Scope {
    slots: Vec<u32>,
    current: usize,
}

struct Extractor<'a> {
    omf: &'a OmfFile,
    warnings: Vec<String>,
    warned: HashSet<String>,
}

impl<'a> Extractor<'a> {
    fn warn(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        if self.warned.insert(m.clone()) {
            self.warnings.push(m);
        }
    }

    fn segment(&mut self, id: u32, scopes: &mut Vec<Scope>, depth: usize) -> Result<Segment, Error> {
        let omf = self.omf;
        if depth > 64 {
            return Err(Error::Corrupt("segment nesting is too deep".into()));
        }
        let o = omf.obj(id).ok_or_else(|| Error::Corrupt(format!("missing object {id}")))?;
        let kind = omf.datakind(o);
        let length = omf.length(o);
        Ok(match o.class.as_str() {
            "SEQU" => {
                let mut items = Vec::new();
                for c in omf.objref_array(o, "OMFI:SEQU:Components") {
                    match self.segment(c, scopes, depth + 1)? {
                        // Flatten nested sequences; AAF readers expect a single level.
                        Segment::Sequence { items: inner, .. } => items.extend(inner),
                        s => items.push(s),
                    }
                }
                Segment::Sequence { kind, length, items }
            }
            "FILL" => Segment::Filler { kind, length },
            "SCLP" => {
                let uid = omf.uid(o, "OMFI:SCLP:SourceID").unwrap_or(Uid(0, 0, 0));
                let fade = |len: &str, ty: &str| {
                    let l = omf.int(o, len).unwrap_or(0);
                    if l <= 0 {
                        return None;
                    }
                    let t = match omf.int(o, ty).unwrap_or(1) {
                        0 => FadeType::None,
                        2 => FadeType::Power,
                        _ => FadeType::Linear,
                    };
                    Some((l, t))
                };
                Segment::SourceClip {
                    kind,
                    length,
                    start: omf.int(o, "OMFI:SCLP:StartTime").unwrap_or(0),
                    mob: uid.to_mob_id(),
                    slot: omf.int(o, "OMFI:SCLP:SourceTrackID").unwrap_or(0) as u32,
                    fade_in: fade("OMFI:SCLP:FadeInLength", "OMFI:SCLP:FadeInType"),
                    fade_out: fade("OMFI:SCLP:FadeOutLength", "OMFI:SCLP:FadeOutType"),
                }
            }
            "TRAN" => {
                let cut_point = omf.int(o, "OMFI:TRAN:CutPoint").unwrap_or(length / 2);
                let mut level = None;
                if let Some(eff) = omf.objref(o, "OMFI:TRAN:Effect").and_then(|e| omf.obj(e)) {
                    for (arg, val) in self.effect_slots(eff) {
                        // -3 is the level (mix) argument of the audio dissolve effects.
                        if arg == -3 {
                            level = self.level(val);
                        }
                    }
                }
                Segment::Transition { kind, length, cut_point, level }
            }
            "NEST" => {
                let slots = omf.objref_array(o, "OMFI:NEST:Slots");
                if slots.is_empty() {
                    return Ok(Segment::Filler { kind, length });
                }
                let last = slots.len() - 1;
                scopes.push(Scope { slots: slots.clone(), current: last });
                let r = self.segment(slots[last], scopes, depth + 1);
                scopes.pop();
                r?
            }
            "SREF" => {
                let rel_scope = omf.int(o, "OMFI:SREF:RelativeScope").unwrap_or(0) as usize;
                let rel_slot = omf.int(o, "OMFI:SREF:RelativeSlot").unwrap_or(0) as usize;
                if rel_scope >= scopes.len() {
                    self.warn("a scope reference points outside its nested scope; replaced with silence");
                    return Ok(Segment::Filler { kind, length });
                }
                let si = scopes.len() - 1 - rel_scope;
                let sc = scopes[si].clone();
                if rel_slot == 0 || rel_slot > sc.current {
                    self.warn("a scope reference points at a missing slot; replaced with silence");
                    return Ok(Segment::Filler { kind, length });
                }
                let target = sc.current - rel_slot;
                // Evaluate the referenced slot in its own scope position.
                let mut inner: Vec<Scope> = scopes[..=si].to_vec();
                inner.last_mut().unwrap().current = target;
                let seg = self.segment(sc.slots[target], &mut inner, depth + 1)?;
                trim(seg, length)
            }
            "EFFE" => self.effect(o, kind, length, scopes, depth)?,
            "TCCP" => Segment::Timecode {
                length,
                start: omf.int(o, "OMFI:TCCP:Start").unwrap_or(0),
                fps: omf.int(o, "OMFI:TCCP:FPS").unwrap_or(25) as u16,
                drop: omf.boolean(o, "OMFI:TCCP:Drop").unwrap_or(false),
            },
            other => {
                self.warn(format!("unsupported OMF component '{other}' replaced with silence"));
                Segment::Filler { kind, length }
            }
        })
    }

    fn effect_slots(&self, eff: &Obj) -> Vec<(i64, u32)> {
        let omf = self.omf;
        omf.objref_array(eff, "OMFI:EFFE:EffectSlots")
            .into_iter()
            .filter_map(|s| omf.obj(s))
            .filter_map(|s| Some((omf.int(s, "OMFI:ESLT:ArgID")?, omf.objref(s, "OMFI:ESLT:ArgValue")?)))
            .collect()
    }

    fn effect_id(&self, eff: &Obj) -> String {
        let omf = self.omf;
        omf.objref(eff, "OMFI:EFFE:EffectKind")
            .and_then(|k| omf.obj(k))
            .and_then(|k| omf.string(k, "OMFI:EDEF:EffectID"))
            .unwrap_or_default()
    }

    fn effect(
        &mut self,
        o: &Obj,
        kind: MediaKind,
        length: i64,
        scopes: &mut Vec<Scope>,
        depth: usize,
    ) -> Result<Segment, Error> {
        let effect_id = self.effect_id(o);
        let slots = self.effect_slots(o);
        let input = slots.iter().find(|(a, _)| *a == -1).map(|(_, v)| *v);
        let Some(input) = input else {
            self.warn(format!("effect '{effect_id}' has no audio input; replaced with silence"));
            return Ok(Segment::Filler { kind, length });
        };
        let seg = self.segment(input, scopes, depth + 1)?;
        match effect_id.as_str() {
            "omfi:effect:MonoAudioGain" | "omfi:effect:StereoAudioGain" => {
                // Argument 1 is the standard amplitude multiplier. Premiere also writes its
                // clip volume (keyframes) as argument 2; both multiply.
                let mut level: Option<Level> = None;
                for (arg, val) in &slots {
                    if *arg >= 1 {
                        if let Some(l) = self.level(*val) {
                            level = Some(match level {
                                None => l,
                                Some(prev) => multiply(&prev, &l),
                            });
                        }
                    }
                }
                match level {
                    Some(level) if !is_unity(&level) => {
                        Ok(Segment::Gain { length, level, input: Box::new(seg) })
                    }
                    _ => Ok(seg),
                }
            }
            "omfi:effect:MonoAudioPan" | "omfi:effect:StereoAudioPan" => Ok(seg),
            other => {
                self.warn(format!(
                    "audio effect '{}' is not carried over (the clip is kept without it)",
                    if other.is_empty() { "unknown" } else { other }
                ));
                Ok(seg)
            }
        }
    }

    /// Reads a constant (CVAL) or varying (VVAL) value as a level.
    fn level(&mut self, id: u32) -> Option<Level> {
        let omf = self.omf;
        let o = omf.obj(id)?;
        match o.class.as_str() {
            "CVAL" => self.value_rational(o, "OMFI:CVAL:Value").map(Level::Constant),
            "VVAL" => {
                let interp = match omf.int(o, "OMFI:VVAL:Interpolation").unwrap_or(2) {
                    1 => Interp::Constant,
                    _ => Interp::Linear,
                };
                let mut points = Vec::new();
                for p in omf.objref_array(o, "OMFI:VVAL:PointList") {
                    let Some(p) = omf.obj(p) else { continue };
                    let (Some(time), Some(value)) =
                        (omf.rational(p, "OMFI:CTLP:Time"), self.value_rational(p, "OMFI:CTLP:Value"))
                    else {
                        continue;
                    };
                    points.push(ControlPoint { time, value });
                }
                if points.is_empty() {
                    return None;
                }
                if points.iter().all(|p| p.value == points[0].value) {
                    return Some(Level::Constant(points[0].value));
                }
                Some(Level::Varying { interp, points })
            }
            _ => None,
        }
    }

    fn value_rational(&self, o: &Obj, name: &str) -> Option<Rational> {
        let omf = self.omf;
        let b = omf.bytes(o, name)?;
        match b.len() {
            8 => omf.rational_bytes(b),
            4 => Some(Rational::new(omf.u32_at(b) as i32, 1)),
            _ => None,
        }
    }
}

/// Shortens a segment referenced from a shorter scope reference (rare; keeps lengths valid).
fn trim(seg: Segment, length: i64) -> Segment {
    if seg.length() == length || length <= 0 {
        return seg;
    }
    match seg {
        Segment::SourceClip { kind, start, mob, slot, fade_in, fade_out, .. } => {
            Segment::SourceClip { kind, length, start, mob, slot, fade_in, fade_out }
        }
        Segment::Filler { kind, .. } => Segment::Filler { kind, length },
        Segment::Gain { level, input, .. } => Segment::Gain { length, level, input: Box::new(trim(*input, length)) },
        other => other,
    }
}

fn is_unity(l: &Level) -> bool {
    match l {
        Level::Constant(r) => r.den != 0 && r.num == r.den,
        Level::Varying { .. } => false,
    }
}

fn mul_r(a: Rational, b: Rational) -> Rational {
    let v = a.as_f64() * b.as_f64();
    float_to_rational(v)
}

/// Encodes a gain factor the way AAF writers usually do (fixed denominator).
pub fn float_to_rational(v: f64) -> Rational {
    let den = 1 << 24;
    let num = (v * den as f64).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
    Rational::new(num, den)
}

fn eval(l: &Level, t: f64) -> f64 {
    match l {
        Level::Constant(r) => r.as_f64(),
        Level::Varying { interp, points } => {
            if t <= points[0].time.as_f64() {
                return points[0].value.as_f64();
            }
            for w in points.windows(2) {
                let (t0, t1) = (w[0].time.as_f64(), w[1].time.as_f64());
                if t >= t0 && t <= t1 {
                    if *interp == Interp::Constant || t1 <= t0 {
                        return w[0].value.as_f64();
                    }
                    let f = (t - t0) / (t1 - t0);
                    return w[0].value.as_f64() + f * (w[1].value.as_f64() - w[0].value.as_f64());
                }
            }
            points.last().unwrap().value.as_f64()
        }
    }
}

fn multiply(a: &Level, b: &Level) -> Level {
    match (a, b) {
        (Level::Constant(x), Level::Constant(y)) => Level::Constant(mul_r(*x, *y)),
        (Level::Constant(c), v @ Level::Varying { .. }) | (v @ Level::Varying { .. }, Level::Constant(c)) => {
            let Level::Varying { interp, points } = v else { unreachable!() };
            Level::Varying {
                interp: *interp,
                points: points
                    .iter()
                    .map(|p| ControlPoint { time: p.time, value: mul_r(p.value, *c) })
                    .collect(),
            }
        }
        (Level::Varying { interp, points: pa }, Level::Varying { points: pb, .. }) => {
            let mut times: Vec<Rational> = pa.iter().chain(pb.iter()).map(|p| p.time).collect();
            times.sort_by(|x, y| x.as_f64().partial_cmp(&y.as_f64()).unwrap());
            times.dedup_by(|x, y| (x.as_f64() - y.as_f64()).abs() < 1e-12);
            Level::Varying {
                interp: *interp,
                points: times
                    .into_iter()
                    .map(|t| ControlPoint { time: t, value: float_to_rational(eval(a, t.as_f64()) * eval(b, t.as_f64())) })
                    .collect(),
            }
        }
    }
}

/// Parses channel count, sample rate and bit depth from an AIFC/AIFF header.
pub(crate) fn parse_aifc(h: &[u8]) -> Option<(u16, u16, f64, u32)> {
    if h.len() < 12 || &h[..4] != b"FORM" {
        return None;
    }
    let mut i = 12;
    while i + 8 <= h.len() {
        let id = &h[i..i + 4];
        let sz = u32::from_be_bytes([h[i + 4], h[i + 5], h[i + 6], h[i + 7]]) as usize;
        if id == b"COMM" && i + 8 + 18 <= h.len() {
            let c = &h[i + 8..];
            let channels = u16::from_be_bytes([c[0], c[1]]);
            let frames = u32::from_be_bytes([c[2], c[3], c[4], c[5]]);
            let bits = u16::from_be_bytes([c[6], c[7]]);
            let rate = ieee_extended(&c[8..18]);
            return Some((channels, bits, rate, frames));
        }
        i += 8 + sz + (sz & 1);
    }
    None
}

fn ieee_extended(b: &[u8]) -> f64 {
    let exp = (((b[0] & 0x7f) as i32) << 8) | b[1] as i32;
    let mant = u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]]);
    if exp == 0 && mant == 0 {
        return 0.0;
    }
    let v = mant as f64 * 2f64.powi(exp - 16383 - 63);
    if b[0] & 0x80 != 0 { -v } else { v }
}

/// Parses channel count, sample rate and bit depth from a RIFF/WAVE header.
pub(crate) fn parse_wave(h: &[u8]) -> Option<(u16, u16, f64, u32)> {
    if h.len() < 12 || &h[..4] != b"RIFF" || &h[8..12] != b"WAVE" {
        return None;
    }
    let mut i = 12;
    let mut fmt = None;
    let mut data_len = None;
    while i + 8 <= h.len() {
        let id = &h[i..i + 4];
        let sz = u32::from_le_bytes([h[i + 4], h[i + 5], h[i + 6], h[i + 7]]) as usize;
        if id == b"fmt " && i + 8 + 16 <= h.len() {
            let c = &h[i + 8..];
            let channels = u16::from_le_bytes([c[2], c[3]]);
            let rate = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
            let block = u16::from_le_bytes([c[12], c[13]]);
            let bits = u16::from_le_bytes([c[14], c[15]]);
            fmt = Some((channels, bits, rate as f64, block));
        }
        if id == b"data" {
            data_len = Some(sz as u32);
            break;
        }
        i += 8 + sz + (sz & 1);
    }
    let (ch, bits, rate, block) = fmt?;
    let frames = match (data_len, block) {
        (Some(l), b) if b > 0 => l / b as u32,
        _ => 0,
    };
    Some((ch, bits, rate, frames))
}

/// Turns a path into a file:// URL (percent-encoding anything outside the safe set).
pub fn path_to_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        let safe = b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b);
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    // drop an optional host part
    let rest = if rest.starts_with('/') { rest.to_string() } else { format!("/{}", rest.split_once('/')?.1) };
    let bytes = rest.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

impl OmfFile {
    /// Extracts the edit (compositions, master clips and audio files) from the OMF.
    pub fn to_project(&self) -> Result<Project, Error> {
        let mut ex = Extractor { omf: self, warnings: Vec::new(), warned: HashSet::new() };
        let head = &self.objects[&self.head];

        let mut mob_ids = self.objref_array(head, "OMFI:HEAD:Mobs");
        if mob_ids.is_empty() {
            let mut all: Vec<u32> = self
                .objects
                .values()
                .filter(|o| matches!(o.class.as_str(), "CMOB" | "MMOB" | "SMOB"))
                .map(|o| o.id)
                .collect();
            all.sort();
            mob_ids = all;
        }

        // Embedded media: media data objects keyed by the file source mob they belong to.
        let mut media: HashMap<Uid, &Obj> = HashMap::new();
        let mut media_ids = self.objref_array(head, "OMFI:HEAD:MediaData");
        if media_ids.is_empty() {
            media_ids = self
                .objects
                .values()
                .filter(|o| matches!(o.class.as_str(), "AIFC" | "WAVE" | "MDAT"))
                .map(|o| o.id)
                .collect();
        }
        for id in media_ids {
            if let Some(o) = self.obj(id) {
                let key = o.props.iter().find(|(k, (t, _))| k.ends_with(":MobID") && t == "omfi:UID");
                if let Some((k, _)) = key {
                    if let Some(uid) = self.uid(o, k) {
                        media.insert(uid, o);
                    }
                }
            }
        }

        let omf_dir = self.path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let mut mobs = Vec::new();
        for id in &mob_ids {
            let Some(o) = self.obj(*id) else { continue };
            let uid = self.uid(o, "OMFI:MOBJ:MobID").unwrap_or(Uid(0, 0, 0));
            let name = self.string(o, "OMFI:MOBJ:Name").filter(|s| !s.is_empty());
            let kind = match o.class.as_str() {
                "CMOB" => MobKind::Composition,
                "MMOB" => MobKind::Master,
                "SMOB" => {
                    let Some(desc) = self.objref(o, "OMFI:SMOB:MediaDescription").and_then(|d| self.obj(d)) else {
                        continue;
                    };
                    match desc.class.as_str() {
                        "MDTP" => MobKind::Source(SourceKind::Tape),
                        "MDFM" => MobKind::Source(SourceKind::Film),
                        _ => match self.file_source(o, desc, uid, &media, &omf_dir, &mut ex)? {
                        Some(k) => k,
                            // Other source mobs (video files, imports) carry no audio.
                            None => continue,
                        },
                    }
                }
                _ => continue,
            };
            let mut slots = Vec::new();
            for s in self.objref_array(o, "OMFI:MOBJ:Slots") {
                let Some(so) = self.obj(s) else { continue };
                let Some(seg_id) = self.objref(so, "OMFI:MSLT:Segment") else { continue };
                let trkd = self.objref(so, "OMFI:MSLT:TrackDesc").and_then(|t| self.obj(t));
                let Some(trkd) = trkd else { continue }; // slots without track descriptors are internal
                let edit_rate = self.rational(so, "OMFI:MSLT:EditRate").unwrap_or(Rational::new(25, 1));
                let segment = ex.segment(seg_id, &mut Vec::new(), 0)?;
                if matches!(kind, MobKind::Composition | MobKind::Source(_)) && !matches!(segment.kind(), MediaKind::Sound | MediaKind::Timecode) {
                    continue; // video tracks are not useful in a DAW
                }
                slots.push(Slot {
                    id: self.int(trkd, "OMFI:TRKD:TrackID").unwrap_or(slots.len() as i64 + 1) as u32,
                    name: self.string(trkd, "OMFI:TRKD:TrackName").filter(|s| !s.is_empty()),
                    edit_rate,
                    origin: self.int(trkd, "OMFI:TRKD:Origin").unwrap_or(0),
                    physical_track: self.int(trkd, "OMFI:TRKD:PhysicalTrack").map(|v| v as u32),
                    segment,
                });
            }
            mobs.push(Mob { id: uid.to_mob_id(), name, kind, slots, comments: self.comments(o) });
        }

        // Drop references to mobs we did not keep (tape/import mobs) so the AAF stays valid.
        let kept: HashSet<MobId> = mobs.iter().map(|m| m.id).collect();
        for m in &mut mobs {
            let is_file = matches!(m.kind, MobKind::File { .. });
            for s in &mut m.slots {
                unlink(&mut s.segment, &kept, is_file, &mut ex);
            }
        }
        // A file may only point at tape slots that exist (video slots of tapes are not kept).
        let tape_slots: HashMap<MobId, HashSet<u32>> =
            mobs.iter().filter(|m| matches!(m.kind, MobKind::Source(_))).map(|m| (m.id, m.slots.iter().map(|s| s.id).collect())).collect();
        for m in mobs.iter_mut().filter(|m| matches!(m.kind, MobKind::File { .. })) {
            for s in &mut m.slots {
                fix_source_links(&mut s.segment, &tape_slots);
            }
        }
        if !mobs.iter().any(|m| matches!(m.kind, MobKind::Composition)) {
            return Err(Error::Unsupported("the OMF contains no sequence (composition)".into()));
        }

        let name = mobs
            .iter()
            .find(|m| matches!(m.kind, MobKind::Composition))
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| {
                self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            });
        let origin = self.objref_array(head, "OMFI:HEAD:IdentificationList").into_iter().next().and_then(|i| self.obj(i)).map(|i| Origin {
            company: self.string(i, "OMFI:IDNT:CompanyName").unwrap_or_default(),
            product: self.string(i, "OMFI:IDNT:ProductName").unwrap_or_default(),
            version: self.string(i, "OMFI:IDNT:ProductVersionString").unwrap_or_default(),
            platform: self.string(i, "OMFI:IDNT:Platform").unwrap_or_default(),
        });
        Ok(Project { origin, name, mobs, warnings: ex.warnings })
    }

    fn file_source(
        &self,
        mob: &Obj,
        desc: &Obj,
        uid: Uid,
        media: &HashMap<Uid, &Obj>,
        omf_dir: &Path,
        ex: &mut Extractor,
    ) -> Result<Option<MobKind>, Error> {
        let (container, summary_prop) = match desc.class.as_str() {
            "AIFD" => (AudioContainer::Aifc, "OMFI:AIFD:Summary"),
            "WAVD" => (AudioContainer::Wave, "OMFI:WAVD:Summary"),
            "MDTP" | "MDFM" | "MDNG" | "MDES" => return Ok(None),
            other => {
                // Video (CDCI, RGBA, JPEG...) and Sound Designer II descriptors.
                if other == "SD2D" {
                    ex.warn("Sound Designer II media is not supported; those clips will be offline");
                }
                return Ok(None);
            }
        };
        let summary = self.bytes(desc, summary_prop).map(|b| b.to_vec()).unwrap_or_default();
        let parsed = match container {
            AudioContainer::Aifc => parse_aifc(&summary),
            AudioContainer::Wave | AudioContainer::Pcm => parse_wave(&summary),
        };
        let (channels, bits, rate_hdr, frames_hdr) = parsed.unwrap_or((1, 16, 48000.0, 0));
        let sample_rate = self
            .rational(desc, "OMFI:MDFL:SampleRate")
            .filter(|r| r.den != 0 && r.num > 0)
            .unwrap_or(Rational::new(rate_hdr.round() as i32, 1));
        let length = self.int(desc, "OMFI:MDFL:Length").unwrap_or(frames_hdr as i64);

        // Locators (URL or platform paths) for external media.
        let mut locs: Vec<String> = Vec::new();
        for l in self.objref_array(desc, "OMFI:MDES:Locator") {
            let Some(lo) = self.obj(l) else { continue };
            for key in [
                "OMFI:NETL:URLString",
                "OMFI:UNXL:PathName",
                "OMFI:WINL:FullPathName",
                "OMFI:WINL:PathName",
                "OMFI:DOSL:PathName",
                "OMFI:MACL:PathName",
                "OMFI:MACL:FileName",
                "OMFI:TXTL:Name",
            ] {
                if let Some(s) = self.string(lo, key).filter(|s| !s.is_empty()) {
                    locs.push(s);
                }
            }
        }

        let essence = if let Some(md) = media.get(&uid) {
            let data = md
                .props
                .iter()
                .filter(|(k, (t, _))| t == "omfi:DataValue" && (k.ends_with(":AudioData") || k.ends_with(":Data")))
                .map(|(_, (_, v))| v)
                .max_by_key(|v| v.len());
            match data {
                Some(v) => Essence::Embedded { omf: self.path.clone(), value: v.clone() },
                None => Essence::Missing,
            }
        } else {
            match find_external(&locs, omf_dir, self.string(mob, "OMFI:MOBJ:Name").as_deref()) {
                Some(p) => Essence::External { url: path_to_url(&p) },
                None => {
                    ex.warn(format!(
                        "audio file for '{}' was not found next to the OMF; it will be offline in the AAF",
                        locs.first().cloned().or_else(|| self.string(mob, "OMFI:MOBJ:Name")).unwrap_or_default()
                    ));
                    Essence::Missing
                }
            }
        };

        // Fill in the summary from the embedded file itself when the descriptor lacks one.
        let mut summary = summary;
        if summary.is_empty() {
            if let Essence::Embedded { omf, value } = &essence {
                let head = bento::read_prefix(omf, value, 4096)?;
                summary = head_only(&head, container);
            }
        }

        let locator = match &essence {
            Essence::External { url } => Some(url.clone()),
            _ => locs.first().map(|l| if l.contains("://") { l.clone() } else { path_to_url(Path::new(l)) }),
        };
        Ok(Some(MobKind::File {
            descriptor: AudioDescriptor { container, summary, sample_rate, length, channels, bits },
            essence,
            locator,
        }))
    }
}

/// Keeps the header chunks of an audio file, up to (not including) the sample data.
fn head_only(h: &[u8], c: AudioContainer) -> Vec<u8> {
    let marker: &[u8] = match c {
        AudioContainer::Aifc => b"SSND",
        AudioContainer::Wave | AudioContainer::Pcm => b"data",
    };
    match h.windows(4).position(|w| w == marker) {
        Some(i) => h[..i].to_vec(),
        None => h.to_vec(),
    }
}

pub(crate) fn find_external(locs: &[String], omf_dir: &Path, mob_name: Option<&str>) -> Option<PathBuf> {
    let mut names: Vec<String> = Vec::new();
    for l in locs {
        let p = if l.starts_with("file://") {
            url_to_path(l)
        } else {
            // Classic Mac paths use ':' separators.
            let norm = if l.contains(':') && !l.contains('/') && !l.contains('\\') { l.replace(':', "/") } else { l.replace('\\', "/") };
            Some(PathBuf::from(norm))
        };
        if let Some(p) = p {
            if p.is_absolute() && p.is_file() {
                return Some(p);
            }
            let rel = omf_dir.join(&p);
            if rel.is_file() {
                return Some(rel);
            }
            if let Some(n) = p.file_name() {
                names.push(n.to_string_lossy().into_owned());
            }
        }
    }
    if let Some(n) = mob_name {
        names.push(n.to_string());
    }
    // Look next to the OMF and one folder down (Premiere puts separate audio in a folder).
    let mut dirs = vec![omf_dir.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(omf_dir) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                dirs.push(e.path());
            }
        }
    }
    for n in &names {
        for d in &dirs {
            let p = d.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Replaces references to mobs that are not in the AAF with null references (an original
/// source) in file mobs, and with offline clips elsewhere.
fn fix_source_links(seg: &mut Segment, tapes: &HashMap<MobId, HashSet<u32>>) {
    match seg {
        Segment::Sequence { items, .. } => items.iter_mut().for_each(|i| fix_source_links(i, tapes)),
        Segment::SourceClip { mob, slot, start, .. } => {
            if let Some(slots) = tapes.get(mob) {
                if !slots.contains(slot) {
                    *mob = MobId::ZERO;
                    *slot = 0;
                    *start = 0;
                }
            }
        }
        _ => {}
    }
}

fn unlink(seg: &mut Segment, kept: &HashSet<MobId>, in_file_mob: bool, ex: &mut Extractor) {
    match seg {
        Segment::Sequence { items, .. } => {
            for s in items {
                unlink(s, kept, in_file_mob, ex);
            }
        }
        Segment::Gain { input, .. } => unlink(input, kept, in_file_mob, ex),
        Segment::SourceClip { mob, slot, start, .. } => {
            if !mob.is_zero() && !kept.contains(mob) {
                if in_file_mob {
                    *mob = MobId::ZERO;
                    *slot = 0;
                    *start = 0;
                } else {
                    ex.warn("some clips reference media that is not in the OMF; they will be offline");
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_round_trip() {
        let p = Path::new("/Volumes/Audio Drive/Project #1/Kick (take 2) é.wav");
        let url = path_to_url(p);
        assert!(url.starts_with("file:///Volumes/Audio%20Drive/"));
        assert_eq!(url_to_path(&url).unwrap(), p);
        assert_eq!(url_to_path("file://localhost/a/b%20c.aif").unwrap(), Path::new("/a/b c.aif"));
        assert!(url_to_path("http://x/y").is_none());
    }

    #[test]
    fn gain_encoding() {
        let r = float_to_rational(0.5);
        assert_eq!((r.num, r.den), (1 << 23, 1 << 24));
        let a = Level::Constant(float_to_rational(0.5));
        let b = Level::Varying {
            interp: Interp::Linear,
            points: vec![
                ControlPoint { time: Rational::new(0, 1), value: Rational::new(0, 1) },
                ControlPoint { time: Rational::new(1, 1), value: Rational::new(1, 1) },
            ],
        };
        let Level::Varying { points, .. } = multiply(&a, &b) else { panic!() };
        assert_eq!(points.len(), 2);
        assert!((points[1].value.as_f64() - 0.5).abs() < 1e-6);
        assert!((eval(&b, 0.25) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn audio_headers() {
        // 2 channels, 1000 frames, 24 bit, 48000 Hz (80-bit extended: 0x400E BB80...)
        let mut aifc = b"FORM\0\0\0\x26AIFCCOMM\0\0\0\x12".to_vec();
        aifc.extend([0, 2, 0, 0, 0x03, 0xE8, 0, 24, 0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse_aifc(&aifc), Some((2, 24, 48000.0, 1000)));

        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0".to_vec();
        wav.extend([1, 0, 1, 0]); // PCM, mono
        wav.extend(44100u32.to_le_bytes());
        wav.extend((44100u32 * 2).to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(200u32.to_le_bytes());
        assert_eq!(parse_wave(&wav), Some((1, 16, 44100.0, 100)));
    }
}
