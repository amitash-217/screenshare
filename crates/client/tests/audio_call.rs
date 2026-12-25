//! Headless voice test: two `Session`s talk through an in-process SFU, with synthetic microphones and speakers
//! and a UDP proxy that adds delay jitter and loss in both directions after the call is up.
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use client::audio::FRAME;
use client::session::{spawn, Cmd, Handle, Options};
use tokio::net::UdpSocket;

/// Loss in per-mille and maximum added delay in ms; both start at 0.
#[derive(Default)]
struct Impair { loss_permille: AtomicU32, jitter_ms: AtomicU32, on: AtomicBool }

fn rnd(state: &Mutex<u64>) -> u64 {
    let mut s = state.lock().unwrap();
    *s ^= *s << 13; *s ^= *s >> 7; *s ^= *s << 17;
    *s
}

/// Forwards datagrams between clients and the SFU, impairing them when `imp.on`.
async fn proxy(front: Arc<UdpSocket>, sfu: SocketAddr, imp: Arc<Impair>) {
    let rng = Arc::new(Mutex::new(0x9E3779B97F4A7C15u64));
    let ups: Arc<Mutex<HashMap<SocketAddr, Arc<UdpSocket>>>> = Default::default();
    let mut buf = vec![0u8; 2048];
    loop {
        let Ok((n, client)) = front.recv_from(&mut buf).await else { continue };
        let up = {
            let mut m = ups.lock().unwrap();
            m.get(&client).cloned()
        };
        let up = match up {
            Some(u) => u,
            None => {
                let u = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
                u.connect(sfu).await.unwrap();
                ups.lock().unwrap().insert(client, u.clone());
                let (u2, front2, imp2, rng2) = (u.clone(), front.clone(), imp.clone(), rng.clone());
                tokio::spawn(async move {
                    let mut b = vec![0u8; 2048];
                    while let Ok(n) = u2.recv(&mut b).await {
                        let f = front2.clone();
                        deliver(b[..n].to_vec(), &imp2, &rng2, move |d| async move { let _ = f.send_to(&d, client).await; });
                    }
                });
                u
            }
        };
        let (imp2, rng2) = (imp.clone(), rng.clone());
        deliver(buf[..n].to_vec(), &imp2, &rng2, move |d| { let up = up.clone(); async move { let _ = up.send(&d).await; } });
    }
}

fn deliver<F, Fut>(data: Vec<u8>, imp: &Impair, rng: &Mutex<u64>, send: F)
where F: FnOnce(Vec<u8>) -> Fut + Send + 'static, Fut: std::future::Future<Output = ()> + Send + 'static {
    if imp.on.load(Relaxed) {
        if (rnd(rng) % 1000) < imp.loss_permille.load(Relaxed) as u64 { return; }
        let j = imp.jitter_ms.load(Relaxed) as u64;
        let delay = if j == 0 { 0 } else { rnd(rng) % (j + 1) };
        tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(delay)).await; send(data).await; });
    } else {
        tokio::spawn(send(data));
    }
}

fn tone_thread(hz: f32, loud: Arc<AtomicBool>) -> Receiver<Vec<f32>> {
    let (tx, rx) = sync_channel::<Vec<f32>>(8);
    std::thread::spawn(move || {
        let mut n = 0usize;
        let t0 = std::time::Instant::now();
        loop {
            let due = t0 + Duration::from_millis(n as u64 * 20);
            if let Some(w) = due.checked_duration_since(std::time::Instant::now()) { std::thread::sleep(w); }
            let amp = if loud.load(Relaxed) { 0.3 } else { 0.0 };
            let pcm: Vec<f32> = (0..FRAME).map(|i| amp * (2.0 * std::f32::consts::PI * hz * ((n * FRAME + i) as f32) / 48000.0).sin()).collect();
            if tx.send(pcm).is_err() { return; }
            n += 1;
        }
    });
    rx
}

/// A speaker that records every frame it is given.
fn recorder() -> (std::sync::mpsc::SyncSender<Vec<f32>>, Arc<Mutex<Vec<Vec<f32>>>>) {
    let (tx, rx) = sync_channel::<Vec<f32>>(64);
    let log: Arc<Mutex<Vec<Vec<f32>>>> = Default::default();
    let l2 = log.clone();
    std::thread::spawn(move || { while let Ok(f) = rx.recv() { l2.lock().unwrap().push(f); } });
    (tx, log)
}

fn rms(f: &[f32]) -> f32 { (f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32).sqrt() }

