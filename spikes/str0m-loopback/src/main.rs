use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use str0m::media::{KeyframeRequestKind, MediaKind, Mid};
use str0m::net::Receive;
use str0m::rtp::{RtpWrite, Ssrc};
use str0m::{Candidate, Event, IceCreds, Input, Output, Rtc};

struct Node { name: &'static str, rtc: Rtc, addr: SocketAddr, rx_payloads: Vec<Vec<u8>> }
struct Pkt { src: SocketAddr, dst: SocketAddr, data: Vec<u8> }

fn addr(a: u8, p: u16) -> SocketAddr { (Ipv4Addr::new(10, 0, 0, a), p).into() }

fn main() {
    str0m::crypto::from_feature_flags().install_process_default();
    {
        use str0m::format::Codec;
        let mut cfg = Rtc::builder().clear_codecs();
        cfg.codec_config().add_h264(96.into(), Some(97.into()), true, 0x42e02a);
        let rtc = cfg.build(Instant::now());
        let h: Vec<_> = rtc.codec_config().iter().filter(|p| p.spec().codec == Codec::H264).map(|p| (p.pt(), p.spec().format.profile_level_id, p.spec().format.packetization_mode)).collect();
        println!("pinned codec config: {:?} (all codecs: {})", h, rtc.codec_config().iter().count());
    }
    let start = Instant::now();
    let sfu_addr = addr(100, 5000);
    let mut nodes: Vec<Node> = vec![];
    // peers: 0 = publisher, 1,2 = subscribers; sfu side: 3,4,5
    let peer_addrs = [addr(1, 1000), addr(2, 1000), addr(3, 1000)];
    let names = ["pub", "sub1", "sub2"];
    for i in 0..3 {
        nodes.push(Node { name: names[i], rtc: Rtc::builder().set_rtp_mode(true).build(start), addr: peer_addrs[i], rx_payloads: vec![] });
    }
    let sfu_names = ["sfu-pub", "sfu-sub1", "sfu-sub2"];
    let tickets = ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "cccccccccccccccccccccccccccccccc"];
    for i in 0..3 {
        let creds = IceCreds { ufrag: tickets[i].to_string(), pass: format!("pass{}pass{}pass{}pass{}pass", i, i, i, i) };
        let rtc = Rtc::builder().set_rtp_mode(true).set_ice_lite(true).set_local_ice_credentials(creds).build(start);
        nodes.push(Node { name: sfu_names[i], rtc, addr: sfu_addr, rx_payloads: vec![] });
    }
    // connect pairs via direct API (stands in for SDP)
    for i in 0..3 {
        let (a, b) = nodes.split_at_mut(3);
        let p = &mut a[i].rtc;
        let s = &mut b[i].rtc;
        p.add_local_candidate(Candidate::host(peer_addrs[i], "udp").unwrap());
        p.add_remote_candidate(Candidate::host(sfu_addr, "udp").unwrap());
        s.add_local_candidate(Candidate::host(sfu_addr, "udp").unwrap());
        s.add_remote_candidate(Candidate::host(peer_addrs[i], "udp").unwrap());
        let fp = p.direct_api().local_dtls_fingerprint().clone();
        let fs = s.direct_api().local_dtls_fingerprint().clone();
        p.direct_api().set_remote_fingerprint(fs);
        s.direct_api().set_remote_fingerprint(fp);
        let cp = p.direct_api().local_ice_credentials();
        let cs = s.direct_api().local_ice_credentials();
        assert_eq!(cs.ufrag, tickets[i], "custom ufrag honoured");
        p.direct_api().set_remote_ice_credentials(cs);
        s.direct_api().set_remote_ice_credentials(cp);
        p.direct_api().set_ice_controlling(true);
        s.direct_api().set_ice_controlling(false);
        p.direct_api().start_dtls(true).unwrap();
        s.direct_api().start_dtls(false).unwrap();
    }
    // media: publisher sends video ssrc 1000; sfu-pub receives it; sfu-subN sends ssrc 2000+N; subN receives it
    let mid: Mid = "v".into();
    nodes[0].rtc.direct_api().declare_media(mid, MediaKind::Video);
    nodes[0].rtc.direct_api().declare_stream_tx(Ssrc::from(1000), None, mid, None);
    nodes[3].rtc.direct_api().declare_media(mid, MediaKind::Video);
    nodes[3].rtc.direct_api().expect_stream_rx(Ssrc::from(1000), None, mid, None);
    for n in 1..3 {
        nodes[n + 3].rtc.direct_api().declare_media(mid, MediaKind::Video);
        nodes[n + 3].rtc.direct_api().declare_stream_tx(Ssrc::from(2000 + n as u32), None, mid, None);
        nodes[n].rtc.direct_api().declare_media(mid, MediaKind::Video);
        nodes[n].rtc.direct_api().expect_stream_rx(Ssrc::from(2000 + n as u32), None, mid, None);
    }
    let pt = nodes[0].rtc.codec_config().find(|p| p.spec().codec == str0m::format::Codec::H264).expect("h264 enabled").pt();
    let pt_sfu = nodes[3].rtc.codec_config().find(|p| p.spec().codec == str0m::format::Codec::H264).unwrap().pt();
    println!("h264 pt pub={:?} sfu={:?}", pt, pt_sfu);

    let mut wire: VecDeque<Pkt> = VecDeque::new();
    let mut now = start;
    let mut sent = 0u64;
    let mut dropped_unknown = 0;
    let mut connected_at = None;
    let mut sfu_rx = 0u32; let mut pli_at_sfu = 0u32; let mut pli_at_pub = 0u32; let mut pli_fwd: Vec<()> = vec![]; let mut tx0 = 0u32; let mut fwd_queue: Vec<(u32, bool, Vec<u8>, u64)> = vec![]; // (time, marker, payload, seq)

