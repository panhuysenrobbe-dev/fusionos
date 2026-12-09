//! App model and launcher (design doc §4, Part 6.1).
//!
//! An App is a STATIC registry entry: name, icon reference, flags, and a
//! builder for its ring-3 machine-code blob. **Documented deviation from
//! the prompt's `entry: fn(AppContext)`**: kernel text is mapped
//! supervisor-only, so a Rust fn in the kernel image can never execute in
//! ring 3 — the prompt's own isolation requirement (each app is a user
//! task with its own P4, inherited from 5.5) forbids it. Apps therefore
//! carry code blobs built by the mini-assembler (user_emit.rs) and
//! interact with the substrate through the UI syscall ABI
//! (SYS_UI_SURFACE / PRESENT / POLL_EVENT / TOKEN), which is also the
//! only boundary a future native-app SDK needs.
//!
//! Surface ownership (the load-bearing decision):
//! * The launcher allocates the app's screen-sized surface frames,
//!   maps them contiguously into the KERNEL address space at
//!   KVA_BASE + slot*STRIDE (compositor reads there), and hands the
//!   compositor an ExtSurface view. The app aliases the same frames
//!   into its own P4 at scheduler::USER_SURFACE_BASE via SYS_UI_SURFACE.
//! * The frames belong to the RUNNING RECORD, not to the app's address
//!   space — which is why the lazy reaper EXCLUDES the alias range
//!   (scheduler::reap_dead_user_tasks): freeing them with the user half
//!   would double-free frames the compositor still reads.
//! * Free order at kill: compositor::kill (window gone, no more reads)
//!   -> terminate task -> unmap KVA + dealloc frames. The alias pages in
//!   the dead app's P4 dangle harmlessly (never executed, reaper skips
//!   their frames) until the next spawn reaps the P4 itself.
//! * At most MAX_RUNNING_SURFACED apps hold surfaces at once (the §8
//!   budget: 2 x 3 MiB + thumbnails < 8 MiB). Background-surface
//!   eviction with REDRAW-on-refocus is the Part 6.x pressure valve.
//!
//! No IPC between apps (§6.1). Apps share the substrate only.

use super::compositor::{self, ExtSurface, WindowId};
use super::font_ui;
use super::metrics;
use super::theme::Token;
use crate::apps::canvas;
use crate::memory::frame_allocator::{Frame, FRAME_SIZE};
use crate::arch::x86_64::paging::{Mapper, PageFlags, PhysAddr, VirtAddr};
use crate::memory::FRAME_ALLOCATOR;
use crate::println;
use crate::scheduler;
use crate::spinlock::IrqSpinLock;
use crate::user_emit::Emit;
use alloc::vec::Vec;

/// Kernel VA window for app surfaces: PML4 slot 289, directly above the
/// heap's slot 288. 16 MiB stride per running app.
const KVA_BASE: u64 = 0xFFFF_9080_0000_0000;
const KVA_STRIDE: u64 = 16 * 1024 * 1024;
/// Apps holding surfaces simultaneously (§8 budget arithmetic above).
const MAX_RUNNING_SURFACED: usize = 2;

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// v1 icons are a single glyph on an accent swatch (the home grid renders
/// them in Part 7; a bitmap icon set is a Part 6.x polish item).
#[derive(Clone, Copy)]
pub struct IconRef {
    pub glyph: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AppFlags {
    pub floatable: bool,
}

impl AppFlags {
    /// §3/§6.1: only Calculator, Notes, System Monitor, Video may set
    /// FLOATABLE; the compositor enforces it at set_mode time.
    pub const NONE: AppFlags = AppFlags { floatable: false };
    pub const FLOATABLE: AppFlags = AppFlags { floatable: true };
}

pub struct App {
    pub name: &'static str,
    pub icon: IconRef,
    pub flags: AppFlags,
    /// Builds the ring-3 code blob (see module docs for why this is not
    /// `entry: fn(AppContext)`).
    pub build_code: fn() -> Vec<u8>,
}

/// The static registry. Part 7 apps ADD ENTRIES HERE — no substrate
/// changes required (that is the acceptance property).
static APPS: &[App] = &[
    App {
        name: "hello-window",
        icon: IconRef { glyph: b'H' },
        flags: AppFlags::NONE,
        build_code: hello_window_code,
    },
    App {
        // Lifecycle test fixture: exits immediately. Also the proving
        // ground for sweep()-on-natural-death.
        name: "exit-stub",
        icon: IconRef { glyph: b'X' },
        flags: AppFlags::NONE,
        build_code: exit_stub_code,
    },
    App {
        // 6.7 watchdog fixture: busy-loops FOREVER without a single
        // syscall — the definition of a hung app. Preemption (5.2) is
        // what keeps the OS alive around it; the watchdog is what
        // reclaims it.
        name: "hang-stub",
        icon: IconRef { glyph: b'H' },
        flags: AppFlags::NONE,
        build_code: hang_stub_code,
    },
    App {
        // 7.9 fixture: exercises the SYS_TOOL channel end-to-end from a
        // REAL app (set theme/accent, note, search, open_app, and the
        // -EINVAL/-EFAULT/-ENOENT edges), then SYS_EXITs with 0 when
        // every return value was right, or the 1-based number of the
        // check that failed. The kernel test then witnesses the global
        // side effects (settings store, notes store).
        name: "tool-stub",
        icon: IconRef { glyph: b'T' },
        flags: AppFlags::NONE,
        build_code: tool_stub_code,
    },
    App {
        // 7.8: the terminal — a thin ring-3 VIEW over the kernel-side
        // terminal model (apps::terminal_model). Every key is forwarded
        // to the model (TOOL_TERM_KEY); the frame asks for the layout
        // and lines (TOOL_TERM_LAYOUT / TOOL_TERM_LINE) and paints rows.
        // All command semantics live ONCE in the kernel (§7.9): the blob
        // itself is stateless beyond its stack frame. The Ctrl+` chord
        // (input.rs) finds this app by this exact name.
        name: "terminal",
        icon: IconRef { glyph: b'>' },
        flags: AppFlags::NONE,
        build_code: terminal_code,
    },
    App {
        // 7.4: Settings — a grouped toggle list (§2's visual language:
        // 16 px padding, Medium-weight text via the draw_text ABI).
        // Fullscreen for v1 (FLOATABLE stays off): floating is the
        // PIP-style demo surface and every bundled app so far runs
        // fullscreen; the gates exercise Settings through the app row,
        // the overview and the palette in that mode. The 12 px corner
        // radius is compositor chrome for FLOATING windows — it does
        // not apply to a fullscreen surface.
        //
        // The blob owns NO state: it reads the store at every redraw
        // (TOOL_SETTINGS_GET per key), writes taps back through SYS_TOOL
        // (theme/accent go through the compositor's broadcast, 6.6), so
        // the toggles always show the truth — even after the agent or
        // the terminal changed something behind its back.
        name: "settings",
        icon: IconRef { glyph: b'S' },
        flags: AppFlags::NONE,
        build_code: settings_code,
    },
    App {
        // 7.6: Calculator — a flat typographic key grid (no chip rects:
        // the five-syscall ABI has no fill-rect, so v1 draws labels on
        // the bare surface and lets the accent mark the ACTION keys;
        // chips land when the ABI grows a rect primitive). The engine
        // lives kernel-side (apps::calc_model): taps arrive as raw
        // coordinates (TOOL_CALC_TAP — the blob never divides) and the
        // display is pulled as TEXT (TOOL_CALC_DISPLAY), because
        // repaint-on-theme needs text, not last frame's pixels.
        name: "calculator",
        icon: IconRef { glyph: b'C' },
        flags: AppFlags::NONE,
        build_code: calculator_code,
    },
    App {
        // 7.7: Clock — Alarm/Timer/Stopwatch/World on a bottom tab band.
        // Same thin-blob architecture as the calculator: the model formats
        // every line kernel-side (TOOL_CLOCK_LINE) and hit-tests raw taps
        // (TOOL_CLOCK_TAP), because the ABI has no division and repaint-on-
        // theme needs text, not pixels. Alarms and the timer fire through
        // the frame clock's one-shot deadlines (call_after) and narrate
        // into the agent conversation — the OS speaks through the one
        // channel (§2a). Fullscreen for v1 like the other bundled apps.
        name: "clock",
        icon: IconRef { glyph: b'K' }, // 'C' is the calculator's
        flags: AppFlags::NONE,
        build_code: clock_code,
    },
    App {
        // 7.5: Notes — list + editor over the SHARED notes_store. The
        // list re-reads the store on every line fetch, so a note created
        // by the agent or the terminal appears without any app-side cache
        // (acceptance gate 7). v1 editing is append + backspace with a
        // save button; the store's 20-slot bound surfaces as an editor
        // notice, never a silent drop (§9). Fullscreen like the others.
        name: "notes",
        icon: IconRef { glyph: b'N' },
        flags: AppFlags::NONE,
        build_code: notes_code,
    },
    App {
        // Native Apps 1: grouped, read-only views over the mounted fusionFS
        // backend, including virtio-blk when boot discovered a real disk.
        name: "files",
        icon: IconRef { glyph: b'F' },
        flags: AppFlags::NONE,
        build_code: files_code,
    },
    App {
        // Native Apps 2: six honest semantic-color image placeholders.
        name: "gallery",
        icon: IconRef { glyph: b'G' },
        flags: AppFlags::NONE,
        build_code: gallery_code,
    },
    App {
        // Native Apps 3: offline Brussels mock behind a future API-provider
        // boundary. No network support is implied by this registry entry.
        name: "weather",
        icon: IconRef { glyph: b'W' },
        flags: AppFlags::NONE,
        build_code: weather_code,
    },
    App {
        // Native Browser shell: tabs/history/omnibox are real; page loading is
        // explicitly the StubLoader placeholder, never a claimed web engine.
        name: "browser",
        icon: IconRef { glyph: b'B' },
        flags: AppFlags::NONE,
        build_code: browser_code,
    },
    App {
        // R4 Chat: native scrolling bubbles, real Glass input, and deterministic
        // mock-provider streaming. No generative or network inference is claimed.
        // The F3/no_std port additionally provides Chat, Work, and Enterprise in
        // apps::ai_chat_f3 with bounded buffers and explicit backend hooks.
        name: "ai_chat",
        icon: IconRef { glyph: b'A' },
        flags: AppFlags::NONE,
        build_code: ai_chat_code,
    },
    App {
        // R4 Memory: six canonical layers with inspect and confirmed deletion.
        name: "memory",
        icon: IconRef { glyph: b'M' },
        flags: AppFlags::NONE,
        build_code: memory_code,
    },
    App {
        // Suna: a visual encyclopedia browser, entirely offline. The ten
        // built-in articles live in src/platform/suna_data.rs (id, title,
        // subtitle, procedural picture spec, body, related slugs). Like
        // Browser/AI Chat/Memory this is a THIN ring-3 view: the blob holds
        // no article text, no query buffer, no scroll offset and no zoom
        // state — search keystrokes, taps, drags and the left-edge back
        // swipe are forwarded through SYS_TOOL and the kernel-side model
        // paints the frame (procedural header art, cards, article page).
        // No network support is implied by this registry entry.
        name: "suna",
        icon: IconRef { glyph: b'U' },
        flags: AppFlags::NONE,
        build_code: suna_code,
    },
    App {
        // Maps: the canonical registry name used by Home's registry-driven
        // grid and launch_named(). The RV64/F3 build enters the ported module
        // through apps::maps::launch_frame/cycle_frame; maps_code is the
        // ring-3 launcher view for this x86_64 registry implementation.
        name: "maps",
        icon: IconRef { glyph: b'P' },
        flags: AppFlags::NONE,
        build_code: maps_code,
    },
];

pub fn list_installed() -> &'static [App] {
    APPS
}

/// Registry index of an app by name (launcher UI, tests).
pub fn find_by_name(name: &str) -> Option<usize> {
    APPS.iter().position(|a| a.name == name)
}

// ---------------------------------------------------------------------------
// Running state
// ---------------------------------------------------------------------------

/// Events delivered to apps through SYS_UI_POLL_EVENT (6.5; consumed by
/// the 6.10 hello-window acceptance demo).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UiEvent {
    Tap { x: i32, y: i32 },
    Key(char),
    /// Physical modified key. Existing apps keep `Key`; Browser uses this for
    /// Ctrl shortcuts without changing the OSK's ordinary character stream.
    KeyMod { key: char, ctrl: bool, alt: bool, shift: bool },
    /// Classified mid-content swipe. x/y and dx/dy each travel as packed i32
    /// pairs in the fixed three-word event ABI.
    Swipe { x: i32, y: i32, dx: i32, dy: i32 },
    LongPress { x: i32, y: i32 },
    /// The surface was (re)created — repaint everything (relayout, 6.x).
    Repaint,
}

const fn pack_i32_pair(first: i32, second: i32) -> u64 {
    (first as u32 as u64) | ((second as u32 as u64) << 32)
}

impl UiEvent {
    /// ABI encoding for SYS_UI_POLL_EVENT's 24-byte buffer: [kind, a, b].
    /// Signed coords travel as two's-complement bit patterns.
    pub fn encode(self) -> [u64; 3] {
        match self {
            UiEvent::Tap { x, y } => [1, x as i64 as u64, y as i64 as u64],
            UiEvent::Key(c) => [2, c as u64, 0],
            UiEvent::KeyMod { key, ctrl, alt, shift } => [
                5,
                key as u64,
                (ctrl as u64) | ((alt as u64) << 1) | ((shift as u64) << 2),
            ],
            UiEvent::Swipe { x, y, dx, dy } => {
                [6, pack_i32_pair(x, y), pack_i32_pair(dx, dy)]
            }
            UiEvent::LongPress { x, y } => [3, x as i64 as u64, y as i64 as u64],
            UiEvent::Repaint => [4, 0, 0],
        }
    }
}

