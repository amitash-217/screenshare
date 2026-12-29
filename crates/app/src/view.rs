//! The two screens: joining, and the call, where the shared picture fills the window and everything floats on it.
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use client::audio::device;
use client::session::{Cmd, State};
use eframe::egui::{self, Align2, Color32, CornerRadius, RichText, Stroke, ViewportCommand};
use egui_phosphor::regular as icon;

use crate::scan::Scanner;
use crate::theme::{self, AMBER, BROWN, CONTROL, DANGER, INK, MUTED_TEXT, PANEL, RED, RED_INK, SAGE, STAGE, TEXT, WARN};
use crate::{save_settings, App};

const DEFAULT_DEVICE: &str = "System default";
/// In full screen the controls appear when the pointer is in this area at the bottom centre.
const REVEAL: egui::Vec2 = egui::vec2(480.0, 120.0);
/// In the window, the floating controls fade after this long without pointer movement over a picture.
const IDLE: f32 = 3.0;
const ROUND: f32 = 52.0;
/// Audio and details are used rarely, so they are smaller than the call controls.
const SMALL: f32 = 40.0;
const NOTICE_TIME: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct ViewState {
    full_screen: bool,
    /// The system reported the window as full screen; if that stops, the user left it outside the app.
    os_full_screen: bool,
    audio_open: bool,
    details_open: bool,
    members_open: bool,
    notice_since: Option<Instant>,
    mic_key: Option<Instant>,
}

impl ViewState {
    fn close_panels(&mut self) { (self.audio_open, self.details_open, self.members_open) = (false, false, false); }
}

#[derive(Default)]
struct Actions { mute: bool, share: bool, full_screen: bool, leave: bool, admin: Option<Cmd> }

fn device_combo(ui: &mut egui::Ui, id: &str, choice: &mut Option<String>, names: &[String], width: f32) {
    let shown = choice.clone().unwrap_or_else(|| DEFAULT_DEVICE.into());
    egui::ComboBox::from_id_salt(id).width(width).truncate().selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(choice, None, DEFAULT_DEVICE);
        for n in names { ui.selectable_value(choice, Some(n.clone()), n); }
    });
}

fn round_widgets(ui: &mut egui::Ui, radius: u8) {
    let w = &mut ui.visuals_mut().widgets;
    for s in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] { s.corner_radius = CornerRadius::same(radius); }
}

/// Square-cornered, so it does not read as a radio dot among the pills.
fn checkbox(ui: &mut egui::Ui, on: &mut bool, label: &str) {
    ui.scope(|ui| {
        round_widgets(ui, 3);
        ui.checkbox(on, label);
    });
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).small().color(MUTED_TEXT));
}

/// A round control. Light with a dark glyph; `ink` colours the glyph, `fill` the circle; `on` inverts it while its
/// panel is open. `name` is its tooltip and what a screen reader says.
#[allow(clippy::too_many_arguments)]
fn round_button(ui: &mut egui::Ui, glyph: &str, name: &str, fill: Option<Color32>, ink: Option<Color32>, on: bool, enabled: bool, size: f32) -> bool {
    let (mut back, mut fore) = (fill.unwrap_or(CONTROL), ink.unwrap_or(if fill.is_some() { TEXT } else { INK }));
    if on { (back, fore) = (PANEL, TEXT); }
    let mut button = egui::Button::new(RichText::new(glyph).size(if size < ROUND { 18.0 } else { 22.0 }).color(fore))
        .min_size(egui::Vec2::splat(size)).corner_radius(CornerRadius::same((size / 2.0) as u8)).fill(back);
    if on { button = button.stroke(Stroke::new(2.0, TEXT)); }
    let r = ui.add_enabled(enabled, button);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    if r.hovered() || r.has_focus() { ui.painter().circle_stroke(r.rect.center(), size / 2.0 + 3.0, Stroke::new(2.0, TEXT)); }
    r.on_hover_text(name).clicked()
}

/// Mute, share and full screen: the same buttons in the rail and over the full-screen picture.
fn call_buttons(ui: &mut egui::Ui, st: &State, can_full: bool, full_screen: bool, act: &mut Actions) {
    act.mute |= if st.muted { round_button(ui, icon::MICROPHONE_SLASH, "Microphone is off (M). Unmute", None, Some(RED_INK), false, true, ROUND) }
        else { round_button(ui, icon::MICROPHONE, "Microphone is on (M). Mute", None, None, false, true, ROUND) };
    act.share |= if st.sharing { round_button(ui, icon::STOP, "Stop sharing", None, Some(RED_INK), false, st.connected, ROUND) }
        else { round_button(ui, icon::MONITOR_ARROW_UP, "Share screen", None, None, false, st.connected, ROUND) };
    if can_full || full_screen {
        let (glyph, name) = if full_screen { (icon::CORNERS_IN, "Exit full screen (Esc)") } else { (icon::CORNERS_OUT, "Full screen (F or double-click)") };
        act.full_screen |= round_button(ui, glyph, name, None, None, false, true, ROUND);
    }
}

