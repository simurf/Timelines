//! The "Prepare file" panel: saves a copy of the open file with a new start timecode,
//! clips snapped to frames, tracks removed or renamed, and video, automation or clip gain removed.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use timelines::model::MobId;
use timelines::prepare::{self, Availability, NewTimecode, Options};

use crate::tc::{self, RATES};
use crate::dialog::{Dialog, Kind};
use crate::theme;

#[derive(Default)]
pub struct Prep {
    pub open: bool,
    key: Option<(PathBuf, MobId)>,
    avail: Option<Availability>,
    set_tc: bool,
    snap: bool,
    video: bool,
    automation: bool,
    gain: bool,
    fades: bool,
    empty: bool,
    remove_chosen: bool,
    /// Tracks ticked for removal, in viewer order.
    pub chosen: Vec<bool>,
    rename: bool,
    pub names: Vec<String>,
    pub result: Option<Result<String, String>>,
    /// The file that was saved, so the viewer can offer to open it.
    pub saved: Option<PathBuf>,
    /// The save dialog, with what the copy is made from.
    dialog: Dialog<(PathBuf, MobId, tc::Rate, i64)>,
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One option of the panel: a checkbox with a bold label and a note under it, in a fixed width
/// so that the options flow into columns.
fn option(ui: &mut egui::Ui, on: &mut bool, enabled: bool, label: &str, note: &str) {
    let p = theme::pal(ui.ctx());
    if !enabled {
        *on = false;
    }
    ui.allocate_ui_with_layout(egui::vec2(262.0, 54.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(262.0);
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add_enabled_ui(enabled, |ui| {
            ui.checkbox(on, RichText::new(label).font(theme::semibold(13.0)).color(if enabled { p.text } else { p.text_faint }));
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.add(egui::Label::new(RichText::new(note).size(11.5).color(p.text_faint)).wrap());
        });
    });
}

fn save_dialog(path: &Path) -> rfd::AsyncFileDialog {
    let def = prepare::default_output(path);
    rfd::AsyncFileDialog::new()
        .set_directory(def.parent().unwrap_or(Path::new(".")))
        .set_file_name(def.file_name().unwrap_or_default().to_string_lossy())
        .add_filter("AAF", &["aaf"])
}

impl Prep {
    /// Whether the track heads should show tick boxes for removal.
    pub fn picking(&self) -> bool {
        self.open && self.remove_chosen
    }

    /// Whether the track heads should show editable names.
    pub fn renaming(&self) -> bool {
        self.open && self.rename
    }

    /// Whether track `i` will be removed by the options as they are ticked now.
    pub fn removing(&self, i: usize, empty_track: bool) -> bool {
        self.open && ((self.remove_chosen && self.chosen.get(i).copied().unwrap_or(false)) || (self.empty && empty_track))
    }

