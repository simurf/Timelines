//! The viewer and player: opens an OMF or AAF, shows its tracks as lanes of clips with
//! waveforms, fades and gain, and plays the audio with mute, solo, loop and meters.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use timelines::audio::Pcm;
use timelines::model::{AudioContainer, Essence, Project};
use timelines::session::{self, Clip, MediaFile, Session, Source, Track};

use crate::dialog::{Dialog, Kind};
use crate::player::{Mix, Player};
use crate::tc::{self, RATES};
use crate::theme;
use crate::video::VideoView;

const HEADS_W: f32 = 232.0;
const RULER_H: f32 = 32.0;
const LANE_H: f32 = 78.0;
const BAR_H: f32 = 16.0;

/// Min/max peaks of one decoded file at two resolutions.
struct Peaks {
    fine: Vec<Vec<[f32; 2]>>,
    coarse: Vec<Vec<[f32; 2]>>,
}
const FINE: usize = 256;
const COARSE: usize = 8192;

fn peaks_of(p: &Pcm) -> Peaks {
    let make = |n: usize| -> Vec<Vec<[f32; 2]>> {
        p.channels
            .iter()
            .map(|c| {
                c.chunks(n)
                    .map(|b| b.iter().fold([0f32, 0f32], |a, &v| [a[0].min(v), a[1].max(v)]))
                    .collect()
            })
            .collect()
    };
    Peaks { fine: make(FINE), coarse: make(COARSE) }
}

/// What an open or save dialog's answer is for.
enum Ask {
    Open,
    LinkAudio,
    ClipReport,
    Convert(PathBuf),
    Video,
}

enum Loaded {
    File(usize, Result<(Arc<Pcm>, Arc<Peaks>), String>),
}

/// Sample rate the video's audio is decoded at (mono, to keep long videos small).
const VIDEO_AUDIO_RATE: u32 = 24000;

/// An imported video: its picture, its audio as a reference lane, and where it sits.
struct VideoState {
    view: VideoView,
    audio: Option<Arc<Pcm>>,
    peaks: Option<Arc<Peaks>>,
    audio_rx: Option<Receiver<Result<(Arc<Pcm>, Arc<Peaks>), String>>>,
    audio_err: Option<String>,
    /// Frames the video is moved later (negative: earlier) against where its timecode puts it.
    offset: i32,
    /// Place the video by its start timecode (otherwise at the start of the timeline).
    by_tc: bool,
    /// The start the mix was last built for.
    applied: f64,
}

type VideoProbe = Receiver<Result<timelines::video::VideoInfo, String>>;

pub struct Viewer {
    path: Option<PathBuf>,
    link_media: bool,
    split_media: bool,
    project: Option<Project>,
    comps: Vec<(usize, String)>,
    comp: usize,
    session: Option<Session>,
    pcm: Vec<Option<Arc<Pcm>>>,
    peaks: Vec<Option<Arc<Peaks>>>,
    errors: Vec<Option<String>>,
    rx: Option<Receiver<Loaded>>,
    pending: usize,
    player: Player,
    mute: Vec<bool>,
    solo: Vec<bool>,
    meters: Vec<f32>,
    master: [f32; 2],
    rate: usize,
    tc_start: i64,
    tc_text: String,
    pps: f32,
    view_x: f64,
    scroll_y: f32,
    show_auto: bool,
    show_handles: bool,
    status: String,
    show_diag: bool,
    prep: crate::prep::Prep,
    tools: crate::tools::Tools,
    dialog: Dialog<Ask>,
    scrubbing: bool,
    fit_next: bool,
    video: Option<VideoState>,
    video_probe: Option<VideoProbe>,
    show_video: bool,
}

impl Viewer {
    pub fn new() -> Viewer {
        Viewer::with_player(Player::new())
    }

    fn with_player(player: Player) -> Viewer {
        let status = match &player.error {
            Some(e) => format!("Playback is unavailable: {e}"),
            None => "Open an OMF or AAF file, or drop one on the window".into(),
        };
        Viewer {
            path: None,
            link_media: false,
            split_media: false,
            project: None,
            comps: Vec::new(),
            comp: 0,
            session: None,
            pcm: Vec::new(),
            peaks: Vec::new(),
            errors: Vec::new(),
            rx: None,
            pending: 0,
            player,
            mute: Vec::new(),
            solo: Vec::new(),
            meters: Vec::new(),
            master: [0.0; 2],
            rate: 2,
            tc_start: 0,
            tc_text: "00:00:00:00".into(),
            pps: 60.0,
            view_x: 0.0,
            scroll_y: 0.0,
            show_auto: true,
            show_handles: false,
            status,
            show_diag: false,
            prep: Default::default(),
            tools: Default::default(),
            dialog: Dialog::default(),
            scrubbing: false,
            fit_next: true,
            video: None,
            video_probe: None,
            show_video: true,
        }
    }

    pub fn is_viewable(p: &Path) -> bool {
        p.extension().map(|e| ["omf", "omfi", "aaf"].iter().any(|x| e.eq_ignore_ascii_case(x))).unwrap_or(false)
    }

    pub fn open(&mut self, path: &Path, ctx: &egui::Context) {
        self.stop();
        match timelines::read_any(path) {
            Ok(p) => {
                self.comps = session::compositions(&p);
                self.path = Some(path.to_path_buf());
                self.project = Some(p);
                if self.comps.is_empty() {
                    self.session = None;
                    self.status = "This file has no sequence with audio tracks".into();
                    return;
                }
                self.load_comp(0, ctx);
            }
            Err(e) => {
                self.status = format!("Could not open {}: {e}", path.file_name().unwrap_or_default().to_string_lossy());
            }
        }
    }

    fn load_comp(&mut self, i: usize, ctx: &egui::Context) {
        if self.project.is_none() {
            return;
        }
        self.stop();
        let p = self.project.as_ref().unwrap();
        self.comp = i;
        let s = Session::build(p, self.comps[i].0);
        let n = s.tracks.len();
        self.mute = vec![false; n];
        self.solo = vec![false; n];
        self.meters = vec![0.0; n];
        self.pcm = vec![None; s.files.len()];
        self.peaks = vec![None; s.files.len()];
        self.errors = vec![None; s.files.len()];
        if let Some(t) = s.timecode {
            self.rate = tc::rate_for(t.fps, t.drop, t.rate);
            self.tc_start = t.frames;
        } else {
            self.tc_start = 0;
        }
        self.tc_text = tc::frames_to_tc(self.tc_start, &RATES[self.rate]);
        self.player.shared.set_end(s.duration);
        self.player.shared.set_pos(0.0);
        self.session = Some(s);
        self.video_slots();
        self.view_x = 0.0;
        self.scroll_y = 0.0;
        self.fit_next = true;
        self.sync_mixer();
        self.rebuild_mix();
        self.decode(None, ctx);
        self.update_status();
    }

