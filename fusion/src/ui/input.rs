//! Input layer (Part 6.5): touch ABI, pointer visibility state machine,
//! keyboard routing. The gesture CLASSIFIER lives in `gestures.rs`;
//! this module is the device-facing plumbing that validates raw reports
//! and feeds it.
//!
//! * TOUCH: PS/2 has no touch (QEMU), so the digitizer ABI is the
//!   deliverable (§6.5): `touch_report` validates kind + coordinates
//!   and drives the gesture engine. Tests exercise it synthetically; a
//!   real USB-HID digitizer would call the same function from its
//!   report pump. `touch_present()` is the honest stub.
//! * POINTER: the PS/2 mouse reports RELATIVE motion; this module owns
//!   the absolute position and the visibility state machine (visible on
//!   move, hidden after 2 s of stillness). It is NOT a renderer (§5):
//!   the compositor reads `pointer_state()` and draws the glyph itself.
//! * KEYBOARD: keys route to the focused window; Ctrl+` focuses the
//!   terminal (global chord). `pump_keys` consumes the keyboard ring
//!   only while the UI owns focus — with no focused window the shell
//!   stays the consumer and the text console is untouched.
//!
//! §6.7: every entry returns Result or logs internally. Malformed input
//! is dropped and logged; no user-triggered path panics.

