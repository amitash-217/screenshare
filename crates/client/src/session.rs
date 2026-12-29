//! One call: WebSocket signaling, the str0m session, and the voice path. The app (or a test) talks to it with
//! commands and watches `State`; audio goes in and out as 20 ms frames of mono f32 at 48 kHz.
//!
//! A call that drops after it was up (network, server restart) is joined again by itself, keeping mute and screen
//! share. A refusal (bad token, removed member, the same member joining elsewhere) ends it.
//!
//! Playout frames are produced on this task's 20 ms timer. A device adapter must absorb the small difference
//! between that timer and the device clock (see `audio::resample`).
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use proto::{ClientMsg, MemberInfo, ServerMsg, PROTOCOL_VERSION, RECV_SLOTS};
use str0m::change::SdpAnswer;
use str0m::format::{Codec, CodecExtra};
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::audio::{aec::Aec, device::{MIC_DROPS, MIC_LIVE, SPEAKER_DROPS}, jitter::JbStats, VoiceEncoder, VoiceReceiver, FRAME};
use crate::video::EncodedFrame;

pub struct Options {
    /// `ws://host:port/ws` (or `wss://` through the reverse proxy).
    pub server: String,
    pub channel: String,
    pub token: String,
    /// Local address announced as the ICE candidate (must be reachable from the SFU).
    pub local_ip: IpAddr,
    /// 20 ms capture frames from the microphone side. Nothing arriving means nothing is sent.
    pub capture: Receiver<Vec<f32>>,
    /// 20 ms mixed frames for the speaker side; a full queue drops the frame.
    pub playout: SyncSender<Vec<f32>>,
    /// The echo canceller the device layer feeds (see `audio::device::start`); the session only reports its stats.
    /// `None`: no cancellation, the app should tell the user to wear headphones.
    pub aec: Option<std::sync::Arc<Aec>>,
    pub video: VideoOptions,
}

/// The video side. The session does no capture or codec work (that is platform code); it moves encoded H.264
/// access units (Annex B, SPS and PPS in front of every IDR) in and out.
#[derive(Default)]
pub struct VideoOptions {
    /// Encoded frames of the screen being shared. Frames that arrive while not sharing are dropped.
    pub input: Option<Receiver<EncodedFrame>>,
    /// Set by the session when the SFU or a viewer asks for a keyframe; the encoder side clears it by forcing an IDR.
    pub force_idr: Arc<AtomicBool>,
    /// Access units of the share being watched, starting at a keyframe. A full queue drops the frame and the
    /// session asks for a new keyframe, because a hole breaks every later frame until the next IDR.
    pub output: Option<SyncSender<EncodedFrame>>,
}

pub enum Cmd {
    Mute(bool),
    Leave,
    /// Take the channel's share slot and start sending the frames of `VideoOptions::input`.
    ShareStart,
    ShareStop,
    /// The decoder lost track of the stream (decode error): ask the sharer for a keyframe.
    KeyframeNeeded,
    /// Admin only; see the `ClientMsg` of the same name.
    Admit(String),
    Deny(String),
    Kick(String),
}

/// What an admin of the channel sees.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AdminView {
    pub waiting: Vec<String>,
    pub admitted: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub connected: bool,
    pub muted: bool,
    pub members: Vec<MemberInfo>,
    /// Set when the call ended abnormally (server message, cannot connect).
    pub error: Option<String>,
    /// Why the connection dropped, while it is being set up again.
    pub reconnecting: Option<String>,
    pub frames_sent: u64,
    pub frames_played: u64,
    pub rx: JbStats,
    pub aec_active: bool,
    /// Echo return loss enhancement in dB and the delay the canceller found, as reported by the canceller.
    pub aec_erle_db: Option<f64>,
    pub aec_delay_ms: Option<u32>,
    /// We hold the share slot. Goes false when another member takes it over.
    pub sharing: bool,
    pub video_frames_sent: u64,
    pub video_frames_received: u64,
    /// The join is held until an admin accepts it.
    pub waiting_admission: bool,
    /// Set when this member is an admin.
    pub admin: Option<AdminView>,
}

pub struct Handle {
    pub cmd: mpsc::UnboundedSender<Cmd>,
    pub state: watch::Receiver<State>,
    pub task: tokio::task::JoinHandle<Result<(), String>>,
}