    /// Decodes the session's audio in the background (all files, or just the given ones).
    fn decode(&mut self, only: Option<Vec<usize>>, ctx: &egui::Context) {
        let Some(s) = &self.session else { return };
        let files: Vec<(usize, session::MediaFile)> = s
            .files
            .iter()
            .enumerate()
            .filter(|(i, f)| f.is_online() && only.as_ref().map(|o| o.contains(i)).unwrap_or(true))
            .map(|(i, f)| (i, f.clone()))
            .collect();
        let (tx, rx) = channel();
        self.pending = files.len();
        self.rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut cache: Vec<(String, Arc<Pcm>, Arc<Peaks>)> = Vec::new();
            for (i, f) in files {
                // The same embedded file is often referenced twice (L/R); decode once.
                let key = format!("{:?}", f.essence);
                let r = if let Some((_, p, k)) = cache.iter().find(|c| c.0 == key) {
                    Ok((p.clone(), k.clone()))
                } else {
                    timelines::audio::load(&f).map_err(|e| e.to_string()).map(|p| {
                        let k = Arc::new(peaks_of(&p));
                        let p = Arc::new(p);
                        cache.push((key, p.clone(), k.clone()));
                        (p, k)
                    })
                };
                if tx.send(Loaded::File(i, r)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        let mut changed = false;
        while let Ok(Loaded::File(i, r)) = rx.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            changed = true;
            match r {
                Ok((p, k)) => {
                    self.pcm[i] = Some(p);
                    self.peaks[i] = Some(k);
                    self.errors[i] = None;
                }
                Err(e) => self.errors[i] = Some(e),
            }
        }
        if changed {
            self.rebuild_mix();
            if self.pending == 0 {
                self.rx = None;
            }
            self.update_status();
        }
    }

    fn sync_mixer(&mut self) {
        *self.player.shared.mute.lock().unwrap() = self.mute.clone();
        *self.player.shared.solo.lock().unwrap() = self.solo.clone();
    }

    fn update_status(&mut self) {
        let Some(s) = &self.session else { return };
        let clips: usize = s.tracks.iter().map(|t| t.clips.len()).sum();
        let mut msg = format!(
            "{} tracks, {} clips, {:.2} s.",
            s.tracks.len(),
            clips,
            s.duration
        );
        if self.pending > 0 {
            msg += &format!(" Loading audio ({} files left)…", self.pending);
        }
        let failed = self.errors.iter().flatten().count();
        if failed > 0 {
            msg += &format!(" {failed} audio files could not be read (see Diagnostics).");
        }
        self.status = msg;
    }

    fn missing(&self) -> usize {
        self.session.as_ref().map(|s| s.files.iter().filter(|f| !f.is_online()).count()).unwrap_or(0)
    }

    fn pos(&self) -> f64 {
        self.player.shared.pos()
    }
    fn playing(&self) -> bool {
        self.player.shared.playing.load(Ordering::Relaxed)
    }
    fn duration(&self) -> f64 {
        self.view_duration()
    }
    fn seek(&mut self, t: f64) {
        self.player.shared.set_pos(t.clamp(0.0, self.duration()));
    }
    fn toggle_play(&mut self) {
        if self.session.is_none() {
            return;
        }
        if self.playing() {
            self.player.shared.playing.store(false, Ordering::Relaxed);
        } else {
            if self.pos() >= self.duration() - 1e-3 {
                self.seek(0.0);
            }
            self.player.shared.playing.store(true, Ordering::Relaxed);
        }
    }
    fn stop(&mut self) {
        self.player.shared.playing.store(false, Ordering::Relaxed);
        self.player.shared.set_pos(0.0);
    }
    fn tc_at(&self, t: f64) -> String {
        tc::at(t, self.tc_start, &RATES[self.rate])
    }

    fn link_audio(&mut self, ctx: &egui::Context) {
        self.dialog.open(ctx, Ask::LinkAudio, Kind::Files, rfd::AsyncFileDialog::new().add_filter("Audio", &["wav", "aif", "aiff", "aifc", "bwf"]));
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        self.dialog.open(ctx, Ask::Open, Kind::File, rfd::AsyncFileDialog::new().add_filter("OMF or AAF", &["omf", "omfi", "aaf"]));
    }

    /// Acts on the answer from an open or save dialog, once it has closed.
    fn dialog_answer(&mut self, ctx: &egui::Context) {
        let Some((ask, paths)) = self.dialog.take() else { return };
        match ask {
            Ask::Open => self.open(&paths[0], ctx),
            Ask::LinkAudio => self.link_audio_files(&paths, ctx),
            Ask::ClipReport => self.clip_report_to(&paths[0]),
            Ask::Convert(path) => self.convert_to(&path, &paths[0]),
            Ask::Video => self.open_video(&paths[0], ctx),
        }
    }

    fn link_audio_files(&mut self, files: &[PathBuf], ctx: &egui::Context) {
        let Some(s) = &mut self.session else { return };
        let mut linked = Vec::new();
        for (i, f) in s.files.iter_mut().enumerate() {
            if f.is_online() {
                continue;
            }
            let mut names = vec![f.name.to_lowercase()];
            if let Some(l) = &f.locator {
                let l = l.replace('\\', "/").replace(':', "/");
                if let Some(b) = l.rsplit('/').next() {
                    names.push(percent_decode(b).to_lowercase());
                }
            }
            let stems: Vec<String> = names.iter().map(|n| n.rsplit_once('.').map(|x| x.0.to_string()).unwrap_or(n.clone())).collect();
            if let Some(p) = files.iter().find(|p| {
                let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                let st = p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
                names.contains(&n) || stems.contains(&st)
            }) {
                f.essence = Essence::External { url: timelines::omf::path_to_url(p) };
                linked.push(i);
            }
        }
        let n = linked.len();
        if n > 0 {
            self.decode(Some(linked), ctx);
        }
        self.update_status();
        self.status = format!("Linked {n} audio files. {}", self.status);
    }

    fn clip_report(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.session else { return };
        let name = format!("{} clips.csv", s.name.replace(['/', ':'], "-"));
        self.dialog.open(ctx, Ask::ClipReport, Kind::Save, rfd::AsyncFileDialog::new().set_file_name(&name).add_filter("CSV", &["csv"]));
    }

    fn clip_report_to(&mut self, out: &Path) {
        let Some(s) = &self.session else { return };
        let csv = s.clip_report(|t| self.tc_at(t));
        self.status = match std::fs::write(out, csv) {
            Ok(()) => format!("Saved the clip report to {}", out.display()),
            Err(e) => format!("Could not save the clip report: {e}"),
        };
    }

    fn convert(&mut self, ctx: &egui::Context) {
        let Some(path) = self.path.clone() else { return };
        let def = timelines::default_output(&path);
        let d = rfd::AsyncFileDialog::new()
            .set_directory(def.parent().unwrap_or(Path::new(".")))
            .set_file_name(def.file_name().unwrap_or_default().to_string_lossy())
            .add_filter("AAF", &["aaf"]);
        self.dialog.open(ctx, Ask::Convert(path), Kind::Save, d);
    }

    fn convert_to(&mut self, path: &Path, out: &Path) {
        let media = if self.link_media {
            timelines::Media::Link { folder: timelines::default_media_folder(out) }
        } else {
            timelines::Media::Embed
        };
        self.status = match timelines::convert_file_with(path, out, &timelines::ConvertOptions { media, split_interleaved: self.split_media }) {
            Ok(r) => format!(
                "Saved {}: {} tracks, {} clips, {} fades, {} clip gains",
                out.file_name().unwrap_or_default().to_string_lossy(),
                r.tracks,
                r.clips,
                r.fades,
                r.gain_changes
            ) + &match (&r.media_folder, r.linked_files) {
                (Some(d), n) => format!(", {n} audio files linked in {}", d.display()),
                _ => ", audio embedded".to_string(),
            } + &if self.split_media {
                format!(", {} extra track(s) and {} interleaved file(s) split to mono", r.tracks_split, r.files_split)
            } else {
                String::new()
            },
            Err(e) => format!("Conversion failed: {e}"),
        };
    }

    fn diagnostics(&self) -> String {
        let mut out = String::new();
        if let Some(p) = &self.path {
            out += &format!("File: {}\n", p.display());
        }
        if let Some(s) = &self.session {
            out += &format!("Sequence: {}\nDuration: {:.3} s\nTimecode: {:?}\n\nAudio files:\n", s.name, s.duration, s.timecode);
            for (i, f) in s.files.iter().enumerate() {
                let state = match (&f.essence, &self.errors[i], &self.pcm[i]) {
                    (Essence::Missing, _, _) => "MISSING".to_string(),
                    (_, Some(e), _) => format!("ERROR {e}"),
                    (_, _, Some(p)) => format!("ok, {} ch, {} Hz, {} frames", p.channels.len(), p.rate, p.frames()),
                    _ => "loading".into(),
                };
                out += &format!("  {:3} {} [{:?} {} bit {} Hz] {}\n", i + 1, f.name, f.container, f.bits, f.rate, state);
                if let Some(l) = &f.locator {
                    out += &format!("        location: {l}\n");
                }
            }
            if !s.warnings.is_empty() {
                out += "\nNotes:\n";
                for w in &s.warnings {
                    out += &format!("  {w}\n");
                }
            }
        }
        if let Some(p) = &self.project {
            out += "\nStructure:\n";
            out += &timelines::describe(p);
        }
        out
    }

    // ------------------------------------------------------------------ UI

    pub fn ui(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        self.poll();
        self.poll_video(&ctx);
        self.dialog_answer(&ctx);
        self.prep.dialog_answer();
        if let Some(msg) = self.tools.poll(&ctx) {
            self.status = msg;
        }
        if let Some(busy) = self.tools.busy {
            self.status = busy.into();
        }
        if self.playing() {
            ctx.request_repaint();
        }
        self.keys(&ctx);
        let p = theme::pal(&ctx);
        let bg_frame = |l: i8, r: i8, t: i8, b: i8| egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: l, right: r, top: t, bottom: b });

