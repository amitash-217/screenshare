# Step 1a: str0m source read

Source read: str0m 0.26.0 (README, `src/lib.rs`, `src/config.rs`, `src/streams/send.rs`, `src/streams/mod.rs`, `tests/`) and `is` 0.12.1 (`src/agent.rs`), from the cargo registry. No code has been run yet.

## Findings against the plan's 1a checklist

| Check | Result | Evidence |
|---|---|---|
| RTP-level forwarding path | Yes | README "RTP mode": `Rtc::builder().set_rtp_mode(true)`. `Event::RtpPacket` is emitted for every incoming RTP packet (header, payload, extended seq no, time). `StreamTx::write_rtp(RtpWrite {pt, seq_no, time, wallclock, marker, ext_vals, nackable, payload, ...})` writes outgoing packets. The SFU can copy the payload and rewrite pt, seq no and time per subscriber. |
| Keyframe request | Yes | `StreamRx::request_keyframe` in RTP mode; `Writer::request_keyframe` in frame mode. |
| H.264 support | Yes, as codec support | `RtcConfig::enable_h264` (on by default). `tests/keyframes.rs` exercises H.264 with `CodecExtra::H264`. In RTP mode the SFU forwards payload bytes untouched, so no re-packetizing is needed. |
| Control of local ICE ufrag and password | Yes | `RtcConfig::set_local_ice_credentials(IceCreds)`. If unset, random credentials are generated. |
| STUN check with MESSAGE-INTEGRITY before processing | Yes, built in | `Rtc::accepts(&Input)` routes STUN to `ice.accepts_message`, which verifies MESSAGE-INTEGRITY with the session's ICE password (`is` agent.rs:1082-1099). Non-STUN packets are accepted from the nominated source or a viable remote candidate. The SFU still needs its own table from ufrag to channel task to pick which `Rtc` to ask. |
| ICE-lite | Yes | `RtcConfig::set_ice_lite(true)`. |
| Crypto backends | Listed | README lists `aws-lc-rs`, `rust-crypto`, `openssl`, `openssl-dimpl`, `apple-crypto` (macOS/iOS), `wincrypto` (Windows). Whether each builds is step 1b. |

## What this means for the plan
- Tier 1 (as-is RTP forwarding) is supported by the API. Tiers 2 and 3 are needed only if the loopback test fails.
- The ticket design needs no custom ICE-lite logic around str0m: set the ticket as the ufrag, set a random password, and use `accepts` for STUN. The "accept a source only after str0m's own ICE succeeds" fallback is needed only if the loopback test fails.
- Each subscriber needs its own pt, seq no and time mapping on `write_rtp`, so the SFU keeps per-subscriber state.

## Loopback result (run, not just read)
Probe: `spikes/str0m-loopback` (run with `POLL_EACH=1 BURST=1 cargo run --release`). Three client `Rtc`s (one publisher, two subscribers) and three SFU-side `Rtc`s that all share one address, with packets routed by source address and an in-memory wire. Setup uses str0m's direct API in place of SDP.

| Check | Result |
|---|---|
| All 6 `Rtc`s connect (ICE, DTLS, SRTP) | Yes |
| SFU-side `Rtc` uses a caller-set ICE ufrag (32 hex chars) and password, with ICE-lite | Yes: the ufrag was honored and connections completed |
| Demux of one shared SFU address by packet source to the right `Rtc` | Yes, 0 packets dropped as unknown |
| `Rtc::accepts()` gate before `handle_input` | Works |
| Publisher RTP, 90 packets (STAP-A, FU-A start, FU-A end per frame), forwarded unchanged to two subscribers | Yes: all 90 arrive at both, payloads byte-identical |
| Subscriber PLI to SFU to publisher | Yes: the SFU sees `Event::KeyframeRequest`, and `StreamRx::request_keyframe(Pli)` on the publisher-side stream reaches the publisher as a PLI |
| Pinned H.264 config | Yes: `CodecConfig::add_h264(pt, rtx_pt, packetization_mode=true, 0x42e02a)` gives one H.264 entry, profile-level-id 0x42e02a (Constrained Baseline, level 4.2), mode 1. `clear_codecs()` also removes Opus, so Opus must be re-enabled |

## Two rules the SFU loop must follow
1. After every `handle_input` call, call `poll_output` until it returns `Timeout`. When the probe delivered several packets in a row before polling, str0m kept only the last `RtpPacket` event per tick: 30 of 90 packets reached the SFU. Polling after each input gave 90 of 90.
2. A subscriber's `StreamTx` needs its own pt, seq no and time. The probe reused the publisher's values because pt matched; real forwarding must rewrite them per subscriber and keep per-subscriber state.

## 1a verdict
Pass, tier 1 ("as-is"). No fallback tier and no ICE fallback is needed. Not tested here: real UDP sockets, SDP offer and answer (the probe used the direct API), packet loss and NACK, bandwidth estimation, and the timing of real traffic.

## Still open
- Whether an IDR can be recognized from the RTP payload. The probe saw FU-A start `0x7c 0x85` (NAL type 5 in the low 5 bits of the second byte); the plan needs this only to log keyframes, and it is a small parser written by us.
- Bandwidth estimation and pacing behavior in RTP mode.
- macOS and Windows builds of the chosen crypto backend (step 1b). The probe built and ran on macOS with the default `aws-lc-rs` backend.
