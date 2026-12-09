# Future-Phase Specification — Telemetry

## Status and ownership

Telemetry is a future phase scheduled by the DeepSeek PM role. This document
covers DETECT + REPORT + TRIAGE; `docs/self-improvement.md` covers FIX + SHIP.
This document does not implement detectors, screenshots, UI-tree capture,
event classification, upload, networking, rollout control, or persistent
logging.

## Plain-code detectors

Deterministic detectors are always on. Gemma is not used to decide whether an
event is a problem.

- **Crashes:** the panic handler produces a dump, the last 30 seconds from a
  log ring buffer, and the last frames.
- **Freezes:** a UI-thread heartbeat reports a stall after a 2-second timeout.
- **Lag:** compositor input-to-first-frame latency over 100 ms is recorded.
- **Jitter and jank:** missed frame deadlines and frame-time variance during
  scrolling or animation are recorded.
- **Visual glitches:** blank frames, flicker, drawing outside bounds, and
  broken transforms are detected.
- **Resources:** memory leaks plus battery and thermal state are attributed
  per process.
- **User signals:** repeated taps with no UI change, force-closes, immediately
  leaving a screen, and shake-to-report are recorded.

## Gemma's limited role

Gemma 4 E4B only describes events that the deterministic detectors already
found. It may classify from a screenshot and UI tree, write a one-line
summary, and transcribe a shake-to-report voice note. It never decides that
an event occurred or whether it represents a problem.

This description path reuses `screen::capture()` and `ui_tree::snapshot()`
from `docs/screen-awareness.md`, including their secure-surface policy.

Future work only: when telemetry is implemented, a `RequestKind` for
describing detected events is added and routed to the `LocalAssistant`. This
does not add a model role or change Gemma's limited decision boundary.

## Signatures and duplicate grouping

Every report carries the OS build ID. Every event receives a signature:
either a hash of its trace or the tuple of component, screen, and event type.
Duplicates are grouped on device with a count.

Every occurrence is counted and reported. Full detail is uploaded only for
the first N occurrences per signature per day; subsequent occurrences carry
counts rather than full detail. Crashes and freezes upload immediately. Other
events are batched until the device is on Wi-Fi and charging.

Uploads go through the existing egress gate (`agent::egress`) and its
indicator, like every other off-device payload.

## Privacy

Private content and secure surfaces are redacted on device. Screenshot
reporting is opt-in under GDPR. Counts without screen content are enabled by
default with a visible notice. No secure-surface exception is permitted.

## HQ analysis

DeepSeek merges signatures from all devices, ranks them by frequency times
severity, links each signature to the OS build, and writes reproduction steps.
The HQ triage output—ranked signatures plus reproduction steps—feeds
`docs/self-improvement.md`.

Rollout, halt and signing: see docs/self-improvement.md.