        // File bar: open, what is open, and the actions on it.
        egui::Panel::top("viewer_bar").frame(bg_frame(16, 16, 12, 6)).show(root, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                if theme::primary(ui, "Open file…").clicked() {
                    self.open_dialog(&ctx);
                }
                ui.add_space(6.0);
                if let Some(path) = &self.path {
                    let ext = path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
                    theme::pill(ui, if ext.starts_with("OMF") { "OMF" } else { "AAF" }, if ext.starts_with("OMF") { p.accent } else { p.pan });
                }
                let has = self.session.is_some();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost(ui, has, "Diagnostics").clicked() {
                        self.show_diag = !self.show_diag;
                    }
                    if ui.add_enabled(has, egui::Button::new("Prepare file…")).clicked() {
                        self.prep.open = !self.prep.open;
                    }
                    ui.add_enabled_ui(has, |ui| {
                        ui.menu_button("Tools", |ui| self.tools.menu(ui, self.session.as_ref(), &ctx));
                    });
                    let vlabel = if self.video.is_some() { "Video" } else { "Open video…" };
                    if ui.add_enabled(has, egui::Button::new(vlabel)).on_hover_text("Add a video to check the sync against the picture").clicked() {
                        if self.video.is_some() {
                            self.show_video = !self.show_video;
                        } else {
                            self.open_video_dialog(&ctx);
                        }
                    }
                    if ui.add_enabled(has, egui::Button::new("Clip report (CSV)")).clicked() {
                        self.clip_report(&ctx);
                    }
                    let is_omf = self.path.as_ref().map(|p| crate::convert::is_omf(p)).unwrap_or(false);
                    if is_omf && theme::outline(ui, true, "Convert to AAF…").clicked() {
                        self.convert(&ctx);
                    }
                    if is_omf {
                        ui.checkbox(&mut self.link_media, "Link media").on_hover_text("Write the audio to a media folder next to the AAF and link to it, instead of embedding it in the AAF");
                        ui.checkbox(&mut self.split_media, "Split stereo").on_hover_text("Split interleaved (stereo) audio into mono files, with an extra track for each extra channel, for DAWs that cannot read interleaved files");
                    }
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let Some(path) = &self.path else {
                            ui.add(egui::Label::new(RichText::new("No file open").color(p.text_faint)).truncate());
                            return;
                        };
                        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                        if self.comps.len() > 1 {
                            // The selector is placed first (on the right), so a long file name
                            // shortens instead of pushing it into the buttons.
                            let mut sel = self.comp;
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                egui::ComboBox::from_id_salt("comp").selected_text(self.comps[self.comp].1.clone()).width(240.0).truncate().show_ui(ui, |ui| {
                                    for (i, (_, n)) in self.comps.iter().enumerate() {
                                        ui.selectable_value(&mut sel, i, n);
                                    }
                                });
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(&name).font(theme::semibold(13.5)).color(p.text)).truncate());
                                });
                            });
                            if sel != self.comp {
                                self.load_comp(sel, &ctx);
                            }
                        } else {
                            let seq = self.session.as_ref().map(|s| s.name.clone()).unwrap_or_default();
                            let mut job = egui::text::LayoutJob::default();
                            job.append(&name, 0.0, egui::TextFormat::simple(theme::semibold(13.5), p.text));
                            if !seq.is_empty() && seq != stem && seq != name {
                                job.append(&format!("   {seq}"), 0.0, egui::TextFormat::simple(FontId::proportional(13.0), p.text_dim));
                            }
                            ui.add(egui::Label::new(job).truncate()).on_hover_text(path.display().to_string());
                        }
                    });
                });
            });
        });

        // Transport card.
        egui::Panel::top("transport").frame(bg_frame(16, 16, 6, 10)).show(root, |ui| {
            theme::card(p).inner_margin(egui::Margin::symmetric(14, 12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);
                    // Timecode display.
                    let pos = self.pos();
                    egui::Frame::new()
                        .fill(p.sunken)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin { left: 16, right: 16, top: 6, bottom: 6 })
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(RichText::new(self.tc_at(pos)).font(FontId::monospace(34.0)).color(p.accent));
                                ui.label(RichText::new(format!("{pos:.2} s  ·  {} fps", RATES[self.rate].label)).font(FontId::monospace(11.0)).color(p.text_faint));
                            });
                        });
                    ui.add_space(6.0);
                    let playing = self.playing();
                    if icon_button(ui, Icon::Start, false, "Go to start (Home)").clicked() {
                        self.seek(0.0);
                    }
                    if icon_button(ui, Icon::Stop, false, "Stop").clicked() {
                        self.stop();
                    }
                    if play_button(ui, playing).clicked() {
                        self.toggle_play();
                    }
                    if icon_button(ui, Icon::End, false, "Go to end (End)").clicked() {
                        let d = self.duration();
                        self.seek(d);
                    }
                    let looping = self.player.shared.looping.load(Ordering::Relaxed);
                    if icon_button(ui, Icon::Loop, looping, "Loop").clicked() {
                        self.player.shared.looping.store(!looping, Ordering::Relaxed);
                    }
                    ui.add_space(6.0);
                    meter(ui, self.master, "Output level");
                    ui.add_space(4.0);
                    theme::vsep(ui, 44.0);
                    ui.add_space(4.0);
                    field(ui, 116.0, "START TIMECODE", |ui| {
                        let r = ui.add(egui::TextEdit::singleline(&mut self.tc_text).font(FontId::monospace(14.0)).desired_width(112.0).align(egui::Align2::CENTER_CENTER).margin(egui::Margin::symmetric(8, 5)));
                        if r.lost_focus() {
                            match tc::parse(&self.tc_text, &RATES[self.rate]) {
                                Some(f) => self.tc_start = f,
                                None => self.status = "Type a start timecode as HH:MM:SS:FF".into(),
                            }
                            self.tc_text = tc::frames_to_tc(self.tc_start, &RATES[self.rate]);
                        }
                    });
                    field(ui, 84.0, "FRAME RATE", |ui| {
                        let mut r = self.rate;
                        egui::ComboBox::from_id_salt("rate").selected_text(RATES[r].label).width(80.0).show_ui(ui, |ui| {
                            for (i, x) in RATES.iter().enumerate() {
                                ui.selectable_value(&mut r, i, x.label);
                            }
                        });
                        if r != self.rate {
                            // Keep the same start time of day when the rate changes.
                            let secs = self.tc_start as f64 / RATES[self.rate].fps;
                            self.rate = r;
                            self.tc_start = (secs * RATES[r].fps).round() as i64;
                            self.tc_text = tc::frames_to_tc(self.tc_start, &RATES[r]);
                        }
                    });
                    field(ui, 252.0, "SET START TO", |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let file_tc = self.session.as_ref().and_then(|s| s.timecode);
                        let before = (self.tc_start, self.rate);
                        if ui.add_enabled(file_tc.is_some(), egui::Button::new("File")).on_hover_text("Use the timecode stored in the file").clicked() {
                            let t = file_tc.unwrap();
                            self.rate = tc::rate_for(t.fps, t.drop, t.rate);
                            self.tc_start = t.frames;
                        }
                        if ui.button(RichText::new("00:00:00:00").font(FontId::monospace(11.5))).on_hover_text("Start at zero").clicked() {
                            self.tc_start = 0;
                        }
                        if ui.button(RichText::new("01:00:00:00").font(FontId::monospace(11.5))).on_hover_text("Start at one hour").clicked() {
                            self.tc_start = tc::tc_to_frames(1, 0, 0, 0, &RATES[self.rate]);
                        }
                        if before != (self.tc_start, self.rate) {
                            self.tc_text = tc::frames_to_tc(self.tc_start, &RATES[self.rate]);
                        }
                    });
                });
            });
        });

        if self.prep.open {
            if let (Some(path), Some(pr), Some(s)) = (self.path.clone(), self.project.as_ref(), self.session.as_ref()) {
                let comp = pr.mobs[self.comps[self.comp].0].id;
                let tracks: Vec<String> = s.tracks.iter().map(|t| t.name.clone()).collect();
                let mut open_saved = false;
                egui::Panel::top("prep").frame(bg_frame(16, 16, 0, 10)).show(root, |ui| {
                    open_saved = self.prep.ui(ui, &path, comp, self.rate, self.tc_start, &tracks);
                });
                if open_saved {
                    if let Some(out) = self.prep.saved.take() {
                        self.prep.open = false;
                        self.open(&out, &ctx);
                    }
                }
            } else {
                self.prep.open = false;
            }
        }

        let missing = self.missing();
        if missing > 0 {
            egui::Panel::top("linkbar").frame(bg_frame(16, 16, 0, 10)).show(root, |ui| {
                egui::Frame::new()
                    .fill(if p.dark { p.accent.gamma_multiply(0.12) } else { p.accent_soft })
                    .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.6)))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{missing} audio files are not in the file or next to it, so those clips are silent.")).color(p.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if theme::primary(ui, "Link audio files…").clicked() {
                                    self.link_audio(&ctx);
                                }
                            });
                        });
                    });
            });
        }

        // Status bar.
        egui::Panel::bottom("viewer_status")
            .frame(egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).inner_margin(egui::Margin::symmetric(16, 7)))
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    let busy = self.pending > 0;
                    let failed = self.errors.iter().flatten().count() > 0;
                    let dot = if failed { p.err } else if busy { p.accent } else if self.session.is_some() { p.ok } else { p.text_faint };
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, dot);
                    // Controls are laid out first (from the right) and the status takes what is
                    // left; the key hints only show when there is room for them.
                    let roomy = ui.available_width() > 1180.0;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let hint = |ui: &mut egui::Ui, t: &str| {
                            ui.label(RichText::new(t).size(11.5).color(p.text_faint));
                        };
                        if ui.add_enabled(self.session.is_some(), egui::Button::new("+").small()).on_hover_text("Zoom in").clicked() {
                            self.zoom(1.5, None);
                        }
                        if ui.add_enabled(self.session.is_some(), egui::Button::new(RichText::new("Fit").size(12.0)).small()).on_hover_text("Fit the whole sequence").clicked() {
                            self.fit_next = true;
                        }
                        if ui.add_enabled(self.session.is_some(), egui::Button::new("−").small()).on_hover_text("Zoom out").clicked() {
                            self.zoom(1.0 / 1.5, None);
                        }
                        if toggle_chip(ui, self.show_auto, "Gain lines").on_hover_text("Show clip gain and volume automation").clicked() {
                            self.show_auto = !self.show_auto;
                        }
                        if toggle_chip(ui, self.show_handles, "Handles").on_hover_text("Show each clip's handles: the spare audio in its file before and after the part that is used").clicked() {
                            self.show_handles = !self.show_handles;
                        }
                        if roomy {
                            ui.add_space(14.0);
                            hint(ui, "locate");
                            theme::kbd(ui, "Click");
                            ui.add_space(6.0);
                            hint(ui, "zoom");
                            theme::kbd(ui, if cfg!(target_os = "macos") { "⌘ scroll" } else { "Ctrl scroll" });
                            ui.add_space(6.0);
                            hint(ui, "frame (⇧ 1 s)");
                            theme::kbd(ui, "→");
                            theme::kbd(ui, "←");
                            ui.add_space(6.0);
                            hint(ui, "play");
                            theme::kbd(ui, "Space");
                            if self.show_auto && self.session.is_some() {
                                ui.add_space(14.0);
                                hint(ui, "volume");
                                swatch(ui, p.pan);
                                ui.add_space(4.0);
                                hint(ui, "clip gain");
                                swatch(ui, p.accent);
                            }
                        }
                        ui.add_space(12.0);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(&self.status).size(12.0).color(p.text_dim)).truncate()).on_hover_text(&self.status);
                        });
                    });
                });
            });

        egui::CentralPanel::default().frame(bg_frame(16, 16, 0, 12)).show(root, |ui| {
            self.timeline(ui);
        });

        if self.show_diag {
            let text = self.diagnostics();
            let mut open = true;
            egui::Window::new(RichText::new("Diagnostics").font(theme::semibold(14.0))).open(&mut open).collapsible(false).default_pos(egui::pos2(40.0, 150.0)).default_size([640.0, 480.0]).show(&ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("What was read from the file. If a file does not open as expected, copy this and send it along.").small().color(p.text_dim));
                    if ui.button("Copy").clicked() {
                        ctx.copy_text(text.clone());
                    }
                });
                ui.add_space(4.0);
                egui::Frame::new().fill(p.sunken).stroke(Stroke::new(1.0, p.border)).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        ui.label(RichText::new(&text).monospace().size(11.5).color(p.text));
                    });
                });
            });
            self.show_diag = open;
        }
        self.tools.windows(&ctx);
        self.video_window(&ctx);
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.session.is_none() {
            return;
        }
        let fps = RATES[self.rate].fps;
        let (space, home, end, left, right, shift) = ctx.input(|i| {
            (
                i.key_pressed(Key::Space),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.modifiers.shift,
            )
        });
        let step = if shift { 1.0 } else { 1.0 / fps };
        if space {
            self.toggle_play();
        }
        if home {
            self.seek(0.0);
        }
        if end {
            let d = self.duration();
            self.seek(d);
        }
        if left {
            let p = self.pos();
            self.seek(p - step);
        }
        if right {
            let p = self.pos();
            self.seek(p + step);
        }
    }

    fn zoom(&mut self, factor: f32, anchor: Option<(f32, f64)>) {
        let (ax, at) = anchor.unwrap_or((0.0, self.view_x));
        self.pps = (self.pps * factor).clamp(0.2, 20000.0);
        self.view_x = (at - ax as f64 / self.pps as f64).max(0.0);
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui.ctx());
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        let painter = ui.painter_at(full.expand(4.0));
        painter.rect_filled(full, 12.0, p.surface);

        let Some(s) = self.view_session() else {
            self.empty_state(ui, full);
            painter.rect_stroke(full, 12.0, Stroke::new(1.0, p.border), StrokeKind::Inside);
            return;
        };
        let inner = full.shrink(1.0);
        let painter = ui.painter_at(inner);
        let orig_files = self.session.as_ref().map(|s| s.files.len()).unwrap_or(0);
        let orig_tracks = self.session.as_ref().map(|s| s.tracks.len()).unwrap_or(0);
        let (pcmv, peaksv) = self.pcm_peaks_view();
        let lanes_x = inner.left() + HEADS_W;
        let ruler = Rect::from_min_max(Pos2::new(lanes_x, inner.top()), Pos2::new(inner.right(), inner.top() + RULER_H));
        let lanes = Rect::from_min_max(Pos2::new(lanes_x, ruler.bottom()), Pos2::new(inner.right(), inner.bottom() - BAR_H));
        let heads = Rect::from_min_max(Pos2::new(inner.left(), ruler.bottom()), Pos2::new(lanes_x, lanes.bottom()));
        let width = lanes.width().max(10.0);
        painter.rect_filled(Rect::from_min_max(lanes.min, inner.max), CornerRadius { se: 11, ..Default::default() }, p.lane_b);

        if self.fit_next {
            self.pps = ((width - 40.0) as f64 / s.duration.max(5.0)) as f32;
            self.view_x = 0.0;
            self.fit_next = false;
        }

        // Scroll and zoom.
        let hover = ui.ctx().pointer_hover_pos();
        if let Some(hp) = hover {
            if full.contains(hp) {
                let (zoom, scroll) = ui.ctx().input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
                if (zoom - 1.0).abs() > 1e-4 {
                    let ax = (hp.x - lanes_x).max(0.0);
                    let at = self.view_x + ax as f64 / self.pps as f64;
                    self.zoom(zoom, Some((ax, at)));
                }
                if scroll.x != 0.0 {
                    self.view_x = (self.view_x - scroll.x as f64 / self.pps as f64).max(0.0);
                }
                if scroll.y != 0.0 {
                    self.scroll_y -= scroll.y;
                }
            }
        }
        let content_h = s.tracks.len() as f32 * LANE_H;
        self.scroll_y = self.scroll_y.clamp(0.0, (content_h - lanes.height()).max(0.0));
        let span = width as f64 / self.pps as f64;
        let max_x = (s.duration - span * 0.9).max(0.0);
        self.view_x = self.view_x.clamp(0.0, max_x.max(0.0));

        // Follow the playhead while playing.
        let pos = self.pos();
        if self.playing() && !self.scrubbing && (pos > self.view_x + span * 0.95 || pos < self.view_x) {
            self.view_x = (pos - span * 0.05).max(0.0);
        }
        let view_x = self.view_x;
        let pps = self.pps as f64;
        let tx = |t: f64| lanes_x + ((t - view_x) * pps) as f32;

        // Ruler and the corner above the track heads.
        painter.rect_filled(ruler, CornerRadius { ne: 11, ..Default::default() }, p.sunken);
        let corner = Rect::from_min_max(inner.min, Pos2::new(lanes_x, ruler.bottom()));
        painter.rect_filled(corner, CornerRadius { nw: 11, ..Default::default() }, p.sunken);
        painter.text(
            Pos2::new(corner.left() + 14.0, corner.center().y),
            Align2::LEFT_CENTER,
            format!("{} TRACKS", orig_tracks),
            theme::semibold(10.5),
            p.text_faint,
        );
        let fps = RATES[self.rate].fps;
        let steps = [1.0 / fps, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0];
        let step = steps.iter().copied().find(|st| st * pps >= 110.0).unwrap_or(3600.0);
        let rp = ui.painter_at(ruler);
        let mut t = (view_x / step).floor() * step;
        while t <= view_x + span {
            let x = tx(t).round() + 0.5;
            rp.line_segment([Pos2::new(x, ruler.bottom() - 12.0), Pos2::new(x, ruler.bottom())], Stroke::new(1.0, p.text_faint));
            rp.text(Pos2::new(x + 5.0, ruler.top() + 7.0), Align2::LEFT_TOP, self.tc_at(t), FontId::monospace(10.5), p.text_dim);
            for k in 1..5 {
                let xx = tx(t + step * k as f64 / 5.0).round() + 0.5;
                rp.line_segment([Pos2::new(xx, ruler.bottom() - 5.0), Pos2::new(xx, ruler.bottom())], Stroke::new(1.0, p.border_strong));
            }
            t += step;
        }
        painter.line_segment([Pos2::new(inner.left(), ruler.bottom() - 0.5), Pos2::new(inner.right(), ruler.bottom() - 0.5)], Stroke::new(1.0, p.border));
        let rresp = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
        if let Some(pp) = rresp.interact_pointer_pos() {
            if rresp.is_pointer_button_down_on() || rresp.clicked() {
                self.scrubbing = true;
                self.seek(view_x + ((pp.x - lanes_x) as f64 / pps));
            }
        }
        if rresp.drag_stopped() || !rresp.is_pointer_button_down_on() {
            self.scrubbing = false;
        }
        if rresp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        // Lanes.
        let lp = ui.painter_at(lanes);
        let any_solo = self.solo.iter().any(|&x| x);
        {
            let mut m = self.player.shared.meters.lock().unwrap();
            for (i, v) in m.iter_mut().enumerate() {
                if i < self.meters.len() {
                    self.meters[i] = (self.meters[i] * 0.85).max(*v);
                }
                *v = 0.0;
            }
            for (k, a) in self.player.shared.master.iter().enumerate() {
                self.master[k] = (self.master[k] * 0.85).max(f32::from_bits(a.swap(0, Ordering::Relaxed)));
            }
        }
        let mut mixer_changed = false;
        let gain_y = |g: f64, top: f32, h: f32| {
            let db = (20.0 * g.max(1e-6).log10()).clamp(-60.0, 6.0);
            let f = if db >= 0.0 { 0.33 - db / 6.0 * 0.33 } else { 0.33 + (-db / 60.0).sqrt() * 0.67 };
            top + h * f as f32
        };
        for (ti, tr) in s.tracks.iter().enumerate() {
            let top = lanes.top() + ti as f32 * LANE_H - self.scroll_y;
            if top > lanes.bottom() || top + LANE_H < lanes.top() {
                continue;
            }
            let lane = Rect::from_min_max(Pos2::new(lanes.left(), top), Pos2::new(lanes.right(), top + LANE_H));
            lp.rect_filled(lane, 0.0, if ti % 2 == 0 { p.lane_a } else { p.lane_b });
            lp.line_segment([lane.left_bottom() - Vec2::new(0.0, 0.5), lane.right_bottom() - Vec2::new(0.0, 0.5)], Stroke::new(1.0, p.border));
            let audible = if any_solo { self.solo[ti] } else { !self.mute[ti] };
            let tc = theme::track_colors(p, ti);
            let lane_bg = if ti % 2 == 0 { p.lane_a } else { p.lane_b };
            // Handles: the spare source audio before and after each clip, drawn faintly behind
            // the clips, so they show in the gaps (the hovered clip's are outlined on top below).
            if self.show_handles {
                for c in &tr.clips {
                    for (a, b, head) in handle_spans(&s, c) {
                        let (xa, xb) = (tx(a), tx(b));
                        if xb < lanes.left() || xa > lanes.right() {
                            continue;
                        }
                        let r = Rect::from_min_max(Pos2::new(xa, top + 5.0), Pos2::new(xb.max(xa + 1.0), top + LANE_H - 5.0));
                        let corners = if head { CornerRadius { nw: 6, sw: 6, ..Default::default() } } else { CornerRadius { ne: 6, se: 6, ..Default::default() } };
                        let hp = lp.with_clip_rect(r.intersect(lanes));
                        hp.rect_filled(r, corners, tc.fill.gamma_multiply(0.35));
                        if audible {
                            const HEAD: f32 = 17.0;
                            let wave_top = r.top() + HEAD + 2.0;
                            let band = (r.bottom() - 3.0 - wave_top) / c.sources.len().max(1) as f32;
                            let cols = (xa.max(lanes.left()).floor() as i32, xb.min(lanes.right()).ceil() as i32);
                            handle_wave(&hp, c, &peaksv, &pcmv, cols, (lanes_x, view_x, pps), (wave_top, band), tc.wave.gamma_multiply(0.4));
                        }
                        hp.rect_stroke(r, corners, Stroke::new(1.0, tc.edge.gamma_multiply(0.45)), StrokeKind::Inside);
                    }
                }
            }
            for c in &tr.clips {
                let (x0, x1) = (tx(c.start), tx(c.end()));
                if x1 < lanes.left() || x0 > lanes.right() {
                    continue;
                }
                let r = Rect::from_min_max(Pos2::new(x0, top + 5.0), Pos2::new(x1.max(x0 + 1.0), top + LANE_H - 5.0));
                let online = c.sources.iter().any(|s| s.map(|s| pcmv.get(s.file).map(|p| p.is_some()).unwrap_or(false)).unwrap_or(false));
                let missing = c.sources.iter().all(|s| s.map(|s| s.file < orig_files && !s_online(&self.session, s.file)).unwrap_or(true));
                let cp = ui.painter_at(r.intersect(lanes));
                const HEAD: f32 = 17.0;
                if missing {
                    cp.rect_filled(r, 6.0, p.btn);
                    // Only the visible part: a long offline clip at high zoom is millions of pixels wide.
                    let (vl, vr) = (r.left().max(lanes.left()), r.right().min(lanes.right()));
                    let mut k = r.left() + ((vl - r.height() - r.left()) / 9.0).floor() * 9.0;
                    while k < vr {
                        cp.line_segment([Pos2::new(k, r.bottom()), Pos2::new(k + r.height(), r.top())], Stroke::new(1.0, p.border_strong));
                        k += 9.0;
                    }
                    cp.rect_stroke(r, 6.0, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
                } else {
                    cp.rect_filled(r, 6.0, tc.fill);
                    // Name strip.
                    let strip = Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + HEAD));
                    cp.rect_filled(strip, CornerRadius { nw: 6, ne: 6, ..Default::default() }, tc.edge.gamma_multiply(if p.dark { 0.55 } else { 0.45 }));
                }
                // Waveform, one band per channel.
                let nch = c.sources.len().max(1);
                let wave_top = r.top() + HEAD + 2.0;
                let band = (r.bottom() - 3.0 - wave_top) / nch as f32;
                if online {
                    let xa = x0.max(lanes.left()).floor() as i32;
                    let xb = x1.min(lanes.right()).ceil() as i32;
                    for (ch, src) in c.sources.iter().enumerate() {
                        let Some(src) = src else { continue };
                        let (Some(Some(pk)), Some(Some(pcm))) = (peaksv.get(src.file), pcmv.get(src.file)) else { continue };
                        let pch = (src.channel as usize).min(pk.fine.len().saturating_sub(1));
                        let mid = wave_top + band * (ch as f32 + 0.5);
                        let half = band * 0.47;
                        cp.line_segment([Pos2::new(x0, mid), Pos2::new(x1, mid)], Stroke::new(1.0, tc.wave.gamma_multiply(0.5)));
                        let samples_per_px = pcm.rate / pps;
                        let (table, bin) = if samples_per_px > (COARSE * 4) as f64 { (&pk.coarse[pch], COARSE) } else { (&pk.fine[pch], FINE) };
                        for px in xa..xb {
                            let ta = view_x + (px as f32 - lanes_x) as f64 / pps;
                            let tb = ta + 1.0 / pps;
                            let sa = ((c.offset + ta - c.start) * pcm.rate).max(0.0) as usize / bin;
                            let sb = (((c.offset + tb - c.start) * pcm.rate).max(0.0) as usize / bin).max(sa + 1);
                            if sa >= table.len() {
                                continue;
                            }
                            let (mut lo, mut hi) = (0f32, 0f32);
                            for v in &table[sa..sb.min(table.len())] {
                                lo = lo.min(v[0]);
                                hi = hi.max(v[1]);
                            }
                            let g = c.gain_at((ta + tb) / 2.0) as f32;
                            let (lo, hi) = ((lo * g).max(-1.0), (hi * g).min(1.0));
                            cp.rect_filled(
                                Rect::from_min_max(Pos2::new(px as f32, mid - hi * half), Pos2::new(px as f32 + 1.0, (mid - lo * half).max(mid - hi * half + 1.0))),
                                0.0,
                                tc.wave,
                            );
                        }
                    }
                }
                // Fades: shade the faded part and draw the curve's line.
                let fade_fill = if p.dark { Color32::from_black_alpha(90) } else { Color32::from_white_alpha(150) };
                let fade_line = if p.dark { Color32::from_white_alpha(170) } else { Color32::from_black_alpha(140) };
                let body_top = r.top() + if missing { 0.0 } else { HEAD };
                if c.fade_in > 0.0 && !missing {
                    let xe = tx(c.start + c.fade_in).min(r.right());
                    cp.add(egui::Shape::convex_polygon(vec![Pos2::new(r.left(), body_top), Pos2::new(xe, body_top), Pos2::new(r.left(), r.bottom())], fade_fill, Stroke::NONE));
                    cp.line_segment([Pos2::new(r.left(), r.bottom()), Pos2::new(xe, body_top)], Stroke::new(1.25, fade_line));
                }
                if c.fade_out > 0.0 && !missing {
                    let xs = tx(c.end() - c.fade_out).max(r.left());
                    cp.add(egui::Shape::convex_polygon(vec![Pos2::new(xs, body_top), Pos2::new(r.right(), body_top), Pos2::new(r.right(), r.bottom())], fade_fill, Stroke::NONE));
                    cp.line_segment([Pos2::new(xs, body_top), Pos2::new(r.right(), r.bottom())], Stroke::new(1.25, fade_line));
                }
                if !missing {
                    cp.rect_stroke(r, 6.0, Stroke::new(1.0, tc.edge), StrokeKind::Inside);
                }
                // Gain line: 0 dB at a third of the height, +6 dB at the top.
                if self.show_auto && !c.gains.is_empty() {
                    let n = ((x1 - x0) / 4.0).clamp(1.0, 400.0) as usize;
                    let pts: Vec<Pos2> = (0..=n)
                        .map(|k| {
                            let t = c.start + c.len * k as f64 / n as f64;
                            let g: f64 = c.gains.iter().map(|e| e.at(t)).product();
                            Pos2::new(tx(t), gain_y(g, body_top, r.bottom() - body_top))
                        })
                        .collect();
                    cp.add(egui::Shape::line(pts, Stroke::new(1.75, p.accent)));
                }
                // Name.
                let name_rect = Rect::from_min_max(Pos2::new(r.left().max(lanes.left()) + 6.0, r.top()), Pos2::new(r.right() - 4.0, r.top() + HEAD));
                if name_rect.width() > 14.0 {
                    let txt = if missing { format!("{} (offline)", c.name) } else { c.name.clone() };
                    ui.painter_at(name_rect.intersect(lanes)).text(
                        Pos2::new(name_rect.left(), name_rect.center().y),
                        Align2::LEFT_CENTER,
                        txt,
                        theme::semibold(11.0),
                        if missing { p.text_dim } else { tc.name },
                    );
                }
                // Muted or not soloed: wash the clip out.
                if !audible {
                    cp.rect_filled(r.expand(0.5), 6.0, lane_bg.gamma_multiply(0.62));
                }
            }
            // Marked for removal in the Prepare panel.
            let removing = self.prep.removing(ti, tr.clips.is_empty());
            if removing {
                lp.rect_filled(lane, 0.0, p.mute.gamma_multiply(if p.dark { 0.22 } else { 0.14 }));
            }
            // Track volume automation.
            if self.show_auto {
                for e in &tr.automation {
                    let n = (((e.len * pps) / 4.0).clamp(2.0, 800.0)) as usize;
                    let pts: Vec<Pos2> = (0..=n)
                        .map(|k| {
                            let t = e.start + e.len * k as f64 / n as f64;
                            Pos2::new(tx(t), gain_y(e.at(t), top + 5.0, LANE_H - 10.0))
                        })
                        .collect();
                    lp.add(egui::Shape::line(pts, Stroke::new(1.75, p.pan)));
                }
            }

            // Track head.
            let head = Rect::from_min_max(Pos2::new(heads.left(), top), Pos2::new(heads.right(), top + LANE_H));
            let hp = ui.painter_at(heads);
            hp.rect_filled(head, 0.0, p.surface);
            hp.line_segment([head.left_bottom() - Vec2::new(0.0, 0.5), head.right_bottom() - Vec2::new(0.0, 0.5)], Stroke::new(1.0, p.border));
            hp.rect_filled(Rect::from_min_size(head.min + Vec2::new(8.0, 12.0), Vec2::new(4.0, LANE_H - 24.0)), 2.0, if audible { tc.tag } else { tc.tag.gamma_multiply(0.35) });
            if removing {
                hp.rect_filled(head, 0.0, p.mute.gamma_multiply(if p.dark { 0.22 } else { 0.12 }));
            }
            // In the Prepare panel's "Remove chosen tracks" mode each head gets a tick box, and
            // in "Apply track names" mode the name can be edited in place.
            let mut name_x = head.left() + 20.0;
            if self.prep.picking() && ti < self.prep.chosen.len() {
                let cb = Rect::from_center_size(Pos2::new(head.left() + 30.0, head.center().y), Vec2::splat(20.0));
                if heads.contains_rect(cb) {
                    let on = self.prep.chosen[ti];
                    let resp = ui.interact(cb, ui.scope_id().with(("rm", ti)), Sense::click()).on_hover_text("Remove this track in the prepared copy");
                    let fill = if on { p.mute } else if resp.hovered() { p.btn_hover } else { p.surface };
                    let painter = ui.painter_at(heads);
                    painter.rect_filled(cb.shrink(1.0), 5.0, fill);
                    painter.rect_stroke(cb.shrink(1.0), 5.0, Stroke::new(1.5, if on { p.mute } else { p.border_strong }), StrokeKind::Inside);
                    if on {
                        let c = cb.center();
                        painter.add(egui::Shape::line(vec![c + Vec2::new(-4.5, 0.5), c + Vec2::new(-1.5, 3.5), c + Vec2::new(4.5, -3.5)], Stroke::new(2.0, Color32::WHITE)));
                    }
                    if resp.clicked() {
                        self.prep.chosen[ti] = !on;
                    }
                }
                name_x = head.left() + 46.0;
            }
            let name_col = if audible { p.text } else { p.text_faint };
            let name_clip = Rect::from_min_max(Pos2::new(name_x, head.top()), Pos2::new(head.right() - 80.0, head.bottom()));
            if self.prep.renaming() && ti < self.prep.names.len() {
                let er = Rect::from_min_max(Pos2::new(name_x - 4.0, head.center().y - 21.0), Pos2::new(head.right() - 80.0, head.center().y + 3.0));
                if heads.contains_rect(er) {
                    ui.put(
                        er,
                        egui::TextEdit::singleline(&mut self.prep.names[ti])
                            .font(theme::semibold(13.0))
                            .margin(egui::Margin::symmetric(4, 3))
                            .hint_text(&tr.name)
                            .id(ui.scope_id().with(("name", ti))),
                    )
                    .on_hover_text("Name for this track in the prepared copy");
                }
            } else {
                ui.painter_at(name_clip.intersect(heads)).text(Pos2::new(name_x, head.center().y - 9.0), Align2::LEFT_CENTER, &tr.name, theme::semibold(13.0), name_col);
            }
            if removing {
                ui.painter_at(name_clip.intersect(heads)).text(Pos2::new(name_x, head.center().y + 10.0), Align2::LEFT_CENTER, "will be removed", theme::semibold(10.5), p.mute);
            } else {
                ui.painter_at(name_clip.intersect(heads)).text(
                    Pos2::new(name_x, head.center().y + 10.0),
                    Align2::LEFT_CENTER,
                    format!("{} · {} clip{}", if tr.channels == 1 { "Mono".to_string() } else { format!("{} ch", tr.channels) }, tr.clips.len(), if tr.clips.len() == 1 { "" } else { "s" }),
                    FontId::proportional(11.0),
                    p.text_faint,
                );
            }
            let bm = Rect::from_min_size(Pos2::new(head.right() - 74.0, head.center().y - 12.0), Vec2::new(26.0, 24.0));
            let bs = bm.translate(Vec2::new(30.0, 0.0));
            if heads.contains_rect(bm) {
                if ms_button(ui, bm, "M", self.mute[ti], p.mute, Color32::WHITE, ("m", ti)).on_hover_text("Mute").clicked() {
                    self.mute[ti] = !self.mute[ti];
                    mixer_changed = true;
                }
                if ms_button(ui, bs, "S", self.solo[ti], p.solo, Color32::from_rgb(0x2a, 0x1e, 0x00), ("s", ti)).on_hover_text("Solo").clicked() {
                    self.solo[ti] = !self.solo[ti];
                    mixer_changed = true;
                }
            }
            // Meter.
            let mr = Rect::from_min_size(Pos2::new(head.right() - 14.0, head.top() + 10.0), Vec2::new(5.0, LANE_H - 20.0));
            if heads.contains_rect(mr) {
                draw_meter(&hp, mr, self.meters.get(ti).copied().unwrap_or(0.0), p);
            }
        }
        painter.line_segment([Pos2::new(lanes_x - 0.5, inner.top()), Pos2::new(lanes_x - 0.5, lanes.bottom())], Stroke::new(1.0, p.border));
        if mixer_changed {
            self.sync_mixer();
        }
        let lresp = ui.interact(lanes, ui.scope_id().with("lanes"), Sense::click());
        if lresp.clicked() {
            if let Some(pp) = lresp.interact_pointer_pos() {
                self.seek(view_x + ((pp.x - lanes_x) as f64 / pps));
            }
        }
        // The clip under the pointer: outline its handles on top of its neighbours and show
        // how much spare audio it has.
        let hovered = lresp.hover_pos().and_then(|hp| {
            let ti = ((hp.y - lanes.top() + self.scroll_y) / LANE_H).floor();
            let t = view_x + ((hp.x - lanes_x) as f64 / pps);
            // Only the file's own tracks: the video's reference lane has no handles.
            let tr = s.tracks[..orig_tracks].get(usize::try_from(ti as i64).ok()?)?;
            tr.clips.iter().find(|c| t >= c.start && t < c.end()).map(|c| (ti as usize, c))
        });
        if let Some((ti, c)) = hovered {
            let top = lanes.top() + ti as f32 * LANE_H - self.scroll_y;
            if self.show_handles {
                let edge = theme::track_colors(p, ti).edge;
                for (a, b, _) in handle_spans(&s, c) {
                    let r = Rect::from_min_max(Pos2::new(tx(a), top + 5.0), Pos2::new(tx(b).max(tx(a) + 1.0), top + LANE_H - 5.0));
                    let dash = |a: Pos2, b: Pos2| lp.add(egui::Shape::dashed_line(&[a, b], Stroke::new(1.25, edge), 4.0, 3.0));
                    dash(r.left_top(), r.right_top());
                    dash(r.left_bottom(), r.right_bottom());
                    dash(r.left_top(), r.left_bottom());
                    dash(r.right_top(), r.right_bottom());
                }
            }
            let fps = RATES[self.rate].fps;
            let amount = |secs: f64| format!("{secs:.3} s ({} frames)", (secs * fps + 1e-6).floor().max(0.0) as i64);
            let (head, tail) = match timelines::check::handles_of(&s, c) {
                Some((h, t)) => (amount(h), t.map(amount).unwrap_or_else(|| "unknown (the file does not give the audio's length)".into())),
                None => ("unknown (offline)".into(), "unknown (offline)".into()),
            };
            let file = c.sources.iter().flatten().next().map(|src| s.files[src.file].name.clone());
            lresp.on_hover_ui_at_pointer(|ui| {
                ui.label(RichText::new(&c.name).font(theme::semibold(12.0)));
                egui::Grid::new("clip_handles").num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
                    ui.label("Head handle");
                    ui.label(head);
                    ui.end_row();
                    ui.label("Tail handle");
                    ui.label(tail);
                    ui.end_row();
                    if let Some(f) = file {
                        ui.label("Audio file");
                        ui.label(f);
                        ui.end_row();
                    }
                });
            });
        }

        // Playhead.
        let px = tx(self.pos()).round() + 0.5;
        if px >= lanes_x && px <= inner.right() {
            let hp = ui.painter_at(Rect::from_min_max(Pos2::new(lanes_x, inner.top()), Pos2::new(inner.right(), lanes.bottom())));
            hp.line_segment([Pos2::new(px, ruler.top() + 4.0), Pos2::new(px, lanes.bottom())], Stroke::new(1.5, p.accent));
            let y = ruler.top() + 3.0;
            hp.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(px - 6.0, y),
                    Pos2::new(px + 6.0, y),
                    Pos2::new(px + 6.0, y + 8.0),
                    Pos2::new(px, y + 14.0),
                    Pos2::new(px - 6.0, y + 8.0),
                ],
                p.accent,
                Stroke::NONE,
            ));
        }

        // Horizontal scroll bar.
        let bar = Rect::from_min_max(Pos2::new(lanes_x, lanes.bottom()), Pos2::new(inner.right(), inner.bottom()));
        painter.line_segment([Pos2::new(inner.left(), bar.top() + 0.5), Pos2::new(inner.right(), bar.top() + 0.5)], Stroke::new(1.0, p.border));
        let total = s.duration.max(span);
        let tw = (span / total * bar.width() as f64).max(32.0) as f32;
        let tx0 = bar.left() + ((view_x / total) * (bar.width() - tw) as f64 / (1.0 - span / total).max(1e-9)) as f32;
        let thumb = Rect::from_min_size(Pos2::new(tx0.min(bar.right() - tw), bar.top() + 4.0), Vec2::new(tw, BAR_H - 8.0)).shrink2(Vec2::new(4.0, 0.0));
        let bresp = ui.interact(bar, ui.scope_id().with("hbar"), Sense::drag());
        painter.rect_filled(thumb, 4.0, if bresp.dragged() || bresp.hovered() { p.text_faint } else { p.border_strong });
        if bresp.dragged() {
            let dx = bresp.drag_delta().x as f64;
            self.view_x = (self.view_x + dx / (bar.width() - tw).max(1.0) as f64 * (total - span)).max(0.0);
        }
        ui.painter_at(full.expand(2.0)).rect_stroke(full, 12.0, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }

    /// What the timeline shows with no file open.
    fn empty_state(&mut self, ui: &mut egui::Ui, full: Rect) {
        let p = theme::pal(ui.ctx());
        let painter = ui.painter_at(full);
        let c = full.center() - Vec2::new(0.0, 30.0);
        // A document with a waveform, in a soft circle.
        painter.circle_filled(c - Vec2::new(0.0, 40.0), 44.0, if p.dark { p.btn } else { p.sunken });
        let doc = Rect::from_center_size(c - Vec2::new(0.0, 40.0), Vec2::new(40.0, 50.0));
        painter.rect_filled(doc, 6.0, p.surface);
        painter.rect_stroke(doc, 6.0, Stroke::new(1.5, p.border_strong), StrokeKind::Inside);
        let bars = [0.3, 0.65, 1.0, 0.5, 0.8, 0.35];
        for (i, b) in bars.iter().enumerate() {
            let x = doc.left() + 9.0 + i as f32 * 4.6;
            let h = 22.0 * b;
            painter.rect_filled(Rect::from_center_size(Pos2::new(x, doc.center().y + 2.0), Vec2::new(2.6, h)), 1.3, p.accent);
        }
        painter.text(c + Vec2::new(0.0, 26.0), Align2::CENTER_CENTER, "Open an OMF or AAF file", theme::semibold(18.0), p.text);
        painter.text(
            c + Vec2::new(0.0, 52.0),
            Align2::CENTER_CENTER,
            "Drop a file anywhere on this window, or choose one to see its tracks and play it.",
            FontId::proportional(13.5),
            p.text_dim,
        );
        let br = Rect::from_center_size(c + Vec2::new(0.0, 92.0), Vec2::new(130.0, 32.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(br).layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)));
        if theme::primary(&mut child, "Choose a file…").clicked() {
            let ctx = ui.ctx().clone();
            self.open_dialog(&ctx);
        }
        if !self.status.is_empty() && self.path.is_some() {
            painter.text(c + Vec2::new(0.0, 136.0), Align2::CENTER_CENTER, &self.status, FontId::proportional(12.5), p.err);
        }
    }
}

