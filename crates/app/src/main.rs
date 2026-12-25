//! Screen share app: connect, join a channel, talk, share the screen, watch the share.
mod share;

use std::path::PathBuf;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use client::audio::aec::Aec;
use client::audio::device::{self, DeviceList};
use client::session::{self, Cmd, Handle, Options};
use eframe::egui;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Settings {
    server: String,
    channel: String,
    /// Stored in plain text in the settings file (owner-only permissions on Unix). A keychain comes with packaging.
    token: String,
    input: Option<String>,
    output: Option<String>,
    echo_cancellation: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { server: "ws://10.0.2.1:8080/ws".into(), channel: "general".into(), token: String::new(), input: None, output: None, echo_cancellation: true }
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    Some(base.join("screenshare").join("settings.json"))
}

fn load_settings() -> Settings {
    settings_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_settings(s: &Settings) {
    let Some(p) = settings_path() else { return };
    if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
    let Ok(text) = serde_json::to_string_pretty(s) else { return };
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p) { let _ = f.write_all(text.as_bytes()); }
    }
    #[cfg(not(unix))]
    let _ = std::fs::write(&p, text);
}

struct Call {
    handle: Handle,
    share: share::Share,
    devices: device::Running,
    wanted_aec: bool,
}

struct App {
    rt: tokio::runtime::Runtime,
    settings: Settings,
    devs: DeviceList,
    /// Refreshed by a background thread, so plugging in or removing a device shows up by itself.
    found: Arc<Mutex<DeviceList>>,
    call: Option<Call>,
    error: Option<String>,
    show_token: bool,
    notice: Option<String>,
}

const DEFAULT_DEVICE: &str = "System default";

