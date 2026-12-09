# fusionOS AI Model Stack, Roadmap, and Handoff

## Final model stack

The model registry is closed to the three roles below. Model identifiers,
locations, residency, routing, and Live configuration are declared in
`src/agent/models.rs`. This change is metadata only: it does not bundle or
load weights, perform inference, capture media, or add networking.

| Role | Model | API / registry ID | Runs | Residency |
|---|---|---|---|---|
| Main brain | DeepSeek V4.1 Flash 1017 | `deepseek-flash` | Cloud | Not applicable |
| Local assistant | Gemma 4 E4B | `gemma-4-e4b` | On device | Always loaded |
| Live | MiniCPM-o 4.5 | `minicpm-o-4.5` | On device | Loaded only while Live is open |

## Responsibilities and routing

Gemma 4 E4B owns the wake word, quick offline commands such as timers,
settings and app launches, simple screen explanations, translations and short
summaries, and initial routing. Multi-step requests, planning, reasoning, and
agent tool calls that need reasoning go to DeepSeek V4.1 Flash 1017.

DeepSeek also handles complex questions escalated by Gemma or MiniCPM-o,
including complex screen questions. A complex screen request carries the same
`ScreenContext` that the local assistant received.

Gemma 4 E4B also describes detected bugs per `docs/telemetry.md`. It describes
events found by deterministic detectors; it does not decide whether an event
occurred or whether it is a bug.

At HQ, DeepSeek V4.1 Flash 1017 also handles bug triage, test-farm driving,
and fix proposals as pull requests per `docs/self-improvement.md`.

MiniCPM-o 4.5 owns full-duplex Live conversation with microphone input and
spoken output. Its video source is either the camera or the screen in screen
share mode at approximately one frame per second. Hard questions are handed
to DeepSeek in the background without stopping the Live conversation.

Gemma remains resident. MiniCPM-o is loaded when Live opens and unloaded when
Live closes. On low-RAM targets, including Snapdragon 845, Gemma pauses while
Live is open.

The existing deterministic grammar and mock providers remain test fixtures
and command codecs. They are not additional AI models and make no inference
or network-availability claim.

## Roadmap

Phase 5 is **Live Vision, Camera Hardware & Screen Awareness**, using
MiniCPM-o 4.5 for Live and the final three-role routing policy above.

The Phase 5 screen contract is specified in `docs/screen-awareness.md`.
The PM (DeepSeek) schedules these future phases:

- **Telemetry & HQ Bug Reporting**: spec in `docs/telemetry.md`.
- **Self-Improvement Pipeline**: spec in `docs/self-improvement.md`. Depends
  on Telemetry and on Phase 5 Screen Awareness.

Neither these specifications nor Phase 5 authorizes capture, compositor, UI
toolkit, input-router, kernel, driver, or networking work in the
model-metadata commit.

## Handoff boundaries

Implemented now:

- Exactly three static model descriptors and their roles.
- Declarative local-versus-DeepSeek routing and memory policy.
- `LiveVideoSource::{Camera, Screen}` and Live configuration as data.
- A typed `read_screen()` registry declaration that is not yet available and
  returns `not_implemented` without capture or tool side effects.

Still future work:

- Model runtimes, weights, inference, and transport.
- Live camera/screen capture and audio.
- UI-tree export, secure-surface handling, capture indicators, and the real
  `ScreenContext` response.
- Telemetry detectors, on-device event description, upload, and HQ analysis.
- HQ test farm, automated repro, and fix PRs.
- Release gates, offline signing, staged rollout with automatic halt, and A/B
  slots with signature-verified boot and automatic rollback.

Known issues:

- src/agent/wire/v1.json $defs.planStep.kind enum lacks navigate_to, while PlanStepKind::NavigateTo exists in mock_server.rs. Schema and code disagree. Not fixed yet; the PM schedules the fix.

QEMU and deterministic mocks remain the validation boundary. No physical
camera, phone, car, laptop, or model-execution claim follows from metadata or
stub tests.
