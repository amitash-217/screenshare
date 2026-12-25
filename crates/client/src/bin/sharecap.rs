//! Step 4a: capture the main display with ScreenCaptureKit, encode with VideoToolbox, write Annex B, print the report.
//! sharecap --out cap.h264 --seconds 6 --fps 30 --bitrate 4000000 --max-width 1920 --max-height 1080
//! Needs the Screen Recording permission for the terminal (macOS asks on first use).
#[cfg(target_os = "macos")]
fn main() {
    use client::video::{analyze, vt_encoder::{Config, Encoder}};
    use screencapturekit::prelude::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    let a: Vec<String> = std::env::args().collect();
    let arg = |n: &str, d: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1).cloned()).unwrap_or_else(|| d.to_string());
    let fps: u32 = arg("--fps", "30").parse().unwrap();
    let secs: u64 = arg("--seconds", "6").parse().unwrap();
    let bitrate: u32 = arg("--bitrate", "4000000").parse().unwrap();
    let (max_w, max_h): (f64, f64) = (arg("--max-width", "1920").parse().unwrap(), arg("--max-height", "1080").parse().unwrap());
    let out_path = arg("--out", "cap.h264");

    let content = SCShareableContent::get().expect("shareable content (is Screen Recording allowed for this terminal?)");
    let display = content.displays().into_iter().next().expect("no display");
    // Fit inside max size, keep the aspect ratio, even dimensions (H.264 needs them).
    let scale = (max_w / display.width() as f64).min(max_h / display.height() as f64).min(1.0);
    let even = |v: f64| ((v * scale) as u32) & !1;
    let (w, h) = (even(display.width() as f64), even(display.height() as f64));
    println!("display {}x{}, encoding {w}x{h} at {fps} fps, {} kbit/s", display.width(), display.height(), bitrate / 1000);

    let filter = SCContentFilter::create().with_display(&display).with_excluding_windows(&[]).build().expect("filter");
    let config = SCStreamConfiguration::new()
        .with_width(w).with_height(h)
        .with_pixel_format(PixelFormat::YCbCr_420v)
        .with_shows_cursor(true)
        .with_queue_depth(3)
        .with_minimum_frame_interval(&CMTime::new(1, fps as i32));

    let (tx, rx) = std::sync::mpsc::channel();
    let enc = Encoder::new(Config { width: w as i32, height: h as i32, fps, bitrate_bps: bitrate, idr_interval_s: 2 }, tx).expect("encoder");

    #[repr(C)]
    struct Timebase { numer: u32, denom: u32 }
    extern "C" { fn mach_absolute_time() -> u64; fn mach_timebase_info(i: *mut Timebase) -> i32; }
    let tb = { let mut t = Timebase { numer: 0, denom: 0 }; unsafe { mach_timebase_info(&mut t) }; t };
    let delays: Arc<Mutex<Vec<f64>>> = Default::default();
    struct Handler { delays: Arc<Mutex<Vec<f64>>>, tb: Timebase, enc: Mutex<Encoder>, t0: Instant, in_times: Arc<Mutex<Vec<(i64, Instant)>>>, errors: Arc<Mutex<u32>> }
    impl SCStreamOutputTrait for Handler {
        fn did_output_sample_buffer(&self, sample: CMSampleBuffer, _t: SCStreamOutputType) {
            let Some(pb) = sample.pixel_buffer() else { return }; // status frames (idle screen) carry no pixels
            // ScreenCaptureKit's display time is the mach time at which the frame was on screen: how late it reaches us.
            if let Some(dt) = sample.display_time() {
                let now = unsafe { mach_absolute_time() };
                self.delays.lock().unwrap().push((now as i64 - dt as i64) as f64 * self.tb.numer as f64 / self.tb.denom as f64 / 1e6);
            }
            let now = Instant::now();
            let pts = now.duration_since(self.t0).as_millis() as i64;
            self.in_times.lock().unwrap().push((pts, now));
            let pbr = unsafe { &*(pb.as_ptr() as *const objc2_core_video::CVPixelBuffer) };
            if self.enc.lock().unwrap().encode(pbr, pts, false).is_err() { *self.errors.lock().unwrap() += 1; }
        }
    }
    let in_times = Arc::new(Mutex::new(vec![]));
    let errors = Arc::new(Mutex::new(0));
    let t0 = Instant::now();
    let mut stream = SCStream::new(&filter, &config).expect("stream");
    stream.add_output_handler(Handler { delays: delays.clone(), tb, enc: Mutex::new(enc), t0, in_times: in_times.clone(), errors: errors.clone() }, SCStreamOutputType::Screen).expect("add handler");
    stream.start_capture().expect("start capture");
    std::thread::sleep(Duration::from_secs(secs));
    stream.stop_capture().expect("stop capture");
    drop(stream); // drops the handler and with it the encoder, which waits for pending frames

    let frames: Vec<_> = rx.try_iter().collect();
    let times = in_times.lock().unwrap();
    let mut f = std::fs::File::create(&out_path).unwrap();
    for fr in &frames { f.write_all(&fr.data).unwrap(); }
    let c = analyze(frames.iter().map(|f| &f.data[..]));
    let bytes: usize = frames.iter().map(|f| f.data.len()).sum();
    println!("captured={} encoded={} encode_errors={} idr={} max_idr_gap={}", times.len(), frames.len(), errors.lock().unwrap(), c.idr_frames, c.max_idr_gap);
    println!("profile_level_id={:#08x} bitrate={:.2} Mbps over {secs}s", c.profile_level_id(), bytes as f64 * 8.0 / secs as f64 / 1e6);
    if c.errors.is_empty() { println!("CONFORMANCE OK"); } else { for e in &c.errors { println!("CONFORMANCE ERROR: {e}"); } }
    let mut d = delays.lock().unwrap().clone();
    if !d.is_empty() {
        d.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let q = |p: f64| d[((d.len() - 1) as f64 * p) as usize];
        println!("screen to our callback (capture delivery): {} frames, p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms", d.len(), q(0.5), q(0.95), q(1.0));
    }
    println!("wrote {out_path}");
}

#[cfg(not(target_os = "macos"))]
fn main() { eprintln!("sharecap needs macOS (ScreenCaptureKit)"); }
