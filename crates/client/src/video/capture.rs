//! Screen capture of the main display (ScreenCaptureKit) straight into the VideoToolbox encoder.
//!
//! ScreenCaptureKit only delivers a frame when the screen changes. A still screen would give the SFU no keyframes
//! (the 2 s IDR needs frames; a late joiner's request needs a frame to answer), so the last frame is encoded again
//! when nothing new arrived for `IDLE_REPEAT`, and at once when a keyframe was requested.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use screencapturekit::cv::CVPixelBuffer;
use screencapturekit::prelude::*;

use super::vt_encoder::{Config, Encoder};
use super::EncodedFrame;

const IDLE_REPEAT: Duration = Duration::from_millis(250);

pub struct Settings { pub fps: u32, pub bitrate_bps: u32, pub max_width: u32, pub max_height: u32 }

impl Default for Settings {
    fn default() -> Self { Self { fps: 30, bitrate_bps: 4_000_000, max_width: 1920, max_height: 1080 } }
}

struct Inner {
    enc: Encoder,
    last: Option<CVPixelBuffer>,
    at: Instant,
    pts: i64,
}

struct Shared { inner: Mutex<Inner>, force_idr: Arc<AtomicBool>, t0: Instant }

impl Shared {
    /// Encode `pb` (or the stored last frame when `None`). Presentation times must increase, so a repeat always gets a new one.
    fn encode(&self, pb: Option<CVPixelBuffer>) {
        let mut i = self.inner.lock().unwrap();
        if let Some(pb) = pb { i.last = Some(pb); } else if i.last.is_none() { return; }
        let pts = (self.t0.elapsed().as_millis() as i64).max(i.pts + 1);
        i.pts = pts;
        i.at = Instant::now();
        let pbr = unsafe { &*(i.last.as_ref().unwrap().as_ptr() as *const objc2_core_video::CVPixelBuffer) };
        let _ = i.enc.encode(pbr, pts, self.force_idr.swap(false, Ordering::Relaxed));
    }
}

struct Handler(Arc<Shared>);
impl SCStreamOutputTrait for Handler {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, _t: SCStreamOutputType) {
        if let Some(pb) = sample.pixel_buffer() { self.0.encode(Some(pb)); } // status frames carry no pixels
    }
}

pub struct Capture { stream: SCStream, stop: Arc<AtomicBool>, repeater: Option<std::thread::JoinHandle<()>> }

impl Capture {
    /// Needs the Screen Recording permission (macOS asks the first time). `sink` receives the encoded frames.
    pub fn start(s: Settings, sink: Sender<EncodedFrame>, force_idr: Arc<AtomicBool>) -> Result<Self, String> {
        let content = SCShareableContent::get().map_err(|e| format!("cannot read the screen list (is Screen Recording allowed?): {e}"))?;
        let display = content.displays().into_iter().next().ok_or("no display")?;
        // Fit inside the max size, keep the aspect ratio, even sides (H.264).
        let scale = (s.max_width as f64 / display.width() as f64).min(s.max_height as f64 / display.height() as f64).min(1.0);
        let even = |v: u32| ((v as f64 * scale) as u32) & !1;
        let (w, h) = (even(display.width()), even(display.height()));
        // Leave this program's own windows out, so the app's preview of the share does not show itself.
        let own: Vec<SCWindow> = content.windows().into_iter()
            .filter(|w| w.owning_application().is_some_and(|a| a.process_id() as u32 == std::process::id())).collect();
        let own: Vec<&SCWindow> = own.iter().collect();
        let filter = SCContentFilter::create().with_display(&display).with_excluding_windows(&own).build().map_err(|e| e.to_string())?;
        let config = SCStreamConfiguration::new()
            .with_width(w).with_height(h)
            .with_pixel_format(PixelFormat::YCbCr_420v)
            .with_shows_cursor(true)
            .with_queue_depth(5) // we keep the last frame, which holds one buffer of the pool
            .with_minimum_frame_interval(&CMTime::new(1, s.fps as i32));
        let enc = Encoder::new(Config { width: w as i32, height: h as i32, fps: s.fps, bitrate_bps: s.bitrate_bps, idr_interval_s: 2 }, sink)?;
        let shared = Arc::new(Shared { inner: Mutex::new(Inner { enc, last: None, at: Instant::now(), pts: -1 }), force_idr, t0: Instant::now() });

        let stop = Arc::new(AtomicBool::new(false));
        let repeater = {
            let (shared, stop) = (shared.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20));
                    let idle = shared.inner.lock().unwrap().at.elapsed();
                    if idle >= IDLE_REPEAT || (idle >= Duration::from_millis(40) && shared.force_idr.load(Ordering::Relaxed)) { shared.encode(None); }
                }
            })
        };
        let mut stream = SCStream::new(&filter, &config).map_err(|e| e.to_string())?;
        stream.add_output_handler(Handler(shared), SCStreamOutputType::Screen).map_err(|e| format!("add handler: {e}"))?;
        stream.start_capture().map_err(|e| format!("start capture: {e}"))?;
        Ok(Self { stream, stop, repeater: Some(repeater) })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stream.stop_capture();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.repeater.take() { let _ = t.join(); }
    }
}
