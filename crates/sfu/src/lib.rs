//! SFU: WebSocket signaling plus str0m RTP forwarding, one task per channel, with token/ticket access control.
pub mod admissions;
pub mod config;
pub mod limits;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::RwLock;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use proto::{ClientMsg, MemberInfo, ServerMsg, MAX_MEMBERS, PROTOCOL_VERSION};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{RtpPacket, RtpWrite, Ssrc};
use str0m::{Candidate, Event, IceConnectionState, IceCreds, Input, Output, Rtc};
use tokio::net::UdpSocket;
use admissions::Admissions;
use config::Config;
use limits::IpRate;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tracing::{info, warn};

const LIVENESS: Duration = Duration::from_secs(10);
/// At most one keyframe request per publisher per second (plan).
const PLI_MIN_INTERVAL: Duration = Duration::from_secs(1);

/// A join ticket: the ICE ufrag handed to one authenticated member. Routes unknown UDP sources to a channel.
/// Unpinned tickets expire; once the first valid STUN check pins the session the ticket is "used" and
/// stays only as a routing entry for the live session (re-pin still needs MESSAGE-INTEGRITY).
struct Ticket { chan: mpsc::Sender<ChanMsg>, member: String, expires: Instant, pinned: bool }

/// Counters for tests and logs.
#[derive(Default)]
pub struct Stats {
    pub ws_rate_limited: AtomicU64,
    pub ws_unauth_full: AtomicU64,
    pub bad_auth: AtomicU64,
    pub too_many_pending: AtomicU64,
    pub udp_rate_limited: AtomicU64,
    pub udp_unknown: AtomicU64,
    pub queue_full: AtomicU64,
    pub pins: AtomicU64,
    pub repins: AtomicU64,
    pub tickets_expired: AtomicU64,
    pub kicked: AtomicU64,
}

struct Shared {
    sock: Arc<UdpSocket>,
    adv: SocketAddr,
    cfg: RwLock<Arc<Config>>,
    cfg_gen: AtomicU64,
    by_addr: Mutex<HashMap<SocketAddr, mpsc::Sender<ChanMsg>>>,
    tickets: Mutex<HashMap<String, Ticket>>,
    channels: Mutex<HashMap<String, mpsc::Sender<ChanMsg>>>,
    udp_limit: Mutex<IpRate>,
    ws_limit: Mutex<IpRate>,
    unauth: Arc<Semaphore>,
    stats: Stats,
    admissions: Mutex<Admissions>,
}

impl Shared {
    fn cfg(&self) -> Arc<Config> { self.cfg.read().unwrap().clone() }
}

enum ChanMsg {
    Join { ufrag: String, pass: String, member: String, token: String, offer: SdpOffer, kick: oneshot::Sender<String>, out: mpsc::Sender<ServerMsg>, reply: oneshot::Sender<Result<String, String>> },
    /// Control message from a member's WebSocket.
    Ctl { ufrag: String, msg: ClientMsg },
    Leave { ufrag: String },
    /// Asked before every join. `reply` fires when the member may go on, at once unless an admin has to accept.
    Knock { id: u64, member: String, reply: oneshot::Sender<Result<(), String>> },
    /// A waiting connection went away.
    Unknock { id: u64, member: String },
    Udp { source: SocketAddr, dest: SocketAddr, data: Vec<u8> },
}

struct Slot { mid: Mid, src: Option<u64>, seq: u64 }

/// Per-channel state shared by the sessions of one channel.
#[derive(Default)]
struct ChanState {
    /// Session id of the member who is sharing, if any. A new sharer replaces the old one.
    sharer: Option<u64>,
    video_dropped: u64,
    /// Viewers see one continuous stream across sharers: out = src + offset, rebased when the sharer changes.
    rebase: bool,
    seq_off: u64,
    ts_off: u32,
    last_out_seq: u64,
    last_out_ts: u32,
    last_pli: Option<Instant>,
    pli_forwarded: u64,
    pli_suppressed: u64,
    /// A request arrived inside the one-per-second window; the 1 s tick sends it once the window is over.
    pli_pending: bool,
}

struct Session {
    id: u64,
    ufrag: String,
    name: String,
    token: String,
    created: Instant,
    kick: Option<oneshot::Sender<String>>,
    why: &'static str,
    muted: bool,
    out: mpsc::Sender<ServerMsg>,
    rtc: Rtc,
    addr: Option<SocketAddr>,
    slots: Vec<Slot>,
    v_rx: Option<Mid>,
    v_tx: Option<Mid>,
    v_tx_init: bool,
    /// Subtracted from the channel's video sequence numbers for this subscriber; see `subscriber_seq`.
    v_seq_base: Option<u64>,
    next: Instant,
    last_rx: Instant,
    dead: bool,
}

type Out = Vec<(SocketAddr, Vec<u8>)>;

