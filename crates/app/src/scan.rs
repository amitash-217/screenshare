//! Read a join code (server, channel, token) from a QR code held up to the webcam.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};
use proto::JoinCode;

#[derive(Default)]
pub struct Seen {
    /// The newest camera picture, until the window takes it.
    pub picture: Option<egui::ColorImage>,
    pub code: Option<JoinCode>,
    pub message: Option<String>,
}

/// The camera runs on its own thread until this is dropped.
pub struct Scanner {
    pub seen: Arc<Mutex<Seen>>,
    pub preview: Option<egui::TextureHandle>,
    stop: Arc<AtomicBool>,
}

impl Drop for Scanner {
    fn drop(&mut self) { self.stop.store(true, Relaxed); }
}

impl Scanner {
    pub fn start(ctx: &egui::Context) -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (out, stopped, ctx) = (seen.clone(), stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = run(&out, &stopped, &ctx) {
                out.lock().unwrap().message = Some(format!("Camera: {e}"));
                ctx.request_repaint();
            }
        });
        Self { seen, preview: None, stop }
    }
}

fn run(out: &Mutex<Seen>, stop: &AtomicBool, ctx: &egui::Context) -> Result<(), String> {
    // macOS asks the user the first time; elsewhere this answers at once.
    if !nokhwa::nokhwa_check() {
        let (tx, rx) = std::sync::mpsc::channel();
        nokhwa::nokhwa_initialize(move |granted| { let _ = tx.send(granted); });
        if !rx.recv_timeout(Duration::from_secs(60)).unwrap_or(false) {
            return Err("permission was not given. Allow the camera in the system's privacy settings.".into());
        }
    }
    let format = RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
    let mut camera = nokhwa::Camera::new(CameraIndex::Index(0), format).map_err(|e| e.to_string())?;
    camera.open_stream().map_err(|e| e.to_string())?;
    while !stop.load(Relaxed) {
        let image = camera.frame().and_then(|f| f.decode_image::<RgbFormat>()).map_err(|e| e.to_string())?;
        let (w, h) = (image.width() as usize, image.height() as usize);
        let rgb = image.into_raw();
        let grey: Vec<u8> = rgb.chunks_exact(3).map(|p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8).collect();
        let text = read_qr(w, h, &grey);
        let mut seen = out.lock().unwrap();
        seen.picture = Some(egui::ColorImage::from_rgb([w, h], &rgb));
        match text.as_deref().map(join_code) {
            Some(Some(code)) => { seen.code = Some(code); ctx.request_repaint(); return Ok(()); }
            Some(None) => seen.message = Some("That QR code is not a join code".into()),
            None => {}
        }
        drop(seen);
        ctx.request_repaint();
    }
    Ok(())
}

/// The first QR code in a greyscale picture. A terminal with a light theme prints codes inverted, so both are tried.
fn read_qr(w: usize, h: usize, grey: &[u8]) -> Option<String> {
    [false, true].into_iter().find_map(|invert| {
        let mut picture = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| if invert { 255 - grey[y * w + x] } else { grey[y * w + x] });
        picture.detect_grids().iter().find_map(|g| g.decode().ok().map(|(_, text)| text))
    })
}

fn join_code(text: &str) -> Option<JoinCode> {
    let code: JoinCode = serde_json::from_str(text).ok()?;
    let ok = (code.server.starts_with("ws://") || code.server.starts_with("wss://")) && !code.channel.is_empty() && !code.token.is_empty();
    ok.then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_join_code_from_a_picture_either_way_up() {
        let text = r#"{"server":"wss://example.test/ws","channel":"general","token":"0123456789abcdef0123456789abcdef"}"#;
        let qr = qrcode::QrCode::new(text).unwrap();
        let (n, scale, quiet) = (qr.width(), 4, 16);
        let side = n * scale + quiet * 2;
        let cells = qr.to_colors();
        let grey: Vec<u8> = (0..side * side).map(|i| {
            let (x, y) = (i % side, i / side);
            let inside = (quiet..side - quiet).contains(&x) && (quiet..side - quiet).contains(&y);
            if inside && cells[(y - quiet) / scale * n + (x - quiet) / scale] == qrcode::Color::Dark { 0 } else { 255 }
        }).collect();
        let inverted: Vec<u8> = grey.iter().map(|p| 255 - p).collect();
        for picture in [grey, inverted] {
            assert_eq!(read_qr(side, side, &picture).as_deref().and_then(join_code).map(|c| c.channel).as_deref(), Some("general"));
        }
        assert!(join_code(r#"{"server":"http://x","channel":"c","token":"t"}"#).is_none());
    }
}
