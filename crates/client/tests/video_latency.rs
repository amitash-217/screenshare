//! Local video latency (macOS): synthetic frames carrying a frame counter in the top row go through the real
//! VideoToolbox encoder, the session, an in-process SFU on loopback, and the VideoToolbox decoder. The viewer reads the
//! counter back from the decoded picture, so every picture is matched to the instant its frame was submitted.
//! This covers encode, send, SFU, receive and decode. It does NOT cover screen capture delivery, the UI, the display,
//! or any real network. Run with `-- --nocapture` to see the numbers.
#![cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::session::{spawn, Cmd, Options, VideoOptions};
use client::video::vt_decoder::Decoder;
use client::video::vt_encoder::{test_frame, Config, Encoder};
use objc2_core_video::{CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress};

const BITS: usize = 24;
const BLOCK: usize = 40;

/// Draw `n` as 24 black/white blocks in the top rows of the luma plane.
fn stamp(pb: &objc2_core_video::CVPixelBuffer, n: u32) {
    unsafe {
        CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags(0));
        let (p, stride) = (CVPixelBufferGetBaseAddressOfPlane(pb, 0) as *mut u8, CVPixelBufferGetBytesPerRowOfPlane(pb, 0));
        for y in 0..BLOCK { for i in 0..BITS { for x in 0..BLOCK {
            *p.add(y * stride + i * BLOCK + x) = if n >> i & 1 == 1 { 235 } else { 16 };
        } } }
        CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags(0));
    }
}

fn read_stamp(bgra: &[u8], w: usize) -> u32 {
    (0..BITS).fold(0, |acc, i| acc | (((bgra[(BLOCK / 2 * w + i * BLOCK + BLOCK / 2) * 4 + 1] > 128) as u32) << i))
}

fn pct(v: &mut Vec<f64>, p: f64) -> f64 { v.sort_by(|a, b| a.partial_cmp(b).unwrap()); v[((v.len() - 1) as f64 * p) as usize] }