/// Drive one Rtc: feed a timeout, then poll to Timeout. Must run after every handle_input (see notes/step-1a-str0m.md).
fn pump(s: &mut Session, now: Instant, out: &mut Out, events: &mut Vec<Event>) {
    if let Err(e) = s.rtc.handle_input(Input::Timeout(now)) {
        warn!("{}: timeout input: {e}", s.name);
        s.dead = true;
        return;
    }
    loop {
        match s.rtc.poll_output() {
            Ok(Output::Timeout(t)) => { s.next = t; break; }
            Ok(Output::Transmit(t)) => out.push((t.destination, t.contents.to_vec())),
            Ok(Output::Event(e)) => events.push(e),
            Err(e) => { warn!("{}: poll: {e}", s.name); s.dead = true; break; }
        }
    }
}

fn opus_pt(rtc: &Rtc) -> Option<str0m::media::Pt> {
    rtc.codec_config().find(|p| p.spec().codec == Codec::Opus).map(|p| p.pt())
}

/// Write the publisher's RTP to every subscriber slot that points at it. Payload is copied untouched.
fn forward(sessions: &mut [Session], from: usize, p: &RtpPacket, now: Instant, touched: &mut Vec<usize>) {
    let from_id = sessions[from].id;
    for d in 0..sessions.len() {
        if d == from { continue; }
        let s = &mut sessions[d];
        let Some(i) = s.slots.iter().position(|x| x.src == Some(from_id)) else { continue };
        let Some(pt) = opus_pt(&s.rtc) else { continue };
        let (mid, seq) = (s.slots[i].mid, s.slots[i].seq);
        s.slots[i].seq += 1;
        if let Some(tx) = s.rtc.direct_api().stream_tx_by_mid(mid, None) {
            tx.write_rtp(RtpWrite::new(pt, seq.into(), p.header.timestamp, now, p.payload.clone()).marker(p.header.marker));
            touched.push(d);
        } else {
            warn!("{}: no send stream for mid {mid}", s.name);
        }
    }
}

fn ask_sharer_for_keyframe(sessions: &mut [Session], chan: &mut ChanState, now: Instant, touched: &mut Vec<usize>) {
    let Some(sid) = chan.sharer else { return };
    if chan.last_pli.is_some_and(|t| now.duration_since(t) < PLI_MIN_INTERVAL) { chan.pli_suppressed += 1; chan.pli_pending = true; return; }
    let Some(i) = sessions.iter().position(|s| s.id == sid) else { return };
    let Some(mid) = sessions[i].v_rx else { return };
    if let Some(rx) = sessions[i].rtc.direct_api().stream_rx_by_mid(mid, None) {
        rx.request_keyframe(KeyframeRequestKind::Pli);
        chan.last_pli = Some(now);
        chan.pli_pending = false;
        chan.pli_forwarded += 1;
        touched.push(i);
    }
}

/// SRTP receivers assume a new stream starts in its first 65536 packets (rollover counter 0), and that counter is never
/// sent. The channel's numbering keeps growing across shares, so each subscriber's copy restarts near zero. The 1000
/// leaves room for packets that arrive just before the first one seen.
fn subscriber_seq(base: &mut Option<u64>, seq: u64) -> Option<u64> {
    seq.checked_sub(*base.get_or_insert_with(|| seq.saturating_sub(1000)))
}

/// Forward the sharer's H.264 RTP unchanged. Source sequence numbers are kept so subscribers can NACK.
fn forward_video(sessions: &mut [Session], from: usize, p: &RtpPacket, chan: &mut ChanState, now: Instant, touched: &mut Vec<usize>) {
    let from_id = sessions[from].id;
    // Only the member who took the slot with ShareStart may send video; everything else is dropped.
    if chan.sharer != Some(from_id) { chan.video_dropped += 1; return; }
    let (src_seq, src_ts) = (*p.seq_no, p.header.timestamp);
    if chan.rebase {
        chan.rebase = false;
        chan.seq_off = chan.last_out_seq.wrapping_add(1).wrapping_sub(src_seq);
        chan.ts_off = chan.last_out_ts.wrapping_add(3000).wrapping_sub(src_ts);
    }
    let (out_seq, out_ts) = (src_seq.wrapping_add(chan.seq_off), src_ts.wrapping_add(chan.ts_off));
    chan.last_out_seq = out_seq;
    chan.last_out_ts = out_ts;
    for d in 0..sessions.len() {
        if d == from { continue; }
        let s = &mut sessions[d];
        let Some(mid) = s.v_tx else { continue };
        let first = !s.v_tx_init;
        let Some(seq) = subscriber_seq(&mut s.v_seq_base, out_seq) else { continue };
        if let Some(tx) = s.rtc.direct_api().stream_tx_by_mid(mid, None) {
            if first {
                tx.set_rtx_cache(512, Duration::from_secs(2), None);
                s.v_tx_init = true;
            }
            tx.write_rtp(RtpWrite::new(proto::H264_PT.into(), seq.into(), out_ts, now, p.payload.clone()).marker(p.header.marker).nackable(true));
            touched.push(d);
        }
    }
}

