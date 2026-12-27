---
name: Screen Share
description: A sage desktop call window where the shared screen is the content and everything else floats on it.
colors:
  stage: "#3a4e48"
  panel: "#1f2926"
  raised: "#2c3b36"
  hover: "#52655f"
  line: "#6a7b76"
  text: "#f4f1ee"
  muted-text: "#d6cdc6"
  red: "#c4343a"
  danger: "#ffb2b4"
  warn: "#ffcc78"
  control: "#beb0a7"
  control-ink: "#040303"
typography:
  display:
    fontFamily: "SF Pro, Segoe UI, sans-serif"
    fontSize: "40px"
    fontWeight: 400
  headline:
    fontFamily: "SF Pro, Segoe UI, sans-serif"
    fontSize: "22px"
    fontWeight: 400
  body:
    fontFamily: "SF Pro, Segoe UI, sans-serif"
    fontSize: "14px"
    fontWeight: 400
  label:
    fontFamily: "SF Pro, Segoe UI, sans-serif"
    fontSize: "12px"
    fontWeight: 400
  mono:
    fontFamily: "Hack, monospace"
    fontSize: "12px"
    fontWeight: 400
rounded:
  check: "3px"
  control: "5px"
  alert: "12px"
  sheet: "16px"
  pill: "18px"
  rail: "36px"
  dock: "38px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  join-inset: "48px"
components:
  button-primary:
    backgroundColor: "{colors.control}"
    textColor: "{colors.control-ink}"
    typography: "{typography.body}"
    rounded: "{rounded.pill}"
    height: "40px"
    width: "360px"
  button-round:
    backgroundColor: "{colors.control}"
    textColor: "{colors.control-ink}"
    size: "52px"
  button-round-small:
    backgroundColor: "{colors.control}"
    textColor: "{colors.control-ink}"
    size: "40px"
  button-round-alert:
    backgroundColor: "{colors.control}"
    textColor: "{colors.red}"
    size: "52px"
  button-round-open:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text}"
    size: "40px"
  button-leave:
    backgroundColor: "{colors.red}"
    textColor: "{colors.text}"
    size: "52px"
  input-pill:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.text}"
    typography: "{typography.body}"
    rounded: "{rounded.pill}"
    padding: "8px 16px"
  sheet:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text}"
    rounded: "{rounded.sheet}"
    padding: "16px"
---

# Design System: Screen Share

## Overview

**Creative North Star: "The Picture Owns the Window"**

The shared screen is the content. It is contain-fitted to the whole window on the stage colour, and every control, name and warning floats on top of it. There is no sidebar, no toolbar and no permanent frame. When the pointer rests, the floating layer gets out of the way.

The chrome is quiet and high in contrast: solid light round buttons with dark glyphs, translucent ink trays, white text in the platform's own interface font, and one red. The product must not look like Discord, look flashy or neon, look like a corporate meeting tool, or look like a plain grey utility.

**Key Characteristics:**
- The stage colour behind the media, edge to edge
- Floating controls over a soft bottom scrim
- Light round glyph buttons, one red for leave and muted
- Platform system font at a single weight
- State shown by shape and words as well as colour

## Colors

The palette is #040303, #3a4e48, #6a7b76, #8b9d83 and #beb0a7, with tints of it for fields and text. Controls are the warm light tone with near-black glyphs. Red (alerts) and amber (warnings) are the only colours from outside it.

### Primary
- **Signal Red** (`red`): leaving the channel (filled circle), the muted microphone glyph and the stop-sharing glyph (a darker red on the light button).
- **Readable Red** (`danger`): the lighter red for red text and small glyphs on dark surfaces: form errors, audio failures, muted members in the people list.

### Secondary
- **Warning Amber** (`warn`): transient problems such as a lost connection or a share taken over, always as words.

### Neutral
- **Stage** (`stage`): the window behind the picture.
- **Backdrop** (screens with no picture: join, waiting, nobody sharing): flat shapes in the palette on the stage colour: a disc and ring at the top left, sound rings at the bottom left, two discs at the bottom right, four overlapping dots for the four members at the top right. No gradients or glows. It never sits behind or around a shared picture.
- **Panel** (`panel`): sheets, full-screen alert, and the fill of an open rail button.
- **Raised** (`raised`): text fields, dropdowns and resting egui widgets.
- **Hover** (`hover`): hovered, pressed and open widgets.
- **Line** (`line`): hairlines, checkbox boxes and the selected row in a dropdown.
- **Text** (`text`): primary text, focus rings and the text cursor.
- **Control** (`control`): round buttons and the Join button.
- **Muted Grey** (`muted-text`): field labels, hints, secondary copy and the hovered widget outline.
- **Ink** (`control-ink`): text and glyphs on the light controls.

Translucent ink sits between the picture and floating text: channel chip (alpha 160/255), people card (170), control rail (140), full-screen dock (190), bottom scrim (0 to 220 over 240px).

### Named Rules
**The One Red Rule.** Red means leaving, microphone off, stopping a share, or an error. It is never decoration or branding.

**The Never Colour Alone Rule.** Every coloured state also changes its glyph or says so in words ("muted", "Mic off", a slashed microphone).

## Typography

