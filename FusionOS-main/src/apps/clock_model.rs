//! Clock model (Part 7.7): all Clock-app state and logic, kernel-side.
//! The ring-3 blob (ui::app::clock_code) is a thin renderer: it pulls
//! pre-formatted text LINES over SYS_TOOL (TOOL_CLOCK_LINE) and forwards
//! raw tap coordinates (TOOL_CLOCK_TAP) — it never divides, never formats,
//! and never decides. Same architecture as the calculator (7.6), because
//! the reason is the same: repaint-on-theme needs text, not pixels, and
//! the five-syscall UI ABI has no division and no string formatting.
//!
//! Tabs (bottom band, 4 x 80 px): Alarm, Timer, Stopwatch, World.
//!
//! * Alarms: up to 5, in-memory (persistence is Part 8). They fire via
//!   the FRAME CLOCK (frame_clock::call_after — a one-shot deadline on
//!   the same armed-deadline list the animations ride; NOT animate(),
//!   because reduced motion must never shorten a wall deadline). A fired
//!   alarm posts "Alarm: <label>" into the agent conversation: the OS
//!   narrates itself through the one channel (§2a).
//! * Timer: countdown with start/pause/reset; expiry also rides
//!   call_after and posts "Timer done" — it fires even when the app is
//!   closed, which is the honest behavior for a timer.
//! * Stopwatch: start/stop/reset; elapsed time is DERIVED from the tick
//!   counter (timer::uptime_ms), never accumulated per frame — display
//!   hitches cannot make it drift (7.7's accuracy requirement).
//! * World: Brussels/Tokyo/New York with hardcoded whole-hour offsets
//!   from RTC UTC. No DST database — a documented v1 bound (the rtc
//!   module already documents the same for the greeting).
//!
//! Testability: every time-dependent function has an `_at(now)` twin so
//! the ktests drive a MOCK clock; the syscall path uses the real one.

use crate::spinlock::IrqSpinLock;
use crate::ui::agent_ui;
use crate::ui::frame_clock;
use crate::{rtc, timer};

// ---------------------------------------------------------------------------
// Layout (shared by the hit-test AND the blob builder — single truth)
// ---------------------------------------------------------------------------

/// Design width the layout is computed against (same convention as the
/// calculator: wider surfaces clip gracefully, narrower ones too).
pub const DESIGN_W: i32 = 320;
/// Bottom tab band: 4 cells of 80 px, 32 px tall.
pub const TAB_BAND_H: i32 = 32;
pub const TAB_CELL_W: i32 = 80;
pub const TAB_LABELS: [&str; 4] = ["Alarm", "Timer", "Stop", "World"];

pub const TAB_ALARM: u8 = 0;
pub const TAB_TIMER: u8 = 1;
pub const TAB_STOPWATCH: u8 = 2;
pub const TAB_WORLD: u8 = 3;

/// Alarm tab: the "add" button and the row strip (x, y, w, h / y0, row_h).
pub const ALARM_ADD_RECT: (i32, i32, i32, i32) = (16, 40, 144, 32);
pub const ALARM_ROW_X: (i32, i32) = (16, 288); // x, w
pub const ALARM_ROW_Y0: i32 = 80;
pub const ALARM_ROW_H: i32 = 24;
/// Timer tab buttons: (x, y, w, h) each.
pub const TIMER_ADD_RECT: (i32, i32, i32, i32) = (16, 104, 72, 32);
pub const TIMER_START_RECT: (i32, i32, i32, i32) = (104, 104, 72, 32);
pub const TIMER_RESET_RECT: (i32, i32, i32, i32) = (192, 104, 72, 32);
/// Stopwatch tab buttons.
pub const SW_START_RECT: (i32, i32, i32, i32) = (16, 104, 72, 32);
pub const SW_RESET_RECT: (i32, i32, i32, i32) = (104, 104, 72, 32);

