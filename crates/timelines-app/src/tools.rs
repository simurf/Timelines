//! Extra tools of the viewer, all under its "Tools" menu: export the audio as WAV files, check
//! the audio files of the open file, and compare it with a second file. The work runs on a
//! background thread; the results show in small windows.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{self, RichText};
use timelines::check::{Comparison, MediaReport, Severity};
use timelines::export::{ExportOptions, ExportReport, Mode};
use timelines::session::Session;

use crate::dialog::{Dialog, Kind};
use crate::theme;

enum Done {
    Export(Result<ExportReport, String>, PathBuf),
    Media(MediaReport),
    Compare(Result<(String, Comparison), String>),
}

#[derive(Default)]
pub struct Tools {
    rx: Option<Receiver<Done>>,
    /// What is running, for the status line.
    pub busy: Option<&'static str>,
    media: Option<MediaReport>,
    show_media: bool,
    compare: Option<(String, Comparison)>,
    show_compare: bool,
    /// Bits per sample for exported WAV files: 16, 24 or 32 (24 when unset).
    bits: Option<u16>,
    /// Write stereo as two mono files (left and right) instead of one interleaved file.
    split: bool,
    dialog: Dialog<Ask>,
}

/// What an open or save dialog's answer is for.
enum Ask {
    Export(Mode, Session),
    Compare(Session),
    SaveCsv(String),
}

