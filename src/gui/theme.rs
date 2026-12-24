//! One green in a few shades, white, near-black, and one warning colour. Sizes follow the Windows
//! type ramp, distances a 4-8-16-24-32 scale. Fonts are the ones Windows already has.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke, TextStyle, Ui, vec2,
};

pub const DEEP: Color32 = Color32::from_rgb(0x08, 0x33, 0x25);
pub const DEEP_LINE: Color32 = Color32::from_rgb(0x1C, 0x4F, 0x3C);
pub const ON_DEEP: Color32 = Color32::from_rgb(0xB9, 0xD8, 0xCA);
pub const INK: Color32 = Color32::from_rgb(0x10, 0x20, 0x1A);
pub const SOFT: Color32 = Color32::from_rgb(0x4A, 0x5D, 0x55);
pub const LINE: Color32 = Color32::from_rgb(0xCF, 0xDA, 0xD5);
pub const PAPER: Color32 = Color32::WHITE;
pub const PAGE: Color32 = Color32::from_rgb(0xF4, 0xF8, 0xF6);
pub const FREE: Color32 = Color32::from_rgb(0xDC, 0xEE, 0xE5);
pub const USED: Color32 = Color32::from_rgb(0x8F, 0xC9, 0xAE);
pub const FIXED: Color32 = Color32::from_rgb(0xD5, 0xDC, 0xD9);
pub const ACCENT: Color32 = Color32::from_rgb(0x0B, 0x6B, 0x4A);
pub const WARN: Color32 = Color32::from_rgb(0x9F, 0x2D, 0x12);
pub const WARN_TINT: Color32 = Color32::from_rgb(0xFB, 0xEC, 0xE6);
/// Used space on a drive that is nearly full.
pub const FULL: Color32 = Color32::from_rgb(0xE5, 0x9A, 0x82);

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, bold()))
}

/// Secondary text.
pub fn soft(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(13.0).color(SOFT));
}

/// The one main action of a screen, or its quieter neighbour.
pub fn button(ui: &mut Ui, enabled: bool, main: bool, text: &str) -> egui::Response {
    let (fill, color) = match (main, enabled) {
        (true, true) => (ACCENT, PAPER),
        (true, false) => (LINE, SOFT),
        (false, _) => (PAPER, INK),
    };
    let button =
        egui::Button::new(strong(text, 15.0).color(color)).fill(fill).min_size(vec2(0.0, 40.0)).corner_radius(4);
    ui.add_enabled(enabled, button)
}

/// A box with a message. Errors carry a word as well, not only a colour.
pub fn notice(ui: &mut Ui, bad: bool, title: &str, text: &str) {
    let (fill, color) = if bad { (WARN_TINT, WARN) } else { (FREE, ACCENT) };
    egui::Frame::new().fill(fill).corner_radius(4).inner_margin(16).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(strong(title, 15.0).color(color));
        if !text.is_empty() {
            ui.label(text);
        }
    });
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let dir = partslide::win::fonts_dir();
    for (family, file) in [(FontFamily::Proportional, "segoeui.ttf"), (bold(), "seguisb.ttf")] {
        let mut list = fallback.clone();
        if let Ok(data) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(file.into(), FontData::from_owned(data).into());
            list.insert(0, file.into());
        }
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Light);
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(16.0, 8.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.icon_width = 20.0;
        let v = &mut s.visuals;
        v.override_text_color = Some(INK);
        v.panel_fill = PAGE;
        v.window_fill = PAPER;
        v.extreme_bg_color = PAPER;
        v.window_corner_radius = CornerRadius::same(8);
        v.window_stroke = Stroke::new(1.0, LINE);
        v.selection.bg_fill = USED;
        v.selection.stroke = Stroke::new(1.5, ACCENT);
        v.slider_trailing_fill = true;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(4);
            w.bg_stroke = Stroke::new(1.0, LINE);
            w.weak_bg_fill = PAPER;
            w.fg_stroke = Stroke::new(1.5, ACCENT);
        }
        v.widgets.inactive.bg_fill = LINE;
        v.widgets.hovered.weak_bg_fill = FREE;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.bg_stroke = Stroke::new(2.0, ACCENT);
    });
}
