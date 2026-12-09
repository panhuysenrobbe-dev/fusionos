//! CMOS real-time clock (Part 7.3/7.7): the wall clock behind the home
//! screen's greeting and the Clock app's alarms and world clock.
//!
//! The RTC lives behind ports 0x70/0x71 (the same ISA fixture since the
//! PC/AT); QEMU emulates it faithfully and seeds it from the host clock
//! in UTC. Register 0x0B tells us the data format (BCD vs binary, 12 vs
//! 24 hour); we honor it instead of assuming, because a BIOS can flip
//! either bit. Register 0x0A's update-in-progress bit gates the read so
//! we never catch the clock mid-increment (a torn 09:59:59 -> 10:00:00
//! read would otherwise flash a wrong time).
//!
//! v1 deliberately exposes UTC only: the home greeting's time-of-day and
//! the Clock app's hardcoded world-clock offsets (7.7) are computed from
//! it by the callers. Timezone DATABASES are a Part 8+ concern.

use crate::arch::x86_64::io::{inb, outb};

const INDEX_PORT: u16 = 0x70;
const DATA_PORT: u16 = 0x71;

const REG_SECONDS: u8 = 0x00;
const REG_MINUTES: u8 = 0x02;
const REG_HOURS: u8 = 0x04;
const REG_DAY: u8 = 0x07;
const REG_MONTH: u8 = 0x08;
const REG_YEAR: u8 = 0x09;
const REG_STATUS_A: u8 = 0x0A;
const REG_STATUS_B: u8 = 0x0B;

/// One wall-clock reading. Ranges are validated by the self-test; the
/// year is the raw two-digit CMOS value (20xx is the sane assumption for
/// any machine that boots this kernel).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RtcTime {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    pub month: u8,
    pub year: u8,
}

/// Read one RTC register. The NMI-enable bit (0x80) is deliberately left
/// clear on the index write: NMIs are not part of this kernel's design,
/// and leaving the bit untouched would require a read-modify-write race
/// against nothing we control.
fn read_reg(reg: u8) -> u8 {
    // SAFETY: ports 0x70/0x71 are the standard CMOS/RTC fixture; the
    // index write selects a register, the data read returns it. No other
    // device in the supported machine owns these ports.
    unsafe {
        outb(INDEX_PORT, reg);
        inb(DATA_PORT)
    }
}

/// BCD -> binary. Only called when status B says the clock is in BCD
/// mode (its default on real BIOSes and QEMU alike).
fn bcd(v: u8) -> u8 {
    (v >> 4) * 10 + (v & 0x0F)
}

/// Read the clock once. Spins (bounded) while an update is in progress;
/// the UIP window is at most ~244 µs, so 100k port reads is generous —
/// a wedged RTC falls through to a possibly-torn read instead of
/// hanging the kernel (§9: degraded, never deadlocked).
pub fn read() -> RtcTime {
    for _ in 0..100_000 {
        if read_reg(REG_STATUS_A) & 0x80 == 0 {
            break;
        }
    }
    let status_b = read_reg(REG_STATUS_B);
    let is_bcd = status_b & 0x04 == 0;
    let is_24h = status_b & 0x02 != 0;

    let mut raw = (
        read_reg(REG_SECONDS),
        read_reg(REG_MINUTES),
        read_reg(REG_HOURS),
        read_reg(REG_DAY),
        read_reg(REG_MONTH),
        read_reg(REG_YEAR),
    );
    if is_bcd {
        raw = (
            bcd(raw.0),
            bcd(raw.1),
            // In 12h mode the PM bit (0x80) rides the BCD hour; the
            // decode below masks it off either way.
            bcd(raw.2 & 0x7F) | (raw.2 & 0x80),
            bcd(raw.3),
            bcd(raw.4),
            bcd(raw.5),
        );
    }
    let (second, minute, mut hour, day, month, year) = raw;
    if !is_24h {
        // 12-hour mode: bit 7 = PM, and 12 AM/PM is 0/12 in 24-hour time.
        let pm = hour & 0x80 != 0;
        hour &= 0x7F;
        hour = match (hour % 12, pm) {
            (h, false) => h,       // 12 AM -> 0, 1-11 AM unchanged
            (h, true) => h + 12,   // 12 PM -> 12, 1-11 PM -> 13-23
        };
    }
    RtcTime { second, minute, hour, day, month, year }
}

/// The current UTC hour (0-23) — what the home greeting's time-of-day
/// needs. Reading one register is the same port dance as reading six, so
/// this is just read().hour, named for the call site.
pub fn hour() -> u8 {
    read().hour
}