fn ensure_tx_stream(rtc: &mut Rtc, mid: Mid) {
    if rtc.direct_api().stream_tx_by_mid(mid, None).is_none() {
        info!("declaring send stream for mid {mid}");
        rtc.direct_api().declare_stream_tx(Ssrc::from(rand::random::<u32>() | 1), None, mid, None);
    }
}

/// Give every ordered pair (a -> b) a free send slot on b. Idempotent; runs whenever slots appear or members change.
fn relink(sessions: &mut [Session]) {
    for a in 0..sessions.len() {
        for b in 0..sessions.len() {
            if a == b { continue; }
            let (a_id, a_name) = (sessions[a].id, sessions[a].name.clone());
            let s = &mut sessions[b];
            if s.slots.iter().any(|x| x.src == Some(a_id)) { continue; }
            if let Some(i) = s.slots.iter().position(|x| x.src.is_none()) {
                s.slots[i].src = Some(a_id);
                let mid = s.slots[i].mid;
                info!("{} receives {a_name} on mid {mid}", s.name);
                ensure_tx_stream(&mut s.rtc, mid);
            }
        }
    }
}

fn process(sessions: &mut Vec<Session>, chan: &mut ChanState, i: usize, evs: Vec<Event>, now: Instant, touched: &mut Vec<usize>) {
    for e in evs {
        match e {
            Event::MediaAdded(m) => {
                info!("{}: media {} {:?} {:?}", sessions[i].name, m.mid, m.kind, m.direction);
                match (m.kind, m.direction) {
                    (MediaKind::Audio, Direction::SendOnly) => sessions[i].slots.push(Slot { mid: m.mid, src: None, seq: 0 }),
                    (MediaKind::Video, Direction::RecvOnly) => sessions[i].v_rx = Some(m.mid),
                    (MediaKind::Video, Direction::SendOnly) => {
                        sessions[i].v_tx = Some(m.mid);
                        // A new viewer needs a keyframe now, not at the next 2 s IDR.
                        ask_sharer_for_keyframe(sessions, chan, now, touched);
                    }
                    _ => {}
                }
                relink(sessions);
                touched.extend(0..sessions.len());
            }
            Event::RtpPacket(p) if p.header.payload_type == proto::H264_PT.into() => forward_video(sessions, i, &p, chan, now, touched),
            Event::RtpPacket(p) => forward(sessions, i, &p, now, touched),
            Event::KeyframeRequest(_) => ask_sharer_for_keyframe(sessions, chan, now, touched),
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => sessions[i].dead = true,
            Event::Connected => info!("{}: connected", sessions[i].name),
            _ => {}
        }
    }
}

fn remove(sessions: &mut Vec<Session>, chan: &mut ChanState, i: usize, sh: &Shared) {
    let s = sessions.remove(i);
    if chan.sharer == Some(s.id) { chan.sharer = None; info!("{} stopped sharing (left)", s.name); }
    info!("{} left ({})", s.name, s.why);
    if let Some(k) = s.kick { let _ = k.send(s.why.into()); }
    if let Some(a) = s.addr { sh.by_addr.lock().unwrap().remove(&a); }
    if s.why != "left" { sh.stats.kicked.fetch_add(1, Relaxed); }
    for o in sessions.iter_mut() {
        for slot in o.slots.iter_mut() { if slot.src == Some(s.id) { slot.src = None; } }
    }
    broadcast_presence(sessions, chan);
}

/// Send the full member list to everyone. A member whose queue is full is not reading: drop it.
fn broadcast_presence(sessions: &mut [Session], chan: &ChanState) {
    let members: Vec<MemberInfo> = sessions.iter().map(|s| MemberInfo { name: s.name.clone(), muted: s.muted, sharing: chan.sharer == Some(s.id) }).collect();
    for s in sessions.iter_mut() {
        if s.out.try_send(ServerMsg::Presence { members: members.clone() }).is_err() && !s.dead {
            s.why = "too slow reading signaling messages";
            s.dead = true;
        }
    }
}

/// Make `id` the sharer (None clears the slot). A replaced sharer is told to stop.
fn set_sharer(sessions: &mut [Session], chan: &mut ChanState, id: Option<u64>, now: Instant, touched: &mut Vec<usize>) {
    if chan.sharer == id { return; }
    if let Some(old) = chan.sharer.and_then(|o| sessions.iter().find(|s| s.id == o)) {
        if id.is_some() { let _ = old.out.try_send(ServerMsg::ShareStopped { reason: "replaced by another share".into() }); }
        info!("{} stopped sharing", old.name);
    }
    chan.sharer = id;
    if let Some(n) = id.and_then(|n| sessions.iter().find(|s| s.id == n)) {
        info!("{} is now sharing", n.name);
        chan.rebase = true;
        chan.last_pli = None;
        ask_sharer_for_keyframe(sessions, chan, now, touched);
    }
    broadcast_presence(sessions, chan);
}

const REMOVED: &str = "removed by the admin";