async fn run_case(w: usize, h: usize, bitrate: u32, secs: u32) {
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let cfg = sfu::config::Config::parse(&format!(r#"
[server]
bind = "127.0.0.1:{port}"
advertise = "127.0.0.1:{port}"
http = "127.0.0.1:0"
[limits]
connections_per_minute_per_ip = 1000
stun_per_second_per_ip = 100000
[[channel]]
name = "general"
[[member]]
name = "alice"
token = "alice-token-0123456789abcdef"
[[member]]
name = "bob"
token = "bob-token-0123456789abcdefgh"
"#)).unwrap();
    let srv = sfu::start(cfg, None).await.unwrap();
    let url = format!("ws://{}/ws", srv.http_addr);

    let submit: Arc<Mutex<Vec<Option<Instant>>>> = Arc::new(Mutex::new(vec![None; 100_000]));
    let encoded: Arc<Mutex<Vec<Option<Instant>>>> = Arc::new(Mutex::new(vec![None; 100_000]));
    // (counter, access unit arrived at the viewer, picture decoded)
    let got: Arc<Mutex<Vec<(u32, Instant, Instant)>>> = Default::default();

    // Viewer.
    let (out_tx, out_rx) = sync_channel::<client::video::EncodedFrame>(8);
    let g2 = got.clone();
    std::thread::spawn(move || {
        let (ftx, frx) = channel();
        let mut dec = Decoder::new(ftx);
        while let Ok(f) = out_rx.recv() {
            let t_au = Instant::now();
            if dec.decode(&f.data, f.pts_ms).is_err() { continue; }
            for d in frx.try_iter() { g2.lock().unwrap().push((read_stamp(&d.bgra, d.width), t_au, Instant::now())); }
        }
    });
    let (_m1, mic1) = sync_channel(1);
    let (play1, _p1) = sync_channel(64);
    let (_m2, mic2) = sync_channel(1);
    let (play2, _p2) = sync_channel(64);
    std::thread::spawn(move || { let _k = (_p1, _p2); std::thread::sleep(Duration::from_secs(300)); });

    // Sharer: encoder -> (stamp the encoded time) -> session.
    let (enc_tx, enc_rx) = channel::<client::video::EncodedFrame>();
    let (sess_tx, sess_rx) = channel::<client::video::EncodedFrame>();
    let e2 = encoded.clone();
    std::thread::spawn(move || for f in enc_rx {
        e2.lock().unwrap()[((f.pts_ms * 30 + 500) / 1000) as usize] = Some(Instant::now());
        if sess_tx.send(f).is_err() { break; }
    });
    let force = Arc::new(AtomicBool::new(false));
    let alice = spawn(Options { server: url.clone(), channel: "general".into(), token: "alice-token-0123456789abcdef".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic1, playout: play1, aec: None,
        video: VideoOptions { input: Some(sess_rx), force_idr: force.clone(), output: None } });
    let bob = spawn(Options { server: url, channel: "general".into(), token: "bob-token-0123456789abcdefgh".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic2, playout: play2, aec: None,
        video: VideoOptions { output: Some(out_tx), ..Default::default() } });
    for hnd in [&alice, &bob] {
        let end = Instant::now() + Duration::from_secs(8);
        while !hnd.state.borrow().connected { assert!(Instant::now() < end, "not connected"); tokio::time::sleep(Duration::from_millis(20)).await; }
    }
    alice.cmd.send(Cmd::ShareStart).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;

    let s2 = submit.clone();
    let sender = std::thread::spawn(move || {
        let enc = Encoder::new(Config { width: w as i32, height: h as i32, fps: 30, bitrate_bps: bitrate, idr_interval_s: 2 }, enc_tx).unwrap();
        let t0 = Instant::now();
        for n in 0..secs * 30 {
            let due = t0 + Duration::from_millis(n as u64 * 1000 / 30);
            if let Some(d) = due.checked_duration_since(Instant::now()) { std::thread::sleep(d); }
            let pb = test_frame(w, h, n);
            stamp(&pb, n);
            s2.lock().unwrap()[n as usize] = Some(Instant::now());
            enc.encode(&pb, n as i64 * 1000 / 30, force.swap(false, Relaxed)).unwrap();
        }
        enc.flush();
    });
    sender.join().unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;

    let (submit, encoded, got) = (submit.lock().unwrap(), encoded.lock().unwrap(), got.lock().unwrap());
    let (mut total, mut enc_ms, mut net_ms, mut dec_ms) = (vec![], vec![], vec![], vec![]);
    for (n, t_au, t_dec) in got.iter() {
        let (Some(t0), Some(t1)) = (submit[*n as usize], encoded[*n as usize]) else { continue };
        let ms = |a: Instant, b: Instant| b.saturating_duration_since(a).as_secs_f64() * 1000.0;
        total.push(ms(t0, *t_dec)); enc_ms.push(ms(t0, t1)); net_ms.push(ms(t1, *t_au)); dec_ms.push(ms(*t_au, *t_dec));
    }
    let sent = secs * 30;
    eprintln!("{w}x{h} at {} kbit/s, {secs} s: {} of {sent} frames decoded", bitrate / 1000, total.len());
    for (name, v) in [("encode", &mut enc_ms), ("session+SFU+session", &mut net_ms), ("decode", &mut dec_ms), ("TOTAL submit->decoded", &mut total)] {
        eprintln!("  {name:<24} p50 {:5.1} ms   p95 {:5.1} ms   max {:5.1} ms", pct(v, 0.5), pct(v, 0.95), pct(v, 1.0));
    }
    assert!(total.len() as u32 >= sent * 9 / 10, "too few frames arrived");
    assert!(pct(&mut total, 0.95) < 100.0, "loopback p95 over 100 ms");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_video_latency() {
    run_case(1280, 720, 3_000_000, 20).await;
    run_case(1920, 1080, 4_000_000, 20).await;
}
