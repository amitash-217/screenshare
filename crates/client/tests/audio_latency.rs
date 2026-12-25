//! Local voice latency: alice's synthetic microphone emits a short 1 kHz burst once a second; bob's speaker side
//! records when the burst comes out. Covers session timer, Opus, SFU, jitter buffer and mixer on loopback. It does
//! NOT include the device buffers on either side (add the speaker-to-microphone delay the echo canceller reports,
//! about 50 ms on the test MacBook, as the estimate for both devices together). Run with `-- --nocapture`.
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::audio::FRAME;
use client::session::{spawn, Options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_voice_latency() {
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

    // Alice's microphone: one 20 ms burst every 50 frames; remember when each burst frame was handed over.
    let sent: Arc<Mutex<Vec<Instant>>> = Default::default();
    let (mic_tx, mic) = sync_channel::<Vec<f32>>(8);
    let s2 = sent.clone();
    std::thread::spawn(move || {
        let t0 = Instant::now();
        for n in 0u64.. {
            let due = t0 + Duration::from_millis(n * 20);
            if let Some(d) = due.checked_duration_since(Instant::now()) { std::thread::sleep(d); }
            let burst = n % 50 == 25;
            let pcm: Vec<f32> = (0..FRAME).map(|i| if burst { 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48000.0).sin() } else { 0.0 }).collect();
            if burst { s2.lock().unwrap().push(Instant::now()); }
            if mic_tx.send(pcm).is_err() { return; }
        }
    });
    // Bob's speaker: note the arrival time of each frame that is loud.
    let heard: Arc<Mutex<Vec<Instant>>> = Default::default();
    let (play, play_rx) = sync_channel::<Vec<f32>>(64);
    let h2 = heard.clone();
    std::thread::spawn(move || {
        let mut loud_before = false;
        while let Ok(f) = play_rx.recv() {
            let rms = (f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32).sqrt();
            let loud = rms > 0.05;
            if loud && !loud_before { h2.lock().unwrap().push(Instant::now()); }
            loud_before = loud;
        }
    });
    let (_m, bob_mic) = sync_channel(1);
    let (alice_play, _ap) = sync_channel(64);
    std::thread::spawn(move || { let _k = _ap; std::thread::sleep(Duration::from_secs(300)); });
    let alice = spawn(Options { server: url.clone(), channel: "general".into(), token: "alice-token-0123456789abcdef".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic, playout: alice_play, aec: None, video: Default::default() });
    let bob = spawn(Options { server: url, channel: "general".into(), token: "bob-token-0123456789abcdefgh".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: bob_mic, playout: play, aec: None, video: Default::default() });
    for h in [&alice, &bob] {
        let end = Instant::now() + Duration::from_secs(8);
        while !h.state.borrow().connected { assert!(Instant::now() < end, "not connected"); tokio::time::sleep(Duration::from_millis(20)).await; }
    }
    tokio::time::sleep(Duration::from_secs(30)).await;

    let (sent, heard) = (sent.lock().unwrap().clone(), heard.lock().unwrap().clone());
    // Bursts sent before the call was up are lost; match each heard burst to the latest burst sent before it.
    let mut lat: Vec<f64> = heard.iter().filter_map(|h| sent.iter().rev().find(|s| **s <= *h).map(|s| h.duration_since(*s).as_secs_f64() * 1000.0)).collect();
    lat.retain(|l| *l < 500.0);
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert!(lat.len() >= 15, "only {} bursts heard", lat.len());
    let q = |p: f64| lat[((lat.len() - 1) as f64 * p) as usize];
    eprintln!("voice, loopback, no devices: {} bursts, p50 {:.0} ms, p95 {:.0} ms, max {:.0} ms; bob's jitter buffer target {} frames", lat.len(), q(0.5), q(0.95), q(1.0), bob.state.borrow().rx.target);
}