/// Members held until an admin accepts them, by name.
type Waiting = HashMap<String, (u64, oneshot::Sender<Result<(), String>>)>;

fn may_join(sh: &Shared, cfg: &Config, channel: &str, member: &str) -> bool {
    !cfg.needs_admission() || cfg.is_admin(member) || sh.admissions.lock().unwrap().has(channel, member)
}

/// Tell every admin in the channel who is waiting and who is admitted.
fn tell_admins(sessions: &mut [Session], waiting: &Waiting, sh: &Shared, channel: &str) {
    let cfg = sh.cfg();
    let mut names: Vec<String> = waiting.keys().cloned().collect();
    names.sort();
    let mut admitted = sh.admissions.lock().unwrap().list(channel);
    admitted.retain(|n| cfg.member(n).is_some_and(|m| !m.admin));
    for s in sessions.iter_mut().filter(|s| cfg.is_admin(&s.name)) {
        let _ = s.out.try_send(ServerMsg::Admin { waiting: names.clone(), admitted: admitted.clone() });
    }
}

/// Admit, deny or kick, from a member who is an admin now.
fn admin_action(sessions: &mut [Session], waiting: &mut Waiting, sh: &Shared, channel: &str, msg: ClientMsg) {
    match msg {
        ClientMsg::Admit { name } => {
            let Some((_, reply)) = waiting.remove(&name) else { return };
            sh.admissions.lock().unwrap().set(channel, &name, true);
            info!("[{channel}] {name} admitted");
            let _ = reply.send(Ok(()));
        }
        ClientMsg::Deny { name } => {
            let Some((_, reply)) = waiting.remove(&name) else { return };
            info!("[{channel}] {name} denied");
            let _ = reply.send(Err("the admin did not let you in".into()));
        }
        ClientMsg::Kick { name } => {
            if sh.cfg().is_admin(&name) { return; }
            sh.admissions.lock().unwrap().set(channel, &name, false);
            info!("[{channel}] {name} removed by an admin");
            if let Some(s) = sessions.iter_mut().find(|s| s.name == name) { s.why = REMOVED; s.dead = true; }
        }
        _ => return,
    }
    tell_admins(sessions, waiting, sh, channel);
}

async fn flush(sh: &Shared, out: &mut Out) {
    for (dst, data) in out.drain(..) {
        let _ = sh.sock.send_to(&data, dst).await;
    }
}

