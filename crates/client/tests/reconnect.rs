//! A call survives its connection being cut: the signaling goes through a TCP proxy that the test breaks.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::sync_channel;
use std::sync::Arc;
use std::time::Duration;

use client::session::{spawn, Cmd, Handle, Options, State};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Forwards connections to `to`. While `down`, running ones are cut and new ones closed at once.
async fn proxy(listener: TcpListener, to: std::net::SocketAddr, down: watch::Receiver<bool>) {
    while let Ok((mut client, _)) = listener.accept().await {
        if *down.borrow() { continue; }
        let mut down = down.clone();
        tokio::spawn(async move {
            let Ok(mut server) = TcpStream::connect(to).await else { return };
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut client, &mut server) => {}
                _ = down.wait_for(|d| *d) => {}
            }
        });
    }
}

fn join(url: &str, token: &str) -> Handle {
    let (mic_tx, mic) = sync_channel(8);
    let (play, heard) = sync_channel(8);
    let quit = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        while !quit.load(Relaxed) {
            if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) = mic_tx.try_send(vec![0.1; client::audio::FRAME]) { quit.store(true, Relaxed); }
            let _ = heard.try_iter().count();
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    spawn(Options { server: url.into(), channel: "general".into(), token: token.into(), local_ip: "127.0.0.1".parse().unwrap(), capture: mic, playout: play, aec: None, video: Default::default() })
}

async fn until(h: &Handle, what: &str, ok: impl Fn(&State) -> bool) {
    let mut rx = h.state.clone();
    let found = tokio::time::timeout(Duration::from_secs(30), rx.wait_for(|s| ok(s))).await.is_ok();
    assert!(found, "never happened: {what}; state {:?}", *h.state.borrow());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cut_call_comes_back_with_mute_and_share_and_a_refusal_ends_it() {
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxied = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (down, down_rx) = watch::channel(false);
    tokio::spawn(proxy(listener, srv.http_addr, down_rx));

    // Alice goes through the proxy, bob reaches the server directly and stays.
    let alice = join(&proxied, "alice-token-0123456789abcdef");
    let bob = join(&format!("ws://{}/ws", srv.http_addr), "bob-token-0123456789abcdefgh");
    until(&alice, "alice joins", |s| s.connected && s.members.len() == 2).await;
    alice.cmd.send(Cmd::Mute(true)).ok().unwrap();
    alice.cmd.send(Cmd::ShareStart).ok().unwrap();
    until(&bob, "bob sees the share", |s| s.members.iter().any(|m| m.name == "alice" && m.sharing && m.muted)).await;

    down.send(true).unwrap();
    until(&alice, "alice notices", |s| s.reconnecting.is_some() && !s.connected).await;
    until(&bob, "bob sees alice gone", |s| s.members.len() == 1).await;
    tokio::time::sleep(Duration::from_secs(3)).await; // at least one attempt fails
    down.send(false).unwrap();

    until(&alice, "alice is back", |s| s.connected && s.reconnecting.is_none() && s.members.len() == 2 && s.muted && s.sharing).await;
    until(&bob, "bob sees alice muted and sharing again", |s| s.members.iter().any(|m| m.name == "alice" && m.sharing && m.muted)).await;
    let sent = alice.state.borrow().frames_sent;
    alice.cmd.send(Cmd::Mute(false)).ok().unwrap();
    until(&alice, "audio flows again", |s| s.frames_sent > sent + 10).await;

    // The same member joining elsewhere ends this call for good; retrying would throw the other one out in turn.
    let other = join(&format!("ws://{}/ws", srv.http_addr), "bob-token-0123456789abcdefgh");
    until(&bob, "bob is replaced", |s| s.error.as_deref().is_some_and(|e| e.contains("replaced"))).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(bob.task.is_finished());
    assert!(other.state.borrow().connected && other.state.borrow().reconnecting.is_none());

    // A first connection that cannot work is reported, not retried.
    let bad = join(&proxied, "wrong-token-0123456789abcdef");
    until(&bad, "bad token is refused", |s| s.error.as_deref() == Some("unauthorized")).await;
}