/// A clip's handles as timeline spans `(from, to, is_head)`: the head before the clip's start and
/// the tail after its end. Empty when the clip is offline or has no spare audio; the tail is
/// left out when the file does not give the audio's length.
fn handle_spans(s: &Session, c: &session::Clip) -> Vec<(f64, f64, bool)> {
    let Some((head, tail)) = timelines::check::handles_of(s, c) else { return Vec::new() };
    let mut v = Vec::new();
    if head > 1e-6 {
        v.push((c.start - head, c.start, true));
    }
    if let Some(tail) = tail.filter(|t| *t > 1e-6) {
        v.push((c.end(), c.end() + tail, false));
    }
    v
}

/// The waveform of a clip's source audio outside the clip (its handles), between screen columns
/// `xa..xb`, without clip gain or fades. Columns before the start of the file are skipped.
#[allow(clippy::too_many_arguments)]
fn handle_wave(cp: &egui::Painter, c: &session::Clip, peaks: &[Option<Arc<Peaks>>], pcm: &[Option<Arc<Pcm>>], (xa, xb): (i32, i32), (lanes_x, view_x, pps): (f32, f64, f64), (wave_top, band): (f32, f32), color: Color32) {
    for (ch, src) in c.sources.iter().enumerate() {
        let Some(src) = src else { continue };
        let (Some(Some(pk)), Some(Some(pcm))) = (peaks.get(src.file), pcm.get(src.file)) else { continue };
        let pch = (src.channel as usize).min(pk.fine.len().saturating_sub(1));
        let mid = wave_top + band * (ch as f32 + 0.5);
        let half = band * 0.47;
        let (table, bin) = if pcm.rate / pps > (COARSE * 4) as f64 { (&pk.coarse[pch], COARSE) } else { (&pk.fine[pch], FINE) };
        for px in xa..xb {
            let ta = view_x + (px as f32 - lanes_x) as f64 / pps;
            let tb = ta + 1.0 / pps;
            let (fa, fb) = (c.offset + ta - c.start, c.offset + tb - c.start);
            if fb <= 0.0 {
                continue;
            }
            let sa = (fa.max(0.0) * pcm.rate) as usize / bin;
            let sb = ((fb * pcm.rate) as usize / bin).max(sa + 1);
            if sa >= table.len() {
                continue;
            }
            let (mut lo, mut hi) = (0f32, 0f32);
            for v in &table[sa..sb.min(table.len())] {
                lo = lo.min(v[0]);
                hi = hi.max(v[1]);
            }
            cp.rect_filled(Rect::from_min_max(Pos2::new(px as f32, mid - hi.min(1.0) * half), Pos2::new(px as f32 + 1.0, (mid - lo.max(-1.0) * half).max(mid - hi.min(1.0) * half + 1.0))), 0.0, color);
        }
    }
}