async fn channel_task(name: String, mut inbox: mpsc::Receiver<ChanMsg>, me: mpsc::Sender<ChanMsg>, sh: Arc<Shared>) {
    let mut sessions: Vec<Session> = vec![];
    let mut chan = ChanState::default();
    let mut next_id = 0u64;
    let mut waiting = Waiting::new();
    let mut out: Out = vec![];
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut seen_gen = sh.cfg_gen.load(Relaxed);
    loop {
        let deadline = sessions.iter().map(|s| s.next).min().unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            msg = inbox.recv() => {
                let Some(msg) = msg else { break };
                let now = Instant::now();
                match msg {
                    ChanMsg::Join { ufrag, pass, member, token, offer, kick, out: sig, reply } => {
                        // The same member joining again replaces the old session (a crashed client must be able to come back).
                        if let Some(i) = sessions.iter().position(|s| s.name == member) {
                            sessions[i].why = "replaced by a new join of the same member";
                            remove(&mut sessions, &mut chan, i, &sh);
                        }
                        // Removed between being let through and joining.
                        if !may_join(&sh, &sh.cfg(), &name, &member) { let _ = reply.send(Err(REMOVED.into())); continue; }
                        if sessions.len() >= MAX_MEMBERS { let _ = reply.send(Err("channel full".into())); continue; }
                        let creds = IceCreds { ufrag: ufrag.clone(), pass };
                        let mut rtc = proto::media_config(Rtc::builder()).set_rtp_mode(true).set_ice_lite(true).set_local_ice_credentials(creds).build(now);
                        rtc.add_local_candidate(Candidate::host(sh.adv, "udp").unwrap());
                        let answer = match rtc.sdp_api().accept_offer(offer) {
                            Ok(a) => a,
                            Err(e) => { let _ = reply.send(Err(format!("bad offer: {e}"))); continue; }
                        };
                        let s = Session { id: next_id, ufrag, name: member, token, created: now, kick: Some(kick), why: "connection lost", muted: false, out: sig, rtc, addr: None, slots: vec![], v_rx: None, v_tx: None, v_tx_init: false, v_seq_base: None, next: now, last_rx: now, dead: false };
                        next_id += 1;
                        let _ = reply.send(Ok(answer.to_sdp_string()));
                        sessions.push(s);
                        let n = sessions.len() - 1;
                        let mut evs = vec![];
                        pump(&mut sessions[n], now, &mut out, &mut evs);
                        let mut touched = vec![];
                        process(&mut sessions, &mut chan, n, evs, now, &mut touched);
                        touched.sort(); touched.dedup();
                        for d in touched { let mut ev = vec![]; pump(&mut sessions[d], now, &mut out, &mut ev); }
                        info!("[{name}] {} joined ({} members)", sessions[n].name, sessions.len());
                        broadcast_presence(&mut sessions, &chan);
                        tell_admins(&mut sessions, &waiting, &sh, &name);
                    }
                    ChanMsg::Knock { id, member, reply } => {
                        if may_join(&sh, &sh.cfg(), &name, &member) { let _ = reply.send(Ok(())); continue; }
                        info!("[{name}] {member} is waiting for an admin");
                        if let Some((_, old)) = waiting.insert(member, (id, reply)) { let _ = old.send(Err("replaced by a new join of the same member".into())); }
                        tell_admins(&mut sessions, &waiting, &sh, &name);
                    }
                    ChanMsg::Unknock { id, member } => {
                        if waiting.get(&member).is_some_and(|(w, _)| *w == id) {
                            waiting.remove(&member);
                            tell_admins(&mut sessions, &waiting, &sh, &name);
                        }
                    }
                    ChanMsg::Ctl { ufrag, msg } => {
                        let Some(i) = sessions.iter().position(|s| s.ufrag == ufrag) else { continue };
                        let id = sessions[i].id;
                        let mut touched = vec![];
                        match msg {
                            ClientMsg::Mute { muted } => if sessions[i].muted != muted {
                                sessions[i].muted = muted;
                                broadcast_presence(&mut sessions, &chan);
                            },
                            ClientMsg::ShareStart => set_sharer(&mut sessions, &mut chan, Some(id), now, &mut touched),
                            ClientMsg::ShareStop => if chan.sharer == Some(id) { set_sharer(&mut sessions, &mut chan, None, now, &mut touched) },
                            m @ (ClientMsg::Admit { .. } | ClientMsg::Deny { .. } | ClientMsg::Kick { .. }) => {
                                if sh.cfg().is_admin(&sessions[i].name) { admin_action(&mut sessions, &mut waiting, &sh, &name, m); }
                            }
                            _ => {}
                        }
                        touched.sort(); touched.dedup();
                        for d in touched { let mut ev = vec![]; pump(&mut sessions[d], now, &mut out, &mut ev); }
                    }
                    ChanMsg::Leave { ufrag } => {
                        if let Some(i) = sessions.iter().position(|s| s.ufrag == ufrag) {
                            sessions[i].why = "left";
                            remove(&mut sessions, &mut chan, i, &sh);
                        }
                    }
                    ChanMsg::Udp { source, dest, data } => {
                        let Ok(contents) = (&data[..]).try_into() else { continue };
                        let input = Input::Receive(now, Receive { proto: Protocol::Udp, source, destination: dest, contents });
                        // Known address: its session. Unknown address: only a STUN check that passes MESSAGE-INTEGRITY
                        // for a session's ICE password can claim (or move) a session.
                        let idx = sessions.iter().position(|s| s.addr == Some(source)).or_else(|| {
                            if stun_ufrag(&data).is_none() { return None; }
                            sessions.iter().position(|s| s.rtc.accepts(&input))
                        });
                        let Some(i) = idx else { sh.stats.udp_unknown.fetch_add(1, Relaxed); continue };
                        if sessions[i].addr != Some(source) {
                            let old = sessions[i].addr.replace(source);
                            let mut by_addr = sh.by_addr.lock().unwrap();
                            if let Some(o) = old {
                                by_addr.remove(&o);
                                sh.stats.repins.fetch_add(1, Relaxed);
                                info!("{}: re-pinned {o} -> {source}", sessions[i].name);
                            } else {
                                sh.stats.pins.fetch_add(1, Relaxed);
                                info!("{}: pinned {source}", sessions[i].name);
                            }
                            by_addr.insert(source, me.clone());
                            drop(by_addr);
                            if let Some(t) = sh.tickets.lock().unwrap().get_mut(&sessions[i].ufrag) { t.pinned = true; }
                        }
                        sessions[i].last_rx = now;
                        if sessions[i].rtc.handle_input(input).is_err() { sessions[i].dead = true; }
                        let mut evs = vec![];
                        pump(&mut sessions[i], now, &mut out, &mut evs);
                        let mut touched = vec![];
                        process(&mut sessions, &mut chan, i, evs, now, &mut touched);
                        touched.sort(); touched.dedup();
                        for d in touched { let mut ev = vec![]; pump(&mut sessions[d], now, &mut out, &mut ev); }
                    }
                }
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                let now = Instant::now();
                for i in 0..sessions.len() {
                    let mut evs = vec![];
                    pump(&mut sessions[i], now, &mut out, &mut evs);
                    let mut touched = vec![];
                    process(&mut sessions, &mut chan, i, evs, now, &mut touched);
                    if sessions[i].addr.is_some() && now.duration_since(sessions[i].last_rx) > LIVENESS { sessions[i].dead = true; }
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                if chan.pli_pending {
                    let mut touched = vec![];
                    ask_sharer_for_keyframe(&mut sessions, &mut chan, now, &mut touched);
                    for d in touched { let mut ev = vec![]; pump(&mut sessions[d], now, &mut out, &mut ev); }
                }
                let cfg = sh.cfg();
                let ticket = Duration::from_secs(cfg.limits.ticket_seconds);
                for s in sessions.iter_mut() {
                    if s.addr.is_none() && !s.dead && now.duration_since(s.created) > ticket {
                        s.why = "join ticket expired";
                        s.dead = true;
                        sh.stats.tickets_expired.fetch_add(1, Relaxed);
                    }
                }
                // Config reload: kick sessions whose token or channel is gone (kick by removing the token).
                let g = sh.cfg_gen.load(Relaxed);
                if g != seen_gen {
                    seen_gen = g;
                    for s in sessions.iter_mut() {
                        if s.dead { continue; }
                        if !cfg.has_channel(&name) { s.why = "channel removed from the server config"; s.dead = true; }
                        else if !cfg.member(&s.name).is_some_and(|m| m.token == s.token) { s.why = "member removed from the server config"; s.dead = true; }
                    }
                    // Waiting members: drop the ones the config no longer has, let in the ones it no longer holds back.
                    let names: Vec<String> = waiting.keys().cloned().collect();
                    for n in names {
                        let answer = if !cfg.has_channel(&name) || cfg.member(&n).is_none() { Err("member removed from the server config".to_string()) }
                            else if may_join(&sh, &cfg, &name, &n) { Ok(()) } else { continue };
                        if let Some((_, reply)) = waiting.remove(&n) { let _ = reply.send(answer); }
                    }
                    tell_admins(&mut sessions, &waiting, &sh, &name);
                }
            }
        }
        while let Some(i) = sessions.iter().position(|s| s.dead) { remove(&mut sessions, &mut chan, i, &sh); }
        flush(&sh, &mut out).await;
    }
}