impl App {
    fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
        let devs = device::list_devices();
        let found = Arc::new(Mutex::new(devs.clone()));
        let out = found.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = device::list_devices();
            *out.lock().unwrap() = now;
        });
        Self { rt, settings: load_settings(), devs, found, call: None, error: None, show_token: false, notice: None }
    }

    fn join(&mut self, ctx: &egui::Context) {
        self.error = None;
        let s = self.settings.clone();
        if !(s.server.starts_with("ws://") || s.server.starts_with("wss://")) {
            self.error = Some("Server address must start with ws:// or wss://".into());
            return;
        }
        let Some(local_ip) = session::local_ip_towards(&s.server) else {
            self.error = Some("Cannot find a route to the server address".into());
            return;
        };
        save_settings(&s);
        let (cap_tx, cap_rx) = sync_channel(8);
        let (play_tx, play_rx) = sync_channel(4);
        let aec = if s.echo_cancellation { Aec::new().map(std::sync::Arc::new) } else { None };
        let devices = match device::start(s.input.as_deref(), s.output.as_deref(), cap_tx, play_rx, aec.clone()) {
            Ok(d) => d,
            Err(e) => { self.error = Some(format!("Audio devices: {e}")); return; }
        };
        let (share, video) = share::Share::new(ctx);
        let _guard = self.rt.enter();
        let handle = session::spawn(Options { server: s.server, channel: s.channel, token: s.token, local_ip, capture: cap_rx, playout: play_tx, aec, video });
        // Join muted; the user turns the microphone on. Queued before the media connects, so nothing is sent first.
        let _ = handle.cmd.send(Cmd::Mute(true));
        self.call = Some(Call { handle, share, devices, wanted_aec: s.echo_cancellation });
    }

    fn leave(&mut self) {
        if let Some(c) = self.call.take() {
            let _ = c.handle.cmd.send(Cmd::Leave);
            // Dropping `devices` stops the audio streams; the session task ends by itself after Leave.
        }
    }

    fn device_combo(ui: &mut egui::Ui, label: &str, choice: &mut Option<String>, names: &[String]) {
        let shown = choice.clone().unwrap_or_else(|| DEFAULT_DEVICE.into());
        egui::ComboBox::from_label(label).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(choice, None, DEFAULT_DEVICE);
            for n in names { ui.selectable_value(choice, Some(n.clone()), n); }
        });
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Another member took the share slot: stop our capture.
        if let Some(c) = &mut self.call {
            let sharing = c.handle.state.borrow().sharing;
            if c.share.lost_slot(sharing) {
                self.notice = Some("Another member started sharing; your share stopped.".into());
            }
        }
        // Devices plugged in, removed, or a new system default: reopen the audio with the same choice.
        let now = self.found.lock().unwrap().clone();
        if now != self.devs {
            self.devs = now;
            if let Some(c) = &self.call { c.devices.switch(self.settings.input.as_deref(), self.settings.output.as_deref()); }
        }
        // Notice a call that ended.
        let mut ended = None;
        if let Some(c) = &self.call {
            let st = c.handle.state.borrow().clone();
            if c.handle.task.is_finished() { ended = Some(st.error.clone().unwrap_or_else(|| "Call ended".into())); }
            else if let Some(e) = c.devices.error.lock().unwrap().clone() { ended = Some(e); }
        }
        if let Some(e) = ended {
            self.call = None;
            self.error = Some(e);
        }
    }

    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        if let Some(c) = &mut self.call {
            let st = c.handle.state.borrow().clone();
            let audio = c.devices.status();
            egui::Panel::bottom("stats").show(root, |ui| {
                let r = st.rx;
                let aec = match (st.aec_active, st.aec_erle_db, st.aec_delay_ms) {
                    (true, e, d) => format!("echo cancellation on (ERLE {} dB, delay {} ms)", e.map_or("-".into(), |x| format!("{x:.0}")), d.map_or("-".into(), |x| x.to_string())),
                    (false, ..) => "echo cancellation off".into(),
                };
                ui.label(format!("sent {} frames, jitter buffer {} frames, concealed {}, recovered {}, late {}, audio glitches {}  |  {aec}  |  mic: {}  speaker: {}",
                    st.frames_sent, r.target, r.concealed, r.recovered, r.late, device::GLITCHES.load(std::sync::atomic::Ordering::Relaxed), audio.input_name, audio.output_name));
            });
            egui::Panel::left("members").min_size(180.0).show(root, |ui| {
                ui.heading("In this channel");
                for m in &st.members {
                    ui.horizontal(|ui| {
                        ui.label(&m.name);
                        if m.muted { ui.weak("muted"); }
                        if m.sharing { ui.weak("sharing"); }
                    });
                }
            });
            let mut leave = false;
            let someone_else_shares = !st.sharing && st.members.iter().any(|m| m.sharing);
            let tex = c.share.picture(&c.handle.cmd).filter(|_| someone_else_shares || st.sharing).cloned();
            if !someone_else_shares && !st.sharing { c.share.clear_picture(); }
            let (wanted_aec, aec_active) = (c.wanted_aec, st.aec_active);
            let mut toggle_share = false;
            egui::CentralPanel::default().show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(format!("#{}", self.settings.channel));
                    match &st.reconnecting {
                        Some(why) => ui.colored_label(egui::Color32::from_rgb(200, 120, 0), format!("Reconnecting ({why})...")),
                        None => ui.label(if st.connected { "Connected" } else { "Connecting..." }),
                    };
                });
                if wanted_aec && !aec_active {
                    ui.colored_label(egui::Color32::from_rgb(200, 120, 0), "Echo cancellation is not available in this build: use headphones.");
                } else if !wanted_aec {
                    ui.colored_label(egui::Color32::from_rgb(200, 120, 0), "Echo cancellation is off: use headphones.");
                }
                if let Some(w) = &audio.warning { ui.colored_label(egui::Color32::from_rgb(200, 40, 40), format!("No audio: {w}")); }
                if let Some(n) = &self.notice { ui.colored_label(egui::Color32::from_rgb(200, 120, 0), n); }
                if let Some(e) = &self.error { ui.colored_label(egui::Color32::from_rgb(200, 40, 40), e); }
                ui.horizontal(|ui| {
                    if ui.button(if st.muted { "Unmute" } else { "Mute" }).clicked() { let _ = c.handle.cmd.send(Cmd::Mute(!st.muted)); }
                    if ui.add_enabled(st.connected, egui::Button::new(if st.sharing { "Stop sharing" } else { "Share screen" })).clicked() { toggle_share = true; }
                    if ui.button("Leave").clicked() { leave = true; }
                });
                let before = (self.settings.input.clone(), self.settings.output.clone());
                Self::device_combo(ui, "Microphone", &mut self.settings.input, &self.devs.inputs);
                Self::device_combo(ui, "Speaker", &mut self.settings.output, &self.devs.outputs);
                if (&self.settings.input, &self.settings.output) != (&before.0, &before.1) {
                    c.devices.switch(self.settings.input.as_deref(), self.settings.output.as_deref());
                    save_settings(&self.settings);
                }
                ui.add_space(8.0);
                if st.sharing || someone_else_shares {
                    let who = if st.sharing { "You are" } else { st.members.iter().find(|m| m.sharing).map_or("", |m| m.name.as_str()) };
                    match &tex {
                        Some(t) => {
                            if st.sharing { ui.label("You are sharing your screen. This is what the others see; this window is not part of it."); }
                            let avail = ui.available_size();
                            let size = t.size_vec2();
                            let k = (avail.x / size.x).min(avail.y / size.y).max(0.01);
                            ui.image((t.id(), size * k));
                        }
                        None => { ui.label(format!("{who} sharing; waiting for the picture...")); }
                    }
                } else {
                    ui.weak("Nobody is sharing.");
                }
            });
            if toggle_share {
                self.notice = None;
                self.error = None;
                if c.share.is_capturing() { c.share.stop(&c.handle.cmd); }
                else if let Err(e) = c.share.start(&c.handle.cmd) { self.error = Some(e); }
            }
            if leave { self.leave(); }
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            egui::CentralPanel::default().show(root, |ui| {
                ui.heading("Join a channel");
                if let Some(e) = &self.error { ui.colored_label(egui::Color32::from_rgb(200, 40, 40), e); }
                egui::Grid::new("form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Server");
                    ui.add(egui::TextEdit::singleline(&mut self.settings.server).desired_width(320.0));
                    ui.end_row();
                    ui.label("Channel");
                    ui.add(egui::TextEdit::singleline(&mut self.settings.channel).desired_width(320.0));
                    ui.end_row();
                    ui.label("Token");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.settings.token).password(!self.show_token).desired_width(260.0));
                        ui.checkbox(&mut self.show_token, "show");
                    });
                    ui.end_row();
                    ui.label("Microphone");
                    Self::device_combo(ui, "", &mut self.settings.input, &self.devs.inputs);
                    ui.end_row();
                    ui.label("Speaker");
                    Self::device_combo(ui, " ", &mut self.settings.output, &self.devs.outputs);
                    ui.end_row();
                });
                ui.checkbox(&mut self.settings.echo_cancellation, "Echo cancellation (turn off when using headphones)");
                let mut join = false;
                ui.horizontal(|ui| {
                    let ready = !self.settings.server.is_empty() && !self.settings.channel.is_empty() && !self.settings.token.is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Join")).clicked() { join = true; }
                });
                if join { self.join(&ctx); }
                ui.add_space(12.0);
                ui.weak("The token is saved on this computer in the settings file.");
                ctx.request_repaint_after(Duration::from_secs(1));
            });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) { self.leave(); }
}

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1000.0, 640.0]).with_title("Screen Share"),
        ..Default::default()
    };
    eframe::run_native("Screen Share", opts, Box::new(|_cc| Ok(Box::new(App::new()))))
}