/// Importing a video: its picture, its audio as a reference lane, and where it sits.
impl Viewer {
    pub fn is_video(p: &Path) -> bool {
        timelines::video::is_video(p)
    }

    fn open_video_dialog(&mut self, ctx: &egui::Context) {
        self.dialog.open(ctx, Ask::Video, Kind::File, rfd::AsyncFileDialog::new().add_filter("Video", timelines::video::EXTENSIONS));
    }

    /// Reads the video's details in the background, then shows it.
    pub fn open_video(&mut self, path: &Path, ctx: &egui::Context) {
        if self.session.is_none() {
            self.status = "Open an OMF or AAF first, then add the video".into();
            return;
        }
        let (tx, rx) = channel();
        let (p, c) = (path.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(timelines::video::probe(&p).map_err(|e| e.to_string()));
            c.request_repaint();
        });
        self.video_probe = Some(rx);
        self.status = format!("Reading {}…", path.file_name().unwrap_or_default().to_string_lossy());
    }

    fn attach_video(&mut self, info: timelines::video::VideoInfo, ctx: &egui::Context) {
        let audio_rx = if info.has_audio {
            let (tx, rx) = channel();
            let (p, c) = (info.path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = timelines::video::decode_audio(&p, VIDEO_AUDIO_RATE).map_err(|e| e.to_string()).map(|pcm| {
                    let k = Arc::new(peaks_of(&pcm));
                    (Arc::new(pcm), k)
                });
                let _ = tx.send(r);
                c.request_repaint();
            });
            Some(rx)
        } else {
            None
        };
        let by_tc = info.timecode.is_some();
        self.status = format!(
            "Video {}: {}×{}, {:.3} fps, {}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.width,
            info.height,
            info.fps(),
            info.timecode.as_deref().map(|t| format!("starts at {t}")).unwrap_or_else(|| "no timecode in the file".into())
        );
        self.video = Some(VideoState { view: VideoView::new(info), audio: None, peaks: None, audio_rx, audio_err: None, offset: 0, by_tc, applied: f64::NAN });
        self.show_video = true;
        self.video_slots();
        self.rebuild_mix();
    }

    fn remove_video(&mut self) {
        self.video = None;
        self.video_probe = None;
        self.video_slots();
        self.rebuild_mix();
    }

    /// Takes in a finished probe or audio decode, and re-places the video when its start moved.
    fn poll_video(&mut self, ctx: &egui::Context) {
        let mut probed = None;
        if let Some(rx) = &self.video_probe {
            match rx.try_recv() {
                Ok(r) => probed = Some(r),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => self.video_probe = None,
            }
        }
        if let Some(r) = probed {
            self.video_probe = None;
            match r {
                Ok(info) => self.attach_video(info, ctx),
                Err(e) => self.status = format!("Could not open the video: {e}"),
            }
        }
        let mut audio_in = false;
        if let Some(v) = &mut self.video {
            if let Some(rx) = &v.audio_rx {
                match rx.try_recv() {
                    Ok(Ok((p, k))) => {
                        v.audio = Some(p);
                        v.peaks = Some(k);
                        v.audio_rx = None;
                        audio_in = true;
                    }
                    Ok(Err(e)) => {
                        v.audio_err = Some(e);
                        v.audio_rx = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(_) => v.audio_rx = None,
                }
            }
        }
        if audio_in {
            self.video_slots();
            self.rebuild_mix();
        }
        if self.video.is_some() {
            let st = self.video_start();
            let applied = self.video.as_ref().map(|v| v.applied).unwrap_or(f64::NAN);
            if !((st - applied).abs() <= 1e-9) {
                if let Some(v) = &mut self.video {
                    v.applied = st;
                }
                self.rebuild_mix();
            }
        }
    }

    /// The video's counting rate in [`RATES`].
    fn video_rate(info: &timelines::video::VideoInfo) -> usize {
        tc::rate_for(info.fps().round() as u16, info.drop_frame(), info.fps())
    }

    /// The video's start timecode as frames at its own rate.
    fn video_tc_frames(info: &timelines::video::VideoInfo) -> Option<(i64, usize)> {
        let r = Self::video_rate(info);
        tc::parse(info.timecode.as_deref()?, &RATES[r]).map(|f| (f, r))
    }

    /// Seconds from the start of the timeline to the video's first frame, going by timecode.
    fn video_tc_pos(&self) -> Option<f64> {
        let v = self.video.as_ref()?;
        let (f, r) = Self::video_tc_frames(&v.view.info)?;
        Some(f as f64 / RATES[r].fps - self.tc_start as f64 / RATES[self.rate].fps)
    }

    /// Whether the video really is placed by its timecode: asked for, and not hours away.
    fn video_by_tc(&self) -> bool {
        let Some(v) = &self.video else { return false };
        if !v.by_tc {
            return false;
        }
        let dur = self.session.as_ref().map(|s| s.duration).unwrap_or(0.0);
        match self.video_tc_pos() {
            Some(t) => !(t > dur + 600.0 || t + v.view.info.duration < -600.0),
            None => false,
        }
    }

    /// Where the video's first frame sits on the timeline, in seconds.
    fn video_start(&self) -> f64 {
        let Some(v) = &self.video else { return 0.0 };
        let base = if self.video_by_tc() { self.video_tc_pos().unwrap_or(0.0) } else { 0.0 };
        base + v.offset as f64 / v.view.info.fps()
    }

    fn view_duration(&self) -> f64 {
        let d = self.session.as_ref().map(|s| s.duration).unwrap_or(0.0);
        match &self.video {
            Some(v) => d.max(self.video_start() + v.view.info.duration),
            None => d,
        }
    }

    /// The session as shown and played: the file's tracks, plus a lane with the video's audio.
    fn view_session(&self) -> Option<Session> {
        let mut s = self.session.clone()?;
        if let Some(v) = &self.video {
            let start = self.video_start();
            if let Some(a) = &v.audio {
                let nf = s.files.len();
                let name = v.view.info.path.file_name().unwrap_or_default().to_string_lossy().to_string();
                s.files.push(MediaFile {
                    name: name.clone(),
                    locator: None,
                    essence: Essence::Missing,
                    container: AudioContainer::Pcm,
                    rate: a.rate,
                    channels: 1,
                    bits: 32,
                    length: a.frames() as i64,
                });
                s.tracks.push(Track {
                    name: format!("Video: {name}"),
                    channels: 1,
                    clips: vec![Clip {
                        name,
                        start,
                        len: a.frames() as f64 / a.rate,
                        offset: 0.0,
                        sources: vec![Some(Source { file: nf, channel: 0 })],
                        gains: Vec::new(),
                        fade_in: 0.0,
                        fade_out: 0.0,
                    }],
                    automation: Vec::new(),
                });
            }
            s.duration = s.duration.max(start + v.view.info.duration);
        }
        Some(s)
    }

    /// Decoded audio and peaks by file number, with the video's audio after the session's files.
    fn pcm_peaks_view(&self) -> (Vec<Option<Arc<Pcm>>>, Vec<Option<Arc<Peaks>>>) {
        let (mut pcm, mut pk) = (self.pcm.clone(), self.peaks.clone());
        if let Some(v) = &self.video {
            if v.audio.is_some() {
                pcm.push(v.audio.clone());
                pk.push(v.peaks.clone());
            }
        }
        (pcm, pk)
    }

    /// Hands the player the current mix, and its end.
    fn rebuild_mix(&self) {
        let Some(s) = self.view_session() else { return };
        let (pcm, _) = self.pcm_peaks_view();
        *self.player.shared.mix.lock().unwrap() = Some(Arc::new(Mix::build(&s, &pcm)));
        self.player.shared.set_end(s.duration);
    }

    /// Keeps mute, solo and meters one longer than the tracks while the video's lane is there.
    /// The video's lane starts muted, so the video does not double up the session's audio.
    fn video_slots(&mut self) {
        let n = self.session.as_ref().map(|s| s.tracks.len()).unwrap_or(0);
        let lane = self.video.as_ref().map(|v| v.audio.is_some()).unwrap_or(false) as usize;
        while self.mute.len() < n + lane {
            self.mute.push(true);
            self.solo.push(false);
            self.meters.push(0.0);
        }
        self.mute.truncate(n + lane);
        self.solo.truncate(n + lane);
        self.meters.truncate(n + lane);
        self.sync_mixer();
    }

    /// The Video window: the picture, and the controls for placing it.
    fn video_window(&mut self, ctx: &egui::Context) {
        if self.video.is_none() || !self.show_video || self.session.is_none() {
            return;
        }
        let p = theme::pal(ctx);
        let pos = self.pos();
        let playing = self.playing();
        let start = self.video_start();
        let tc_pos = self.video_tc_pos();
        let effective_tc = self.video_by_tc();
        let tl_tc = self.tc_at(pos);
        let mut open = true;
        let (mut set_start, mut remove, mut other) = (false, false, false);
        let mut moved = false;
        let v = self.video.as_mut().unwrap();
        let n = v.view.update(ctx, pos - start, playing);
        let info = v.view.info.clone();
        let vtc = Self::video_tc_frames(&info);
        egui::Window::new(RichText::new("Video").font(theme::semibold(14.0))).open(&mut open).collapsible(false).resizable(true).default_pos(egui::pos2(60.0, 160.0)).default_width(520.0).show(ctx, |ui| {
            let w = ui.available_width().max(260.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, (w as f64 / info.aspect) as f32), Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 6.0, Color32::BLACK);
            match (v.view.texture(), n) {
                (Some(t), Some(_)) => {
                    painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                _ => {
                    let msg = if let Some(e) = &v.view.error {
                        e.clone()
                    } else if n.is_none() {
                        "No picture at this position".to_string()
                    } else {
                        "Loading…".to_string()
                    };
                    painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), Color32::from_gray(150));
                }
            }
            // The two timecodes side by side show at a glance whether picture and sound agree.
            let mut lines = vec![format!("TIMELINE {tl_tc}")];
            if let (Some(n), Some((f, r))) = (n, vtc) {
                lines.push(format!("VIDEO    {}", tc::frames_to_tc(f + n, &RATES[r])));
            }
            let bar = Rect::from_min_size(rect.left_bottom() - Vec2::new(0.0, 8.0 + 17.0 * lines.len() as f32), Vec2::new(222.0, 4.0 + 17.0 * lines.len() as f32)).translate(Vec2::new(8.0, 0.0));
            painter.rect_filled(bar, 4.0, Color32::from_black_alpha(150));
            for (i, l) in lines.iter().enumerate() {
                painter.text(bar.left_top() + Vec2::new(7.0, 2.0 + 17.0 * i as f32), Align2::LEFT_TOP, l, FontId::monospace(12.5), Color32::WHITE);
            }
            ui.add_space(4.0);
            let name = info.path.file_name().unwrap_or_default().to_string_lossy().to_string();
            ui.add(egui::Label::new(RichText::new(format!("{name}  ·  {}×{}  ·  {:.3} fps  ·  {}", info.width, info.height, info.fps(), info.codec)).size(12.0).color(p.text_dim)).truncate());
            ui.label(RichText::new(match &info.timecode {
                Some(t) => format!("Start timecode {t}"),
                None => "There is no timecode in this file, so it is placed at the start of the timeline".to_string(),
            }).size(12.0).color(p.text_dim));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Offset");
                if ui.button("−").on_hover_text("Move the video one frame earlier").clicked() {
                    v.offset -= 1;
                    moved = true;
                }
                if ui.add(egui::DragValue::new(&mut v.offset).speed(0.2).suffix(" fr")).changed() {
                    moved = true;
                }
                if ui.button("+").on_hover_text("Move the video one frame later").clicked() {
                    v.offset += 1;
                    moved = true;
                }
                ui.label(RichText::new(format!("{:+.1} ms", v.offset as f64 / info.fps() * 1000.0)).font(FontId::monospace(12.0)).color(p.text_dim));
                if ui.add_enabled(v.offset != 0, egui::Button::new("Reset")).clicked() {
                    v.offset = 0;
                    moved = true;
                }
            });
            ui.label(RichText::new("Later is positive: the picture moves right, against the audio. Changes only what you see and hear here, not the files.").size(11.0).color(p.text_faint));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Place by");
                let before = v.by_tc;
                ui.add_enabled_ui(info.timecode.is_some(), |ui| {
                    egui::ComboBox::from_id_salt("video_place").selected_text(if v.by_tc && info.timecode.is_some() { "Video timecode" } else { "Start of timeline" }).show_ui(ui, |ui| {
                        ui.selectable_value(&mut v.by_tc, true, "Video timecode");
                        ui.selectable_value(&mut v.by_tc, false, "Start of timeline");
                    });
                });
                if before != v.by_tc {
                    moved = true;
                }
                if ui.add_enabled(vtc.is_some(), egui::Button::new("Set session start to video timecode")).on_hover_text("Use the video's start timecode and frame rate as the session's").clicked() {
                    set_start = true;
                }
            });
            if v.by_tc && info.timecode.is_some() && !effective_tc {
                ui.label(RichText::new(format!("The video's timecode is hours away from this session's ({}), so it sits at the start. Set the session start to the video's timecode to place it by timecode.", tc_pos.map(|t| format!("{t:+.0} s")).unwrap_or_default())).size(11.5).color(p.accent));
            }
            ui.add_space(4.0);
            let lane = if !info.has_audio {
                "This video has no audio.".to_string()
            } else if v.audio_rx.is_some() {
                "Reading the audio…".to_string()
            } else if let Some(e) = &v.audio_err {
                format!("The audio could not be read: {e}")
            } else {
                "The video's audio is the last lane, muted. Press its M to unmute, or S to hear it on its own.".to_string()
            };
            ui.label(RichText::new(lane).size(11.5).color(p.text_dim));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Open another video…").clicked() {
                    other = true;
                }
                if ui.button("Remove video").clicked() {
                    remove = true;
                }
            });
        });
        if !open {
            self.show_video = false;
        }
        if set_start {
            if let Some((f, r)) = vtc {
                self.rate = r;
                self.tc_start = f;
                self.tc_text = tc::frames_to_tc(f, &RATES[r]);
                if let Some(v) = &mut self.video {
                    v.by_tc = true;
                }
                self.status = format!("Session start set to {} at {} fps", self.tc_text, RATES[r].label);
            }
        }
        if moved || set_start {
            self.rebuild_mix();
        }
        if other {
            self.open_video_dialog(ctx);
        }
        if remove {
            self.remove_video();
        }
    }
}