fn leave_button(ui: &mut egui::Ui) -> bool {
    round_button(ui, icon::PHONE_DISCONNECT, "Leave the channel", Some(RED), None, false, true, ROUND)
}

/// A soft dark gradient under the floating names and buttons, so they read over any picture.
fn scrim(ui: &egui::Ui, rect: egui::Rect, opacity: f32) {
    let mut mesh = egui::Mesh::default();
    let dark = theme::shade((220.0 * opacity) as u8);
    let top = rect.bottom() - 240.0;
    for (pos, c) in [(egui::pos2(rect.left(), top), Color32::TRANSPARENT), (egui::pos2(rect.right(), top), Color32::TRANSPARENT),
                     (rect.right_bottom(), dark), (rect.left_bottom(), dark)] { mesh.colored_vertex(pos, c); }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Behind every screen with no picture: flat palette shapes. A sun, sound rings for voice, two overlapping
/// discs, and four dots for the four members.
fn backdrop(painter: &egui::Painter, rect: egui::Rect) {
    let painter = painter.with_clip_rect(rect);
    let at = |x: f32, y: f32| rect.min + rect.size() * egui::vec2(x, y);
    // Sized by the window's height, so the shapes stay out of the centre column in a wide window.
    let u = rect.height();
    painter.rect_filled(rect, CornerRadius::ZERO, STAGE);
    painter.circle_filled(at(0.03, 0.02), u * 0.28, AMBER);
    painter.circle_stroke(at(0.03, 0.02), u * 0.36, Stroke::new(3.0, CONTROL));
    for i in 1..=4 {
        painter.circle_stroke(at(0.0, 1.0), u * 0.09 * i as f32, Stroke::new(12.0, AMBER.gamma_multiply(1.0 - 0.2 * i as f32)));
    }
    painter.circle_filled(at(0.97, 0.94), u * 0.30, BROWN);
    painter.circle_filled(at(0.97, 0.94) + egui::vec2(-u * 0.22, -u * 0.20), u * 0.11, CONTROL);
    for (i, colour) in [BROWN, AMBER, SAGE, CONTROL].into_iter().enumerate() {
        painter.circle(at(0.83, 0.14) + egui::vec2(i as f32 * 28.0, 0.0), 20.0, colour, Stroke::new(4.0, STAGE));
    }
}

fn float(ctx: &egui::Context, id: &str, anchor: Align2, offset: [f32; 2], opacity: f32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Area::new(egui::Id::new(id)).anchor(anchor, offset).show(ctx, |ui| {
        ui.set_opacity(opacity);
        add(ui);
    });
}

fn sheet() -> egui::Frame {
    egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(16)
}

fn reveals_controls(pointer: egui::Pos2, screen: egui::Rect) -> bool {
    pointer.y > screen.bottom() - REVEAL.y && (pointer.x - screen.center().x).abs() < REVEAL.x / 2.0
}

/// The picture, as large as fits, centred. The response covers the whole area, for clicks around the controls.
fn picture(ui: &mut egui::Ui, texture: &egui::TextureHandle) -> egui::Response {
    let area = ui.available_rect_before_wrap();
    let size = texture.size_vec2();
    let k = (area.width() / size.x).min(area.height() / size.y).max(0.01);
    let rect = egui::Rect::from_center_size(area.center(), size * k);
    ui.painter().image(texture.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    ui.allocate_rect(area, egui::Sense::click())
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
            backdrop(ui.painter(), ui.max_rect());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                const WIDTH: f32 = 360.0;
                // Centred by the form's height in the last frame; a window too small for it scrolls instead.
                let id = egui::Id::new(("join-height", self.saved && !self.advanced, self.scanner.is_some()));
                let height = ui.data(|d| d.get_temp::<f32>(id));
                ui.add_space(((ui.available_height() - height.unwrap_or(0.0)) / 2.0).max(16.0));
                let side = ((ui.available_width() - WIDTH) / 2.0).max(0.0);
                let form = ui.horizontal(|ui| {
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(WIDTH);
                        if self.scanner.is_some() { self.scan_view(ui, WIDTH); }
                        else if self.saved && !self.advanced { self.saved_form(ui, &ctx, WIDTH); }
                        else { self.join_form(ui, &ctx, WIDTH); }
                    });
                }).response.rect.height();
                if height != Some(form) {
                    ui.data_mut(|d| d.insert_temp(id, form));
                    ui.ctx().request_repaint();
                }
                ui.add_space(16.0);
            });
        });
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    /// Channel, devices and Join; everything else is behind "Advanced settings".
    fn saved_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, width: f32) {
        round_widgets(ui, 18);
        field_label(ui, "Channel");
        ui.label(RichText::new(&self.settings.channel).heading().color(TEXT));
        field_label(ui, "Microphone");
        device_combo(ui, "join-mic", &mut self.settings.input, &self.devs.inputs, width);
        field_label(ui, "Speaker");
        device_combo(ui, "join-speaker", &mut self.settings.output, &self.devs.outputs, width);
        ui.add_space(12.0);
        if let Some(e) = &self.error { ui.colored_label(DANGER, e); }
        let join = ui.add_sized([width, 40.0], theme::primary("Join")).clicked();
        // Enter on a focused widget belongs to that widget, so only join by Enter when nothing has focus.
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)) && ui.memory(|m| m.focused().is_none());
        ui.vertical_centered(|ui| if ui.link("Advanced settings").clicked() { self.advanced = true; });
        if join || enter { self.join(ctx); }
    }

    /// The camera picture while looking for a QR code. A code fills the form; nothing is joined or saved until Join.
    fn scan_view(&mut self, ui: &mut egui::Ui, width: f32) {
        round_widgets(ui, 18);
        let Some(scanner) = &mut self.scanner else { return };
        let (picture, code, message) = {
            let mut seen = scanner.seen.lock().unwrap();
            (seen.picture.take(), seen.code.take(), seen.message.clone())
        };
        if let Some(code) = code {
            (self.settings.server, self.settings.channel, self.settings.token) = (code.server, code.channel, code.token);
            (self.saved, self.scanned, self.error, self.scanner) = (false, true, None, None);
            ui.ctx().request_repaint();
            return;
        }
        if let Some(p) = picture {
            match &mut scanner.preview {
                Some(t) => t.set(p, egui::TextureOptions::LINEAR),
                None => scanner.preview = Some(ui.ctx().load_texture("camera", p, egui::TextureOptions::LINEAR)),
            }
        }
        ui.label(RichText::new("Hold the QR code up to the camera").color(MUTED_TEXT));
        match &scanner.preview {
            Some(t) => { ui.add(egui::Image::new(t).max_width(width).corner_radius(CornerRadius::same(16))); }
            None => if message.is_none() { ui.label(RichText::new("Starting the camera…").color(MUTED_TEXT)); },
        }
        if let Some(m) = message { ui.colored_label(DANGER, m); }
        ui.add_space(8.0);
        if ui.add_sized([width, 40.0], egui::Button::new("Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.scanner = None;
        }
    }

    fn join_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, width: f32) {
        // Pills, to match the round call controls.
        round_widgets(ui, 18);
        ui.label(RichText::new("Private voice and screen share, up to 4 people").color(MUTED_TEXT));
        ui.add_space(8.0);
        ui.add_space(8.0);
        if ui.add_sized([width, 40.0], egui::Button::new(format!("{}  Scan QR code", icon::QR_CODE))).clicked() {
            self.scanner = Some(Scanner::start(ctx));
        }
        if self.scanned { ui.label(RichText::new("Settings read from the QR code. Check the server address, then Join.").color(WARN)); }
        let text = |v| egui::TextEdit::singleline(v).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(16, 8));
        field_label(ui, "Server address");
        ui.add(text(&mut self.settings.server).hint_text("ws://192.168.1.10:8080/ws"));
        field_label(ui, "Channel");
        ui.add(text(&mut self.settings.channel).hint_text("general"));
        field_label(ui, "Your token");
        ui.add(text(&mut self.settings.token).password(!self.show_token));
        checkbox(ui, &mut self.show_token, "Show token");
        field_label(ui, "Microphone");
        device_combo(ui, "join-mic", &mut self.settings.input, &self.devs.inputs, width);
        field_label(ui, "Speaker");
        device_combo(ui, "join-speaker", &mut self.settings.output, &self.devs.outputs, width);
        if cfg!(target_os = "macos") {
            checkbox(ui, &mut self.settings.echo_cancellation, "Echo cancellation (turn off with headphones)");
        } else {
            ui.label(RichText::new("No echo cancellation on this system: use headphones").small().color(MUTED_TEXT));
        }
        ui.add_space(12.0);
        if let Some(e) = &self.error { ui.colored_label(DANGER, e); }
        let ready = !self.settings.server.is_empty() && !self.settings.channel.is_empty() && !self.settings.token.is_empty();
        let join = ui.add_enabled_ui(ready, |ui| ui.add_sized([width, 40.0], theme::primary("Join"))).inner.clicked();
        let enter = ready && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if join || enter { self.join(ctx); }
        if self.saved && ready {
            ui.vertical_centered(|ui| if ui.link("Hide advanced settings").clicked() { self.advanced = false; });
        }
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
        // Plain M only: Cmd+M and Ctrl+M belong to the system.
        if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::M)) { (act.mute, self.view.mic_key) = (true, Some(Instant::now())); }
        // The controls may be hidden, so say what the key did.
        if self.view.mic_key.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            float(&ctx, "mic-key", Align2::CENTER_TOP, [0.0, 64.0], 1.0, |ui| {
                sheet().show(ui, |ui| ui.label(RichText::new(if st.muted { "Mic off" } else { "Mic on" }).color(TEXT)));
            });
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        // Esc closes an open panel before it does anything else.
        let panel_open = self.view.audio_open || self.view.details_open || self.view.members_open;
        if escape && panel_open { self.view.close_panels(); }
        let escape = escape && !panel_open;
        if (toggle_key && can_full) || (escape && self.view.full_screen) || (self.view.full_screen && !can_full) { act.full_screen = true; }

        let os = ctx.input(|i| i.viewport().fullscreen);
        if self.view.full_screen && self.view.os_full_screen && os == Some(false) { self.view.full_screen = false; }
        self.view.os_full_screen = os == Some(true);

        if self.view.full_screen {
            // Panels are not drawn here, so they must not stay open and eat Esc.
            self.view.close_panels();
            let problem = audio.warning.as_ref().map(|w| format!("No audio: {w}")).or_else(|| st.reconnecting.as_ref().map(|_| "Connection lost. Reconnecting…".to_string()));
            full_screen(root, &st, tex.as_ref(), problem, &mut act);
            knock_prompt(&ctx, &st, 80.0, &mut act);
        } else {
            let mut warnings: Vec<(Color32, String)> = vec![];
            if let Some(why) = &st.reconnecting { warnings.push((WARN, format!("Connection lost ({why}). Reconnecting…"))); }
            if let Some(w) = &audio.warning { warnings.push((DANGER, format!("No audio: {w}. Pick another device with the speaker button."))); }
            if self.notice.is_some() && self.view.notice_since.get_or_insert_with(Instant::now).elapsed() > NOTICE_TIME { self.notice = None; }
            if self.notice.is_none() { self.view.notice_since = None; }
            if let Some(n) = &self.notice { warnings.push((WARN, n.clone())); }
            if let Some(e) = &self.error { warnings.push((DANGER, e.clone())); }

            let sharer = st.members.iter().find(|m| m.sharing).map_or("Someone", |m| m.name.as_str());
            let screen = ctx.content_rect();
            // Over a picture the controls get out of the way once the pointer rests away from them.
            let (pointer, idle) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.time_since_last_movement()));
            let on_controls = pointer.is_some_and(|p| p.x > screen.right() - 104.0 || p.y > screen.bottom() - 160.0);
            // Tab brings faded controls back, and they stay while one of them has the keyboard.
            let keyboard = ctx.input(|i| i.key_down(egui::Key::Tab)) || ctx.memory(|m| m.focused().is_some());
            let show = tex.is_none() || keyboard || idle < IDLE || on_controls || self.view.audio_open || self.view.details_open || self.view.members_open;
            let opacity = ctx.animate_bool(egui::Id::new("floating"), show);

            egui::CentralPanel::default().frame(egui::Frame::new().fill(STAGE)).show(root, |ui| {
                let background = match &tex {
                    Some(t) => {
                        let r = picture(ui, t);
                        if r.double_clicked() && can_full { act.full_screen = true; }
                        r
                    }
                    None => {
                        backdrop(ui.painter(), ui.max_rect());
                        ui.interact(ui.max_rect(), egui::Id::new("background"), egui::Sense::click())
                    }
                };
                // Clicking outside a panel closes it.
                if background.clicked() { self.view.close_panels(); }
                match &tex {
                    Some(_) => {}
                    None if st.waiting_admission => centred_message(ui, "Waiting for the admin", "You join this channel once they let you in"),
                    None if st.sharing || someone_else_shares => centred_message(ui, "Waiting for the picture…", "It appears with the next complete frame"),
                    None => centred_message(ui, "Nobody is sharing", "The screen button on the right shows yours"),
                }
                if opacity > 0.0 { scrim(ui, screen, opacity); }
            });

            // Warnings stay even when the controls have faded.
            if !warnings.is_empty() {
                float(&ctx, "warnings", Align2::CENTER_TOP, [0.0, 16.0], 1.0, |ui| {
                    sheet().show(ui, |ui| for (colour, text) in &warnings { ui.colored_label(*colour, text); });
                });
            }
            knock_prompt(&ctx, &st, if warnings.is_empty() { 16.0 } else { 80.0 }, &mut act);
            if opacity > 0.0 {
                let channel = self.settings.channel.clone();
                float(&ctx, "channel", Align2::LEFT_TOP, [24.0, 16.0], opacity, |ui| {
                    let state = if st.waiting_admission { "waiting" } else if st.connected { "connected" } else if st.reconnecting.is_some() { "reconnecting" } else { "connecting" };
                    egui::Frame::new().fill(theme::shade(160)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::symmetric(12, 4))
                        .show(ui, |ui| ui.label(RichText::new(format!("{channel}, {state}")).color(TEXT)));
                });
                float(&ctx, "people", Align2::LEFT_BOTTOM, [24.0, -24.0], opacity, |ui| {
                    egui::Frame::new().fill(theme::shade(170)).corner_radius(CornerRadius::same(16)).inner_margin(12).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if tex.is_some() {
                        let title = if st.sharing { "You are sharing".to_string() } else { format!("{sharer}'s screen") };
                        ui.add(egui::Label::new(RichText::new(title).heading().color(TEXT)).extend());
                    }
                    for m in &st.members {
                        let (glyph, ink, mic) = if m.muted { (icon::MICROPHONE_SLASH, DANGER, "muted") } else { (icon::MICROPHONE, TEXT, "mic on") };
                        let sharing = if m.sharing { ", sharing" } else { "" };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(glyph).color(ink));
                            ui.add(egui::Label::new(RichText::new(format!("{}  {mic}{sharing}", m.name)).color(TEXT)).extend());
                        });
                    }
                    });
                });
                float(&ctx, "rail", Align2::RIGHT_BOTTOM, [-24.0, -24.0], opacity, |ui| {
                    ui.spacing_mut().item_spacing.y = 12.0;
                    egui::Frame::new().fill(theme::shade(140)).corner_radius(CornerRadius::same(36)).inner_margin(8).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.set_width(ROUND);
                        // Until the admin lets us in there is nothing to do but leave.
                        if st.waiting_admission { act.leave |= leave_button(ui); return; }
                        call_buttons(ui, &st, can_full, false, &mut act);
                        if round_button(ui, icon::SPEAKER_HIGH, "Audio devices", None, None, self.view.audio_open, true, SMALL) {
                            self.view.audio_open = !self.view.audio_open;
                            (self.view.details_open, self.view.members_open) = (false, false);
                        }
                        if round_button(ui, icon::INFO, "Call details", None, None, self.view.details_open, true, SMALL) {
                            self.view.details_open = !self.view.details_open;
                            (self.view.audio_open, self.view.members_open) = (false, false);
                        }
                        if st.admin.is_some() && round_button(ui, icon::USERS, "Members", None, None, self.view.members_open, true, SMALL) {
                            self.view.members_open = !self.view.members_open;
                            (self.view.audio_open, self.view.details_open) = (false, false);
                        }
                        act.leave |= leave_button(ui);
                    });
                    });
                });
            }
            if self.view.audio_open {
                float(&ctx, "audio", Align2::RIGHT_BOTTOM, [-112.0, -24.0], 1.0, |ui| {
                    sheet().show(ui, |ui| {
                        let before = (self.settings.input.clone(), self.settings.output.clone());
                        field_label(ui, "Microphone");
                        device_combo(ui, "call-mic", &mut self.settings.input, &self.devs.inputs, 280.0);
                        field_label(ui, "Speaker");
                        device_combo(ui, "call-speaker", &mut self.settings.output, &self.devs.outputs, 280.0);
                        if (&self.settings.input, &self.settings.output) != (&before.0, &before.1) {
                            c.devices.switch(self.settings.input.as_deref(), self.settings.output.as_deref());
                            save_settings(&self.settings);
                        }
                        field_label(ui, "Volume");
                        let r = ui.add(egui::Slider::new(&mut self.settings.volume, 0..=device::MAX_VOLUME_PERCENT).suffix("%"));
                        if r.changed() { device::VOLUME_PERCENT.store(self.settings.volume, Relaxed); }
                        // Once per drag; typing and arrow keys change it without one.
                        if r.drag_stopped() || (r.changed() && !r.dragged()) { save_settings(&self.settings); }
                    });
                });
            }
            if let Some(admin) = st.admin.as_ref().filter(|_| self.view.members_open) {
                float(&ctx, "members", Align2::RIGHT_BOTTOM, [-112.0, -24.0], 1.0, |ui| {
                    sheet().show(ui, |ui| {
                        ui.set_width(280.0);
                        if admin.waiting.is_empty() && admin.admitted.is_empty() { ui.label(RichText::new("Nobody else has been admitted yet").color(MUTED_TEXT)); }
                        for name in &admin.waiting { waiting_row(ui, name, &mut act); }
                        for name in &admin.admitted {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(name).color(TEXT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.button("Remove").on_hover_text("They cannot join again until you admit them").clicked() { act.admin = Some(Cmd::Kick(name.clone())); }
                                });
                            });
                        }
                    });
                });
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
                    ("Microphone frames dropped", device::MIC_DROPS.load(Relaxed).to_string()), ("Speaker gaps", device::PLAYOUT_GAPS.load(Relaxed).to_string()),
                    ("Speaker frames dropped", (device::SPEAKER_DROPS.load(Relaxed) + r.dropped_overflow).to_string()), ("Audio restarts", device::RESTARTS.load(Relaxed).to_string()),
                    ("Microphone", audio.input_name.clone()), ("Speaker", audio.output_name.clone()),
                    ("Echo cancellation", echo),
                ];
                float(&ctx, "details", Align2::RIGHT_BOTTOM, [-112.0, -24.0], 1.0, |ui| {
                    sheet().show(ui, |ui| {
                        egui::Grid::new("details").num_columns(2).spacing([16.0, 4.0]).min_row_height(16.0).show(ui, |ui| {
                            for (label, value) in &rows {
                                ui.label(RichText::new(*label).small().color(MUTED_TEXT));
                                let text = RichText::new(value).color(TEXT);
                                let text = if value.parse::<u64>().is_ok() { text.monospace() } else { text };
                                ui.add(egui::Label::new(text).extend());
                                ui.end_row();
                            }
                        });
                    });
                });
            }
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
        if let Some(cmd) = act.admin.take() { let _ = c.handle.cmd.send(cmd); }
        if act.leave { self.leave(); }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

