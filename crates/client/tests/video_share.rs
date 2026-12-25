//! Headless screen-share test (macOS): alice shares a synthetic 1280x720 screen through an in-process SFU,
//! bob and a late joiner carol decode it with VideoToolbox, then bob takes the share over.
#![cfg(target_os = "macos")]
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::session::{spawn, Cmd, Handle, Options, VideoOptions};
use client::video::vt_decoder::Decoder;
use client::video::vt_encoder::{test_frame, Config, Encoder};

const W: usize = 1280;
const H: usize = 720;

#[derive(Default)]
struct Seen { frames: AtomicU64, errors: AtomicU64, first: Mutex<Option<Instant>>, size: Mutex<(usize, usize)> }

fn viewer(token: &str, url: &str) -> (Handle, Arc<Seen>) {
    let (out_tx, out_rx) = sync_channel(8);
    let seen: Arc<Seen> = Default::default();
    let s2 = seen.clone();
    std::thread::spawn(move || {
        let (ftx, frx) = channel();
        let mut dec = Decoder::new(ftx);
        while let Ok(f) = out_rx.recv() {
            let f: client::video::EncodedFrame = f;
            if dec.decode(&f.data, f.pts_ms).is_err() { s2.errors.fetch_add(1, Relaxed); }
            for d in frx.try_iter() {
                s2.first.lock().unwrap().get_or_insert_with(Instant::now);
                *s2.size.lock().unwrap() = (d.width, d.height);
                assert_eq!(d.bgra.len(), d.width * d.height * 4);
                s2.frames.fetch_add(1, Relaxed);
            }
        }
    });
    let (_mic_tx, mic) = sync_channel(1);
    let (play, _p) = sync_channel(64);
    std::thread::spawn(move || { let _keep = _p; std::thread::sleep(Duration::from_secs(120)); });
    let h = spawn(Options { server: url.into(), channel: "general".into(), token: token.into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic, playout: play, aec: None,
        video: VideoOptions { output: Some(out_tx), ..Default::default() } });
    std::mem::forget(_mic_tx);
    (h, seen)
}

async fn until(h: &Handle, secs: u64, ok: impl Fn(&client::session::State) -> bool) -> bool {
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < end {
        if ok(&h.state.borrow()) { return true; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_late_join_and_takeover() {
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
[[member]]
name = "carol"
token = "carol-token-0123456789abcdefg"
"#)).unwrap();
    let srv = sfu::start(cfg, None).await.unwrap();
    let url = format!("ws://{}/ws", srv.http_addr);

    // Alice: a synthetic screen, 30 fps, answering keyframe requests through `force_idr`.
    let (vin_tx, vin_rx) = std::sync::mpsc::channel();
    let force = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f2 = force.clone();
    std::thread::spawn(move || {
        let enc = Encoder::new(Config { width: W as i32, height: H as i32, fps: 30, bitrate_bps: 3_000_000, idr_interval_s: 2 }, vin_tx).unwrap();
        let t0 = Instant::now();
        for n in 0u32.. {
            let due = t0 + Duration::from_millis(n as u64 * 1000 / 30);
            if let Some(w) = due.checked_duration_since(Instant::now()) { std::thread::sleep(w); }
            let pb = test_frame(W, H, n);
            if enc.encode(&pb, n as i64 * 1000 / 30, f2.swap(false, Relaxed)).is_err() { break; }
            if n > 30 * 40 { break; }
        }
    });
    let (_mic_tx, mic) = sync_channel(1);
    let (play, _p) = sync_channel(64);
    std::thread::spawn(move || { let _keep = _p; std::thread::sleep(Duration::from_secs(120)); });
    let alice = spawn(Options { server: url.clone(), channel: "general".into(), token: "alice-token-0123456789abcdef".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic, playout: play, aec: None,
        video: VideoOptions { input: Some(vin_rx), force_idr: force, output: None } });
    std::mem::forget(_mic_tx);
    let (bob, bob_seen) = viewer("bob-token-0123456789abcdefgh", &url);
    assert!(until(&alice, 8, |s| s.connected).await && until(&bob, 8, |s| s.connected).await, "not connected");
    assert!(until(&alice, 3, |s| s.members.len() == 2).await, "presence missing");

    // 1. Alice shares; bob decodes frames of the right size.
    alice.cmd.send(Cmd::ShareStart).unwrap();
    assert!(until(&alice, 2, |s| s.sharing).await);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let n = bob_seen.frames.load(Relaxed);
    eprintln!("bob decoded {n} frames in 3 s, errors {}, size {:?}", bob_seen.errors.load(Relaxed), bob_seen.size.lock().unwrap());
    assert!(n >= 60, "bob decoded only {n} frames");
    assert_eq!(*bob_seen.size.lock().unwrap(), (W, H));
    assert!(alice.state.borrow().video_frames_sent >= 60);

    // 2. A late joiner gets a picture soon after it connects.
    let t_join = Instant::now();
    let (carol, carol_seen) = viewer("carol-token-0123456789abcdefg", &url);
    assert!(until(&carol, 8, |s| s.connected).await, "carol not connected");
    let end = Instant::now() + Duration::from_secs(5);
    while carol_seen.first.lock().unwrap().is_none() && Instant::now() < end { tokio::time::sleep(Duration::from_millis(10)).await; }
    let first = carol_seen.first.lock().unwrap().expect("carol never decoded a frame").saturating_duration_since(t_join);
    eprintln!("late joiner: first picture {} ms after joining, errors {}", first.as_millis(), carol_seen.errors.load(Relaxed));
    assert!(first < Duration::from_millis(2500), "late join took {first:?}");

    // 3. Bob takes the share over: alice is told to stop. (Bob has no screen here, so no new frames follow.)
    bob.cmd.send(Cmd::ShareStart).unwrap();
    assert!(until(&alice, 3, |s| !s.sharing).await, "alice was not told she lost the share");
    assert!(until(&bob, 1, |s| s.sharing).await);
}
