//! Step 2b access-control tests. Each test starts its own SFU on free localhost ports and uses str0m clients
//! plus raw UDP/WebSocket sockets as attackers. Counters in `Server::stats()` show which defence acted.
use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use proto::{ClientMsg, ServerMsg, PROTOCOL_VERSION};
use sfu::config::Config;
use sfu::Server;
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const ALICE: &str = "alice-token-0123456789abcdef";
const BOB: &str = "bob-token-0123456789abcdefgh";

fn base(overrides: &[(&str, u64)], members: &[(&str, &str)]) -> String {
    let mut lim: Vec<(&str, u64)> = vec![("connections_per_minute_per_ip", 1000), ("stun_per_second_per_ip", 1000)];
    for (k, v) in overrides {
        lim.retain(|(a, _)| a != k);
        lim.push((k, *v));
    }
    let mut t = String::from("[server]\nbind = \"127.0.0.1:0\"\nadvertise = \"127.0.0.1:0\"\nhttp = \"127.0.0.1:0\"\n[limits]\n");
    for (k, v) in lim { t += &format!("{k} = {v}\n"); }
    for c in ["general", "other", "third"] { t += &format!("[[channel]]\nname = \"{c}\"\n"); }
    for (n, tok) in members { t += &format!("[[member]]\nname = \"{n}\"\ntoken = \"{tok}\"\n"); }
    t
}

async fn server(overrides: &[(&str, u64)]) -> Server {
    let cfg = Config::parse(&base(overrides, &[("alice", ALICE), ("bob", BOB)])).unwrap();
    sfu::start(cfg, None).await.unwrap()
}

async fn ws_open(srv: &Server) -> Result<Ws, String> {
    tokio_tungstenite::connect_async(format!("ws://{}/ws", srv.http_addr)).await.map(|r| r.0).map_err(|e| format!("http: {e}"))
}

/// Next message that is not a Presence update.
async fn server_msg(ws: &mut Ws, within: Duration) -> Option<ServerMsg> {
    let end = Instant::now() + within;
    loop {
        match raw_msg(ws, end.saturating_duration_since(Instant::now())).await {
            Some(ServerMsg::Presence { .. }) => continue,
            other => return other,
        }
    }
}

async fn raw_msg(ws: &mut Ws, within: Duration) -> Option<ServerMsg> {
    let r = tokio::time::timeout(within, async {
        loop {
            match ws.next().await? {
                Ok(Message::Text(t)) => return serde_json::from_str(&t).ok(),
                Ok(Message::Close(_)) | Err(_) => return None,
                _ => continue,
            }
        }
    }).await;
    r.ok().flatten()
}

/// A str0m client in frame mode (the same role as `callcli`).
struct Client {
    rtc: Rtc,
    sock: UdpSocket,
    local: SocketAddr,
    ws: Ws,
    ufrag: String,
    pwd: String,
    cufrag: String,
    connected: bool,
    ice: Option<IceConnectionState>,
}

