//! Headless echo-cancellation test (run with `--features aec`). Alice talks (far end). Bob's "room" feeds his
//! speaker output back into his microphone with a delay and a two-tap echo path, plus optional near-end speech.
//! What Alice hears of her own voice (echo), and whether Bob's own voice survives during double talk, is measured
//! with the canceller off and on. Speech comes from macOS `say` when available, otherwise a synthetic stand-in.
#![cfg(feature = "aec")]
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use client::audio::FRAME;
use client::session::{spawn, Cmd, Options, State};

const SECS: usize = 18;
const MEASURE_LAST: usize = 7 * 50; // frames (7 s) after the canceller has converged

fn wav_samples(path: &std::path::Path) -> Option<Vec<f32>> {
    let b = std::fs::read(path).ok()?;
    let mut i = 12;
    while i + 8 <= b.len() {
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
        if &b[i..i + 4] == b"data" {
            let d = &b[i + 8..(i + 8 + len).min(b.len())];
            return Some(d.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect());
        }
        i += 8 + len + (len & 1);
    }
    None
}

/// Real speech from the macOS synthesizer, or None.
fn say(voice: &str, text: &str, tag: &str) -> Option<Vec<f32>> {
    let dir = std::env::temp_dir().join(format!("echo-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let (a, w) = (dir.join("s.aiff"), dir.join("s.wav"));
    let ok = std::process::Command::new("say").args(["-v", voice, "-o"]).arg(&a).arg(text).status().ok()?.success()
        && std::process::Command::new("afconvert").args(["-f", "WAVE", "-d", "LEI16@48000", "-c", "1"]).arg(&a).arg(&w).status().ok()?.success();
    let r = if ok { wav_samples(&w) } else { None };
    let _ = std::fs::remove_dir_all(&dir);
    r
}

/// Stand-in speech: harmonic tone with wandering pitch, syllable-rate amplitude and pauses, plus breath noise.
fn synthetic(seed: u64, len: usize) -> Vec<f32> {
    let mut s = seed | 1;
    let mut r = move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; (s >> 11) as f32 / (1u64 << 53) as f32 };
    let (mut ph, mut f0) = (0.0f32, 120.0 + seed as f32 % 60.0);
    (0..len).map(|i| {
        if i % 2400 == 0 { f0 = (f0 + (r() - 0.5) * 40.0).clamp(90.0, 220.0); }
        let syll = ((i as f32 / 48000.0) * 2.0 * std::f32::consts::PI * 3.5).sin().max(0.0);
        let pause = if (i / 24000) % 5 == 4 { 0.0 } else { 1.0 };
        ph += 2.0 * std::f32::consts::PI * f0 / 48000.0;
        let v: f32 = (1..=10).map(|h| (ph * h as f32).sin() / h as f32).sum();
        (0.25 * v * syll * pause + 0.02 * (r() - 0.5)) * 0.8
    }).collect()
}

fn speech(kind: u8) -> (Vec<f32>, &'static str) {
    let (voice, text) = if kind == 0 {
        ("Samantha", "The quick brown fox jumps over the lazy dog. Please call Stella and ask her to bring these things with her from the store. Six spoons of fresh snow peas, five thick slabs of blue cheese, and maybe a snack for her brother Bob.")
    } else {
        ("Daniel", "We are planning a short meeting tomorrow morning to review the numbers. If the schedule slips again, we will need to move the release by two weeks and tell everyone as soon as possible.")
    };
    let tts = if std::env::var_os("ECHO_SYNTHETIC").is_some() { None } else { say(voice, text, &format!("v{kind}")) };
    match tts {
        Some(v) if v.len() > 48000 => (v, "macOS say"),
        _ => (synthetic(7 + kind as u64 * 1000, 48000 * 12), "synthetic"),
    }
}

fn looped(src: &[f32], total: usize) -> Vec<f32> { (0..total).map(|i| src[i % src.len()]).collect() }

/// Microphone side for a member without a room: plays `sig` (or silence) at 20 ms intervals.
fn mic_from(sig: Option<Vec<f32>>) -> Receiver<Vec<f32>> {
    let (tx, rx) = sync_channel::<Vec<f32>>(8);
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        for n in 0usize.. {
            let due = t0 + Duration::from_millis(n as u64 * 20);
            if let Some(w) = due.checked_duration_since(std::time::Instant::now()) { std::thread::sleep(w); }
            let f = match &sig { Some(s) => s[(n * FRAME) % (s.len() - FRAME)..][..FRAME].to_vec(), None => vec![0.0; FRAME] };
            if tx.send(f).is_err() { return; }
        }
    });
    rx
}

