# Step 3c: echo cancellation, headless (macOS)

Date: 2026-12-24. No real speakers or microphone. The "room" is a simulation in the test.

## Built
- `crates/client/src/audio/aec.rs`: wrapper around `webrtc-audio-processing` 2.1 (WebRTC AEC3), cargo feature `aec` (off by default because the bundled build needs `meson` and `ninja`). Without the feature `Aec::new()` returns `None`.
- `session::Options.aec`: when true and available, every mixed playout frame is given to the canceller as the reference (without changing it) and every microphone frame is cleaned before Opus encoding. The microphone side runs even while muted so the canceller keeps adapting. The state reports `aec_active`, the canceller's own ERLE figure and its delay estimate; the app must show "use headphones" when `aec_active` is false.
- No fixed delay is set: the canceller finds the speaker-to-microphone delay itself (it found 48 to 52 ms for a simulated 55 and 62 ms path).

## Test (`cargo test -p client --features aec --test echo`)
Alice talks, Bob's session plays through a simulated room back into Bob's microphone (55 ms echo at gain 0.5 plus a 62 ms reflection at 0.15). Four calls of 18 s run side by side: canceller off, canceller on, near-end speech only, and double talk (both talking). The measure is energy of what Alice hears in the last 7 s. Speech: macOS `say` voices (Samantha far end, Daniel near end), tiled to length; with `ECHO_SYNTHETIC=1` a synthetic stand-in.

| Case | Echo reduction (Alice hears Bob's microphone) | Near-end speech during double talk, compared with alone |
|---|---|---|
| Linear room, `say` speech | 50.8 dB, then 35.0 dB in a second run | -0.8 dB, -1.0 dB |
| Distorting speaker (tanh) and 200 ppm drift, `say` speech | 30.5 dB | -1.7 dB |
| Same hard room, synthetic speech | 31.2 dB | -0.9 dB |

Pass limits in the test: reduction at least 20 dB (15 dB in the hard room), near-end level within +-3 dB (-4 to +3 dB in the hard room). The plan's initial target was at least 20 dB with double talk. The two runs of the linear room differ by 15 dB (50.8 and 35.0), so the figure is not stable between runs; the lower one is the safer number. The whole path includes Opus coding at 32 kbit/s and the SFU.

## Not verified
- **Real hardware.** The simulated room is linear apart from the one tanh stage, with exact clocks apart from a steady 200 ppm drift, no room noise, no loud speaker saturation, no laptop speaker resonances, no changing delay (moving the laptop lid, Bluetooth). Real results will be worse; the pass test in the plan for 3d is a real-device check.
- **Our own timing.** The simulation uses Bob's playout frames as the clock, so the reference and the echo are aligned to the frame. In the real app the device callback and the 20 ms session timer are separate clocks (see `audio::resample`); the canceller tolerates delay offsets but not ones that keep changing.
- Noise suppression and automatic gain control are not enabled; only echo cancellation.
- Windows: the test is added to the CI job `echo-cancellation-build` (synthetic speech) but has never run there.
