//! Step 4b CLI: join a channel, then either share the main display (`--share`) or watch the share (default).
//! screencli --name alice --share --seconds 15
//! screencli --name bob --seconds 15 --dump last.ppm      (writes the last decoded picture as a PPM)
//! Options: --server ws://127.0.0.1:8080/ws --channel general --token T (default <name>-token-0123456789abcdef)
#[cfg(target_os = "macos")]
fn main() {
    use client::session::{spawn, Cmd, Options, VideoOptions};
    use client::video::{capture::{Capture, Settings}, vt_decoder::Decoder, EncodedFrame};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    let a: Vec<String> = std::env::args().collect();
    let arg = |n: &str, d: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1).cloned()).unwrap_or_else(|| d.to_string());
    let name = arg("--name", "alice");
    let server = arg("--server", "ws://127.0.0.1:8080/ws");
    let share = a.iter().any(|x| x == "--share");
    let secs: u64 = arg("--seconds", "15").parse().unwrap();
    let dump = arg("--dump", "");

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (vin_tx, vin_rx) = mpsc::channel::<EncodedFrame>();
    let (vout_tx, vout_rx) = mpsc::sync_channel::<EncodedFrame>(8);
    let (_mic_tx, mic) = mpsc::sync_channel(1);
    let (play, _play_rx) = mpsc::sync_channel(64);
    let video = VideoOptions { input: share.then_some(vin_rx), output: (!share).then_some(vout_tx), ..Default::default() };
    let force = video.force_idr.clone();
    let local_ip = client::session::local_ip_towards(&server).expect("route to server");
    let handle = {
        let _g = rt.enter();
        spawn(Options { server, channel: arg("--channel", "general"), token: arg("--token", &format!("{name}-token-0123456789abcdef")), local_ip, capture: mic, playout: play, aec: None, video })
    };

    let decoded = Arc::new(AtomicU64::new(0));
    let last: Arc<Mutex<Option<client::video::vt_decoder::DecodedFrame>>> = Default::default();
    if !share {
        let (decoded, last) = (decoded.clone(), last.clone());
        std::thread::spawn(move || {
            let (ftx, frx) = mpsc::channel();
            let mut dec = Decoder::new(ftx);
            while let Ok(f) = vout_rx.recv() {
                let _ = dec.decode(&f.data, f.pts_ms);
                for d in frx.try_iter() { decoded.fetch_add(1, Relaxed); *last.lock().unwrap() = Some(d); }
            }
        });
    }

    let mut capture = None;
    for sec in 0..secs {
        std::thread::sleep(Duration::from_secs(1));
        let s = handle.state.borrow().clone();
        if let Some(e) = &s.error { eprintln!("[{name}] error: {e}"); std::process::exit(1); }
        if share && s.connected && capture.is_none() {
            capture = Some(Capture::start(Settings::default(), vin_tx.clone(), force.clone()).expect("capture"));
            handle.cmd.send(Cmd::ShareStart).unwrap();
        }
        println!("[{name}] t={}s connected={} sharing={} members={} sent={} received={} decoded={}", sec + 1, s.connected, s.sharing, s.members.len(), s.video_frames_sent, s.video_frames_received, decoded.load(Relaxed));
    }
    drop(capture);
    if !dump.is_empty() {
        if let Some(d) = last.lock().unwrap().take() {
            use std::io::Write;
            let mut f = std::fs::File::create(&dump).unwrap();
            write!(f, "P6\n{} {}\n255\n", d.width, d.height).unwrap();
            let rgb: Vec<u8> = d.bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
            f.write_all(&rgb).unwrap();
            println!("[{name}] wrote {dump} ({}x{})", d.width, d.height);
        } else { println!("[{name}] no picture to dump"); std::process::exit(1); }
    }
    let _ = handle.cmd.send(Cmd::Leave);
}

#[cfg(not(target_os = "macos"))]
fn main() { eprintln!("screencli needs macOS"); }