    macro_rules! drain { ($i:expr) => {{
        let i = $i;
        loop {
            match nodes[i].rtc.poll_output().unwrap() {
                Output::Timeout(_) => break,
                Output::Transmit(t) => { if i == 0 { tx0 += 1; } wire.push_back(Pkt { src: t.source, dst: t.destination, data: t.contents.to_vec() }) },
                Output::Event(Event::Connected) => {}
                Output::Event(Event::RtpPacket(p)) => {
                    if i == 3 { sfu_rx += 1; fwd_queue.push((p.header.timestamp, p.header.marker, p.payload.to_vec(), *p.seq_no)); }
                    else if i == 1 || i == 2 { nodes[i].rx_payloads.push(p.payload.to_vec()); }
                }
                Output::Event(Event::KeyframeRequest(k)) => { if i == 4 || i == 5 { pli_at_sfu += 1; pli_fwd.push(()); } else if i == 0 { pli_at_pub += 1; println!("publisher got keyframe request kind={:?}", k.kind); } }
                Output::Event(_) => {}
            }
        }
    }}; }
    for step in 0..6000u32 {
        now = start + Duration::from_millis(step as u64);
        // publisher writes a frame every 33 ms once connected: 3 RTP packets (STAP-A SPS/PPS, FU-A start, FU-A end)
        if let Some(c) = connected_at {
            let rel = step.saturating_sub(c + 1);
            if step > c && rel % 33 < 3 && sent < 90 {
                let j = (rel % 33) as usize;
                let frame = (rel / 33) as u64;
                let ts = (frame as u32) * 3000;
                let pkts: [(&[u8], bool); 3] = [(&[0x78, 0, 4, 0x67, 1, 2, 3, 0, 2, 0x68, 9], false), (&[0x7c, 0x85, 1, 1, 1], false), (&[0x7c, 0x45, 2, 2, 2], true)];
                let burst = std::env::var("BURST").is_ok();
                if burst && j != 0 { continue; }
                let js: Vec<usize> = if burst { vec![0,1,2] } else { vec![j] };
                for j in js { let (pl, m) = pkts[j];
                let seq = frame * 3 + j as u64;
                nodes[0].rtc.direct_api().stream_tx(&Ssrc::from(1000)).unwrap()
                    .write_rtp(RtpWrite::new(pt, seq.into(), ts, now, pl.to_vec()).marker(m).nackable(true));
                sent += 1; }
            }
        }
        if step == 150 { nodes[1].rtc.direct_api().stream_rx(&Ssrc::from(2001)).unwrap().request_keyframe(KeyframeRequestKind::Pli); }
        if !pli_fwd.is_empty() { pli_fwd.clear(); nodes[3].rtc.direct_api().stream_rx(&Ssrc::from(1000)).unwrap().request_keyframe(KeyframeRequestKind::Pli); }
        // deliver wire packets
        while let Some(p) = wire.pop_front() {
            let target = if p.dst == sfu_addr {
                // demux by source address
                match peer_addrs.iter().position(|a| *a == p.src) { Some(i) => i + 3, None => { dropped_unknown += 1; continue } }
            } else { peer_addrs.iter().position(|a| *a == p.dst).unwrap() };
            let input = Input::Receive(now, Receive { proto: str0m::net::Protocol::Udp, source: p.src, destination: p.dst, contents: (&p.data[..]).try_into().unwrap() });
            if nodes[target].rtc.accepts(&input) { nodes[target].rtc.handle_input(input).unwrap(); if std::env::var("POLL_EACH").is_ok() { drain!(target); } }
        }
        // drive every rtc
        for i in 0..nodes.len() {
            nodes[i].rtc.handle_input(Input::Timeout(now)).unwrap();
            drain!(i);
        }
        for (ts, marker, payload, seq) in fwd_queue.drain(..) {
            for n in 1..3 {
                let ssrc = Ssrc::from(2000 + n as u32);
                if let Some(mut tx) = nodes[n + 3].rtc.direct_api().stream_tx(&ssrc) {
                    tx.write_rtp(RtpWrite::new(pt_sfu, seq.into(), ts, now, payload.clone()).marker(marker).nackable(true));
                }
            }
        }
        if connected_at.is_none() && nodes.iter().all(|n| n.rtc.is_connected()) { connected_at = Some(step); println!("all 6 connected at step {}", step); }
    }
    let _ = now;
    for n in &nodes { println!("{}: connected={} rx_rtp={}", n.name, n.rtc.is_connected(), n.rx_payloads.len()); }
    println!("PLI at sfu={} at publisher={}", pli_at_sfu, pli_at_pub);
    println!("sfu received rtp events={} pub transmits={}", sfu_rx, tx0);
    println!("sub1 payload heads: {:?}", nodes[1].rx_payloads.iter().take(8).map(|p| (p[0], p[1])).collect::<Vec<_>>());
    println!("sent frames={} dropped_unknown_source={}", sent, dropped_unknown);
    let first = &nodes[1].rx_payloads;
    let expect: Vec<Vec<u8>> = vec![vec![0x78, 0, 4, 0x67, 1, 2, 3, 0, 2, 0x68, 9], vec![0x7c, 0x85, 1, 1, 1], vec![0x7c, 0x45, 2, 2, 2]];
    let ok = first.len() >= 3 && first.chunks(3).take(10).all(|c| c.len() == 3 && c == &expect[..]);
    println!("sub1 payloads byte-identical to published (first 10 frames): {}", ok);
    println!("sub2 same count as sub1: {}", nodes[2].rx_payloads.len() == nodes[1].rx_payloads.len());
}
