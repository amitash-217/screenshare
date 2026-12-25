# Step 1b: workspace, audio call through the SFU, builds, footprint

Date: 2026-12-24. Machine: macOS, Apple silicon, Rust 1.94.1. All results below were run locally except where marked "not run".

## What was built
- `crates/proto`: signaling messages (`Join`, `Offer`, `Answer`, `Error`), protocol version, member and slot limits. One unit test.
- `crates/sfu`: axum WebSocket signaling plus str0m RTP forwarding. One tokio task per channel; one UDP receiver that routes by source address (STUN from an unknown source is routed by the ufrag in USERNAME, which is the session's join ticket); queue of 1024 packets per channel; 10 second liveness. About 330 lines.
- `crates/client`: `callcli`, a CLI that joins a channel, sends a sine tone as Opus and reports what it hears per source (frame count, RMS, estimated pitch). About 165 lines.
- `scripts/call-test.sh`, `.github/workflows/ci.yml`, `spikes/apm-probe`.
- Removed the stale `crates/control-server` stub. The workspace `Cargo.toml` now lists `proto`, `sfu`, `client`.

## Results
| Check | Result |
|---|---|
| Two clients call through the SFU on localhost | Pass. Alice (440 Hz) hears Bob as 881 Hz, Bob (880 Hz) hears Alice as 440 Hz, 349 of about 350 frames each way |
| Four members in one channel | Pass. Each hears the other three at the right pitch (300, 500, 700, 900 Hz). Frame counts (423 to 475 of about 500 sent) match the 0.5 s join stagger: a client hears a later joiner only after that joiner arrives |
| Fifth member | Refused with "channel full" |
| Mixed crypto backends (client `apple-crypto`, SFU `aws-lc-rs`) | Interoperate |
| str0m with the Apple backend only | Builds; no aws-lc symbols in the client binary |
| SDP-negotiated send mids in RTP mode | The SFU gets a send stream per mid automatically; no `declare_stream_tx` needed |
| `webrtc-audio-processing` 2.1.0 (bundled) on macOS | Builds (about 30 s) and runs. Needs `meson` and `ninja`; I used a throwaway virtualenv, not brew |
| Echo cancellation, synthetic | 30.0 dB reduction in the first 3 s, 23.2 dB over the last 5 s of a 15 s run; white-noise render signal, 60 ms echo path at gain 0.5, no near-end speech, no real audio devices |

## Footprint (macOS, release builds)
| Item | Value |
|---|---|
| SFU resident memory, 4 members in a call | 10.8 MB |
| `callcli` resident memory (no GUI, no audio device) | about 9.0 MB |
| `sfu` binary | 9.5 MB, 7.9 MB stripped (no LTO, default release profile) |
| `callcli` binary | 6.6 MB, 5.3 MB stripped |
| echo cancellation probe binary | 1.2 MB, 1.05 MB stripped |

These are floor figures. The client with egui, cpal, hardware encode and decode will be larger; the memory target is still unset.

## Build notes
- `audiopus_sys` cannot find libopus without `pkg-config`. `.cargo/config.toml` sets `LIBOPUS_NO_PKG=1` so libopus builds from the vendored source with cmake, and `CMAKE_POLICY_VERSION_MINIMUM=3.5` because CMake 4 rejects the vendored opus CMake file.
- str0m is used with `default-features = false`; the default `examples` feature pulls in a web server. Crypto per crate: SFU `aws-lc-rs`; client `apple-crypto` on Apple, `wincrypto` on Windows, `aws-lc-rs` elsewhere. When one `cargo build` selects both crates, Cargo unifies features and the client then also gets `aws-lc-rs`; build `-p client` alone to get the real client footprint.

## Not done or not verified
- **Windows: nothing was run.** There is no Windows machine and the project has no git remote, so `.github/workflows/ci.yml` has never executed. The questions it should answer: does str0m build with `wincrypto`, does libopus build from source with MSVC, does `webrtc-audio-processing` with `meson` build on `windows-latest`. The last job is allowed to fail.
- The SFU on Linux (the VPS case) is only built in that CI job; not run here.
- Real audio devices, real microphone and speaker echo, double-talk, clock drift: not tested (step 3).
- Latency over the WireGuard link: not measured (step 4).
- No access control yet (step 2b): any client can join any channel by name.
- Packet loss, NACK and jitter handling: the CLI decodes frames in arrival order and does no loss concealment. Localhost loss was zero in these runs.

## Open for the user
The plan's step 1 gate asks for Windows builds. That check can only run once the code is on GitHub or a Windows machine. Until then 1b is complete on macOS only.
