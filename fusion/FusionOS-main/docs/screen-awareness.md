# Phase 5 Specification — Screen Awareness

## Goal and boundary

The assistant should see and understand the user's screen in the manner of
Gemini on Pixel. The screen is a second frame source next to the camera and
shares the same Live Vision pipeline.

This document is a specification only. The model-stack commit does not
implement capture, UI-tree export, secure surfaces, compositor changes,
input changes, indicators, model calls, or networking.

## UI tree: primary context

The foreground application exposes:

```text
ui_tree::snapshot(app_id) -> Vec<UiNode>
```

Each `UiNode` contains:

- `role`: button, text, image, input, list, card, or another semantic role.
- `text`: visible or accessibility text.
- `bounds`: the node's screen rectangle.
- `state`: enabled, selected, and focused state.
- `children`: nested semantic nodes.

The UI tree is the primary source because it is exact, inexpensive, and
text-only. Models receive pixels only when the question cannot be answered
from the tree.

## Screen capture: secondary context

The capture contract is:

```text
screen::capture(region: Option<Rect>, max_side: u32) -> Frame
```

Capture is downscaled, with a default `max_side` of 1024. An optional region
supports a future circle-to-select gesture. Capture does not imply persistent
storage or permission to send pixels off device.

## Secure surfaces

Compositor surfaces gain a `secure` flag for password fields, banking apps,
and any other content marked secure.

- `capture()` fully blacks out every secure surface.
- `snapshot()` omits every secure surface and its subtree.
- There are no exceptions for local models, cloud models, diagnostics, or
  tests using production policy.

## Agent contract

```text
read_screen() -> ScreenContext { app_id, ui_tree, frame }
```

A screen read is triggered only by an explicit long-press on power or an
explicit voice request about the screen.

Gemma 4 E4B answers simple screen questions locally: explain this, translate
this, or provide a short summary. Complex questions go to DeepSeek V4.1 Flash
1017 with the same `ScreenContext`. The UI tree is consulted first; the frame
is included for a model only when the question needs pixels.

Until Phase 5, the typed tool declaration remains not yet available and
returns `not_implemented`. It is excluded from the executable wire-tool list.

## Reuse of existing paths

`read_screen()` must integrate with the existing `agent::perception` module
and the Track B `ScreenVision` payload instead of creating a parallel path.
The future implementation reuses the established perception, request,
validation, and egress-indicator flow rather than adding a second capture or
off-device channel.

Any ScreenContext sent to DeepSeek goes through agent::egress. The existing
egress indicator is the signal that data is leaving the device. The on-screen
edge glow (the screen is being read) is a separate signal; both may be visible
at the same time.

## Privacy

- The screen is read only after an explicit user request.
- A visible glow or indicator remains on the screen edge for the entire read
  or stream and disappears when it ends.
- Nothing is persisted.
- Cloud sending follows the user's consent setting and GDPR requirements.
- Secure content remains unavailable even after consent.

## Phase 5 QEMU acceptance tests

Models are stubbed for these tests:

1. `read_screen()` on Maps returns a UI tree containing the route card and
   its text.
2. A secure surface is fully black in `capture()` and absent from
   `snapshot()`.
3. The edge indicator is visible during `read_screen()` and gone afterward.
4. A stubbed simple screen request routes to the local assistant.
5. A stubbed complex screen request routes to the main brain with the same
   `ScreenContext` attached.