fn s_online(s: &Option<Session>, file: usize) -> bool {
    s.as_ref().and_then(|s| s.files.get(file)).map(|f| f.is_online()).unwrap_or(false)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A labelled group in the transport: small caps label above its controls.
/// `width` is a little more than the group needs, so that the transport row wraps cleanly.
fn field(ui: &mut egui::Ui, width: f32, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    let p = theme::pal(ui.ctx());
    ui.allocate_ui_with_layout(Vec2::new(width, 50.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(RichText::new(label).font(theme::semibold(10.0)).color(p.text_faint));
        ui.horizontal(add);
    });
}

/// A button that stays highlighted while on.
fn toggle_chip(ui: &mut egui::Ui, on: bool, text: &str) -> egui::Response {
    let p = theme::pal(ui.ctx());
    if on {
        ui.add(
            egui::Button::new(RichText::new(text).color(p.accent).font(theme::semibold(12.0)))
                .small()
                .fill(if p.dark { p.accent.gamma_multiply(0.16) } else { p.accent_soft })
                .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.7))),
        )
    } else {
        ui.add(egui::Button::new(RichText::new(text).size(12.0)).small())
    }
}

fn swatch(ui: &mut egui::Ui, c: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 10.0), Sense::hover());
    ui.painter().rect_filled(Rect::from_center_size(r.center(), Vec2::new(14.0, 3.0)), 1.5, c);
}

