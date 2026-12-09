# fusionOS UI Design — the load-bearing document

This document is FINAL. Every UI/UX choice in the substrate (Part 6) and in
native apps (Part 7+) must justify itself against one of the four principles
in §1. When this document and convenience conflict, this document wins.

## §0 — One-sentence brief

"iOS's calm, with HarmonyOS's pulse, ColorOS's polish, and HyperOS's depth —
in that order of priority."

Ranking (tiebreakers, highest first):

1. **iOS (primary)** — clarity, restraint, one clear action per screen.
2. **HarmonyOS (secondary)** — motion with meaning, continuity, "alive" feel.
3. **ColorOS (tertiary)** — typography confidence, color, detail polish.
4. **HyperOS (quaternary)** — feature density, tamed. Power lives one layer down.

When two systems conflict, the higher-ranked one wins by default. The
lower-ranked one wins only where it doesn't cost the higher-ranked principle.

## §1 — Four principles (every choice justifies against one)

1. **Clarity before liveliness.** Every animation serves comprehension or
   feedback. If removing it wouldn't make the interaction harder to
   understand, remove it. (iOS)
2. **The OS breathes.** Elements don't appear — they *become*. Motion has
   physics (spring, not linear) and direction (in from where it came).
   (HarmonyOS)
3. **Craft is visible in the details.** Kerning, icon grid, easing curves,
   corner radii — the things users can't name but feel. (ColorOS)
4. **Depth on demand.** Primary flow is shallow; power lives one layer down,
   never in the user's face. (HyperOS, *because* it's last)

### §1a — Four additional design rules (framework-agnostic)

- **Interruptibility:** every gesture-driven animation is interruptible and
  inherits the pointer velocity at the moment of release. `spring_solve` is
  always called with the current velocity, never 0.
- **Restraint over spectacle:** a visual effect that only impresses and
  doesn't serve hierarchy is removed.
- **Real state:** no UI shows "success" before the kernel has confirmed the
  result. Every success-state waits for the real return value.
- **Direct manipulation:** 1:1 tracking during drag; no snap-to-center on
  grab; no animation that only begins at release.

## §2 — Visual language

- **Color:** semantic tokens only (`bg`, `bg-elevated`, `surface`,
  `surface-raised`, `text-primary`, `text-secondary`, `text-tertiary`,
  `accent`, `accent-contrast`, `border`, `error`, `warning`, `success`,
  `info`). Dark default, light theme in v1 (switchable at runtime). One
  accent hue (coral default; blue and green variants in settings).
  4 neutrals, 4 semantic states. WCAG AA contrast.
- **Type:** two families (humanist sans for UI, monospace for terminal).
  Six stops: 12/14/16/20/28/40 px. Weight: regular + medium only. No bold.
  Line height 1.4× body, 1.2× headings.
- **Space:** 4 px base unit; 4/8/12/16/24/32/48 rhythm. Phone padding: 16 px
  sides, 12 px between list items. Spacious primary flow, dense power panels.