use super::app::{self, UiEvent};
use super::compositor::{self, WindowId};
use super::gestures::{self, Phase};
use super::home;
use crate::println;
use crate::spinlock::IrqSpinLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputError {
    /// Out-of-range event kind, out-of-range coordinates, or broken
    /// contact bookkeeping. Logged AND returned (§9: visible, never
    /// silent).
    Malformed(&'static str),
    /// Compositor not initialized — no screen to validate against.
    NoScreen,
}

// ---------------------------------------------------------------------------
// Touch (digitizer ABI; hardware stub on QEMU)
// ---------------------------------------------------------------------------

/// Touch digitizer presence. PS/2 has no touch; USB-HID touch arrives
/// with USB (Part 6.x+). The ABI below is the deliverable.
pub fn touch_present() -> bool {
    false
}

/// One raw contact report, as a digitizer would deliver it. `kind` is
/// the phase (0 = down, 1 = move, 2 = up) — u64 because the boundary
/// (driver/syscall/test) is where OUT-OF-RANGE values show up, and
/// rejecting them is the point of the API. Coordinates are screen-space
/// and validated against the live screen size.
pub fn touch_report(
    kind: u64,
    id: u64,
    x: i64,
    y: i64,
    now_ms: u64,
) -> Result<(), InputError> {
    let phase = match kind {
        0 => Phase::Down,
        1 => Phase::Move,
        2 => Phase::Up,
        _ => {
            println!("[warn] input: dropped report, out-of-range kind {}", kind);
            return Err(InputError::Malformed("event type out of range"));
        }
    };
    if id > u32::MAX as u64 {
        println!("[warn] input: dropped report, out-of-range contact id {}", id);
        return Err(InputError::Malformed("contact id out of range"));
    }
    let Some((sw, sh)) = compositor::screen_dims() else {
        return Err(InputError::NoScreen);
    };
    if x < 0 || y < 0 || x >= sw as i64 || y >= sh as i64 {
        println!("[warn] input: dropped report, out-of-range coords ({}, {})", x, y);
        return Err(InputError::Malformed("coords out of range"));
    }
    if let Err(e) = gestures::engine_touch(phase, id as u32, x as i32, y as i32, now_ms) {
        println!("[warn] input: dropped report, contact bookkeeping: {:?}", e);
        return Err(InputError::Malformed("contact bookkeeping"));
    }
    // The surface reaction belongs to the raw pointer lifecycle, not the
    // classified tap: it spawns on down and follows every dragged coordinate.
    match phase {
        Phase::Down => super::ripple::pointer_down(x as i32, y as i32, now_ms),
        Phase::Move => super::ripple::pointer_move(x as i32, y as i32),
        Phase::Up => super::ripple::pointer_up(),
    }
    route_pending();
    Ok(())
}

/// Route every gesture the engine classified. Router errors (window
/// died mid-gesture) are logged and swallowed — §6.7.
fn route_pending() {
    while let Some(g) = gestures::pop_gesture() {
        if let Err(e) = gestures::route(g) {
            println!("[warn] input: gesture unrouted: {:?}", e);
        }
    }
}

// ---------------------------------------------------------------------------
// Pointer (visibility state machine, NOT a renderer)
// ---------------------------------------------------------------------------

/// Hide the pointer after this much stillness (§6.5).
pub const POINTER_HIDE_MS: u64 = 2_000;

struct PointerState {
    x: i32,
    y: i32,
    visible: bool,
    last_move_ms: u64,
    /// Cached screen size for clamping (set from task context; the
    /// IRQ12 path must not take the compositor lock).
    screen_w: u32,
    screen_h: u32,
}

/// IrqSpinLock: the mouse IRQ handler writes through `pointer_move`.
static POINTER: IrqSpinLock<PointerState> = IrqSpinLock::new(PointerState {
    x: 0,
    y: 0,
    visible: false,
    last_move_ms: 0,
    screen_w: 0,
    screen_h: 0,
});

/// Relative move from the PS/2 mouse (IRQ12) or a test. IRQ-safe: no
/// allocation, no printing; the damage call below takes the compositor's
/// IrqSpinLock only AFTER the POINTER guard is dropped (never nested,
/// so no lock-order cycle with the compositor's render path), and the
/// overflow warn that used to live in damage() moved to present() for
/// exactly this caller.
pub fn pointer_move(dx: i32, dy: i32, now_ms: u64) {
    let (ox, oy, nx, ny) = {
        let mut p = POINTER.lock();
        let (ox, oy) = (p.x, p.y);
        if p.screen_w > 0 && p.screen_h > 0 {
            p.x = (p.x + dx).clamp(0, p.screen_w as i32 - 1);
            p.y = (p.y + dy).clamp(0, p.screen_h as i32 - 1);
        } else {
            p.x += dx;
            p.y += dy;
        }
        p.visible = true;
        p.last_move_ms = now_ms;
        (ox, oy, p.x, p.y)
    };
    // 6.11: the cursor's old footprint needs an erase, the new one a
    // draw — the compositor renders the glyph; input never paints (§5).
    // No compositor, no damage (VGA boots and pre-init tests).
    if compositor::screen_dims().is_some() {
        compositor::damage_rect(compositor::Rect::new(ox, oy, compositor::CURSOR_PX, compositor::CURSOR_PX));
        compositor::damage_rect(compositor::Rect::new(nx, ny, compositor::CURSOR_PX, compositor::CURSOR_PX));
    }
}

/// Housekeeping: hide after POINTER_HIDE_MS of stillness. The mock
/// clock is the caller's — tests pass explicit times. Hiding damages
/// the cursor's last footprint once (the erase), from task context.
pub fn pointer_tick(now_ms: u64) {
    let hide_at = {
        let mut p = POINTER.lock();
        if p.visible && now_ms.saturating_sub(p.last_move_ms) >= POINTER_HIDE_MS {
            p.visible = false;
            Some((p.x, p.y))
        } else {
            None
        }
    };
    if let Some((x, y)) = hide_at {
        if compositor::screen_dims().is_some() {
            compositor::damage_rect(compositor::Rect::new(x, y, compositor::CURSOR_PX, compositor::CURSOR_PX));
        }
    }
}

/// (visible, x, y) for the compositor's cursor glyph (6.11).
pub fn pointer_state() -> (bool, i32, i32) {
    let p = POINTER.lock();
    (p.visible, p.x, p.y)
}

/// Task-context cache of the screen size for the IRQ-side clamp.
pub fn pointer_set_screen(w: u32, h: u32) {
    let mut p = POINTER.lock();
    p.screen_w = w;
    p.screen_h = h;
}

// ---------------------------------------------------------------------------
// Keyboard routing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyRoute {
    /// No UI focus — the text shell stays the consumer.
    ToShell,
    /// Queue for the focused window's app.
    ToApp(WindowId),
    /// Ctrl+` — the global chord, focus or not.
    FocusTerminal,
    /// No window focused, but the agent-first home screen is live (Part
    /// 7): the prompt field owns the keyboard.
    ToHome,
    /// The palette is open (topmost overlay, 7.11 gate 12): its search
    /// field owns the keyboard until Escape/Enter closes it.
    ToPalette,
}