/// Per-app pending events. Fixed-size ring: no allocation on the input
/// path (§8), and a full queue drops NEW events — same reasoning as the
/// keyboard ring (bursty new input loses to ordered old input).
const EVENT_QUEUE_CAP: usize = 8;

struct Running {
    window: WindowId,
    task: u64,
    app: usize,
    /// Phys addresses of the surface frames (owned HERE — see module docs).
    frames: Vec<u64>,
    kva: u64,
    w: u32,
    h: u32,
    events: [Option<UiEvent>; EVENT_QUEUE_CAP],
    ev_head: usize,
    ev_tail: usize,
    /// Last time (uptime ms) the app made ANY UI syscall — the 6.7
    /// hang-watchdog's liveness signal. A wedged app is silent.
    last_progress_ms: u64,
}

impl Running {
    fn poll_event(&mut self) -> Option<UiEvent> {
        let ev = self.events[self.ev_head].take();
        if ev.is_some() {
            self.ev_head = (self.ev_head + 1) % EVENT_QUEUE_CAP;
        }
        ev
    }
}

static RUNNING: IrqSpinLock<[Option<Running>; compositor::MAX_WINDOWS]> =
    IrqSpinLock::new([None, None, None, None]);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppError {
    InvalidApp,
    /// spawn_user_task failed (degraded mode) or no surface slot free.
    Unavailable,
    NoSuchWindow,
}

/// Window owned by a running task (syscall layer: SYS_UI_PRESENT).
pub fn window_of_task(task_id: u64) -> Option<WindowId> {
    RUNNING
        .lock()
        .iter()
        .flatten()
        .find(|r| r.task == task_id)
        .map(|r| r.window)
}

/// Task owning `window` (test introspection: reading an app's exit code
/// after natural death, before sweep() drops the record).
pub fn task_of_window(window: WindowId) -> Option<u64> {
    RUNNING
        .lock()
        .iter()
        .flatten()
        .find(|r| r.window == window)
        .map(|r| r.task)
}

/// Frame list + dims for SYS_UI_SURFACE's aliasing (cloned; the lock is
/// not held across page-table surgery).
pub struct SurfaceAlias {
    pub frames: Vec<u64>,
    pub w: u32,
    pub h: u32,
}

pub fn surface_alias_request(task_id: u64) -> Option<SurfaceAlias> {
    RUNNING
        .lock()
        .iter()
        .flatten()
        .find(|r| r.task == task_id)
        .map(|r| SurfaceAlias {
            frames: r.frames.clone(),
            w: r.w,
            h: r.h,
        })
}

/// Count of running apps (test introspection).
pub fn running_count() -> usize {
    RUNNING.lock().iter().flatten().count()
}

/// Window of the running app named `name` (the input layer's Ctrl+`
/// chord looks up "terminal" this way).
pub fn window_of_app_name(name: &str) -> Option<WindowId> {
    RUNNING
        .lock()
        .iter()
        .flatten()
        .find(|r| APPS.get(r.app).is_some_and(|a| a.name == name))
        .map(|r| r.window)
}

/// Registry name owning a window, used by focus-aware system UI such as the
/// on-screen keyboard. The registry is static, so the returned name can borrow
/// it after the running-record lock is released.
pub fn name_for_window(window: WindowId) -> Option<&'static str> {
    RUNNING
        .lock()
        .iter()
        .flatten()
        .find(|r| r.window == window)
        .and_then(|r| APPS.get(r.app))
        .map(|entry| entry.name)
}

/// Queue an event for the app owning `window` (6.5 input layer).
/// Windows without a running record (compositor-only test fixtures)
/// silently absorb events — they have no reader. A full queue drops
/// the NEW event and says so (§9).
pub fn queue_event(window: WindowId, ev: UiEvent) {
    let mut r = RUNNING.lock();
    let Some(rec) = r.iter_mut().flatten().find(|r| r.window == window) else {
        return;
    };
    let next = (rec.ev_tail + 1) % EVENT_QUEUE_CAP;
    if next == rec.ev_head {
        println!("[warn] app window {}: event queue full — dropped {:?}", window, ev);
        return;
    }
    rec.events[rec.ev_tail] = Some(ev);
    rec.ev_tail = next;
}

/// Pop the oldest pending event of the app running as `task_id`
/// (SYS_UI_POLL_EVENT's read side).
pub fn poll_event_for_task(task_id: u64) -> Option<UiEvent> {
    let mut r = RUNNING.lock();
    let rec = r.iter_mut().flatten().find(|r| r.task == task_id)?;
    rec.poll_event()
}

/// Send an event to EVERY running app — the theme/accent switch's Repaint
/// broadcast (6.10). Window ids are collected under the lock and delivered
/// after it drops: queue_event re-locks RUNNING, and the caller
/// (compositor::set_theme/set_accent) holds no lock by then either.
pub fn broadcast_event(ev: UiEvent) {
    let windows: Vec<WindowId> = RUNNING.lock().iter().flatten().map(|r| r.window).collect();
    for w in windows {
        queue_event(w, ev);
    }
}

/// Pop by window id (kernel-side test hook; the syscall goes by task).
pub fn poll_event_window(window: WindowId) -> Option<UiEvent> {
    let mut r = RUNNING.lock();
    let rec = r.iter_mut().flatten().find(|r| r.window == window)?;
    rec.poll_event()
}

// ---------------------------------------------------------------------------
// Hang watchdog (6.7 fault containment)
// ---------------------------------------------------------------------------

/// An app silent (no UI syscall) for this long is hung. 5 s: long
/// enough that a legitimately busy frame never trips it, short enough
/// that a wedged app visibly dies (§9).
pub const HANG_TIMEOUT_MS: u64 = 5_000;

/// Liveness signal from the UI syscalls (any of them counts: an app
/// polling its event queue is alive, even when it has nothing to show).
pub fn note_progress(task_id: u64) {
    let now = crate::timer::uptime_ms();
    let mut r = RUNNING.lock();
    if let Some(rec) = r.iter_mut().flatten().find(|r| r.task == task_id) {
        rec.last_progress_ms = now;
    }
}

/// Kill every app that has been silent past HANG_TIMEOUT_MS. Called
/// from the idle loop with the real clock; tests call it with a mock
/// clock. The kill rides the normal teardown path (window closes,
/// task terminates, frames refund) — a hung app is just a dead app
/// with better PR (§9: every kill is logged).
pub fn watchdog_tick(now_ms: u64) {
    let mut hung: Vec<Running> = Vec::new();
    {
        let mut r = RUNNING.lock();
        for slot in r.iter_mut() {
            let silent = slot
                .as_ref()
                .is_some_and(|s| now_ms.saturating_sub(s.last_progress_ms) > HANG_TIMEOUT_MS);
            if silent {
                if let Some(rec) = slot.take() {
                    hung.push(rec);
                }
            }
        }
    }
    for rec in hung {
        let name = APPS.get(rec.app).map_or("?", |a| a.name);
        println!(
            "[watchdog] killing hung app '{}' ({} ms silent)",
            name,
            now_ms.saturating_sub(rec.last_progress_ms)
        );
        teardown(rec, true);
    }
}

// ---------------------------------------------------------------------------
// Launch / kill / sweep
// ---------------------------------------------------------------------------

/// Launch an app: allocate + map its surface, spawn its ring-3 task,
/// register + focus the window. ORDER IS LOAD-BEARING: the surface's
/// kernel-half mapping (slot 289) must exist BEFORE spawn_user_task
/// clones the kernel half, so the app's P4 shares it — the compositor
/// reads the surface through that KVA even while CR3 is the app's
/// (damage_window runs inside the app's SYS_UI_PRESENT). Every step
/// rolls back on failure (§9: a failed launch leaves no trace).
pub fn launch(app_idx: usize) -> Result<WindowId, AppError> {
    sweep(); // dead apps' windows close before new work starts
    let app = APPS.get(app_idx).ok_or(AppError::InvalidApp)?;
    let (sw, sh) = compositor::screen_dims().ok_or(AppError::Unavailable)?;
    if app.name == "maps" {
        let dimensions_fit = sw as usize >= crate::apps::maps::MAPS_MIN_WIDTH
            && sh as usize >= crate::apps::maps::MAPS_MIN_HEIGHT;
        let buffer_fits = crate::apps::maps::framebuffer_bytes(sw as usize, sh as usize)
            .is_some_and(|bytes| bytes >= crate::apps::maps::MAPS_MIN_FRAMEBUFFER_BYTES);
        if !dimensions_fit || !buffer_fits {
            println!("[warn] launch maps: a checked 240x240 ARGB8888 surface is required");
            return Err(AppError::Unavailable);
        }
    }
    let code = (app.build_code)();

    // 1. Surface first (frames + KVA mapping in the boot P4).
    let Some((kva, frames, slot)) = alloc_surface(sw, sh) else {
        return Err(AppError::Unavailable);
    };

    // 2. Spawn BLOCKED — clone_active_p4_for_user picks up the fresh
    //    kernel-half mapping above, so the app's P4 shares the surface window.
    //    Keeping the task off the run queue closes the preemption window in
    //    which its first SYS_UI_SURFACE could otherwise precede the RUNNING
    //    record below and spuriously fail with -ESRCH.
    let Some(task) = scheduler::spawn_user_task_blocked(app.name, &code) else {
        println!("[warn] launch {}: user-mode spawn unavailable", app.name);
        free_surface(kva, &frames);
        return Err(AppError::Unavailable);
    };

    // 3. Window + focus. Rollback unwinds task and surface.
    let window = match compositor::register_window_with_surface(
        app_idx as u32,
        app.flags.floatable,
        ExtSurface { kva: kva as usize, w: sw, h: sh },
    ) {
        Ok(w) => w,
        Err(_) => {
            scheduler::terminate_user_task(task);
            free_surface(kva, &frames);
            return Err(AppError::Unavailable);
        }
    };
    if compositor::focus(window).is_err() {
        let _ = compositor::kill(window);
        scheduler::terminate_user_task(task);
        free_surface(kva, &frames);
        return Err(AppError::Unavailable);
    }

    RUNNING.lock()[slot] = Some(Running {
        window,
        task,
        app: app_idx,
        frames,
        kva,
        w: sw,
        h: sh,
        events: [None; EVENT_QUEUE_CAP],
        ev_head: 0,
        ev_tail: 0,
        last_progress_ms: crate::timer::uptime_ms(),
    });
    // Commit point: the surface, window, focus, and task-to-window record all
    // exist. Only now may the app become Ready and enter its first syscall.
    // The RUNNING guard has dropped, so an immediate switch cannot deadlock.
    scheduler::wake(task);
    Ok(window)
}

/// Allocate a screen-sized surface: frames from the pool, mapped
/// contiguously at KVA_BASE + slot*STRIDE in the boot P4, zeroed.
/// Returns (kva, frame phys list, running-slot index).
fn alloc_surface(sw: u32, sh: u32) -> Option<(u64, Vec<u64>, usize)> {
    let bytes = (sw as usize) * (sh as usize) * 4;
    let pages = bytes.div_ceil(FRAME_SIZE);
    let surfaced = RUNNING.lock().iter().flatten().count();
    if surfaced >= MAX_RUNNING_SURFACED {
        println!("[warn] launch: surface budget reached ({} apps)", surfaced);
        return None;
    }
    let slot = {
        let r = RUNNING.lock();
        r.iter().position(|s| s.is_none())?
    };
    let kva = KVA_BASE + slot as u64 * KVA_STRIDE;

    let mut frames: Vec<u64> = Vec::with_capacity(pages);
    {
        let mut alloc = FRAME_ALLOCATOR.lock();
        let mut mapper = Mapper::for_current(&mut alloc);
        for i in 0..pages {
            let Some(frame) = mapper.allocator().alloc_frame() else {
                println!("[warn] launch: frame allocator exhausted");
                teardown_mapping(&mut mapper, kva, &frames);
                return None;
            };
            let phys = frame.start_address() as u64;
            if mapper
                .map_to(
                    VirtAddr::new(kva + (i as u64) * FRAME_SIZE as u64),
                    PhysAddr::new(phys),
                    PageFlags::PRESENT | PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
                )
                .is_err()
            {
                mapper.allocator().dealloc_frame(frame);
                teardown_mapping(&mut mapper, kva, &frames);
                return None;
            }
            frames.push(phys);
        }
    }
    // SAFETY: `bytes` bytes are mapped writable at kva
    // (pages * FRAME_SIZE >= bytes), exclusively owned here.
    unsafe {
        core::ptr::write_bytes(kva as *mut u8, 0, bytes);
    }
    Some((kva, frames, slot))
}

/// Unmap + dealloc a surface (launch rollback, kill, sweep).
fn free_surface(kva: u64, frames: &[u64]) {
    let mut alloc = FRAME_ALLOCATOR.lock();
    let mut mapper = Mapper::for_current(&mut alloc);
    teardown_mapping(&mut mapper, kva, frames);
}

