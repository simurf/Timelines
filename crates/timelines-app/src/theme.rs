//! Look and feel: fonts, the light and dark colour palettes, the Auto/Light/Dark setting
//! (saved between runs) and a few shared widgets (segmented controls, pills, cards).

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect, Response,
    RichText, Sense, Shadow, Stroke, StrokeKind, TextStyle, Theme, ThemePreference, Vec2,
};
use std::path::PathBuf;
use std::sync::Arc;

/// Every colour the app draws with, for one theme.
pub struct Pal {
    pub dark: bool,
    /// Window background, behind the cards.
    pub bg: Color32,
    /// Cards, header, track heads.
    pub surface: Color32,
    /// Insets: timecode display, ruler, text fields.
    pub sunken: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    /// Text and icons drawn on the accent colour.
    pub on_accent: Color32,
    pub accent_soft: Color32,
    pub btn: Color32,
    pub btn_hover: Color32,
    pub btn_active: Color32,
    pub lane_a: Color32,
    pub lane_b: Color32,
    pub mute: Color32,
    pub solo: Color32,
    pub pan: Color32,
    pub ok: Color32,
    pub err: Color32,
    pub meter_bg: Color32,
}

pub const DARK: Pal = Pal {
    dark: true,
    bg: Color32::from_rgb(0x0e, 0x10, 0x14),
    surface: Color32::from_rgb(0x17, 0x1a, 0x20),
    sunken: Color32::from_rgb(0x0a, 0x0c, 0x0f),
    border: Color32::from_rgb(0x26, 0x2a, 0x33),
    border_strong: Color32::from_rgb(0x34, 0x3a, 0x45),
    text: Color32::from_rgb(0xe9, 0xeb, 0xef),
    text_dim: Color32::from_rgb(0x9a, 0xa2, 0xb0),
    text_faint: Color32::from_rgb(0x67, 0x6f, 0x7c),
    accent: Color32::from_rgb(0xff, 0x9f, 0x1c),
    on_accent: Color32::from_rgb(0x1f, 0x13, 0x00),
    accent_soft: Color32::from_rgba_premultiplied(0x33, 0x20, 0x06, 0x33),
    btn: Color32::from_rgb(0x22, 0x26, 0x2e),
    btn_hover: Color32::from_rgb(0x2b, 0x30, 0x3a),
    btn_active: Color32::from_rgb(0x33, 0x39, 0x45),
    lane_a: Color32::from_rgb(0x13, 0x16, 0x1b),
    lane_b: Color32::from_rgb(0x16, 0x19, 0x1f),
    mute: Color32::from_rgb(0xef, 0x5b, 0x52),
    solo: Color32::from_rgb(0xf5, 0xc5, 0x2c),
    pan: Color32::from_rgb(0x4f, 0xd6, 0xc8),
    ok: Color32::from_rgb(0x4c, 0xc7, 0x7a),
    err: Color32::from_rgb(0xff, 0x6b, 0x61),
    meter_bg: Color32::from_rgb(0x0a, 0x0c, 0x0f),
};

pub const LIGHT: Pal = Pal {
    dark: false,
    bg: Color32::from_rgb(0xf2, 0xf3, 0xf6),
    surface: Color32::from_rgb(0xff, 0xff, 0xff),
    sunken: Color32::from_rgb(0xf4, 0xf5, 0xf8),
    border: Color32::from_rgb(0xe2, 0xe5, 0xeb),
    border_strong: Color32::from_rgb(0xcf, 0xd4, 0xdc),
    text: Color32::from_rgb(0x16, 0x19, 0x1f),
    text_dim: Color32::from_rgb(0x5b, 0x63, 0x70),
    text_faint: Color32::from_rgb(0x91, 0x98, 0xa4),
    // Dark enough for white text at 4.5:1.
    accent: Color32::from_rgb(0xc0, 0x53, 0x00),
    on_accent: Color32::WHITE,
    accent_soft: Color32::from_rgb(0xfd, 0xee, 0xdf),
    btn: Color32::from_rgb(0xf1, 0xf2, 0xf5),
    btn_hover: Color32::from_rgb(0xe7, 0xe9, 0xee),
    btn_active: Color32::from_rgb(0xdc, 0xdf, 0xe6),
    lane_a: Color32::from_rgb(0xff, 0xff, 0xff),
    lane_b: Color32::from_rgb(0xfa, 0xfb, 0xfc),
    mute: Color32::from_rgb(0xdf, 0x3b, 0x32),
    solo: Color32::from_rgb(0xe9, 0xb1, 0x00),
    pan: Color32::from_rgb(0x00, 0x8f, 0x80),
    ok: Color32::from_rgb(0x1f, 0x9d, 0x55),
    err: Color32::from_rgb(0xd9, 0x36, 0x2b),
    meter_bg: Color32::from_rgb(0xe9, 0xeb, 0xef),
};

