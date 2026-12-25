# Step 2: H.264 through the SFU (macOS)

Date: 2026-12-24. macOS, Apple silicon, Rust 1.94.1. Windows deferred by decision ("windows later"): the Media Foundation encoder and its conformance run are not done.

## What was built
- `crates/client/src/video/vt_encoder.rs`: VideoToolbox H.264 encoder (hardware required), NV12 input, Annex B output with SPS+PPS in front of every IDR, force-IDR on request, no frame reordering, IDR every 2 s. `test_frame` makes a moving 1080p pattern until screen capture exists (step 4).
- `crates/client/src/video/mod.rs`: `EncodedFrame`, Annex B splitter and a conformance analyzer (Constrained Baseline, no B slices, SPS+PPS before each IDR, IDR gap). 2 unit tests.
- `crates/client/src/bin/vtenc.rs` (encode a clip and report), `h264check.rs` (check any Annex B file on any OS; this is the tool for the Windows encoder later), `callcli` extended with `--video`, `--video-start`, `--video-out`.
- `crates/proto`: `media_config()` gives client and SFU the same codec set (Opus plus one pinned H.264 entry, RTX on).
- `crates/sfu`: video m-lines, one active sharer per channel, RTP forwarded without decoding, PLI forwarding coalesced to one per second per publisher, PLI sent when a viewer appears, RTX cache on viewer streams.
- `scripts/video-test.sh`: sharer, early viewer, late viewer, and a second member who also sends video.

## Results
| Check | Result |
|---|---|
| Hardware encode 1080p30, 6 s clip | 0.94 s wall time (about 6.4x real time); 3.77 Mbps at a 4 Mbps target |
| Encoder profile | `kVTProfileLevel_H264_Baseline_4_2` emits plain Baseline (`0x42002a`, no constraint flags), which does not match a Constrained Baseline pin. `kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel` emits Constrained Baseline, level 4.0 (`0x42c028`) at 1080p30. The plan's level 4.2 guess is replaced by 4.0, now pinned in `proto::H264_PROFILE_LEVEL_ID` |
| Conformance of encoder output and of what viewers received | `CONFORMANCE OK` on all: no B slices, SPS+PPS before every IDR, IDR every 60 frames |
| Independent decode of received files | `ffmpeg` decodes with 0 errors; decoded frame count equals frames received (359 and 209 in the first run) |
| Late joiner picture | First keyframe 28 ms (carol, 5 s late) and 47 ms (bob) after the client started, because the SFU requests a keyframe when a viewer's video line appears |
| Keyframe requests | A viewer PLI reaches the sharer's encoder, which emits an extra IDR |
| Second member sending video | Ignored: exactly one sharer; the first holds the slot until it leaves or sends no video for 2 s |
| Audio still works with video lines in the offer | Yes (`call-test.sh`: 881 Hz and 440 Hz heard) |
| SFU load, 1 sharer + 3 viewers at 1080p30 (about 12 Mbps out), localhost | 3 to 4% of one core, 12.8 MB resident |
| 3 viewers joining 0.3 s apart | First keyframes at 163 ms, 30 ms and 1115 ms. The last viewer's request fell inside the one-per-second coalescing window and waited for its own retry |

## Decisions the results change
- H.264 level: 4.0 not 4.2 for 1080p30 (VideoToolbox chooses it with the AutoLevel constant). 1080p60 would need 4.2; pinned level in the SDP is `0x42c028` with level asymmetry allowed.
- Source RTP sequence numbers are kept on the viewer side so viewers can NACK and reorder; audio still uses a per-viewer counter.

## Not done or not verified
- **Windows**: no Media Foundation encoder, no Windows build or conformance run. `h264check` is ready for it.
- **Decoder**: viewers dump the stream and `ffmpeg` decodes it. No in-process VideoToolbox decode or rendering yet (step 3/4).
- **Real capture**: frames are a synthetic pattern; real screen content (text, scrolling) will change bitrate and IDR size.
- **Packet loss**: all runs are lossless loopback, so NACK/RTX and keyframe recovery after loss are untested. The Network Link Conditioner test in the plan is not done.
- **Replacing a sharer**: the plan says a second share replaces the first and the first is told to stop. That needs explicit share and stop messages over the presence channel (step 3). Until then the first sharer wins.
- **Late-join worst case**: with the one-per-second PLI limit a late viewer can wait up to about 1 s. An improvement is to fire the suppressed request when the window ends; not done.
- **Rate control**: no peak data-rate limit set on the encoder; IDR bursts at 4 Mbps average are unmeasured over a real link.
- **Latency**: not measured (step 4, needs capture and a display).
