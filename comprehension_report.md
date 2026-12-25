# Stage 6: Comprehension Test

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (lines 1-75). Reviewer: egm-comprehension, document read alone.

## What this proposes
Build a Discord-like desktop app in Rust for macOS and Windows. It offers only voice calls and screen sharing. Users create or join persistent "servers" through invite codes and display names, with no accounts. Each server has channels, and members join or leave a channel at any time. Media goes through a stock self-hosted LiveKit server (an SFU) with the `livekit` Rust SDK on the client. A small Rust axum control server manages servers, channels, invites and members, and mints short-lived LiveKit JWTs. It also pushes presence updates over a WebSocket. A Rust workspace (control-server, app, media, capture crates plus deploy configs) is built in 7 steps. Latency targets are about 150 ms glass-to-glass and mouth-to-ear, to be measured.

## How the existing system works, per this document
The only existing code is `crates/signal-server`, a 2-peer relay with one passing test. It is to be renamed to `control-server`, and its relay replaced. An earlier plan was 1:1 P2P on webrtc-rs with a hand-built SFU. It was rejected after checking sources: webrtc-rs's bandwidth estimator is immature, str0m lacks TURN and an adaptive jitter buffer, and the audio-processing crate and hwcodec have platform gaps. The document does not say how signal-server currently works. It also does not say what "validated against primary sources" produced beyond those bullets.

## Findings

1. **Major.** Lines 4, 36, existing `crates/signal-server`. The crate is named but never described beyond "2-peer relay". A new reader cannot tell what "replace the relay" removes or keeps, or what "adapt" the test means.
2. **Major.** Lines 7-11, "Findings that drove the change". Issue numbers (#836, #840) and versions (0.21.5, 0.22) have no repo or link. "Via LA terms" (line 64) has no link. "Windows MSVC build unproven" has no source. The earlier plan is summarised in one line.
3. **Major.** Lines 23, 40-44, presence and auth.
   - How `owner_token` and `member_token` are generated, stored, and checked on `GET /ws` is not stated, nor what "(owner)" and "(member)" mean per endpoint.
   - Nothing says what happens if the owner token is lost.
   - Presence uses "webhooks/`RoomService` list-participants" with no decision. Webhooks need a receiver endpoint that is not in the API list.
   - The mapping from LiveKit events to WS events ("mute", "sharing") is not explained.
4. **Major.** Line 44, kick. Nothing stops a kicked member rejoining through the invite code via `POST /join`. It is not stated whether a kicked member is banned, or whether the up-to-10-minute LiveKit JWT stays valid after the kick.
5. **Major.** Line 29 and line 40. "rusqlite/sqlx" is an undecided choice. "Server snapshot" is undefined. No data model, and no rules for member or display-name uniqueness.
6. **Major.** Line 47. Simulcast, `max_bitrate` and `degradation_preference` are named without saying how they are set through the livekit Rust SDK. Step 6 lists simulcast while line 47 says "Enable". The toggle has no place in the UI list (line 50).
7. **Major.** Lines 48-49. `NativeVideoSource` is not explained. The path from capture buffers (IOSurface, D3D11 texture) to the SDK is not described, nor whether the SDK takes GPU textures or needs CPU copies. "Latest-frame-wins" is undefined. `rust-dev-client` is not linked.
8. **Major.** Line 48. The claim that `windows-capture` "does not expose raw D3D11 textures" has no source, and the reason raw textures are needed is not stated there.
9. **Nit.** Line 47. Which codec is used is left open; line 64 defers the policy.
10. **Major.** Lines 13, 59, deployment. Ports (UDP 7882, TCP 7881, TURN 443) are given without saying which component serves what, or whether TURN is LiveKit's built-in one. Line 66 ("document or provide TURN") contradicts line 13. Where the control server runs is not stated. How `livekit.yaml` relates to the control server's API key and secret is not described.
11. **Nit.** Line 54 and line 72. No method is given for measuring mouth-to-ear. "Photo of both screens" is unclear.
12. **Nit.** Line 67. "Opus/cpal details (now moot)" refers to things the document never introduced.
13. **Nit.** Line 56, step 5. "Build in CI" assumes a CI system that is not described or created in any step.
14. **Nit.** Line 50. "Live member avatars" (no avatar field exists), "Deafen" (client-side only, not stated) and "pick display" have no matching API or event.
15. **Nit.** Line 15. The start and end points of "glass-to-glass" and "mouth-to-ear" are not given, nor the WAN condition.