/// The palette for the theme the window is showing now.
pub fn pal(ctx: &egui::Context) -> &'static Pal {
    if ctx.theme() == Theme::Dark { &DARK } else { &LIGHT }
}

/// An HSL colour (h in degrees, s and l from 0 to 1).
pub fn hsl(h: f32, s: f32, l: f32) -> Color32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let f = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

/// Colours for one track's clips.
pub struct TrackColors {
    /// The strip at the left of the track head.
    pub tag: Color32,
    pub fill: Color32,
    pub edge: Color32,
    pub wave: Color32,
    pub name: Color32,
}

pub fn track_colors(p: &Pal, i: usize) -> TrackColors {
    let h = (210.0 + i as f32 * 47.0) % 360.0;
    if p.dark {
        TrackColors { tag: hsl(h, 0.65, 0.60), fill: hsl(h, 0.32, 0.22), edge: hsl(h, 0.45, 0.42), wave: hsl(h, 0.75, 0.72), name: hsl(h, 0.40, 0.90) }
    } else {
        TrackColors { tag: hsl(h, 0.62, 0.55), fill: hsl(h, 0.75, 0.93), edge: hsl(h, 0.50, 0.72), wave: hsl(h, 0.55, 0.42), name: hsl(h, 0.45, 0.22) }
    }
}

pub const SEMIBOLD: &str = "semibold";

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Inter for text, JetBrains Mono for timecode and numbers (both under the SIL Open Font Licence).
pub fn install_fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let add = |f: &mut FontDefinitions, name: &str, data: &'static [u8]| {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
    };
    add(&mut f, "inter", include_bytes!("../assets/fonts/Inter-Regular.ttf"));
    add(&mut f, "inter-semibold", include_bytes!("../assets/fonts/Inter-SemiBold.ttf"));
    add(&mut f, "jbmono", include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"));
    let fallback_p = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let fallback_m = f.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let mut prop = vec!["inter".to_string()];
    prop.extend(fallback_p.iter().cloned());
    let mut semi = vec!["inter-semibold".to_string()];
    semi.extend(fallback_p.iter().cloned());
    let mut mono = vec!["jbmono".to_string()];
    mono.extend(fallback_m.iter().cloned());
    f.families.insert(FontFamily::Proportional, prop);
    f.families.insert(FontFamily::Monospace, mono);
    f.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);
    ctx.set_fonts(f);
}

fn widget(w: &mut egui::style::WidgetVisuals, fill: Color32, stroke: Color32, text: Color32) {
    w.bg_fill = fill;
    w.weak_bg_fill = fill;
    w.bg_stroke = Stroke::new(1.0, stroke);
    w.fg_stroke = Stroke::new(1.0, text);
    w.corner_radius = CornerRadius::same(7);
    w.expansion = 0.0;
}

