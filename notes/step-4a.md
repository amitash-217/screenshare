# Step 4a: screen capture to H.264 file (macOS, headless)

Written 2026-12-25.

## What was built
- `screencapturekit` 12 (macOS only dependency of `client`). Binary `crates/client/src/bin/sharecap.rs`: captures the main display, converts to NV12 (`420v`), feeds every frame to the existing VideoToolbox encoder (`video::vt_encoder`), writes Annex B, prints a conformance report.
- Run: `target/release/sharecap --out cap.h264 --seconds 6 --fps 30 --bitrate 4000000 --max-width 1920 --max-height 1080`. The terminal needs the Screen Recording permission.
- Size: the display is scaled down to fit the max size, keeping the aspect ratio, with even sides.

## Result (MacBook Pro display, 6 s)
- 1512x982 at 30 fps, 4 Mbit/s target. 87 frames captured, 87 encoded, 0 encode errors.
- `h264check`: CONFORMANCE OK, 3 IDR frames each with SPS and PPS, no B slices, profile-level-id `0x42c028`. `ffmpeg` decodes the file with no errors.

## Finding that matters for step 4b
ScreenCaptureKit delivers a frame only when the screen content changes. An idle screen gave 87 frames in 6 s (about 14 fps), and the output bitrate was 0.8 Mbit/s. So on a still screen:
- No frames means the encoder produces no IDR every 2 s, and a late joiner's PLI has nothing to answer until the screen changes.
- Fix to build in 4b: if no frame arrived for a while (about 250 ms), re-submit the last pixel buffer; when a keyframe is requested, re-encode the last buffer as an IDR.

## Not done
- Capture of a chosen window or display (main display only).
- Per-frame capture-to-encoded latency (belongs to 4d).
- Cursor, HiDPI scaling choices, and the permission prompt flow inside the app.