impl Client {
    async fn connect(srv: &Server, channel: &str, token: &str) -> Result<Client, String> {
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local = sock.local_addr().unwrap();
        let mut rtc = proto::media_config(Rtc::builder()).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
        let mut api = rtc.sdp_api();
        api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        for _ in 0..proto::RECV_SLOTS { api.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None); }
        let (offer, pending) = api.apply().unwrap();
        let cufrag = offer.to_sdp_string().lines().find_map(|l| l.strip_prefix("a=ice-ufrag:")).unwrap().trim().to_string();
        let mut ws = ws_open(srv).await?;
        let join = ClientMsg::Join { version: PROTOCOL_VERSION, channel: channel.into(), token: token.into() };
        ws.send(Message::Text(serde_json::to_string(&join).unwrap().into())).await.unwrap();
        ws.send(Message::Text(serde_json::to_string(&ClientMsg::Offer { sdp: offer.to_sdp_string() }).unwrap().into())).await.unwrap();
        match server_msg(&mut ws, Duration::from_secs(5)).await {
            Some(ServerMsg::Answer { sdp }) => {
                let ufrag = sdp.lines().find_map(|l| l.strip_prefix("a=ice-ufrag:")).unwrap().trim().to_string();
                rtc.sdp_api().accept_answer(pending, SdpAnswer::from_sdp_string(&sdp).unwrap()).unwrap();
                let pwd = sdp.lines().find_map(|l| l.strip_prefix("a=ice-pwd:")).unwrap().trim().to_string();
                Ok(Client { rtc, sock, local, ws, ufrag, pwd, cufrag, connected: false, ice: None })
            }
            Some(ServerMsg::Error { message }) => Err(message),
            _ => Err("closed".into()),
        }
    }

    /// Drive the client's network loop for `d`.
    async fn run(&mut self, d: Duration) {
        let end = Instant::now() + d;
        let mut buf = vec![0u8; 2048];
        while Instant::now() < end {
            let next = loop {
                match self.rtc.poll_output() {
                    Ok(Output::Timeout(t)) => break t,
                    Ok(Output::Transmit(t)) => { let _ = self.sock.send_to(&t.contents, t.destination).await; }
                    Ok(Output::Event(Event::Connected)) => self.connected = true,
                    Ok(Output::Event(Event::IceConnectionStateChange(s))) => self.ice = Some(s),
                    Ok(Output::Event(_)) => {}
                    Err(_) => return,
                }
            };
            let wait = next.saturating_duration_since(Instant::now()).min(end.saturating_duration_since(Instant::now()));
            tokio::select! {
                r = self.sock.recv_from(&mut buf) => {
                    if let Ok((n, source)) = r {
                        if let Ok(contents) = (&buf[..n]).try_into() {
                            let _ = self.rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: self.local, contents }));
                        }
                    }
                }
                _ = tokio::time::sleep(wait) => { let _ = self.rtc.handle_input(Input::Timeout(Instant::now())); }
            }
        }
    }

    /// Run until `cond(self)` or `max` passes.
    async fn run_until(&mut self, max: Duration, cond: impl Fn(&Client) -> bool) -> bool {
        let end = Instant::now() + max;
        while Instant::now() < end {
            self.run(Duration::from_millis(100)).await;
            if cond(self) { return true; }
        }
        false
    }
}

/// STUN binding request with a USERNAME. `key` adds a MESSAGE-INTEGRITY computed with that ICE password.
fn stun(username: &str, key: Option<&str>) -> Vec<u8> {
    let mut attrs = vec![0x00, 0x06];
    attrs.extend((username.len() as u16).to_be_bytes());
    attrs.extend(username.as_bytes());
    while attrs.len() % 4 != 0 { attrs.push(0); }
    attrs.extend([0x00, 0x24, 0x00, 0x04, 0x6e, 0x7f, 0x1e, 0xff]); // PRIORITY: the parser requires it
    let mut head = vec![0x00, 0x01, 0, 0, 0x21, 0x12, 0xA4, 0x42];
    head.extend((0..12).map(|_| rand_byte()));
    let body_len = attrs.len() + if key.is_some() { 24 } else { 0 };
    head[2..4].copy_from_slice(&(body_len as u16).to_be_bytes());
    let mut p = head;
    p.extend(attrs);
    if let Some(k) = key {
        use hmac::{Hmac, KeyInit, Mac};
        let mut m = Hmac::<sha1::Sha1>::new_from_slice(k.as_bytes()).unwrap();
        m.update(&p); // length field already counts the MESSAGE-INTEGRITY attribute (RFC 5389 15.4)
        p.extend([0x00, 0x08, 0x00, 0x14]);
        p.extend(m.finalize().into_bytes());
    }
    p
}

fn rand_byte() -> u8 {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(7);
    (N.fetch_add(0x9E37, Relaxed).wrapping_mul(2654435761) >> 24) as u8
}

const WRONG_PWD: &str = "wrongwrongwrongwrongwrong";

async fn silent(sock: &UdpSocket) -> bool {
    let mut b = [0u8; 2048];
    tokio::time::timeout(Duration::from_millis(300), sock.recv_from(&mut b)).await.is_err()
}

#[tokio::test]
async fn bad_tokens_and_channels_are_refused() {
    let srv = server(&[]).await;
    assert_eq!(Client::connect(&srv, "general", "").await.err().unwrap(), "unauthorized");
    assert_eq!(Client::connect(&srv, "general", "nope").await.err().unwrap(), "unauthorized");
    assert_eq!(Client::connect(&srv, "general", &ALICE[..ALICE.len() - 1]).await.err().unwrap(), "unauthorized");
    assert_eq!(Client::connect(&srv, "general", &format!("{ALICE}x")).await.err().unwrap(), "unauthorized");
    assert_eq!(Client::connect(&srv, "nochannel", ALICE).await.err().unwrap(), "unknown channel");
    assert_eq!(srv.stats().bad_auth.load(Relaxed), 4);
    assert_eq!(srv.stats().pins.load(Relaxed), 0);
}

