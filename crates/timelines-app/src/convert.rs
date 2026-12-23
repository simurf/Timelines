//! Batch conversion: a list of OMF files converted to AAF one after another.

use eframe::egui::{self, Rect, RichText, Stroke};

use crate::dialog::{Dialog, Kind};
use crate::theme;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
enum Status {
    Waiting,
    Converting,
    Done(timelines::Report),
    Failed(String),
}

struct Job {
    input: PathBuf,
    status: Status,
}

#[derive(PartialEq, Clone, Copy)]
enum Dest {
    BesideOriginal,
    Folder,
}

pub struct Converter {
    jobs: Arc<Mutex<Vec<Job>>>,
    busy: Arc<Mutex<bool>>,
    dest: Dest,
    folder: Option<PathBuf>,
    replace: bool,
    link: bool,
    split: bool,
    dialog: Dialog<Ask>,
}

/// What an open dialog's answer is for.
enum Ask {
    Folder,
    AddFiles,
}

pub fn is_omf(p: &Path) -> bool {
    p.extension()
        .map(|e| e.eq_ignore_ascii_case("omf") || e.eq_ignore_ascii_case("omfi"))
        .unwrap_or(false)
}

/// Picks an output path that does not overwrite an existing file unless asked to.
fn output_for(input: &Path, folder: Option<&Path>, replace: bool) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let dir = folder
        .map(Path::to_path_buf)
        .or_else(|| input.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    let mut out = dir.join(format!("{stem}.aaf"));
    let mut n = 2;
    while !replace && out.exists() {
        out = dir.join(format!("{stem} {n}.aaf"));
        n += 1;
    }
    out
}

pub fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg("/select,").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
}

impl Converter {
    pub fn new() -> Self {
        Converter {
            jobs: Arc::new(Mutex::new(Vec::new())),
            busy: Arc::new(Mutex::new(false)),
            dest: Dest::BesideOriginal,
            folder: None,
            dialog: Dialog::default(),
            replace: false,
            link: false,
            split: false,
        }
    }

    pub fn add(&self, paths: Vec<PathBuf>) {
        let mut jobs = self.jobs.lock().unwrap();
        let mut stack = paths;
        while let Some(p) = stack.pop() {
            if p.is_dir() {
                // A dropped folder adds the OMFs inside it.
                if let Ok(rd) = std::fs::read_dir(&p) {
                    stack.extend(rd.flatten().map(|e| e.path()));
                }
                continue;
            }
            if !is_omf(&p) || jobs.iter().any(|j| j.input == p) {
                continue;
            }
            jobs.push(Job { input: p, status: Status::Waiting });
        }
        jobs.sort_by(|a, b| a.input.cmp(&b.input));
    }

    fn convert_all(&self, ctx: &egui::Context) {
        let jobs = self.jobs.clone();
        let busy = self.busy.clone();
        let folder = if self.dest == Dest::Folder { self.folder.clone() } else { None };
        let replace = self.replace;
        let link = self.link;
        let split = self.split;
        let ctx = ctx.clone();
        *busy.lock().unwrap() = true;
        std::thread::spawn(move || {
            loop {
                let next = {
                    let mut j = jobs.lock().unwrap();
                    let i = j.iter().position(|j| matches!(j.status, Status::Waiting));
                    if let Some(i) = i {
                        j[i].status = Status::Converting;
                        Some((i, j[i].input.clone()))
                    } else {
                        None
                    }
                };
                let Some((i, input)) = next else { break };
                ctx.request_repaint();
                let out = output_for(&input, folder.as_deref(), replace);
                let media = if link {
                    timelines::Media::Link { folder: timelines::default_media_folder(&out) }
                } else {
                    timelines::Media::Embed
                };
                let status = match timelines::convert_file_with(&input, &out, &timelines::ConvertOptions { media, split_interleaved: split }) {
                    Ok(r) => Status::Done(r),
                    Err(e) => Status::Failed(e.to_string()),
                };
                jobs.lock().unwrap()[i].status = status;
                ctx.request_repaint();
            }
            *busy.lock().unwrap() = false;
            ctx.request_repaint();
        });
    }
}

