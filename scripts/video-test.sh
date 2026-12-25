#!/bin/sh
# Step 2/3 gate (macOS: needs VideoToolbox). One sharer, an early viewer, a viewer who joins 5 s late, and a
# second member who sends video without taking the share slot (must be ignored). Checks per viewer: conformance of the received
# stream, a clean decode with ffmpeg (if installed), and a keyframe within 2 s of joining.
# Usage: scripts/video-test.sh   (after `cargo build --release`)
set -u
cd "$(dirname "$0")/.." || exit 1
BIN=target/release
LOG=target/video-test
mkdir -p "$LOG"
rm -f "$LOG"/*.h264
$BIN/sfu --config scripts/test-sfu.toml > "$LOG/sfu.log" 2>&1 &
SFU=$!
sleep 1
$BIN/callcli --name alice --tone 0 --video --seconds 18 > "$LOG/alice.log" 2>&1 &
A=$!
sleep 0.5
$BIN/callcli --name bob --tone 0 --seconds 16 --video-out "$LOG/bob.h264" > "$LOG/bob.log" 2>&1 &
B=$!
sleep 1
$BIN/callcli --name erin --tone 0 --video --no-share-msg --seconds 3 > "$LOG/erin.log" 2>&1 &
E=$!
sleep 4
$BIN/callcli --name carol --tone 0 --seconds 8 --video-out "$LOG/carol.h264" > "$LOG/carol.log" 2>&1 &
C=$!
sleep 1
# dave takes the share slot at about t=7 s: alice is replaced, viewers must see one clean stream.
$BIN/callcli --name dave --tone 0 --video --seconds 9 > "$LOG/dave.log" 2>&1 &
D=$!
wait $A $B $E $C $D
kill $SFU 2>/dev/null
FAIL=0
for v in bob carol; do
  echo "== $v"
  grep "video recv" "$LOG/$v.log"
  $BIN/h264check "$LOG/$v.h264" --max-idr-gap-frames 61 || FAIL=1
  if command -v ffmpeg >/dev/null; then
    ERR=$(ffmpeg -v error -i "$LOG/$v.h264" -f null - 2>&1 | wc -l | tr -d ' ')
    echo "ffmpeg decode errors: $ERR"
    [ "$ERR" = "0" ] || FAIL=1
  fi
  MS=$(sed -n 's/.*first_key_at=Some(\([0-9]*\))ms.*/\1/p' "$LOG/$v.log")
  echo "first keyframe after $MS ms"
  [ -n "$MS" ] && [ "$MS" -lt 2000 ] || FAIL=1
done
grep -E "is now sharing|stopped sharing" "$LOG/sfu.log" | sed 's/\x1b\[[0-9;]*m//g'
[ "$(grep -c 'is now sharing' "$LOG/sfu.log")" = "2" ] || { echo "expected two takeovers (alice, then dave); erin never announced"; FAIL=1; }
[ $FAIL -eq 0 ] && echo "VIDEO TEST PASS" || echo "VIDEO TEST FAIL"
exit $FAIL
