//! One dark theme for macOS and Windows. Dark because the shared screen is the content and the chrome should recede.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

pub const STAGE: Color32 = Color32::from_rgb(11, 12, 14);
pub const PANEL: Color32 = Color32::from_rgb(22, 24, 28);
pub const RAISED: Color32 = Color32::from_rgb(34, 37, 43);
pub const HOVER: Color32 = Color32::from_rgb(45, 49, 57);
pub const LINE: Color32 = Color32::from_rgb(48, 52, 60);
pub const TEXT: Color32 = Color32::from_rgb(232, 234, 238);
pub const MUTED_TEXT: Color32 = Color32::from_rgb(158, 164, 175);
/// The one accent: primary actions, focus, and "this is on".
pub const ACCENT: Color32 = Color32::from_rgb(34, 122, 108);
pub const LIVE: Color32 = Color32::from_rgb(64, 201, 159);
pub const WARN: Color32 = Color32::from_rgb(235, 178, 82);
pub const DANGER: Color32 = Color32::from_rgb(240, 112, 104);
pub const DANGER_FILL: Color32 = Color32::from_rgb(166, 52, 52);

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
        v.extreme_bg_color = STAGE; // text fields
        v.weak_text_color = Some(MUTED_TEXT);
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.text_cursor.stroke = Stroke::new(2.0, LIVE);
        v.hyperlink_color = LIVE;
        let radius = CornerRadius::same(5);
        for (w, fill, edge) in [
            (&mut v.widgets.noninteractive, PANEL, LINE),
            (&mut v.widgets.inactive, RAISED, Color32::TRANSPARENT),
            (&mut v.widgets.hovered, HOVER, MUTED_TEXT),
            (&mut v.widgets.active, HOVER, LIVE),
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

/// A button that stands out: `fill` is `ACCENT` for the main action, `DANGER_FILL` for leaving.
pub fn filled(text: &str, fill: Color32) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(fill)
}