fn stun_ufrag(d: &[u8]) -> Option<String> {
    if d.len() < 20 || d[0] & 0xC0 != 0 || d[4..8] != [0x21, 0x12, 0xA4, 0x42] { return None; }
    let mut i = 20;
    while i + 4 <= d.len() {
        let t = u16::from_be_bytes([d[i], d[i + 1]]);
        let l = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        let v = d.get(i + 4..i + 4 + l)?;
        if t == 0x0006 { return std::str::from_utf8(v).ok()?.split(':').next().map(String::from); }
        i += 4 + ((l + 3) & !3);
    }
    None
}

/// One UDP receiver. Known (pinned) sources go straight to their channel. Anything else is rate-limited per IP
/// and must be a STUN check carrying a live ticket's ufrag; the channel task then verifies MESSAGE-INTEGRITY.
async fn udp_loop(sh: Arc<Shared>) {
    let mut buf = vec![0u8; 2048];
    loop {
        let Ok((n, src)) = sh.sock.recv_from(&mut buf).await else { continue };
        let data = buf[..n].to_vec();
        let known = sh.by_addr.lock().unwrap().get(&src).cloned();
        let tx = match known {
            Some(t) => t,
            None => {
                let now = Instant::now();
                if !sh.udp_limit.lock().unwrap().allow(src.ip(), now) { sh.stats.udp_rate_limited.fetch_add(1, Relaxed); continue; }
                let route = stun_ufrag(&data).and_then(|u| {
                    sh.tickets.lock().unwrap().get(&u).filter(|t| t.pinned || t.expires > now).map(|t| t.chan.clone())
                });
                match route {
                    Some(t) => t,
                    None => { sh.stats.udp_unknown.fetch_add(1, Relaxed); continue; }
                }
            }
        };
        if tx.try_send(ChanMsg::Udp { source: src, dest: sh.adv, data }).is_err() { sh.stats.queue_full.fetch_add(1, Relaxed); } // full queue: drop
    }
}

async fn recv_msg(ws: &mut WebSocket) -> Option<ClientMsg> {
    loop {
        match ws.recv().await? {
            Ok(Message::Text(t)) => return serde_json::from_str(&t).ok(),
            Ok(Message::Close(_)) | Err(_) => return None,
            _ => continue,
        }
    }
}

async fn send_msg(ws: &mut WebSocket, m: &ServerMsg) {
    let _ = ws.send(Message::Text(serde_json::to_string(m).unwrap().into())).await;
}

async fn send_err(ws: &mut WebSocket, message: &str) {
    send_msg(ws, &ServerMsg::Error { message: message.into() }).await;
}

fn random_hex(n: usize) -> String {
    (0..n).map(|_| format!("{:x}", rand::random::<u8>() & 0xf)).collect()
}