fn style_for(base: &egui::Style, p: &Pal) -> egui::Style {
    let mut s = base.clone();
    s.text_styles = [
        (TextStyle::Small, FontId::proportional(11.5)),
        (TextStyle::Body, FontId::proportional(13.5)),
        (TextStyle::Button, FontId::proportional(13.0)),
        (TextStyle::Heading, semibold(19.0)),
        (TextStyle::Monospace, FontId::monospace(12.5)),
    ]
    .into();
    s.spacing.item_spacing = Vec2::new(8.0, 6.0);
    s.spacing.button_padding = Vec2::new(11.0, 5.0);
    s.spacing.interact_size = Vec2::new(28.0, 28.0);
    s.spacing.window_margin = Margin::same(16);
    s.spacing.menu_margin = Margin::same(6);
    s.spacing.combo_height = 300.0;

    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(9);
    v.window_shadow = Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(if p.dark { 110 } else { 38 }) };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(if p.dark { 100 } else { 30 }) };
    v.extreme_bg_color = p.sunken;
    v.text_edit_bg_color = Some(p.sunken);
    v.faint_bg_color = p.lane_b;
    v.override_text_color = None;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.err;
    v.warn_fg_color = p.accent;
    v.selection.bg_fill = if p.dark { p.accent.gamma_multiply(0.45) } else { p.accent_soft };
    v.selection.stroke = Stroke::new(1.0, p.accent);
    widget(&mut v.widgets.noninteractive, p.surface, p.border, p.text);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    widget(&mut v.widgets.inactive, p.btn, p.border, p.text);
    widget(&mut v.widgets.hovered, p.btn_hover, p.border_strong, p.text);
    widget(&mut v.widgets.active, p.btn_active, p.border_strong, p.text);
    widget(&mut v.widgets.open, p.btn_hover, p.border_strong, p.text);
    v.weak_text_color = Some(p.text_dim);
    s.visuals = v;
    s
}

/// Sets up fonts and both themes, and applies the saved Auto/Light/Dark choice.
pub fn setup(ctx: &egui::Context) -> ThemePreference {
    install_fonts(ctx);
    let base = ctx.global_style();
    ctx.set_style_of(Theme::Dark, style_for(&base, &DARK));
    ctx.set_style_of(Theme::Light, style_for(&base, &LIGHT));
    let pref = load_pref();
    ctx.set_theme(pref);
    pref
}

fn settings_path() -> Option<PathBuf> {
    // Windows: %APPDATA%\Timelines\settings.txt (HOME is usually not set there).
    if cfg!(target_os = "windows") {
        return std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Timelines").join("settings.txt"));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Timelines/settings.txt")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or(home.join(".config")).join("timelines/settings.txt")
    })
}

/// Settings saved before the app was renamed from "OMF to AAF".
fn old_settings() -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    if !cfg!(target_os = "macos") {
        return None;
    }
    std::fs::read_to_string(home.join("Library/Application Support/OMF to AAF/settings.txt")).ok()
}

fn load_pref() -> ThemePreference {
    if let Ok(t) = std::env::var("TIMELINES_THEME") {
        return parse_pref(&t);
    }
    settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .or_else(old_settings)
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("theme=").map(parse_pref)))
        .unwrap_or(ThemePreference::System)
}

fn parse_pref(s: &str) -> ThemePreference {
    match s.trim() {
        "light" => ThemePreference::Light,
        "dark" => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

pub fn save_pref(p: ThemePreference) {
    let Some(path) = settings_path() else { return };
    let v = match p {
        ThemePreference::Light => "light",
        ThemePreference::Dark => "dark",
        ThemePreference::System => "auto",
    };
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(path, format!("theme={v}\n"));
}

// ------------------------------------------------------------------ shared widgets

/// A rounded card on the surface colour.
pub fn card(p: &Pal) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(16, 12))
        .shadow(Shadow { offset: [0, 1], blur: 3, spread: 0, color: Color32::from_black_alpha(if p.dark { 40 } else { 10 }) })
}