/// Bob's room: every frame his session plays is also the clock. His microphone hears `near` plus an echo of the
/// speaker output: 55 ms delay at gain 0.5 and a weaker reflection at 62 ms.
fn room(near: Option<Vec<f32>>, hard: bool, aec: Option<Arc<client::audio::aec::Aec>>) -> (SyncSender<Vec<f32>>, Receiver<Vec<f32>>) {
    let (spk_tx, spk_rx) = sync_channel::<Vec<f32>>(64);
    let (mic_tx, mic_rx) = sync_channel::<Vec<f32>>(8);
    std::thread::spawn(move || {
        let (d1, d2) = (55 * 48, 62 * 48);
        let keep = d2 + 4000;
        let mut hist: Vec<f32> = vec![0.0; keep];
        let (mut n, mut drift) = (0usize, 0.0f64);
        while let Ok(mut spk) = spk_rx.recv() {
            // Hard room: a cheap speaker that distorts, and an echo path that stretches by 200 ppm (clock drift).
            // The device layer tells the canceller what is being played, then cleans what the microphone heard.
            if let Some(a) = &aec { a.process_render(&spk); }
            if hard { for x in spk.iter_mut() { *x = (3.0 * *x).tanh() / 3.0; } }
            let base = hist.len();
            hist.extend_from_slice(&spk);
            let at = |pos: f64| { let k = pos.floor() as usize; let f = (pos - k as f64) as f32; hist[k] * (1.0 - f) + hist[k + 1] * f };
            let mic: Vec<f32> = (0..FRAME).map(|i| {
                let d = if hard { drift } else { 0.0 };
                let echo = 0.5 * at((base + i - d1) as f64 - d) + 0.15 * at((base + i - d2) as f64 - d);
                let ne = near.as_ref().map_or(0.0, |s| s[(n * FRAME + i) % s.len()]);
                ne + echo
            }).collect();
            hist.drain(..base + FRAME - keep);
            drift += FRAME as f64 * 200e-6;
            n += 1;
            let mut mic = mic;
            if let Some(a) = &aec { a.process_capture(&mut mic); }
            if mic_tx.try_send(mic).is_err() { /* session not reading: drop */ }
        }
    });
    (spk_tx, mic_rx)
}

fn recorder() -> (SyncSender<Vec<f32>>, Arc<Mutex<Vec<Vec<f32>>>>) {
    let (tx, rx) = sync_channel::<Vec<f32>>(64);
    let log: Arc<Mutex<Vec<Vec<f32>>>> = Default::default();
    let l2 = log.clone();
    std::thread::spawn(move || { while let Ok(f) = rx.recv() { l2.lock().unwrap().push(f); } });
    (tx, log)
}

fn energy(frames: &[Vec<f32>]) -> f64 { frames.iter().flatten().map(|x| (*x as f64).powi(2)).sum::<f64>() / (frames.len().max(1) * FRAME) as f64 }

