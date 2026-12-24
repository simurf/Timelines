//! Convert OMF Interchange 2.0 files (as exported by Adobe Premiere Pro, Avid and others)
//! into AAF files that DAWs such as Nuendo, Pro Tools and Logic can import.
//!
//! ```no_run
//! let report = timelines::convert_file("edit.omf".as_ref(), "edit.aaf".as_ref()).unwrap();
//! println!("{} tracks, {} clips", report.tracks, report.clips);
//! ```

pub mod aaf;
pub mod aaf_read;
pub mod bento;
pub mod cfb_repair;
pub mod model;
pub mod omf;
pub mod prepare;
pub mod session;
pub mod audio;
pub mod check;
pub mod export;
pub mod split;
pub mod video;

use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    NotOmf(String),
    Corrupt(String),
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::NotOmf(m) => write!(f, "not an OMF file: {m}"),
            Error::Corrupt(m) => write!(f, "damaged OMF file: {m}"),
            Error::Unsupported(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// What a conversion produced.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub output: PathBuf,
    pub sequence: String,
    pub tracks: usize,
    pub clips: usize,
    pub fades: usize,
    pub gain_changes: usize,
    pub embedded_files: usize,
    pub external_files: usize,
    pub missing_files: usize,
    /// Audio files written next to the AAF and linked from it (see [`Media::Link`]).
    pub linked_files: usize,
    pub media_folder: Option<PathBuf>,
    /// Tracks added when splitting multichannel tracks into mono ones.
    pub tracks_split: usize,
    /// Interleaved files replaced by mono files.
    pub files_split: usize,
    pub warnings: Vec<String>,
}

fn count(seg: &model::Segment, r: &mut Report) {
    use model::Segment::*;
    match seg {
        Sequence { items, .. } => items.iter().for_each(|s| count(s, r)),
        SourceClip { .. } => r.clips += 1,
        Gain { input, .. } => {
            r.gain_changes += 1;
            count(input, r)
        }
        Transition { .. } => r.fades += 1,
        _ => {}
    }
}

/// Reads an OMF file into the format-neutral model.
pub fn read_omf(input: &Path) -> Result<model::Project, Error> {
    omf::OmfFile::open(input)?.to_project()
}

/// How the audio goes into the AAF.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Media {
    /// The audio is stored inside the AAF (one self-contained file).
    #[default]
    Embed,
    /// The audio is written as separate files into `folder` and the AAF links to them.
    Link { folder: PathBuf },
}

#[derive(Debug, Clone, Default)]
pub struct ConvertOptions {
    pub media: Media,
    /// Split interleaved (stereo / multichannel) audio into mono files, with an extra track for
    /// each extra channel, for DAWs that cannot read interleaved files.
    pub split_interleaved: bool,
}

/// The folder used for linked audio when none is chosen: "<name> Media" next to the AAF.
pub fn default_media_folder(output: &Path) -> PathBuf {
    let stem = output.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Audio".into());
    output.with_file_name(format!("{stem} Media"))
}

/// Writes every embedded audio file of `project` into `folder` and points the project at those
/// files instead. Returns how many files were written. Files keep their own format (WAVE or AIFF).
fn link_media(project: &mut model::Project, folder: &Path, warnings: &mut Vec<String>) -> Result<usize, Error> {
    std::fs::create_dir_all(folder)?;
    let folder = std::fs::canonicalize(folder)?;
    let mut used = std::collections::HashSet::new();
    let mut n = 0;
    for m in &mut project.mobs {
        let model::MobKind::File { essence, locator, .. } = &mut m.kind else { continue };
        if !matches!(essence, model::Essence::Embedded { .. } | model::Essence::Memory { .. }) {
            continue;
        }
        let bytes = audio::essence_bytes(essence)?;
        let ext = match (bytes.get(..4), bytes.get(8..12)) {
            (Some(b"RIFF"), _) => "wav",
            (Some(b"FORM"), Some(b"AIFF")) | (Some(b"FORM"), Some(b"AIFC")) => "aif",
            _ => {
                warnings.push(format!("{}: audio is not a WAVE or AIFF file, so it stays inside the AAF", m.name.clone().unwrap_or_default()));
                continue;
            }
        };
        let base = export::safe_name(m.name.as_deref().filter(|s| !s.is_empty()).unwrap_or("Audio"));
        let mut name = format!("{base}.{ext}");
        let mut k = 1;
        while !used.insert(name.to_lowercase()) {
            k += 1;
            name = format!("{base} ({k}).{ext}");
        }
        let path = folder.join(&name);
        std::fs::write(&path, &bytes)?;
        let url = omf::path_to_url(&path);
        *locator = Some(url.clone());
        *essence = model::Essence::External { url };
        n += 1;
    }
    Ok(n)
}