#[tokio::test]
async fn valid_member_connects_and_is_pinned() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    assert!(a.run_until(Duration::from_secs(5), |c| c.connected).await, "alice never connected");
    assert_eq!(srv.stats().pins.load(Relaxed), 1);
}

#[tokio::test]
async fn udp_without_a_ticket_is_ignored() {
    let srv = server(&[]).await;
    let raw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    raw.send_to(&[0x80; 100], srv.udp_addr).await.unwrap();
    raw.send_to(&stun("deadbeef:abcd", Some(WRONG_PWD)), srv.udp_addr).await.unwrap();
    raw.send_to(&stun("deadbeef:abcd", None), srv.udp_addr).await.unwrap();
    assert!(silent(&raw).await, "server answered an unauthenticated source");
    assert_eq!(srv.stats().udp_unknown.load(Relaxed), 3);
    assert_eq!(srv.stats().pins.load(Relaxed), 0);
}

#[tokio::test]
async fn stun_with_a_live_ufrag_but_bad_integrity_is_refused() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap(); // ticket issued, no UDP yet
    let raw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    raw.send_to(&stun(&format!("{}:{}", a.ufrag, a.cufrag), Some(WRONG_PWD)), srv.udp_addr).await.unwrap();
    raw.send_to(&stun(&format!("{}:{}", a.ufrag, a.cufrag), None), srv.udp_addr).await.unwrap();
    assert!(silent(&raw).await, "server answered a STUN check without valid MESSAGE-INTEGRITY");
    assert_eq!(srv.stats().pins.load(Relaxed), 0, "attacker pinned the session");
    assert!(srv.stats().udp_unknown.load(Relaxed) >= 1, "the signed check never reached the integrity test");
    // The real client still gets in afterwards: the attack did not burn the ticket.
    assert!(a.run_until(Duration::from_secs(5), |c| c.connected).await);
    assert_eq!(srv.stats().pins.load(Relaxed), 1);
}

#[tokio::test]
async fn stun_with_the_right_password_is_accepted_and_pins() {
    // Positive control for the refusal tests: the same hand-built packet with the real ICE password works.
    let srv = server(&[]).await;
    let a = Client::connect(&srv, "general", ALICE).await.unwrap();
    let raw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    raw.send_to(&stun(&format!("{}:{}", a.ufrag, a.cufrag), Some(&a.pwd)), srv.udp_addr).await.unwrap();
    let mut b = [0u8; 2048];
    let got = tokio::time::timeout(Duration::from_secs(2), raw.recv_from(&mut b)).await;
    assert!(got.is_ok(), "no binding response for a correctly signed check");
    assert_eq!(srv.stats().pins.load(Relaxed), 1);
}

#[tokio::test]
async fn unused_ticket_expires() {
    let srv = server(&[("ticket_seconds", 1)]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    let ufrag = a.ufrag.clone();
    match server_msg(&mut a.ws, Duration::from_secs(5)).await {
        Some(ServerMsg::Error { message }) => assert_eq!(message, "join ticket expired"),
        other => panic!("expected expiry error, got {other:?}"),
    }
    assert_eq!(srv.stats().tickets_expired.load(Relaxed), 1);
    // Even a client that now sends its checks gets nothing.
    let before = srv.stats().udp_unknown.load(Relaxed);
    a.run(Duration::from_secs(1)).await;
    assert!(!a.connected);
    assert!(srv.stats().udp_unknown.load(Relaxed) > before, "late STUN {ufrag} was not dropped");
    assert_eq!(srv.stats().pins.load(Relaxed), 0);
}

#[tokio::test]
async fn pinned_session_rejects_other_addresses() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    assert!(a.run_until(Duration::from_secs(5), |c| c.connected).await);
    let raw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // Replaying the ufrag (visible on the wire) from another address, and sending DTLS/RTP-looking junk.
    raw.send_to(&stun(&format!("{}:{}", a.ufrag, a.cufrag), Some(WRONG_PWD)), srv.udp_addr).await.unwrap();
    raw.send_to(&[0x16, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0], srv.udp_addr).await.unwrap();
    raw.send_to(&[0x80, 0x6f, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 2, 3], srv.udp_addr).await.unwrap();
    assert!(silent(&raw).await);
    assert_eq!(srv.stats().repins.load(Relaxed), 0);
    a.run(Duration::from_secs(1)).await;
    assert!(a.ice != Some(IceConnectionState::Disconnected));
    assert!(server_msg(&mut a.ws, Duration::from_millis(200)).await.is_none(), "alice was dropped");
}

