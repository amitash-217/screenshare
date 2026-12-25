---
version: 1
slug: "crates-app-src-main-rs"
primary_target: "crates/app/src/main.rs"
related_targets: ["crates/app/src/view.rs","crates/app/src/theme.rs"]
---

# Call and join screens

Scope: the whole desktop app. Mode: Operate. Audience: friends hanging out. The shared screen comes first.
Constraints: name Screen Share; not Discord, neon, corporate meeting tool or plain utility. In full screen, controls appear only with the pointer at the bottom centre.

## Direction contract
THESIS: The share owns the whole window; refuses the sidebar-plus-toolbar meeting layout.
OWN-WORLD: Pure black, media edge to edge, soft bottom scrim, white round glyph buttons, one red for leave and muted. System font.
STORY: Join, see the friend's screen large at once, mute or leave without looking for controls.
FIRST VIEWPORT: Picture contain-fitted to the whole window; names lower left; vertical control rail lower right; channel top left.
FORM: Full Bleed (challenger chosen by the user), seed:50539cb6ff4dcd12
FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