impl Converter {
    pub fn ui(&mut self, root: &mut egui::Ui) {
        let ctx = &root.ctx().clone();
        match self.dialog.take() {
            Some((Ask::Folder, mut paths)) => self.folder = paths.pop(),
            Some((Ask::AddFiles, paths)) => self.add(paths),
            None => {}
        }
        let p = theme::pal(ctx);
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let busy = *self.busy.lock().unwrap();
        let (waiting, done, failed, total) = {
            let j = self.jobs.lock().unwrap();
            (
                j.iter().filter(|j| matches!(j.status, Status::Waiting)).count(),
                j.iter().filter(|j| matches!(j.status, Status::Done(_))).count(),
                j.iter().filter(|j| matches!(j.status, Status::Failed(_))).count(),
                j.len(),
            )
        };

        // Settings and the Convert button.
        egui::Panel::bottom("controls")
            .frame(egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).inner_margin(egui::Margin::symmetric(20, 14)))
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Save AAF files").font(theme::semibold(13.0)).color(p.text));
                            ui.add_space(6.0);
                            let mut d = self.dest;
                            theme::segmented(ui, &mut d, &[(Dest::BesideOriginal, "Next to each OMF"), (Dest::Folder, "In a folder")], egui::FontId::proportional(12.5));
                            self.dest = d;
                            if self.dest == Dest::Folder {
                                let label = self
                                    .folder
                                    .as_ref()
                                    .map(|f| f.file_name().unwrap_or_default().to_string_lossy().to_string())
                                    .unwrap_or_else(|| "Choose a folder…".into());
                                let resp = ui.button(label);
                                let resp = match &self.folder {
                                    Some(f) => resp.on_hover_text(f.display().to_string()),
                                    None => resp,
                                };
                                if resp.clicked() {
                                    self.dialog.open(ctx, Ask::Folder, Kind::Folder, rfd::AsyncFileDialog::new());
                                }
                            }
                        });
                        ui.checkbox(&mut self.replace, RichText::new("Replace existing AAF files (otherwise a number is added to the name)").color(p.text_dim));
                        ui.checkbox(&mut self.link, RichText::new("Link to external media: write the audio to a '<name> Media' folder next to each AAF instead of embedding it").color(p.text_dim));
                        ui.checkbox(&mut self.split, RichText::new("Split stereo: write interleaved audio as mono files and add an extra track for each extra channel").color(p.text_dim));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let folder_ok = self.dest == Dest::BesideOriginal || self.folder.is_some();
                        let text = match waiting {
                            0 => "Convert".to_string(),
                            1 => "Convert 1 file".to_string(),
                            n => format!("Convert {n} files"),
                        };
                        let can = !busy && waiting > 0 && folder_ok;
                        let b = egui::Button::new(RichText::new(text).font(theme::semibold(14.0)).color(if can { p.on_accent } else { p.text_faint }))
                            .fill(if can { p.accent } else { p.btn })
                            .stroke(Stroke::NONE)
                            .min_size(egui::vec2(150.0, 38.0))
                            .corner_radius(9.0);
                        if ui.add_enabled(can, b).clicked() {
                            self.convert_all(ctx);
                        }
                        if busy {
                            ui.spinner();
                        }
                        if theme::ghost(ui, !busy && total > 0, "Clear list").clicked() {
                            self.jobs.lock().unwrap().clear();
                        }
                    });
                });
            });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::symmetric(20, 16))).show(root, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new("Batch convert OMF to AAF").font(theme::semibold(20.0)).color(p.text));
                    let sub = if total == 0 {
                        "Drop OMF files or whole folders here, then convert them all in one go.".to_string()
                    } else {
                        let mut s = format!("{total} file{}", if total == 1 { "" } else { "s" });
                        if done > 0 {
                            s += &format!(" · {done} converted");
                        }
                        if failed > 0 {
                            s += &format!(" · {failed} failed");
                        }
                        if waiting > 0 {
                            s += &format!(" · {waiting} ready");
                        }
                        s
                    };
                    ui.label(RichText::new(sub).color(p.text_dim));
                });
            });
            ui.add_space(14.0);

            let mut jobs = self.jobs.lock().unwrap();
            if jobs.is_empty() {
                let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click());
                let painter = ui.painter();
                painter.rect_filled(rect, 14.0, if hovering { if p.dark { p.accent.gamma_multiply(0.08) } else { p.accent_soft } } else { p.surface });
                crate::dashed_rect(painter, rect.shrink(1.0), if hovering || resp.hovered() { p.accent } else { p.border_strong });
                let c = rect.center() - egui::vec2(0.0, 20.0);
                painter.circle_filled(c - egui::vec2(0.0, 36.0), 34.0, if p.dark { p.btn } else { p.sunken });
                // A down arrow into a tray.
                let st = Stroke::new(2.5, p.accent);
                let a = c - egui::vec2(0.0, 36.0);
                painter.line_segment([a + egui::vec2(0.0, -13.0), a + egui::vec2(0.0, 6.0)], st);
                painter.line_segment([a + egui::vec2(-7.0, -1.0), a + egui::vec2(0.0, 6.0)], st);
                painter.line_segment([a + egui::vec2(7.0, -1.0), a + egui::vec2(0.0, 6.0)], st);
                painter.add(egui::Shape::line(vec![a + egui::vec2(-12.0, 4.0), a + egui::vec2(-12.0, 12.0), a + egui::vec2(12.0, 12.0), a + egui::vec2(12.0, 4.0)], st));
                painter.text(c + egui::vec2(0.0, 18.0), egui::Align2::CENTER_CENTER, "Drop OMF files or folders here", theme::semibold(17.0), p.text);
                painter.text(c + egui::vec2(0.0, 42.0), egui::Align2::CENTER_CENTER, "or click to choose files", egui::FontId::proportional(13.0), p.text_dim);
                if resp.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() && !busy {
                    drop(jobs);
                    self.dialog.open(ctx, Ask::AddFiles, Kind::Files, rfd::AsyncFileDialog::new().add_filter("OMF", &["omf", "OMF", "omfi"]));
                }
                return;
            }
            let mut remove = None;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (i, job) in jobs.iter().enumerate() {
                    let name = job.input.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let folder = job.input.parent().map(|d| d.display().to_string()).unwrap_or_default();
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                // Status mark.
                                let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                                match &job.status {
                                    Status::Converting => {
                                        egui::Spinner::new().size(18.0).color(p.accent).paint_at(ui, Rect::from_center_size(r.center(), egui::vec2(18.0, 18.0)));
                                    }
                                    s => {
                                        let col = match s {
                                            Status::Done(_) => p.ok,
                                            Status::Failed(_) => p.err,
                                            _ => p.text_faint,
                                        };
                                        let painter = ui.painter();
                                        painter.circle_filled(r.center(), 13.0, col.gamma_multiply(if p.dark { 0.2 } else { 0.13 }));
                                        let c = r.center();
                                        let st = Stroke::new(2.0, col);
                                        match s {
                                            Status::Done(_) => {
                                                painter.add(egui::Shape::line(vec![c + egui::vec2(-5.0, 0.5), c + egui::vec2(-1.5, 4.0), c + egui::vec2(5.5, -3.5)], st));
                                            }
                                            Status::Failed(_) => {
                                                painter.line_segment([c + egui::vec2(-4.0, -4.0), c + egui::vec2(4.0, 4.0)], st);
                                                painter.line_segment([c + egui::vec2(4.0, -4.0), c + egui::vec2(-4.0, 4.0)], st);
                                            }
                                            _ => {
                                                painter.circle_stroke(c, 5.0, Stroke::new(1.6, col));
                                            }
                                        }
                                    }
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    match &job.status {
                                        Status::Waiting => {
                                            if !busy && theme::ghost(ui, true, "Remove").clicked() {
                                                remove = Some(i);
                                            }
                                            theme::pill(ui, "Ready", p.text_dim);
                                        }
                                        Status::Converting => {
                                            theme::pill(ui, "Converting", p.accent);
                                        }
                                        Status::Done(r) => {
                                            if ui.button(if cfg!(target_os = "macos") { "Show in Finder" } else { "Show file" }).on_hover_text(r.output.display().to_string()).clicked() {
                                                reveal(&r.output);
                                            }
                                            theme::pill(ui, "Done", p.ok);
                                        }
                                        Status::Failed(_) => {
                                            theme::pill(ui, "Failed", p.err);
                                        }
                                    }
                                    ui.add_space(8.0);
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.add(egui::Label::new(RichText::new(&name).font(theme::semibold(13.5)).color(p.text)).truncate());
                                            let line = match &job.status {
                                                Status::Done(r) => {
                                                    fn n(k: usize, one: &str, many: &str) -> String {
                                                        format!("{k} {}", if k == 1 { one } else { many })
                                                    }
                                                    let mut line = format!(
                                                        "{}, {}, {}, {} · saved as {}",
                                                        n(r.tracks, "track", "tracks"),
                                                        n(r.clips, "clip", "clips"),
                                                        n(r.fades, "fade", "fades"),
                                                        n(r.gain_changes, "clip gain", "clip gains"),
                                                        r.output.file_name().unwrap_or_default().to_string_lossy()
                                                    );
                                                    if r.missing_files > 0 {
                                                        line += &format!(" ({} audio files not found)", r.missing_files);
                                                    }
                                                    RichText::new(line).size(12.0).color(p.text_dim)
                                                }
                                                Status::Failed(e) => RichText::new(e).size(12.0).color(p.err),
                                                Status::Converting => RichText::new("Converting…").size(12.0).color(p.accent),
                                                Status::Waiting => RichText::new(&folder).size(12.0).color(p.text_faint),
                                            };
                                            ui.add(egui::Label::new(line).truncate());
                                        });
                                    });
                                });
                            });
                            if let Status::Done(r) = &job.status {
                                if !r.warnings.is_empty() {
                                    ui.indent(("notes", i), |ui| {
                                        ui.collapsing(RichText::new(format!("{} notes", r.warnings.len())).size(12.0).color(p.text_dim), |ui| {
                                            for w in &r.warnings {
                                                ui.label(RichText::new(w).size(12.0).color(p.text_dim));
                                            }
                                        });
                                    });
                                }
                            }
                        });
                    ui.add_space(6.0);
                }
            });
            if let Some(i) = remove {
                jobs.remove(i);
            }
        });
    }
}
