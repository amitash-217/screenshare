//! Step 1b CLI: join a channel, send a sine tone as Opus, report what is heard from others.
//! Add --video to share a synthetic 1080p30 H.264 stream (macOS VideoToolbox), --video-start N to begin after N seconds,
//! --video-out FILE to dump the Annex B stream received from the sharer.
//! callcli --server ws://127.0.0.1:8080/ws --channel general --name a [--token T; default <name>-token-0123456789abcdef] --tone 440 --seconds 8 --local-ip 127.0.0.1 --expect 1
use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use proto::{ClientMsg, ServerMsg, PROTOCOL_VERSION, RECV_SLOTS};
use str0m::change::SdpAnswer;
use str0m::format::Codec;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use str0m::format::CodecExtra;
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message;

fn arg(name: &str, default: &str) -> String {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned()).unwrap_or_else(|| default.to_string())
}

#[derive(Default)]
struct VideoStats { frames: u64, keyframes: u64, bytes: u64, dropped_before_key: u64, first_key_ms: Option<u128>, plis_sent: u64 }

#[derive(Default)]
struct Stats { frames: u64, samples: u64, sum_sq: f64, crossings: u64, prev: f32 }

async fn drain(rtc: &mut Rtc, sock: &UdpSocket, events: &mut Vec<Event>) -> Instant {
    loop {
        match rtc.poll_output().expect("poll") {
            Output::Timeout(t) => return t,
            Output::Transmit(t) => { let _ = sock.send_to(&t.contents, t.destination).await; }
            Output::Event(e) => events.push(e),
        }
    }
}