#[tokio::test]
async fn member_can_move_address_with_valid_integrity() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    assert!(a.run_until(Duration::from_secs(5), |c| c.connected).await);
    // NAT rebinding: the same client now sends from a new source port.
    a.sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let moved = a.run_until(Duration::from_secs(20), |_| srv.stats().repins.load(Relaxed) >= 1).await;
    assert!(moved, "session was not re-pinned within 20 s");
    assert!(server_msg(&mut a.ws, Duration::from_millis(200)).await.is_none(), "alice was dropped");
}

#[tokio::test]
async fn udp_flood_from_unknown_sources_is_rate_limited() {
    let srv = server(&[("stun_per_second_per_ip", 20)]).await;
    let raw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let p = stun("deadbeef:abcd", None);
    for _ in 0..300 { raw.send_to(&p, srv.udp_addr).await.unwrap(); }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (limited, unknown) = (srv.stats().udp_rate_limited.load(Relaxed), srv.stats().udp_unknown.load(Relaxed));
    assert!(limited >= 200, "rate limited only {limited}");
    assert!(unknown <= 60, "{unknown} reached the ticket check");
}

#[tokio::test]
async fn websocket_connections_per_ip_are_limited() {
    let srv = server(&[("connections_per_minute_per_ip", 5)]).await;
    let mut held = vec![];
    let mut refused = 0;
    for _ in 0..8 {
        match ws_open(&srv).await { Ok(w) => held.push(w), Err(e) => { assert!(e.contains("429"), "{e}"); refused += 1; } }
    }
    assert_eq!((held.len(), refused), (5, 3));
    assert_eq!(srv.stats().ws_rate_limited.load(Relaxed), 3);
}

#[tokio::test]
async fn unauthenticated_connections_are_capped_and_time_out() {
    let srv = server(&[("unauthenticated_connections", 3), ("handshake_seconds", 1)]).await;
    let mut held = vec![];
    for _ in 0..3 { held.push(ws_open(&srv).await.unwrap()); }
    let e = ws_open(&srv).await.err().expect("fourth connection must be refused");
    assert!(e.contains("503"), "{e}");
    assert_eq!(srv.stats().ws_unauth_full.load(Relaxed), 1);
    // The silent connections are closed after the handshake time and free their slots.
    for w in held.iter_mut() { assert!(server_msg(w, Duration::from_secs(4)).await.is_none()); }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(ws_open(&srv).await.is_ok());
}

#[tokio::test]
async fn pending_tickets_per_member_are_capped() {
    let srv = server(&[("pending_tickets_per_member", 2)]).await;
    let _a = Client::connect(&srv, "general", ALICE).await.unwrap();
    let _b = Client::connect(&srv, "other", ALICE).await.unwrap();
    assert_eq!(Client::connect(&srv, "third", ALICE).await.err().unwrap(), "too many pending joins");
    // Another member is not affected.
    assert!(Client::connect(&srv, "general", BOB).await.is_ok());
    assert_eq!(srv.stats().too_many_pending.load(Relaxed), 1);
}

#[tokio::test]
async fn rejoining_replaces_the_old_session() {
    let srv = server(&[]).await;
    let mut first = Client::connect(&srv, "general", ALICE).await.unwrap();
    let _second = Client::connect(&srv, "general", ALICE).await.unwrap();
    match server_msg(&mut first.ws, Duration::from_secs(3)).await {
        Some(ServerMsg::Error { message }) => assert!(message.contains("replaced"), "{message}"),
        other => panic!("expected replaced, got {other:?}"),
    }
}

