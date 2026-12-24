//! The About window: the app's name and version, and the licences of the fonts, libraries and
//! data built into it (from assets/THIRD-PARTY-NOTICES.txt, made by tools/make_notices.py).

use eframe::egui::{self, RichText};

use crate::theme;

const NOTICES: &str = include_str!("../assets/THIRD-PARTY-NOTICES.txt");

/// One "=== title" section of the notices file.
struct Section {
    title: &'static str,
    body: &'static str,
}

fn sections() -> (&'static str, Vec<Section>) {
    let mut parts = NOTICES.split("\n=== ");
    let intro = parts.next().unwrap_or("");
    let list = parts
        .map(|s| {
            let (title, body) = s.split_once('\n').unwrap_or((s, ""));
            Section { title: title.trim(), body: body.trim_end() }
        })
        .collect();
    (intro, list)
}

/// A heading short enough for one line: "a 1.0, b 2.0, c 3.0, d 4.0 (MIT)" becomes
/// "a 1.0, b 2.0 and 2 more (MIT)". The full list is shown when the section is opened.
fn short_title(title: &str) -> String {
    let (names, kind) = match title.rfind(" (") {
        Some(i) => (&title[..i], &title[i..]),
        None => (title, ""),
    };
    let parts: Vec<&str> = names.split(", ").collect();
    if parts.len() <= 3 {
        return title.to_string();
    }
    format!("{} and {} more{}", parts[..2].join(", "), parts.len() - 2, kind)
}

#[derive(Default)]
pub struct About {
    pub open: bool,
    filter: String,
}

impl About {
    pub fn ui(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let p = theme::pal(ctx);
        let screen = ctx.content_rect();
        let width = (screen.width() - 80.0).clamp(420.0, 720.0);
        let height = (screen.height() - 120.0).clamp(320.0, 640.0);
        let resp = egui::Modal::new(egui::Id::unique("about"))
            .frame(theme::card(p).inner_margin(22))
            .show(ctx, |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                ui.horizontal(|ui| {
                    crate::brand_mark(ui);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new("Timelines").font(theme::semibold(18.0)).color(p.text));
                        ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).size(12.0).color(p.text_dim));
                    });
                });
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new("View, play and prepare OMF and AAF files, and convert OMF to AAF.").size(13.0).color(p.text_dim)).wrap());
                ui.add_space(14.0);
                ui.label(RichText::new("Licences").font(theme::semibold(14.0)).color(p.text));
                ui.add_space(2.0);
                let (_, list) = sections();
                ui.add(egui::Label::new(
                    RichText::new(
                        "Timelines is built with open-source fonts, libraries and data. Their licences are passed on \
                         below. Click a name to read its licence.",
                    )
                    .size(12.5)
                    .color(p.text_dim),
                ).wrap());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Search").size(12.0).color(p.text_faint));
                    ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("font or library name").desired_width(220.0));
                });
                ui.add_space(6.0);
                let needle = self.filter.trim().to_lowercase();
                theme::card(p).fill(p.sunken).inner_margin(8).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(height - 230.0).auto_shrink([false, false]).show(ui, |ui| {
                        let mut shown = 0;
                        for s in list.iter().filter(|s| needle.is_empty() || s.title.to_lowercase().contains(&needle)) {
                            shown += 1;
                            egui::CollapsingHeader::new(RichText::new(short_title(s.title)).size(12.5).color(p.text)).id_salt(s.title).show(ui, |ui| {
                                if short_title(s.title) != s.title {
                                    ui.add(egui::Label::new(RichText::new(s.title).size(11.5).color(p.text)).wrap());
                                    ui.add_space(4.0);
                                }
                                ui.add(egui::Label::new(RichText::new(s.body).monospace().size(11.0).color(p.text_dim)).selectable(true).wrap());
                            });
                        }
                        if shown == 0 {
                            ui.label(RichText::new("Nothing matches that name.").size(12.0).color(p.text_faint));
                        }
                    });
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("The same text ships with the app, in its Licences folder.").size(11.5).color(p.text_faint));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| theme::primary(ui, "Close").clicked())
                        .inner
                })
                .inner
            });
        if resp.inner || resp.should_close() {
            self.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notices_have_sections() {
        let (intro, list) = super::sections();
        assert!(intro.starts_with("Timelines: third-party notices"));
        assert!(list.iter().any(|s| s.title == "Inter (font)"));
        assert!(list.iter().any(|s| s.title.contains("egui 0.38")));
        assert!(list.iter().all(|s| !s.body.trim().is_empty()));
    }
}
