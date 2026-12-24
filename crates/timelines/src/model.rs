//! Format-neutral description of an edit, filled from OMF and written to AAF.
//!
//! It deliberately mirrors the mob structure that OMF 2 and AAF share (composition mob ->
//! master mob -> file source mob), so that clip offsets and track/channel mappings survive
//! the conversion unchanged.

use std::path::PathBuf;

use crate::bento::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rational {
    pub num: i32,
    pub den: i32,
}

impl Rational {
    pub fn new(num: i32, den: i32) -> Self {
        Rational { num, den }
    }
    pub fn as_f64(&self) -> f64 {
        if self.den == 0 { 0.0 } else { self.num as f64 / self.den as f64 }
    }
}

/// 32-byte SMPTE UMID as used for AAF MobIDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MobId(pub [u8; 32]);

impl MobId {
    pub const ZERO: MobId = MobId([0; 32]);
    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Sound,
    Picture,
    Timecode,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interp {
    Linear,
    Constant,
    Log,
    Power,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlPoint {
    /// Position within the segment, 0.0 ..= 1.0.
    pub time: Rational,
    pub value: Rational,
}

/// Linear gain, constant or varying over the length of the segment it applies to.
#[derive(Debug, Clone, PartialEq)]
pub enum Level {
    Constant(Rational),
    Varying { interp: Interp, points: Vec<ControlPoint> },
}

#[derive(Debug, Clone)]
pub enum Segment {
    Sequence { kind: MediaKind, length: i64, items: Vec<Segment> },
    Filler { kind: MediaKind, length: i64 },
    SourceClip {
        kind: MediaKind,
        length: i64,
        start: i64,
        mob: MobId,
        slot: u32,
        fade_in: Option<(i64, FadeType)>,
        fade_out: Option<(i64, FadeType)>,
    },
    /// Clip gain / volume applied to the input segment ("Mono Audio Gain").
    Gain { length: i64, level: Level, input: Box<Segment> },
    /// A fade or cross-fade between the neighbouring segments of a sequence.
    Transition { kind: MediaKind, length: i64, cut_point: i64, level: Option<Level> },
    Timecode { length: i64, start: i64, fps: u16, drop: bool },
    /// One multichannel clip made of a mono segment per channel (AAF "Audio Channel Combiner").
    Channels { length: i64, inputs: Vec<Segment> },
}

impl Segment {
    pub fn length(&self) -> i64 {
        match self {
            Segment::Sequence { length, .. }
            | Segment::Filler { length, .. }
            | Segment::SourceClip { length, .. }
            | Segment::Gain { length, .. }
            | Segment::Transition { length, .. }
            | Segment::Timecode { length, .. }
            | Segment::Channels { length, .. } => *length,
        }
    }
    pub fn kind(&self) -> MediaKind {
        match self {
            Segment::Sequence { kind, .. }
            | Segment::Filler { kind, .. }
            | Segment::SourceClip { kind, .. }
            | Segment::Transition { kind, .. } => *kind,
            Segment::Gain { input, .. } => input.kind(),
            Segment::Timecode { .. } => MediaKind::Timecode,
            Segment::Channels { .. } => MediaKind::Sound,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeType {
    None,
    Linear,
    Power,
}

#[derive(Debug, Clone)]
pub struct Slot {
    pub id: u32,
    pub name: Option<String>,
    pub edit_rate: Rational,
    pub origin: i64,
    pub physical_track: Option<u32>,
    pub segment: Segment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioContainer {
    Aifc,
    Wave,
    /// Raw PCM samples (little endian), described only by the descriptor.
    Pcm,
}

#[derive(Debug, Clone)]
pub enum Essence {
    /// Audio stored inside the OMF; `value` points at a complete AIFC or WAVE file.
    Embedded { omf: PathBuf, value: Value },
    /// Audio in a separate file next to the OMF.
    External { url: String },
    /// Audio stored inside an AAF file, in the named structured storage stream.
    AafStream { file: PathBuf, stream: String },
    /// Audio held in memory (a file made by splitting an interleaved one); it is written into the
    /// AAF, or into the media folder when linking.
    Memory { data: std::sync::Arc<Vec<u8>> },
    /// Media we could not find; the AAF will reference it by name only.
    Missing,
}

#[derive(Debug, Clone)]
pub struct AudioDescriptor {
    pub container: AudioContainer,
    /// The AIFC/WAVE header ("Summary") without the sample data.
    pub summary: Vec<u8>,
    pub sample_rate: Rational,
    pub length: i64,
    pub channels: u16,
    pub bits: u16,
}

#[derive(Debug, Clone)]
pub enum MobKind {
    Composition,
    Master,
    /// A source mob describing an audio file.
    File { descriptor: AudioDescriptor, essence: Essence, locator: Option<String> },
    /// The tape or film a file was recorded from. Its timecode slots give the clips their
    /// source timecode.
    Source(SourceKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Tape,
    Film,
}

#[derive(Debug, Clone)]
pub struct Mob {
    pub id: MobId,
    pub name: Option<String>,
    pub kind: MobKind,
    pub slots: Vec<Slot>,
    /// User comments and attributes of the source (name, text); written as AAF UserComments.
    pub comments: Vec<(String, String)>,
}

/// The application that made the source file (the OMF/AAF identification record).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Origin {
    pub company: String,
    pub product: String,
    pub version: String,
    pub platform: String,
}

#[derive(Debug, Clone, Default)]
pub struct Project {
    /// Who made the source file; kept as an earlier entry of the AAF identification list.
    pub origin: Option<Origin>,
    pub name: String,
    pub mobs: Vec<Mob>,
    pub warnings: Vec<String>,
}
