# Step 3d: egui app and device adapter (macOS), built, not yet tried on real audio

Date: 2026-12-24. Built and started once to check it opens; nobody has joined a call with it, and no microphone or speaker was used by me.

## Built
- `crates/client/src/audio/device.rs`: cpal 0.18 glue plus two plain-code converters.
  - `CaptureChunker`: any device rate and channel count to mono 48 kHz 20 ms frames.
  - `PlayoutFeeder`: 20 ms frames from the session to any device rate and channel count. A small rate correction keeps the queue near 2 frames, so the session's 20 ms timer and the device clock can differ.
  - `start()` opens the named devices (or the defaults) on their own thread and returns a handle; dropping it stops the audio. Stream errors (unplugged device) are collected in `Running::error`. Supported sample formats: f32, i16, u16.
  - `list_devices()`: on this Mac "MacBook Pro Microphone" and "MacBook Pro Speakers".
- `session::local_ip_towards(url)`: asks the routing table which local address reaches the server, for the ICE candidate (loopback, LAN, WireGuard or internet).
- `crates/app` (binary `screenshare`, eframe/egui 0.35 with the glow renderer): join form (server, channel, token with show toggle, microphone, speaker, echo-cancellation checkbox), then a call view with member list (muted and sharing marks), connected status, Mute and Leave, a warning when echo cancellation is off or missing ("use headphones"), and a stats line (frames sent, jitter buffer size, concealed, recovered, late, echo-cancellation ERLE and delay, device names). Errors from the session or from a device return to the form with a message.
- Settings (server, channel, token, devices, echo setting) are saved in `~/Library/Application Support/screenshare/settings.json` (Windows: `%APPDATA%`), mode 0600. The token is in plain text there; a keychain is for packaging (step 6).
- The app depends on `client` with the `aec` feature, so building it needs `meson` and `ninja` (as the echo test does).

## Checks done (no audio hardware used)
- 5 device-adapter tests: stereo 44.1 kHz in gives right-pitch 48 kHz mono frames; playout at 44.1 kHz stereo is the right pitch with no empty output after start-up; a session clock 500 ppm fast or 500 ppm slow for 3 minutes causes no pile-up of delay and no empty output after start-up.
- Whole workspace tests pass (22 client unit tests, 17 SFU integration tests, headless voice test, echo test).
- The release app starts, stays up for 7 s without a call and exits when stopped. Resident memory idle: about 126 MB. That is far above the SFU (about 11 MB) and the CLI client (about 9 MB); most of it is the window system and OpenGL, but it has not been broken down. The memory target is still unset.
- Release binary: 14.9 MB.

## eframe version
eframe 0.36 and later need rustc 1.95; this machine has 1.94.1, so the app uses eframe 0.35.

## For you to run (needs your Mac's microphone and speakers)
1. `target/release/sfu --config scripts/test-sfu.toml` (test tokens only).
2. `target/release/screenshare`; server `ws://127.0.0.1:8080/ws`, channel `general`, token `alice-token-0123456789abcdef`. macOS will ask for microphone access. Click Join.
3. In a terminal: `target/release/callcli --name bob --tone 440 --seconds 30 --expect 1`. It prints the level of what it heard from the app.
4. Echo test with speakers on and no headphones: stay silent, so the only thing the app's microphone can hear is bob's 440 Hz tone from the speakers. With echo cancellation on, bob's reported level for alice should be near zero; with the box unticked it should be clearly higher. Then talk while the tone plays and check that bob still hears you.
5. Check the stats line for ERLE and delay, and listen for clicks or dropouts over a few minutes (drift).

## Not done
- Nothing real-hardware is verified: device clocks, permissions flow, Bluetooth, sample formats other than the default, device change during a call.
- No screen share, no shared-screen view (step 4); no reconnect; no app icon or bundle (step 6).
- Windows: the app and adapter compile only for macOS here; the CI job now builds the app on Windows but has never run.

## Real-hardware result (2026-12-25, MacBook Pro built-in mic and speakers, local SFU)
- First run: stats showed ERLE 0 dB and a delay estimate up to 400 ms. Cause: the canceller was fed in the session task, after queues. Fix: `Aec` now sits at the device boundary (see HANDOVER section 6). Also fixed: cpal xruns ended the call; they are now counted as "audio glitches".
- A pure 440 Hz tone is a bad far-end test signal: it is periodic, so the delay estimate wandered (176 ms, then 444 ms; ERLE 23 dB then 0). Do not use `--tone` to judge echo cancellation.
- `callcli` got two options: `--noise` (white noise) and `--wav FILE` (loops a 48 kHz mono 16-bit WAV). Speech file made with `say -o x.aiff "..."` and `afconvert -f WAVE -d LEI16@48000 -c 1 x.aiff x.wav`.
- Speech run, 40 s, app started with `SCREENSHARE_AEC_LOG=1` (prints ERLE, delay, speaker and mic levels once a second to stderr):
  - Delay estimate stable at 48 to 60 ms.
  - Speaker about -17 dBFS; microphone before cancellation about -41 dBFS; after cancellation about -62 dBFS, the mic noise floor (-47 to -62 dBFS with nothing playing). About 20 dB of echo removed.
  - bob heard alice at rms 0.001 for 2001 frames (nothing audible).
  - Reported ERLE only 7 to 10 dB: it counts the adaptive filter only, not the suppressor. It falls to 0 each time the delay estimate jumps (56, 60, 52, 60 ms) and recovers in a few seconds.
  - Audio glitches 0, jitter buffer 2 frames, no concealment in the whole run.
- Not tested: talking while far-end speech plays (double talk) on real hardware; echo cancellation unticked as a direct A/B; headphones, Bluetooth, device change; drift over minutes.
- Idea if the delay jumps matter: a fixed `stream_delay_ms` of about 55.