/// Does the home screen take unfocused keys? All three halves matter:
/// the compositor must be up (not a VGA boot), the scene must be Home
/// (no window focused), and home itself must be initialized (a bare
/// compositor test has a Home scene with no shell behind it).
fn home_takes_keys() -> bool {
    compositor::is_initialized()
        && compositor::scene() == compositor::Scene::Home
        && home::is_initialized()
}

/// Pure routing decision (the testable half of keyboard input).
pub fn route_key(c: char, ctrl: bool) -> KeyRoute {
    if ctrl && c == '`' {
        return KeyRoute::FocusTerminal;
    }
    // The palette is the TOPMOST overlay: while it is open, its search
    // field owns the keyboard — a query keystroke must never leak into
    // the app behind it (§9's one-consumer rule).
    if compositor::palette_open() {
        return KeyRoute::ToPalette;
    }
    match compositor::focused() {
        Some(w) => KeyRoute::ToApp(w),
        None => {
            if home_takes_keys() {
                KeyRoute::ToHome
            } else {
                KeyRoute::ToShell
            }
        }
    }
}

/// Drain the keyboard ring WHILE the UI owns focus; route each key.
/// Returns immediately when no window is focused and the home screen
/// isn't live, leaving the buffer for the shell — the console's
/// consumer relationship is unchanged.
pub fn pump_keys() {
    if compositor::focused().is_none() && !home_takes_keys() && !compositor::palette_open() {
        return;
    }
    while let Some((c, ctrl)) = crate::keyboard::poll_key_mod() {
        match route_key(c, ctrl) {
            KeyRoute::FocusTerminal => focus_terminal(),
            KeyRoute::ToApp(w) => {
                if app::name_for_window(w) == Some("browser") {
                    app::queue_event(
                        w,
                        UiEvent::KeyMod {
                            key: c,
                            ctrl,
                            alt: false,
                            shift: false,
                        },
                    );
                } else {
                    app::queue_event(w, UiEvent::Key(c));
                }
            }
            KeyRoute::ToHome => {
                home::handle_event(UiEvent::Key(c));
            }
            KeyRoute::ToPalette => compositor::palette_key(c),
            KeyRoute::ToShell => {
                // Focus vanished mid-drain; better dropped than typed
                // into the wrong consumer. Logged (§9).
                println!("[warn] input: key dropped — focus lost mid-pump");
            }
        }
    }
}

fn focus_terminal() {
    match app::window_of_app_name("terminal") {
        Some(w) => {
            let _ = compositor::focus(w);
        }
        // No terminal app exists yet (Part 7 registers one); the chord
        // is honest about it.
        None => println!("[info] input: Ctrl+` — no terminal running"),
    }
}

// ---------------------------------------------------------------------------
// Housekeeping
// ---------------------------------------------------------------------------

/// Periodic input work: pointer idle-hide + long-press threshold.
/// Mock-clock friendly — the caller supplies the time.
pub fn tick(now_ms: u64) {
    pointer_tick(now_ms);
    gestures::engine_tick(now_ms);
    route_pending();
}

/// Test hook: clean input state between cases (mirrors the screen size
/// into the pointer clamp cache).
pub fn reset() {
    super::osk::reset();
    super::ripple::reset();
    {
        let mut p = POINTER.lock();
        p.x = 0;
        p.y = 0;
        p.visible = false;
        p.last_move_ms = 0;
    }
    gestures::reset();
    if let Some((w, h)) = compositor::screen_dims() {
        pointer_set_screen(w, h);
    }
}
