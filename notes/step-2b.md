# Step 2b: access control (macOS, localhost)

Date: 2026-12-24. Windows not involved; the SFU code is platform-independent but only ran on macOS.

## What changed
- `crates/sfu` is now a library (`sfu::start`) plus a thin binary. Run it with `sfu --config sfu.toml`; `sfu --gen-token` prints a random 256-bit token. The old `--bind/--advertise/--http` flags are gone; everything is in the config file (`deploy/sfu.example.toml`, `scripts/test-sfu.toml`).
- Config (TOML): `[server]` addresses, `[limits]`, `[[channel]]`, `[[member]] name + token`. Tokens must be at least 24 characters and unique; the member name is the display name. Debug output never prints tokens. A warning is logged if the file is readable by other users.
- Join message now carries a token instead of a name (`proto` changed; `callcli` uses `--token`, default `<name>-token-0123456789abcdef`).
- Flow: WebSocket opens (per-IP rate limit, cap on unauthenticated connections, 64 KiB message limit) -> Join and Offer within 5 s -> token compared against every member in constant time -> channel must be in the config -> ticket issued (the random ICE ufrag, valid 30 s, at most 4 unused per member) -> answer.
- UDP: a source the SFU has not pinned is rate-limited per IP, must be a STUN check whose ufrag belongs to a live ticket, and is pinned only if the session's ICE state machine accepts it, which verifies MESSAGE-INTEGRITY with the session's ICE password (checked with a hand-built STUN packet signed by the right and a wrong password). After that, packets from the pinned address go straight to the channel.
- Re-pin: a STUN check from a new address with valid MESSAGE-INTEGRITY moves the session; anything else from a new address is dropped.
- Expiry: an unused ticket closes the session after `ticket_seconds` with "join ticket expired".
- Kick: the SFU polls the config file once a second. A parse error keeps the old config. If a member is removed, or its token changes, or its channel is removed, that session closes with an error message within about 2 s. Others stay connected.
- Same member joining a channel again replaces the older session (so a crashed client can return without waiting for the 10 s liveness timeout).

## Tests (`cargo test -p sfu`, 14 integration + 6 unit, run 3 times, stable)
No token / wrong token / near-miss tokens / unknown channel; valid join pins; UDP junk and unknown ufrags ignored; STUN with a live ufrag and a wrong-password MESSAGE-INTEGRITY refused and does not burn the ticket; the same packet signed with the real password is answered and pins (positive control); ticket expiry; a second address cannot take over a pinned session; a real client that changes source port is re-pinned; UDP flood is rate-limited (300 sent, at least 200 limited); WebSocket per-IP rate limit; unauthenticated cap and handshake timeout; pending-ticket cap; rejoin replaces; broken config ignored; removing a token kicks within 5 s while the other member stays; the removed token no longer joins.
Mutation check: replacing the integrity check with "accept" makes the bad-integrity, pinned-session and kick tests fail, so they test that check.
`scripts/call-test.sh` and `scripts/video-test.sh` still pass with tokens.

## Differences from the plan, and gaps
- **Queue overflow drops the newest packet, not the oldest.** A tokio bounded channel cannot drop from the front; the plan said oldest first. Handshake packets (STUN) share the queue and can be dropped under flood; the per-IP STUN limit reduces that but a spread-out flood from many IPs can still fill a channel queue.
- **Per-IP limits use the TCP peer address**, or the last `X-Forwarded-For` entry if `trust_forwarded_for` is true. Behind a proxy without that setting every client looks like one IP. UDP limits are per source IP, which UDP spoofing can evade for unpinned sources (a spoofed source gets no reply, but it can still use up the queue).
- **Replay of a ufrag** from another address does nothing without the ICE password, but ufrag and password both travel over the WebSocket: over plain `ws://` on a LAN or WireGuard they are readable by anyone on the path. Use the reverse proxy's `wss://` on the internet.
- **Tokens are plaintext in the config** (plan decision) and stay in SFU memory for live sessions.
- **Token compare** is constant time against each configured token; the per-IP connection limit is the brake on guessing. Failed attempts are counted but not logged per IP.
- **Presence** (who is in the channel) and replacing a sharer are still step 3.
- Not tested: behavior with a real reverse proxy, Windows, and many channels under load.
- Reload applies `ticket_seconds`, `handshake_seconds` and the pending cap live; queue size, unauthenticated cap and the two IP rates need a restart. `[server]` changes need a restart and are silently ignored on reload.