/// Unmap the KVA window and return its frames to the allocator. Boot-P4
/// only (launch failure path, kill, sweep).
fn teardown_mapping(mapper: &mut Mapper, kva: u64, frames: &[u64]) {
    for (i, phys) in frames.iter().enumerate() {
        let _ = mapper.unmap(VirtAddr::new(kva + (i as u64) * FRAME_SIZE as u64));
        mapper
            .allocator()
            .dealloc_frame(Frame::containing_address(*phys as usize));
    }
}

/// Kill a running app through the substrate API: window Closing -> Dead,
/// user task terminated, surface frames returned. The whole lifecycle in
/// one call — the launcher never leaves a half-torn-down app.
pub fn kill(window: WindowId) -> Result<(), AppError> {
    let rec = {
        let mut r = RUNNING.lock();
        let idx = r
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.window == window))
            .ok_or(AppError::NoSuchWindow)?;
        r[idx].take().unwrap()
    };
    teardown(rec, true);
    Ok(())
}

/// Close windows whose task died on its own (SYS_EXIT, #PF kill, 6.7's
/// watchdog). Lazy like 5.6.5's reaping: called from launch() and from
/// the tests; cheap enough to call from the shell's tick later.
pub fn sweep() {
    // Collect first, teardown after: teardown takes compositor/paging
    // locks and must not hold RUNNING.
    let mut dead: Vec<Running> = Vec::new();
    {
        let mut r = RUNNING.lock();
        for slot in r.iter_mut() {
            if slot.as_ref().is_some_and(|s| scheduler::task_is_dead(s.task)) {
                dead.push(slot.take().unwrap());
            }
        }
    }
    for rec in dead {
        teardown(rec, false);
    }
}

fn teardown(rec: Running, terminate: bool) {
    // 1. Window out of the compositor FIRST — after this, nothing reads
    //    the surface frames through the compositor.
    let _ = compositor::kill(rec.window);
    // 2. Stop the task (no-op when it already died naturally).
    if terminate {
        scheduler::terminate_user_task(rec.task);
    }
    // 3. Unmap + free the frames. The dead task's P4 still aliases them
    //    at USER_SURFACE_BASE — harmless (never executed; the reaper's
    //    exclusion range skips exactly those leaves).
    free_surface(rec.kva, &rec.frames);
    println!(
        "[info] app: {} torn down (window {}, task {})",
        APPS[rec.app].name, rec.window, rec.task
    );
}

// ---------------------------------------------------------------------------
// The bundled apps' code blobs (user_emit)
// ---------------------------------------------------------------------------

/// hello-window — the 6.10 acceptance demo, proving the WHOLE substrate
/// end-to-end from a real ring-3 app:
/// * acquires its surface (SYS_UI_SURFACE) and resolves EVERY color
///   through SYS_UI_TOKEN (semantic tokens — §2 binds app code too),
/// * fills its background (Surface), draws the title via SYS_UI_DRAW_TEXT
///   (the ABI's text primitive) and a 100x100 accent rect at (50, 60),
/// * presents exactly what changed (damage discipline, §6.4),
/// * then lives in a POLL_EVENT loop: a Tap toggles the rect between
///   Accent and Success (the 6.5 input path); a Repaint broadcast
///   (theme/accent switch, 6.6) re-resolves every token and redraws.
///
/// Blob layout: a classic rbp frame — [rbp-24] the 24-byte UiSurfaceInfo,
/// [rbp-56] the 24-byte event slot, [rbp-64] the resolved background
/// color. rbx = surface VA, r12 = width, r13 = height, r14 = current rect
/// color, r15 = its alternate. Every register but rax survives a syscall
/// (the stub saves the full set), so state lives in registers across
/// calls. The whole blob is ~300 bytes — one page, easily.
fn hello_window_code() -> Vec<u8> {
    use crate::syscall as sc;
    let mut e = Emit::new();

    // ---- prologue: stack frame + surface acquisition ----
    e.mov_rbp_rsp();
    e.sub_rsp_imm8(64);
    e.lea_rdi_rbp(-24); // arg0 = &UiSurfaceInfo
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    // SYSCALL restores user RFLAGS — the CPU sets NO flags on the return
    // value, so test rax explicitly before the signed branch.
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24); // rbx = info.va
    e.mov_r12_at_rbp(-16); // r12 = info.width
    e.mov_r13_at_rbp(-8); //  r13 = info.height
    let call_resolve_0 = e.call_rel32();
    let call_redraw_0 = e.call_rel32();

    // ---- event loop ----
    let loop_top = e.pos();
    e.lea_rdi_rbp(-56); // arg0 = &event
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1); // 1 = an event was delivered
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-56); // rax = event kind
    e.cmp_rax_imm8(1); // 1 = Tap
    let to_check_repaint = e.jne_rel32();
    // Tap: swap the rect's two colors, redraw just the rect, present it.
    e.xchg_r14_r15();
    let call_rect_1 = e.call_rel32();
    e.mov_edi_imm32(50);
    e.mov_esi_imm32(60);
    e.mov_edx_imm32(100);
    e.mov_r10d_imm32(100);
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    let tap_back = e.jmp_rel32();
    // Not a tap: a Repaint broadcast (kind 4)? Anything else is ignored.
    let check_repaint = e.pos();
    e.cmp_rax_imm8(4);
    let to_loop_top_1 = e.jne_rel32();
    let call_resolve_1 = e.call_rel32();
    let call_redraw_1 = e.call_rel32();
    let repaint_back = e.jmp_rel32();
    // No event pending: park until the next timeslice.
    let yield_pad = e.pos();
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();

    // ---- fail: exit(1) ----
    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();

    // ---- resolve_colors: Surface -> [rbp-64], Accent -> r14, Success -> r15
    let resolve_colors = e.pos();
    e.mov_edi_imm32(Token::Surface as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_at_rbp_rax(-64);
    e.mov_edi_imm32(Token::Accent as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_r14_rax();
    e.mov_edi_imm32(Token::Success as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_r15_rax();
    e.ret();

    // ---- redraw_all: bg fill + title + rect + present(everything) ----
    let redraw_all = e.pos();
    e.mov_rcx_r12();
    e.imul_rcx_r13(); // rcx = w * h (pixel count)
    e.xor_edx_edx(); //  rdx = pixel index
    let fill_top = e.pos();
    e.cmp_rdx_rcx();
    let fill_done = e.jae_rel32();
    e.mov_eax_at_rbp(-64); // the resolved Surface pixel
    e.mov_at_rbx_rdx4_eax();
    e.inc_rdx();
    let fill_back = e.jmp_rel32();
    let fill_done_pos = e.pos();
    // Title: draw_text(16, 16, 28 px display, TextPrimary, "Hello Window").
    e.mov_edi_imm32(16);
    e.mov_esi_imm32(16);
    e.mov_edx_imm32(canvas::DISPLAY_SIZE as u32); // 28 px display
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    let msg_ref = e.lea_r8_rip_rel32();
    e.mov_r9d_imm32(12); // len("Hello Window")
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    let call_rect_0 = e.call_rel32();
    e.xor_edi_edi(); // present(0, 0, w, h)
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    // ---- draw_rect: 100x100 at (50, 60) in r14d; clobbers rax/rdx/rdi/rsi ----
    let draw_rect = e.pos();
    e.xor_edi_edi(); // row = 0
    let row_top = e.pos();
    e.cmp_edi_imm8(100);
    let row_done = e.jae_rel32();
    e.lea_rax_rdi_imm8(60); // y = 60 + row
    e.imul_rax_r12(); //      y * width
    e.add_rax_imm8(50); //    + x0
    e.lea_rdx_rbx_rax4(); // rdx = &pixel(50, 60 + row)
    e.xor_esi_esi(); // col = 0
    let col_top = e.pos();
    e.cmp_esi_imm8(100);
    let col_done = e.jae_rel32();
    e.mov_at_rdx_rsi4_r14d();
    e.inc_esi();
    let col_back = e.jmp_rel32();
    let col_done_pos = e.pos();
    e.inc_edi();
    let row_back = e.jmp_rel32();
    let row_done_pos = e.pos();
    e.ret();

    // ---- embedded data + the single patch pass ----
    let msg = e.pos();
    e.bytes(b"Hello Window");

    e.patch_to(to_fail, fail);
    e.patch_to(to_yield, yield_pad);
    e.patch_to(to_check_repaint, check_repaint);
    e.patch_to(tap_back, loop_top);
    e.patch_to(to_loop_top_1, loop_top);
    e.patch_to(repaint_back, loop_top);
    e.patch_to(yield_back, loop_top);
    e.patch_to(call_resolve_0, resolve_colors);
    e.patch_to(call_resolve_1, resolve_colors);
    e.patch_to(call_redraw_0, redraw_all);
    e.patch_to(call_redraw_1, redraw_all);
    e.patch_to(call_rect_0, draw_rect);
    e.patch_to(call_rect_1, draw_rect);
    e.patch_to(fill_done, fill_done_pos);
    e.patch_to(fill_back, fill_top);
    e.patch_to(row_done, row_done_pos);
    e.patch_to(row_back, row_top);
    e.patch_to(col_done, col_done_pos);
    e.patch_to(col_back, col_top);
    e.patch_to(msg_ref, msg);
    e.finish()
}

/// exit-stub: SYS_EXIT(0) immediately — the natural-death fixture.
fn exit_stub_code() -> Vec<u8> {
    let mut e = Emit::new();
    e.xor_edi_edi();
    e.mov_eax_imm32(crate::arch::x86_64::syscall::SYS_EXIT as u32);
    e.syscall();
    e.finish()
}

/// hang-stub: `jmp $` (EB FE) — an unconditional jump to itself. Never
/// yields, never syscalls, never exits: the 6.7 watchdog fixture.
fn hang_stub_code() -> Vec<u8> {
    alloc::vec![0xEB, 0xFE]
}

/// tool-stub (7.9): ten checks over the SYS_TOOL channel, then
/// SYS_EXIT(0); on a mismatch it exits with the 1-based check number.
/// The kernel-side test asserts exit code 0 and then verifies the
/// GLOBAL effects (theme dark, accent blue, one note in the store) —
/// the app proves the return values, the kernel proves the world.
fn tool_stub_code() -> Vec<u8> {
    use crate::arch::x86_64::syscall::{
        SYS_EXIT, SYS_TOOL, TOOL_NOTE, TOOL_OPEN_APP, TOOL_SEARCH, TOOL_SET_ACCENT, TOOL_SET_THEME,
    };
    const NOTE: &[u8] = b"agent-stub note"; // 15 bytes
    const QUERY: &[u8] = b"agent-stub"; // 10 bytes
    const EXIT_APP: &[u8] = b"exit-stub"; // 9 bytes
    const NONSENSE: &[u8] = b"nonsense-app"; // 12 bytes

    let mut e = Emit::new();
    // (patch position, check number) — every failure exit is emitted at
    // the end, after the success path.
    let mut fails: Vec<(usize, u32)> = Vec::new();
    let mut leas: Vec<usize> = Vec::new();

    // -- 1: set_theme(Dark) -> 0 -----------------------------------------
    e.mov_edi_imm32(TOOL_SET_THEME as u32);
    e.xor_esi_esi();
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    fails.push((e.jne_rel32(), 1));

    // -- 2: set_accent(Blue) -> 0 ----------------------------------------
    e.mov_edi_imm32(TOOL_SET_ACCENT as u32);
    e.mov_esi_imm32(1);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    fails.push((e.jne_rel32(), 2));

    // -- 3: set_theme(99) -> -EINVAL (-22) --------------------------------
    e.mov_edi_imm32(TOOL_SET_THEME as u32);
    e.mov_esi_imm32(99);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.cmp_rax_imm8(-22);
    fails.push((e.jne_rel32(), 3));

    // -- 4: note("agent-stub note") -> id >= 0 ----------------------------
    e.mov_edi_imm32(TOOL_NOTE as u32);
    leas.push(e.lea_rsi_rip_rel32()); // -> NOTE
    e.mov_edx_imm32(NOTE.len() as u32);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    fails.push((e.js_rel32(), 4));

    // -- 5: note(len 0) -> -EINVAL ----------------------------------------
    e.mov_edi_imm32(TOOL_NOTE as u32);
    leas.push(e.lea_rsi_rip_rel32()); // -> NOTE (content irrelevant)
    e.xor_edx_edx();
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.cmp_rax_imm8(-22);
    fails.push((e.jne_rel32(), 5));

    // -- 6: search("agent-stub") -> exactly 1 (the note from check 4) -----
    e.mov_edi_imm32(TOOL_SEARCH as u32);
    leas.push(e.lea_rsi_rip_rel32()); // -> QUERY
    e.mov_edx_imm32(QUERY.len() as u32);
    e.mov_rax_rsp();
    e.sub_rax_imm32(512); // the fixed OUT buffer, on our own stack
    e.mov_r10_rax();
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    fails.push((e.jne_rel32(), 6));

    // -- 7: search with a wild OUT pointer -> -EFAULT (-14) ---------------
    e.mov_edi_imm32(TOOL_SEARCH as u32);
    leas.push(e.lea_rsi_rip_rel32()); // -> QUERY
    e.mov_edx_imm32(QUERY.len() as u32);
    e.mov_r10d_imm32(0xDEAD_BEEF);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.cmp_rax_imm8(-14);
    fails.push((e.jne_rel32(), 7));

    // -- 8: open_app("exit-stub") -> window id >= 0 -----------------------
    e.mov_edi_imm32(TOOL_OPEN_APP as u32);
    leas.push(e.lea_rsi_rip_rel32()); // -> EXIT_APP
    e.mov_edx_imm32(EXIT_APP.len() as u32);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    fails.push((e.js_rel32(), 8));

    // -- 9: open_app("nonsense-app") -> -ENOENT (-2) ----------------------
    e.mov_edi_imm32(TOOL_OPEN_APP as u32);
    leas.push(e.lea_rsi_rip_rel32()); // -> NONSENSE
    e.mov_edx_imm32(NONSENSE.len() as u32);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.cmp_rax_imm8(-2);
    fails.push((e.jne_rel32(), 9));

    // -- 10: unknown tool id -> -EINVAL ------------------------------------
    e.mov_edi_imm32(99);
    e.mov_eax_imm32(SYS_TOOL as u32);
    e.syscall();
    e.cmp_rax_imm8(-22);
    fails.push((e.jne_rel32(), 10));

    // -- success: exit 0 ---------------------------------------------------
    e.xor_edi_edi();
    e.mov_eax_imm32(SYS_EXIT as u32);
    e.syscall();

    // -- failure exits (one per check, patched from above) -----------------
    for (at, check) in fails {
        e.patch_to_here(at);
        e.mov_edi_imm32(check);
        e.mov_eax_imm32(SYS_EXIT as u32);
        e.syscall();
    }

    // -- embedded string data; resolve the lea placeholders ----------------
    let strings: [&[u8]; 6] = [NOTE, NOTE, QUERY, QUERY, EXIT_APP, NONSENSE];
    for (at, data) in leas.into_iter().zip(strings) {
        let pos = e.pos();
        e.bytes(data);
        e.patch_to(at, pos);
    }
    e.finish()
}

/// terminal (7.8): a thin ring-3 VIEW over apps::terminal_model. The
/// blob owns NO scrollback — it forwards every key (TOOL_TERM_KEY),
/// fetches the layout (TOOL_TERM_LAYOUT) and one line per row
/// (TOOL_TERM_LINE), paints, and presents.
///
/// Rendering contract (shared with the model): lines are at most 64
/// bytes, one row is 24 px (17 px body advance 9 px), the newest
/// `visible = min(scroll_count, height/24 - 1)` output lines are drawn
/// top-aligned at rows 0..visible, and the input line sits at row
/// `visible` as "> " (Accent) + text (TextPrimary) + a "_" caret
/// (Accent) at x = 18 + len*9. A keystroke repaints the whole surface —
/// a deliberate v1 tradeoff (§6.4's damage discipline bows to ~270
/// bytes of blob simplicity; the surface is small and the compositor's
/// per-app cap bounds the cost).
///
/// Blob layout: a classic rbp frame, 192 bytes — [rbp-24] UiSurfaceInfo,
/// [rbp-48] the event slot, [rbp-64] the layout {count, input_len},
/// [rbp-72] the resolved Bg pixel, [rbp-96] first visible line index,
/// [rbp-104] visible count, [rbp-184] the 72-byte line buffer
/// {len, 64 bytes}. rbx = surface VA, r12 = width, r13 = height,
/// r14 = line cursor, r15 = end index. Every register but rax survives
/// a syscall (the stub saves the full set) — the input row's y lives in
/// rsi across the three draw_text calls.
fn terminal_code() -> Vec<u8> {
    use crate::syscall as sc;
    let mut e = Emit::new();

    // ---- prologue: stack frame + surface acquisition ----
    e.mov_rbp_rsp();
    e.sub_rsp_imm32(192);
    e.lea_rdi_rbp(-24); // arg0 = &UiSurfaceInfo
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    // SYSCALL restores user RFLAGS — the CPU sets NO flags on the return
    // value, so test rax explicitly before the signed branch.
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24); // rbx = info.va
    e.mov_r12_at_rbp(-16); // r12 = info.width
    e.mov_r13_at_rbp(-8); //  r13 = info.height
    // Resolve the ONE pixel color the blob stores raw: the Bg fill. Text
    // colors are passed to draw_text as TOKEN RAWS (the syscall resolves
    // them per call — repaint-on-theme needs no cached text color).
    e.xor_edi_edi(); // Token::Bg = 0
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_at_rbp_rax(-72);
    let call_render_0 = e.call_rel32();

    // ---- event loop ----
    let loop_top = e.pos();
    e.lea_rdi_rbp(-48); // arg0 = &event
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1); // 1 = an event was delivered
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-48); // rax = event kind
    e.cmp_rax_imm8(2); // 2 = Key
    let to_check_repaint = e.jne_rel32();
    // Key: forward the char (event.a) to the kernel-side model, repaint.
    e.mov_edi_imm32(sc::TOOL_TERM_KEY as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let call_render_1 = e.call_rel32();
    let key_back = e.jmp_rel32();
    // Not a key: a Repaint broadcast (kind 4)? Re-resolve Bg, redraw.
    // Anything else is ignored.
    let check_repaint = e.pos();
    e.cmp_rax_imm8(4);
    let to_loop_top_1 = e.jne_rel32();
    e.xor_edi_edi(); // Token::Bg = 0
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_at_rbp_rax(-72);
    let call_render_2 = e.call_rel32();
    let repaint_back = e.jmp_rel32();
    // No event pending: park until the next timeslice.
    let yield_pad = e.pos();
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();

    // ---- fail: exit(1) ----
    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();

    // ---- render: layout -> geometry -> bg fill -> rows -> input ----
    let render = e.pos();
    // layout = { scroll_count, input_len } into [rbp-64]
    e.mov_edi_imm32(sc::TOOL_TERM_LAYOUT as u32);
    e.lea_rsi_rbp(-64);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    // visible = min(scroll_count, height/24 - 1); start = count - visible.
    // h*171/4096 equals floor(h/24) for every supported panel height.
    e.mov_rax_r13();
    e.imul_rax_rax_imm32(171);
    e.shr_rax_imm8(12);
    e.sub_rax_imm32(1); // one row is reserved for the input line
    e.mov_rcx_at_rbp(-64); // rcx = scroll_count
    e.cmp_rcx_rax();
    let vis_done = e.jbe_rel32(); // count <= max: visible = count already
    e.mov_rcx_rax(); // else: visible = max rows
    let vis_done_pos = e.pos();
    e.mov_at_rbp_rcx(-104); // [rbp-104] = visible
    e.mov_rax_at_rbp(-64);
    e.sub_rax_rcx(); // rax = start = count - visible
    e.mov_at_rbp_rax(-96);
    // Bg fill: rep stosd over w*h dwords. DF=0 is guaranteed (the ABI
    // requires it, the blob never sets it, and the syscall FMASK clears
    // it on every kernel re-entry).
    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13(); // rcx = w * h
    e.mov_eax_at_rbp(-72); // the resolved Bg pixel
    e.rep_stosd();
    // Rows: r14 walks absolute line indices start..start+visible.
    e.mov_r14_at_rbp(-96); // r14 = start
    e.mov_r15_at_rbp(-104); // r15 = visible...
    e.add_r15_r14(); //      ... + start = end
    let line_loop = e.pos();
    e.cmp_r14_r15();
    let lines_done = e.jae_rel32();
    // Fetch line r14 into the [rbp-184] buffer.
    e.mov_edi_imm32(sc::TOOL_TERM_LINE as u32);
    e.mov_rsi_r14();
    e.lea_rdx_rbp32(-184); // line buffer is past -128: disp32 form
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    // draw_text(0, (r14 - start) * 24, 17 px body, TextPrimary, bytes, len)
    e.mov_rax_r14();
    e.sub_rax_at_rbp(-96); // row index
    e.imul_rax_rax_imm32(24); // y = row * 24
    e.mov_rsi_rax();
    e.xor_edi_edi(); // x = 0
    e.mov_edx_imm32(canvas::BODY_SIZE as u32); // 17 px body
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    e.lea_r8_rbp32(-176); // the 64 line bytes (past the len field)
    e.mov_r9_at_rbp32(-184); // len
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    e.inc_r14();
    let line_back = e.jmp_rel32();
    let lines_done_pos = e.pos();
    // Input row: index == scroll_count fetches the line being edited.
    e.mov_edi_imm32(sc::TOOL_TERM_LINE as u32);
    e.mov_rsi_at_rbp(-64);
    e.lea_rdx_rbp32(-184); // line buffer is past -128: disp32 form
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    // y = visible * 24; rsi survives every syscall below (only rax is
    // clobbered by the stub) — set it ONCE for all three draws.
    e.mov_rax_at_rbp(-104);
    e.imul_rax_rax_imm32(24);
    e.mov_rsi_rax();
    // "> " at x = 0 in Accent.
    e.xor_edi_edi();
    e.mov_edx_imm32(canvas::BODY_SIZE as u32);
    e.mov_r10d_imm32(Token::Accent as u32);
    let prompt_ref = e.lea_r8_rip_rel32();
    e.mov_r9d_imm32(2);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    // The input text starts one 24 px role slot after the prompt and is
    // skipped when empty (draw_text rejects len 0 with -EINVAL).
    e.mov_rax_at_rbp32(-184); // len
    e.test_rax_rax();
    let to_caret = e.jz_rel32();
    e.mov_edi_imm32(24); // grid-aligned slot after the two-char prompt
    e.mov_edx_imm32(canvas::BODY_SIZE as u32);
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    e.lea_r8_rbp32(-176);
    e.mov_r9_at_rbp32(-184);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    // The caret "_" follows the input text from the same 24 px slot.
    let caret = e.pos();
    e.mov_rax_at_rbp32(-184);
    e.imul_rax_rax_imm8(9);
    e.add_rax_imm8(24);
    e.mov_rdi_rax();
    e.mov_edx_imm32(canvas::BODY_SIZE as u32);
    e.mov_r10d_imm32(Token::Accent as u32);
    let caret_ref = e.lea_r8_rip_rel32();
    e.mov_r9d_imm32(1);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    // present(0, 0, w, h) — the documented v1 full-redraw tradeoff.
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    // ---- embedded data + the single patch pass ----
    let prompt_str = e.pos();
    e.bytes(b"> ");
    let caret_str = e.pos();
    e.bytes(b"_");

    e.patch_to(to_fail, fail);
    e.patch_to(to_yield, yield_pad);
    e.patch_to(to_check_repaint, check_repaint);
    e.patch_to(key_back, loop_top);
    e.patch_to(to_loop_top_1, loop_top);
    e.patch_to(repaint_back, loop_top);
    e.patch_to(yield_back, loop_top);
    e.patch_to(call_render_0, render);
    e.patch_to(call_render_1, render);
    e.patch_to(call_render_2, render);
    e.patch_to(vis_done, vis_done_pos);
    e.patch_to(lines_done, lines_done_pos);
    e.patch_to(line_back, line_loop);
    e.patch_to(to_caret, caret);
    e.patch_to(prompt_ref, prompt_str);
    e.patch_to(caret_ref, caret_str);
    e.finish()
}