fn ms_button(ui: &mut egui::Ui, r: Rect, label: &str, on: bool, on_fill: Color32, on_text: Color32, id: (&str, usize)) -> egui::Response {
    let p = theme::pal(ui.ctx());
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::click());
    let painter = ui.painter();
    let (fill, text) = if on {
        (on_fill, on_text)
    } else if resp.hovered() {
        (p.btn_hover, p.text)
    } else {
        (p.btn, p.text_dim)
    };
    painter.rect_filled(r, 6.0, fill);
    if !on {
        painter.rect_stroke(r, 6.0, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
    if resp.has_focus() {
        painter.rect_stroke(r.expand(1.0), 7.0, Stroke::new(2.0, p.accent), StrokeKind::Outside);
    }
    painter.text(r.center(), Align2::CENTER_CENTER, label, theme::semibold(11.5), text);
    resp
}

fn draw_meter(painter: &egui::Painter, r: Rect, level: f32, p: &theme::Pal) {
    painter.rect_filled(r, 2.5, p.meter_bg);
    let db = 20.0 * level.max(1e-6).log10();
    let f = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    if f > 0.0 {
        // Green to -18 dB, amber to -6 dB, red above.
        let green = Color32::from_rgb(0x34, 0xc7, 0x59);
        let amber = Color32::from_rgb(0xf5, 0xb8, 0x00);
        let red = Color32::from_rgb(0xff, 0x45, 0x3a);
        let seg = |a: f32, b: f32, c: Color32| {
            let (a, b) = (a.min(f), b.min(f));
            if b > a {
                painter.rect_filled(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - r.height() * b), Pos2::new(r.right(), r.bottom() - r.height() * a)), 1.5, c);
            }
        };
        seg(0.0, 42.0 / 60.0, green);
        seg(42.0 / 60.0, 54.0 / 60.0, amber);
        seg(54.0 / 60.0, 1.0, red);
    }
}

