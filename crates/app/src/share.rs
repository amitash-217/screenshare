//! The share side of the app: start and stop screen capture, decode the share being watched, keep the latest
//! picture as an egui texture. Capture is macOS only for now (elsewhere `start` says so); watching also works on Windows.
use client::session::{Cmd, VideoOptions};
use eframe::egui;
use tokio::sync::mpsc::UnboundedSender;

pub struct Share {
    /// The session has confirmed we hold the share slot. Until then "not sharing" only means "not yet".
    confirmed: bool,
    #[cfg(any(target_os = "macos", windows))]
    view: viewer::Viewer,
    #[cfg(target_os = "macos")]
    mac: mac::Mac,
}

/// Decoding and showing the shared picture.
#[cfg(any(target_os = "macos", windows))]
mod viewer {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::mpsc::{sync_channel, SyncSender};
    use std::sync::{Arc, Mutex};

    use client::video::EncodedFrame;
    use eframe::egui;

    pub struct Viewer {
        /// Encoded frames go in here.
        pub frames: SyncSender<EncodedFrame>,
        /// Newest decoded picture; a slow UI replaces it instead of queueing pictures.
        pub latest: Arc<Mutex<Option<egui::ColorImage>>>,
        pub need_key: Arc<AtomicBool>,
        pub texture: Option<egui::TextureHandle>,
        pub ctx: egui::Context,
    }

    #[cfg(target_os = "macos")]
    fn decode_loop(rx: std::sync::mpsc::Receiver<EncodedFrame>, show: impl Fn(egui::ColorImage), need_key: &AtomicBool) {
        let (ftx, frx) = std::sync::mpsc::channel();
        let mut dec = client::video::vt_decoder::Decoder::new(ftx);
        while let Ok(f) = rx.recv() {
            if dec.decode(&f.data, f.pts_ms).is_err() { need_key.store(true, Relaxed); }
            // Several pictures can be ready only if the decoder queued them; show the newest.
            if let Some(d) = frx.try_iter().last() {
                let rgba: Vec<u8> = d.bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
                show(egui::ColorImage::from_rgba_unmultiplied([d.width, d.height], &rgba));
            }
        }
    }