/// v1 bounds (§8): five alarm slots, 16-byte labels, timer capped just
/// under 100 minutes so the MM:SS display can never overflow its field.
pub const MAX_ALARMS: usize = 5;
pub const LABEL_CAP: usize = 16;
pub const TIMER_CAP_MS: u64 = 99 * 60_000 + 59_000;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Alarm {
    armed: bool,
    /// Generation counter: bumped on arm/disarm/removal. A frame-clock
    /// callback carries (slot, gen); a stale gen means "this deadline was
    /// deleted or re-armed since it was scheduled" — the cancel mechanism
    /// (call_after has no cancel API, by design: disarm-check is exact).
    gen: u64,
    /// Absolute uptime deadline (ms) — the row derives remaining time and
    /// the wall fire time from it; nothing is decremented per frame.
    at_ms: u64,
    label: [u8; LABEL_CAP],
    label_len: usize,
}

const fn empty_alarm() -> Alarm {
    Alarm {
        armed: false,
        gen: 0,
        at_ms: 0,
        label: [0; LABEL_CAP],
        label_len: 0,
    }
}

#[derive(Clone, Copy)]
struct TimerState {
    /// Configured duration; the field the +10s button grows.
    set_ms: u64,
    /// Countdown remaining while PAUSED/idle (the display reads this when
    /// not running).
    remaining_ms: u64,
    /// Absolute deadline while running (uptime ms). The display derives
    /// remaining = end - now; nothing is decremented per frame.
    end_ms: u64,
    running: bool,
    /// Same stale-callback defense as the alarm gen.
    gen: u64,
}

#[derive(Clone, Copy)]
struct Stopwatch {
    accumulated_ms: u64,
    started_at: Option<u64>,
}

struct Clock {
    tab: u8,
    alarms: [Alarm; MAX_ALARMS],
    timer: TimerState,
    sw: Stopwatch,
    /// Monotonic label counter for the quick-add button ("Alarm N") —
    /// armed-count + 1 would collide after a deletion.
    next_label: u8,
}

static CLOCK: IrqSpinLock<Clock> = IrqSpinLock::new(Clock {
    tab: TAB_ALARM,
    alarms: [empty_alarm(); MAX_ALARMS],
    timer: TimerState {
        set_ms: 0,
        remaining_ms: 0,
        end_ms: 0,
        running: false,
        gen: 0,
    },
    sw: Stopwatch {
        accumulated_ms: 0,
        started_at: None,
    },
    next_label: 1,
});

/// Mock wall clock for tests (hh, mm UTC); None = the real CMOS RTC.
static UTC_OVERRIDE: IrqSpinLock<Option<(u8, u8)>> = IrqSpinLock::new(None);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClockError {
    /// All five alarm slots are armed.
    Full,
    /// The frame clock's deadline list is full (shared with animations).
    NoFrameSlot,
}

// ---------------------------------------------------------------------------
// Time sources
// ---------------------------------------------------------------------------

fn now_ms() -> u64 {
    timer::uptime_ms()
}

/// UTC (hour, minute) from the override or the CMOS RTC.
fn utc_now() -> (u8, u8) {
    if let Some(v) = *UTC_OVERRIDE.lock() {
        return v;
    }
    let t = rtc::read();
    (t.hour, t.minute)
}

/// Test hook: pin the wall clock (None returns to the real RTC).
pub fn set_utc_override(v: Option<(u8, u8)>) {
    *UTC_OVERRIDE.lock() = v;
}

