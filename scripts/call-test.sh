#!/bin/sh
# Step 1b gate: start the SFU, join two clients with different tones, check each hears the other.
# Usage: scripts/call-test.sh   (after `cargo build --release -p sfu -p client`)
set -u
cd "$(dirname "$0")/.." || exit 1
BIN=target/release
LOG=target/call-test
mkdir -p "$LOG"
$BIN/sfu --config scripts/test-sfu.toml > "$LOG/sfu.log" 2>&1 &
SFU=$!
sleep 1
$BIN/callcli --name alice --tone 440 --seconds 8 --expect 1 > "$LOG/alice.log" 2>&1 &
A=$!
sleep 1
$BIN/callcli --name bob --tone 880 --seconds 7 --expect 1 > "$LOG/bob.log" 2>&1 &
B=$!
wait $A; RA=$?
wait $B; RB=$?
kill $SFU 2>/dev/null
cat "$LOG/alice.log" "$LOG/bob.log"
echo "exit alice=$RA bob=$RB"
[ $RA -eq 0 ] && [ $RB -eq 0 ]
