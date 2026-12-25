# Stage 5: Initial Zoom Out Review

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (lines 1-75)
Reviewers: egm-zoom-out, egm-inventive-catalyst. No extra context files.

## Zoom Out (verdict: pass with Major findings, no Blockers)

The goal and motivation are clear. Reusing LiveKit as the SFU fits the goal. The main risk is scope creep in the control server and presence layer, not the media design.

1. **Major. Presence layer (Architecture, Control server API).** LiveKit already gives clients participant lists, join/leave events, mute state and published tracks through room events. The WebSocket feed and webhook relay are only needed to show channels you have not joined. Simplest v1: presence for the joined channel only, or a plain GET that calls `RoomService.ListParticipants` on demand. Add WS push only after polling proves too slow.
2. **Major. Control server scope.** The plan reads like a small Discord backend (SQLite, multiple servers, owner roles, regenerable invites, rate limits, kick). It does not say which of these are in v1. State v1 explicitly: one server, an owner-editable channel list, invite code to display name to token. Defer the multi-server sidebar, regenerable invites, and delete/kick UI. Build order step 6 already defers some of this, but the API section lists it all as scope.
3. **Major. Codec decision left open (Risks).** H.264 licensing and Windows hardware encode are unresolved, and the plan puts them in a note at the end. Make a decision gate before step 4. Defaulting to VP8/VP9 removes both risks, and H.264 hardware encode becomes an optimization after measurement. The plan also says latency will be measured but not what happens if the target is missed.
4. **Major. `capture` crate.** Check how much capture the LiveKit SDK examples already wrap before writing two native backends. Build a Mac-first slice and keep Windows behind the `capture` trait.
5. **Minor. Tuning knobs listed as requirements.** The wgpu YUV-to-RGB shader, simulcast, the framerate/resolution toggle, the 3-6 Mbps numbers, deafen, grid view and avatars have no measured need. Try the simple CPU upload path first.
6. **Nit. `media` crate.** A wrapper that only forwards calls is an extra layer. Keep it only if it holds real logic (stats, device selection).
7. **Nit. `signal-server` rename.** The old 2-peer relay shares no logic with the new API. Say it is deleted, not renamed.
8. **Nit. Altitude.** Port numbers (7881/7882/443) and `NSScreenCaptureUsageDescription` belong in implementation, not the design.

Not checked: `crates/signal-server/src/main.rs` content; whether the livekit crate has capture helpers.

## Inventive Catalyst

1. **Major. Split source of truth for presence.** Webhooks can be lost, duplicated or reordered, and mute/sharing state is not in the webhook set. Resolution: use webhooks only as a trigger to refresh, with a periodic `ListParticipants` poll as the authority. Or have clients read LiveKit participant metadata for rooms they have joined, and use the control WS only for occupancy of other rooms. Cost: poll load grows with room count, reconcile logic must be idempotent, and the UI can be briefly stale.
2. **Major. Kick is not immediate.** A kicked member holding an unexpired LiveKit token (up to ~10 min) can rejoin. Resolution: keep a kicked-identity denylist, and call `RemoveParticipant` on any `participant_joined` webhook for a denied identity. Optionally cut token TTL to 1-2 min, since the token only gates the initial join. Cost: denylist needs expiry; a webhook outage reopens the window.
3. **Major. Static choices for screen share quality and codec.** The plan makes the user pick motion vs text and fixes the codec before measuring. Resolution: choose the degradation preference by content (LiveKit `contentHint` or a capture-side motion heuristic), and use a preferred codec plus backup codec instead of a hard policy. Cost: heuristic needs hysteresis; a backup codec doubles the test matrix.
4. **Nit. Capture/media/UI in one process.** A capture crash or the heavy libwebrtc build couples into the egui process. Keep `capture` behind a trait or channel. A sidecar process is probably not worth it before step 4 shows a need.

No false compromise found in: LiveKit over a hand-built SFU, the no-accounts invite model, the GPU render path.

Not checked: LiveKit webhook event coverage and token-refresh behavior against LiveKit docs.

## Overlap
Presence (Zoom Out 1, Catalyst 1) and codec policy (Zoom Out 3, Catalyst 3) were raised by both reviewers.