fn meter(ui: &mut egui::Ui, lv: [f32; 2], tip: &str) {
    let p = theme::pal(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(Vec2::new(16.0, 48.0), Sense::hover());
    let painter = ui.painter();
    draw_meter(painter, Rect::from_min_size(r.min, Vec2::new(6.0, r.height())), lv[0], p);
    draw_meter(painter, Rect::from_min_size(r.min + Vec2::new(10.0, 0.0), Vec2::new(6.0, r.height())), lv[1], p);
    resp.on_hover_text(tip);
}

#[derive(Clone, Copy)]
enum Icon {
    Start,
    Stop,
    Play,
    Pause,
    End,
    Loop,
}

fn icon_button(ui: &mut egui::Ui, icon: Icon, active: bool, tip: &str) -> egui::Response {
    let p = theme::pal(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    let painter = ui.painter();
    let (bg, fg) = if active {
        (if p.dark { p.accent.gamma_multiply(0.18) } else { p.accent_soft }, p.accent)
    } else if resp.is_pointer_button_down_on() {
        (p.btn_active, p.text)
    } else if resp.hovered() {
        (p.btn_hover, p.text)
    } else {
        (p.btn, p.text)
    };
    painter.rect_filled(r, 10.0, bg);
    painter.rect_stroke(r, 10.0, Stroke::new(1.0, if active { p.accent.gamma_multiply(0.6) } else { p.border }), StrokeKind::Inside);
    draw_icon(painter, icon, r.center(), fg, 0.85);
    resp
}

/// The play button: a larger accent circle.
fn play_button(ui: &mut egui::Ui, playing: bool) -> egui::Response {
    let p = theme::pal(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::click());
    let resp = resp.on_hover_text("Play / pause (Space)");
    let painter = ui.painter();
    let mut bg = p.accent;
    if resp.is_pointer_button_down_on() {
        bg = bg.gamma_multiply(0.85);
    } else if resp.hovered() {
        bg = if p.dark { Color32::from_rgb(0xff, 0xb0, 0x45) } else { Color32::from_rgb(0xd0, 0x5e, 0x00) };
    }
    painter.circle_filled(r.center(), 23.0, bg);
    let icon = if playing { Icon::Pause } else { Icon::Play };
    let off = if playing { Vec2::ZERO } else { Vec2::new(1.5, 0.0) };
    draw_icon(painter, icon, r.center() + off, p.on_accent, 1.0);
    resp
}

fn draw_icon(p: &egui::Painter, icon: Icon, c: Pos2, fg: Color32, s: f32) {
    let v = |x: f32, y: f32| c + Vec2::new(x * s, y * s);
    let poly = |pts: Vec<Pos2>| egui::Shape::convex_polygon(pts, fg, Stroke::NONE);
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32, rad: f32| egui::Shape::rect_filled(Rect::from_min_max(v(x0, y0), v(x1, y1)), rad, fg);
    match icon {
        Icon::Play => {
            p.add(poly(vec![v(-6.0, -9.0), v(9.0, 0.0), v(-6.0, 9.0)]));
        }
        Icon::Pause => {
            p.add(rect(-7.0, -8.0, -2.0, 8.0, 1.5));
            p.add(rect(2.0, -8.0, 7.0, 8.0, 1.5));
        }
        Icon::Stop => {
            p.add(rect(-7.0, -7.0, 7.0, 7.0, 2.0));
        }
        Icon::Start => {
            p.add(rect(-8.0, -8.0, -5.5, 8.0, 1.0));
            p.add(poly(vec![v(8.0, -8.0), v(8.0, 8.0), v(-4.0, 0.0)]));
        }
        Icon::End => {
            p.add(rect(5.5, -8.0, 8.0, 8.0, 1.0));
            p.add(poly(vec![v(-8.0, -8.0), v(4.0, 0.0), v(-8.0, 8.0)]));
        }
        Icon::Loop => {
            let st = Stroke::new(2.0 * s, fg);
            p.add(egui::Shape::line(vec![v(-7.0, 2.0), v(-7.0, -5.0), v(5.0, -5.0)], st));
            p.add(poly(vec![v(4.0, -9.0), v(9.0, -5.0), v(4.0, -1.0)]));
            p.add(egui::Shape::line(vec![v(7.0, -2.0), v(7.0, 5.0), v(-5.0, 5.0)], st));
            p.add(poly(vec![v(-4.0, 1.0), v(-9.0, 5.0), v(-4.0, 9.0)]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The video's audio lands where the video's timecode puts it, and moves with the offset.
    #[test]
    fn video_lane_lines_up() {
        let Ok(omf) = std::env::var("TIMELINES_TEST_FILE") else { return };
        let dir = std::env::temp_dir().join(format!("tl-viewer-video-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let vid = dir.join("v.mov");
        // 25 fps video starting at 00:00:02:00 whose tone starts 0.5 s into the video.
        let st = std::process::Command::new(timelines::video::find_tool("ffmpeg"))
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=25:duration=3", "-f", "lavfi", "-i", "sine=frequency=1000:duration=1:sample_rate=48000"])
            .args(["-af", "adelay=500:all=1,apad=whole_dur=3", "-timecode", "00:00:02:00", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-t", "3"])
            .arg(&vid)
            .status();
        if !matches!(st, Ok(s) if s.success()) {
            return;
        }
        let ctx = egui::Context::default();
        let mut v = Viewer::with_player(Player::silent());
        v.open(Path::new(&omf), &ctx);
        let n = v.session.as_ref().unwrap().tracks.len();
        assert_eq!(v.tc_start, 0, "the test file starts at 00:00:00:00");
        v.attach_video(timelines::video::probe(&vid).unwrap(), &ctx);
        for _ in 0..200 {
            v.poll_video(&ctx);
            if v.video.as_ref().unwrap().audio.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let s = v.view_session().unwrap();
        assert_eq!(s.tracks.len(), n + 1);
        assert_eq!(v.mute.len(), n + 1);
        assert!(v.mute[n], "the video lane starts muted");
        let lane = &s.tracks[n].clips[0];
        assert!((lane.start - 2.0).abs() < 1e-6, "placed by timecode: {}", lane.start);

        // Listen to the video lane alone and find when the tone starts.
        let tone_at = |v: &Viewer| -> f64 {
            let s = v.view_session().unwrap();
            let (pcm, _) = v.pcm_peaks_view();
            let mix = Arc::new(Mix::build(&s, &pcm));
            let mut solo = vec![false; n + 1];
            solo[n] = true;
            let start = 0.0;
            let out = crate::player::render_offline(mix, vec![false; n + 1], solo, start, 48000 * 5, 48000.0);
            start + out.iter().position(|f| f[0].abs() > 0.05).expect("tone") as f64 / 48000.0
        };
        let t0 = tone_at(&v);
        assert!((t0 - 2.5).abs() < 0.03, "tone at {t0}, want 2.5");
        // Five frames later at 25 fps is 200 ms.
        v.video.as_mut().unwrap().offset = 5;
        let t1 = tone_at(&v);
        assert!((t1 - 2.7).abs() < 0.03, "tone at {t1}, want 2.7");
        // Place at the start of the timeline instead: no timecode shift.
        {
            let vs = v.video.as_mut().unwrap();
            vs.offset = 0;
            vs.by_tc = false;
        }
        let t2 = tone_at(&v);
        assert!((t2 - 0.5).abs() < 0.03, "tone at {t2}, want 0.5");
        // Setting the session start to the video's timecode keeps it in place by timecode.
        v.video.as_mut().unwrap().by_tc = true;
        v.tc_start = tc::tc_to_frames(0, 0, 2, 0, &RATES[v.rate]);
        assert!(v.video_start().abs() < 1e-3, "{}", v.video_start());
        // A video whose timecode is hours away falls back to the start of the timeline.
        v.tc_start = 0;
        let (f, r) = Viewer::video_tc_frames(&v.video.as_ref().unwrap().view.info).unwrap();
        assert_eq!((f, RATES[r].label), (50, "25"));
        v.tc_start = tc::tc_to_frames(5, 0, 0, 0, &RATES[v.rate]);
        assert!(!v.video_by_tc());
        assert!(v.video_start().abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