/// Someone is asking to join: stays up, whatever the other controls do, until the admin answers.
fn knock_prompt(ctx: &egui::Context, st: &State, top: f32, act: &mut Actions) {
    let Some(name) = st.admin.as_ref().and_then(|a| a.waiting.first()) else { return };
    float(ctx, "knock", Align2::CENTER_TOP, [0.0, top], 1.0, |ui| {
        sheet().show(ui, |ui| {
            ui.set_width(300.0);
            waiting_row(ui, name, act);
        });
    });
}

fn waiting_row(ui: &mut egui::Ui, name: &str, act: &mut Actions) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{name} wants to join")).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Deny").clicked() { act.admin = Some(Cmd::Deny(name.into())); }
            if ui.add(theme::primary("Admit")).clicked() { act.admin = Some(Cmd::Admit(name.into())); }
        });
    });
}

/// Only the picture. The controls come up while the pointer is near the bottom centre; an idle pointer is hidden.
fn full_screen(root: &mut egui::Ui, st: &State, tex: Option<&egui::TextureHandle>, problem: Option<String>, act: &mut Actions) {
    let ctx = root.ctx().clone();
    egui::CentralPanel::default().frame(egui::Frame::new().fill(STAGE)).show(root, |ui| {
        if let Some(t) = tex { if picture(ui, t).double_clicked() { act.full_screen = true; } }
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
            egui::Frame::new().fill(theme::shade(190)).corner_radius(CornerRadius::same(38)).inner_margin(12)
                .shadow(egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: theme::shade(140) })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        call_buttons(ui, st, tex.is_some(), true, act);
                        act.leave |= leave_button(ui);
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
