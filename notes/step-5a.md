# Step 5a: first Windows results (GitHub Actions, windows-latest)

Written 2026-12-25. Repository: github.com/amitash-217/screenshare, branch `master`. macOS jobs are removed from CI for now (user's request).

## Passing
- `client` builds (str0m `wincrypto`, libopus from source); unit, voice and echo-test targets pass (the echo tests run without the `aec` feature there).
- Ubuntu SFU and two-client call test (needed `libasound2-dev`).
- `crates/winvideo`: Media Foundation H.264 encoder (Microsoft software MFT). `winenc` gives 90 frames at 1280x720, keyframes at 0 and at the forced frame 45; `h264check`: CONFORMANCE OK, `0x42c01f`, no B slices, SPS and PPS before each IDR.

## Not working: echo canceller (`webrtc-audio-processing` 2.1.0) with MSVC
Fixed in CI along the way: compiler (MSVC instead of MinGW), path length (`CARGO_TARGET_DIR=D:\t`), C++20 (`CXXFLAGS`). The library then compiles, but the crate's `build.rs` passes GCC-only flags to its own wrapper (`-std=c++17`, `-Wno-unused-parameter`), and later steps (symbol prefixing, `.a` archive names) also look written for Unix toolchains (read in `build.rs`, not run). So the app now enables the feature on macOS only. On Windows it builds without echo cancellation, warns the user to use headphones, and CI uploads `screenshare.exe` as the artifact `screenshare-windows`.

## Not done
- Hardware encoder (asynchronous MFT), decoder, Windows Graphics Capture, app wiring, Mac to Windows call. Nothing has run on a real Windows PC.
