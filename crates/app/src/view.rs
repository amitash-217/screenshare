//! The two screens: joining, and the call (with its full-screen view of the shared picture).
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use client::audio::device;
use client::session::{Cmd, State};
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Layout, RichText, Stroke, ViewportCommand};
use egui_phosphor::regular as icon;

use crate::theme::{self, ACCENT, DANGER, DANGER_FILL, LIVE, MUTED_TEXT, PANEL, RAISED, STAGE, TEXT, WARN};
use crate::{save_settings, App};

const DEFAULT_DEVICE: &str = "System default";
/// In full screen the controls appear when the pointer is in this area at the bottom centre.
const REVEAL: egui::Vec2 = egui::vec2(480.0, 120.0);

#[derive(Default)]
pub struct ViewState {
    full_screen: bool,
    /// The system reported the window as full screen; if that stops, the user left it outside the app.
    os_full_screen: bool,
    audio_open: bool,
    details_open: bool,
}

#[derive(Default)]
struct Actions { mute: bool, share: bool, full_screen: bool, leave: bool }

fn device_combo(ui: &mut egui::Ui, id: &str, choice: &mut Option<String>, names: &[String], width: f32) {
    let shown = choice.clone().unwrap_or_else(|| DEFAULT_DEVICE.into());
    egui::ComboBox::from_id_salt(id).width(width).truncate().selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(choice, None, DEFAULT_DEVICE);
        for n in names { ui.selectable_value(choice, Some(n.clone()), n); }
    });
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).small().color(MUTED_TEXT));
}

/// An icon-only button. `name` is its tooltip and what a screen reader says.
fn icon_button(ui: &mut egui::Ui, glyph: &str, name: &str, fill: Option<Color32>, ink: Option<Color32>, enabled: bool) -> bool {
    let mut text = RichText::new(glyph).size(20.0);
    if let Some(c) = ink.or(fill.map(|_| Color32::WHITE)) { text = text.color(c); }
    let mut button = egui::Button::new(text).min_size(egui::vec2(48.0, 36.0));
    if let Some(f) = fill { button = button.fill(f); }
    let r = ui.add_enabled(enabled, button);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    r.on_hover_text(name).clicked()
}

fn icon_toggle(ui: &mut egui::Ui, on: &mut bool, glyph: &str, name: &str) {
    let mut button = egui::Button::new(RichText::new(glyph).size(20.0)).min_size(egui::vec2(48.0, 36.0));
    if *on { button = button.fill(ACCENT); }
    let r = ui.add(button);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, *on, name));
    if r.on_hover_text(name).clicked() { *on = !*on; }
}

/// Mute, share and full screen: the same buttons in the bar and over the full-screen picture.
fn call_buttons(ui: &mut egui::Ui, st: &State, has_picture: bool, full_screen: bool, act: &mut Actions) {
    act.mute |= if st.muted { icon_button(ui, icon::MICROPHONE_SLASH, "Microphone is off. Unmute", None, Some(DANGER), true) }
        else { icon_button(ui, icon::MICROPHONE, "Microphone is on. Mute", None, None, true) };
    act.share |= if st.sharing { icon_button(ui, icon::STOP, "Stop sharing", None, Some(DANGER), st.connected) }
        else { icon_button(ui, icon::MONITOR_ARROW_UP, "Share screen", Some(ACCENT), None, st.connected) };
    if has_picture || full_screen {
        let (glyph, name) = if full_screen { (icon::CORNERS_IN, "Exit full screen (Esc)") } else { (icon::CORNERS_OUT, "Full screen (F or double-click)") };
        act.full_screen |= icon_button(ui, glyph, name, None, None, true);
    }
}

fn reveals_controls(pointer: egui::Pos2, screen: egui::Rect) -> bool {
    pointer.y > screen.bottom() - REVEAL.y && (pointer.x - screen.center().x).abs() < REVEAL.x / 2.0
}