#[tokio::test]
async fn removing_a_token_kicks_that_member_within_5_seconds() {
    let dir = std::env::temp_dir().join(format!("sfu-kick-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sfu.toml");
    let both = base(&[], &[("alice", ALICE), ("bob", BOB)]);
    std::fs::write(&path, &both).unwrap();
    let srv = sfu::start(Config::load(&path).unwrap(), Some(path.clone())).await.unwrap();
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    let mut b = Client::connect(&srv, "general", BOB).await.unwrap();
    let (ra, rb) = tokio::join!(a.run_until(Duration::from_secs(5), |c| c.connected), b.run_until(Duration::from_secs(5), |c| c.connected));
    assert!(ra && rb);

    // A broken file is refused and nobody is kicked.
    std::fs::write(&path, "this is not toml [[[").unwrap();
    tokio::join!(a.run(Duration::from_millis(2500)), b.run(Duration::from_millis(2500)));
    assert_eq!(srv.stats().kicked.load(Relaxed), 0, "a bad config kicked someone");

    // Remove alice only.
    let t0 = Instant::now();
    std::fs::write(&path, base(&[], &[("bob", BOB)])).unwrap();
    while srv.stats().kicked.load(Relaxed) == 0 && t0.elapsed() < Duration::from_secs(8) {
        tokio::join!(a.run(Duration::from_millis(100)), b.run(Duration::from_millis(100)));
    }
    let took = t0.elapsed();
    assert!(took < Duration::from_secs(5), "kick took {took:?}");
    match server_msg(&mut a.ws, Duration::from_secs(1)).await {
        Some(ServerMsg::Error { message }) => assert!(message.contains("removed"), "{message}"),
        other => panic!("alice expected a removal error, got {other:?}"),
    }
    // Bob stays connected.
    tokio::join!(a.run(Duration::from_millis(500)), b.run(Duration::from_secs(2)));
    assert!(server_msg(&mut b.ws, Duration::from_millis(200)).await.is_none(), "bob was dropped");
    assert_eq!(srv.stats().kicked.load(Relaxed), 1);
    // A kicked member's old token no longer joins.
    assert_eq!(Client::connect(&srv, "general", ALICE).await.err().unwrap(), "unauthorized");
    let _ = std::fs::remove_file(&path);
}

// ---- presence and share slot ----

async fn send(ws: &mut Ws, m: &ClientMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into())).await.unwrap();
}

/// Read messages until a Presence satisfying `ok` arrives.
async fn presence_where(ws: &mut Ws, ok: impl Fn(&[proto::MemberInfo]) -> bool) -> Vec<proto::MemberInfo> {
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        if let Some(ServerMsg::Presence { members }) = raw_msg(ws, Duration::from_millis(500)).await {
            if ok(&members) { return members; }
        }
    }
    panic!("expected presence never arrived");
}

#[tokio::test]
async fn presence_lists_members_mute_and_sharer() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    presence_where(&mut a.ws, |m| m.len() == 1).await;
    let mut b = Client::connect(&srv, "general", BOB).await.unwrap();
    let m = presence_where(&mut a.ws, |m| m.len() == 2).await;
    assert_eq!(m.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["alice", "bob"]);
    presence_where(&mut b.ws, |m| m.len() == 2).await;

    send(&mut b.ws, &ClientMsg::Mute { muted: true }).await;
    presence_where(&mut a.ws, |m| m.iter().any(|x| x.name == "bob" && x.muted)).await;

    send(&mut a.ws, &ClientMsg::ShareStart).await;
    presence_where(&mut b.ws, |m| m.iter().any(|x| x.name == "alice" && x.sharing)).await;

    // Bob takes the slot: alice is told to stop, only bob is marked as sharing.
    send(&mut b.ws, &ClientMsg::ShareStart).await;
    let m = presence_where(&mut a.ws, |m| m.iter().any(|x| x.name == "bob" && x.sharing)).await;
    assert!(!m.iter().find(|x| x.name == "alice").unwrap().sharing);
    // The sharer leaving frees the slot.
    drop(b);
    presence_where(&mut a.ws, |m| m.len() == 1 && !m[0].sharing).await;
}

#[tokio::test]
async fn replaced_sharer_gets_share_stopped() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    let mut b = Client::connect(&srv, "general", BOB).await.unwrap();
    presence_where(&mut a.ws, |m| m.len() == 2).await;
    send(&mut a.ws, &ClientMsg::ShareStart).await;
    presence_where(&mut b.ws, |m| m.iter().any(|x| x.sharing)).await;
    send(&mut b.ws, &ClientMsg::ShareStart).await;
    let end = Instant::now() + Duration::from_secs(4);
    let mut got = false;
    while Instant::now() < end && !got {
        got = matches!(raw_msg(&mut a.ws, Duration::from_millis(500)).await, Some(ServerMsg::ShareStopped { .. }));
    }
    assert!(got, "alice was not told her share was replaced");
}

