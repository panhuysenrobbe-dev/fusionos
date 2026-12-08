//! Cycle-budget reporting for the riscv64 boot paths.
//!
//! `make rv64-sim` (static home screen) and `make rv64-sim-shell` (the real
//! shell with scripted taps) both end with one labelled line, so the cost of
//! the demo is readable straight from the log. The only tick source is the
//! hart's `mcycle` counter; nothing else is measured here.

use core::fmt::Write;

/// `mcycle` ticks per millisecond on the nominal hart clock.
///
/// 1 GHz is the figure the chip side already assumes (`sw/m4_selftest.c`
/// counts display lines against a 1 GHz core and notes it as the vsync/clock
/// reference), so the boot code here reads `mcycle` and divides by this one
/// constant. QEMU's `-machine virt` advances `mcycle` at its own timebase, so
/// the derived milliseconds are exact only on the Fusion simulator — the raw
/// tick delta printed on the same line is exact everywhere.
pub const CYCLES_PER_MS: u64 = 1_000_000;

/// Print one measured window: `label` names the boot path, `start`/`end` are
/// `mcycle` samples around the work (both are absolute cycle values, so the
/// delta and the since-reset total are on the same line).
#[allow(dead_code)] // the shell path is the only caller once `shell-ui` is on
pub fn cycles(label: &str, start: u64, end: u64) {
    let delta = end.saturating_sub(start);
    let _ = write!(
        crate::Uart,
        "[report] mcycle {}: start={} end={} delta={} (~{} ms at {} ticks/ms)\n",
        label,
        start,
        end,
        delta,
        delta / CYCLES_PER_MS,
        CYCLES_PER_MS,
    );
}