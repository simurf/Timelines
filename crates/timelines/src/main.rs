use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
timelines - convert OMF files to AAF

USAGE:
    timelines [OPTIONS] <FILE.omf>...

Each input is written next to itself with an .aaf extension unless -o is given.

OPTIONS:
    -o, --output <PATH>   Output file (one input) or folder (several inputs)
    -f, --force           Overwrite existing AAF files
        --dump            Print the tracks and clips found in the file instead of converting
        --export-wav <DIR>  Write the audio as WAV files into DIR: one per track (default,
                          rendered with gain and fades) or one per clip (--clips)
        --clips           With --export-wav: one untouched WAV per clip
        --bits <16|24|32> With --export-wav: sample size (default 24)
        --split           One mono file per channel instead of interleaved stereo, for DAWs that
                          cannot read interleaved files. With --export-wav: name_L, name_R files.
                          When converting to AAF: stereo tracks become two mono tracks and the
                          audio is written as mono files
        --link-media[=DIR]  Do not embed the audio: write it as WAV/AIFF files into DIR (default:
                          NAME Media, next to each AAF) and link the AAF to them
        --check           Check the audio files of each input (missing, undecodable, too short)
        --compare         Compare exactly two files (OMF or AAF) clip by clip
    -h, --help            Show this help
";

fn main() -> ExitCode {
    let mut inputs = Vec::new();
    let mut output: Option<PathBuf> = None;
    let mut force = false;
    let mut dump = false;
    let mut export_dir: Option<PathBuf> = None;
    let mut clips = false;
    let mut bits = 24u16;
    let mut split = false;
    let mut check = false;
    let mut link: Option<Option<PathBuf>> = None;
    let mut compare = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-o" | "--output" => output = args.next().map(PathBuf::from),
            "-f" | "--force" => force = true,
            "--dump" => dump = true,
            "--export-wav" => export_dir = args.next().map(PathBuf::from),
            "--clips" => clips = true,
            "--split" => split = true,
            "--bits" => bits = args.next().and_then(|b| b.parse().ok()).unwrap_or(24),
            "--check" => check = true,
            "--link-media" => link = Some(None),
            a if a.starts_with("--link-media=") => link = Some(Some(PathBuf::from(&a["--link-media=".len()..]))),
            "--compare" => compare = true,
            _ => inputs.push(PathBuf::from(a)),
        }
    }
    if inputs.is_empty() {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut failed = 0;
    if compare {
        if inputs.len() != 2 {
            eprintln!("--compare needs exactly two files");
            return ExitCode::from(2);
        }
        let open = |p: &PathBuf| timelines::open_session(p).map_err(|e| format!("{}: {e}", p.display()));
        return match (open(&inputs[0]), open(&inputs[1])) {
            (Ok(a), Ok(b)) => {
                let c = timelines::check::compare(&a, &b, 0.001);
                println!("{}: {} tracks, {} clips\n{}: {} tracks, {} clips", inputs[0].display(), c.tracks.0, c.clips.0, inputs[1].display(), c.tracks.1, c.clips.1);
                print!("{}", c.to_text());
                if c.is_same() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
            }
            (a, b) => {
                for e in [a.err(), b.err()].into_iter().flatten() {
                    eprintln!("{e}");
                }
                ExitCode::FAILURE
            }
        };
    }
    for input in &inputs {
        if check || export_dir.is_some() {
            match timelines::open_session(input) {
                Err(e) => {
                    eprintln!("{}: {e}", input.display());
                    failed += 1;
                }
                Ok(s) => {
                    if check {
                        let r = timelines::check::media_check(&s, true);
                        println!("{}", input.display());
                        print!("{}", r.to_text());
                        if r.problems() > 0 {
                            failed += 1;
                        }
                    }
                    if let Some(dir) = &export_dir {
                        let dir = if inputs.len() > 1 { dir.join(input.file_stem().unwrap_or_default()) } else { dir.clone() };
                        let o = timelines::export::ExportOptions { mode: if clips { timelines::export::Mode::Clips } else { timelines::export::Mode::Tracks }, bits, split };
                        match timelines::export::export(&s, &dir, &o) {
                            Ok(r) => {
                                println!("{}: wrote {} WAV file{} to {}", input.display(), r.files.len(), if r.files.len() == 1 { "" } else { "s" }, dir.display());
                                for n in &r.notes {
                                    println!("  note: {n}");
                                }
                            }
                            Err(e) => {
                                eprintln!("{}: {e}", input.display());
                                failed += 1;
                            }
                        }
                    }
                }
            }
            continue;
        }
        if dump {
            match timelines::read_any(input) {
                Ok(p) => print!("{}", timelines::describe(&p)),
                Err(e) => {
                    eprintln!("{}: {e}", input.display());
                    failed += 1;
                }
            }
            continue;
        }
        let out = match &output {
            Some(o) if inputs.len() > 1 || o.is_dir() => {
                o.join(input.file_name().unwrap()).with_extension("aaf")
            }
            Some(o) => o.clone(),
            None => timelines::default_output(input),
        };
        if out.exists() && !force {
            eprintln!("{}: {} already exists (use --force to overwrite)", input.display(), out.display());
            failed += 1;
            continue;
        }
        let media = match &link {
            None => timelines::Media::Embed,
            Some(None) => timelines::Media::Link { folder: timelines::default_media_folder(&out) },
            Some(Some(d)) if inputs.len() > 1 => timelines::Media::Link { folder: d.join(out.file_stem().unwrap_or_default()) },
            Some(Some(d)) => timelines::Media::Link { folder: d.clone() },
        };
        match timelines::convert_file_with(input, &out, &timelines::ConvertOptions { media, split_interleaved: split }) {
            Ok(r) => {
                println!(
                    "{} -> {}\n  sequence \"{}\": {} audio tracks, {} clips, {} fades, {} clip gain changes, {} embedded / {} external / {} missing audio files",
                    input.display(), out.display(), r.sequence, r.tracks, r.clips, r.fades, r.gain_changes,
                    r.embedded_files, r.external_files, r.missing_files
                );
                if split {
                    println!("  split to mono: {} extra track(s), {} interleaved file(s)", r.tracks_split, r.files_split);
                }
                if let Some(f) = &r.media_folder {
                    println!("  linked {} audio file{} in {}", r.linked_files, if r.linked_files == 1 { "" } else { "s" }, f.display());
                }
                for w in &r.warnings {
                    println!("  note: {w}");
                }
            }
            Err(e) => {
                eprintln!("{}: {e}", input.display());
                failed += 1;
            }
        }
    }
    if failed > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