**Display, Body and Label Font:** the platform interface font, SF Pro on macOS and Segoe UI on Windows, with egui's built-in proportional font for missing glyphs.
**Mono Font:** egui's built-in monospace.

**Character:** native and unadorned. Hierarchy comes from size and from white against muted grey, not from weight.

### Hierarchy
- **Headline** (400, 22px): whose screen is showing, and centred empty states.
- **Body** (400, 14px): text, fields, buttons and the people list.
- **Label** (400, 12px): field labels, detail labels and footnotes, usually muted.
- **Mono** (400, 12px): numeric values in call details only.

Icons are Phosphor Regular, 22px in large round buttons and 18px in small ones.

## Layout

The default window is 1040 by 680, with a minimum of 720 by 600.

**Join screen:** one 360px column centred both ways on the backdrop. It scrolls vertically when it does not fit. With a saved connection it holds the channel, microphone, speaker, Join and an "Advanced settings" link, which opens every setting (server, channel, token, devices, echo cancellation).

**Call screen:** the picture is centred and as large as fits, letterboxed in the stage colour. Floating elements anchor to window edges:
- Channel and connection state: top left, 24px by 16px.
- Sharer title and people: bottom left, 24px.
- Vertical control rail: bottom right, 24px, with 12px between buttons.
- Audio and details sheets: beside the rail, 112px from the right edge.
- Warnings: top centre, 16px down. The microphone key confirmation sits at 64px.

The base item gap is 8px.

**Full screen:** only the picture. A horizontal dock appears bottom centre, 24px up, while the pointer is within a 480 by 120px zone at the bottom centre. Full screen is offered only for watching someone else's share.

## Elevation & Depth

Flat. Depth comes from tonal greys and translucent ink over the picture, not from shadows. The single authored shadow belongs to the full-screen dock, which floats over an unknown picture with no scrim beneath it. egui's default popup shadows are not overridden and are not part of the system.

### Shadow Vocabulary
- **Dock lift** (`0 6px 24px rgba(0,0,0,0.55)`): the full-screen control dock only.

### Motion
State changes and fades take 180ms. Over a picture, the windowed controls fade after 3 seconds without pointer movement; they stay while the pointer is near the right or bottom edge, a panel is open, a control has keyboard focus or Tab is held. Warnings never fade. In full screen an idle pointer is hidden after 2 seconds when the dock is away. Notices clear after 8 seconds and the microphone confirmation after 2.

## Shapes

Round things float; fields are pills. Call controls are circles. The rail and dock are capsules around them. Join-screen fields, dropdowns and the Join button are pills (18px). Sheets and floating text blocks have 16px corners, the full-screen alert 12px, default widgets 5px, and checkboxes 3px so they do not read as radio dots among the pills. Outlines are 1px; focus and open-state rings are 2px white.

## Components

### Buttons
- **Round control:** a 52px light circle with a dark 22px glyph. Audio devices and call details are 40px with an 18px glyph, because they are used rarely.
- **Hover / Focus:** a 2px white ring 3px outside the circle. Every round button has a tooltip and the same screen reader name, including the keyboard shortcut where one exists.
- **Alert state:** muted and stop-sharing keep the light circle and turn the glyph red, with a different glyph.
- **Open state:** while its sheet is open, a rail button inverts to a panel fill, white glyph and 2px white outline.
- **Leave:** a solid red circle with a white glyph, always last.
- **Primary (Join):** a full-width light pill, 40px high, dark text. Disabled until the server, channel and token are filled in.

### Inputs / Fields
- **Style:** raised grey fill with no resting outline, muted 12px label above, pill shape on the join screen with 16px by 8px padding.
- **Focus / Hover:** egui widget strokes, 1px muted grey on hover and white when active.
- **Error:** readable red text above the Join button.

### Cards / Containers
- **Sheet:** panel fill, 16px corners, 16px padding, no border or shadow. Used for device choice, call details, warnings and the microphone confirmation. Escape or a click outside closes the device and details sheets.
- **People card:** translucent ink, 16px corners, 12px padding, 4px row gap. A headline naming the sharer, then one row per member with microphone glyph, name and state in words.
- **Channel chip:** translucent ink, 16px corners, 12px by 4px padding.

### Navigation
There is none. The app has two screens, join and call, and Leave returns to join.

### Control Rail and Dock (signature)
The same mute, share and full-screen buttons in two arrangements: a vertical capsule at the lower right in the window (8px padding, 36px corners) and a horizontal capsule at the bottom centre in full screen (12px padding, 38px corners).

## Do's and Don'ts

### Do:
- **Do** give the picture the whole window and float controls on it.
- **Do** put text that sits over the picture on a translucent ink or panel surface.
- **Do** make call actions light circles with a tooltip and screen reader name.
- **Do** pair every coloured state with a glyph change or words.
- **Do** keep warnings and errors visible when the controls are hidden.
- **Do** use the platform interface font.

### Don't:
- **Don't** add a sidebar or a toolbar that takes space from the picture.
- **Don't** make it look like Discord, flashy or neon, a corporate meeting tool, or a plain grey utility.
- **Don't** add a second accent colour or use red for decoration.
- **Don't** show state by colour alone.
- **Don't** add shadows to surfaces other than the full-screen dock.
