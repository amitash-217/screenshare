//! One midnight theme for macOS and Windows: the shared screen is the content and everything else floats on it.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

// The palette is midnight blue #1b2330, teal #2a9d8f, gold #e9c46a, terracotta #c96044 and cream #e8e0d0; the rest are tints.
pub const STAGE: Color32 = Color32::from_rgb(27, 35, 48);
/// Text and glyphs on the light controls.
pub const INK: Color32 = Color32::from_rgb(16, 20, 28);
pub const PANEL: Color32 = Color32::from_rgb(20, 26, 36);
pub const RAISED: Color32 = Color32::from_rgb(38, 49, 66);
pub const HOVER: Color32 = Color32::from_rgb(55, 70, 92);
pub const LINE: Color32 = Color32::from_rgb(82, 102, 130);
pub const SAGE: Color32 = Color32::from_rgb(42, 157, 143);
pub const AMBER: Color32 = Color32::from_rgb(233, 196, 106);
pub const BROWN: Color32 = Color32::from_rgb(201, 96, 68);
/// Buttons: round call controls and Join.
pub const CONTROL: Color32 = Color32::from_rgb(232, 224, 208);
pub const TEXT: Color32 = Color32::from_rgb(244, 241, 234);
pub const MUTED_TEXT: Color32 = Color32::from_rgb(176, 188, 204);
pub const WARN: Color32 = Color32::from_rgb(233, 196, 106);
/// Alerts keep their red, so leaving, a muted microphone and errors stand out from the palette.
pub const RED: Color32 = Color32::from_rgb(196, 52, 58);
/// Red glyphs on a light control.
pub const RED_INK: Color32 = Color32::from_rgb(142, 20, 28);
pub const DANGER: Color32 = Color32::from_rgb(255, 205, 205);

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
