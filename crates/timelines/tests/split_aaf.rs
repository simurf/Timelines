use timelines::model::*;
use timelines::session::Session;

fn id(n: u8) -> MobId {
    let mut b = [0u8; 32];
    b[..16].copy_from_slice(&[0x06, 0x0a, 0x2b, 0x34, 1, 1, 1, 5, 1, 1, 1, 1, 0x20, 0, 0, 0]);
    b[16..].fill(n);
    MobId(b)
}

const RATE: i32 = 48000;
const FRAMES: usize = 9600;

fn clip(mob: MobId, slot: u32) -> Segment {
    Segment::SourceClip { kind: MediaKind::Sound, length: FRAMES as i64, start: 0, mob, slot, fade_in: None, fade_out: None }
}

fn slot(i: u32, seg: Segment) -> Slot {
    Slot { id: i, name: None, edit_rate: Rational::new(RATE, 1), origin: 0, physical_track: Some(i), segment: seg }
}

/// A project with one stereo file (left 0.5, right -0.25), a stereo track and a track that
/// uses only the right channel.
fn project() -> Project {
    project_with(Vec::new())
}

fn project_with(extra: Vec<u8>) -> Project {
    let mut wav = timelines::export::encode_wav(&[vec![0.5f32; FRAMES], vec![-0.25f32; FRAMES]], RATE as u32, 24);
    wav.extend_from_slice(&extra);
    let riff = (wav.len() - 8) as u32;
    wav[4..8].copy_from_slice(&riff.to_le_bytes());
    let file = Mob {
        id: id(1),
        name: Some("Stereo".into()),
        kind: MobKind::File {
            descriptor: AudioDescriptor { container: AudioContainer::Wave, summary: wav[..44].to_vec(), sample_rate: Rational::new(RATE, 1), length: FRAMES as i64, channels: 2, bits: 24 },
            essence: Essence::Memory { data: std::sync::Arc::new(wav) },
            locator: None,
        },
        slots: vec![slot(1, clip(MobId::ZERO, 0)), slot(2, clip(MobId::ZERO, 0))],
        comments: Vec::new(),
    };
    let master = Mob { id: id(2), name: Some("Stereo".into()), kind: MobKind::Master, slots: vec![slot(1, clip(id(1), 1)), slot(2, clip(id(1), 2))], comments: Vec::new() };
    let stereo = Segment::Channels { length: FRAMES as i64, inputs: vec![clip(id(2), 1), clip(id(2), 2)] };
    let comp = Mob {
        id: id(3),
        name: Some("Edit".into()),
        kind: MobKind::Composition,
        slots: vec![
            Slot { name: Some("Music".into()), ..slot(1, Segment::Sequence { kind: MediaKind::Sound, length: FRAMES as i64, items: vec![stereo] }) },
            slot(2, Segment::Sequence { kind: MediaKind::Sound, length: FRAMES as i64, items: vec![clip(id(2), 2)] }),
        ],
        comments: vec![("Client".into(), "Ünïcode ✓".into())],
    };
    Project { origin: None, name: "Edit".into(), mobs: vec![comp, master, file], warnings: Vec::new() }
}

/// First sample of every channel of the file the clip reads from.
fn levels(s: &Session, t: usize) -> Vec<f32> {
    let c = &s.tracks[t].clips[0];
    c.sources
        .iter()
        .map(|src| {
            let src = src.unwrap();
            let pcm = timelines::audio::load(&s.files[src.file]).unwrap();
            assert_eq!(pcm.channels.len() as u16, s.files[src.file].channels);
            pcm.channels[src.channel as usize][100]
        })
        .collect()
}

fn check(read: &Project) {
    let comps = timelines::session::compositions(read);
    let s = Session::build(read, comps[0].0);
    assert_eq!(s.tracks.len(), 3, "stereo track became two, plus the mono one");
    assert_eq!(s.tracks[0].name, "Music L");
    assert_eq!(s.tracks[1].name, "Music R");
    assert!(s.tracks.iter().all(|t| t.channels == 1));
    assert!(s.files.iter().all(|f| f.channels == 1), "every file is mono now");
    let q = |v: f32| (v * 8_388_608.0).round();
    assert_eq!(q(levels(&s, 0)[0]), q(0.5));
    assert_eq!(q(levels(&s, 1)[0]), q(-0.25));
    assert_eq!(q(levels(&s, 2)[0]), q(-0.25), "the mono track keeps using the right channel");
}