/// A row of options in one rounded track, with the chosen one raised. Returns true if changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)], font: FontId) -> bool {
    let p = pal(ui.ctx());
    let pad = 3.0;
    let h = 28.0;
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, l)| ui.fonts_mut(|f| f.layout_no_wrap(l.to_string(), font.clone(), p.text).size().x) + 22.0)
        .collect();
    let total = widths.iter().sum::<f32>() + pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, h), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    painter.rect_filled(rect, 8.0, if p.dark { p.sunken } else { p.btn_active.gamma_multiply(0.55) });
    let mut x = rect.left() + pad;
    let mut changed = false;
    for (i, (v, label)) in options.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.top() + pad), Vec2::new(widths[i], h - pad * 2.0));
        let resp = ui.interact(r, ui.scope_id().with(("seg", label)), Sense::click());
        let on = *value == *v;
        if on {
            painter.rect_filled(r, 6.0, if p.dark { p.btn_active } else { p.surface });
            if !p.dark {
                painter.rect_stroke(r, 6.0, Stroke::new(1.0, p.border), StrokeKind::Inside);
            }
        } else if resp.hovered() {
            painter.rect_filled(r, 6.0, if p.dark { p.btn } else { p.btn_hover.gamma_multiply(0.6) });
        }
        if resp.has_focus() {
            painter.rect_stroke(r, 6.0, Stroke::new(2.0, p.accent), StrokeKind::Inside);
        }
        let col = if on { p.text } else { p.text_dim };
        let f = if on { FontId::new(font.size, FontFamily::Name(SEMIBOLD.into())) } else { font.clone() };
        painter.text(r.center(), Align2::CENTER_CENTER, *label, f, col);
        if resp.clicked() && !on {
            *value = *v;
            changed = true;
        }
        x += widths[i];
    }
    changed
}

/// The main call to action: filled with the accent colour.
pub fn primary(ui: &mut egui::Ui, text: &str) -> Response {
    let p = pal(ui.ctx());
    ui.add(
        egui::Button::new(RichText::new(text).font(semibold(13.0)).color(p.on_accent))
            .fill(p.accent)
            .stroke(Stroke::NONE)
            .corner_radius(7.0),
    )
}

/// A secondary button with an accent outline (for the "next step" action).
pub fn outline(ui: &mut egui::Ui, enabled: bool, text: &str) -> Response {
    let p = pal(ui.ctx());
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).font(semibold(13.0)).color(p.accent)).fill(p.surface).stroke(Stroke::new(1.2, p.accent)),
    )
}

/// A quiet button: no fill until hovered.
pub fn ghost(ui: &mut egui::Ui, enabled: bool, text: &str) -> Response {
    ui.add_enabled(enabled, egui::Button::new(text).frame_when_inactive(false))
}

/// A small rounded label with a tinted background.
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> Response {
    let p = pal(ui.ctx());
    let font = semibold(11.0);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, color));
    let size = g.size() + Vec2::new(16.0, 6.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::hover());
    let bg = if p.dark { color.gamma_multiply(0.18) } else { color.gamma_multiply(0.12) };
    ui.painter().rect_filled(r, 9.0, bg);
    ui.painter().galley(r.center() - g.size() / 2.0, g, color);
    resp
}

/// A keyboard key, for the hints in the status bar.
pub fn kbd(ui: &mut egui::Ui, key: &str) {
    let p = pal(ui.ctx());
    let g = ui.fonts_mut(|f| f.layout_no_wrap(key.to_string(), FontId::monospace(10.5), p.text_dim));
    let (r, _) = ui.allocate_exact_size(g.size() + Vec2::new(10.0, 4.0), Sense::hover());
    ui.painter().rect_filled(r, 4.0, p.surface);
    ui.painter().rect_stroke(r, 4.0, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    ui.painter().galley(r.center() - g.size() / 2.0, g, p.text_dim);
}

/// A thin vertical divider inside a horizontal layout.
pub fn vsep(ui: &mut egui::Ui, h: f32) {
    let p = pal(ui.ctx());
    let (r, _) = ui.allocate_exact_size(Vec2::new(9.0, h), Sense::hover());
    ui.painter().line_segment([Pos2::new(r.center().x, r.top()), Pos2::new(r.center().x, r.bottom())], Stroke::new(1.0, p.border));
}
