# Step 4c: share button and shared-screen view in the app (macOS)

Written 2026-12-25.

## What was built
- `crates/app/src/share.rs`: wraps capture, the decoder thread and the picture texture. On macOS it uses `client::video::capture::Capture` and `vt_decoder::Decoder`; elsewhere `start` returns "not available on this platform yet", so the app still compiles for Windows (not checked there).
- The decoder thread converts BGRA to RGBA and writes the newest picture into a one-slot buffer; the UI takes it and updates an egui texture. A slow UI skips pictures instead of queueing them. A decode error sets a flag and the UI sends `Cmd::KeyframeNeeded`.
- Call screen: "Share screen" / "Stop sharing" button (enabled when connected); the picture of another member's share, scaled to fit, with the aspect ratio kept; "You are sharing your screen" while sharing (no mirror view of the own share); "Nobody is sharing" otherwise. If another member takes the share, capture stops and a notice says so. Capture errors (for example no Screen Recording permission) show in red.
- The window is now 1000x640 by default.

## Results on the user's Mac (2026-12-25, local SFU)
- Watching: a `screencli --share` client shared the display; the app showed the picture, smooth, no glitches (the user's report).
- Sharing: the user clicked "Share screen" while the other client was sharing. The SFU log shows the takeover; the other client's `sharing` went false; a CLI viewer decoded 291 frames in 10 s (about 30 fps).
- No queue drop lines in the SFU log.

## Own-screen preview (added after the first check, 2026-12-25)
- While sharing, the app shows what viewers get: our encoded frames are copied into the app's own decoder (`share.rs`, `preview`).
- Capture leaves the app's own windows out (`capture.rs`, `with_excluding_windows` by process id), so the preview does not show itself and viewers never see the app window. Windows opened after capture starts (menus, popups) are not excluded.
- Bug found by the user and fixed: right after "Share screen" the app saw `sharing == false` (the session had not confirmed yet), took it for a takeover, stopped the capture and showed "Another member started sharing". Now `Share::lost_slot` counts a loss only after the session confirmed we held the slot. Checked by the user: no error, no mirror effect.

## Not done or not checked
- Windows: the app was not built there; the non-macOS branch is a stub.
- No window or display picker; main display only; no way to stop capture except the button, leaving, or a takeover.
- No share-quality or resolution setting (1920x1080 maximum, 4 Mbit/s, 30 fps).
- Memory and CPU of the app while sharing and while viewing were not measured.
- Behaviour when the Screen Recording permission is missing was not tried (the terminal already had it).
- Latency is not measured; that is step 4d.