pub fn spawn(mut opts: Options) -> Handle {
    let (cmd, mut cmd_rx) = mpsc::unbounded_channel();
    let (state_tx, state) = watch::channel(State::default());
    let task = tokio::spawn(async move {
        let mut st = state_tx;
        // Encoded frames come from a plain thread; hand them to this task through an async channel so they are sent
        // the moment they exist, not at the next 20 ms tick.
        let (vtx, mut vrx) = mpsc::unbounded_channel::<EncodedFrame>();
        if let Some(input) = opts.video.input.take() {
            std::thread::spawn(move || for f in input { if vtx.send(f).is_err() { break; } });
        }
        let mut s = State { aec_active: opts.aec.is_some(), ..State::default() };
        let r = keep_connected(&mut opts, &mut cmd_rx, &mut vrx, &mut s, &mut st).await;
        if let Err(e) = &r { st.send_modify(|s| { s.error = Some(e.clone()); s.connected = false; s.reconnecting = None; }); }
        r
    });
    Handle { cmd, state, task }
}

/// What the server says when joining again can work. Anything else it says is a refusal.
fn passing(server_message: &str) -> bool {
    ["connection lost", "too slow reading signaling messages", "join ticket expired", "too many pending joins"].contains(&server_message)
}

enum Ended { Dropped(String), Refused(String) }

impl From<String> for Ended { fn from(e: String) -> Self { Ended::Dropped(e) } }
impl From<&str> for Ended { fn from(e: &str) -> Self { Ended::Dropped(e.into()) } }

fn server_said(message: String) -> Ended { if passing(&message) { Ended::Dropped(message) } else { Ended::Refused(message) } }

/// Join, and join again after a drop. Returns when the user leaves, the server refuses, or the first attempt fails.
async fn keep_connected(opts: &mut Options, cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>, vrx: &mut mpsc::UnboundedReceiver<EncodedFrame>, s: &mut State, state: &mut watch::Sender<State>) -> Result<(), String> {
    let (mut was_up, mut wait) = (false, Duration::from_secs(1));
    loop {
        let ended = run(opts, cmd_rx, vrx, s, state).await;
        MIC_LIVE.store(false, Ordering::Relaxed);
        let reason = match ended {
            Ok(()) => return Ok(()),
            Err(Ended::Refused(e)) => return Err(e),
            Err(Ended::Dropped(e)) => e,
        };
        if s.connected || s.waiting_admission { (was_up, wait) = (true, Duration::from_secs(1)); }
        // A wrong address or a blocked port should be reported, not retried for ever.
        if !was_up { return Err(reason); }
        (s.connected, s.waiting_admission, s.admin) = (false, false, None);
        s.reconnecting = Some(reason);
        let _ = state.send(State { members: vec![], ..s.clone() });
        let pause = tokio::time::sleep(wait);
        tokio::pin!(pause);
        loop {
            tokio::select! {
                _ = &mut pause => break,
                c = cmd_rx.recv() => match c {
                    Some(Cmd::Mute(m)) => s.muted = m,
                    Some(Cmd::ShareStart) => s.sharing = true,
                    Some(Cmd::ShareStop) => s.sharing = false,
                    Some(Cmd::KeyframeNeeded | Cmd::Admit(_) | Cmd::Deny(_) | Cmd::Kick(_)) => {}
                    Some(Cmd::Leave) | None => return Ok(()),
                },
            }
            let _ = state.send(State { members: vec![], ..s.clone() });
        }
        while vrx.try_recv().is_ok() {} // old video is of no use
        // Stays under the server's default of 10 connections a minute.
        wait = (wait * 2).min(Duration::from_secs(8));
    }
}

