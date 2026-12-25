# Step 4d, local part: latency and load on one Mac (loopback)

Written 2026-12-25. MacBook Pro (Apple silicon), SFU and clients on the same machine, no network in between. The WireGuard, internet and VPS parts are not done.

## How each number was taken
- **Video, submit to decoded picture** (`crates/client/tests/video_latency.rs`, run with `-- --nocapture`): synthetic frames with a 24-bit frame counter drawn in the top row go through the real VideoToolbox encoder, the session, the in-process SFU, and the VideoToolbox decoder. The viewer reads the counter back from the decoded picture, so each picture is matched to the instant its frame was submitted. 20 s at 30 fps per case, all 600 frames arrived.
- **Screen delivery** (`sharecap`, prints "capture delivery"): ScreenCaptureKit's display time against the mach clock when our callback runs.
- **Voice** (`crates/client/tests/audio_latency.rs`): a 20 ms 1 kHz burst every second at alice's synthetic microphone, noted when bob's speaker side gets it. 30 bursts.
- **SFU load**: one sharer (real capture) and three viewers for 20 s, `ps` on the SFU process every 2 s.

## Results
| Part | p50 | p95 | max |
|---|---|---|---|
| Video 1280x720, 3 Mbit/s: encode | 7.3 ms | 7.7 ms | 57 ms |
| session + SFU + session | 2.5 ms | 3.6 ms | 67 ms |
| decode | 4.2 ms | 5.0 ms | 72 ms |
| **total submit to decoded** | **13.9 ms** | **15.8 ms** | 130 ms |
| Video 1920x1080, 4 Mbit/s: encode | 12.5 ms | 13.2 ms | 39 ms |
| session + SFU + session | 2.3 ms | 4.0 ms | 11 ms |
| decode | 5.6 ms | 6.9 ms | 9 ms |
| **total submit to decoded** | **20.5 ms** | **23.4 ms** | 50 ms |
| Screen to our capture callback (real screen, 181 frames) | 6.4 ms | 25 ms | 29 ms |
| Voice, hand-over at mic to bob's speaker side | 41 ms | 44 ms | 45 ms |

The large video maxima are at the start of the stream (first frames).

SFU with 1 sharer and 3 viewers: about 18 MB resident (8 MB empty), 1 to 2 % CPU in the samples, no drop lines in its log. The shared screen was mostly still (about 16 fps, about 1 Mbit/s), so this is a light load; a moving screen at 4 Mbit/s was not tried.

## What these numbers mean
- Our software adds little: for video about 20 to 25 ms plus screen delivery (about 6 to 25 ms) on loopback. Everything else in glass to glass is the network, the display and the viewer's UI frame (one egui repaint, up to about 16 ms at 60 Hz). A rough local estimate: 40 to 70 ms. Over a real network add the one-way delay and jitter; the 150 ms aspiration leaves about 80 ms for the network.
- Voice: 41 ms in software (two 20 ms timer ticks, 2 frames of jitter buffer, Opus framing). A real microphone also needs 20 ms to fill a frame, and the devices add buffers: the echo canceller reported 48 to 60 ms from speaker to microphone, which covers the playout device, the air and the capture device. A rough mouth-to-ear estimate is 100 to 120 ms locally, before any network. That is inside 150 ms only if the one-way network delay is under about 30 ms; otherwise the 250 ms floor is the real target for voice.

## Not measured
- Real network (WireGuard, internet), jitter, loss; VPS capacity and CPU; a moving screen at full bitrate; 4 members with a share and voice together.
- The UI frame and the display, and true glass to glass with a camera or a timestamp on the real screen.
- Mouth to ear on real devices end to end (only estimated from parts).
- The app's own CPU and memory while sharing or viewing.

## Heavy local run (2026-12-25): 4 members, voice from all, one full-bitrate share
Setup: SFU process plus four `callcli` processes for 40 s. All four send a tone (voice all to all); alice also shares the synthetic 1920x1080 moving pattern at 4 Mbit/s, 30 fps. The viewers (`callcli`) receive and count; they do not decode.
- **SFU:** 6.7 % of one core over a 30 s window (CPU time from `ps`), 17.7 to 17.8 MB resident, flat. One warning line in its log: the test config file is readable by other users (not a drop).
- **Video:** each of the 3 viewers received 1169 frames, 20 keyframes, 18.9 MB, so about 3.9 Mbit/s. Alice sent 1197 frames; the 28 not received (about 0.9 s) are the time before the viewers had joined, not loss. First keyframe 111 to 113 ms after joining. No PLIs needed, nothing dropped before the first keyframe.
- **Voice:** every member heard the other three, 1949 to 1950 of 1950 frames each, no gaps.
- **Server bandwidth for this case:** about 12 Mbit/s out (3 viewers at 3.9 Mbit/s) plus about 0.1 Mbit/s of voice per listener, about 4 Mbit/s in. That is the number to compare with the VPS uplink; it was not measured on the VPS.
- **Not covered:** the viewers did not decode (decode load is on the client side: one hardware decode, measured at about 4 to 6 ms a frame), loss, jitter, a real network, real screen content (the synthetic pattern is high-entropy, so bitrate sits at the 4 Mbit/s cap).