/// settings (7.4): a grouped toggle list over the settings store. The
/// blob holds NO copy of the state worth trusting: every redraw starts
/// with four TOOL_SETTINGS_GET calls packed into r14 (bit0 theme,
/// bits2:1 accent, bit3 reduced motion, bit4 sound), and every tap
/// writes through SYS_TOOL first — the redraw then re-reads the store,
/// so a rejected write simply shows the old value (honest UI, §9).
///
/// Layout (§2's spacing rules): title at (16,16) S20; four 32 px rows
/// at y = 48 + i*32; label at x=16 in TextPrimary, value at x=200 in
/// Accent. A tap anywhere on a row band toggles/cycles it; taps above
/// the list or past row 3 are ignored (y - 48 wraps huge for y < 48 and
/// the unsigned jae catches both edges).
///
/// Blob layout: a classic rbp frame, 64 bytes — [rbp-24] UiSurfaceInfo,
/// [rbp-48] the event slot, [rbp-56] the resolved Surface pixel.
/// rbx = surface VA, r12 = width, r13 = height, r14 = the packed state.
/// Every register but rax survives a syscall (the stub saves the full
/// set), so r14 lives across the whole redraw.
fn settings_code() -> Vec<u8> {
    use crate::syscall as sc;
    let mut e = Emit::new();
    // Every string reference is a rip-relative lea placeholder; the data
    // block at the end resolves them (same discipline as tool-stub).
    let mut strs: Vec<(usize, &'static [u8])> = Vec::new();

    // ---- prologue: stack frame + surface acquisition ----
    e.mov_rbp_rsp();
    e.sub_rsp_imm32(144); // event/state + 72-byte Device Info line buffer
    e.lea_rdi_rbp(-24); // arg0 = &UiSurfaceInfo
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    // SYSCALL restores user RFLAGS — the CPU sets NO flags on the return
    // value, so test rax explicitly before the signed branch.
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24); // rbx = info.va
    e.mov_r12_at_rbp(-16); // r12 = info.width
    e.mov_r13_at_rbp(-8); //  r13 = info.height
    let call_refresh_0 = e.call_rel32();

    // ---- event loop ----
    let loop_top = e.pos();
    e.lea_rdi_rbp(-48); // arg0 = &event
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1); // 1 = an event was delivered
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-48); // rax = event kind
    e.cmp_rax_imm8(1); // 1 = Tap
    let to_check_repaint = e.jne_rel32();

    // Tap: row = (y - 48) >> 5; valid rows are 0..4 (y in [48, 176)).
    e.mov_rax_at_rbp(-32); // event.b = y
    e.sub_rax_imm32(48);
    e.shr_rax_imm8(5);
    e.cmp_rax_imm8(4);
    let tap_ignore = e.jae_rel32();
    e.cmp_rax_imm8(0);
    let row_theme = e.jz_rel32();
    e.cmp_rax_imm8(1);
    let row_accent = e.jz_rel32();
    e.cmp_rax_imm8(2);
    let row_reduced = e.jz_rel32();
    // Row 3 (fall-through): sound — new = ~old bit4.
    e.mov_rax_r14();
    e.shr_rax_imm8(4);
    e.and_rax_imm8(1);
    e.xor_rax_imm8(1);
    e.mov_edi_imm32(sc::TOOL_SET_SOUND as u32);
    e.mov_rsi_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let sound_done = e.jmp_rel32();

    // Row 0: theme — new = ~old bit0.
    let t_theme = e.pos();
    e.mov_rax_r14();
    e.and_rax_imm8(1);
    e.xor_rax_imm8(1);
    e.mov_edi_imm32(sc::TOOL_SET_THEME as u32);
    e.mov_rsi_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let theme_done = e.jmp_rel32();

    // Row 1: accent — new = (old + 1) mod 3.
    let t_accent = e.pos();
    e.mov_rax_r14();
    e.shr_rax_imm8(1);
    e.and_rax_imm8(3);
    e.cmp_rax_imm8(2);
    let acc_wrap = e.jz_rel32();
    e.add_rax_imm8(1);
    let acc_go = e.jmp_rel32();
    let acc_wrap_pos = e.pos();
    e.mov_eax_imm32(0);
    let acc_go_pos = e.pos();
    e.mov_edi_imm32(sc::TOOL_SET_ACCENT as u32);
    e.mov_rsi_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let accent_done = e.jmp_rel32();

    // Row 2: reduced motion — new = ~old bit3.
    let t_reduced = e.pos();
    e.mov_rax_r14();
    e.shr_rax_imm8(3);
    e.and_rax_imm8(1);
    e.xor_rax_imm8(1);
    e.mov_edi_imm32(sc::TOOL_SET_REDUCED_MOTION as u32);
    e.mov_rsi_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let reduced_done = e.jmp_rel32();

    // A write landed: re-read the store and redraw. (Theme/accent also
    // broadcast a Repaint through the compositor — idempotent redraw.)
    let after_set = e.pos();
    let call_refresh_1 = e.call_rel32();
    let after_set_back = e.jmp_rel32();

    // Not a tap: a Repaint broadcast (kind 4)? Anything else is ignored.
    let check_repaint = e.pos();
    e.cmp_rax_imm8(4);
    let to_loop_1 = e.jne_rel32();
    let call_refresh_2 = e.call_rel32();
    let repaint_back = e.jmp_rel32();

    // No event pending: park until the next timeslice.
    let yield_pad = e.pos();
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();

    // ---- fail: exit(1) ----
    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();

    // ---- refresh: resolve bg, GET the four keys, paint, present ----
    let refresh = e.pos();
    e.mov_edi_imm32(Token::Surface as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_at_rbp_rax(-56); // the resolved Surface pixel
    // r14 = packed state: bit0 theme, bits2:1 accent, bit3 reduced, bit4 sound
    e.mov_edi_imm32(sc::TOOL_SETTINGS_GET as u32);
    e.xor_esi_esi(); // Key::Theme = 0
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.mov_r14_rax();
    e.mov_edi_imm32(sc::TOOL_SETTINGS_GET as u32);
    e.mov_esi_imm32(1); // Key::Accent
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.shl_rax_imm8(1);
    e.or_r14_rax();
    e.mov_edi_imm32(sc::TOOL_SETTINGS_GET as u32);
    e.mov_esi_imm32(2); // Key::ReducedMotion
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.shl_rax_imm8(3);
    e.or_r14_rax();
    e.mov_edi_imm32(sc::TOOL_SETTINGS_GET as u32);
    e.mov_esi_imm32(3); // Key::Sound
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.shl_rax_imm8(4);
    e.or_r14_rax();
    // Bg fill: rep stosd over w*h dwords (DF=0: the ABI requires it, the
    // blob never sets it, the syscall FMASK clears it on re-entry).
    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13();
    e.mov_eax_at_rbp(-56);
    e.rep_stosd();
    // Title.
    e.mov_edi_imm32(16);
    e.mov_esi_imm32(8);
    e.mov_edx_imm32(canvas::DISPLAY_SIZE as u32); // 28 px display
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    let lea = e.lea_r8_rip_rel32();
    strs.push((lea, b"Settings"));
    e.mov_r9d_imm32(8);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();

    // The four rows use 32 px start-to-start spacing on the 8 px grid.
    // Value strings: row 0 dark/light, row 1 coral/blue/green, rows 2-3
    // off/on. Per-row branch targets are all LOCAL, so they patch inside
    // the loop; only the rip-relative string leas defer to the end.
    const ROW_Y: [u32; 4] = [48, 80, 112, 144];
    const LABELS: [&'static [u8]; 4] =
        [b"Theme", b"Accent", b"Reduced motion", b"Sound"];
    for row in 0..4 {
        // Label in TextPrimary.
        e.mov_edi_imm32(16);
        e.mov_esi_imm32(ROW_Y[row]);
        e.mov_edx_imm32(canvas::BODY_SIZE as u32); // 17 px body
        e.mov_r10d_imm32(Token::TextPrimary as u32);
        let lea = e.lea_r8_rip_rel32();
        strs.push((lea, LABELS[row]));
        e.mov_r9d_imm32(LABELS[row].len() as u32);
        e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
        e.syscall();
        // Extract this row's field from r14.
        e.mov_rax_r14();
        match row {
            0 => {
                e.and_rax_imm8(1);
            }
            1 => {
                e.shr_rax_imm8(1);
                e.and_rax_imm8(3);
            }
            2 => {
                e.shr_rax_imm8(3);
                e.and_rax_imm8(1);
            }
            _ => {
                e.shr_rax_imm8(4);
                e.and_rax_imm8(1);
            }
        }
        let jz_zero = e.jz_rel32();
        let mut draw_jmps: Vec<usize> = Vec::new();
        if row == 1 {
            // Fall-through is 2 = green; 1 = blue and 0 = coral jump in.
            e.cmp_rax_imm8(1);
            let jz_one = e.jz_rel32();
            let lea = e.lea_r8_rip_rel32();
            strs.push((lea, b"green"));
            e.mov_r9d_imm32(5);
            draw_jmps.push(e.jmp_rel32());
            let one_pos = e.pos();
            let lea = e.lea_r8_rip_rel32();
            strs.push((lea, b"blue"));
            e.mov_r9d_imm32(4);
            draw_jmps.push(e.jmp_rel32());
            e.patch_to(jz_one, one_pos);
            let zero_pos = e.pos();
            let lea = e.lea_r8_rip_rel32();
            strs.push((lea, b"coral"));
            e.mov_r9d_imm32(5);
            e.patch_to(jz_zero, zero_pos);
        } else {
            // Fall-through is the "one" string (light / on).
            let lea = e.lea_r8_rip_rel32();
            strs.push((lea, if row == 0 { b"light" } else { b"on" }));
            e.mov_r9d_imm32(if row == 0 { 5 } else { 2 });
            draw_jmps.push(e.jmp_rel32());
            let zero_pos = e.pos();
            let lea = e.lea_r8_rip_rel32();
            strs.push((lea, if row == 0 { b"dark" } else { b"off" }));
            e.mov_r9d_imm32(if row == 0 { 4 } else { 3 });
            e.patch_to(jz_zero, zero_pos);
        }
        // Draw the selected value in Accent at x=200.
        let draw_pos = e.pos();
        e.mov_edi_imm32(200);
        e.mov_esi_imm32(ROW_Y[row]);
        e.mov_edx_imm32(canvas::BODY_SIZE as u32);
        e.mov_r10d_imm32(Token::Accent as u32);
        e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
        e.syscall();
        for j in draw_jmps {
            e.patch_to(j, draw_pos);
        }
    }

    // Live Device Info: values are formatted by the kernel on every redraw.
    // The line protocol reuses the same 72-byte stack buffer as the other
    // model-driven apps; no OS/architecture/RAM state is copied into the blob.
    e.mov_edi_imm32(16);
    e.mov_esi_imm32(168);
    e.mov_edx_imm32(canvas::BODY_SIZE as u32); // 17 px section label
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    let lea = e.lea_r8_rip_rel32();
    strs.push((lea, b"Device info"));
    e.mov_r9d_imm32(11);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    const DEVICE_INFO: [TextSlot; 3] = [
        TextSlot { line: 0, x: 16, y: 192, size: canvas::BODY_SIZE as u32, token: Token::TextSecondary as u32 },
        TextSlot { line: 1, x: 16, y: 216, size: canvas::BODY_SIZE as u32, token: Token::TextSecondary as u32 },
        TextSlot { line: 2, x: 16, y: 240, size: canvas::BODY_SIZE as u32, token: Token::TextSecondary as u32 },
    ];
    emit_text_slots(&mut e, &DEVICE_INFO, sc::TOOL_DEVICE_INFO_LINE);

    // present(0, 0, w, h) — a full repaint per change; the surface is
    // tiny and the compositor's per-app cap bounds the cost (same v1
    // tradeoff as the terminal).
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    // ---- embedded string data; resolve the lea placeholders ----
    let mut resolved: Vec<(usize, usize)> = Vec::new();
    for (at, data) in strs {
        let pos = e.pos();
        e.bytes(data);
        resolved.push((at, pos));
    }

    // ---- the single patch pass ----
    e.patch_to(to_fail, fail);
    e.patch_to(to_yield, yield_pad);
    e.patch_to(to_check_repaint, check_repaint);
    e.patch_to(tap_ignore, loop_top);
    e.patch_to(row_theme, t_theme);
    e.patch_to(row_accent, t_accent);
    e.patch_to(row_reduced, t_reduced);
    e.patch_to(sound_done, after_set);
    e.patch_to(theme_done, after_set);
    e.patch_to(acc_wrap, acc_wrap_pos);
    e.patch_to(acc_go, acc_go_pos);
    e.patch_to(accent_done, after_set);
    e.patch_to(reduced_done, after_set);
    e.patch_to(after_set_back, loop_top);
    e.patch_to(to_loop_1, loop_top);
    e.patch_to(repaint_back, loop_top);
    e.patch_to(yield_back, loop_top);
    e.patch_to(call_refresh_0, refresh);
    e.patch_to(call_refresh_1, refresh);
    e.patch_to(call_refresh_2, refresh);
    for (at, pos) in resolved {
        e.patch_to(at, pos);
    }
    e.finish()
}

/// calculator (7.6): a flat typographic key grid + a right-aligned
/// display, driven entirely by the kernel-side model. The blob forwards
/// taps as raw coordinates (TOOL_CALC_TAP), pulls the display text
/// (TOOL_CALC_DISPLAY) and the flip state (TOOL_CALC_STATE), and paints
/// the active grid — label positions are computed HERE from
/// calc_model's grid consts, the same tables the model hit-tests with.
///
/// Blob layout: a classic rbp frame, 128 bytes — [rbp-24]
/// UiSurfaceInfo, [rbp-48] the event slot, [rbp-56] the resolved
/// Surface pixel, [rbp-128] the 72-byte display buffer {len, bytes}.
/// rbx = surface VA, r12 = width, r13 = height. The display draws at
/// S28 (advance 15), right-aligned with a 16 px margin: x = w-16-len*15
/// (two's complement wraps to a negative x for overlong text and the
/// renderer clips — the model caps at 48 chars anyway).
fn calculator_code() -> Vec<u8> {
    use crate::syscall as sc;
    let mut e = Emit::new();
    let mut strs: Vec<(usize, &'static [u8])> = Vec::new();

    // ---- prologue: stack frame + surface acquisition ----
    e.mov_rbp_rsp();
    e.sub_rsp_imm32(128);
    e.lea_rdi_rbp(-24); // arg0 = &UiSurfaceInfo
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    // SYSCALL restores user RFLAGS — test rax before the signed branch.
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24); // rbx = info.va
    e.mov_r12_at_rbp(-16); // r12 = info.width
    e.mov_r13_at_rbp(-8); //  r13 = info.height
    let call_refresh_0 = e.call_rel32();

    // ---- event loop ----
    let loop_top = e.pos();
    e.lea_rdi_rbp(-48); // arg0 = &event
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-48); // kind
    e.cmp_rax_imm8(1); // 1 = Tap
    let to_check_repaint = e.jne_rel32();
    // Tap: forward the raw coordinates; the model hit-tests.
    e.mov_edi_imm32(sc::TOOL_CALC_TAP as u32);
    e.mov_rsi_at_rbp(-40); // event.a = x
    e.mov_rdx_at_rbp(-32); // event.b = y
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let call_refresh_1 = e.call_rel32();
    let tap_back = e.jmp_rel32();
    // A Repaint broadcast (kind 4)? Anything else is ignored.
    let check_repaint = e.pos();
    e.cmp_rax_imm8(4);
    let to_loop_1 = e.jne_rel32();
    let call_refresh_2 = e.call_rel32();
    let repaint_back = e.jmp_rel32();
    // No event pending: park.
    let yield_pad = e.pos();
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();

    // ---- fail: exit(1) ----
    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();

    // ---- refresh: fill -> display -> active grid -> present ----
    let refresh = e.pos();
    e.mov_edi_imm32(Token::Surface as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_at_rbp_rax(-56);
    // Bg fill FIRST (it would erase the text): rep stosd over w*h
    // dwords (DF=0: ABI guarantee + syscall FMASK).
    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13();
    e.mov_eax_at_rbp(-56);
    e.rep_stosd();
    // Display text into the frame buffer.
    e.mov_edi_imm32(sc::TOOL_CALC_DISPLAY as u32);
    e.lea_rdx_rbp(-128); // arg2 = &display buf
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    // Skip the draw when the display is empty (draw_text rejects len 0).
    e.mov_rax_at_rbp(-128); // len
    e.test_rax_rax();
    let no_display = e.jz_rel32();
    // x = width - 16 - len*15 (right-aligned, S28 advance).
    e.imul_rax_rax_imm8(15);
    e.add_rax_imm8(16);
    e.mov_rcx_r12();
    e.sub_rcx_rax();
    e.mov_rdi_rcx();
    e.mov_esi_imm32(8); // y: 8 px top padding, 28 px display
    e.mov_edx_imm32(canvas::DISPLAY_SIZE as u32);
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    e.lea_r8_rbp(-120); // the display bytes (past the len field)
    e.mov_r9_at_rbp(-128); // len
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    let after_display = e.pos();
    // Which grid? TOOL_CALC_STATE bit0 = scientific.
    e.mov_edi_imm32(sc::TOOL_CALC_STATE as u32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    let to_std_grid = e.jz_rel32();
    // Scientific grid (5x6).
    emit_grid(&mut e, &mut strs, true);
    let grid_done = e.jmp_rel32();
    // Standard grid (4x5).
    let std_grid = e.pos();
    emit_grid(&mut e, &mut strs, false);
    let after_grid = e.pos();
    // present(0, 0, w, h) — full repaint per key (v1 tradeoff, as the
    // terminal documents).
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    // ---- embedded string data; resolve the lea placeholders ----
    let mut resolved: Vec<(usize, usize)> = Vec::new();
    for (at, data) in strs {
        let pos = e.pos();
        e.bytes(data);
        resolved.push((at, pos));
    }

    // ---- the single patch pass ----
    e.patch_to(to_fail, fail);
    e.patch_to(to_yield, yield_pad);
    e.patch_to(to_check_repaint, check_repaint);
    e.patch_to(tap_back, loop_top);
    e.patch_to(to_loop_1, loop_top);
    e.patch_to(repaint_back, loop_top);
    e.patch_to(yield_back, loop_top);
    e.patch_to(call_refresh_0, refresh);
    e.patch_to(call_refresh_1, refresh);
    e.patch_to(call_refresh_2, refresh);
    e.patch_to(no_display, after_display);
    e.patch_to(to_std_grid, std_grid);
    e.patch_to(grid_done, after_grid);
    for (at, pos) in resolved {
        e.patch_to(at, pos);
    }
    e.finish()
}

/// Emit one grid's label draws, positions derived from calc_model's
/// geometry consts (single source of truth with the hit-test).
fn emit_grid(e: &mut Emit, strs: &mut Vec<(usize, &'static [u8])>, sci: bool) {
    use crate::apps::calc_model as cm;
    use crate::syscall as sc;
    // The two grids have different row widths ([&str; 5] vs [&str; 4]),
    // so we carry the geometry and index the active grid per cell instead
    // of unifying slices (their element types don't unify).
    let (rows, cols, cw, ch) = if sci {
        (cm::SCI_ROWS, cm::SCI_COLS, cm::SCI_CELL_W, cm::SCI_CELL_H)
    } else {
        (cm::STD_ROWS, cm::STD_COLS, cm::STD_CELL_W, cm::STD_CELL_H)
    };
    for row in 0..rows {
        for col in 0..cols {
            let label: &'static str = if sci {
                cm::SCI_GRID[row][col]
            } else {
                cm::STD_GRID[row][col]
            };
            // 17 px button labels; horizontal centering is grid-snapped and
            // vertical padding is exactly 8 px in each 32 px cell.
            let w = label.len() as i32 * font_ui::BUTTON.advance() as i32;
            let x = metrics::grid_down(col as i32 * cw + (cw - w) / 2);
            let y = cm::GRID_TOP + row as i32 * ch + 8;
            e.mov_edi_imm32(x as u32);
            e.mov_esi_imm32(y as u32);
            e.mov_edx_imm32(canvas::BODY_SIZE as u32);
            let token = if cm::is_accent_key(label) {
                Token::Accent as u32 // the accent marks ACTION keys (§2)
            } else {
                Token::TextPrimary as u32
            };
            e.mov_r10d_imm32(token);
            let lea = e.lea_r8_rip_rel32();
            strs.push((lea, label.as_bytes()));
            e.mov_r9d_imm32(label.len() as u32);
            e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
            e.syscall();
        }
    }
}

// ---------------------------------------------------------------------------
// 7.7 Clock — thin blob over apps::clock_model. The blob formats NOTHING
// (no division in the ABI): it fetches one pre-formatted text line per
// static layout slot (TOOL_CLOCK_LINE) and forwards taps (TOOL_CLOCK_TAP).
// Unlike the calculator it refreshes EVERY loop turn — a clock face is
// live even when no event arrives.
// ---------------------------------------------------------------------------

/// One drawable slot: a model line at a fixed position/size/token.
struct TextSlot {
    line: u32,
    x: i32,
    y: i32,
    size: u32,
    token: u32,
}

fn clock_slots(tab: u8) -> &'static [TextSlot] {
    use crate::apps::clock_model as cm;
    const TP: u32 = Token::TextPrimary as u32;
    const AC: u32 = Token::Accent as u32;
    const BODY: u32 = canvas::BODY_SIZE as u32;
    const DISPLAY: u32 = canvas::DISPLAY_SIZE as u32;
    // Positions derive from the model's layout consts (single truth):
    // 17 px button text sits 8 px into each 32 px button; alarm rows use
    // a 24 px start-to-start stride and no off-grid inset.
    const ADD: (i32, i32, i32, i32) = cm::ALARM_ADD_RECT;
    const ROW_Y: i32 = cm::ALARM_ROW_Y0;
    const TA: (i32, i32, i32, i32) = cm::TIMER_ADD_RECT;
    const TS: (i32, i32, i32, i32) = cm::TIMER_START_RECT;
    const TR: (i32, i32, i32, i32) = cm::TIMER_RESET_RECT;
    const SS: (i32, i32, i32, i32) = cm::SW_START_RECT;
    const SR: (i32, i32, i32, i32) = cm::SW_RESET_RECT;
    static ALARM: [TextSlot; 7] = [
        TextSlot { line: 0, x: 16, y: 8, size: DISPLAY, token: TP },
        TextSlot { line: 1, x: ADD.0 + 8, y: ADD.1 + 8, size: BODY, token: AC },
        TextSlot { line: 2, x: 16, y: ROW_Y, size: BODY, token: TP },
        TextSlot { line: 3, x: 16, y: ROW_Y + 24, size: BODY, token: TP },
        TextSlot { line: 4, x: 16, y: ROW_Y + 48, size: BODY, token: TP },
        TextSlot { line: 5, x: 16, y: ROW_Y + 72, size: BODY, token: TP },
        TextSlot { line: 6, x: 16, y: ROW_Y + 96, size: BODY, token: TP },
    ];
    static TIMER: [TextSlot; 5] = [
        TextSlot { line: 0, x: 16, y: 8, size: DISPLAY, token: TP },
        TextSlot { line: 1, x: 16, y: 48, size: DISPLAY, token: TP },
        TextSlot { line: 2, x: TA.0 + 8, y: TA.1 + 8, size: BODY, token: AC },
        TextSlot { line: 3, x: TS.0 + 8, y: TS.1 + 8, size: BODY, token: AC },
        TextSlot { line: 4, x: TR.0 + 8, y: TR.1 + 8, size: BODY, token: AC },
    ];
    static SW: [TextSlot; 4] = [
        TextSlot { line: 0, x: 16, y: 8, size: DISPLAY, token: TP },
        TextSlot { line: 1, x: 16, y: 48, size: DISPLAY, token: TP },
        TextSlot { line: 2, x: SS.0 + 8, y: SS.1 + 8, size: BODY, token: AC },
        TextSlot { line: 3, x: SR.0 + 8, y: SR.1 + 8, size: BODY, token: AC },
    ];
    static WORLD: [TextSlot; 4] = [
        TextSlot { line: 0, x: 16, y: 8, size: DISPLAY, token: TP },
        TextSlot { line: 1, x: 16, y: 48, size: BODY, token: TP },
        TextSlot { line: 2, x: 16, y: 80, size: BODY, token: TP },
        TextSlot { line: 3, x: 16, y: 112, size: BODY, token: TP },
    ];
    match tab {
        cm::TAB_ALARM => &ALARM,
        cm::TAB_TIMER => &TIMER,
        cm::TAB_STOPWATCH => &SW,
        _ => &WORLD,
    }
}

fn clock_code() -> Vec<u8> {
    use crate::apps::clock_model as cm;
    use crate::syscall as sc;
    let mut e = Emit::new();
    let mut strs: Vec<(usize, &'static [u8])> = Vec::new();
    let mut patches: Vec<(usize, usize)> = Vec::new();

    // ---- prologue: 144-byte frame; surface acquisition ----
    // [rbp-24] UiSurfaceInfo | [rbp-48] event {kind@-48, a@-40, b@-32}
    // [rbp-56] tab           | [rbp-136] line buffer {len@-136, bytes@-128}
    e.mov_rbp_rsp();
    e.sub_rsp_imm32(144);
    e.lea_rdi_rbp(-24);
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24);
    e.mov_r12_at_rbp(-16);
    e.mov_r13_at_rbp(-8);
    let call_refresh_0 = e.call_rel32();

    // ---- event loop: tap? -> model; then ALWAYS refresh + yield ----
    let loop_top = e.pos();
    e.lea_rdi_rbp(-48);
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    let to_refresh_1 = e.jne_rel32(); // no event pending -> refresh
    e.mov_rax_at_rbp(-48); // kind
    e.cmp_rax_imm8(1); // 1 = Tap
    let to_refresh_2 = e.jne_rel32(); // Repaint & co. need no forwarding
    e.mov_edi_imm32(sc::TOOL_CLOCK_TAP as u32);
    e.mov_rsi_at_rbp(-40); // x
    e.mov_rdx_at_rbp(-32); // y
    e.mov_rax_r13(); // arg3 = surface height (the tab band is bottom-anchored)
    e.mov_r10_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let refresh_1 = e.pos();
    patches.push((to_refresh_1, refresh_1));
    patches.push((to_refresh_2, refresh_1));
    let call_refresh_1 = e.call_rel32();
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let loop_back = e.jmp_rel32();
    patches.push((loop_back, loop_top));

    // ---- fail: exit(1) ----
    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();
    patches.push((to_fail, fail));

    // ---- refresh: fill -> state -> tab band -> active tab -> present ----
    let refresh = e.pos();
    patches.push((call_refresh_0, refresh));
    patches.push((call_refresh_1, refresh));
    e.mov_edi_imm32(Token::Surface as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_r14_rax(); // bg color (no frame slot needed: r14 is ours)
    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13();
    e.mov_rax_r14();
    e.rep_stosd(); // DF=0: ABI guarantee + syscall FMASK
    // Which tab? bit pattern 0..=3 in rax.
    e.mov_edi_imm32(sc::TOOL_CLOCK_STATE as u32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.mov_at_rbp_rax(-56);

    // Tab band: four labels, active in Accent (the accent marks WHERE YOU
    // ARE here — same "accent = action/state" rule as the calculator).
    for (i, label) in cm::TAB_LABELS.iter().enumerate() {
        let w = label.len() as i32 * font_ui::TAB_LABEL.advance() as i32;
        let x = metrics::grid_down(
            i as i32 * cm::TAB_CELL_W + (cm::TAB_CELL_W - w) / 2,
        );
        e.mov_rax_r13();
        e.sub_rax_imm32((cm::TAB_BAND_H - 8) as u32); // y = h - 20
        e.mov_rsi_rax();
        e.mov_edi_imm32(x as u32);
        e.mov_edx_imm32(canvas::TAB_LABEL_SIZE as u32); // 11 px tab label
        e.mov_rax_at_rbp(-56);
        e.cmp_rax_imm8(i as i8);
        let inactive = e.jne_rel32();
        e.mov_r10d_imm32(Token::Accent as u32);
        let have = e.jmp_rel32();
        let alt = e.pos();
        e.mov_r10d_imm32(Token::TextSecondary as u32);
        let have_at = e.pos();
        patches.push((inactive, alt));
        patches.push((have, have_at));
        let lea = e.lea_r8_rip_rel32();
        strs.push((lea, label.as_bytes()));
        e.mov_r9d_imm32(label.len() as u32);
        e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
        e.syscall();
    }

    // Content: one emitted slot block per tab, dispatched on [rbp-56].
    let mut done_jumps: Vec<usize> = Vec::new();
    for tab in [cm::TAB_ALARM, cm::TAB_TIMER, cm::TAB_STOPWATCH, cm::TAB_WORLD] {
        e.mov_rax_at_rbp(-56);
        e.cmp_rax_imm8(tab as i8);
        let next = e.jne_rel32();
        emit_text_slots(&mut e, clock_slots(tab), sc::TOOL_CLOCK_LINE);
        done_jumps.push(e.jmp_rel32());
        let next_at = e.pos();
        patches.push((next, next_at));
    }
    let content_done = e.pos();
    for j in done_jumps {
        patches.push((j, content_done));
    }

    // present(0, 0, w, h) — full repaint per turn (v1 tradeoff, as the
    // terminal documents; a live clock face has no meaningful dirty set).
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    // ---- embedded strings (the four tab labels) + patch pass ----
    for (at, data) in strs {
        let pos = e.pos();
        e.bytes(data);
        patches.push((at, pos));
    }
    for (at, target) in patches {
        e.patch_to(at, target);
    }
    e.finish()
}

/// Emit a view's slot draws: fetch line (skip on -EINVAL/empty), draw.
/// Shared by the clock (7.7) and notes (7.5) views — the line protocol
/// is identical, only the TOOL id differs.
fn emit_text_slots(e: &mut Emit, slots: &[TextSlot], line_tool: u64) {
    use crate::syscall as sc;
    for s in slots {
        // TOOL_CLOCK_LINE(buf=[rbp-136], tab=[rbp-56], idx=imm)
        e.lea_rsi_rbp32(-136);
        e.mov_rdx_at_rbp(-56);
        e.mov_r10d_imm32(s.line);
        e.mov_edi_imm32(line_tool as u32);
        e.mov_eax_imm32(sc::SYS_TOOL as u32);
        e.syscall();
        // rax = len (>0) or -errno: skip the draw unless len > 0.
        e.test_rax_rax();
        let skip_err = e.js_rel32();
        let skip_empty = e.jz_rel32();
        e.mov_edi_imm32(s.x as u32);
        e.mov_esi_imm32(s.y as u32);
        e.mov_edx_imm32(s.size);
        e.mov_r10d_imm32(s.token);
        e.lea_r8_rbp32(-128); // the line bytes (past the len field)
        e.mov_r9_at_rbp32(-136); // len
        e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
        e.syscall();
        let skip_at = e.pos();
        e.patch_to(skip_err, skip_at);
        e.patch_to(skip_empty, skip_at);
    }
}

// ---------------------------------------------------------------------------
// 7.5 Notes — thin blob over apps::notes_model. Same text-lines protocol
// as the clock (emit_text_slots), but event-driven: a notes view is not
// live, so refresh happens on Tap/Key/Repaint only.
// ---------------------------------------------------------------------------

/// Notes is a thin ring-3 renderer over the responsive kernel model. Each
/// TOOL_NOTES_RENDER record contains position, font, semantic token, and text;
/// the blob contains no layout, scrolling, formatting, or note-content state.
fn notes_code() -> Vec<u8> {
    use crate::syscall as sc;
    let mut e = Emit::new();
    let mut patches: Vec<(usize, usize)> = Vec::new();

    // 192-byte frame:
    // [rbp-24] UiSurfaceInfo | [rbp-48] event { kind, a, b }
    // [rbp-176..-89] 88-byte render record; text begins at rbp-152.
    e.mov_rbp_rsp();
    e.sub_rsp_imm32(192);
    e.lea_rdi_rbp(-24);
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24);
    e.mov_r12_at_rbp(-16);
    e.mov_r13_at_rbp(-8);
    let call_refresh_0 = e.call_rel32();

    // Event loop: every mutation goes to the same kernel model used by tests.
    let loop_top = e.pos();
    e.lea_rdi_rbp(-48);
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-48);
    e.cmp_rax_imm8(1); // Tap
    let to_check_key = e.jne_rel32();
    e.mov_edi_imm32(sc::TOOL_NOTES_TAP as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_rdx_at_rbp(-32);
    // SYS_TOOL has three payload registers: pack width low / height high.
    e.mov_r10_r13();
    e.shl_r10_32();
    e.mov_rax_r12();
    e.or_r10_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let call_refresh_1 = e.call_rel32();
    let tap_back = e.jmp_rel32();
    patches.push((tap_back, loop_top));

    let check_key = e.pos();
    patches.push((to_check_key, check_key));
    e.cmp_rax_imm8(2); // Key
    let to_check_repaint = e.jne_rel32();
    e.mov_edi_imm32(sc::TOOL_NOTES_KEY as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let call_refresh_2 = e.call_rel32();
    let key_back = e.jmp_rel32();
    patches.push((key_back, loop_top));

    let check_repaint = e.pos();
    patches.push((to_check_repaint, check_repaint));
    e.cmp_rax_imm8(4); // Repaint
    let to_loop_1 = e.jne_rel32();
    patches.push((to_loop_1, loop_top));
    let call_refresh_3 = e.call_rel32();
    let repaint_back = e.jmp_rel32();
    patches.push((repaint_back, loop_top));

    let yield_pad = e.pos();
    patches.push((to_yield, yield_pad));
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();
    patches.push((yield_back, loop_top));

    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();
    patches.push((to_fail, fail));

    // Repaint the Surface background, then draw at most 64 model-supplied
    // runs. Empty lines and unused slots simply advance to the next index.
    let refresh = e.pos();
    patches.push((call_refresh_0, refresh));
    patches.push((call_refresh_1, refresh));
    patches.push((call_refresh_2, refresh));
    patches.push((call_refresh_3, refresh));
    e.mov_edi_imm32(Token::Surface as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13();
    e.rep_stosd();

    e.mov_eax_imm32(0);
    e.mov_r14_rax(); // line index
    e.mov_eax_imm32(64);
    e.mov_r15_rax(); // hard protocol bound
    let line_loop = e.pos();
    e.cmp_r14_r15();
    let lines_done = e.jae_rel32();
    e.lea_rsi_rbp32(-176);
    e.mov_rdx_r13();
    e.shl_rdx_32();
    e.mov_rax_r12();
    e.or_rdx_rax(); // arg2 = width low / height high
    e.mov_rax_r14();
    e.mov_r10_rax(); // arg3 = render-line index
    e.mov_edi_imm32(sc::TOOL_NOTES_RENDER as u32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    let skip_error = e.js_rel32();
    let skip_empty = e.jz_rel32();
    e.mov_edi_at_rbp32(-176); // x
    e.mov_esi_at_rbp32(-172); // y
    e.mov_edx_at_rbp32(-168); // FontSize
    e.mov_r10d_at_rbp32(-164); // semantic Token
    e.lea_r8_rbp32(-152); // text bytes
    e.mov_r9_at_rbp32(-160); // text length
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    let next_line = e.pos();
    e.patch_to(skip_error, next_line);
    e.patch_to(skip_empty, next_line);
    e.inc_r14();
    let line_back = e.jmp_rel32();
    patches.push((line_back, line_loop));

    let after_lines = e.pos();
    patches.push((lines_done, after_lines));
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    for (at, target) in patches {
        e.patch_to(at, target);
    }
    e.finish()
}


// ---------------------------------------------------------------------------
// Native canvas apps — shared ring-3 view over apps::canvas records.
// ---------------------------------------------------------------------------

/// Build a thin native view for a kernel-side canvas model. The blob owns no
/// navigation, formatting, storage, or mock-data state: taps go to `tap_tool`,
/// frame operations come from `render_tool`, and every color is resolved from
/// its semantic token. Rectangles were clipped by sys_canvas_render, so the
/// row-fill loop needs only non-negative in-bounds coordinates.
fn canvas_code(render_tool: u64, tap_tool: u64) -> Vec<u8> {
    use crate::syscall as sc;
    let mut e = Emit::new();
    let mut patches: Vec<(usize, usize)> = Vec::new();

    // 256-byte frame:
    // [rbp-24] UiSurfaceInfo | [rbp-48] event { kind, a, b }
    // [rbp-56] remaining rows | [rbp-64] row width | [rbp-72] color
    // [rbp-256..-153] 104-byte canvas record. Its fields are:
    // kind -256, x -248, y -244, width/size -240, height -236,
    // token -232, text length -224, text bytes -216.
    const RECORD: i32 = -256;
    const X: i32 = -248;
    const Y: i32 = -244;
    const WIDTH_OR_SIZE: i32 = -240;
    const HEIGHT: i32 = -236;
    const TOKEN: i32 = -232;
    const TEXT_LEN: i32 = -224;
    const TEXT: i32 = -216;

    e.mov_rbp_rsp();
    e.sub_rsp_imm32(256);
    e.lea_rdi_rbp(-24);
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24);
    e.mov_r12_at_rbp(-16);
    e.mov_r13_at_rbp(-8);
    let call_refresh_0 = e.call_rel32();

    // Event loop. Taps are model input; Repaint and taps both rebuild the frame.
    let loop_top = e.pos();
    e.lea_rdi_rbp(-48);
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-48);
    e.cmp_rax_imm8(1); // Tap
    let to_repaint = e.jne_rel32();
    e.mov_edi_imm32(tap_tool as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_rdx_at_rbp(-32);
    e.mov_r10_r13();
    e.shl_r10_32();
    e.mov_rax_r12();
    e.or_r10_rax();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    let call_refresh_1 = e.call_rel32();
    let tap_back = e.jmp_rel32();
    patches.push((tap_back, loop_top));

    let repaint = e.pos();
    patches.push((to_repaint, repaint));
    e.cmp_rax_imm8(4); // Repaint; keys and long-presses need no canvas action.
    let to_loop = e.jne_rel32();
    patches.push((to_loop, loop_top));
    let call_refresh_2 = e.call_rel32();
    let repaint_back = e.jmp_rel32();
    patches.push((repaint_back, loop_top));

    let yield_pad = e.pos();
    patches.push((to_yield, yield_pad));
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();
    patches.push((yield_back, loop_top));

    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();
    patches.push((to_fail, fail));

    // Clear to Surface, then fetch at most canvas::MAX_OPS dense operations. A
    // zero return is the model's normal end-of-frame; an unexpected error also
    // ends this frame rather than spinning on a malformed record stream.
    let refresh = e.pos();
    patches.push((call_refresh_0, refresh));
    patches.push((call_refresh_1, refresh));
    patches.push((call_refresh_2, refresh));
    e.mov_edi_imm32(Token::Surface as u32);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13();
    e.rep_stosd();

    e.mov_eax_imm32(0);
    e.mov_r14_rax(); // operation index
    e.mov_eax_imm32(crate::apps::canvas::MAX_OPS as u32);
    e.mov_r15_rax(); // hard per-frame protocol bound
    let op_loop = e.pos();
    e.cmp_r14_r15();
    let ops_done = e.jae_rel32();
    e.lea_rsi_rbp32(RECORD);
    e.mov_rdx_r13();
    e.shl_rdx_32();
    e.mov_rax_r12();
    e.or_rdx_rax();
    e.mov_rax_r14();
    e.mov_r10_rax();
    e.mov_edi_imm32(render_tool as u32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    let op_error = e.js_rel32();
    let op_end = e.jz_rel32();
    e.cmp_rax_imm8(1);
    let to_rect = e.jne_rel32();

    // Text: SYS_UI_DRAW_TEXT(x, y, size, token, bytes, length).
    e.mov_edi_at_rbp32(X);
    e.mov_esi_at_rbp32(Y);
    e.mov_edx_at_rbp32(WIDTH_OR_SIZE);
    e.mov_r10d_at_rbp32(TOKEN);
    e.lea_r8_rbp32(TEXT);
    e.mov_r9_at_rbp32(TEXT_LEN);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();
    let text_next = e.jmp_rel32();

    let rect = e.pos();
    patches.push((to_rect, rect));
    e.cmp_rax_imm8(2);
    let unknown_next = e.jne_rel32();
    e.mov_eax_at_rbp32(HEIGHT);
    e.test_rax_rax();
    let zero_height = e.jz_rel32();
    e.mov_at_rbp_rax(-56);
    e.mov_eax_at_rbp32(WIDTH_OR_SIZE);
    e.test_rax_rax();
    let zero_width = e.jz_rel32();
    e.mov_at_rbp_rax(-64);

    // Resolve the semantic color, then start at surface[(y * width) + x].
    e.mov_edi_at_rbp32(TOKEN);
    e.mov_eax_imm32(sc::SYS_UI_TOKEN as u32);
    e.syscall();
    e.mov_at_rbp_rax(-72);
    e.mov_eax_at_rbp32(Y);
    e.imul_rax_r12();
    e.mov_ecx_at_rbp32(X);
    e.add_rax_rcx();
    e.lea_rdi_rbx_rax4();

    // rep_stosd fills one row. Advance by the clipped surface-to-row stride,
    // then repeat for the bounded height. DF=0 is guaranteed by the syscall ABI.
    let row_loop = e.pos();
    e.mov_rcx_at_rbp(-64);
    e.mov_eax_at_rbp(-72);
    e.rep_stosd();
    e.mov_rax_r12();
    e.sub_rax_at_rbp(-64);
    e.shl_rax_imm8(2);
    e.add_rdi_rax();
    e.dec_qword_at_rbp(-56);
    let row_back = e.jne_rel32();
    patches.push((row_back, row_loop));

    let next_op = e.pos();
    patches.push((text_next, next_op));
    patches.push((unknown_next, next_op));
    patches.push((zero_height, next_op));
    patches.push((zero_width, next_op));
    e.inc_r14();
    let op_back = e.jmp_rel32();
    patches.push((op_back, op_loop));

    let after_ops = e.pos();
    patches.push((ops_done, after_ops));
    patches.push((op_error, after_ops));
    patches.push((op_end, after_ops));
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    for (at, target) in patches {
        e.patch_to(at, target);
    }
    e.finish()
}

pub(crate) fn files_code() -> Vec<u8> {
    canvas_code(
        crate::arch::x86_64::syscall::TOOL_FILES_RENDER,
        crate::arch::x86_64::syscall::TOOL_FILES_TAP,
    )
}

pub(crate) fn gallery_code() -> Vec<u8> {
    canvas_code(
        crate::arch::x86_64::syscall::TOOL_GALLERY_RENDER,
        crate::arch::x86_64::syscall::TOOL_GALLERY_TAP,
    )
}

/// Native direct-model thin view shared by Browser and R4 apps. Trusted model,
/// layout, and material rendering stay in the kernel; this ring-3 blob only
/// polls real UiEvents, forwards them through SYS_TOOL, and presents the
/// app-owned surface. It never receives a trusted pixel or model pointer.
pub(crate) fn browser_code() -> Vec<u8> {
    direct_model_code(
        crate::arch::x86_64::syscall::TOOL_BROWSER_RENDER,
        crate::arch::x86_64::syscall::TOOL_BROWSER_TAP,
        crate::arch::x86_64::syscall::TOOL_BROWSER_KEY,
        crate::arch::x86_64::syscall::TOOL_BROWSER_SWIPE,
    )
}

pub(crate) fn ai_chat_code() -> Vec<u8> {
    direct_model_code(
        crate::arch::x86_64::syscall::TOOL_AI_CHAT_RENDER,
        crate::arch::x86_64::syscall::TOOL_AI_CHAT_TAP,
        crate::arch::x86_64::syscall::TOOL_AI_CHAT_KEY,
        crate::arch::x86_64::syscall::TOOL_AI_CHAT_SWIPE,
    )
}

pub(crate) fn memory_code() -> Vec<u8> {
    direct_model_code(
        crate::arch::x86_64::syscall::TOOL_MEMORY_RENDER,
        crate::arch::x86_64::syscall::TOOL_MEMORY_TAP,
        crate::arch::x86_64::syscall::TOOL_MEMORY_KEY,
        crate::arch::x86_64::syscall::TOOL_MEMORY_SWIPE,
    )
}

/// suna: the offline visual encyclopedia (src/platform/suna_data.rs holds the
/// ten built-in articles). Same thin direct-model architecture as Browser and
/// the R4 apps: the kernel-side model owns the search query, the filtered card
/// list, the scroll offset with its momentum state, the card-to-page zoom
/// progress, and the current article — the blob owns none of it. Taps open
/// cards and burn related-topic chips, printable keys edit the search field,
/// swipes scroll the article (and the left-edge one goes back), Repaint
/// re-renders after a theme switch. Nothing here touches the network.
pub(crate) fn suna_code() -> Vec<u8> {
    direct_model_code(
        crate::arch::x86_64::syscall::TOOL_SUNA_RENDER,
        crate::arch::x86_64::syscall::TOOL_SUNA_TAP,
        crate::arch::x86_64::syscall::TOOL_SUNA_KEY,
        crate::arch::x86_64::syscall::TOOL_SUNA_SWIPE,
    )
}

fn direct_model_code(render_tool: u64, tap_tool: u64, key_tool: u64, swipe_tool: u64) -> Vec<u8> {
    use crate::arch::x86_64::syscall as sc;
    let mut e = Emit::new();
    let mut close_branches = Vec::new();
    let mut loop_branches = Vec::new();

    e.mov_rbp_rsp();
    e.sub_rsp_imm32(64);
    e.lea_rdi_rbp(-24);
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_r12_at_rbp(-16); // surface width
    e.mov_r13_at_rbp(-8); // surface height
    let call_render_initial = e.call_rel32();

    let loop_top = e.pos();
    e.lea_rdi_rbp(-48); // three-word UiEvent buffer
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    let to_yield = e.jne_rel32();
    e.mov_rax_at_rbp(-48);

    // Tap: signed x/y remain separate event words.
    e.cmp_rax_imm8(1);
    let check_key = e.jne_rel32();
    e.mov_edi_imm32(tap_tool as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_rdx_at_rbp(-32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    close_branches.push(e.jne_rel32());
    let call_render_tap = e.call_rel32();
    loop_branches.push(e.jmp_rel32());

    // Ordinary OSK/physical key: modifier word is zero.
    let key = e.pos();
    e.cmp_rax_imm8(2);
    let check_modified = e.jne_rel32();
    e.mov_edi_imm32(key_tool as u32);
    e.mov_rsi_at_rbp(-40);
    e.xor_edx_edx();
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    close_branches.push(e.jne_rel32());
    let call_render_key = e.call_rel32();
    loop_branches.push(e.jmp_rel32());

    // Modified physical key: preserve Ctrl/Alt/Shift bits for shortcuts.
    let modified = e.pos();
    e.cmp_rax_imm8(5);
    let check_swipe = e.jne_rel32();
    e.mov_edi_imm32(key_tool as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_rdx_at_rbp(-32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    close_branches.push(e.jne_rel32());
    let call_render_modified = e.call_rel32();
    loop_branches.push(e.jmp_rel32());

    // Content swipe: packed x/y and dx/dy pass through unchanged.
    let swipe = e.pos();
    e.cmp_rax_imm8(6);
    let check_repaint = e.jne_rel32();
    e.mov_edi_imm32(swipe_tool as u32);
    e.mov_rsi_at_rbp(-40);
    e.mov_rdx_at_rbp(-32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.test_rax_rax();
    close_branches.push(e.jne_rel32());
    let call_render_swipe = e.call_rel32();
    loop_branches.push(e.jmp_rel32());

    // Repaint is the only other event that needs work; unknown kinds are
    // ignored by this app and remain available to their existing consumers.
    let repaint = e.pos();
    e.cmp_rax_imm8(4);
    let ignore = e.jne_rel32();
    let call_render_repaint = e.call_rel32();
    loop_branches.push(e.jmp_rel32());

    let yield_pad = e.pos();
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    loop_branches.push(e.jmp_rel32());

    let fail = e.pos();
    e.mov_eax_imm32(1);
    e.exit_with_rax();
    let close = e.pos();
    e.mov_eax_imm32(0);
    e.exit_with_rax();

    // render = trusted direct SurfaceMut draw + full-surface damage. The
    // documented native-app v1 tradeoff is retained; no user pixel pointer is
    // dereferenced by the Browser renderer.
    let render = e.pos();
    e.mov_edi_imm32(render_tool as u32);
    e.mov_eax_imm32(sc::SYS_TOOL as u32);
    e.syscall();
    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    e.patch_to(to_fail, fail);
    e.patch_to(to_yield, yield_pad);
    e.patch_to(check_key, key);
    e.patch_to(check_modified, modified);
    e.patch_to(check_swipe, swipe);
    e.patch_to(check_repaint, repaint);
    e.patch_to(ignore, yield_pad);
    for at in close_branches {
        e.patch_to(at, close);
    }
    for at in loop_branches {
        e.patch_to(at, loop_top);
    }
    for at in [
        call_render_initial,
        call_render_tap,
        call_render_key,
        call_render_modified,
        call_render_swipe,
        call_render_repaint,
    ] {
        e.patch_to(at, render);
    }
    e.finish()
}

/// Maps' ring-3 launcher view. Surface acquisition failure exits the task;
/// every tap advances through the same nine RenderMode labels as the F3 port.
/// The launcher owns and bounds the framebuffer, so the blob performs no
/// allocation and receives no trusted kernel pointer.
fn maps_code() -> Vec<u8> {
    use crate::apps::maps::{RenderMode, MODE_COUNT};
    use crate::syscall as sc;

    const BACKGROUNDS: [u32; MODE_COUNT] = [
        0xFFF4_F1E8,
        0xFF2B_4A2A,
        0xFF1F_3D2A,
        0xFFB8_CB8A,
        0xFFD8_E7C8,
        0xFF08_0B16,
        0xFF13_3A57,
        0xFFE9_E0C8,
        0xFF0D_1A16,
    ];

    let mut e = Emit::new();
    let mut patches: Vec<(usize, usize)> = Vec::new();
    let mut strings: Vec<(usize, &'static [u8])> = Vec::new();

    // [rbp-24] UiSurfaceInfo, [rbp-48] UiEvent, [rbp-56] background pixel.
    e.mov_rbp_rsp();
    e.sub_rsp_imm8(64);
    e.lea_rdi_rbp(-24);
    e.mov_eax_imm32(sc::SYS_UI_SURFACE as u32);
    e.syscall();
    e.test_rax_rax();
    let to_fail = e.js_rel32();
    e.mov_rbx_at_rbp(-24);
    e.mov_r12_at_rbp(-16);
    e.mov_r13_at_rbp(-8);
    e.mov_eax_imm32(0);
    e.mov_r14_rax(); // current mode index
    let initial_render = e.call_rel32();

    let loop_top = e.pos();
    e.lea_rdi_rbp(-48);
    e.mov_eax_imm32(sc::SYS_UI_POLL_EVENT as u32);
    e.syscall();
    e.cmp_rax_imm8(1);
    let no_event = e.jne_rel32();
    e.mov_rax_at_rbp(-48);
    e.cmp_rax_imm8(1); // Tap
    let not_tap = e.jne_rel32();

    e.inc_r14();
    e.mov_rax_r14();
    e.cmp_rax_imm8(MODE_COUNT as i8);
    let tap_render = e.jne_rel32();
    e.mov_eax_imm32(0);
    e.mov_r14_rax();
    let tap_render_at = e.pos();
    patches.push((tap_render, tap_render_at));
    let render_tap = e.call_rel32();
    let tap_back = e.jmp_rel32();
    patches.push((tap_back, loop_top));

    let check_repaint = e.pos();
    patches.push((not_tap, check_repaint));
    e.cmp_rax_imm8(4); // Repaint
    let ignore_event = e.jne_rel32();
    let render_repaint = e.call_rel32();
    let repaint_back = e.jmp_rel32();
    patches.push((repaint_back, loop_top));

    let yield_pad = e.pos();
    patches.push((no_event, yield_pad));
    patches.push((ignore_event, yield_pad));
    e.mov_eax_imm32(sc::SYS_YIELD as u32);
    e.syscall();
    let yield_back = e.jmp_rel32();
    patches.push((yield_back, loop_top));

    let fail = e.pos();
    patches.push((to_fail, fail));
    e.mov_eax_imm32(1);
    e.exit_with_rax();

    let render = e.pos();
    patches.push((initial_render, render));
    patches.push((render_tap, render));
    patches.push((render_repaint, render));

    // Select a mode background without trusting the event-provided data.
    e.mov_eax_imm32(BACKGROUNDS[0]);
    e.mov_at_rbp_rax(-56);
    for (index, color) in BACKGROUNDS.iter().copied().enumerate().skip(1) {
        e.mov_rax_r14();
        e.cmp_rax_imm8(index as i8);
        let next = e.jne_rel32();
        e.mov_eax_imm32(color);
        e.mov_at_rbp_rax(-56);
        let next_at = e.pos();
        patches.push((next, next_at));
    }

    e.mov_rdi_rbx();
    e.mov_rcx_r12();
    e.imul_rcx_r13();
    e.mov_eax_at_rbp(-56);
    e.rep_stosd();

    // Two schematic road bands; all geometry is clipped by the launch-time
    // minimum surface check and by the surface owner's dimensions.
    for shift in [1, 2] {
        e.mov_rax_r13();
        e.shr_rax_imm8(shift);
        e.imul_rax_r12();
        e.lea_rdi_rbx_rax4();
        e.mov_rcx_r12();
        e.mov_eax_imm32(0xFFE8_E8E8);
        e.rep_stosd();
    }

    e.mov_edi_imm32(16);
    e.mov_esi_imm32(16);
    e.mov_edx_imm32(canvas::DISPLAY_SIZE as u32);
    e.mov_r10d_imm32(Token::TextPrimary as u32);
    let title = e.lea_r8_rip_rel32();
    strings.push((title, b"Maps"));
    e.mov_r9d_imm32(4);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();

    let mut label_done = Vec::new();
    for (index, mode) in RenderMode::ALL.iter().copied().enumerate() {
        e.mov_rax_r14();
        e.cmp_rax_imm8(index as i8);
        let next = e.jne_rel32();
        e.mov_edi_imm32(16);
        e.mov_esi_imm32(48);
        e.mov_edx_imm32(canvas::BODY_SIZE as u32);
        e.mov_r10d_imm32(Token::Accent as u32);
        let label = e.lea_r8_rip_rel32();
        strings.push((label, mode.label().as_bytes()));
        e.mov_r9d_imm32(mode.label().len() as u32);
        e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
        e.syscall();
        label_done.push(e.jmp_rel32());
        let next_at = e.pos();
        patches.push((next, next_at));
    }
    let labels_done = e.pos();
    for at in label_done {
        patches.push((at, labels_done));
    }

    e.mov_edi_imm32(16);
    e.mov_esi_imm32(80);
    e.mov_edx_imm32(canvas::BODY_SIZE as u32);
    e.mov_r10d_imm32(Token::TextSecondary as u32);
    let hint = e.lea_r8_rip_rel32();
    strings.push((hint, b"Tap to cycle all 9 modes"));
    e.mov_r9d_imm32(23);
    e.mov_eax_imm32(sc::SYS_UI_DRAW_TEXT as u32);
    e.syscall();

    e.xor_edi_edi();
    e.xor_esi_esi();
    e.mov_rdx_r12();
    e.mov_r10_r13();
    e.mov_eax_imm32(sc::SYS_UI_PRESENT as u32);
    e.syscall();
    e.ret();

    for (at, bytes) in strings {
        let position = e.pos();
        e.bytes(bytes);
        patches.push((at, position));
    }
    for (at, target) in patches {
        e.patch_to(at, target);
    }
    e.finish()
}

pub(crate) fn weather_code() -> Vec<u8> {
    canvas_code(
        crate::arch::x86_64::syscall::TOOL_WEATHER_RENDER,
        crate::arch::x86_64::syscall::TOOL_WEATHER_TAP,
    )
}