/// Run one call of SECS seconds. Returns what Alice heard (frames) and Bob's final state.
async fn scenario(aec: bool, hard: bool, far: Option<Vec<f32>>, near: Option<Vec<f32>>) -> (Vec<Vec<f32>>, State) {
    let cfg = sfu::config::Config::parse(r#"
[server]
bind = "127.0.0.1:0"
advertise = "127.0.0.1:0"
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
"#).unwrap();
    let srv = sfu::start(cfg, None).await.unwrap();
    let url = format!("ws://{}/ws", srv.http_addr);
    let (a_play, a_log) = recorder();
    let aec = if aec { client::audio::aec::Aec::new().map(Arc::new) } else { None };
    let (b_spk, b_mic) = room(near, hard, aec.clone());
    let alice = spawn(Options { server: url.clone(), channel: "general".into(), token: "alice-token-0123456789abcdef".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic_from(far), playout: a_play, aec: None, video: Default::default() });
    let bob = spawn(Options { server: url, channel: "general".into(), token: "bob-token-0123456789abcdefgh".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: b_mic, playout: b_spk, aec, video: Default::default() });
    tokio::time::sleep(Duration::from_secs(SECS as u64)).await;
    let st = bob.state.borrow().clone();
    let _ = alice.cmd.send(Cmd::Leave);
    let _ = bob.cmd.send(Cmd::Leave);
    let frames = a_log.lock().unwrap().clone();
    (frames, st)
}

fn db(a: f64, b: f64) -> f64 { 10.0 * (a / b.max(1e-12)).log10() }

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn canceller_removes_echo_and_keeps_near_end_speech() {
    let (far_src, far_kind) = speech(0);
    let (near_src, near_kind) = speech(1);
    eprintln!("speech: far {far_kind} ({:.1} s), near {near_kind} ({:.1} s)", far_src.len() as f32 / 48000.0, near_src.len() as f32 / 48000.0);
    let total = SECS * 48000 + FRAME * 10;
    let (far, near) = (looped(&far_src, total), looped(&near_src, total));
    let ((off, _), (on, on_state), (ne_only, _), (dt, dt_state)) = tokio::join!(
        scenario(false, false, Some(far.clone()), None),
        scenario(true, false, Some(far.clone()), None),
        scenario(true, false, None, Some(near.clone())),
        scenario(true, false, Some(far), Some(near)),
    );
    let last = |f: &Vec<Vec<f32>>| f[f.len() - MEASURE_LAST..].to_vec();
    let (e_off, e_on, e_ne, e_dt) = (energy(&last(&off)), energy(&last(&on)), energy(&last(&ne_only)), energy(&last(&dt)));
    let reduction = db(e_off, e_on);
    let near_kept = db(e_dt, e_ne);
    eprintln!("echo heard by Alice: off {:.1} dB re full scale, on {:.1} dB => reduction {reduction:.1} dB", db(e_off, 1.0), db(e_on, 1.0));
    eprintln!("near-end alone {:.1} dB, double talk {:.1} dB => double talk vs near-end {near_kept:+.1} dB", db(e_ne, 1.0), db(e_dt, 1.0));
    eprintln!("canceller says: echo-only {:?} dB ERLE, delay {:?} ms; double-talk ERLE {:?} dB", on_state.aec_erle_db, on_state.aec_delay_ms, dt_state.aec_erle_db);
    assert!(on_state.aec_active, "canceller not active");
    assert!(e_off > 1e-4, "no echo reached Alice without cancellation, test is not measuring anything");
    assert!(reduction >= 20.0, "echo reduction only {reduction:.1} dB");
    // Near-end speech must not be cut: within about 3 dB below the near-end-only level, and not hugely above (residual echo).
    assert!(near_kept > -3.0 && near_kept < 3.0, "double talk level {near_kept:+.1} dB vs near-end alone");
}

/// Same measurements with a distorting speaker and 200 ppm drift in the echo path. Looser limits: this is the
/// closest a headless test gets to real hardware, and it is still a simulation.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn canceller_copes_with_distortion_and_drift() {
    let (far_src, _) = speech(0);
    let (near_src, _) = speech(1);
    let total = SECS * 48000 + FRAME * 10;
    let (far, near) = (looped(&far_src, total), looped(&near_src, total));
    let ((off, _), (on, on_state), (ne_only, _), (dt, _)) = tokio::join!(
        scenario(false, true, Some(far.clone()), None),
        scenario(true, true, Some(far.clone()), None),
        scenario(true, true, None, Some(near.clone())),
        scenario(true, true, Some(far), Some(near)),
    );
    let last = |f: &Vec<Vec<f32>>| f[f.len() - MEASURE_LAST..].to_vec();
    let (e_off, e_on, e_ne, e_dt) = (energy(&last(&off)), energy(&last(&on)), energy(&last(&ne_only)), energy(&last(&dt)));
    let (reduction, near_kept) = (db(e_off, e_on), db(e_dt, e_ne));
    eprintln!("HARD room: echo reduction {reduction:.1} dB (off {:.1}, on {:.1} dB re full scale); double talk vs near-end {near_kept:+.1} dB; canceller ERLE {:?} dB, delay {:?} ms", db(e_off, 1.0), db(e_on, 1.0), on_state.aec_erle_db, on_state.aec_delay_ms);
    assert!(e_off > 1e-4);
    assert!(reduction >= 15.0, "echo reduction only {reduction:.1} dB");
    assert!(near_kept > -4.0 && near_kept < 3.0, "double talk level {near_kept:+.1} dB vs near-end alone");
}