/// Join + Offer, in that order, within the handshake time. Returns (channel, member name, token, offer).
async fn handshake(ws: &mut WebSocket, sh: &Shared) -> Option<(String, String, String, SdpOffer)> {
    let Some(ClientMsg::Join { version, channel, token }) = recv_msg(ws).await else { return None };
    if version != PROTOCOL_VERSION {
        send_err(ws, &format!("protocol version {version} not supported, server is {PROTOCOL_VERSION}")).await;
        return None;
    }
    let cfg = sh.cfg();
    let Some(member) = cfg.member_for_token(&token) else {
        sh.stats.bad_auth.fetch_add(1, Relaxed);
        send_err(ws, "unauthorized").await;
        return None;
    };
    if !cfg.has_channel(&channel) { send_err(ws, "unknown channel").await; return None; }
    let name = member.name.clone();
    let Some(ClientMsg::Offer { sdp }) = recv_msg(ws).await else { return None };
    let Ok(offer) = SdpOffer::from_sdp_string(&sdp) else { send_err(ws, "bad sdp").await; return None };
    Some((channel, name, token, offer))
}

fn channel_sender(sh: &Arc<Shared>, channel: &str) -> mpsc::Sender<ChanMsg> {
    let mut map = sh.channels.lock().unwrap();
    map.entry(channel.to_string()).or_insert_with(|| {
        let (tx, rx) = mpsc::channel(sh.cfg().limits.packet_queue);
        tokio::spawn(channel_task(channel.to_string(), rx, tx.clone(), sh.clone()));
        tx
    }).clone()
}

/// Hold the connection until this member may join. False: refused, or the client went away.
async fn admitted(ws: &mut WebSocket, chan: &mpsc::Sender<ChanMsg>, member: &str) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Relaxed);
    let (tx, mut rx) = oneshot::channel();
    if chan.send(ChanMsg::Knock { id, member: member.into(), reply: tx }).await.is_err() { return false; }
    // The usual case answers at once; only a real wait is announced.
    let mut answer = tokio::time::timeout(Duration::from_millis(200), &mut rx).await.ok();
    if answer.is_none() { send_msg(ws, &ServerMsg::Waiting).await; }
    // Pings keep a proxy from closing the idle connection.
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    while answer.is_none() {
        tokio::select! {
            r = &mut rx => answer = Some(r),
            m = ws.recv() => if matches!(m, Some(Ok(Message::Close(_))) | Some(Err(_)) | None) {
                let _ = chan.send(ChanMsg::Unknock { id, member: member.into() }).await;
                return false;
            },
            _ = ping.tick() => { let _ = ws.send(Message::Ping(Default::default())).await; }
        }
    }
    match answer {
        Some(Ok(Ok(()))) => true,
        Some(Ok(Err(why))) => { send_err(ws, &why).await; false }
        _ => false,
    }
}

async fn ws_session(mut ws: WebSocket, sh: Arc<Shared>, permit: OwnedSemaphorePermit) {
    let hs = Duration::from_secs(sh.cfg().limits.handshake_seconds);
    let Ok(Some((channel, member, token, offer))) = tokio::time::timeout(hs, handshake(&mut ws, &sh)).await else { return };
    drop(permit); // authenticated: no longer counts against the unauthenticated cap
    let chan = channel_sender(&sh, &channel);
    if !admitted(&mut ws, &chan, &member).await { return; }
    let cfg = sh.cfg();
    let ufrag = random_hex(32);
    let pass = random_hex(24);
    let now = Instant::now();
    let issued = {
        let mut t = sh.tickets.lock().unwrap();
        t.retain(|_, x| x.pinned || x.expires > now);
        let pending = t.values().filter(|x| !x.pinned && x.member == member).count();
        if pending >= cfg.limits.pending_tickets_per_member { false } else {
            t.insert(ufrag.clone(), Ticket { chan: chan.clone(), member: member.clone(), expires: now + Duration::from_secs(cfg.limits.ticket_seconds), pinned: false });
            true
        }
    };
    if !issued {
        sh.stats.too_many_pending.fetch_add(1, Relaxed);
        send_err(&mut ws, "too many pending joins").await;
        return;
    }
    let (rtx, rrx) = oneshot::channel();
    let (ktx, mut krx) = oneshot::channel();
    let (otx, mut orx) = mpsc::channel::<ServerMsg>(64);
    let _ = chan.send(ChanMsg::Join { ufrag: ufrag.clone(), pass, member, token, offer, kick: ktx, out: otx, reply: rtx }).await;
    match rrx.await {
        Ok(Ok(sdp)) => {
            send_msg(&mut ws, &ServerMsg::Answer { sdp }).await;
            loop {
                tokio::select! {
                    m = ws.recv() => match m {
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(Message::Text(t))) => {
                            if let Ok(msg @ (ClientMsg::Mute { .. } | ClientMsg::ShareStart | ClientMsg::ShareStop | ClientMsg::Admit { .. } | ClientMsg::Deny { .. } | ClientMsg::Kick { .. })) = serde_json::from_str::<ClientMsg>(&t) {
                                let _ = chan.send(ChanMsg::Ctl { ufrag: ufrag.clone(), msg }).await;
                            }
                        }
                        _ => {}
                    },
                    Some(m) = orx.recv() => send_msg(&mut ws, &m).await,
                    why = &mut krx => {
                        if let Ok(why) = why { send_err(&mut ws, &why).await; }
                        break;
                    }
                }
            }
        }
        Ok(Err(message)) => send_err(&mut ws, &message).await,
        Err(_) => {}
    }
    sh.tickets.lock().unwrap().remove(&ufrag);
    let _ = chan.send(ChanMsg::Leave { ufrag }).await;
}