/// Converts one OMF file to AAF with the audio stored inside the AAF.
pub fn convert_file(input: &Path, output: &Path) -> Result<Report, Error> {
    convert_file_with(input, output, &ConvertOptions::default())
}

/// Converts one OMF file to AAF, either self-contained or linked to audio files in a folder.
pub fn convert_file_with(input: &Path, output: &Path, opts: &ConvertOptions) -> Result<Report, Error> {
    let mut project = read_omf(input)?;
    let mut extra = Vec::new();
    let mut linked = 0;
    let mut media_folder = None;
    let mut stats = split::SplitStats::default();
    if opts.split_interleaved {
        stats = split::split_interleaved(&mut project)?;
    }
    if let Media::Link { folder } = &opts.media {
        linked = link_media(&mut project, folder, &mut extra)?;
        media_folder = Some(folder.clone());
    }
    aaf::write(&project, output)?;
    let mut r = Report { output: output.to_path_buf(), sequence: project.name.clone(), linked_files: linked, media_folder, tracks_split: stats.tracks_added, files_split: stats.files_split, ..Default::default() };
    for m in &project.mobs {
        match &m.kind {
            model::MobKind::Composition => {
                for s in &m.slots {
                    if s.segment.kind() == model::MediaKind::Sound {
                        r.tracks += 1;
                        count(&s.segment, &mut r);
                    }
                }
            }
            model::MobKind::File { essence, .. } => match essence {
                model::Essence::Embedded { .. } | model::Essence::Memory { .. } | model::Essence::AafStream { .. } => r.embedded_files += 1,
                model::Essence::External { .. } => r.external_files += 1,
                model::Essence::Missing => r.missing_files += 1,
            },
            model::MobKind::Master | model::MobKind::Source(_) => {}
        }
    }
    r.external_files -= linked.min(r.external_files);
    r.warnings = project.warnings;
    r.warnings.extend(extra);
    Ok(r)
}

/// The output path used when none is given: same folder and name, `.aaf` extension.
pub fn default_output(input: &Path) -> PathBuf {
    input.with_extension("aaf")
}

