use timelines::export::{export, ExportOptions, Mode};
use timelines::model::{AudioContainer, Essence};
use timelines::session::{Clip, MediaFile, Session, Source, Track};

fn wav_info(p: &std::path::Path) -> (u16, Vec<i32>) {
    let b = std::fs::read(p).unwrap();
    let ch = u16::from_le_bytes([b[22], b[23]]);
    let k = b.windows(4).position(|w| w == b"data").unwrap();
    let n = u32::from_le_bytes(b[k + 4..k + 8].try_into().unwrap()) as usize;
    let d = &b[k + 8..k + 8 + n];
    // 24-bit samples
    let s = d.chunks_exact(3).map(|c| i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8).collect();
    (ch, s)
}

/// A stereo clip (left +, right -) exports as one stereo file or as _L and _R, tracks and clips.
#[test]
fn stereo_interleaved_or_split() {
    let dir = std::env::temp_dir().join(format!("tl-stereo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.wav");
    let frames = 4800usize;
    let l = vec![0.5f32; frames];
    let r = vec![-0.25f32; frames];
    std::fs::write(&src, timelines::export::encode_wav(&[l, r], 48000, 24)).unwrap();
    let file = MediaFile {
        name: "src".into(),
        locator: None,
        essence: Essence::External { url: timelines::omf::path_to_url(&src) },
        container: AudioContainer::Wave,
        rate: 48000.0,
        channels: 2,
        bits: 24,
        length: frames as i64,
    };
    let clip = Clip {
        name: "Stereo clip".into(),
        start: 0.0,
        len: 0.1,
        offset: 0.0,
        sources: vec![Some(Source { file: 0, channel: 0 }), Some(Source { file: 0, channel: 1 })],
        gains: vec![],
        fade_in: 0.0,
        fade_out: 0.0,
    };
    let s = Session { name: "t".into(), tracks: vec![Track { name: "Music".into(), channels: 2, clips: vec![clip], automation: vec![] }], files: vec![file], duration: 0.1, ..Default::default() };
    let q = |v: i32| v as f64 / 8388608.0;
    for mode in [Mode::Tracks, Mode::Clips] {
        let a = dir.join(format!("inter-{mode:?}"));
        let rep = export(&s, &a, &ExportOptions { mode, bits: 24, split: false }).unwrap();
        assert_eq!(rep.files.len(), 1);
        let (ch, d) = wav_info(&rep.files[0]);
        assert_eq!(ch, 2);
        assert!((q(d[0]) - 0.5).abs() < 1e-4 && (q(d[1]) + 0.25).abs() < 1e-4);

        let b = dir.join(format!("split-{mode:?}"));
        let rep = export(&s, &b, &ExportOptions { mode, bits: 24, split: true }).unwrap();
        let names: Vec<_> = rep.files.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(rep.files.len(), 2, "{names:?}");
        assert!(names[0].ends_with("_L.wav") && names[1].ends_with("_R.wav"), "{names:?}");
        let (c0, left) = wav_info(&rep.files[0]);
        let (c1, right) = wav_info(&rep.files[1]);
        assert_eq!((c0, c1), (1, 1));
        assert!((q(left[100]) - 0.5).abs() < 1e-4 && (q(right[100]) + 0.25).abs() < 1e-4, "L and R are the right channels");
        assert_eq!(left.len(), right.len());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