fn client_ip(cfg: &Config, peer: SocketAddr, headers: &HeaderMap) -> std::net::IpAddr {
    if cfg.server.trust_forwarded_for {
        if let Some(ip) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next()).and_then(|v| v.trim().parse().ok()) { return ip; }
    }
    peer.ip()
}

async fn ws_handler(ws: WebSocketUpgrade, State(sh): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    let ip = client_ip(&sh.cfg(), peer, &headers);
    if !sh.ws_limit.lock().unwrap().allow(ip, Instant::now()) {
        sh.stats.ws_rate_limited.fetch_add(1, Relaxed);
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let Ok(permit) = sh.unauth.clone().try_acquire_owned() else {
        sh.stats.ws_unauth_full.fetch_add(1, Relaxed);
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.max_message_size(64 * 1024).on_upgrade(move |s| ws_session(s, sh, permit))
}

fn file_stamp(p: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    std::fs::metadata(p).ok().and_then(|m| Some((m.modified().ok()?, m.len())))
}

/// File watch by polling once a second. A bad file is refused and the old config stays.
async fn reload_loop(sh: Arc<Shared>, path: PathBuf) {
    let mut last = file_stamp(&path);
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let cur = file_stamp(&path);
        if cur == last { continue; }
        last = cur;
        match Config::load(&path) {
            Ok(c) => {
                *sh.cfg.write().unwrap() = Arc::new(c);
                sh.cfg_gen.fetch_add(1, Relaxed);
                info!("config reloaded");
            }
            Err(e) => warn!("config reload refused, keeping the old config: {e}"),
        }
    }
}

pub struct Server {
    pub udp_addr: SocketAddr,
    pub http_addr: SocketAddr,
    pub serve: tokio::task::JoinHandle<()>,
    shared: Arc<Shared>,
}

impl Server {
    pub fn stats(&self) -> &Stats { &self.shared.stats }
}

/// Bind both sockets and start the tasks. `cfg_path` enables live reload. Port 0 binds a free port (tests).
pub async fn start(cfg: Config, cfg_path: Option<PathBuf>) -> std::io::Result<Server> {
    static CRYPTO: std::sync::Once = std::sync::Once::new();
    CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());
    let sock = Arc::new(UdpSocket::bind(cfg.server.bind).await?);
    let udp_addr = sock.local_addr()?;
    let mut adv = cfg.server.advertise;
    if adv.port() == 0 { adv.set_port(udp_addr.port()); }
    let listener = tokio::net::TcpListener::bind(cfg.server.http).await?;
    let http_addr = listener.local_addr()?;
    // Kept next to the config file, so admissions survive a restart.
    let admissions = Admissions::load(cfg_path.as_ref().map(|p| p.with_extension("admitted.json")))?;
    let l = cfg.limits.clone();
    let sh = Arc::new(Shared {
        sock, adv,
        cfg: RwLock::new(Arc::new(cfg)),
        cfg_gen: AtomicU64::new(0),
        by_addr: Default::default(), tickets: Default::default(), channels: Default::default(),
        udp_limit: Mutex::new(IpRate::new(Duration::from_secs(1), l.stun_per_second_per_ip)),
        ws_limit: Mutex::new(IpRate::new(Duration::from_secs(60), l.connections_per_minute_per_ip)),
        unauth: Arc::new(Semaphore::new(l.unauthenticated_connections)),
        stats: Stats::default(),
        admissions: Mutex::new(admissions),
    });
    tokio::spawn(udp_loop(sh.clone()));
    if let Some(p) = cfg_path { tokio::spawn(reload_loop(sh.clone(), p)); }
    let app = Router::new().route("/ws", get(ws_handler)).with_state(sh.clone());
    let serve = tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    info!("sfu udp {udp_addr} advertise {adv} ws http://{http_addr}/ws");
    Ok(Server { udp_addr, http_addr, serve, shared: sh })
}

#[cfg(test)]
mod seq_tests {
    #[test]
    fn late_subscriber_starts_in_the_first_rollover() {
        let mut base = None;
        let late = 4 * 65536 + 123;
        assert_eq!(super::subscriber_seq(&mut base, late), Some(1000));
        assert_eq!(super::subscriber_seq(&mut base, late + 1), Some(1001));
        assert_eq!(super::subscriber_seq(&mut base, late - 5), Some(995), "reordered packet");
        assert_eq!(super::subscriber_seq(&mut base, late - 2000), None, "older than the stream");
        let mut fresh = None;
        assert_eq!(super::subscriber_seq(&mut fresh, 7), Some(7));
    }
}
