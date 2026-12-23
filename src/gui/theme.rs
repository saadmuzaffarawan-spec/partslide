//! One colour (a deep green), white, near-black, and the fonts Windows already has.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, TextStyle, vec2};

pub const INK: Color32 = Color32::from_rgb(0x12, 0x1C, 0x18);
pub const SOFT: Color32 = Color32::from_rgb(0x4B, 0x5B, 0x54);
pub const LINE: Color32 = Color32::from_rgb(0xC3, 0xCE, 0xC9);
pub const PAPER: Color32 = Color32::WHITE;
pub const TINT: Color32 = Color32::from_rgb(0xE2, 0xF1, 0xEA);
pub const BLOCK: Color32 = Color32::from_rgb(0x9A, 0xD0, 0xB8);
pub const ACCENT: Color32 = Color32::from_rgb(0x0B, 0x6B, 0x4A);
pub const WARN: Color32 = Color32::from_rgb(0x9C, 0x2B, 0x12);

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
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
        s.text_styles.insert(TextStyle::Body, egui::FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Button, egui::FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Heading, egui::FontId::new(24.0, bold()));
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.slider_width = 360.0;
        let v = &mut s.visuals;
        v.override_text_color = Some(INK);
        v.panel_fill = PAPER;
        v.window_fill = PAPER;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.selection.bg_fill = BLOCK;
        v.selection.stroke = Stroke::new(1.0, INK);
        v.slider_trailing_fill = true;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(3);
            w.bg_stroke = Stroke::new(1.0, LINE);
            w.weak_bg_fill = PAPER;
        }
        v.widgets.hovered.weak_bg_fill = TINT;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.bg_stroke = Stroke::new(1.5, ACCENT);
    });
}