impl Tools {
    /// Collects a finished job. Returns a message for the status line when one finished.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        if let Some((ask, paths)) = self.dialog.take() {
            let path = paths[0].clone();
            match ask {
                Ask::Export(mode, s) => self.export_to(s, mode, path, ctx),
                Ask::Compare(s) => self.compare_to(s, path, ctx),
                Ask::SaveCsv(csv) => {
                    if let Err(e) = std::fs::write(&path, format!("\u{feff}{csv}")) {
                        return Some(format!("Could not save {}: {e}", path.display()));
                    }
                }
            }
        }
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(done) => {
                self.rx = None;
                self.busy = None;
                Some(match done {
                    Done::Export(Ok(r), dir) => {
                        let mut m = format!("Exported {} WAV file{} to {}.", r.files.len(), if r.files.len() == 1 { "" } else { "s" }, dir.display());
                        if !r.notes.is_empty() {
                            m += &format!(" {} note{}: {}", r.notes.len(), if r.notes.len() == 1 { "" } else { "s" }, r.notes.join("; "));
                        }
                        m
                    }
                    Done::Export(Err(e), _) => format!("Could not export: {e}"),
                    Done::Media(r) => {
                        let m = if r.is_clean() { "Media check: all audio files are present and fit their clips.".to_string() } else { format!("Media check: {} problem(s), {} warning(s).", r.problems(), r.warnings()) };
                        self.media = Some(r);
                        self.show_media = true;
                        m
                    }
                    Done::Compare(Ok((label, c))) => {
                        let m = if c.is_same() { format!("No differences from {label}.") } else { format!("{} difference(s) from {label}.", c.diffs.len()) };
                        self.compare = Some((label, c));
                        self.show_compare = true;
                        m
                    }
                    Done::Compare(Err(e)) => format!("Could not compare: {e}"),
                })
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
                None
            }
            Err(_) => {
                self.rx = None;
                self.busy = None;
                Some("The background job stopped unexpectedly.".into())
            }
        }
    }

    fn spawn(&mut self, ctx: &egui::Context, what: &'static str, job: impl FnOnce() -> Done + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.busy = Some(what);
    }

    fn export(&mut self, s: &Session, mode: Mode, ctx: &egui::Context) {
        let title = if mode == Mode::Tracks { "Choose a folder for the track WAV files" } else { "Choose a folder for the clip WAV files" };
        self.dialog.open(ctx, Ask::Export(mode, s.clone()), Kind::Folder, rfd::AsyncFileDialog::new().set_title(title));
    }

    fn export_to(&mut self, s: Session, mode: Mode, dir: PathBuf, ctx: &egui::Context) {
        let o = ExportOptions { mode, bits: self.bits.unwrap_or(24), split: self.split };
        self.spawn(ctx, "Exporting WAV files…", move || {
            // A subfolder named after the sequence keeps exports from different files apart.
            let sub = dir.join(timelines::export::safe_name(&s.name));
            let r = timelines::export::export(&s, &sub, &o).map_err(|e| e.to_string());
            Done::Export(r, sub)
        });
    }

    fn media_check(&mut self, s: &Session, ctx: &egui::Context) {
        let s = s.clone();
        self.spawn(ctx, "Checking audio files…", move || Done::Media(timelines::check::media_check(&s, true)));
    }

    fn compare_with(&mut self, s: &Session, ctx: &egui::Context) {
        self.dialog.open(ctx, Ask::Compare(s.clone()), Kind::File, rfd::AsyncFileDialog::new().set_title("Compare with…").add_filter("OMF or AAF", &["omf", "omfi", "aaf"]));
    }

    fn compare_to(&mut self, a: Session, other: PathBuf, ctx: &egui::Context) {
        let label = other.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.spawn(ctx, "Comparing files…", move || {
            Done::Compare(timelines::open_session(&other).map(|b| (label, timelines::check::compare(&a, &b, 0.001))).map_err(|e| e.to_string()))
        });
    }

    /// The contents of the Tools menu.
    pub fn menu(&mut self, ui: &mut egui::Ui, s: Option<&Session>, ctx: &egui::Context) {
        let idle = self.busy.is_none();
        let on = s.is_some() && idle;
        if ui.add_enabled(on, egui::Button::new("Export tracks as WAV…")).on_hover_text("One WAV per track from the start of the timeline, with clip gain, fades and automation applied").clicked() {
            if let Some(s) = s {
                self.export(s, Mode::Tracks, ctx);
            }
            ui.close();
        }
        if ui.add_enabled(on, egui::Button::new("Export clips as WAV…")).on_hover_text("One WAV per clip: the source audio between the clip's start and end, untouched").clicked() {
            if let Some(s) = s {
                self.export(s, Mode::Clips, ctx);
            }
            ui.close();
        }
        ui.horizontal(|ui| {
            ui.label("WAV bits");
            let mut b = self.bits.unwrap_or(24);
            for v in [16u16, 24, 32] {
                ui.selectable_value(&mut b, v, v.to_string());
            }
            self.bits = Some(b);
        });
        ui.horizontal(|ui| {
            ui.label("Stereo as");
            ui.selectable_value(&mut self.split, false, "Interleaved").on_hover_text("One stereo file per stereo track or clip");
            ui.selectable_value(&mut self.split, true, "Split mono").on_hover_text("Two mono files, _L and _R, for DAWs that cannot read interleaved files");
        });
        ui.separator();
        if ui.add_enabled(on, egui::Button::new("Media check…")).on_hover_text("Are all audio files present, readable and long enough for their clips?").clicked() {
            if let Some(s) = s {
                self.media_check(s, ctx);
            }
            ui.close();
        }
        if ui.add_enabled(on, egui::Button::new("Compare with another file…")).on_hover_text("Clip-by-clip differences between the open file and another OMF or AAF").clicked() {
            if let Some(s) = s {
                self.compare_with(s, ctx);
            }
            ui.close();
        }
        if self.media.is_some() || self.compare.is_some() {
            ui.separator();
        }
        if self.media.is_some() && ui.button("Show last media check").clicked() {
            self.show_media = true;
            ui.close();
        }
        if self.compare.is_some() && ui.button("Show last comparison").clicked() {
            self.show_compare = true;
            ui.close();
        }
    }

    /// The result windows.
    pub fn windows(&mut self, ctx: &egui::Context) {
        let p = theme::pal(ctx);
        if self.show_media {
            if let Some(r) = &self.media {
                let mut open = true;
                let text = r.to_text();
                egui::Window::new(RichText::new("Media check").font(theme::semibold(14.0))).open(&mut open).collapsible(false).default_pos(egui::pos2(60.0, 170.0)).default_size([680.0, 460.0]).show(ctx, |ui| {
                    let head = if r.is_clean() { "Every audio file is present and fits its clips.".to_string() } else { format!("{} problem(s), {} warning(s)", r.problems(), r.warnings()) };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(head).font(theme::semibold(13.0)).color(if r.problems() > 0 { p.err } else { p.text }));
                        if ui.button("Copy").clicked() {
                            ctx.copy_text(text.clone());
                        }
                    });
                    ui.add_space(4.0);
                    egui::Frame::new().fill(p.sunken).stroke(egui::Stroke::new(1.0, p.border)).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
                        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                            for row in &r.rows {
                                ui.label(RichText::new(format!("{} · {} · {:.0} Hz · {} ch · {} bit · {:.2} s · {} clip{}", row.name, row.kind, row.rate, row.channels, row.bits, row.seconds, row.used_by, if row.used_by == 1 { "" } else { "s" })).font(theme::semibold(12.0)).color(p.text));
                                for f in &row.findings {
                                    let c = match f.severity {
                                        Severity::Problem => p.err,
                                        Severity::Warning => p.solo,
                                        Severity::Info => p.text_dim,
                                    };
                                    ui.label(RichText::new(format!("    {}", f.what)).monospace().size(11.5).color(c));
                                }
                            }
                            for f in &r.clip_findings {
                                let c = match f.severity {
                                    Severity::Problem => p.err,
                                    Severity::Warning => p.solo,
                                    Severity::Info => p.text_dim,
                                };
                                ui.label(RichText::new(&f.what).monospace().size(11.5).color(c));
                            }
                        });
                    });
                });
                self.show_media = open;
            }
        }
        if self.show_compare {
            if let Some((label, c)) = &self.compare {
                let mut open = true;
                let text = c.to_text();
                let csv = c.to_csv();
                let label = label.clone();
                egui::Window::new(RichText::new("Compare files").font(theme::semibold(14.0))).open(&mut open).collapsible(false).default_pos(egui::pos2(80.0, 190.0)).default_size([680.0, 460.0]).show(ctx, |ui| {
                    ui.label(RichText::new(format!("Open file ({} tracks, {} clips) against {} ({} tracks, {} clips)", c.tracks.0, c.clips.0, label, c.tracks.1, c.clips.1)).small().color(p.text_dim));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(if c.is_same() { "No differences found.".to_string() } else { format!("{} difference(s)", c.diffs.len()) }).font(theme::semibold(13.0)));
                        if ui.button("Copy").clicked() {
                            ctx.copy_text(text.clone());
                        }
                        if ui.add_enabled(!c.is_same(), egui::Button::new("Save CSV…")).clicked() {
                            self.dialog.open(ctx, Ask::SaveCsv(csv.clone()), Kind::Save, rfd::AsyncFileDialog::new().set_file_name("differences.csv").add_filter("CSV", &["csv"]));
                        }
                    });
                    ui.add_space(4.0);
                    egui::Frame::new().fill(p.sunken).stroke(egui::Stroke::new(1.0, p.border)).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
                        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                            ui.label(RichText::new(&text).monospace().size(11.5).color(p.text));
                        });
                    });
                });
                self.show_compare = open;
            }
        }
    }
}