/// One connection, from joining until the user leaves (`Ok`) or it ends.
async fn run(opts: &mut Options, cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>, vrx: &mut mpsc::UnboundedReceiver<EncodedFrame>, s: &mut State, state: &mut watch::Sender<State>) -> Result<(), Ended> {
    static CRYPTO: std::sync::Once = std::sync::Once::new();
    CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());

    // After a drop the network may have changed (another Wi-Fi).
    if s.reconnecting.is_some() { if let Some(ip) = local_ip_towards(&opts.server) { opts.local_ip = ip; } }
    let sock = UdpSocket::bind(SocketAddr::new(if opts.local_ip.is_ipv4() { [0, 0, 0, 0].into() } else { [0u16; 8].into() }, 0)).await.map_err(|e| e.to_string())?;
    let local = SocketAddr::new(opts.local_ip, sock.local_addr().map_err(|e| e.to_string())?.port());
    // Our own jitter buffer reorders, so str0m only needs a tiny reordering window.
    let mut rtc = proto::media_config(Rtc::builder()).set_reordering_size_audio(2).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").map_err(|e| e.to_string())?);
    let mut api = rtc.sdp_api();
    let send_mid = api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    for _ in 0..RECV_SLOTS { api.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None); }
    // One video up (when sharing) and one video down (the single active share). The m-lines must exist from the
    // start: there is no renegotiation. Same layout as `callcli`, which the SFU was tested against.
    let video_send_mid = api.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
    api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = api.apply().ok_or("no offer")?;

    let send = |m: &ClientMsg| Message::Text(serde_json::to_string(m).unwrap().into());
    let mut members = vec![];
    // We held the share slot when the connection dropped: take it back, unless someone else has it by now.
    let mut reshare = s.sharing;
    s.admin = None;
    let setup = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(&opts.server).await.map_err(|e| format!("cannot reach server: {e}"))?;
        ws.send(send(&ClientMsg::Join { version: PROTOCOL_VERSION, channel: opts.channel.clone(), token: opts.token.clone() })).await.map_err(|e| e.to_string())?;
        ws.send(send(&ClientMsg::Offer { sdp: offer.to_sdp_string() })).await.map_err(|e| e.to_string())?;
        Ok::<_, Ended>(ws)
    };
    let patience = Duration::from_secs(10);
    let silent = |_| Ended::Dropped("server does not answer".into());
    let mut ws = tokio::time::timeout(patience, setup).await.map_err(silent)??;
    let mut presence = None;
    let answer = loop {
        // Waiting for an admin has no time limit; only Leave ends it.
        let next = async { if s.waiting_admission { Ok(ws.next().await) } else { tokio::time::timeout(patience, ws.next()).await } };
        let m = tokio::select! {
            m = next => m.map_err(silent)?,
            c = cmd_rx.recv() => {
                match c {
                    Some(Cmd::Leave) | None => { let _ = ws.close(None).await; return Ok(()); }
                    Some(Cmd::Mute(m)) => s.muted = m,
                    _ => {}
                }
                continue;
            }
        };
        match m.ok_or("server closed the connection")?.map_err(|e| e.to_string())? {
            Message::Text(t) => match serde_json::from_str::<ServerMsg>(&t).map_err(|e| e.to_string())? {
                ServerMsg::Answer { sdp } => break SdpAnswer::from_sdp_string(&sdp).map_err(|e| e.to_string())?,
                ServerMsg::Waiting => {
                    // The server was reached, so a drop from here on is worth retrying.
                    (s.waiting_admission, s.connected, s.reconnecting) = (true, false, None);
                    let _ = state.send(State { members: vec![], ..s.clone() });
                }
                ServerMsg::Presence { members } => presence = Some(members),
                ServerMsg::Admin { waiting, admitted } => s.admin = Some(AdminView { waiting, admitted }),
                ServerMsg::Error { message } => return Err(server_said(message)),
                _ => {}
            },
            Message::Close(_) => return Err("server closed the connection".into()),
            _ => {}
        }
    };
    s.waiting_admission = false;
    rtc.sdp_api().accept_answer(pending, answer).map_err(|e| e.to_string())?;
    let opus_pt = rtc.codec_config().find(|p| p.spec().codec == Codec::Opus).map(|p| p.pt()).ok_or("no opus")?;
    let h264_pt = rtc.codec_config().find(|p| p.spec().codec == Codec::H264).map(|p| p.pt()).ok_or("no h264")?;
    let force_idr = opts.video.force_idr.clone();
    let video_out = opts.video.output.clone();
    let t_start = Instant::now();
    // Receive side: wait for a keyframe, ask for one at most once a second, and treat any hole as "need a keyframe".
    let (mut need_key, mut last_vseq, mut last_pli, mut v_mid) = (true, None::<u64>, Instant::now() - Duration::from_secs(10), None::<Mid>);

    let aec = opts.aec.clone();
    let mut enc = VoiceEncoder::new()?;
    let mut rx = VoiceReceiver::<Mid>::new();
    // The server does not know yet that this microphone is muted.
    if s.muted { ws.send(send(&ClientMsg::Mute { muted: true })).await.map_err(|e| e.to_string())?; }
    let (mut ts, mut buf) = (0u64, vec![0u8; 2048]);
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    // Each tick makes 20 ms of speaker audio, so a late one must be caught up, not shifted: that audio would be missing.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
    let mut next_timeout: Instant;

    loop {
        if let Some(m) = presence.take() {
            members = m;
            if std::mem::take(&mut reshare) {
                if members.iter().any(|x: &MemberInfo| x.sharing) { s.sharing = false; }
                else {
                    ws.send(send(&ClientMsg::ShareStart)).await.map_err(|e| e.to_string())?;
                    force_idr.store(true, Ordering::Relaxed);
                }
            }
        }
        // Drive the Rtc: send what it wants to send, collect events.
        loop {
            match rtc.poll_output().map_err(|e| e.to_string())? {
                Output::Timeout(t) => { next_timeout = t; break; }
                Output::Transmit(t) => { let _ = sock.send_to(&t.contents, t.destination).await; }
                Output::Event(Event::Connected) => { s.connected = true; s.reconnecting = None; }
                Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected)) => return Err("connection lost".into()),
                Output::Event(Event::MediaData(d)) if d.params.spec().codec == Codec::H264 => {
                    v_mid = Some(d.mid);
                    let (first, last) = (**d.seq_range.start(), **d.seq_range.end());
                    if last_vseq.is_some_and(|l| first != l + 1) { need_key = true; }
                    last_vseq = Some(last);
                    let key = matches!(&d.codec_extra, CodecExtra::H264(x) if x.is_keyframe);
                    if key { need_key = false; }
                    if !need_key {
                        s.video_frames_received += 1;
                        if let Some(out) = &video_out {
                            let f = EncodedFrame { data: d.data.to_vec(), keyframe: key, pts_ms: t_start.elapsed().as_millis() as i64 };
                            if out.try_send(f).is_err() { need_key = true; }
                        }
                    }
                }
                Output::Event(Event::MediaData(d)) => rx.push(d.mid, **d.seq_range.start(), d.data.to_vec()),
                Output::Event(Event::KeyframeRequest(_)) => force_idr.store(true, Ordering::Relaxed),
                Output::Event(_) => {}
            }
        }
        if need_key && last_pli.elapsed() >= Duration::from_secs(1) {
            if let Some(mid) = v_mid {
                if let Some(mut w) = rtc.writer(mid) { if w.request_keyframe(None, KeyframeRequestKind::Pli).is_ok() { last_pli = Instant::now(); } }
            }
        }
        let wait = next_timeout.saturating_duration_since(Instant::now());
        tokio::select! {
            r = sock.recv_from(&mut buf) => {
                if let Ok((n, source)) = r {
                    if let Ok(contents) = (&buf[..n]).try_into() {
                        let _ = rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents }));
                    }
                }
            }
            _ = tokio::time::sleep(wait) => { let _ = rtc.handle_input(Input::Timeout(Instant::now())); }
            due = tick.tick() => {
                // Too far behind (a stall, the computer slept): that audio is lost anyway, start afresh.
                if due.elapsed() > Duration::from_millis(100) { tick.reset(); }
                MIC_LIVE.store(s.connected && !s.muted, Ordering::Relaxed);
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
                // Microphone: send every frame that arrived (a device delivers in bursts); if the network side fell
                // far behind, drop the oldest rather than add delay.
                let mut frames: Vec<Vec<f32>> = opts.capture.try_iter().collect();
                if frames.len() > 4 {
                    let old = frames.len() - 4;
                    frames.drain(..old);
                    if s.connected && !s.muted { MIC_DROPS.fetch_add(old as u64, Ordering::Relaxed); }
                }
                for pcm in frames {
                    if rtc.is_connected() && !s.muted && pcm.len() == FRAME {
                        if let Ok(pkt) = enc.encode(&pcm) {
                            if let Some(w) = rtc.writer(send_mid) {
                                if w.write(opus_pt, Instant::now(), MediaTime::new(ts, Frequency::FORTY_EIGHT_KHZ), pkt).is_ok() { s.frames_sent += 1; }
                            }
                            ts += FRAME as u64;
                        }
                    }
                }
                // Speaker: exactly one mixed frame per tick.
                let mix = rx.next_frame();
                if opts.playout.try_send(mix).is_ok() { s.frames_played += 1; } else if s.connected { SPEAKER_DROPS.fetch_add(1, Ordering::Relaxed); }
                if let Some(a) = &aec { (s.aec_erle_db, s.aec_delay_ms) = a.stats(); }
                s.rx = rx.stats();
                let _ = state.send(State { members: members.clone(), ..s.clone() });
            }
            Some(f) = vrx.recv() => {
                if s.sharing && rtc.is_connected() {
                    let t90k = (t_start.elapsed().as_micros() * 9 / 100) as u64;
                    if let Some(w) = rtc.writer(video_send_mid) {
                        if w.write(h264_pt, Instant::now(), MediaTime::new(t90k, Frequency::NINETY_KHZ), f.data).is_ok() { s.video_frames_sent += 1; }
                    }
                }
            }
            c = cmd_rx.recv() => match c {
                Some(Cmd::Mute(m)) => {
                    s.muted = m;
                    ws.send(send(&ClientMsg::Mute { muted: m })).await.map_err(|e| e.to_string())?;
                }
                Some(Cmd::ShareStart) => {
                    ws.send(send(&ClientMsg::ShareStart)).await.map_err(|e| e.to_string())?;
                    force_idr.store(true, Ordering::Relaxed);
                    s.sharing = true;
                }
                Some(Cmd::ShareStop) => {
                    s.sharing = false;
                    ws.send(send(&ClientMsg::ShareStop)).await.map_err(|e| e.to_string())?;
                }
                Some(Cmd::KeyframeNeeded) => need_key = true,
                Some(Cmd::Admit(name)) => ws.send(send(&ClientMsg::Admit { name })).await.map_err(|e| e.to_string())?,
                Some(Cmd::Deny(name)) => ws.send(send(&ClientMsg::Deny { name })).await.map_err(|e| e.to_string())?,
                Some(Cmd::Kick(name)) => ws.send(send(&ClientMsg::Kick { name })).await.map_err(|e| e.to_string())?,
                Some(Cmd::Leave) | None => { let _ = ws.close(None).await; return Ok(()); }
            },
            m = ws.next() => match m {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<ServerMsg>(&t) {
                    Ok(ServerMsg::Presence { members: m }) => presence = Some(m),
                    Ok(ServerMsg::ShareStopped { .. }) => s.sharing = false,
                    Ok(ServerMsg::Admin { waiting, admitted }) => s.admin = Some(AdminView { waiting, admitted }),
                    Ok(ServerMsg::Error { message }) => return Err(server_said(message)),
                    _ => {}
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return Err("server closed the connection".into()),
                _ => {}
            },
        }
    }
}

/// The local address the OS would use to reach the server: the candidate address to announce. Works for a LAN,
/// WireGuard or the internet because it asks the routing table; it sends nothing.
pub fn local_ip_towards(server_url: &str) -> Option<IpAddr> {
    use std::net::ToSocketAddrs;
    let (scheme, rest) = server_url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let target = if authority.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        authority.to_string()
    } else {
        format!("{authority}:{}", if scheme == "wss" { 443 } else { 80 })
    };
    let addr = target.to_socket_addrs().ok()?.next()?;
    let s = std::net::UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    s.connect(addr).ok()?;
    Some(s.local_addr().ok()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_loopback_for_a_loopback_server() {
        assert_eq!(local_ip_towards("ws://127.0.0.1:8080/ws"), Some("127.0.0.1".parse().unwrap()));
        assert_eq!(local_ip_towards("ws://localhost/ws").map(|i| i.is_loopback()), Some(true));
        assert_eq!(local_ip_towards("not a url"), None);
    }
}