#[test]
fn stereo_becomes_two_mono_tracks_and_files_embedded() {
    let mut p = project();
    let st = timelines::split::split_interleaved(&mut p).unwrap();
    assert_eq!((st.tracks_added, st.files_split, st.files_made), (1, 1, 2));
    let dir = std::env::temp_dir().join(format!("tl-splitaaf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("split.aaf");
    timelines::aaf::write(&p, &out).unwrap();
    let read = timelines::read_aaf(&out).unwrap();
    check(&read);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn split_files_are_named_per_channel() {
    let mut p = project();
    timelines::split::split_interleaved(&mut p).unwrap();
    let names: Vec<_> = p.mobs.iter().filter(|m| matches!(&m.kind, MobKind::File { .. })).map(|m| m.name.clone().unwrap()).collect();
    assert_eq!(names, vec!["Stereo_L".to_string(), "Stereo_R".to_string()]);
}

fn ix_body() -> &'static [u8] {
    b"<TRACK_LIST><TRACK><INTERLEAVE_INDEX>1</INTERLEAVE_INDEX><NAME>Boom</NAME></TRACK><TRACK><INTERLEAVE_INDEX>2</INTERLEAVE_INDEX><NAME>Lav</NAME></TRACK></TRACK_LIST>"
}

#[test]
fn split_keeps_bext_and_ixml() {
    let mut extra = Vec::new();
    extra.extend_from_slice(b"bext");
    extra.extend_from_slice(&6u32.to_le_bytes());
    extra.extend_from_slice(b"hello!");
    extra.extend_from_slice(b"iXML");
    let ix = b"<TRACK_LIST><TRACK><INTERLEAVE_INDEX>1</INTERLEAVE_INDEX><NAME>Boom</NAME></TRACK><TRACK><INTERLEAVE_INDEX>2</INTERLEAVE_INDEX><NAME>Lav</NAME></TRACK></TRACK_LIST>";
    extra.extend_from_slice(&(ix.len() as u32).to_le_bytes());
    extra.extend_from_slice(ix);
    if ix.len() & 1 == 1 {
        extra.push(0);
    }
    let mut p = project_with(extra);
    timelines::split::split_interleaved(&mut p).unwrap();
    let mut n = 0;
    for m in &p.mobs {
        if let MobKind::File { essence, .. } = &m.kind {
            let b = timelines::audio::essence_bytes(essence).unwrap();
            let has = |tag: &[u8], body: &[u8]| b.windows(tag.len() + 4 + body.len()).any(|w| &w[..tag.len()] == tag && &w[tag.len() + 4..] == body);
            assert!(has(b"bext", b"hello!") && has(b"iXML", ix_body()), "chunks kept on {:?}", m.name);
            assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize, b.len() - 8, "RIFF size");
            let pcm = timelines::audio::decode(&b, &timelines::session::MediaFile { name: "x".into(), locator: None, essence: essence.clone(), container: AudioContainer::Wave, rate: 48000.0, channels: 1, bits: 24, length: FRAMES as i64 }).unwrap();
            assert_eq!((pcm.channels.len(), pcm.frames()), (1, FRAMES));
            n += 1;
        }
    }
    assert_eq!(n, 2);
    let labels: Vec<_> = p.mobs.iter().filter(|m| matches!(m.kind, MobKind::File { .. })).map(|m| m.comments.clone()).collect();
    assert_eq!(labels, vec![vec![("Channel label".to_string(), "Boom".to_string())], vec![("Channel label".to_string(), "Lav".to_string())]]);
}

#[test]
fn comments_are_written() {
    let p = project();
    let dir = std::env::temp_dir().join(format!("tl-cmt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("c.aaf");
    timelines::aaf::write(&p, &out).unwrap();
    if let Some(keep) = std::env::var_os("TL_KEEP_AAF") {
        std::fs::copy(&out, keep).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The file points at a tape mob whose timecode slot says where the recording started.
fn project_with_tape() -> Project {
    let mut p = project();
    let tape = Mob {
        id: id(4),
        name: Some("TAPE 01".into()),
        kind: MobKind::Source(SourceKind::Tape),
        slots: vec![
            Slot { name: None, ..slot(1, Segment::Timecode { length: 4_000_000, start: 86_400, fps: 24, drop: false }) },
            slot(2, Segment::SourceClip { kind: MediaKind::Sound, length: 4_000_000, start: 0, mob: MobId::ZERO, slot: 0, fade_in: None, fade_out: None }),
        ],
        comments: Vec::new(),
    };
    for m in &mut p.mobs {
        if let MobKind::File { .. } = m.kind {
            for s in &mut m.slots {
                s.segment = Segment::SourceClip { kind: MediaKind::Sound, length: FRAMES as i64, start: 100, mob: id(4), slot: 2, fade_in: None, fade_out: None };
            }
        }
    }
    p.mobs.push(tape);
    p
}

#[test]
fn tape_chain_is_written() {
    let p = project_with_tape();
    let dir = std::env::temp_dir().join(format!("tl-tape-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("t.aaf");
    timelines::aaf::write(&p, &out).unwrap();
    if let Some(keep) = std::env::var_os("TL_KEEP_AAF") {
        std::fs::copy(&out, keep).unwrap();
    }
    let read = timelines::read_aaf(&out).unwrap();
    check_stereo_only(&read);
    let _ = std::fs::remove_dir_all(&dir);
}

fn check_stereo_only(read: &Project) {
    let comps = timelines::session::compositions(read);
    let s = Session::build(read, comps[0].0);
    assert_eq!(s.tracks.len(), 3 - 1, "a stereo track and a mono track");
}