    /// The prepare panel, shown in the main window under the transport. `tracks` are the
    /// audio tracks' names and colours. Returns true when a saved copy should be opened.
    pub fn ui(&mut self, ui: &mut egui::Ui, path: &Path, comp: MobId, rate: usize, tc_start: i64, tracks: &[String]) -> bool {
        let p = theme::pal(ui.ctx());
        let key = (path.to_path_buf(), comp);
        if self.key.as_ref() != Some(&key) || self.names.len() != tracks.len() {
            self.avail = Some(prepare::availability(path, comp));
            self.key = Some(key);
            self.result = None;
            self.saved = None;
            self.video = false;
            self.automation = false;
            self.gain = false;
            self.fades = false;
            self.empty = false;
            self.remove_chosen = false;
            self.rename = false;
            self.chosen = vec![false; tracks.len()];
            self.names = tracks.to_vec();
        }
        let a = self.avail.clone().unwrap();
        let r = &RATES[rate];
        let mut open_saved = false;
        let max_h = ui.ctx().content_rect().height() * 0.42;
        theme::card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().max_height(max_h).min_scrolled_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Save a prepared AAF").font(theme::semibold(14.0)).color(p.text));
                let what = if prepare::is_aaf(path) { "" } else { "This OMF is converted to AAF as it is saved. " };
                ui.label(RichText::new(format!("{what}Your original is never changed. Everything ticked is applied together and checked by reading the new file back.")).size(12.0).color(p.text_dim));
            });
            ui.add_space(8.0);
            let aaf_note = |r: &Result<usize, String>, one: &str, many: &str| match r {
                Ok(n) => format!("{} found", count(*n, one, many)),
                Err(e) => e.clone(),
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(14.0, 8.0);
                let tc_text = tc::frames_to_tc(tc_start, r);
                let tc_note = match &a.timecode {
                    Ok(()) => format!("{tc_text} at {} fps, as set above", r.label),
                    Err(e) => e.clone(),
                };
                option(ui, &mut self.set_tc, a.timecode.is_ok(), "Set start timecode", &tc_note);
                let snap_note = match &a.snap {
                    Ok(()) => format!("to the {} fps grid, using the gap in front of each clip", r.label),
                    Err(e) => e.clone(),
                };
                option(ui, &mut self.snap, a.snap.is_ok(), "Snap clips to nearest frame", &snap_note);
                let ok = |r: &Result<usize, String>| matches!(r, Ok(n) if *n > 0);
                option(ui, &mut self.video, ok(&a.video), "Remove video tracks", &aaf_note(&a.video, "video track", "video tracks"));
                option(ui, &mut self.empty, ok(&a.empty_tracks), "Remove empty tracks", &aaf_note(&a.empty_tracks, "empty track", "empty tracks"));
                let tr_note = |what: &str| match &a.tracks {
                    Ok(()) => what.to_string(),
                    Err(e) => e.clone(),
                };
                option(ui, &mut self.remove_chosen, a.tracks.is_ok(), "Remove chosen tracks", &tr_note("tick the tracks to remove in the timeline"));
                option(ui, &mut self.rename, a.tracks.is_ok(), "Apply track names", &tr_note("edit the names in the timeline track headers"));
                option(ui, &mut self.automation, ok(&a.automation), "Remove automation", &aaf_note(&a.automation, "track volume curve", "track volume curves"));
                option(ui, &mut self.gain, ok(&a.clip_gain), "Remove clip gain", &aaf_note(&a.clip_gain, "clip volume setting", "clip volume settings"));
                let fade_note = match &a.fades {
                    Ok(n) => format!("{} found; crossfades between touching clips stay", count(*n, "fade", "fades")),
                    Err(e) => e.clone(),
                };
                option(ui, &mut self.fades, ok(&a.fades), "Remove fades", &fade_note);
            });

            ui.add_space(10.0);
            let any = self.set_tc || self.snap || self.video || self.automation || self.gain || self.fades || self.empty || (self.remove_chosen && self.chosen.iter().any(|&c| c)) || self.rename;
            ui.horizontal(|ui| {
                let save = egui::Button::new(RichText::new("Save prepared AAF…").font(theme::semibold(13.0)).color(if any { p.on_accent } else { p.text_faint }))
                    .fill(if any { p.accent } else { p.btn })
                    .stroke(egui::Stroke::NONE);
                if ui.add_enabled(any, save).clicked() {
                    let d = save_dialog(path);
                    self.dialog.open(ui.ctx(), (path.to_path_buf(), comp, *r, tc_start), Kind::Save, d);
                }
                if ui.button("Close").clicked() {
                    self.open = false;
                }
                if self.saved.is_some() && theme::outline(ui, true, "Open the copy").clicked() {
                    open_saved = true;
                }
                match &self.result {
                    Some(Ok(m)) => {
                        ui.label(RichText::new(m).color(p.ok));
                    }
                    Some(Err(m)) => {
                        ui.label(RichText::new(m).color(p.err));
                    }
                    None => {}
                }
            });
            });
        });
        open_saved
    }

    /// Saves the prepared copy once the save dialog has closed. Called every frame.
    pub fn dialog_answer(&mut self) {
        if let Some(((path, comp, r, tc_start), paths)) = self.dialog.take() {
            self.save(&path, comp, &r, tc_start, paths[0].clone());
        }
    }

    fn save(&mut self, path: &Path, comp: MobId, r: &tc::Rate, tc_start: i64, out: PathBuf) {
        if out == path {
            self.result = Some(Err("Pick a different name: the original file is not overwritten.".into()));
            return;
        }
        let o = Options {
            timecode: self.set_tc.then_some(NewTimecode { start: tc_start, fps: r.nominal as u16, drop: r.drop }),
            snap_fps: self.snap.then_some(r.fps),
            remove_video: self.video,
            remove_automation: self.automation,
            remove_clip_gain: self.gain,
            remove_fades: self.fades,
            remove_empty_tracks: self.empty,
            remove_tracks: if self.remove_chosen { self.chosen.iter().enumerate().filter(|(_, &c)| c).map(|(i, _)| i).collect() } else { Vec::new() },
            track_names: self.rename.then(|| self.names.clone()),
        };
        match prepare::prepare_to_aaf(path, &out, comp, &o) {
            Ok(notes) => {
                let name = out.file_name().unwrap_or_default().to_string_lossy();
                let mut m = format!("Saved {name}.");
                if !notes.is_empty() {
                    let mut n = notes.join("; ");
                    if let Some(c) = n.get(0..1) {
                        n = c.to_uppercase() + &n[1..];
                    }
                    m += &format!(" {n}.");
                }
                self.result = Some(Ok(m));
                self.saved = Some(out);
            }
            Err(e) => {
                let mut m = e.to_string();
                if let Some(c) = m.get(0..1) {
                    m = c.to_uppercase() + &m[1..];
                }
                self.result = Some(Err(m));
                self.saved = None;
            }
        }
    }
}