/// The picture, as large as fits, centred. Returns true when double-clicked.
fn picture(ui: &mut egui::Ui, texture: &egui::TextureHandle) -> bool {
    let area = ui.available_rect_before_wrap();
    let size = texture.size_vec2();
    let k = (area.width() / size.x).min(area.height() / size.y).max(0.01);
    let rect = egui::Rect::from_center_size(area.center(), size * k);
    ui.painter().image(texture.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    ui.allocate_rect(area, egui::Sense::click()).double_clicked()
}

fn centred_message(ui: &mut egui::Ui, title: &str, detail: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.5 - 40.0).max(0.0));
        ui.label(RichText::new(title).heading().color(TEXT));
        ui.label(RichText::new(detail).color(MUTED_TEXT));
    });
}

impl App {
    pub(crate) fn join_screen(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        if std::mem::take(&mut self.view).full_screen { ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false)); }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(STAGE)).show(root, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                const WIDTH: f32 = 380.0;
                ui.add_space(((ui.available_height() - 640.0) * 0.5).max(16.0));
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - WIDTH - 56.0) * 0.5).max(0.0));
                    egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(12)).inner_margin(24).show(ui, |ui| {
                        ui.set_width(WIDTH);
                        ui.vertical(|ui| self.join_form(ui, &ctx, WIDTH));
                    });
                });
                ui.add_space(16.0);
            });
        });
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn join_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, width: f32) {
        ui.label(RichText::new("Join a channel").heading().color(TEXT));
        ui.label(RichText::new("Private voice and screen share, up to 4 people").color(MUTED_TEXT));
        ui.add_space(8.0);
        let text = |v| egui::TextEdit::singleline(v).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(12, 8));
        field_label(ui, "Server address");
        ui.add(text(&mut self.settings.server).hint_text("ws://192.168.1.10:8080/ws"));
        field_label(ui, "Channel");
        ui.add(text(&mut self.settings.channel).hint_text("general"));
        field_label(ui, "Your token");
        ui.add(text(&mut self.settings.token).password(!self.show_token));
        ui.checkbox(&mut self.show_token, "Show token");
        field_label(ui, "Microphone");
        device_combo(ui, "join-mic", &mut self.settings.input, &self.devs.inputs, width);
        field_label(ui, "Speaker");
        device_combo(ui, "join-speaker", &mut self.settings.output, &self.devs.outputs, width);
        if cfg!(target_os = "macos") {
            ui.checkbox(&mut self.settings.echo_cancellation, "Echo cancellation (turn off with headphones)");
        } else {
            ui.label(RichText::new("No echo cancellation on this system: use headphones").small().color(MUTED_TEXT));
        }
        ui.add_space(12.0);
        if let Some(e) = &self.error { ui.colored_label(DANGER, e); }
        let ready = !self.settings.server.is_empty() && !self.settings.channel.is_empty() && !self.settings.token.is_empty();
        let join = ui.add_enabled_ui(ready, |ui| ui.add_sized([width, 36.0], theme::filled("Join", ACCENT))).inner.clicked();
        let enter = ready && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if join || enter { self.join(ctx); }
        ui.add_space(4.0);
        ui.label(RichText::new("You join muted. The token is saved in this computer's settings file.").small().color(MUTED_TEXT));
    }

    pub(crate) fn call_screen(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        let Some(c) = &mut self.call else { return };
        let st = c.handle.state.borrow().clone();
        let audio = c.devices.status();
        let someone_else_shares = !st.sharing && st.members.iter().any(|m| m.sharing);
        let tex = c.share.picture(&c.handle.cmd).filter(|_| someone_else_shares || st.sharing).cloned();
        if !someone_else_shares && !st.sharing { c.share.clear_picture(); }
        let mut act = Actions::default();

        // Full screen is for watching someone else: not for your own preview, and not without a picture.
        let can_full = tex.is_some() && !st.sharing;
        let (toggle_key, escape) = ctx.input(|i| (i.key_pressed(egui::Key::F), i.key_pressed(egui::Key::Escape)));
        if (toggle_key && can_full) || (escape && self.view.full_screen) || (self.view.full_screen && !can_full) { act.full_screen = true; }

        let os = ctx.input(|i| i.viewport().fullscreen);
        if self.view.full_screen && self.view.os_full_screen && os == Some(false) { self.view.full_screen = false; }
        self.view.os_full_screen = os == Some(true);

        if self.view.full_screen {
            let problem = audio.warning.as_ref().map(|w| format!("No audio: {w}")).or_else(|| st.reconnecting.as_ref().map(|_| "Connection lost. Reconnecting…".to_string()));
            full_screen(root, &st, tex.as_ref(), problem, &mut act);
        } else {
            let mut warnings: Vec<(Color32, String)> = vec![];
            if let Some(why) = &st.reconnecting { warnings.push((WARN, format!("Connection lost ({why}). Reconnecting…"))); }
            if let Some(w) = &audio.warning { warnings.push((DANGER, format!("No audio: {w}. Pick another device with the speaker button."))); }
            if let Some(n) = &self.notice { warnings.push((WARN, n.clone())); }
            if let Some(e) = &self.error { warnings.push((DANGER, e.clone())); }
            if c.wanted_aec && !st.aec_active { warnings.push((MUTED_TEXT, "No echo cancellation here: use headphones".into())); }
            else if !c.wanted_aec { warnings.push((MUTED_TEXT, "Echo cancellation is off: use headphones".into())); }

            egui::Panel::left("members").exact_size(220.0).resizable(false).frame(egui::Frame::new().fill(PANEL).inner_margin(16)).show(root, |ui| {
                ui.label(RichText::new(format!("# {}", self.settings.channel)).heading().color(TEXT));
                let (dot, text) = if st.connected { (LIVE, "Connected") } else if st.reconnecting.is_some() { (WARN, "Reconnecting") } else { (MUTED_TEXT, "Connecting") };
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, dot);
                    ui.label(RichText::new(text).color(MUTED_TEXT));
                });
                ui.add_space(16.0);
                for m in &st.members {
                    ui.horizontal(|ui| {
                        // Filled: microphone on. Ring: muted.
                        let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 14.0, RAISED);
                        let initial: String = m.name.chars().take(1).flat_map(char::to_uppercase).collect();
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, egui::FontId::proportional(12.0), TEXT);
                        if !m.muted { ui.painter().circle_stroke(r.center(), 14.0, Stroke::new(2.0, LIVE)); }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add(egui::Label::new(RichText::new(&m.name).color(TEXT)).truncate());
                            let status = match (m.sharing, m.muted) { (true, true) => "sharing, muted", (true, false) => "sharing", (false, true) => "muted", _ => "mic on" };
                            ui.label(RichText::new(status).small().color(MUTED_TEXT));
                        });
                    });
                }
            });

            egui::Panel::bottom("controls").frame(egui::Frame::new().fill(PANEL).inner_margin(12)).show(root, |ui| {
                for (colour, text) in &warnings { ui.colored_label(*colour, text); }
                if self.view.audio_open {
                    let before = (self.settings.input.clone(), self.settings.output.clone());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Microphone").color(MUTED_TEXT));
                        device_combo(ui, "call-mic", &mut self.settings.input, &self.devs.inputs, 230.0);
                        ui.label(RichText::new("Speaker").color(MUTED_TEXT));
                        device_combo(ui, "call-speaker", &mut self.settings.output, &self.devs.outputs, 230.0);
                    });
                    if (&self.settings.input, &self.settings.output) != (&before.0, &before.1) {
                        c.devices.switch(self.settings.input.as_deref(), self.settings.output.as_deref());
                        save_settings(&self.settings);
                    }
                }
                if self.view.details_open {
                    let r = st.rx;
                    let echo = match (st.aec_active, st.aec_erle_db, st.aec_delay_ms) {
                        (true, e, d) => format!("on, {} dB removed, {} ms delay", e.map_or("-".into(), |x| format!("{x:.0}")), d.map_or("-".into(), |x| x.to_string())),
                        (false, ..) => "off".into(),
                    };
                    let rows = [
                        ("Frames sent", st.frames_sent.to_string()), ("Audio buffer, frames", r.target.to_string()),
                        ("Frames filled in", r.concealed.to_string()), ("Frames recovered", r.recovered.to_string()),
                        ("Frames too late", r.late.to_string()), ("Audio glitches", device::GLITCHES.load(Relaxed).to_string()),
                        ("Microphone", audio.input_name.clone()), ("Speaker", audio.output_name.clone()),
                        ("Echo cancellation", echo),
                    ];
                    egui::Grid::new("details").num_columns(4).spacing([16.0, 4.0]).min_row_height(16.0).show(ui, |ui| {
                        for (i, (label, value)) in rows.iter().enumerate() {
                            ui.label(RichText::new(*label).small().color(MUTED_TEXT));
                            ui.label(RichText::new(value).monospace().color(TEXT));
                            if i % 2 == 1 { ui.end_row(); }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    call_buttons(ui, &st, can_full, false, &mut act);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        act.leave |= icon_button(ui, icon::PHONE_DISCONNECT, "Leave the channel", Some(DANGER_FILL), None, true);
                        icon_toggle(ui, &mut self.view.details_open, icon::INFO, "Call details");
                        icon_toggle(ui, &mut self.view.audio_open, icon::SPEAKER_HIGH, "Audio devices");
                    });
                });
            });

            egui::CentralPanel::default().frame(egui::Frame::new().fill(STAGE).inner_margin(12)).show(root, |ui| {
                let sharer = st.members.iter().find(|m| m.sharing).map_or("Someone", |m| m.name.as_str());
                match &tex {
                    Some(t) => {
                        ui.label(RichText::new(if st.sharing { "You are sharing. This is what the others see.".to_string() } else { format!("{sharer}'s screen") }).color(MUTED_TEXT));
                        if picture(ui, t) && can_full { act.full_screen = true; }
                    }
                    None if st.sharing || someone_else_shares => centred_message(ui, "Waiting for the picture…", "It appears with the next complete frame"),
                    None => centred_message(ui, "Nobody is sharing", "Press the screen button below to show yours"),
                }
            });
        }

        if act.mute { let _ = c.handle.cmd.send(Cmd::Mute(!st.muted)); }
        if act.share {
            self.notice = None;
            self.error = None;
            if c.share.is_capturing() { c.share.stop(&c.handle.cmd); }
            else if let Err(e) = c.share.start(&c.handle.cmd) { self.error = Some(e); }
        }
        if act.full_screen {
            self.view.full_screen = !self.view.full_screen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.view.full_screen));
        }
        if act.leave { self.leave(); }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

