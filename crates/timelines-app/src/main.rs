//! Timelines: a desktop app to view and play OMF and AAF files and convert OMFs to AAF.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod convert;
mod dialog;
#[cfg(target_os = "macos")]
mod mac_open;
mod opened;
mod player;
mod prep;
mod tc;
mod theme;
mod tools;
mod video;
mod viewer;
#[cfg(target_os = "windows")]
mod win_single;

use eframe::egui;
use std::path::PathBuf;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Viewer,
    Batch,
}

struct App {
    tab: Tab,
    viewer: viewer::Viewer,
    converter: convert::Converter,
    theme: egui::ThemePreference,
    about: about::About,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let theme = theme::setup(&cc.egui_ctx);
        // Files passed on the command line. This is how `open -a` hands files over on macOS, and
        // how Windows hands over files dropped on Timelines.exe (or a shortcut to it) or opened
        // with "Open with". Old macOS versions add a "-psn_..." argument when Finder launches the app.
        let args = launch_files();
        if cfg!(target_os = "windows") {
            // Other files from the same "Open with" may still be on their way from other launches.
            opened::push_gathered(args);
        } else {
            opened::push(args);
        }
        opened::set_context(&cc.egui_ctx);
        App {
            theme,
            about: about::About::default(),
            tab: Tab::Viewer,
            viewer: viewer::Viewer::new(),
            converter: convert::Converter::new(),
        }
    }

    /// Files handed over by the system (dropped on the app icon, Open With, command line):
    /// one file opens in the viewer, several go to Batch convert.
    fn open_handed_over(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        if paths.len() > 1 || paths.iter().any(|p| p.is_dir()) {
            self.converter.add(paths);
            self.tab = Tab::Batch;
        } else if let Some(p) = paths.first().filter(|p| viewer::Viewer::is_viewable(p)) {
            self.viewer.open(p, ctx);
            self.tab = Tab::Viewer;
        } else if let Some(p) = paths.first().filter(|p| viewer::Viewer::is_video(p)) {
            self.viewer.open_video(p, ctx);
            self.tab = Tab::Viewer;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        for group in opened::take() {
            self.open_handed_over(group, &ctx);
            if cfg!(target_os = "windows") {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            let several_omfs = dropped.iter().filter(|p| convert::is_omf(p) || p.is_dir()).count() > 1;
            if self.tab == Tab::Batch || several_omfs {
                self.converter.add(dropped);
                self.tab = Tab::Batch;
            } else if let Some(p) = dropped.iter().find(|p| viewer::Viewer::is_viewable(p)) {
                self.viewer.open(p, &ctx);
            } else if let Some(p) = dropped.iter().find(|p| viewer::Viewer::is_video(p)) {
                self.viewer.open_video(p, &ctx);
            }
        }

        let p = theme::pal(&ctx);
        // On macOS the window has no title bar: the traffic lights sit over the left of this
        // header, which is also the handle for moving the window.
        let left = if cfg!(target_os = "macos") { 84 } else { 16 };
        egui::Panel::top("header")
            .frame(egui::Frame::new().fill(p.surface).stroke(egui::Stroke::new(1.0, p.border)).inner_margin(egui::Margin { left, right: 16, top: 10, bottom: 10 }))
            .show(root, |ui| {
                let drag = ui.interact(ui.max_rect().expand2(egui::vec2(left as f32, 10.0)), ui.scope_id().with("window_drag"), egui::Sense::click_and_drag());
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }
                ui.horizontal(|ui| {
                    brand_mark(ui);
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(egui::RichText::new("Timelines").font(theme::semibold(15.0)).color(p.text));
                        ui.label(egui::RichText::new("Viewer, player and converter").size(11.0).color(p.text_faint));
                    });
                    ui.add_space(18.0);
                    theme::segmented(ui, &mut self.tab, &[(Tab::Viewer, "Viewer and player"), (Tab::Batch, "Batch convert")], egui::FontId::proportional(13.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::ghost(ui, true, "About").on_hover_text("Version and licences").clicked() {
                            self.about.open = true;
                        }
                        ui.add_space(10.0);
                        let opts = [
                            (egui::ThemePreference::System, "Auto"),
                            (egui::ThemePreference::Light, "Light"),
                            (egui::ThemePreference::Dark, "Dark"),
                        ];
                        if theme::segmented(ui, &mut self.theme, &opts, egui::FontId::proportional(12.0)) {
                            ctx.set_theme(self.theme);
                            theme::save_pref(self.theme);
                        }
                        ui.label(egui::RichText::new("Appearance").size(12.0).color(p.text_faint));
                    });
                });
            });
        match self.tab {
            Tab::Viewer => self.viewer.ui(root),
            Tab::Batch => self.converter.ui(root),
        }
        self.about.ui(&ctx);
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let r = ctx.content_rect();
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            let pal = theme::pal(&ctx);
            p.rect_filled(r, 0.0, pal.bg.gamma_multiply(0.88));
            dashed_rect(&p, r.shrink(14.0), pal.accent);
            let msg = if self.tab == Tab::Batch { "Drop OMF files or folders to convert" } else { "Drop an .omf or .aaf file to view it, or a video to add it" };
            p.text(r.center() - egui::vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, msg, theme::semibold(22.0), pal.text);
            if self.tab != Tab::Batch {
                p.text(r.center() + egui::vec2(0.0, 18.0), egui::Align2::CENTER_CENTER, "Several OMFs at once go to Batch convert", egui::FontId::proportional(13.5), pal.text_dim);
            }
        }
    }
}

/// The app's mark: a rounded accent square with a small waveform.
pub fn brand_mark(ui: &mut egui::Ui) {
    let p = theme::pal(ui.ctx());
    let (r, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(r, 8.0, p.accent);
    let bars = [0.35, 0.7, 1.0, 0.55, 0.85, 0.4];
    let w = 2.6;
    let gap = 1.6;
    let total = bars.len() as f32 * w + (bars.len() - 1) as f32 * gap;
    let mut x = r.center().x - total / 2.0;
    for b in bars {
        let h = 16.0 * b;
        painter.rect_filled(egui::Rect::from_center_size(egui::pos2(x + w / 2.0, r.center().y), egui::vec2(w, h)), 1.3, p.on_accent);
        x += w + gap;
    }
}

pub fn dashed_rect(p: &egui::Painter, r: egui::Rect, c: egui::Color32) {
    let st = egui::Stroke::new(2.5, c);
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for w in pts.windows(2) {
        p.extend(egui::Shape::dashed_line(&[w[0], w[1]], st, 10.0, 7.0));
    }
}

fn launch_files() -> Vec<PathBuf> {
    std::env::args_os().skip(1).filter(|a| !a.to_string_lossy().starts_with("-psn")).map(PathBuf::from).collect()
}

fn main() -> eframe::Result<()> {
    #[cfg(target_os = "macos")]
    mac_open::install();
    // Windows: if Timelines is already open, give it these files and quit.
    #[cfg(target_os = "windows")]
    if win_single::hand_over_or_listen(&launch_files()) {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Timelines")
            // macOS: keep the window title (Mission Control, the Window menu) but hide the
            // title bar, letting the content run underneath the traffic lights.
            .with_title_shown(false)
            .with_titlebar_shown(false)
            .with_fullsize_content_view(true)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([860.0, 540.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("Timelines", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
