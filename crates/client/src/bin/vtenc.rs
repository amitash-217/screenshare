//! Encode a synthetic clip with VideoToolbox, write Annex B to a file, print the conformance report.
//! vtenc --out clip.h264 --seconds 6 --width 1920 --height 1080 --fps 30 --bitrate 4000000
#[cfg(target_os = "macos")]
fn main() {
    use client::video::{analyze, vt_encoder::{test_frame, Config, Encoder}};
    use std::io::Write;
    let a: Vec<String> = std::env::args().collect();
    let arg = |n: &str, d: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1).cloned()).unwrap_or_else(|| d.to_string());
    let (w, h): (i32, i32) = (arg("--width", "1920").parse().unwrap(), arg("--height", "1080").parse().unwrap());
    let fps: u32 = arg("--fps", "30").parse().unwrap();
    let secs: u32 = arg("--seconds", "6").parse().unwrap();
    let bitrate: u32 = arg("--bitrate", "4000000").parse().unwrap();
    let out_path = arg("--out", "clip.h264");

    let (tx, rx) = std::sync::mpsc::channel();
    let enc = Encoder::new(Config { width: w, height: h, fps, bitrate_bps: bitrate, idr_interval_s: 2 }, tx).expect("encoder");
    let t0 = std::time::Instant::now();
    for n in 0..fps * secs {
        let pb = test_frame(w as usize, h as usize, n);
        enc.encode(&pb, (n as i64) * 1000 / fps as i64, false).expect("encode");
    }
    enc.flush();
    let enc_time = t0.elapsed();
    drop(enc);
    let frames: Vec<_> = rx.try_iter().collect();
    let mut f = std::fs::File::create(&out_path).unwrap();
    for fr in &frames { f.write_all(&fr.data).unwrap(); }
    let c = analyze(frames.iter().map(|f| &f.data[..]));
    let bytes: usize = frames.iter().map(|f| f.data.len()).sum();
    println!("frames={} idr={} idr_with_sps_pps={} b_slices={} max_idr_gap={} frames", c.frames, c.idr_frames, c.idr_with_sps_pps, c.b_slices, c.max_idr_gap);
    println!("profile_level_id={:#08x} (profile_idc={} flags={:#04x} level_idc={})", c.profile_level_id(), c.profile_idc, c.constraint_flags, c.level_idc);
    println!("bitrate={:.2} Mbps, encode wall time {:.2}s for {:.1}s of video", bytes as f64 * 8.0 / secs as f64 / 1e6, enc_time.as_secs_f64(), secs as f64);
    if c.errors.is_empty() { println!("CONFORMANCE OK"); } else { for e in &c.errors { println!("CONFORMANCE ERROR: {e}"); } std::process::exit(1); }
}

#[cfg(not(target_os = "macos"))]
fn main() { eprintln!("vtenc needs macOS (VideoToolbox); the Windows encoder arrives with the Windows work"); }
