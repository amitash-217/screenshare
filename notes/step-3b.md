# Step 3b: client voice core, headless (macOS)

Date: 2026-12-24. No audio devices, no UI. Everything runs on synthetic microphones and speakers.

## Built (`crates/client`)
- `audio/jitter.rs`: jitter buffer per incoming sender. Orders by RTP sequence number, starts playing after 2 packets (40 ms), recovers a single lost frame from the next packet's Opus FEC, conceals longer gaps, drops late packets, grows its target when the buffer runs dry (up to 10 frames, 200 ms) and holds until it is refilled, undoes that growth if the awaited packet turns out to be lost rather than late, shrinks by one frame after 10 s without trouble, drops the oldest packets if sender runs fast, goes back to filling when a stream stops (mute) and accepts a restarted sequence.
- `audio/mod.rs`: `VoiceEncoder` (Opus 32 kbit/s, Voip, in-band FEC, 10 % expected loss) and `VoiceReceiver` (one decoder and jitter buffer per sender, mixes up to 3, clamps).
- `audio/resample.rs`: linear drift resampler and a proportional rate controller for the device clock difference. Unit-tested alone; not yet used (needs real devices, step 3d).
- `session.rs`: one call. WebSocket join with token, str0m session, capture frames in, mixed playout frames out (every 20 ms), `Cmd::Mute/Leave`, a `State` watch (connected, members, mute, frame counters, jitter stats, error). Shared by the future app; `callcli` still has its own copy for video work.
- SFU change: audio slot sequence numbers no longer restart at 0 when a slot is reused, so a receiver's jitter buffer never sees the sequence go backwards when members come and go.
- str0m's own audio reordering window is set to 2 packets in the client; the jitter buffer does the real reordering.

## Tests
- 16 unit tests (jitter buffer cases, a 60 s simulation with 0 to 60 ms jitter and 5 % loss, resampler, Opus round trip, loss concealment).
- `crates/client/tests/audio_call.rs`: two sessions through the in-process SFU and a UDP proxy. Clean network: tone heard at the right pitch, under 2 % silent frames. Then 5 % loss and 0 to 40 ms random delay in each direction for 10 s: pitch right, silent frames 0 to 1.5 % in 8 runs, 21 to 56 frames concealed and 24 to 37 recovered from FEC per run, no dropped call, jitter target 3 to 8 frames (one run needed 8). Then mute (presence updates, other side silent, voice returns after unmute) and leave (member list shrinks).
- Whole workspace passes in 3 repeated runs; `call-test.sh` and `video-test.sh` pass.

## Not done or not verified
- **No real device.** cpal capture/playout, device clocks and the drift resampler in use are step 3d. Nothing here says what a real microphone or speaker does.
- **Echo cancellation** is step 3c.
- **Latency is not measured.** The playout delay is at least the jitter target plus one 20 ms frame plus Opus's own 20 ms; on a quiet link that is about 60 to 80 ms before network and device buffers. Under the harsh test above the buffer grew to 60 to 160 ms. Mouth-to-ear measurement needs real devices (step 4).
- One run in the middle of this work failed early (about 3 s into the test) and was not reproduced in 8 later runs; cause unknown. Another earlier failure (jitter target 9 against a limit of 8) led to the lost-versus-late fix above.
- The jitter-buffer growth rule is a first version tuned only on the simulated link.
- Windows untouched.
