# Step 4b: share and watch a screen through the session (macOS, headless)

Written 2026-12-25.

## What was built
- `client::session` now carries video. SDP layout is fixed: audio send, audio receive slots, then one video send and one video receive m-line (the same layout as `callcli`; there is no renegotiation).
- `session::VideoOptions` (platform neutral, so the session still builds on Windows):
  - `input`: encoded H.264 frames to send while sharing; `force_idr`: set by the session when the SFU forwards a keyframe request; `output`: received access units for a decoder.
- New commands: `Cmd::ShareStart`, `Cmd::ShareStop`, `Cmd::KeyframeNeeded`. New state: `sharing` (goes false when another member takes the share over), `video_frames_sent`, `video_frames_received`.
- Receive side: drops frames until the first keyframe, asks for one (PLI) at most once a second, and treats a sequence gap or a full output queue as "need a keyframe" (a hole breaks every later frame until the next IDR).
- `video/capture.rs`: ScreenCaptureKit into the VideoToolbox encoder. A still screen delivers no frames, so the last frame is encoded again after 250 ms of silence and at once on a keyframe request (finding of step 4a).
- `video/vt_decoder.rs`: VideoToolbox decoder, Annex B in, tightly packed BGRA out. The session is made from the SPS and PPS of a keyframe and rebuilt when they change (takeover by a member with another screen size). Decoding is synchronous.
- SFU: a keyframe request that arrives inside the one-per-second window is held and sent when the window ends (the late-join weak spot from step 2).
- Test clients: `screencli --share` (real capture) and `screencli` (watch, `--dump file.ppm`).

## Results
- `crates/client/tests/video_share.rs` (macOS, headless, in-process SFU): alice shares a synthetic 1280x720 screen; bob decodes 91 frames in 3 s (30 fps) with 0 errors at the right size; a late joiner gets its first decoded picture about 60 ms after starting to join (3 runs: 58, 62, 63 ms); bob takes the share over and alice's `sharing` goes false.
- Real run, two processes, real ScreenCaptureKit capture of the MacBook display (1512x982) through the SFU: bob decoded 293 frames in 10 s (about 30 fps), the dumped picture showed the real screen with correct colours and layout. No queue drops or overflow lines in the SFU log.
- `cargo test --workspace --release` passes (22 client unit tests, 17 SFU tests, voice, echo, video share). `scripts/video-test.sh` passes (late joiner: first keyframe after 60 ms).

## Not done or not checked
- The held-back keyframe request in the SFU has no test of its own. It was not seen to matter here. A test would need two viewers joining within one second of each other.
- Idle-screen behaviour (the 250 ms repeat) was not tested on purpose; the real run happened to be on a moving screen.
- No latency number yet (glass to glass is step 4d). Frames carry no capture timestamp.
- The decoder runs on the thread that feeds it; there is no drop-late policy yet. A viewer slower than the sender would queue (the output queue holds 8 frames, then the session asks for a keyframe).
- Only the main display; no window picker; the cursor is drawn by the capture.
- Windows: none of this exists there. `capture` and both codecs are macOS only.
- Takeover by a sharer with a different screen size was not tested (the test sharer has no screen), only the decoder's rebuild path by reading.