fn freq(frames: &[Vec<f32>]) -> f32 {
    let pcm: Vec<f32> = frames.iter().flatten().copied().collect();
    pcm.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count() as f32 / 2.0 / (pcm.len() as f32 / 48000.0)
}

fn silent_fraction(frames: &[Vec<f32>]) -> f32 { frames.iter().filter(|f| rms(f) < 0.02).count() as f32 / frames.len() as f32 }

async fn until(h: &Handle, secs: u64, ok: impl Fn(&client::session::State) -> bool) -> bool {
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < end {
        if ok(&h.state.borrow()) { return true; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_members_talk_through_jitter_loss_and_mute() {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let fa = front.local_addr().unwrap();
    let cfg = sfu::config::Config::parse(&format!(r#"
[server]
bind = "127.0.0.1:0"
advertise = "{fa}"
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
    let imp = Arc::new(Impair::default());
    tokio::spawn(proxy(front, srv.udp_addr, imp.clone()));

    let url = format!("ws://{}/ws", srv.http_addr);
    let on = Arc::new(AtomicBool::new(true));
    let (a_play, a_log) = recorder();
    let (b_play, b_log) = recorder();
    let alice = spawn(Options { server: url.clone(), channel: "general".into(), token: "alice-token-0123456789abcdef".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: tone_thread(440.0, on.clone()), playout: a_play, aec: None, video: Default::default() });
    let bob = spawn(Options { server: url, channel: "general".into(), token: "bob-token-0123456789abcdefgh".into(), local_ip: "127.0.0.1".parse().unwrap(), capture: tone_thread(880.0, on.clone()), playout: b_play, aec: None, video: Default::default() });

    assert!(until(&alice, 8, |s| s.connected).await && until(&bob, 8, |s| s.connected).await, "not connected");
    assert!(until(&alice, 3, |s| s.members.len() == 2).await, "presence missing");

    // 1. Clean network.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (a_clean, b_clean) = (a_log.lock().unwrap().len(), b_log.lock().unwrap().len());
    {
        let l = b_log.lock().unwrap();
        let tail = &l[l.len() - 100..];
        assert!((freq(tail) - 440.0).abs() < 20.0, "bob hears {} Hz", freq(tail));
        assert!(silent_fraction(tail) < 0.02, "clean network, silent {}", silent_fraction(tail));
    }

    // 2. 5 % loss and up to 40 ms of random delay in both directions, 10 s.
    imp.loss_permille.store(50, Relaxed);
    imp.jitter_ms.store(40, Relaxed);
    imp.on.store(true, Relaxed);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (b_state, a_state) = (bob.state.borrow().clone(), alice.state.borrow().clone());
    {
        let l = b_log.lock().unwrap();
        let tail = &l[b_clean + 100..];
        let (f, s) = (freq(tail), silent_fraction(tail));
        eprintln!("impaired: bob hears {f:.0} Hz, silent {s:.3}, jitter buffer {:?}", b_state.rx);
        assert!((f - 440.0).abs() < 30.0, "{f} Hz");
        assert!(s < 0.10, "silent fraction {s}");
    }
    assert!(b_state.rx.recovered + b_state.rx.concealed > 0, "no loss handled: {:?}", b_state.rx);
    assert!(b_state.rx.target <= 9, "jitter target ran away: {:?}", b_state.rx);
    assert!(a_state.connected && b_state.connected, "a call dropped under impairment");
    let _ = a_clean;

    // 3. Mute: presence follows and the other side goes quiet.
    imp.on.store(false, Relaxed);
    bob.cmd.send(Cmd::Mute(true)).unwrap();
    assert!(until(&alice, 3, |s| s.members.iter().any(|m| m.name == "bob" && m.muted)).await, "mute not relayed");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let n = a_log.lock().unwrap().len();
    tokio::time::sleep(Duration::from_secs(2)).await;
    {
        let l = a_log.lock().unwrap();
        assert!(silent_fraction(&l[n..]) > 0.95, "alice still hears a muted bob");
    }
    bob.cmd.send(Cmd::Mute(false)).unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    {
        let l = a_log.lock().unwrap();
        let tail = &l[l.len() - 50..];
        assert!(silent_fraction(tail) < 0.05 && (freq(tail) - 880.0).abs() < 30.0, "voice did not come back");
    }

    // 4. Leave: the other side sees the member list shrink.
    alice.cmd.send(Cmd::Leave).unwrap();
    assert!(until(&bob, 3, |s| s.members.len() == 1).await);
    bob.cmd.send(Cmd::Leave).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), bob.task).await;
}
