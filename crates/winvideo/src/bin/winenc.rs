//! Encode a synthetic clip with Media Foundation and write Annex B; check it with `h264check`.
//! winenc --out clip.h264   (1280x720, 30 fps, 3 s, one forced IDR in the middle)
#[cfg(windows)]
fn main() {
    use std::io::Write;
    let args: Vec<String> = std::env::args().collect();
    let out = args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| "clip.h264".into());
    let (w, h) = (1280usize, 720usize);
    let mut enc = winvideo::Encoder::new(winvideo::Config { width: w as u32, height: h as u32, fps: 30, bitrate_bps: 3_000_000, idr_interval_s: 2 }).expect("encoder");
    let mut frames = vec![];
    for n in 0..90usize {
        let mut nv12 = vec![128u8; w * h * 3 / 2];
        for (i, px) in nv12[..w * h].iter_mut().enumerate() { *px = (16 + (i % w + i / w + n * 4) % 200) as u8; }
        frames.extend(enc.encode(&nv12, n as i64 * 1000 / 30, n == 45).expect("encode"));
    }
    frames.extend(enc.finish().expect("drain"));
    let mut f = std::fs::File::create(&out).expect("create output");
    for fr in &frames { f.write_all(&fr.data).expect("write"); }
    let keys = frames.iter().filter(|f| f.keyframe).count();
    println!("frames={} keyframes={keys} -> {out}", frames.len());
    // The forced IDR at frame 45 restarts the 60 frame interval, so the keyframes are exactly frames 0 and 45.
    assert!(frames.len() == 90 && keys == 2 && frames[45].keyframe, "expected 90 frames with keyframes at 0 and 45");
}

#[cfg(not(windows))]
fn main() { eprintln!("winenc runs on Windows only"); }
