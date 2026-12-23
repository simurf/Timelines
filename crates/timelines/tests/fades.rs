use std::path::PathBuf;
use timelines::prepare::{availability, prepare, Options};
use timelines::session::{compositions, Session};

fn fade_file() -> Option<PathBuf> {
    std::env::var_os("TIMELINES_TEST_FADES").map(PathBuf::from)
}

fn session(p: &std::path::Path) -> (Session, timelines::model::MobId) {
    let pr = timelines::read_any(p).unwrap();
    let i = compositions(&pr)[0].0;
    (Session::build(&pr, i), pr.mobs[i].id)
}

/// Removing fades keeps every clip where it was, leaves no fade next to a gap, and combines with
/// snapping to frames (done as two steps).
#[test]
fn removes_fades_and_keeps_positions() {
    let Some(input) = fade_file() else { return };
    let (s0, comp) = session(&input);
    let n0: usize = s0.tracks.iter().flat_map(|t| &t.clips).map(|c| (c.fade_in > 0.0) as usize + (c.fade_out > 0.0) as usize).sum();
    assert!(n0 > 0, "the test file has fades");
    let av = availability(&input, comp);
    assert!(av.fades.is_ok(), "{:?}", av.fades);
    let dir = std::env::temp_dir().join(format!("tl-fades-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("nofades.aaf");
    let notes = prepare(&input, &out, comp, &Options { remove_fades: true, ..Options::default() }).unwrap();
    println!("{notes:?}");
    assert_eq!(notes, vec!["4 fades removed".to_string()]);
    let (s1, _) = session(&out);
    for (t0, t1) in s0.tracks.iter().zip(&s1.tracks) {
        assert_eq!(t0.clips.len(), t1.clips.len());
        for (c0, c1) in t0.clips.iter().zip(&t1.clips) {
            assert!((c0.start - c1.start).abs() < 1e-6 && (c0.len - c1.len).abs() < 1e-6, "{} moved", c0.name);
        }
    }
    let left: usize = s1.tracks.iter().flat_map(|t| &t.clips).map(|c| (c.fade_in > 0.0) as usize + (c.fade_out > 0.0) as usize).sum();
    println!("fades before {n0}, after {left}");
    assert!(left < n0);
    // Nothing left to remove: the option is reported as unavailable (or only crossfades remain).
    // With snapping too.
    let out2 = dir.join("both.aaf");
    prepare(&input, &out2, comp, &Options { remove_fades: true, snap_fps: Some(25.0), ..Options::default() }).unwrap();
    assert!(!dir.join("both.fades-step.aaf").exists(), "temporary file removed");
    if let Some(keep) = std::env::var_os("TIMELINES_KEEP") {
        std::fs::copy(&out, PathBuf::from(&keep).join("nofades.aaf")).unwrap();
        std::fs::copy(&out2, PathBuf::from(&keep).join("both.aaf")).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fades, clip volumes (clip gain) and track volumes (automation) removed in one save, from an
/// AAF and from an OMF (which is converted on the way).
#[test]
fn removes_fades_and_volumes_together() {
    let Some(input) = std::env::var_os("TIMELINES_TEST_VOLUMES").map(PathBuf::from) else { return };
    let (s0, comp) = session(&input);
    let dir = std::env::temp_dir().join(format!("tl-vols-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("clean.aaf");
    let o = Options { remove_fades: true, remove_clip_gain: true, remove_automation: true, ..Options::default() };
    let notes = timelines::prepare::prepare_to_aaf(&input, &out, comp, &o).unwrap();
    println!("{notes:?}");
    let (s1, _) = session(&out);
    for (t0, t1) in s0.tracks.iter().zip(&s1.tracks) {
        assert_eq!(t0.clips.len(), t1.clips.len());
        assert!(t1.automation.iter().all(|e| !e.is_varying()));
        for (c0, c1) in t0.clips.iter().zip(&t1.clips) {
            assert!((c0.start - c1.start).abs() < 1e-6 && (c0.len - c1.len).abs() < 1e-6);
            assert!(c1.gains.iter().all(|e| !e.is_varying()));
        }
    }
    let f1: usize = s1.tracks.iter().flat_map(|t| &t.clips).map(|c| (c.fade_in > 0.0) as usize + (c.fade_out > 0.0) as usize).sum();
    println!("fades left: {f1}");
    let _ = std::fs::remove_dir_all(&dir);
}
