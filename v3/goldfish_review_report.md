# Goldfish Annotated Review Report

**Target:** `/Users/amitash/.claude/plans/build-a-screen-share-abundant-sky-of-763d9804-a168-46df-a22e-27b5527f3e59.md` (full file, v3.3)
**Source:** `v3/intermediate_zoom_out_report.md` (Stage 8, egm-zoom-out). Status: resolved (auto accept; 8 PROPOSE FIX applied to the plan, now v3.4).

## Prioritized Findings & AI Suggestions

### [Issue 1] [`egm-zoom-out`] - Severity: Major
*   **Affected Scope:** Proposed architecture, "Access control" and "Verification"
*   **Discrepancy Description:** The access-control section reads as a spec: ticket bit length, hex length, ufrag limit, hash map, queue size, per-member and per-IP numbers.
*   **Rationale:** Implementation detail at design altitude; the design (token, single-use ticket as ufrag, pinning, MESSAGE-INTEGRITY re-pin, configurable flood limits) gets buried.
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid. The numbers are initial defaults chosen without measurement.
*   ***Proposed Edit:***
    *   Location: "Access control" bullets on tickets and flood limits; "Verification" access tests.
    *   Change: Keep the design statements. Replace the numbers with "limits on queue size, pending tickets, unauthenticated connections and STUN rate, set in config; defaults chosen at implementation". Drop the hash map and constant-time notes (token compare stays as "compared in constant time" once). In Verification, drop the explicit values.

### [Issue 2] [`egm-zoom-out`] - Severity: Major
*   **Affected Scope:** Build order, Risks table
*   **Discrepancy Description:** Access control has no build step; the risk table says "Step 1"; step 6 still says "member token admin".
*   **Rationale:** Putting tickets, pinning, flood limits and live-reload kick inside the step 1 gate bloats a gate meant to answer "does an audio and H.264 call work".
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid; the plan has the gap.
*   ***Proposed Edit:***
    *   Location: Build order; Risks rows "Internet exposure", "STUN or WebSocket flood".
    *   Change: Add a step "2b. Access control: tokens, ticket, pinning, flood limits, live-reload kick; required before any internet exposure; LAN and WireGuard testing uses tokens only until then". Change step 6 to "reconnect, packaging". Point the two risk rows at step 2b and merge them into one row (also resolves Issue 8).

### [Issue 3] [`egm-zoom-out`] - Severity: Major
*   **Affected Scope:** Build order step 1a; "Conditional on 1a" note
*   **Discrepancy Description:** The ticket design needs the SFU to set the session's ICE ufrag and password, and to pre-filter STUN and check MESSAGE-INTEGRITY before str0m sees the packet. That may not fit str0m's ICE handling; the "Conditional on 1a" note covers only forwarding and packetization.
*   **Rationale:** If it fails, the Access control section is rewritten after 1a.
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid; this is the largest remaining unverified assumption.
*   ***Proposed Edit:***
    *   Location: step 1a checklist; "SFU data path" conditional note.
    *   Change: Add to 1a: "confirm str0m lets the caller set the local ICE ufrag and password and exposes STUN checks so the SFU can verify the ticket". Add the fallback: "if not, accept a UDP source only after str0m's own ICE succeeds with the ticket-derived ufrag, and drop any unknown source that does not complete ICE within a short time". Extend the conditional note to cover this.

### [Issue 4] [`egm-zoom-out`] - Severity: Nit
*   **Affected Scope:** Build order step 1
*   **Discrepancy Description:** Fallback tiers 2 and 3 are listed before 1b, which reads as if they run first.
*   ***AI Suggestion:*** PROPOSE FIX (the fix is worth it; ordering affects a reader)
*   ***Justification:*** Valid.
*   ***Proposed Edit:***
    *   Location: step 1.
    *   Change: Order as 1a; "if 1a fails: tier 2, then tier 3"; 1b.

### [Issue 5] [`egm-zoom-out`] - Severity: Nit
*   **Affected Scope:** "Media and presence", slow-viewer bullet
*   **Discrepancy Description:** The plan defers slow-viewer handling but still designs the remedy (shared minimum bitrate, cached keyframe).
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid; keep logging and trigger, drop the remedy.
*   ***Proposed Edit:***
    *   Location: slow-viewer bullet and its risk-table row.
    *   Change: "v1 does no per-subscriber adaptation. Log PLIs per viewer; above 6 per minute from one viewer, design a remedy." Drop the remedy description from both places.

### [Issue 6] [`egm-zoom-out`] - Severity: Nit
*   **Affected Scope:** "H.264 rules"; "Capacity"
*   **Discrepancy Description:** Level 4.2 and 4 Mbps are spike outputs; capacity text uses 6 Mbps while the encoder default says 4 Mbps.
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid inconsistency.
*   ***Proposed Edit:***
    *   Location: H.264 rules and Capacity bullets.
    *   Change: Label level and bitrate as "initial values, confirmed in 1a and step 2". Capacity: use 4 Mbps (3 viewers x 4 Mbps = 12 Mbps out).

### [Issue 7] [`egm-zoom-out`] - Severity: Nit
*   **Affected Scope:** Client details, Echo cancellation
*   **Discrepancy Description:** The pass test says "beyond a set threshold" but defines none.
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid; the threshold cannot be chosen without measurement.
*   ***Proposed Edit:***
    *   Location: Echo cancellation bullet and Verification echo bullet.
    *   Change: "threshold set in the spike from a measured baseline without cancellation (target: at least 20 dB of echo reduction, to be confirmed)".

### [Issue 8] [`egm-zoom-out`] - Severity: Nit
*   **Affected Scope:** Risks table
*   **Discrepancy Description:** "Internet exposure" and "STUN or WebSocket flood" rows overlap.
*   ***AI Suggestion:*** PROPOSE FIX
*   ***Justification:*** Valid; merged with Issue 2's edit.
*   ***Proposed Edit:***
    *   Location: Risks table.
    *   Change: One row "Internet exposure and floods", mitigation "tokens, single-use ticket with MESSAGE-INTEGRITY, flood limits, TLS by reverse proxy", decision point step 2b.

## Summary
8 findings: 8 PROPOSE FIX, 0 CONTEST, 0 ESCALATE, 0 DECLINE. The glossary stays (reviewer agrees).
