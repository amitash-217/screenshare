# v3 Stage 8: Intermediate Zoom Out Review

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (v3.3)
Reviewer: egm-zoom-out, with the v3 Stage 5, 6 and 7 reports as input.

## Verdict
Ready to start step 1a, with trims and fixes. The plan is not blocked. Step 1a is a half-day source read with no product code, so it can start now. No code search was possible: the repo has no source, and the `control-server` stub is deleted.

## Earlier findings: fixed
- Network model: one bind address and one advertised address, no mode switch; TLS delegated to a reverse proxy.
- SFU risk: step 1a is front-loaded, with named fallback tiers (re-packetize, then mesh).
- Workspace: reduced to `proto`, `sfu`, `client` and `app`, with capture and codec as `cfg(target_os)` modules.
- Slow viewer: deferred until measured.
- Latency: has a 250 ms floor and a redesign trigger.
- Alternatives section added.

## New or remaining findings

1. **Major. Access control altitude is too low (lines 50-57).** The section reads as a spec: ticket bit length, hex length, the ufrag 4-256 limit, constant-time compare, "lookups use a hash map keyed by ufrag", the 1024-packet queue, 4 pending tickets per member, 32 unauthenticated connections, 10 new connections per minute per IP, 20 STUN per second per IP. Keep the design (per-member token, single-use short-lived ticket as ufrag, address pinning, re-pin only with MESSAGE-INTEGRITY, minimal configurable flood limits). Move the numbers, the hash map and the constant-time note to implementation. The same applies to the numbers in Verification.
2. **Major. Access control has no build step.** Tickets, pinning, flood limits and live-reload kick are the biggest new scope in v3.3. The risk table says "Step 1" for them, the step 1 gate does not list them, and build order item 6 still says "member token admin". If built inside step 1, the gate grows far beyond "does an audio and H.264 call work". Place access control after the 1a/1b gate and before any internet exposure; LAN and WireGuard testing can use tokens only until then. Reconcile "kick" (in v1 Access control) with "member token admin" (step 6).
3. **Major. Unverified assumption inside 1a.** The ticket design needs the SFU to set the session's ICE ufrag and password in its SDP answer, and to pre-filter STUN and check MESSAGE-INTEGRITY before str0m sees the packet. That is custom ICE-lite logic around a sans-IO library and may not fit str0m's ICE handling. The "Conditional on 1a" note covers only forwarding and packetization. Add this to the 1a checklist with a simpler fallback, for example accepting a UDP source only after str0m's own ICE succeeds with the ticket-derived ufrag.
4. **Nit. Build order structure (lines 102-108).** Items 2 and 3 are conditional fallback tiers and 1b is listed after them, which reads as if tiers 2 and 3 run before 1b. Restructure as 1a, then a branch (tier 2 or 3 if 1a fails), then 1b.
5. **Nit. Slow viewer (line 73).** "Defer until measured" is still followed by a designed remedy (shared minimum bitrate, cached keyframe). Keep the PLI-per-viewer logging and the trigger; drop the remedy design until it is needed.
6. **Nit. H.264 rules (lines 77-79).** Level 4.2 and a 4 Mbps default are spike outputs. Capacity uses 6 Mbps in one place and 4 Mbps in another; pick one.
7. **Nit. Echo pass test (line 95).** "Beyond a set threshold" has no threshold. Set it in the spike or say so.
8. **Nit. Risk table.** "Internet exposure" and "STUN or WebSocket flood" overlap; merge them. Keep the glossary since the plan targets a naive reader.

## Minimality verdict
The design is minimal enough for 1a to start. The plan grew by about 60 lines of access-control and keyframe detail; items 1, 2 and 5 are where trimming pays off. Item 3 is the one risk that could force a rewrite of the Access control section after 1a.

Not checked: no str0m API was verified and no code search was possible.