/// Back to the virgin state. Bumps every generation counter, so any
/// deadline callback still in flight lands as stale and no-ops — a test
/// can never leak a pending alarm into the next test.
pub fn reset() {
    let mut c = CLOCK.lock();
    // Bumped gens survive the reset (copy out first: the guard derefs as
    // a whole, so interleaving reads with the *c write would not borrow).
    for a in c.alarms.iter_mut() {
        a.armed = false;
        a.gen += 1;
    }
    c.timer.running = false;
    c.timer.gen += 1;
    let alarms = c.alarms;
    let timer_gen = c.timer.gen;
    *c = Clock {
        tab: TAB_ALARM,
        alarms,
        timer: TimerState {
            set_ms: 0,
            remaining_ms: 0,
            end_ms: 0,
            running: false,
            gen: timer_gen,
        },
        sw: Stopwatch {
            accumulated_ms: 0,
            started_at: None,
        },
        next_label: 1,
    };
    drop(c);
    *UTC_OVERRIDE.lock() = None;
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

pub fn tab() -> u8 {
    CLOCK.lock().tab
}

// ---------------------------------------------------------------------------
// Alarms
// ---------------------------------------------------------------------------

pub fn alarm_count() -> usize {
    let c = CLOCK.lock();
    c.alarms.iter().filter(|a| a.armed).count()
}

/// Arm an alarm `delay_ms` from the REAL clock (the blob's +1 min button).
pub fn add_alarm_in(delay_ms: u64, label: &str) -> Result<usize, ClockError> {
    add_alarm_in_at(now_ms(), delay_ms, label)
}

/// The testable twin: everything from an explicit `now`.
pub fn add_alarm_in_at(now: u64, delay_ms: u64, label: &str) -> Result<usize, ClockError> {
    let (idx, gen) = {
        let mut c = CLOCK.lock();
        let Some(idx) = c.alarms.iter().position(|a| !a.armed) else {
            return Err(ClockError::Full);
        };
        let a = &mut c.alarms[idx];
        a.gen += 1;
        a.at_ms = now + delay_ms;
        a.label = [0; LABEL_CAP];
        let n = label.len().min(LABEL_CAP);
        a.label[..n].copy_from_slice(&label.as_bytes()[..n]);
        a.label_len = n;
        a.armed = true;
        (idx, a.gen)
    };
    // Arm OUTSIDE the model lock: frame_clock has its own, and the lock
    // order model -> frame_clock is one-way (the callback takes the model
    // lock and never the reverse nesting).
    let cookie = idx as u64 | (gen << 8);
    if frame_clock::call_after(delay_ms, on_alarm_deadline, cookie).is_err() {
        let mut c = CLOCK.lock();
        c.alarms[idx].armed = false;
        c.alarms[idx].gen += 1;
        return Err(ClockError::NoFrameSlot);
    }
    Ok(idx)
}

/// Disarm slot `idx` (the UI's tap-to-delete). The pending deadline
/// callback becomes stale via the gen bump and no-ops when it lands.
pub fn delete_alarm(idx: usize) {
    let mut c = CLOCK.lock();
    if idx < MAX_ALARMS && c.alarms[idx].armed {
        c.alarms[idx].armed = false;
        c.alarms[idx].gen += 1;
    }
}

/// Frame-clock callback (frame-task context): fire if still armed.
fn on_alarm_deadline(_value: i64, cookie: u64) {
    let idx = (cookie & 0xFF) as usize;
    let gen = cookie >> 8;
    let label = {
        let mut c = CLOCK.lock();
        if idx >= MAX_ALARMS || !c.alarms[idx].armed || c.alarms[idx].gen != gen {
            return; // stale or deleted: the disarm-check is the cancel
        }
        c.alarms[idx].armed = false;
        c.alarms[idx].gen += 1;
        c.alarms[idx].label
    };
    let mut msg = [0u8; 32];
    let head = b"Alarm: ";
    msg[..head.len()].copy_from_slice(head);
    let n = label
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(LABEL_CAP)
        .min(32 - head.len());
    msg[head.len()..head.len() + n].copy_from_slice(&label[..n]);
    let text = core::str::from_utf8(&msg[..head.len() + n]).unwrap_or("Alarm");
    agent_ui::post_system("[clock]", text);
}

// ---------------------------------------------------------------------------
// Timer
// ---------------------------------------------------------------------------

/// +10 s to the configured duration (running: extends the deadline).
/// Capped so MM:SS cannot overflow (§8).
pub fn timer_add_10s() {
    timer_add_10s_at(now_ms());
}

pub fn timer_add_10s_at(now: u64) {
    let mut c = CLOCK.lock();
    if c.timer.running {
        c.timer.end_ms = (c.timer.end_ms + 10_000).min(now + TIMER_CAP_MS);
    } else {
        c.timer.set_ms = (c.timer.set_ms + 10_000).min(TIMER_CAP_MS);
        c.timer.remaining_ms = c.timer.set_ms;
    }
}

/// Start (or resume) the countdown. No-op on a zero duration — a start
/// button that does nothing must say so by not moving (§9).
pub fn timer_start() {
    timer_start_at(now_ms());
}

pub fn timer_start_at(now: u64) {
    let (delay, gen) = {
        let mut c = CLOCK.lock();
        if c.timer.running || c.timer.remaining_ms == 0 {
            return;
        }
        c.timer.running = true;
        c.timer.gen += 1;
        c.timer.end_ms = now + c.timer.remaining_ms;
        (c.timer.remaining_ms, c.timer.gen)
    };
    // Expiry rides the frame clock, so a timer set here fires even when
    // the Clock app is closed. A stale-cookie check inside the callback
    // keeps pause/reset exact (call_after has no cancel, by design).
    let _ = frame_clock::call_after(delay, on_timer_deadline, gen);
}

pub fn timer_pause() {
    timer_pause_at(now_ms());
}

pub fn timer_pause_at(now: u64) {
    let mut c = CLOCK.lock();
    if c.timer.running {
        c.timer.remaining_ms = c.timer.end_ms.saturating_sub(now);
        c.timer.running = false;
        c.timer.gen += 1; // the pending deadline is now stale
    }
}

pub fn timer_reset() {
    let mut c = CLOCK.lock();
    c.timer.running = false;
    c.timer.remaining_ms = c.timer.set_ms;
    c.timer.gen += 1;
}

/// Remaining ms — derived from the deadline, never decremented.
pub fn timer_remaining_ms() -> u64 {
    timer_remaining_ms_at(now_ms())
}

pub fn timer_remaining_ms_at(now: u64) -> u64 {
    let c = CLOCK.lock();
    if c.timer.running {
        c.timer.end_ms.saturating_sub(now)
    } else {
        c.timer.remaining_ms
    }
}

pub fn timer_running() -> bool {
    CLOCK.lock().timer.running
}

fn on_timer_deadline(_value: i64, gen: u64) {
    let fire = {
        let mut c = CLOCK.lock();
        if c.timer.running && c.timer.gen == gen {
            c.timer.running = false;
            c.timer.remaining_ms = 0;
            true
        } else {
            false
        }
    };
    if fire {
        agent_ui::post_system("[clock]", "Timer done");
    }
}

// ---------------------------------------------------------------------------
// Stopwatch
// ---------------------------------------------------------------------------

pub fn sw_start() {
    sw_start_at(now_ms());
}

pub fn sw_start_at(now: u64) {
    let mut c = CLOCK.lock();
    if c.sw.started_at.is_none() {
        c.sw.started_at = Some(now);
    }
}

pub fn sw_stop() {
    sw_stop_at(now_ms());
}

pub fn sw_stop_at(now: u64) {
    let mut c = CLOCK.lock();
    if let Some(t0) = c.sw.started_at.take() {
        c.sw.accumulated_ms += now.saturating_sub(t0);
    }
}

pub fn sw_reset() {
    let mut c = CLOCK.lock();
    c.sw.accumulated_ms = 0;
    c.sw.started_at = None;
}

/// Elapsed ms — accumulated plus the running segment, derived per read.
pub fn sw_elapsed_ms() -> u64 {
    sw_elapsed_ms_at(now_ms())
}

pub fn sw_elapsed_ms_at(now: u64) -> u64 {
    let c = CLOCK.lock();
    c.sw.accumulated_ms
        + c.sw
            .started_at
            .map(|t0| now.saturating_sub(t0))
            .unwrap_or(0)
}

pub fn sw_running() -> bool {
    CLOCK.lock().sw.started_at.is_some()
}

// ---------------------------------------------------------------------------
// Taps (TOOL_CLOCK_TAP): the blob forwards raw coordinates + surface h;
// the model hit-tests against the layout consts — the blob never divides.
// ---------------------------------------------------------------------------

pub fn tap(x: i32, y: i32, h: i32) {
    // The tab band is the bottom strip, always live.
    if y >= h - TAB_BAND_H && x >= 0 && x < DESIGN_W {
        let tab = (x / TAB_CELL_W) as u8;
        let mut c = CLOCK.lock();
        if tab <= TAB_WORLD {
            c.tab = tab;
        }
        return;
    }
    match tab() {
        TAB_ALARM => tap_alarm(x, y),
        TAB_TIMER => tap_timer(x, y),
        TAB_STOPWATCH => tap_stopwatch(x, y),
        _ => {} // World: read-only
    }
}

fn in_rect(x: i32, y: i32, r: (i32, i32, i32, i32)) -> bool {
    x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
}

fn tap_alarm(x: i32, y: i32) {
    if in_rect(x, y, ALARM_ADD_RECT) {
        // The v1 quick-add: one minute out, auto-labeled. A time-picker
        // needs text input in the blob — Part 7.5+ territory (documented
        // in the design review; the model API takes any delay already).
        let mut buf = [0u8; LABEL_CAP];
        let head = b"Alarm ";
        buf[..head.len()].copy_from_slice(head);
        let n = {
            let mut c = CLOCK.lock();
            let n = c.next_label;
            c.next_label = n % 9 + 1;
            n
        };
        buf[head.len()] = b'0' + n;
        let text = core::str::from_utf8(&buf[..7]).unwrap_or("Alarm");
        let _ = add_alarm_in(60_000, text);
        return;
    }
    // Tap a row to delete it (v1 edit = delete + re-add; documented).
    if x >= ALARM_ROW_X.0 && x < ALARM_ROW_X.0 + ALARM_ROW_X.1 && y >= ALARM_ROW_Y0 {
        let row = (y - ALARM_ROW_Y0) / ALARM_ROW_H;
        if row >= 0 && (row as usize) < MAX_ALARMS {
            // Rows display only ARMED alarms, compacted: map the visible
            // row back to its slot.
            let slot = {
                let c = CLOCK.lock();
                let mut seen = 0i32;
                let mut found = None;
                for (i, a) in c.alarms.iter().enumerate() {
                    if a.armed {
                        if seen == row {
                            found = Some(i);
                            break;
                        }
                        seen += 1;
                    }
                }
                found
            };
            if let Some(i) = slot {
                delete_alarm(i);
            }
        }
    }
}

fn tap_timer(x: i32, y: i32) {
    if in_rect(x, y, TIMER_ADD_RECT) {
        timer_add_10s();
    } else if in_rect(x, y, TIMER_START_RECT) {
        if timer_running() {
            timer_pause();
        } else {
            timer_start();
        }
    } else if in_rect(x, y, TIMER_RESET_RECT) {
        timer_reset();
    }
}

fn tap_stopwatch(x: i32, y: i32) {
    if in_rect(x, y, SW_START_RECT) {
        if sw_running() {
            sw_stop();
        } else {
            sw_start();
        }
    } else if in_rect(x, y, SW_RESET_RECT) {
        sw_reset();
    }
}

// ---------------------------------------------------------------------------
// Lines (TOOL_CLOCK_LINE): the whole view as pre-formatted text. The blob
// fetches line i of tab t and draws it at the static slot position; a
// None (-EINVAL) line means "nothing here" (e.g. an unused alarm row).
// ---------------------------------------------------------------------------

/// Line counts per tab (alarms use up to 7: title, add, 5 rows).
pub const ALARM_LINES: u64 = 7;
pub const TIMER_LINES: u64 = 5;
pub const SW_LINES: u64 = 4;
pub const WORLD_LINES: u64 = 4;

pub fn line(tab: u8, idx: u64) -> Option<([u8; 64], usize)> {
    line_at(tab, idx, now_ms())
}

pub fn line_at(tab: u8, idx: u64, now: u64) -> Option<([u8; 64], usize)> {
    let mut out = [0u8; 64];
    let n = match tab {
        TAB_ALARM => alarm_line(idx, now, &mut out)?,
        TAB_TIMER => timer_line(idx, now, &mut out)?,
        TAB_STOPWATCH => sw_line(idx, now, &mut out)?,
        TAB_WORLD => world_line(idx, &mut out)?,
        _ => return None,
    };
    Some((out, n))
}

fn put(out: &mut [u8; 64], n: usize, s: &str) -> usize {
    let b = s.as_bytes();
    let take = b.len().min(64 - n);
    out[n..n + take].copy_from_slice(&b[..take]);
    n + take
}

/// Two zero-padded decimal digits (v assumed < 100 — the caps guarantee it).
fn put2(out: &mut [u8; 64], n: usize, v: u64) -> usize {
    let v = v % 100;
    out[n] = b'0' + (v / 10) as u8;
    out[n + 1] = b'0' + (v % 10) as u8;
    n + 2
}

fn alarm_line(idx: u64, now: u64, out: &mut [u8; 64]) -> Option<usize> {
    // The wall clock is read BEFORE the model lock: the RTC is port I/O,
    // and the lock order here is UTC_OVERRIDE (leaf) then CLOCK.
    let (utc_hh, utc_mm) = utc_now();
    let c = CLOCK.lock();
    match idx {
        0 => Some(put(out, 0, "Alarm")),
        1 => Some(put(out, 0, "[+] alarm in 1 min")),
        2..=6 => {
            let row = (idx - 2) as usize;
            // Compacted view of the armed slots (fixed slots, no shifting:
            // a pending deadline cookie names a slot, so the list view
            // must never move an alarm between slots).
            let mut seen = 0usize;
            let mut found = None;
            for a in c.alarms.iter() {
                if a.armed {
                    if seen == row {
                        found = Some(*a);
                        break;
                    }
                    seen += 1;
                }
            }
            let Some(a) = found else {
                if row == 0 {
                    return Some(put(out, 0, "no alarms yet"));
                }
                return None;
            };
            // "HH:MM label" — the wall fire time = UTC now + remaining.
            let remaining = a.at_ms.saturating_sub(now);
            let total_min = utc_hh as u64 * 60 + utc_mm as u64 + remaining / 60_000;
            let mut n = put2(out, 0, (total_min / 60) % 24);
            n = put(out, n, ":");
            n = put2(out, n, total_min % 60);
            n = put(out, n, " ");
            let label = core::str::from_utf8(&a.label[..a.label_len]).unwrap_or("Alarm");
            Some(put(out, n, label))
        }
        _ => None,
    }
}

fn timer_line(idx: u64, now: u64, out: &mut [u8; 64]) -> Option<usize> {
    match idx {
        0 => Some(put(out, 0, "Timer")),
        1 => {
            let ms = timer_remaining_ms_at(now);
            let total_s = ms / 1000;
            let mut n = put2(out, 0, total_s / 60);
            n = put(out, n, ":");
            n = put2(out, n, total_s % 60);
            Some(n)
        }
        2 => Some(put(out, 0, "+10s")),
        3 => Some(put(out, 0, if timer_running() { "pause" } else { "start" })),
        4 => Some(put(out, 0, "reset")),
        _ => None,
    }
}

fn sw_line(idx: u64, now: u64, out: &mut [u8; 64]) -> Option<usize> {
    match idx {
        0 => Some(put(out, 0, "Stopwatch")),
        1 => {
            let ms = sw_elapsed_ms_at(now);
            let total_s = ms / 1000;
            let mut n = put2(out, 0, total_s / 60);
            n = put(out, n, ":");
            n = put2(out, n, total_s % 60);
            n = put(out, n, ".");
            out[n] = b'0' + ((ms / 100) % 10) as u8;
            Some(n + 1)
        }
        2 => Some(put(out, 0, if sw_running() { "stop" } else { "start" })),
        3 => Some(put(out, 0, "reset")),
        _ => None,
    }
}

/// World clock: hardcoded whole-hour offsets from UTC (7.7; no DST
/// database in v1 — the honest bound, documented in rtc.rs as well).
const WORLD_CITIES: [(&str, i32); 3] = [
    ("Brussels", 1),
    ("Tokyo", 9),
    ("New York", -5),
];

fn world_line(idx: u64, out: &mut [u8; 64]) -> Option<usize> {
    match idx {
        0 => Some(put(out, 0, "World clock")),
        1..=3 => {
            let (name, off) = WORLD_CITIES[(idx - 1) as usize];
            let (hh, mm) = utc_now();
            let local_hh = (hh as i32 + off).rem_euclid(24) as u64;
            let mut n = put(out, 0, name);
            n = put(out, n, " ");
            n = put2(out, n, local_hh);
            n = put(out, n, ":");
            n = put2(out, n, mm as u64);
            Some(n)
        }
        _ => None,
    }
}
