//! Programmable Interval Timer (PIT, channel 0) — the kernel's heartbeat.
//!
//! Why the PIT and not the LAPIC timer: the LAPIC timer's frequency is
//! bus-derived and must be CALIBRATED against a known reference — usually
//! the PIT. So the PIT is needed either way; doing it alone keeps Part 3
//! dependency-free. The LAPIC timer (per-CPU, deadline mode) is the obvious
//! Part 4 upgrade once APIC support lands.
//!
//! Frequency: 100 Hz = one 10 ms tick. That is the classic Unix HZ value:
//! coarse enough that the IRQ cost is negligible, fine enough for delays
//! and round-robin timeslices. The divisor math uses 1193182 Hz — the PIT
//! oscillator is 14.31818 MHz / 12 = 1,193,181.6..., which rounds to
//! 1193182, not the often-copied 1193180 (that typo costs ~1.7 ppm).

use crate::arch::x86_64::interrupts;
use crate::arch::x86_64::io::outb;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub const PIT_BASE_HZ: u64 = 1_193_182;
pub const TICK_HZ: u64 = 100;
/// Milliseconds per tick; used for both uptime and delay conversion.
pub const MS_PER_TICK: u64 = 1000 / TICK_HZ; // 10

const PIT_CHANNEL0: u16 = 0x40;
const PIT_COMMAND: u16 = 0x43;

static TICKS: AtomicU64 = AtomicU64::new(0);

/// Program channel 0 for mode 3 (square wave) at TICK_HZ, register the IRQ0
/// handler, and unmask the line. Interrupts themselves are enabled later
/// (sti in _start) — the PIT will already be running, and its IRQs simply
/// wait at the masked CPU until then.
pub fn init() {
    interrupts::register_irq_handler(0, on_timer_tick);

    // Command byte: channel 0 (00), lobyte-then-hibyte (11), mode 3 (011),
    // binary counter (0) -> 0b0011_0110.
    let divisor = (PIT_BASE_HZ / TICK_HZ) as u16; // 11931 -> 100.0015 Hz actual
    // SAFETY: standard PIT ports; divisor loaded lobyte-then-hibyte as the
    // command byte requires.
    unsafe {
        outb(PIT_COMMAND, 0b0011_0110);
        outb(PIT_CHANNEL0, divisor as u8);
        outb(PIT_CHANNEL0, (divisor >> 8) as u8);
    }

    crate::arch::unmask_irq(0);
}

/// The timer IRQ handler. It does EXACTLY one thing: bump the counter.
/// The dispatcher sends the EOI after we return. No printing, no
/// allocation, no blocking — see the IRQ context rules in interrupts.rs.
/// `pub(crate)` so the IrqSpinLock test can chain to it while it borrows
/// the IRQ0 slot.
pub(crate) fn on_timer_tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    let hook = TICK_HOOK.load(Ordering::Relaxed);
    if hook != 0 {
        // SAFETY: non-zero values only ever come from set_tick_hook, which
        // takes a plain fn() pointer.
        let f: fn() = unsafe { core::mem::transmute(hook) };
        f();
    }
    // Permanent second slot: the UI frame clock (Part 6.3). Separate from
    // the test slot above so a test can never dislodge the UI heartbeat.
    let frame_hook = FRAME_HOOK.load(Ordering::Relaxed);
    if frame_hook != 0 {
        // SAFETY: same discipline as TICK_HOOK (fn() pointers only).
        let f: fn() = unsafe { core::mem::transmute(frame_hook) };
        f();
    }
}

/// Optional callback fired from the tick, in IRQ context, right after the
/// counter bumps. One slot, last write wins — exists for the IrqSpinLock
/// test, which needs IRQ-context lock contention without owning the vector.
static TICK_HOOK: AtomicUsize = AtomicUsize::new(0);

pub fn set_tick_hook(hook: Option<fn()>) {
    TICK_HOOK.store(hook.map_or(0, |f| f as usize), Ordering::Relaxed);
}

/// The frame clock's permanent tick hook (6.3), fired AFTER the test slot.
/// Registered once by ui::frame_clock::init; never overwritten afterwards.
static FRAME_HOOK: AtomicUsize = AtomicUsize::new(0);

pub fn set_frame_hook(hook: fn()) {
    FRAME_HOOK.store(hook as usize, Ordering::Relaxed);
}

/// Ticks since boot (monotonic, wraps after ~5.8 billion years).
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Milliseconds since boot, derived from the tick counter.
pub fn uptime_ms() -> u64 {
    ticks() * MS_PER_TICK
}

/// Busy-wait for at least `ms` milliseconds. Uses `hlt` in the loop so the
/// CPU idles between ticks instead of burning cycles — each timer IRQ wakes
/// us, we re-check, we go back to sleep. Requires interrupts enabled.
pub fn delay(ms: u64) {
    let start = ticks();
    let wait_ticks = ms.div_ceil(MS_PER_TICK);
    while ticks() - start < wait_ticks {
        crate::hlt();
    }
}
