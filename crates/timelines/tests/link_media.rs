use std::path::PathBuf;

fn sample() -> Option<PathBuf> {
    std::env::var_os("TIMELINES_TEST_OMF").map(PathBuf::from)
}

#[test]
fn linked_export_writes_media_and_shrinks_aaf() {
    let Some(omf) = sample() else { return };
    let dir = std::env::temp_dir().join(format!("tl-link-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let self_aaf = dir.join("self.aaf");
    let linked = dir.join("linked.aaf");
    timelines::convert_file(&omf, &self_aaf).unwrap();
    let folder = timelines::default_media_folder(&linked);
    let r = timelines::convert_file_with(&omf, &linked, &timelines::ConvertOptions { media: timelines::Media::Link { folder: folder.clone() }, ..Default::default() }).unwrap();
    assert!(r.linked_files > 0);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), r.linked_files);
    assert!(std::fs::metadata(&linked).unwrap().len() < std::fs::metadata(&self_aaf).unwrap().len());
    let _ = std::fs::remove_dir_all(&dir);
}