#[tokio::main]
async fn main() {
    str0m::crypto::from_feature_flags().install_process_default();
    let server = arg("--server", "ws://127.0.0.1:8080/ws");
    let channel = arg("--channel", "general");
    let name = arg("--name", "anon");
    let tone: f32 = arg("--tone", "440").parse().unwrap();
    let seconds: u64 = arg("--seconds", "8").parse().unwrap();
    let local_ip = arg("--local-ip", "127.0.0.1");
    let expect: usize = arg("--expect", "0").parse().unwrap();
    let share_video = std::env::args().any(|a| a == "--video");
    let video_start: u64 = arg("--video-start", "0").parse().unwrap();
    let video_out = arg("--video-out", "");

    let sock = UdpSocket::bind("0.0.0.0:0").await.unwrap();
    let local: SocketAddr = format!("{local_ip}:{}", sock.local_addr().unwrap().port()).parse().unwrap();
    let mut rtc = proto::media_config(Rtc::builder()).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
    let mut api = rtc.sdp_api();
    let send_mid = api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    for _ in 0..RECV_SLOTS { api.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None); }
    // One video up (when sharing) and one video down (the single active share).
    let video_send_mid = api.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
    api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = api.apply().expect("offer");

    let (mut ws, _) = tokio_tungstenite::connect_async(&server).await.expect("ws connect");
    let join = ClientMsg::Join { version: PROTOCOL_VERSION, channel, token: arg("--token", &format!("{name}-token-0123456789abcdef")) };
    ws.send(Message::Text(serde_json::to_string(&join).unwrap().into())).await.unwrap();
    ws.send(Message::Text(serde_json::to_string(&ClientMsg::Offer { sdp: offer.to_sdp_string() }).unwrap().into())).await.unwrap();
    let answer = loop {
        match ws.next().await.expect("ws closed").expect("ws err") {
            Message::Text(t) => match serde_json::from_str::<ServerMsg>(&t).unwrap() {
                ServerMsg::Answer { sdp } => break SdpAnswer::from_sdp_string(&sdp).expect("answer sdp"),
                ServerMsg::Error { message } => { eprintln!("server error: {message}"); std::process::exit(2); }
                _ => continue,
            },
            _ => continue,
        }
    };
    rtc.sdp_api().accept_answer(pending, answer).expect("accept answer");
    if share_video && !std::env::args().any(|a| a == "--no-share-msg") {
        ws.send(Message::Text(serde_json::to_string(&ClientMsg::ShareStart).unwrap().into())).await.unwrap();
    }

    let opus_pt = rtc.codec_config().find(|p| p.spec().codec == Codec::Opus).map(|p| p.pt()).expect("opus");
    let h264_pt = rtc.codec_config().find(|p| p.spec().codec == Codec::H264).map(|p| p.pt()).expect("h264");
    let force_idr = Arc::new(AtomicBool::new(false));
    let (vtx, vrx) = std::sync::mpsc::channel::<client::video::EncodedFrame>();
    #[cfg(target_os = "macos")]
    if share_video {
        let force = force_idr.clone();
        std::thread::spawn(move || {
            use client::video::vt_encoder::{test_frame, Config, Encoder};
            std::thread::sleep(Duration::from_secs(video_start));
            let enc = Encoder::new(Config { width: 1920, height: 1080, fps: 30, bitrate_bps: 4_000_000, idr_interval_s: 2 }, vtx).expect("encoder");
            let t0 = Instant::now();
            for n in 0u32.. {
                let due = t0 + Duration::from_millis(n as u64 * 1000 / 30);
                if let Some(w) = due.checked_duration_since(Instant::now()) { std::thread::sleep(w); }
                let pb = test_frame(1920, 1080, n);
                if enc.encode(&pb, n as i64 * 1000 / 30, force.swap(false, Ordering::Relaxed)).is_err() { break; }
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    { let _ = (&share_video, &video_start, &vtx); }
    let mut vstats = VideoStats::default();
    let mut video_file = if video_out.is_empty() { None } else { Some(std::fs::File::create(&video_out).unwrap()) };
    let mut last_pli = Instant::now() - Duration::from_secs(10);
    let mut sent_video_frames = 0u64;
    let mut enc = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
    let mut decs: HashMap<Mid, (opus::Decoder, Stats)> = HashMap::new();
    let mut buf = vec![0u8; 2048];
    let start = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut sent_samples: u64 = 0;
    // --noise: white noise instead of a sine; a pure tone is periodic and defeats the echo canceller's delay estimator.
    let noise = std::env::args().any(|a| a == "--noise");
    let mut rng: u32 = 0x1234_5678;
    // --wav FILE: loop a 48 kHz mono 16-bit PCM WAV as the far-end signal (e.g. speech for echo tests).
    let wav: Vec<f32> = match arg("--wav", "").as_str() {
        "" => Vec::new(),
        path => {
            let b = std::fs::read(path).expect("read --wav file");
            let (mut i, mut data) = (12, None);
            while i + 8 <= b.len() {
                let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
                if &b[i..i + 4] == b"data" { data = Some(&b[i + 8..(i + 8 + len).min(b.len())]); break; }
                i += 8 + len;
            }
            let d = data.expect("no data chunk in --wav file");
            d.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect()
        }
    };
    let mut next = Instant::now();
    let mut sent_frames = 0u64;
    while start.elapsed() < Duration::from_secs(seconds) {
        let mut events = vec![];
        tokio::select! {
            r = sock.recv_from(&mut buf) => {
                if let Ok((n, source)) = r {
                    if let Ok(contents) = (&buf[..n]).try_into() {
                        let _ = rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents }));
                    }
                }
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(next)) => { let _ = rtc.handle_input(Input::Timeout(Instant::now())); }
            _ = tick.tick() => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
                for f in vrx.try_iter() {
                    if let Some(w) = rtc.writer(video_send_mid) {
                        let t90k = (f.pts_ms * 90) as u64;
                        if w.write(h264_pt, Instant::now(), MediaTime::new(t90k, Frequency::NINETY_KHZ), f.data).is_ok() { sent_video_frames += 1; }
                    }
                }
                if rtc.is_connected() && tone > 0.0 {
                    let pcm: Vec<f32> = (0..960).map(|i| if !wav.is_empty() {
                        wav[((sent_samples + i) as usize) % wav.len()]
                    } else if noise {
                        rng ^= rng << 13; rng ^= rng >> 17; rng ^= rng << 5;
                        0.2 * (rng as f32 / u32::MAX as f32 * 2.0 - 1.0)
                    } else { 0.3 * (2.0 * std::f32::consts::PI * tone * ((sent_samples + i) as f32) / 48000.0).sin() }).collect();
                    let mut out = vec![0u8; 400];
                    let n = enc.encode_float(&pcm, &mut out).unwrap();
                    out.truncate(n);
                    if let Some(w) = rtc.writer(send_mid) {
                        if w.write(opus_pt, Instant::now(), MediaTime::new(sent_samples, Frequency::FORTY_EIGHT_KHZ), out).is_ok() { sent_frames += 1; }
                    }
                    sent_samples += 960;
                }
            }
        }
        next = drain(&mut rtc, &sock, &mut events).await;
        for e in events {
            match e {
                Event::KeyframeRequest(k) => { eprintln!("[{name}] keyframe request {:?}", k.kind); force_idr.store(true, Ordering::Relaxed); }
                Event::MediaData(d) if d.params.spec().codec == Codec::H264 => {
                    let is_key = matches!(&d.codec_extra, CodecExtra::H264(x) if x.is_keyframe);
                    if vstats.keyframes == 0 && !is_key {
                        vstats.dropped_before_key += 1;
                        if last_pli.elapsed() >= Duration::from_secs(1) {
                            last_pli = Instant::now();
                            vstats.plis_sent += 1;
                            if let Some(mut w) = rtc.writer(d.mid) { let _ = w.request_keyframe(None, KeyframeRequestKind::Pli); }
                        }
                        continue;
                    }
                    if is_key {
                        if vstats.keyframes == 0 { vstats.first_key_ms = Some(start.elapsed().as_millis()); }
                        vstats.keyframes += 1;
                    }
                    vstats.frames += 1;
                    vstats.bytes += d.data.len() as u64;
                    if let Some(f) = video_file.as_mut() { use std::io::Write; let _ = f.write_all(&d.data); }
                }
                Event::MediaData(d) => {
                    let (dec, st) = decs.entry(d.mid).or_insert_with(|| (opus::Decoder::new(48000, opus::Channels::Mono).unwrap(), Stats::default()));
                    let mut pcm = vec![0f32; 5760];
                    if let Ok(n) = dec.decode_float(&d.data, &mut pcm, false) {
                        st.frames += 1;
                        for &x in &pcm[..n] {
                            st.sum_sq += (x * x) as f64;
                            if (x >= 0.0) != (st.prev >= 0.0) { st.crossings += 1; }
                            st.prev = x;
                        }
                        st.samples += n as u64;
                    }
                }
                _ => {}
            }
        }
    }
    let mut heard = 0;
    println!("[{name}] sent_frames={sent_frames} connected={}", rtc.is_connected());
    if share_video { println!("[{name}] video sent frames={sent_video_frames}"); }
    if vstats.frames > 0 || vstats.dropped_before_key > 0 { println!("[{name}] video recv frames={} keyframes={} bytes={} dropped_before_first_key={} plis_sent={} first_key_at={:?}ms", vstats.frames, vstats.keyframes, vstats.bytes, vstats.dropped_before_key, vstats.plis_sent, vstats.first_key_ms); }
    for (mid, (_, st)) in &decs {
        let secs = st.samples as f64 / 48000.0;
        let rms = (st.sum_sq / st.samples.max(1) as f64).sqrt();
        let freq = st.crossings as f64 / 2.0 / secs.max(1e-9);
        println!("[{name}] heard mid={mid} frames={} rms={rms:.3} freq~{freq:.0}Hz", st.frames);
        if st.frames >= 50 { heard += 1; }
    }
    if heard < expect { eprintln!("[{name}] FAIL: heard {heard} sources, expected {expect}"); std::process::exit(1); }
    println!("[{name}] OK heard={heard}");
}
