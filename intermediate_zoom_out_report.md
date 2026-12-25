# Stage 8: Intermediate Zoom Out Review

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (lines 1-75, not edited since Stage 5)
Reviewer: egm-zoom-out, with `zoom_out_report.md`, `comprehension_report.md` and `critic_report.md` as input.

## Verdict
Altitude passes. **Scope fails.** The core call, stock LiveKit plus the `livekit` Rust SDK instead of a hand-built SFU, is the right root-level choice. The plan then adds a full Discord-style backend, two native capture backends and a custom GPU renderer. Most critic and comprehension findings on presence, kick, auth, data model, token expiry, webhooks, capacity and rate limits come from that one root cause. Cutting scope removes them. Writing more spec for them does not.

## Altitude
Architecture, data flow and crates sit at the right level. Weeds to move to implementation: ports (7881/7882/443), `NSScreenCaptureUsageDescription`, bitrate numbers, the rusqlite/sqlx choice. Nit only.

## The two critic Blockers
1. **"No Alternatives Considered": partly real, Major not Blocker.** Drop the format complaint. The substantive gap is that the plan never justifies native egui over a Tauri/webview client using browser WebRTC. That option would remove the libwebrtc C++ build, the capture crates, the wgpu YUV shader and the Windows encode risk, because the browser provides `getDisplayMedia`, hardware codecs and rendering. The plan's Risks list is largely the cost of the native choice. Also name LiveKit Cloud vs self-host, which removes TURN, UDP and deploy work. If native Rust is a user constraint, state it as one and move on.
2. **"No Problem Statement": not a real Blocker.** Line 4 already says what and for whom. Add one line on why not use Discord itself.

Neither Blocker should stop the plan. The stop-ship items are the scope ones.

## Minimal, correctly scoped plan
Goal: prove voice and screen share in rooms with the least new code.

**v1 in**
- One LiveKit server (or LiveKit Cloud for dev) plus a tiny token endpoint: `POST /join {invite_code, display_name}` returns a JWT scoped to one room. Channels and one shared invite code come from a static config file. No SQLite, accounts, or owner/member token model.
- Client lists channels from that config and joins a room. Presence for the joined room only, from LiveKit room events in the SDK. No webhooks, no WS feed.
- macOS screen share first, using whatever capture helper the livekit SDK or its examples already provide. Render with a simple CPU texture upload in egui; add the wgpu shader only if measured too slow.
- Codec decided up front: VP8/VP9 default. That removes H.264 licensing and the Windows hardware encode question. H.264 hardware becomes a measured optimization.
- Short token TTL and LiveKit reconnect. Kick = `RemoveParticipant` plus rotate the single invite code.
- Cap v1 at a stated size (for example 8 participants, 1 active share) and measure on one node before designing for more. Egress grows about N×(N-1) with several 3-6 Mbps shares.

**v1 out, each with a one-line trigger to add later:** multi-server sidebar, SQLite and data model, regenerable invites, delete/kick UI, rate limiting beyond simple per-IP, deafen, avatars, grid view, simulcast, motion/text toggle, stats overlay beyond RTT/fps, Windows capture, packaging/notarization, TURN.

**Build order change.** Step 2 (LiveKit up, two CLI processes, audio only) stays the gate. Add a Windows `cargo build` smoke test of the livekit crate in step 2, not step 5, because the libwebrtc build is the top project risk.

## Reuse
The only existing code is `crates/signal-server`, a 2-peer relay that shares no logic with the new API. Say "delete", not "rename". Keep the `media` crate only if it holds real logic beyond forwarding calls. Check the livekit SDK and its examples for capture helpers before writing a `capture` crate.

## Still-valid Major findings from Stage 5
Presence layer over-built; control server scope unstated for v1; codec gate missing; capture crate may duplicate SDK work; tuning knobs written as requirements.

## Not checked
No external claim (LiveKit, Via LA, issue numbers) was verified, and no code search was done. The native-vs-webview question may be a user constraint the reviewer cannot see; confirm before dropping egui.
