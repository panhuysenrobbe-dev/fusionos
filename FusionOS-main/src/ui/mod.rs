//! The fusionOS UI substrate (Part 6) — a software-only, framebuffer-only,
//! smartphone-first UI layer. The governing document is docs/ui-design.md;
//! every module here justifies itself against its four principles (§1).
//!
//! Module map:
//!   * `theme`       — semantic color tokens, two themes, three accents (§2)
//!   * `settings`    — the typed settings store (6.6; persisted in Part 8)
//!   * `spring`      — fixed-point critically-damped springs (6.3)
//!   * `frame_clock` — deadline-driven ~60 Hz animation clock, 0 Hz idle
//!                     (6.3, with the one-shot-LAPIC deviation documented)
//!   * `font_ui`     — six type stops scaled at compile time from the
//!                     audited 8x16 master (6.2, one-family deviation
//!                     documented in the module)
//!   * `surface`     — clipped 32-bit pixel targets (6.2; compositor base)
//!   * `text`        — the text-run drawing primitive (6.2/§7)
//!   * `compositor`  — scenes, windows, z-order, live thumbnails, damage
//!                     tracking, software composition (6.4)
//!   * `app`         — app registry, launcher, lifecycle (6.1), the event
//!                     broadcast path (6.10) and the bundled code blobs
//!   * `input`       — touch ABI, pointer visibility state machine,
//!                     keyboard routing (6.5)
//!   * `gestures`    — gesture classification engine + router (6.5)
//!
//! 6.10 landed the hello-window acceptance demo: a real ring-3 app that
//! surfaces, resolves tokens, draws text (SYS_UI_DRAW_TEXT) and a rect,
//! answers taps, and repaints on theme/accent broadcasts — the whole
//! substrate proven end-to-end from user mode. 6.11 wired it to the real
//! screen: the compositor takes the framebuffer (XRGB8888-gated hand-off
//! in framebuffer.rs), draws the pointer cursor, and the kernel's idle
//! loop doubles as the compositor's frame loop. VGA boots keep the text
//! console — degraded mode, never a failure.
//!
//! Part 7 adds the agent-first shell on top:
//!   * `agent_ui` — the conversation view, prompt field, agent orb, and
//!     suggestion chips (7.2); the brain lives in crate::agent
//!   * `home`     — the home screen: greeting, the agent UI's layout,
//!     and the app row (7.3); owns an offscreen surface the compositor's
//!     Home scene blits from

pub mod agent_panel;
pub mod agent_ui;
pub mod app;
pub mod compositor;
pub mod conversation_consent;
pub mod device_info;
pub mod egress_permissions;
pub mod font_ui;
pub mod frame_clock;
pub mod gestures;
pub mod glass;
pub mod home;
pub mod input;
pub mod memory_browser;
pub mod metrics;
pub mod motion;
pub mod osk;
pub mod press;
pub mod ripple;
pub mod rule_editor;
pub mod screens;
pub mod settings;
pub mod shape;
pub mod spring;
pub mod surface;
pub mod text;
pub mod theme;

/// Initialize the substrate pieces that need no framebuffer: the frame
/// clock's tick hook. The frame task itself is spawned by
/// `frame_clock::start()` from the wire-up path (it needs the scheduler
/// running and, for real work, the compositor).
pub fn init() {
    crate::timer::set_frame_hook(frame_clock::on_tick);
}
