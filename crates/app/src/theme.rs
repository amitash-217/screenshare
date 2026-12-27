//! One sage theme for macOS and Windows: the shared screen is the content and everything else floats on it.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

// The palette is #040303, #3a4e48, #6a7b76, #8b9d83 and #beb0a7; the rest are tints of those.
pub const STAGE: Color32 = Color32::from_rgb(58, 78, 72);
/// Text and glyphs on the light controls.
pub const INK: Color32 = Color32::from_rgb(4, 3, 3);
pub const PANEL: Color32 = Color32::from_rgb(31, 41, 38);
pub const RAISED: Color32 = Color32::from_rgb(44, 59, 54);
pub const HOVER: Color32 = Color32::from_rgb(82, 101, 95);
pub const LINE: Color32 = Color32::from_rgb(106, 123, 118);
pub const SAGE: Color32 = Color32::from_rgb(139, 157, 131);
/// Buttons: round call controls and Join.
pub const CONTROL: Color32 = Color32::from_rgb(190, 176, 167);
pub const TEXT: Color32 = Color32::from_rgb(244, 241, 238);
pub const MUTED_TEXT: Color32 = Color32::from_rgb(214, 205, 198);
pub const WARN: Color32 = Color32::from_rgb(255, 204, 120);
/// Alerts keep their red, so leaving, a muted microphone and errors stand out from the palette.
pub const RED: Color32 = Color32::from_rgb(196, 52, 58);
/// Red glyphs on a light control.
pub const RED_INK: Color32 = Color32::from_rgb(142, 20, 28);
pub const DANGER: Color32 = Color32::from_rgb(255, 178, 180);

/// The platform's own interface font; egui's built-in one stays as the fallback for missing glyphs.
fn system_font() -> Option<Vec<u8>> {
    let paths: &[&str] = if cfg!(target_os = "macos") { &["/System/Library/Fonts/SFNS.ttf"] }
        else if cfg!(windows) { &["C:\\Windows\\Fonts\\segoeui.ttf"] }
        else { &[] };
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    if let Some(bytes) = system_font() {
        fonts.font_data.insert("system".into(), std::sync::Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "system".into());
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark)); // title bar
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::proportional(22.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ].into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 8.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.combo_width = 240.0;
        s.animation_time = 0.18;

        let v = &mut s.visuals;
        v.override_text_color = None;
        v.panel_fill = PANEL;
        v.window_fill = RAISED;
        v.extreme_bg_color = RAISED; // text fields
        v.weak_text_color = Some(MUTED_TEXT);
        v.selection.bg_fill = LINE;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.text_cursor.stroke = Stroke::new(2.0, TEXT);
        v.hyperlink_color = TEXT;
        let radius = CornerRadius::same(5);
        for (w, fill, edge) in [
            (&mut v.widgets.noninteractive, PANEL, LINE),
            (&mut v.widgets.inactive, RAISED, Color32::TRANSPARENT),
            (&mut v.widgets.hovered, HOVER, MUTED_TEXT),
            (&mut v.widgets.active, HOVER, TEXT),
            (&mut v.widgets.open, HOVER, LINE),
        ] {
            w.bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, edge);
            w.weak_bg_fill = fill;
            w.fg_stroke = Stroke::new(1.0, TEXT);
            w.corner_radius = radius;
            w.expansion = 0.0;
        }
        v.widgets.inactive.bg_fill = LINE; // checkbox boxes, visible on the panel
    });
}

/// A see-through tint of the theme, for what floats over a picture.
pub fn shade(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(INK.r(), INK.g(), INK.b(), alpha)
}

/// The main action.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(INK)).fill(CONTROL)
}