    #[cfg(windows)]
    fn decode_loop(rx: std::sync::mpsc::Receiver<EncodedFrame>, show: impl Fn(egui::ColorImage), need_key: &AtomicBool) {
        // Created on this thread: Media Foundation objects stay where they are made.
        let new = || winvideo::Decoder::new().map_err(|e| eprintln!("video decoder: {e}")).ok();
        let mut dec = new();
        while let Ok(f) = rx.recv() {
            let Some(d) = &mut dec else { return };
            match d.decode(&f.data, f.pts_ms) {
                Ok(pictures) => if let Some(p) = pictures.into_iter().last() {
                    show(egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba));
                },
                // Start again from the next keyframe.
                Err(e) => { eprintln!("video decoder: {e}"); dec = new(); need_key.store(true, Relaxed); }
            }
        }
    }

    impl Viewer {
        pub fn new(ctx: &egui::Context) -> Self {
            let (frames, rx) = sync_channel::<EncodedFrame>(8);
            let latest: Arc<Mutex<Option<egui::ColorImage>>> = Default::default();
            let need_key: Arc<AtomicBool> = Default::default();
            let (slot, key, repaint) = (latest.clone(), need_key.clone(), ctx.clone());
            std::thread::spawn(move || decode_loop(rx, |img| { *slot.lock().unwrap() = Some(img); repaint.request_repaint(); }, &key));
            Self { frames, latest, need_key, texture: None, ctx: ctx.clone() }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{Sender, SyncSender};
    use std::sync::Arc;

    use client::video::capture::Capture;
    use client::video::EncodedFrame;

    pub struct Mac {
        pub capture: Option<Capture>,
        pub frames_in: Sender<EncodedFrame>,
        /// The viewer also shows our own share: our encoded frames are copied into it, so the preview is what viewers get.
        pub preview: SyncSender<EncodedFrame>,
        pub force_idr: Arc<AtomicBool>,
    }
}

impl Share {
    /// Creates the channels the session needs; pass the returned options to `session::Options`.
    pub fn new(ctx: &egui::Context) -> (Self, VideoOptions) {
        #[cfg(target_os = "macos")]
        {
            let (frames_in, input) = std::sync::mpsc::channel();
            let view = viewer::Viewer::new(ctx);
            let video = VideoOptions { input: Some(input), output: Some(view.frames.clone()), ..Default::default() };
            let mac = mac::Mac { capture: None, frames_in, preview: view.frames.clone(), force_idr: video.force_idr.clone() };
            (Self { confirmed: false, view, mac }, video)
        }
        #[cfg(windows)]
        {
            let view = viewer::Viewer::new(ctx);
            let video = VideoOptions { output: Some(view.frames.clone()), ..Default::default() };
            (Self { confirmed: false, view }, video)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        { let _ = ctx; (Self { confirmed: false }, VideoOptions::default()) }
    }

    pub fn is_capturing(&self) -> bool {
        #[cfg(target_os = "macos")]
        { self.mac.capture.is_some() }
        #[cfg(not(target_os = "macos"))]
        { false }
    }

    /// Start capturing the main display and take the share slot. macOS asks for Screen Recording permission the
    /// first time; until it is granted the capture fails with an error that says so.
    pub fn start(&mut self, cmd: &UnboundedSender<Cmd>) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            // Copy every encoded frame to the session (send) and to our own decoder (preview); a full decoder queue only
            // costs the preview a few frames until the next keyframe.
            let (cap_tx, cap_rx) = std::sync::mpsc::channel::<client::video::EncodedFrame>();
            let (to_session, preview) = (self.mac.frames_in.clone(), self.mac.preview.clone());
            let c = client::video::capture::Capture::start(Default::default(), cap_tx, self.mac.force_idr.clone())?;
            std::thread::spawn(move || for f in cap_rx { let _ = preview.try_send(f.clone()); if to_session.send(f).is_err() { break; } });
            self.mac.capture = Some(c);
            let _ = cmd.send(Cmd::ShareStart);
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        { let _ = cmd; Err("Screen sharing is not available on this platform yet".into()) }
    }

    /// Stop on the user's request.
    pub fn stop(&mut self, cmd: &UnboundedSender<Cmd>) {
        if self.end_capture() { let _ = cmd.send(Cmd::ShareStop); }
    }

    /// Call with the session's `sharing` flag. True once, when a capture that held the slot lost it to another member.
    pub fn lost_slot(&mut self, sharing: bool) -> bool {
        if !self.is_capturing() { self.confirmed = false; return false; }
        if sharing { self.confirmed = true; return false; }
        self.confirmed && self.end_capture()
    }

    /// Stop capture only (the share slot is already gone). True if a capture was running.
    pub fn end_capture(&mut self) -> bool {
        self.confirmed = false;
        #[cfg(target_os = "macos")]
        { self.mac.capture.take().is_some() }
        #[cfg(not(target_os = "macos"))]
        { false }
    }

    /// Call every frame: picks up a new picture and asks for a keyframe if decoding failed. Returns the picture
    /// to show, if there is one.
    pub fn picture(&mut self, cmd: &UnboundedSender<Cmd>) -> Option<&egui::TextureHandle> {
        #[cfg(any(target_os = "macos", windows))]
        {
            use std::sync::atomic::Ordering::Relaxed;
            let m = &mut self.view;
            if m.need_key.swap(false, Relaxed) { let _ = cmd.send(Cmd::KeyframeNeeded); }
            if let Some(img) = m.latest.lock().unwrap().take() {
                match &mut m.texture {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => m.texture = Some(m.ctx.load_texture("shared-screen", img, egui::TextureOptions::LINEAR)),
                }
            }
            m.texture.as_ref()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        { let _ = cmd; None }
    }

    /// Forget the last picture (nobody shares any more).
    pub fn clear_picture(&mut self) {
        #[cfg(any(target_os = "macos", windows))]
        { self.view.texture = None; *self.view.latest.lock().unwrap() = None; }
    }
}