/// Human readable summary of a project (used by `timelines --dump`).
pub fn describe(p: &model::Project) -> String {
    use model::*;
    use std::fmt::Write;
    fn hex(id: &MobId) -> String {
        id.0[16..].iter().map(|b| format!("{b:02x}")).collect()
    }
    fn lvl(l: &Level) -> String {
        match l {
            Level::Constant(r) => format!("{:+.2} dB", 20.0 * r.as_f64().max(1e-9).log10()),
            Level::Varying { points, .. } => format!(
                "envelope [{}]",
                points
                    .iter()
                    .map(|c| format!("{:.3}:{:+.1}dB", c.time.as_f64(), 20.0 * c.value.as_f64().max(1e-9).log10()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
    fn seg(s: &Segment, pos: i64, ind: usize, names: &std::collections::HashMap<MobId, String>, out: &mut String) {
        let pad = " ".repeat(ind);
        match s {
            Segment::Sequence { items, .. } => {
                let mut t = pos;
                for it in items {
                    if let Segment::Transition { length, .. } = it {
                        t -= length;
                    }
                    seg(it, t, ind, names, out);
                    if !matches!(it, Segment::Transition { .. }) {
                        t += it.length();
                    }
                }
            }
            Segment::Filler { length, .. } => {
                let _ = writeln!(out, "{pad}@{pos:>10}  gap      len {length}");
            }
            Segment::SourceClip { length, start, mob, slot, .. } => {
                let n = names.get(mob).cloned().unwrap_or_else(|| hex(mob));
                let _ = writeln!(out, "{pad}@{pos:>10}  clip     len {length} from {start} of \"{n}\" ch {slot}");
            }
            Segment::Gain { level, input, .. } => {
                let _ = writeln!(out, "{pad}@{pos:>10}  gain     {}", lvl(level));
                seg(input, pos, ind + 2, names, out);
            }
            Segment::Transition { length, cut_point, .. } => {
                let _ = writeln!(out, "{pad}@{pos:>10}  fade     len {length} cut {cut_point}");
            }
            Segment::Channels { inputs, .. } => {
                let _ = writeln!(out, "{pad}@{pos:>10}  {} channels", inputs.len());
                for i in inputs {
                    seg(i, pos, ind + 2, names, out);
                }
            }
            Segment::Timecode { start, fps, drop, .. } => {
                let _ = writeln!(out, "{pad}            timecode start {start} @ {fps} fps{}", if *drop { " DF" } else { "" });
            }
        }
    }
    let names: std::collections::HashMap<MobId, String> =
        p.mobs.iter().filter_map(|m| m.name.clone().map(|n| (m.id, n))).collect();
    let mut out = String::new();
    for m in &p.mobs {
        match &m.kind {
            MobKind::Composition => {
                let _ = writeln!(out, "SEQUENCE \"{}\"", m.name.clone().unwrap_or_default());
                for s in &m.slots {
                    let _ = writeln!(
                        out,
                        "  track {} \"{}\" ({}/{} edit rate)",
                        s.id,
                        s.name.clone().unwrap_or_default(),
                        s.edit_rate.num,
                        s.edit_rate.den
                    );
                    seg(&s.segment, 0, 4, &names, &mut out);
                }
            }
            MobKind::File { descriptor: d, essence, .. } => {
                let e = match essence {
                    Essence::Embedded { value, .. } => format!("embedded {} bytes", value.len()),
                    Essence::Memory { data } => format!("embedded {} bytes", data.len()),
                    Essence::AafStream { stream, .. } => format!("embedded in {stream}"),
                    Essence::External { url } => format!("external {url}"),
                    Essence::Missing => "MISSING".into(),
                };
                let _ = writeln!(
                    out,
                    "FILE \"{}\" {:?} {} ch {} bit {} Hz, {} samples, {e}",
                    m.name.clone().unwrap_or_default(),
                    d.container,
                    d.channels,
                    d.bits,
                    d.sample_rate.as_f64(),
                    d.length
                );
            }
            MobKind::Source(k) => {
                let _ = writeln!(out, "{} \"{}\"", if *k == SourceKind::Tape { "TAPE" } else { "FILM" }, m.name.clone().unwrap_or_default());
                for s in &m.slots {
                    if let Segment::Timecode { start, fps, drop, .. } = &s.segment {
                        let _ = writeln!(out, "  source timecode starts at frame {start} ({fps} fps{})", if *drop { ", drop frame" } else { "" });
                    }
                }
            }
            MobKind::Master => {}
        }
    }
    for w in &p.warnings {
        let _ = writeln!(out, "NOTE: {w}");
    }
    out
}

/// Reads an AAF file into the format-neutral model.
pub fn read_aaf(input: &Path) -> Result<model::Project, Error> {
    aaf_read::AafFile::open(input)?.to_project()
}

/// Reads an OMF or AAF file, deciding by its contents.
pub fn read_any(input: &Path) -> Result<model::Project, Error> {
    let mut head = [0u8; 8];
    use std::io::Read;
    let n = std::fs::File::open(input)?.read(&mut head)?;
    if n == 8 && head == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        read_aaf(input)
    } else {
        read_omf(input)
    }
}

/// Reads a file and builds the session of its main composition (the edit itself).
pub fn open_session(input: &Path) -> Result<session::Session, Error> {
    let p = read_any(input)?;
    let comps = session::compositions(&p);
    let Some((idx, _)) = comps.first() else {
        return Err(Error::Unsupported("the file has no sequence".into()));
    };
    Ok(session::Session::build(&p, *idx))
}