- **Motion:** spring physics, 180–320 ms, critically damped by default.
  Nothing under 100 ms or over 400 ms. Shared-element transitions. Respect
  reduced-motion (snap, don't animate).
- **Shape:** one corner radius (12 px small, 24 px cards/panels). Squircles
  if the substrate can; rounded rects otherwise.

## §3 — Interaction model (smartphone-first)

- Touch primary. Tap, long-press, swipe (all directions), pinch, multi-finger
  (3-finger swipe = overview).
- Keyboard optional (on-screen keyboard when a text field is focused).
- Pointer (mouse/trackpad, DeX-style) optional: no persistent pointer;
  appears on move, hides after 2 s of stillness. Text caret always visible
  in the focused field.
- Boot → home grid (page dots, dock of 4 favorites).
- Swipe down from any screen → command palette / search.
- Swipe up from bottom edge → overview (live thumbnails).
- Swipe right from left edge → back (spatial, not stack — returns to the
  exact previous visual state).
- 3-finger swipe left/right → previous/next app.
- **Window model:** fullscreen (default) + split (2-way, 50/50 or 30/70) +
  floating (scoped: only apps marked FLOATABLE — Calculator, Notes, System
  Monitor, Video — can float; drag, resize, snap-to-corner, swipe-down to
  close).
- Feedback: < 100 ms for every action. Errors inline on the causing screen,
  never modal. Skeleton > 300 ms, never spinner for faster.

## §4 — Native apps

v1 apps (Part 7): Settings, Notes, Calculator, Clock, Terminal.
Staged for Part 7+: Maps, Compass, Messages, Phone, Camera, Gallery, Files.
The substrate must make adding any of these a matter of new app code, not
substrate changes — that is the Part 6 acceptance test.

## §5 — Hero shot

Overview screen, live thumbnails of three running apps, dock visible at the
bottom, command palette peeking in from the top edge. Dark theme, warm coral
accent, one app mid-transition. This is the README frame.

## §6 — Non-goals for v1

- No floating windows for general apps (only the FLOATABLE set).
- No multi-monitor, no external display.
- No notifications framework.
- No app store, no third-party app install, no package manager.
- No network stack dependency in any v1 app.
- No internationalization (English only).
- No accessibility beyond reduced-motion + contrast.
- No per-app light/dark — the OS controls it.

## §7 — Substrate implications (what Part 6 must provide)

Derived from §2–§4:

- Semantic color tokens + two themes + runtime switch.
- Two fonts, six sizes, regular + medium, line heights.
- A frame clock (60 Hz target) + delta-time + spring evaluator + one-shot
  timer (0 Hz idle).
- An input layer: touch, multi-touch, pointer (with idle-hide), keyboard.
- A compositor: fullscreen / split / floating modes, z-order, focus,
  transitions (shared-element), overview with live thumbnails, damage
  tracking.
- A gesture router: edge swipes, multi-finger, long-press, pinch.
- Drawing primitives: fill rect, stroke rect, rounded rect, text run, line,
  image blit, clip. **No widgets.**
- App lifecycle: launch, focus, background, kill.
- A settings store (theme, accent, motion, sound) read by OS and apps.

## §8 — Performance and stability budgets (hard CI gates)

| Metric | Budget | Enforcement |
|---|---|---|
| Idle CPU (home, no animation) | < 1% of one core | CI gate (deterministic) |
| Frame budget (active) | < 16.6 ms; no frame > 33 ms | Log only (QEMU timing noisy) |
| Idle RAM (kernel + substrate) | < 24 MB | CI gate |
| Per-app RAM (baseline) | < 2 MB | Log |
| Boot time (GRUB → home grid) | < 3 s | Log |
| Allocations per frame (steady) | 0 | CI gate |
| Worst-case frame (overview, 3 apps) | < 33 ms | Log |

Rationale: enforce deterministic gates; log timing-sensitive ones because
QEMU/CI scheduling noise would make them flaky.

## §9 — Recovery model (the "shouldn't crash" contract)

| Fault class | Response |
|---|---|
| User app #PF, #GP, invalid syscall | Kill app, log, continue |
| User app hangs (> 5 s no yield) | Preempt, kill, continue |
| Kernel task panic (non-critical) | Kill task, log, continue |
| Kernel task double fault, kernel #GP | Halt + red screen (unchanged) |
| Compositor frame timeout (> 2 frames) | Skip frame, log, continue |
| OOM in app | Kill app, log, continue |
| OOM in kernel | Halt + red screen (unchanged) |

No user-triggered path can panic the kernel. Every input handler, syscall,
and gesture router entry returns Result; Err is logged and swallowed. The
compositor cannot be wedged by a slow app (per-app compose time cap).

## §2a — Agent-first interaction model

The home screen is a conversation. The agent is the OS's primary surface,
not an app.

- Boot lands on: a greeting, a prompt field, a row of suggestions, a row of
  app icons (escape hatch), and the agent orb (top-right).
- The prompt field accepts text (voice in Part 9+). The agent parses intent
  and calls tools.
- The agent's response appears in the conversation, above the prompt field.
- The app row is the escape hatch (direct access).
- The agent orb is always visible; tap = focus prompt; long-press = options.
- Every app can hand off to the agent ("Summarize," "Explain," "Translate").
- The agent's presence is a layer, not a modal popup.
- When a tool call opens an app, the app slides in and the agent fades to
  the orb (the conversation is preserved; swipe back to return).
- The home grid (app icons) exists but is secondary — accessible via a
  swipe-up from the app row, or a tap on the "apps" button next to the
  prompt field.

## §2b — The five tools (v1)

- `open_app(name: str) -> Result` — opens an app by name.
- `set_theme(theme: Dark | Light) -> Result` — sets the theme.
- `set_accent(accent: Coral | Blue | Green) -> Result` — sets the accent.
- `note(text: str) -> Result` — creates a note (writes to Notes app storage).
- `search(query: str) -> Result` — searches installed apps, notes, and
  (in Part 8+) files.

The agent's intent parser (rule-based for v1) matches keywords/phrases to
these five tools. No LLM in Part 7. The model swap happens in Part 9.5
(cloud) and Part 11+ (on-device).

## §2c — App row, palette, overview

- App row: 5 icons (Settings, Notes, Calculator, Clock, Terminal) + the
  "apps" button (opens the full grid, which lists all registered apps).
- Palette: swipe-down from the top edge. Search field with coral caret,
  results below (apps + notes + files), live-updating.
- Overview: swipe-up from the bottom edge. Live thumbnails of running apps,
  swipe to kill, tap to focus.

## §7.11 — Acceptance gates: status (all 14 green, run #100+)

| # | Gate | Proving test(s) |
|---|------|-----------------|
| 1 | make test + make test-fb green | the CI runs themselves |
| 2 | Home shows greeting, prompt, suggestions, app row, orb | `home: renders greeting, orb, prompt, suggestions, app row` |
| 3 | "make it dark" changes theme, narrates, repaints | `agent ui: submit runs the tool and records the exchange`; `agent: execute SetTheme updates the settings store`; `home: conversation persists across theme switches; orb follows` |
| 4 | "open settings" launches Settings | `agent: OpenApp launches; unknown app is a polite refusal`; `agent ui: open app through the conversation launches it` |
| 5 | Settings icon in the app row launches Settings | `home: app row tap routes to the right tool; apps opens palette` |
| 6 | Accent blue in Settings changes the home accent | `settings app: tapping rows writes the store end-to-end` + `home: conversation persists across theme switches; orb follows` |
| 7 | Notes shows a note created via the agent | `notes app: agent-created note lists, opens, edits, saves (gate 7)` |
| 8 | Calculator computes 1+2=3 | `calculator app: tap 1 + 2 = renders 3; operators are accent` |
| 9 | Clock fires an alarm | `clock model: alarm fires via the frame clock into the conversation` |
| 10 | Terminal: help, echo, open, theme, accent, note, search | `terminal model: every command parses, acts, and answers` |
| 11 | Overview (swipe-up) shows live thumbnails | `input: 3-finger swipe up enters overview`; `hello-window: overview shows a live thumbnail of the app` |
| 12 | Palette (swipe-down) searches apps and notes | `palette: swipe-down opens; typing searches apps+notes; Enter opens (12)`; `palette: a note result opens the Notes editor on that note (12)` |
| 13 | Every app appears in the overview, live | `acceptance: every app in the overview live; theme+accent persist (13/14)` |
| 14 | Theme/accent persist across app switches | same sweep + `home: conversation persists across theme switches; orb follows` |

Implementation notes that the gates forced into existence:

- **Apps are ring-3 blobs over kernel-side models.** The five-syscall UI
  ABI (surface, token, draw_text, present, poll_event) has no division
  and no formatting, so every app model (terminal, calc, clock, notes)
  lives in `src/apps/` and the view fetches pre-formatted text lines or
  forwards raw taps. Repaint-on-theme needs text, not last frame's pixels.
- **Alarms/timers ride `frame_clock::call_after`** — one-shot deadlines
  on the same armed list as animations, but never shortened by reduced
  motion (a wall deadline is not a visual transition). A fired alarm
  posts "Alarm: <label>" into the agent conversation (`post_system`):
  the OS narrates itself through the one channel.
- **The palette owns the keyboard while open** (`KeyRoute::ToPalette`),
  searches via the agent's one `search` tool with the compositor lock
  DROPPED (lock order stays one-way), and opens results through the same
  narrated `open_app` path as the app row and the typed prompt.
