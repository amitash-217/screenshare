# v3 Stage 7: Critic Review (round 1)

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (v3.2, about 115 lines)
Reviewers (all completed): egm-design (D), egm-structural (S), egm-style (T). Standard: feature-spec-standard.md for design and structural. No extra context files.
Verdict: **fail** on the standard, for one reason: no Alternatives Considered section. 1 Blocker, 14 Major.

## Blocker

1. **No Alternatives Considered section** (S-1, S-2, D-1). Alternatives appear only as fragments: mesh fallback (lines 22, 81), `openh264` (70), headphones-only (19), LiveKit and libwebrtc dismissed in the status line (3) and the Decisions list (16-22). The reasons given are "the user chose", not technical trade-offs. Missing, with reasons: LiveKit server as SFU only, mediasoup, an existing Rust SFU, VP8/VP9/AV1 instead of H.264, a TURN-relayed design, and the mesh cost comparison (a sharer uploads 3 streams at 3-6 Mbps = 9-18 Mbps and runs 3 encodes unless the encoder is shared).

## Major

2. **Ticket, pinning and re-pin are inconsistent and weak** (D-3, T-4, T-5, T-17, S-5). The ticket is "single-use" (line 28) yet reused as the re-pin credential (lines 28, 101). The ufrag travels in plaintext STUN, so an on-path observer could replay it and hijack the pin. Fix: re-pin only after a STUN request with valid MESSAGE-INTEGRITY using the ICE password; say whether the ticket is consumed at first check. Align the risk row (it says "tied to ICE/DTLS", line 28 says ICE only). Use one term (ufrag). State ufrag size limits (RFC 8839: 4-256 chars) and the ticket's entropy.
3. **Overload and flood handling** (D-4). "Handshake packets are never dropped" makes an unbounded path; a STUN flood from unknown sources forces a ticket lookup per packet and can fill the queue. Rate limiting is deferred while internet exposure is rated mitigated. No queue size, no cap on pending tickets or unauthenticated WebSocket connections, no capacity estimate (for example 3 viewers at 6 Mbps = 18 Mbps out per channel plus audio). Add queue size, caps, and a minimal per-IP limit.
4. **Latency target without derivation** (D-2, T-1). p95 ≤ 150 ms glass-to-glass over a WireGuard link has no RTT assumption and no stage sum. A 20 ms Opus frame plus a 40 ms jitter buffer and a 2 s IDR interval take a large share. State the expected RTT range and a rough stage sum, or mark the target aspirational with a fallback number and a floor. "Measured, not promised" next to a hard p95 hedges and commits in one sentence; state it once as an acceptance criterion.
5. **Slow viewer is a single point of failure for the share** (D-5). One lossy viewer's PLI makes a keyframe for everyone. Coalescing to 1 per second limits but does not remove it. Define the expected behavior and the "observed" trigger (for example PLI rate above N per minute) that forces the mitigation.
6. **Operational and failure paths missing** (D-6). VPS behind 1:1 NAT, several interfaces and IPv6 are unaddressed; a domain that changes IP needs the advertised address updated, and it is unclear whether hot reload covers it. Reconnect keeps or replaces the session and needs a new single-use ticket; behavior in steps 1-5 is undefined. No SFU crash or restart behavior.
7. **H.264 assumptions unproven** (D-7). Constrained Baseline, level 4.0 and `packetization-mode=1` assume both hardware encoders honor them; Media Foundation may emit Main or High and may not repeat SPS/PPS before each IDR. 1080p30 sits at the level 4.0 macroblock limit with no headroom (figure from memory, to be confirmed). Put encoder conformance in the gate and check the Windows encoder earlier, since failure there changes the topology.
8. **Echo cancellation risk rated too low** (D-8). AEC needs the playout mix aligned in time with capture; with `cpal` buffers, drift resampling and a custom jitter buffer, convergence is not guaranteed. The tone test is narrow (no speech, no double-talk). The advisory fallback is a product-level degradation for a voice app. Add a pass criterion with speech and describe the product without AEC.
9. **Risks section is incomplete** (S-3, T-2). The "Not yet verified" paragraph holds the largest unknowns but sits outside the table. No scalability row. "Capacity of one VPS" has no gate or decision. The plan states unverified str0m behavior as settled design; mark it conditional on step 1a.
10. **Gate paragraph is unstructured** (S-4, T-3). 1a and 1b are not distinct list items (1b renders as a lazy continuation), and one paragraph mixes the gate, the "as-is" and "cannot" definitions and the mesh fallback. Rewrite as a numbered pass/fail ladder with the criterion before each fallback. Line 22 repeats the fallback in a shorter and different form (S-5): keep one.
11. **Access-control bullet is overloaded** (S-7, T-4). Line 28 holds tokens, ticket, UDP pinning, retry, NAT rebinding, kick, config storage and constant-time compare. Split into sub-bullets or an "Access control" subsection.
12. **"A busy channel cannot delay another" is an unqualified guarantee** (T-10). A shared receiver and shared tokio runtime can still delay channels. Reword to "isolated per task; the shared receiver is a single point". Split the paragraph into demux, channel task, forwarding.
13. **Risk-table and verification gaps** (D-11, T-18). No tests for ticket expiry, pinning and re-pin. Verification says "within a few seconds" for kick (use a number) and mixes PLI with the 2 s IDR interval (say which mechanism is tested). LAN deployments send tokens over plain `ws://`; say so. "Footprint budget set later" is a non-goal presented as a goal (say there is no target yet). Signaling message versioning in the `proto` crate is undefined.
14. **Document order and structure** (S-6, S-8, S-9, S-10, T-15). Glossary precedes Problem; Network model precedes Goals and Architecture; "Decisions (user)" is not a standard section; the status line mixes approval status with a changelog about v2; line 70 holds design policy unheaded; headings could match the standard names ("Proposed Architecture", "Risks & Mitigations").
15. **History a fresh reader cannot resolve** (D-9, T-15). Mentions of v2, LiveKit, and the deleted `crates/control-server` (lines 3, 16, 70).

## Nits (selected)
- Line 13 "fast and light on memory" is unmeasured (T-8). Line 40 filler "Each is added when its need appears", and the "TURN and STUN (server has a public address)" parenthetical is wrong for WireGuard or LAN (T-9).
- Duplicates: one address per deployment (T-6), rate limiting deferred (lines 29 and 40), slow-viewer plan (lines 54 and 98) (T-11), IDR every 2 seconds three times with no default bitrate chosen (T-12).
- Line 73-74 jitter buffer growth rule undefined; "Tested on macOS and Windows in the spike with a test" is redundant (T-13).
- Terms mixed: client, member, peer, participant (T-14). Plaintext tokens "accepted risk" names no decision; set file mode 0600 in deploy notes (T-7).

## Not checked by reviewers
No str0m API, no RFC text and no H.264 level arithmetic was independently verified; the level 4.0 figure is from memory.

## Overlap with earlier stages
Alternatives, the SFU unknowns, ticket binding and the slow-viewer plan were also raised in Stages 5 and 6; edits applied after those stages closed several findings (reconnect grace, share handover, kick, address), but the issues above remain.