#[tokio::test]
async fn share_stop_by_non_sharer_does_nothing() {
    let srv = server(&[]).await;
    let mut a = Client::connect(&srv, "general", ALICE).await.unwrap();
    let mut b = Client::connect(&srv, "general", BOB).await.unwrap();
    presence_where(&mut a.ws, |m| m.len() == 2).await;
    send(&mut a.ws, &ClientMsg::ShareStart).await;
    send(&mut b.ws, &ClientMsg::ShareStop).await;
    send(&mut b.ws, &ClientMsg::Mute { muted: true }).await; // a later change proves the stop was processed first
    let m = presence_where(&mut a.ws, |m| m.iter().any(|x| x.name == "bob" && x.muted)).await;
    assert!(m.iter().find(|x| x.name == "alice").unwrap().sharing);
}

// ---- admin admission ----

fn with_admin() -> String {
    base(&[], &[("alice", ALICE), ("bob", BOB)]).replacen("name = \"alice\"", "name = \"alice\"\nadmin = true", 1)
}

/// Send Join and Offer only, returning the socket before any answer.
async fn knock(srv: &Server, token: &str) -> Ws {
    let mut rtc = proto::media_config(Rtc::builder()).build(Instant::now());
    let mut api = rtc.sdp_api();
    api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let (offer, _) = api.apply().unwrap();
    let mut ws = ws_open(srv).await.unwrap();
    send(&mut ws, &ClientMsg::Join { version: PROTOCOL_VERSION, channel: "general".into(), token: token.into() }).await;
    send(&mut ws, &ClientMsg::Offer { sdp: offer.to_sdp_string() }).await;
    ws
}

async fn admin_list_where(ws: &mut Ws, ok: impl Fn(&[String], &[String]) -> bool) {
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        if let Some(ServerMsg::Admin { waiting, admitted }) = raw_msg(ws, Duration::from_millis(500)).await {
            if ok(&waiting, &admitted) { return; }
        }
    }
    panic!("expected admin list never arrived");
}

#[tokio::test]
async fn admin_admits_once_and_a_removed_member_waits_again() {
    let dir = std::env::temp_dir().join(format!("sfu-admit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sfu.toml");
    let _ = std::fs::remove_file(dir.join("sfu.admitted.json"));
    std::fs::write(&path, with_admin()).unwrap();
    let srv = sfu::start(Config::load(&path).unwrap(), Some(path.clone())).await.unwrap();
    let wait = Duration::from_secs(3);

    // Bob waits, even before the admin is there.
    let mut bob = knock(&srv, BOB).await;
    assert!(matches!(server_msg(&mut bob, wait).await, Some(ServerMsg::Waiting)));
    let mut alice = Client::connect(&srv, "general", ALICE).await.unwrap();
    admin_list_where(&mut alice.ws, |w, _| w == ["bob"]).await;

    send(&mut alice.ws, &ClientMsg::Admit { name: "bob".into() }).await;
    assert!(matches!(server_msg(&mut bob, wait).await, Some(ServerMsg::Answer { .. })));
    drop(bob);

    // Admitted for good, also after a server restart.
    let again = sfu::start(Config::load(&path).unwrap(), Some(path.clone())).await.unwrap();
    assert!(Client::connect(&again, "general", BOB).await.is_ok());
    let mut bob = Client::connect(&srv, "general", BOB).await.unwrap();

    // Only an admin can remove.
    send(&mut bob.ws, &ClientMsg::Kick { name: "alice".into() }).await;
    send(&mut alice.ws, &ClientMsg::Kick { name: "bob".into() }).await;
    match server_msg(&mut bob.ws, wait).await {
        Some(ServerMsg::Error { message }) => assert_eq!(message, "removed by the admin"),
        other => panic!("bob expected a removal, got {other:?}"),
    }
    admin_list_where(&mut alice.ws, |_, a| a.is_empty()).await;

    let mut bob = knock(&srv, BOB).await;
    assert!(matches!(server_msg(&mut bob, wait).await, Some(ServerMsg::Waiting)));
    send(&mut alice.ws, &ClientMsg::Deny { name: "bob".into() }).await;
    assert!(matches!(server_msg(&mut bob, wait).await, Some(ServerMsg::Error { .. })));
    let _ = std::fs::remove_dir_all(&dir);
}
