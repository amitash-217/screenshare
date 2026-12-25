//! Capture the primary monitor for a few seconds and write Annex B. `wincap --out screen.h264 --seconds 3`
#[cfg(windows)]
fn main() {
    use std::io::Write;
    let args: Vec<String> = std::env::args().collect();
    let arg = |n: &str, d: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| d.to_string());
    let (out, seconds) = (arg("--out", "screen.h264"), arg("--seconds", "3").parse::<u64>().expect("seconds"));
    let (tx, rx) = std::sync::mpsc::channel();
    let capture = winvideo::capture::Capture::start(Default::default(), tx, Default::default()).expect("capture");
    std::thread::sleep(std::time::Duration::from_secs(seconds));
    drop(capture);
    let frames: Vec<_> = rx.try_iter().collect();
    let mut f = std::fs::File::create(&out).expect("create output");
    for fr in &frames { f.write_all(&fr.data).expect("write"); }
    println!("frames={} keyframes={} -> {out}", frames.len(), frames.iter().filter(|f| f.keyframe).count());
    assert!(!frames.is_empty() && frames[0].keyframe, "no frames captured");
}

#[cfg(not(windows))]
fn main() { eprintln!("wincap runs on Windows only"); }