/// Only the picture. The controls come up while the pointer is near the bottom centre; an idle pointer is hidden.
fn full_screen(root: &mut egui::Ui, st: &State, tex: Option<&egui::TextureHandle>, problem: Option<String>, act: &mut Actions) {
    let ctx = root.ctx().clone();
    egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(root, |ui| {
        if let Some(t) = tex { if picture(ui, t) { act.full_screen = true; } }
    });
    // A frozen picture or silence must be explained even while the controls are hidden.
    if let Some(p) = problem {
        egui::Area::new("full-screen-problem".into()).anchor(Align2::CENTER_TOP, [0.0, 24.0]).show(&ctx, |ui| {
            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(12)).inner_margin(12).show(ui, |ui| ui.colored_label(WARN, p));
        });
    }
    let screen = ctx.content_rect();
    let (pointer, idle) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.time_since_last_movement()));
    let near = pointer.is_some_and(|p| reveals_controls(p, screen));
    let opacity = ctx.animate_bool(egui::Id::new("overlay"), near);
    if opacity > 0.0 {
        egui::Area::new("full-screen-controls".into()).anchor(Align2::CENTER_BOTTOM, [0.0, -24.0]).show(&ctx, |ui| {
            ui.set_opacity(opacity);
            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(12)).inner_margin(12)
                .shadow(egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(140) })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        call_buttons(ui, st, tex.is_some(), true, act);
                        act.leave |= icon_button(ui, icon::PHONE_DISCONNECT, "Leave the channel", Some(DANGER_FILL), None, true);
                    });
                });
        });
    } else if idle > 2.0 {
        ctx.set_cursor_icon(egui::CursorIcon::None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_show_only_at_bottom_centre() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        assert!(reveals_controls(egui::pos2(800.0, 870.0), screen));
        assert!(!reveals_controls(egui::pos2(100.0, 870.0), screen));
        assert!(!reveals_controls(egui::pos2(1500.0, 870.0), screen));
        assert!(!reveals_controls(egui::pos2(800.0, 400.0), screen));
    }
}
