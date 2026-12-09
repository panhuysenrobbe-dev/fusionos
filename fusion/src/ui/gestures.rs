//! Gesture classification and routing (design doc §5, Part 6.5).
//!
//! Two halves, deliberately separate:
//!
//! * The ENGINE is a pure state machine: touch contacts in (with an
//!   explicit timestamp — tests drive a mock clock), classified gestures
//!   out. It knows nothing about windows or compositing.
//! * The ROUTER maps a classified gesture onto compositor/app actions:
//!   left-edge swipe = back, home bottom-edge swipe up = app grid, app
//!   bottom-edge swipe up = overview, top-edge
//!   swipe down = palette, 3-finger swipe up = overview, 3-finger
//!   horizontal = prev/next app, tap = focus/deliver, long-press =
//!   context menu hook (stub). Swipes carry their velocity so the
//!   gesture-driven animations that land later can inherit it — never
//!   start from 0 (§5's interruptibility rule).
//!
//! §6.7: every public entry returns Result; malformed contact streams
//! are dropped and logged, never panic. Reduced motion (§5) is applied by
//! the drawer/Overview transition entry points themselves, so programmatic
//! animations and gestures obey the same accessibility setting.

use super::app::{self, UiEvent};
use super::compositor::{self, CompError};
use super::home;
use super::spring::{Fix, FIX_ONE};
use crate::println;
use crate::spinlock::SpinLock;

// ---------------------------------------------------------------------------
// Tuning constants (§5's feel lives here, in exactly one place)
// ---------------------------------------------------------------------------

/// Hold this long without moving and it's a long-press.
pub const LONG_PRESS_MS: u64 = 500;
/// Move less than this (either axis) and a touch sequence is a tap.
pub const TAP_MAX_DIST: i32 = 24;
/// Left/right/top gesture zones start this far from the screen edge.
pub const EDGE_PX: i32 = 24;
/// The bottom home-indicator zone is taller (thumb reach).
pub const BOTTOM_EDGE_PX: i32 = 48;
/// Simultaneous contacts tracked. Five fingers is already a claw.
pub const MAX_CONTACTS: usize = 5;
/// Classified-but-unrouted buffer; drained by the input layer right
/// after every engine call, so 8 is deep by an order of magnitude.
const MAX_PENDING: usize = 8;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gesture {
    Tap { x: i32, y: i32 },
    LongPress { x: i32, y: i32 },
    /// `start_*` is where the PRIMARY contact landed (edge detection
    /// keys off it); `vel_*` is px/s at release, for the springs.
    Swipe {
        dir: Direction,
        start_x: i32,
        start_y: i32,
        fingers: u8,
        vel_x: i32,
        vel_y: i32,
    },
    /// Two-finger scale change, px of fingertip-distance delta.
    Pinch { delta_px: i32 },
}

