# Step 3a: presence, mute and share slot (SFU side, macOS)

Date: 2026-12-24. Step 3 is split: 3a presence and share slot (this note), 3b client core (cpal audio, Opus, jitter buffer, mixer), 3c echo cancellation, 3d egui app. Only 3a is done.

## Protocol additions (`proto`)
- Client to SFU: `Mute{muted}`, `ShareStart`, `ShareStop`.
- SFU to client: `Presence{members:[{name,muted,sharing}]}` sent to everyone on every change (join, leave, mute, share), and `ShareStopped{reason}` to a sharer who lost the slot.

## SFU behaviour
- The share slot is taken only by `ShareStart`. A second `ShareStart` replaces the first sharer, who gets `ShareStopped`. Video from anyone who does not hold the slot is dropped (this replaces the step 2 rule "first sender wins, idle after 2 s").
- When the sharer changes, the SFU rebases RTP sequence numbers and timestamps so viewers see one continuous stream (out = source + offset). Without this, viewers would see a sequence jump and a timestamp jump at every takeover.
- A new sharer triggers a keyframe request at once (the one-per-second limit is reset for that request).
- A member whose signaling queue is full (64 messages) is dropped as "too slow reading signaling messages".
- Mute is only relayed. The SFU does not drop audio from a muted member; the client is expected to stop sending.

## Tests
- `cargo test -p sfu`: 17 integration tests (3 new: presence with mute and sharer, replaced sharer gets `ShareStopped`, a non-sharer's `ShareStop` does nothing). All pass.
- `scripts/video-test.sh` now runs: alice shares, bob is a viewer, erin sends video without `ShareStart` (dropped), carol joins late, dave takes the slot at about t=7 s. Result: two takeovers logged, both viewers' dumps conform (Constrained Baseline, SPS+PPS before every IDR) and ffmpeg decodes them with 0 errors across the switch. `call-test.sh` still passes.

## Not done / open
- Bob's first keyframe came 1.07 s after joining in this run, because the join-time PLI fell inside the one-per-second coalescing window (earlier runs: 17 to 71 ms). It is under the 2 s floor but it is the late-join weak spot. Fix: fire the suppressed request when the window ends.
- No reconnect; no per-client rate limit on control messages (mute toggling makes the SFU broadcast each change).
- Everything client-side of step 3 (audio, jitter buffer, echo cancellation, UI) is not started.
