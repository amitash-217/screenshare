# Stage 7: Critic Review (round 1)

Target: `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (lines 1-75)
Reviewers (all completed): egm-design, egm-structural, egm-style. Standard: feature-spec-standard.md (design, structural). No extra context files.
Verdict: **fail** on the standard. 2 Blockers, 11 Major.

Ids: D = design, S = structural, T = style (stable ids `<reviewer>-1-<n>`).

## Blockers

1. **No Alternatives Considered section** (D-1-1, S-1-1; lines 3-13). The rejections of webrtc-rs, str0m, webrtc-audio-processing and hwcodec are research notes, not an evaluation. "User-approved" (line 13) is not a technical rationale. Missing alternatives: LiveKit Cloud vs self-host; mediasoup, Janus, ion-sfu; P2P mesh for small channels; a Tauri/Electron client using browser WebRTC (the cheaper cross-platform path, and the plan never says why native egui); axum control server vs LiveKit's own room/permission model; the egui UI and SQLite store.
2. **No Problem Statement** (S-1-2; lines 3-5). Line 4 mixes problem, scope and non-features. It does not say why not use Discord itself.

## Major

3. **No Goals & Non-Goals section** (S-1-3, D-1-3). Non-goals are scattered ("No text chat, no accounts", "Not researched"). "Many people per channel" has no number. Needed: participants per channel, simultaneous shares, supported OSes.
4. **Rejection rationales unsourced** (D-1-2, T-1-1, T-1-4, S-1-8). Issues #836/#840, "Aug 2026", "Via LA terms changed 2026", "no TURN", "not production-grade", "no H.264 hardware encode on macOS" have no link or quote. "Validated against primary sources" lists no sources. Subjective words ("risky", "better") need a named missing capability instead.
5. **Capacity and cost not modeled** (D-1-4). "Capacity numbers" are listed as not researched. At 3-6 Mbps per share the SFU egress grows about N×(N-1) when everyone shares. No single-node CPU/NIC limit, TURN relay cost, hosting cost or max participants per channel.
6. **Risks have no mitigations** (S-1-4, D-1-6). Entries are open items with no owner, fallback or date. Absent failure modes: control-server or LiveKit outage, WebSocket drop, token expiry mid-call (10 min TTL, reconnect deferred to step 6). H.264 licensing could block shipping. Latency target has no fallback if missed. libwebrtc build size and supply chain are not assessed.
7. **Security gaps** (D-1-5). Webhook authentication, ordering, loss and reconciliation are unaddressed, so a missed leave leaves a ghost participant. Single control-server process with SQLite has no backup or restore plan. Member token storage and expiry are unstated. A lost owner token orphans the server. Rate limits cover only invite lookup, not server creation, join or token minting. Display names can impersonate.
8. **API and data model underspecified** (D-1-7, S-1-10). No auth matrix (who creates channels, how `/ws` authenticates). "Any member can share" (line 71) vs owner-only controls. No SQLite schema, migration plan or limits. The invite/security policy is one dense bullet (line 44).
9. **Build order delays Windows risk** (D-1-8). Windows is step 5, so libwebrtc and capture risks surface late. The step 2 mouth-to-ear test runs on one machine or LAN and cannot validate a WAN target.
10. **Architecture lacks data flow** (S-1-5). No flow for presence, token refresh or webhook ingestion; webhooks are absent from the diagram. "Architecture" and "Workspace" are not signposted to each other.
11. **Implementation sections dominate** (S-1-6). Build order and Verification are implementation-plan sections that outweigh the missing required spec sections.
12. **Latency target vague** (T-1-2; D-1-9 nit). Two "~150 ms" figures with no percentile, network profile or WAN definition. Give one number, p50 or p95, and test conditions.
13. **Line 47 mixes recommendation, range and to-do** (T-1-3). "Prefer", `max_bitrate` ~3-6 Mbps and the toggle sit in one sentence; the Windows encode fallback duplicates line 63.

## Nits

- Title and metadata: H1 is a descriptive sentence; no status/author/date (S-1-7).
- Line 13: "Trade-off accepted" should name the cost (T-1-5). Line 4: marketing-style comparison and unquantified "many people" (T-1-6).
- Lines 47-48: "weak subscribers" and "Latest-frame-wins" need plain wording (T-1-7). Line 63: "not documented" needs scope (T-1-8).
- Line 67: "Opus/cpal (now moot)" is a leftover of the old plan; drop (T-1-9). Line 66: TURN decision belongs in build step 7 (T-1-10).
- Lines 5, 36: history ("earlier plan", "existing signal-server") is invisible to a new reader; summarize or drop (T-1-11). Line 36 also leaves "delete or adapt" undecided and belongs in Build order (S-1-9, D-1-9).
- Line 49: "avoid per-frame CPU texture upload" has no measurement (D-1-9).

## Not checked by reviewers
External claims (LiveKit, webrtc-rs, str0m, Via LA, dated events) were not verified; style and structural reviewers audited wording and layout only.

## Cross-stage note
These findings overlap the Stage 5 and Stage 6 reports (presence design, codec decision gate, kick/auth model, signal-server description). Fixing them once closes several findings across `zoom_out_report.md`, `comprehension_report.md` and this report.
