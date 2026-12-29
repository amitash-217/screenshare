//! Screen share app: connect, join a channel, talk, share the screen, watch the share.
// No console window behind the app on Windows. Debug builds keep it for log output.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod scan;
mod share;
mod theme;
mod view;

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
    /// Playback volume in percent.
    volume: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { server: "ws://10.0.2.1:8080/ws".into(), channel: "general".into(), token: String::new(), input: None, output: None, echo_cancellation: true, volume: device::DEFAULT_VOLUME_PERCENT }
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
    /// A connection is saved: the join screen shows only what is needed to get back in.
    saved: bool,
    /// The saved screen is expanded to every setting.
    advanced: bool,
    /// The webcam, while it is looking for a QR code.
    scanner: Option<scan::Scanner>,
    /// The last settings came from a QR code and have not been used yet.
    scanned: bool,
    notice: Option<String>,
    view: view::ViewState,
}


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
        let mut settings = load_settings();
        settings.volume = settings.volume.min(device::MAX_VOLUME_PERCENT);
        device::VOLUME_PERCENT.store(settings.volume, std::sync::atomic::Ordering::Relaxed);
        let saved = !settings.server.is_empty() && !settings.channel.is_empty() && !settings.token.is_empty();
        Self { rt, settings, devs, found, call: None, error: None, show_token: false, saved, advanced: false, scanner: None, scanned: false, notice: None, view: Default::default() }
    }

    fn join(&mut self, ctx: &egui::Context) {
        self.error = None;
        // A pasted address often carries a space, which the URL parser rejects.
        self.settings.server = self.settings.server.trim().to_owned();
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
        self.saved = true;
        self.advanced = false;
        self.scanned = false;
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
        self.call = Some(Call { handle, share, devices });
    }

    fn leave(&mut self) {
        if let Some(c) = self.call.take() {
            let _ = c.handle.cmd.send(Cmd::Leave);
            // Dropping `devices` stops the audio streams; the session task ends by itself after Leave.
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Another member took the share slot: stop our capture.
        if let Some(c) = &mut self.call {
            let sharing = c.handle.state.borrow().sharing;
            if c.share.lost_slot(sharing) {
                self.notice = Some("Another member started sharing; your share stopped".into());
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
        if self.call.is_some() { self.call_screen(root); } else { self.join_screen(root); }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) { self.leave(); }
}

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1040.0, 680.0]).with_min_inner_size([720.0, 600.0]).with_title(""),
        ..Default::default()
    };
    eframe::run_native("screenshare", opts, Box::new(|cc| { theme::apply(&cc.egui_ctx); Ok(Box::new(App::new())) }))
}
