# Handover: screen share and voice app in Rust

Written 2026-12-25. Read this first in a new session, then `notes/step-*.md` for details of each step. The approved plan is at `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (status v3.4, with a result line under each finished step). The project folder on the Mac is `/Users/amitash/screen_share`. The repository is github.com/amitash-217/screenshare, branch `master`. The plan file is only on the Mac, not in the repository.

## 1. What the user wants
A native, low-latency screen share and voice application in Rust for macOS and Windows.
- Discord-like channels: members join and leave a channel whenever they want. Voice and screen share only (no text chat, no accounts).
- Small native footprint ("I chose rust because of its small memory footprint"): no webview, no Electron.
- Own SFU on `str0m` (a sans-IO WebRTC library), H.264 hardware encode (private use), echo cancellation with `webrtc-audio-processing`.
- Max 4 members per channel, 1 active share per channel (a new share replaces the old one).
- Hosting: a VPS reached over WireGuard (server at 10.0.2.1). It must also work on a LAN and over the internet with a domain name (a reverse proxy adds TLS).
- Latency target: p95 glass-to-glass and mouth-to-ear at or under 150 ms is aspirational; 250 ms is the hard floor.
- Access: per-member tokens in the server config, a short-lived single-use join ticket.

## 2. Working rules from the user
- Check in after each step; do not start the next step without approval. The user's last approvals: steps 1a, 1b, 2, 2b, 3 (split into 3a to 3d), and "build the app and device adapter first, then pause" for 3d.
- **Windows (step 5) is in progress.** The user skipped the VPS, WireGuard and internet runs of step 4d for now and started step 5. CI runs on Windows and Ubuntu; macOS jobs are removed at the user's request.
- Global instructions (`~/.claude/CLAUDE.md`): use the `mcp__sharp-search__*` tools for web search, not the built-in search. If the sharp-search container is not running, run `open -a Kiri`, check `docker ps`, retry.
- Caveman mode (terse chat replies) and ponytail mode (smallest change, end replies with what was skipped) were active. Files and questions to the user are in plain English.
- The user's email is private: never send it to an outside service.
- A "GateGuard" hook blocks the first Write of every new file and sometimes Bash commands with heredocs. State the requested facts in text (caller, no duplicate file, data schema, the user's instruction verbatim, rollback line), then retry the identical call.
- Only stop processes you started, by PID.

## 3. Environment and build notes
- On a Windows PC (not tried yet): the CI uses the MSVC toolchain, so expect to need Rust (`x86_64-pc-windows-msvc`), Visual Studio Build Tools with C++, and CMake. The echo canceller also needs `meson` and `ninja`, and does not build there (see `notes/step-5a.md`). `cargo test -p client` and `cargo run -p winvideo --bin winenc -- --out win.h264` are what passes in CI. The paths below are for the Mac.
- macOS (Apple silicon), Rust 1.94.1. Because of that, `eframe` is pinned to 0.35 (0.36 and later need rustc 1.95).
- `.cargo/config.toml` sets `LIBOPUS_NO_PKG=1` and `CMAKE_POLICY_VERSION_MINIMUM=3.5` (needed to build libopus from source).
- The echo canceller (`webrtc-audio-processing`, bundled) and therefore the **app** need `meson` and `ninja`. They live in a virtualenv at `/private/tmp/claude-501/s/022136612416/scratchpad/buildtools/bin` (scratch space, may be cleared; recreate with `python3 -m venv` and `pip install meson ninja`). Use: `export PATH=<that dir>:$PATH` before `cargo build -p app` or any `--features aec` command.
- `str0m` 0.26.0 with `default-features = false`. Crypto: SFU `aws-lc-rs`; client `apple-crypto` (Apple), `wincrypto` (Windows).
- `cpal` 0.18.2 (API differs from older tutorials: `description().name()`, config passed by value, `ErrorKind`).
- Run the whole test suite: `cargo test --workspace` (needs meson on PATH because of the app). Scripts: `sh scripts/call-test.sh` (audio), `sh scripts/video-test.sh` (video, macOS only), after `cargo build --release`.

## 4. Repository map
```
Cargo.toml               workspace: proto, sfu, client, app, winvideo
crates/proto             signaling messages (JSON over WebSocket), codec config shared by client and SFU
crates/sfu               library (src/lib.rs) + binary (src/main.rs); config.rs, limits.rs; tests/access.rs
crates/client            library: audio/, video/, session.rs; bins callcli, vtenc, h264check; tests/audio_call.rs, tests/echo.rs
crates/app               egui app, binary `screenshare` (src/main.rs, src/share.rs)
crates/winvideo          Windows video: Media Foundation H.264 encoder, bin winenc
scripts/                 call-test.sh, video-test.sh, test-sfu.toml (test tokens)
deploy/sfu.example.toml  example server config
spikes/                  str0m-loopback (step 1a probe), apm-probe (echo canceller probe); own workspaces
notes/                   step-*.md for each step (latest: step-5a.md), this file
.github/workflows/ci.yml Windows and Ubuntu jobs: client build/test, encoder check, call test, echo canceller + app build (Windows, fails, continue-on-error)
v3/ and root *.md        reports from the earlier plan review (finished, no action needed)
```

## 5. What is done (steps 1 to 4 on macOS; Windows results are in `notes/step-5a.md`)
**Step 1a** (str0m check): pass as-is. One publisher's RTP is forwarded to subscribers byte-identical; custom ICE ufrag with ICE-lite works; PLI flows subscriber to SFU to publisher. Rule: call `poll_output` until `Timeout` after every `handle_input`.

**Step 1b** (audio through the SFU): 2-client and 4-member calls pass; fifth client refused ("channel full"). SFU about 11 MB resident with 4 members.

**Step 2** (H.264): VideoToolbox hardware encoder; SPS/PPS in band before every IDR; IDR every 2 s and on request; SFU forwards without decoding. Pinned `profile-level-id` is `0x42c028` (Constrained Baseline level 4.0; the plan's 4.2 guess was wrong because the "Baseline 4.2" setting gives plain Baseline). Late joiner gets a keyframe in 10 to 70 ms normally (once 1.07 s because of the one-PLI-per-second limit). `h264check` checks any Annex B file.

**Step 2b** (access control): TOML config with members and tokens; constant-time token check; single-use 30 s ticket as ICE ufrag; address pinning only after a STUN check with valid MESSAGE-INTEGRITY; re-pin only with valid integrity; per-IP and global flood limits; handshake timeout; live config reload (polled once a second) kicks removed or changed members within about 2 s. 17 integration tests in `crates/sfu/tests/access.rs`, including a hand-signed STUN positive control and a mutation check.

**Step 3a** (presence): `Presence`, `Mute`, `ShareStart`, `ShareStop`, `ShareStopped` messages; a second `ShareStart` replaces the sharer; video from non-holders is dropped; sequence numbers and timestamps are rebased on takeover so viewers see one stream.

**Step 3b** (voice core, headless): jitter buffer (reorder, FEC recovery, concealment, adaptive target 2 to 10 frames), Opus encoder (32 kbit/s, FEC), mixer, `client::session` (one call: WebSocket, str0m, capture in, playout out, mute, leave, state watch). SFU audio sequence numbers no longer restart when a slot is reused.

**Step 3c** (echo cancellation, headless): AEC3 behind cargo feature `aec`. On simulated rooms: 30 to 50 dB echo reduction, near-end speech kept within about 2 dB, even with a distorting speaker and 200 ppm drift. Results vary run to run (50.8 vs 35.0 dB on the same setup).

**Step 3d** (app and device adapter): built, and the echo test passed on the user's Mac with speech; see section 6.

**Step 4a/4b** (screen capture, video through the session, decoder): see `notes/step-4a.md`, `notes/step-4b.md`.

## 6. Current state: the point to continue from
Steps 1a to 3d and 4a, 4b are done on macOS (see `notes/step-*.md`; each has a results section).
- **3d on real hardware (2026-12-25):** echo cancellation works with speech (delay 48 to 60 ms, about 20 dB of echo removed, 0 glitches). Details and the remaining weak spot (the delay estimate jumps now and then and resets ERLE for a few seconds) are in `notes/step-3d.md`. Run the app with `SCREENSHARE_AEC_LOG=1` for a one-line-a-second log. `callcli` has `--noise` and `--wav FILE` for far-end signals; never judge echo cancellation with `--tone` (a sine confuses the delay estimator).
- **4a/4b:** screen capture to H.264, session video send and receive, VideoToolbox decoder, share takeover, held-back keyframe request in the SFU. `screencli --share` and `screencli` are the two-process test clients. The app has the share button and viewer (4c).

**Step 5 so far** (`notes/step-5a.md`): on Windows CI the `client` crate builds and its tests pass, and the Media Foundation software encoder passes `h264check`. The echo canceller does not build with MSVC (the upstream `build.rs` passes GCC flags), so **the app does not build on Windows**. Nothing has run on a real Windows PC.

**Next actions, in order:**
1. **Ask the user how to do echo cancellation on Windows.** Options: (a) build the Windows app without it first and tell users to wear headphones (recommended; make the `aec` feature macOS-only in `crates/app/Cargo.toml`); (b) another canceller (the one built into Windows, or a pure-Rust port; neither checked); (c) patch `webrtc-audio-processing-sys` for MSVC (effort unknown).
2. Rest of step 5: Media Foundation decoder, Windows Graphics Capture, app wiring, Mac to Windows call, then the hardware encoder (asynchronous MFT). Type-check `winvideo` from the Mac with `cargo check -p winvideo --all-targets --target x86_64-pc-windows-msvc`.
3. Left from step 4d: the measurements over WireGuard (server 10.0.2.1) and the internet, VPS capacity, and a moving full-bitrate screen. The VPS needs the SFU installed first.
4. Step 6 (packaging) stays as listed below.
5. Before any test: no process of mine should be running. Check with `pgrep -fl "release/"`, stop only what you started, by PID.

## 7. Remaining plan steps
- **Step 4d:** local part done (`notes/step-4d-local.md`); remote measurements left.
- **Step 5:** in progress, see section 6.
- **Step 6:** reconnect after drops, packaging (macOS `.app`, signed and notarized; Windows installer), keychain for the token, app icon. Reverse proxy and WireGuard deployment notes in `deploy/`.

## 8. Known gaps and risks (all recorded in the step notes)
- Echo cancellation passed on the Mac with speech (`notes/step-3d.md`); double talk, headphones, Bluetooth and drift are not tested.
- Latency is measured only locally (`notes/step-4d-local.md`), not over a network or glass to glass.
- The app's idle memory is about 126 MB (the SFU is about 11 MB, the CLI client about 9 MB). The memory target is unset; the window system and OpenGL probably dominate but it was not broken down.
- SFU: queue overflow drops the newest packet, not the oldest as the plan says; handshake packets share that queue. Per-IP limits use the TCP peer address unless `trust_forwarded_for` is set behind a proxy. ICE credentials travel over the WebSocket, so use `wss://` through the proxy on any untrusted network. Tokens are plain text in the server config and, for the app, in `~/Library/Application Support/screenshare/settings.json` (mode 0600).
- No reconnect; no rate limit on control messages (mute toggling is broadcast each time).
- One unexplained early failure (about 3 s into the voice test) was seen once and not reproduced in 8 later runs.
- The `callcli` test client has its own copy of session code (it predates `client::session`); video receive and decode in a process are only verified by dumping to a file and decoding with `ffmpeg`.
- Windows: tested only on CI runners; see `notes/step-5a.md`.
