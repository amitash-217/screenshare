# v3 Stage 5: Initial Zoom Out Review

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (v3, lines 1-100)
Reviewers: egm-zoom-out, egm-inventive-catalyst. No extra context files.

## Zoom Out
Verdict: the context is sufficient and the root problem is clear. The plan is not blocked, but it is over-scoped for a 4-person private tool, and the custom SFU is the largest risk.

1. **Major. Network model (lines 15-21).** The plan builds for WireGuard, LAN and public internet in v1, but only WireGuard is needed now. Simplest option: bind to a configured address and advertise a configured address; that covers all three with no code branch. Defer in-process TLS (use plain `ws://` or a reverse proxy) and per-IP rate limiting while the server is private. Keep the shared-password check. Do not add a mode switch.
2. **Major. SFU risk (lines 33-43, 80).** The plan commits to a custom SFU before the str0m facts are verified (SFU forward API, H.264 packetization, Windows crypto backend). Step 1 tests only audio. Add H.264 forwarding to the gate. A failed gate means reconsidering the topology: at 4 participants, a full mesh with no SFU is a legitimate alternative that deletes the SFU crate.
3. **Major. Workspace (lines 49-58).** Six crates plus `deploy/` is premature. `codec/` and `capture/` as traits exist for Windows, which is speculative until step 5. Start with `sfu`, `client`, `app`; put codec and capture as `cfg(target_os)` modules in `client`. Drop the `openh264` fallback unless the spike shows VideoToolbox is a problem.
4. **Major. Scope in step 6 (lines 31, 76).** Signed/notarized packaging, a Windows installer, kick, password rotation, and per-subscriber frame dropping are release engineering or adaptation logic added before any measurement shows a need. Defer; keep "slow subscriber" as an observed-only risk.
5. **Nit. Altitude.** Jitter buffer numbers (line 63), exact `profile-level-id` and level (line 46), bitrate range (line 48), "latest frame wins" (line 66) are spike outputs, not design decisions.
6. **Nit. Latency target (line 27).** Say which condition triggers a redesign.
7. **Nit. Verification (lines 95-100).** Tie "late joiner within one GOP" to the PLI path, since the SFU rate-limits PLI.
8. **Nit. Echo cancellation (lines 12, 64).** Consider shipping headphones-only first and adding AEC only if users hit echo; that removes a Windows build risk from the gate.

Not checked: no str0m API was verified; the repo has no existing source to reuse (only the `control-server` stub that the plan deletes).

## Inventive Catalyst
1. **Major. Slow subscriber handling.** "No simulcast" plus "drop frames at keyframe boundaries" fails with a long GOP and PLI-only keyframes: a lossy viewer sees a frozen share for seconds. Resolution: the SFU sets the publisher bitrate to the minimum of subscribers' estimates (one shared rate, acceptable for 3 viewers), plus a short periodic IDR (about every 2 s) and an SFU-side cache of the last IDR with SPS/PPS so a late joiner starts without a PLI round trip. Move this from step 6 to step 2. Cost: slowest viewer lowers quality for all; periodic IDRs cost bitrate; the control loop needs hysteresis.
2. **Major. Access and media path.** One shared password plus an open UDP port means revoking one person rotates the password for everyone, and the media path is not tied to signaling auth. Resolution: per-member tokens in the config, and a short-lived single-use join ticket issued over the authenticated WebSocket; the SFU accepts ICE/DTLS only for sessions holding a live ticket. Kick becomes a one-line action. Cost: token list edits per member, ticket expiry code. (This conflicts with the zoom-out advice to keep only the shared password; decision needed.)
3. **Major. One socket and one loop for all channels.** Sans-IO `Rtc` instances on one poll loop couple every channel's timing. Resolution: one task per channel owning its `Rtc` instances, with one UDP receiver demultiplexing by source address and handing packets over a bounded queue; state the drop policy. Cost: a demux table and re-association on address change.
4. **Major. Unknowns found only inside the audio spike.** The largest unknowns (str0m RTP-level write path, H.264 packetizer, key-frame handling, Windows crypto, webrtc-audio-processing) land after the design commits, and the only fallback is headphones-only. Resolution: split step 1 into 1a (a half-day API read of str0m source and examples) and 1b (the audio spike), with an exit criterion: if str0m cannot forward H.264 RTP without re-packetizing, forward NAL units and re-packetize in the SFU. Cost: a few days before any visible product.
5. **Major. No latency budget per stage.** The 150 ms target covers capture, encode, network, SFU, jitter, decode, upload and display, with no per-stage budget and no rule for what to cut first. Resolution: write a per-stage budget and have every spike log timestamps per hop from step 2. State audio-video sync as a non-goal in v1.
6. **Nit. Shared code.** `client` and `sfu` both implement str0m session, SDP, ICE and RTP plumbing. Add a small `proto` crate for signaling types and fix one direction (the client always offers).

Accepted limits (genuine invariants): UDP-blocked networks cannot connect without TURN; H.264 patents are a legal fact.

## Conflicts and overlap
- SFU risk is raised by both reviewers (Zoom Out 2, Catalyst 4): front-load the str0m and H.264 check, and name mesh as the fallback topology.
- Zoom Out 1 says defer TLS and rate limiting; Catalyst 2 says harden access with per-member tokens and join tickets. These pull in opposite directions and need a decision.
- Zoom Out 4 says defer slow-subscriber handling; Catalyst 1 says it must move earlier into step 2. Also a decision.