/// Contact lifecycle phases, as a digitizer reports them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Down,
    Move,
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GestureError {
    DuplicateContact,
    UnknownContact,
    TooManyContacts,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RouteError {
    /// The window vanished between hit-test and action (app killed
    /// concurrently). Logged and swallowed by the caller.
    Compositor(CompError),
    /// Overview dismissal reached the launcher but real app/task teardown
    /// failed. Never collapse this into a compositor-only close.
    App(app::AppError),
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Contact {
    id: u32,
    start_x: i32,
    start_y: i32,
    x: i32,
    y: i32,
    down_ms: u64,
}

struct Engine {
    contacts: [Option<Contact>; MAX_CONTACTS],
    /// First contact of the current sequence (classification anchor).
    primary: Option<Contact>,
    max_simultaneous: u8,
    long_press_fired: bool,
    pinch_baseline: Option<i32>,
    pinch_delta: i32,
    pending: [Option<Gesture>; MAX_PENDING],
    pending_len: usize,
    /// Dropped gestures (pending overflow). Diagnostic for §9 logging.
    overflow_drops: u32,
}

impl Engine {
    const fn new() -> Self {
        Engine {
            contacts: [None; MAX_CONTACTS],
            primary: None,
            max_simultaneous: 0,
            long_press_fired: false,
            pinch_baseline: None,
            pinch_delta: 0,
            pending: [None; MAX_PENDING],
            pending_len: 0,
            overflow_drops: 0,
        }
    }

    fn active_count(&self) -> usize {
        self.contacts.iter().flatten().count()
    }

    fn emit(&mut self, g: Gesture) {
        if self.pending_len < MAX_PENDING {
            self.pending[self.pending_len] = Some(g);
            self.pending_len += 1;
        } else {
            self.overflow_drops += 1;
        }
    }

    fn touch(
        &mut self,
        phase: Phase,
        id: u32,
        x: i32,
        y: i32,
        now_ms: u64,
    ) -> Result<(), GestureError> {
        match phase {
            Phase::Down => self.touch_down(id, x, y, now_ms),
            Phase::Move => self.touch_move(id, x, y),
            Phase::Up => self.touch_up(id, now_ms),
        }
    }

    fn touch_down(&mut self, id: u32, x: i32, y: i32, now_ms: u64) -> Result<(), GestureError> {
        if self.contacts.iter().flatten().any(|c| c.id == id) {
            return Err(GestureError::DuplicateContact);
        }
        let starting = self.active_count() == 0;
        let Some(slot) = self.contacts.iter_mut().find(|c| c.is_none()) else {
            return Err(GestureError::TooManyContacts);
        };
        let contact = Contact { id, start_x: x, start_y: y, x, y, down_ms: now_ms };
        if starting {
            // New sequence: reset all per-sequence classification state.
            self.max_simultaneous = 0;
            self.long_press_fired = false;
            self.pinch_baseline = None;
            self.pinch_delta = 0;
            self.primary = Some(contact);
        }
        *slot = Some(contact);
        self.max_simultaneous = self.max_simultaneous.max(self.active_count() as u8);
        if self.active_count() == 2 {
            self.pinch_baseline = self.two_contact_distance();
        }
        Ok(())
    }

    fn touch_move(&mut self, id: u32, x: i32, y: i32) -> Result<(), GestureError> {
        let Some(c) = self.contacts.iter_mut().flatten().find(|c| c.id == id) else {
            return Err(GestureError::UnknownContact);
        };
        c.x = x;
        c.y = y;
        if let Some(p) = self.primary.as_mut() {
            if p.id == id {
                p.x = x;
                p.y = y;
            }
        }
        if self.active_count() == 2 {
            if let (Some(base), Some(now)) = (self.pinch_baseline, self.two_contact_distance()) {
                self.pinch_delta = now - base;
            }
        }
        Ok(())
    }

    fn touch_up(&mut self, id: u32, now_ms: u64) -> Result<(), GestureError> {
        let Some(pos) = self
            .contacts
            .iter()
            .position(|c| c.is_some_and(|c| c.id == id))
        else {
            return Err(GestureError::UnknownContact);
        };
        // Position verified above; take() can only be None on a logic
        // bug, and Err beats panic on a user-triggered path (§6.7).
        let Some(_removed) = self.contacts[pos].take() else {
            return Err(GestureError::UnknownContact);
        };
        if self.active_count() == 0 {
            self.classify_end(now_ms);
        }
        Ok(())
    }

    /// Long-press fires at the threshold WHILE the finger is still down
    /// (the context menu must appear under the finger, not after it).
    fn tick(&mut self, now_ms: u64) {
        if self.active_count() != 1 || self.long_press_fired {
            return;
        }
        let Some(c) = self.contacts.iter().flatten().next() else {
            return;
        };
        let moved = (c.x - c.start_x).abs().max((c.y - c.start_y).abs());
        if moved < TAP_MAX_DIST && now_ms.saturating_sub(c.down_ms) >= LONG_PRESS_MS {
            self.long_press_fired = true;
            self.emit(Gesture::LongPress { x: c.start_x, y: c.start_y });
        }
    }

    /// Sequence over (all fingers up): classify the whole thing.
    fn classify_end(&mut self, now_ms: u64) {
        let Some(p) = self.primary.take() else { return };
        let dx = p.x - p.start_x;
        let dy = p.y - p.start_y;
        let dist = dx.abs().max(dy.abs());
        let dur_ms = now_ms.saturating_sub(p.down_ms).max(1);
        // px/s at release — the springs' initial velocity (§5).
        let vel_x = (dx as i64 * 1000 / dur_ms as i64) as i32;
        let vel_y = (dy as i64 * 1000 / dur_ms as i64) as i32;
        let dir = if dx.abs() >= dy.abs() {
            if dx >= 0 { Direction::Right } else { Direction::Left }
        } else if dy >= 0 {
            Direction::Down
        } else {
            Direction::Up
        };
        match self.max_simultaneous {
            0 | 1 => {
                if self.long_press_fired {
                    // Already delivered live by tick(); the release is
                    // just the menu closing, not a second gesture.
                } else if dist >= TAP_MAX_DIST {
                    self.emit(Gesture::Swipe {
                        dir,
                        start_x: p.start_x,
                        start_y: p.start_y,
                        fingers: 1,
                        vel_x,
                        vel_y,
                    });
                } else if dur_ms >= LONG_PRESS_MS {
                    // Fallback for a caller that never ticks: the press
                    // was long, deliver on release rather than lose it.
                    self.emit(Gesture::LongPress { x: p.start_x, y: p.start_y });
                } else {
                    self.emit(Gesture::Tap { x: p.start_x, y: p.start_y });
                }
            }
            2 => {
                self.emit(Gesture::Pinch { delta_px: self.pinch_delta });
            }
            n => {
                // 3+ fingers: only swipes mean anything (§5). A 3-finger
                // tap is not a gesture in v1.
                if dist >= TAP_MAX_DIST {
                    self.emit(Gesture::Swipe {
                        dir,
                        start_x: p.start_x,
                        start_y: p.start_y,
                        fingers: n,
                        vel_x,
                        vel_y,
                    });
                }
            }
        }
    }

    fn two_contact_distance(&self) -> Option<i32> {
        let mut it = self.contacts.iter().flatten();
        let a = it.next()?;
        let b = it.next()?;
        let dx = (a.x - b.x) as i64;
        let dy = (a.y - b.y) as i64;
        Some(isqrt((dx * dx + dy * dy) as u64) as i32)
    }

    fn pop(&mut self) -> Option<Gesture> {
        if self.pending_len == 0 {
            return None;
        }
        let g = self.pending[0].take();
        self.pending.copy_within(1..self.pending_len, 0);
        self.pending[self.pending_len - 1] = None;
        self.pending_len -= 1;
        g
    }

    fn reset(&mut self) {
        *self = Engine::new();
    }
}

/// Integer square root (floor), Newton's method — deterministic, no FP
/// (kernel paths stay off the FPU: no state to save in context switches).
fn isqrt(n: u64) -> u64 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

static ENGINE: SpinLock<Engine> = SpinLock::new(Engine::new());

/// Feed one contact event. Task context only (the input layer's touch
/// pump); never IRQ — the engine classifies and can take log locks.
pub fn engine_touch(
    phase: Phase,
    id: u32,
    x: i32,
    y: i32,
    now_ms: u64,
) -> Result<(), GestureError> {
    ENGINE.lock().touch(phase, id, x, y, now_ms)
}

/// Time advanced: fire long-presses that crossed their threshold.
pub fn engine_tick(now_ms: u64) {
    ENGINE.lock().tick(now_ms);
}

/// Next classified gesture for the router (input layer drains fully
/// after every engine call, then routes WITHOUT the engine lock held).
pub fn pop_gesture() -> Option<Gesture> {
    ENGINE.lock().pop()
}

/// Test hook: clean engine state between cases.
pub fn reset() {
    ENGINE.lock().reset();
}

/// Gestures dropped because the pending buffer overflowed (§9 metric).
pub fn overflow_drops() -> u32 {
    ENGINE.lock().overflow_drops
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Long-press opens the context menu (6.5 stub: a registered callback).
type ContextMenuHook = fn(i32, i32);
static CTX_HOOK: SpinLock<Option<ContextMenuHook>> = SpinLock::new(None);
/// Left-edge swipe = back (6.5 stub: a registered callback).
static BACK_HOOK: SpinLock<Option<fn()>> = SpinLock::new(None);

pub fn set_context_menu_hook(hook: Option<ContextMenuHook>) {
    *CTX_HOOK.lock() = hook;
}

pub fn set_back_hook(hook: Option<fn()>) {
    *BACK_HOOK.lock() = hook;
}

/// Map one classified gesture onto the substrate. Never panics; a
/// racing window death is an Err, logged and swallowed by the caller.
pub fn route(g: Gesture) -> Result<(), RouteError> {
    match g {
        Gesture::Tap { x, y } => route_tap(x, y),
        Gesture::LongPress { x, y } => {
            // The home screen's orb opens its options menu on long-press
            // (7.2); everywhere else the registered context hook stands.
            if compositor::scene() == compositor::Scene::Home
                && home::handle_event(UiEvent::LongPress { x, y })
            {
                return Ok(());
            }
            let hook = *CTX_HOOK.lock();
            match hook {
                Some(f) => f(x, y),
                None => println!(
                    "[info] gesture: long-press at ({}, {}) — no context menu registered",
                    x, y
                ),
            }
            Ok(())
        }
        Gesture::Swipe { dir, start_x, start_y, fingers, vel_y, .. } => {
            route_swipe(dir, start_x, start_y, fingers, vel_y)
        }
        Gesture::Pinch { delta_px } => {
            // Classified but unrouted in v1: §5 lists pinch under the
            // touch API, and the substrate has no zoom surface yet.
            // Visible in the log, never silently eaten (§9).
            println!("[info] gesture: pinch {:+} unrouted (v1)", delta_px);
            Ok(())
        }
    }
}

fn route_tap(x: i32, y: i32) -> Result<(), RouteError> {
    // The OSK is a system overlay: a key tap becomes ONE text-key event and
    // must never fall through as a tap on the app underneath the keyboard.
    if super::osk::handle_tap(x, y) {
        return Ok(());
    }
    // The palette owns taps inside its band (7.11: result rows open).
    if compositor::palette_open() && y < compositor::PALETTE_H as i32 {
        compositor::palette_tap(x, y);
        return Ok(());
    }
    let Some(w) = compositor::window_at(x, y) else {
        // No window hit: on the agent-first home screen the shell
        // content (app row, orb, chips, prompt) handles its own taps
        // (Part 7.3). Bare compositor / VGA: nothing to hit, as before.
        if compositor::scene() == compositor::Scene::Home {
            home::handle_event(UiEvent::Tap { x, y });
        }
        return Ok(());
    };
    if compositor::is_overview() {
        // Tap a thumbnail = select it immediately, then spring the same live
        // card back to fullscreen before handing input to the app surface.
        return compositor::focus_from_overview(w).map_err(RouteError::Compositor);
    }
    if compositor::focused() != Some(w) {
        // First tap focuses (spatial model §3); it is NOT delivered —
        // the app wasn't foreground when the finger landed.
        return compositor::focus(w).map_err(RouteError::Compositor);
    }
    // Focused app: deliver. The 6.10 hello-window tap rides this path.
    app::queue_event(w, UiEvent::Tap { x, y });
    Ok(())
}

fn route_swipe(
    dir: Direction,
    sx: i32,
    sy: i32,
    fingers: u8,
    vel_y: i32,
) -> Result<(), RouteError> {
    let Some((_sw, sh)) = compositor::screen_dims() else {
        return Ok(());
    };
    match (fingers, dir) {
        // Single-finger system gestures live at the edges (§5).
        (1, Direction::Right) if sx < EDGE_PX => {
            println!("[info] gesture: back (left-edge swipe)");
            let hook = *BACK_HOOK.lock();
            if let Some(f) = hook {
                f();
            }
        }
        // In Overview, an upward swipe beginning on any card closes that
        // app through the real launcher: window, task, and owned surfaces.
        (1, Direction::Up) if compositor::is_overview() => {
            if let Some(window) = compositor::window_at(sx, sy) {
                app::kill(window).map_err(RouteError::App)?;
            }
        }
        (1, Direction::Up) if sy >= sh as i32 - BOTTOM_EDGE_PX => {
            // Home's bottom swipe opens its documented secondary app grid.
            // A real app (or a bare compositor without home) keeps the
            // system overview gesture; three-finger up is unchanged below.
            if compositor::scene() == compositor::Scene::Home && home::is_initialized() {
                // Upward release speed becomes normalized drawer progress/s.
                // Closing uses the same magnitude with the opposite sign;
                // the cap prevents an extreme digitizer sample from creating
                // a multi-screen overshoot.
                let speed: Fix = (((-vel_y).max(0) as i64 * FIX_ONE) / sh.max(1) as i64)
                    .min(4 * FIX_ONE);
                let velocity = if home::grid_open() { -speed } else { speed };
                home::toggle_grid_animated(velocity);
            } else {
                compositor::enter_overview_animated();
            }
        }
        (1, Direction::Down) if sy < EDGE_PX => {
            if compositor::palette_open() {
                compositor::leave_palette();
            } else {
                compositor::enter_palette();
            }
        }
        // 3-finger: up = overview; horizontal = prev/next app (§5).
        (n, Direction::Up) if n >= 3 => compositor::enter_overview_animated(),
        (n, Direction::Left) if n >= 3 => compositor::focus_cycle(true),
        (n, Direction::Right) if n >= 3 => compositor::focus_cycle(false),
        // Browser tab/page navigation consumes only focused, mid-content
        // horizontal swipes. Every system edge and multi-finger case above
        // retains priority; the OSK never leaks a swipe into the address field.
        (1, dir @ (Direction::Left | Direction::Right))
            if matches!(compositor::scene(), compositor::Scene::App | compositor::Scene::Split)
                && !super::osk::visible()
                && compositor::focused().is_some_and(|window| {
                    app::name_for_window(window) == Some("browser")
                        && compositor::window_at(sx, sy) == Some(window)
                }) =>
        {
            if let Some(window) = compositor::focused() {
                let dx = if dir == Direction::Left { -96 } else { 96 };
                app::queue_event(window, app::UiEvent::Swipe { x: sx, y: sy, dx, dy: 0 });
            }
        }
        // Other mid-screen swipes remain available for future content scrolls.
        _ => {}
    }
    Ok(())
}
