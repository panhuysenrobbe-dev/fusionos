//! APIC subsystem: Local APIC (LAPIC) + I/O APIC, and the live migration
//! path from the legacy 8259 PIC.
//!
//! Why migrate at all: the PIC gives us 15 IRQ lines, no MSI, no SMP, and a
//! port I/O protocol from 1985. The APIC gives us 224 redirection entries on
//! the I/O APIC, per-CPU interrupt control on the LAPIC, a high-resolution
//! timer, and the EOI/TPR model every modern OS uses. Part 3's dispatch
//! layer was deliberately controller-agnostic, so the migration below swaps
//! plumbing under `irq_dispatch` without touching a single driver.
//!
//! Registers are MMIO: LAPIC at 0xFEE0_0000 (per MADT/override), I/O APIC
//! at 0xFEC0_0000 (per MADT). Both are outside RAM, so they are reached
//! through memory::map_mmio's dedicated window — never via phys_to_virt.

use super::pic;
use crate::acpi::MadtInfo;
use super::io::{rdmsr, wrmsr};
use crate::{memory, timer};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const IA32_APIC_BASE_MSR: u32 = 0x1B;
const APIC_BASE_ENABLE: u64 = 1 << 11; // APIC global enable
const APIC_BASE_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

// LAPIC register offsets (from its MMIO base).
const LAPIC_ID: usize = 0x020;
const LAPIC_TPR: usize = 0x080; // Task Priority Register
const LAPIC_EOI: usize = 0x0B0; // End Of Interrupt
const LAPIC_SVR: usize = 0x0F0; // Spurious Vector Register
const LAPIC_LVT_TIMER: usize = 0x320;
const LAPIC_LVT_LINT0: usize = 0x350;
const LAPIC_LVT_LINT1: usize = 0x360;
const LAPIC_LVT_ERROR: usize = 0x370;
const LAPIC_TIMER_ICR: usize = 0x380; // Initial Count
const LAPIC_TIMER_CCR: usize = 0x390; // Current Count
const LAPIC_TIMER_DCR: usize = 0x3E0; // Divide Configuration

const SVR_SOFTWARE_ENABLE: u32 = 1 << 8;
/// LAPIC spurious interrupt vector. In APIC mode this — not the 8259's
/// phantom IRQ7/ISR dance — is how spurious interrupts surface: the LAPIC
/// delivers this vector and needs NO EOI for it.
pub const SPURIOUS_VECTOR: u8 = 0xFF;

const LVT_MASKED: u32 = 1 << 16;
const LVT_TIMER_PERIODIC: u32 = 1 << 17;
/// LVT delivery mode 0b111: deliver the PIC's INTR pin through the LAPIC
/// ("virtual wire mode" — how a BIOS leaves the system when a PIC is in use).
const LVT_DELIVERY_EXTINT: u32 = 0b111 << 8;

/// Vectors match the old PIC layout (IRQ n -> 0x20 + n) so irq_dispatch and
/// every registered handler keep working unchanged through the migration.
const TIMER_VECTOR: u8 = 0x20;
const KEYBOARD_VECTOR: u8 = 0x21;
const KEYBOARD_ISA_IRQ: u8 = 1;

// I/O APIC register window: two 32-bit registers, IOREGSEL selects and
// IOWIN reads/writes the selected internal register.
const IOAPIC_REGSEL: usize = 0x00;
const IOAPIC_IOWIN: usize = 0x10;
const IOAPIC_VER: u32 = 0x01;
/// Redirection entry n lives at internal registers 0x10 + 2n (low 32 bits)
/// and 0x11 + 2n (high 32 bits) — the two-index-per-entry quirk is why the
/// helpers below take the entry index and derive both register numbers.
const IOREDTBL_BASE: u32 = 0x10;

// Redirection entry bit fields (low dword).
const REDIR_POLARITY_LOW: u32 = 1 << 13;
const REDIR_TRIGGER_LEVEL: u32 = 1 << 15;
const REDIR_MASKED: u32 = 1 << 16;

/// LAPIC timer runs at 100 Hz like the PIT did, so timer.rs's tick math and
/// every timing test stay valid unchanged.
const LAPIC_TICK_HZ: u64 = timer::TICK_HZ;
/// Calibration window: 5 PIT ticks at 100 Hz = 50 ms. Long enough to make
/// the +-1 PIT tick sampling error ~2%, short enough to keep boot fast.
const CALIBRATION_TICKS: u64 = 5;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Virtual bases of the mapped MMIO windows (0 = not mapped yet).
static LAPIC_BASE: AtomicUsize = AtomicUsize::new(0);
static IOAPIC_BASE: AtomicUsize = AtomicUsize::new(0);
/// GSI base of the I/O APIC we route ISA interrupts through.
static IOAPIC_GSI_BASE: AtomicUsize = AtomicUsize::new(0);
/// Measured LAPIC timer frequency in Hz, set by calibration.
static LAPIC_TIMER_HZ: AtomicU64 = AtomicU64::new(0);
/// True once the LAPIC timer + IOAPIC fully own IRQ delivery.
static MIGRATED: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Register access
// ---------------------------------------------------------------------------

fn lapic_read(offset: usize) -> u32 {
    let base = LAPIC_BASE.load(Ordering::Relaxed);
    debug_assert!(base != 0, "LAPIC accessed before apic::init");
    // SAFETY: base was mapped as MMIO in init(); offsets are register
    // indices inside its 4 KiB window; volatile because MMIO.
    unsafe { ((base + offset) as *const u32).read_volatile() }
}

fn lapic_write(offset: usize, value: u32) {
    let base = LAPIC_BASE.load(Ordering::Relaxed);
    debug_assert!(base != 0, "LAPIC accessed before apic::init");
    // SAFETY: see lapic_read.
    unsafe { ((base + offset) as *mut u32).write_volatile(value) }
}

fn ioapic_read(reg: u32) -> u32 {
    let base = IOAPIC_BASE.load(Ordering::Relaxed);
    debug_assert!(base != 0, "IOAPIC accessed before apic::init");
    // SAFETY: as above. A 32-bit write to IOREGSEL is what every OS does;
    // the register is architecturally 8-bit but sits in a 32-bit window.
    unsafe {
        ((base + IOAPIC_REGSEL) as *mut u32).write_volatile(reg);
        ((base + IOAPIC_IOWIN) as *const u32).read_volatile()
    }
}

fn ioapic_write(reg: u32, value: u32) {
    let base = IOAPIC_BASE.load(Ordering::Relaxed);
    debug_assert!(base != 0, "IOAPIC accessed before apic::init");
    // SAFETY: see ioapic_read.
    unsafe {
        ((base + IOAPIC_REGSEL) as *mut u32).write_volatile(reg);
        ((base + IOAPIC_IOWIN) as *mut u32).write_volatile(value);
    }
}

// ---------------------------------------------------------------------------
// Public LAPIC interface
// ---------------------------------------------------------------------------

/// This CPU's LAPIC id (0 on QEMU's default single vCPU).
pub fn lapic_id() -> u8 {
    (lapic_read(LAPIC_ID) >> 24) as u8
}

/// Raw Spurious Vector Register — read-back for the self-tests.
pub fn lapic_svr() -> u32 {
    lapic_read(LAPIC_SVR)
}

/// Signal end-of-interrupt to the LAPIC. Writing 0 to the EOI register
/// clears the highest-priority in-service interrupt. Called by
/// interrupts::irq_ack once APIC mode is active — drivers never see this.
pub fn eoi() {
    lapic_write(LAPIC_EOI, 0);
}

pub fn is_migrated() -> bool {
    MIGRATED.load(Ordering::Relaxed)
}

/// Measured LAPIC timer frequency (0 before calibration).
pub fn lapic_timer_hz() -> u64 {
    LAPIC_TIMER_HZ.load(Ordering::Relaxed)
}

/// The timer reload value derived from calibration (0 before calibration).
pub fn lapic_timer_reload() -> u32 {
    let hz = LAPIC_TIMER_HZ.load(Ordering::Relaxed);
    if hz == 0 { 0 } else { (hz / LAPIC_TICK_HZ) as u32 }
}

// ---------------------------------------------------------------------------
// Init: enable the LAPIC, map both MMIO windows, sanitize LVT entries
// ---------------------------------------------------------------------------

/// Enable and map the LAPIC and the ISA-covering I/O APIC. Everything is
/// left MASKED here; `migrate` performs the actual switch once interrupts
/// are on (calibration needs the PIT still ticking).
pub fn init(madt: &MadtInfo) -> Result<(), &'static str> {
    // 1. Enable the LAPIC globally via IA32_APIC_BASE (bit 11). Under QEMU
    //    it is already enabled; setting the bit again is harmless and makes
    //    the requirement explicit.
    //
    // SAFETY: IA32_APIC_BASE exists on every APIC-capable x86_64 CPU (MADT
    // parsing already succeeded); bit 11 is the documented enable bit.
    let apic_base = unsafe { rdmsr(IA32_APIC_BASE_MSR) };
    // SAFETY: as above; we preserve the base address and BSP bit.
    unsafe { wrmsr(IA32_APIC_BASE_MSR, apic_base | APIC_BASE_ENABLE) };
    let _msr_base = apic_base & APIC_BASE_ADDR_MASK; // kept for diagnostics

    // 2. Map the LAPIC MMIO window. The MADT type-5 override (already folded
    //    into madt.lapic_phys by the ACPI parser) wins over the MSR base.
    let lapic_va = memory::map_mmio(madt.lapic_phys, 4096, false);
    LAPIC_BASE.store(lapic_va as usize, Ordering::Relaxed);

    // 3. Software-enable the LAPIC: SVR = spurious vector 0xFF | bit 8.
    lapic_write(LAPIC_SVR, SVR_SOFTWARE_ENABLE | SPURIOUS_VECTOR as u32);
    // Accept interrupts of ALL priorities: TPR=0 means "no task-priority
    // masking". (A real scheduler would use TPR for priority classes later.)
    lapic_write(LAPIC_TPR, 0);
    // 4. Sanitize the LVT lines. Everything is masked EXCEPT LINT0, which is
    //    programmed to ExtINT mode: the textbook "virtual wire" setup where
    //    the 8259 PIC's INTR output is delivered through the LAPIC to the CPU.
    //    Masking LINT0 instead leaves the PIC's INTR line asserted with no
    //    delivery path; under QEMU's TCG the latched hard-IRQ then resolves
    //    to vector -1 at the first sti boundary, surfacing as a #GP with the
    //    nonsense error code 0xFFFFFFFFFFFFFFFA. ExtINT gives the pending
    //    line a real route: the CPU queries the PIC and gets vector 0x20+.
    lapic_write(LAPIC_LVT_TIMER, LVT_MASKED);
    lapic_write(LAPIC_LVT_LINT0, LVT_DELIVERY_EXTINT);
    lapic_write(LAPIC_LVT_LINT1, LVT_MASKED);
    lapic_write(LAPIC_LVT_ERROR, LVT_MASKED);
    // 5. Clear anything that might be in service from firmware.
    lapic_write(LAPIC_EOI, 0);

    // Read-back: if the SVR enable bit didn't stick, the LAPIC is not really
    // there (or not mapped) — fail loudly instead of debugging a silent PIC.
    if lapic_read(LAPIC_SVR) & SVR_SOFTWARE_ENABLE == 0 {
        return Err("LAPIC software enable did not stick");
    }

    // 6. Map the I/O APIC that owns the ISA GSIs (gsi_base == 0). Machines
    //    with several I/O APICs are out of scope for now (logged, not fatal).
    let ioapic = madt
        .ioapics
        .iter()
        .find(|io| io.gsi_base == 0)
        .or(madt.ioapics.first())
        .ok_or("no I/O APIC in MADT")?;
    let ioapic_va = memory::map_mmio(ioapic.address, 4096, false);
    IOAPIC_BASE.store(ioapic_va as usize, Ordering::Relaxed);
    IOAPIC_GSI_BASE.store(ioapic.gsi_base as usize, Ordering::Relaxed);

    // 7. Mask the ENTIRE redirection table. The reset state of an I/O APIC
    //    entry is NOT guaranteed to be masked, and an unmasked entry carries
    //    a garbage vector — fed by an asserted line it delivers a random
    //    vector whose IDT gate is empty (instant #GP at the first sti).
    //    This is not theoretical: the PIT's OUT0 line pulses I/O APIC INTIN2
    //    continuously, whether or not the PIC forwards IRQ0 to the CPU.
    for i in 0..ioapic_redirection_entries() {
        ioapic_write(IOREDTBL_BASE + 2 * i, REDIR_MASKED);
    }

    Ok(())
}

/// Number of redirection entries on the selected I/O APIC (max index + 1),
/// read from the version register. 24 on QEMU's ICH9.
pub fn ioapic_redirection_entries() -> u32 {
    ((ioapic_read(IOAPIC_VER) >> 16) & 0xFF) + 1
}

// ---------------------------------------------------------------------------
// I/O APIC routing
// ---------------------------------------------------------------------------

/// Decode MADT ISO flags into redirection-entry polarity/trigger bits.
/// ISO bits 0-1 polarity: 0 = bus default (ISA: active high), 1 = high,
/// 3 = low. Bits 2-3 trigger: 0 = bus default (ISA: edge), 1 = edge,
/// 3 = level. Values 2 are reserved — treated as the default.
fn iso_to_redir_bits(flags: u16) -> u32 {
    let mut bits = 0u32;
    if flags & 0b11 == 0b11 {
        bits |= REDIR_POLARITY_LOW;
    }
    if (flags >> 2) & 0b11 == 0b11 {
        bits |= REDIR_TRIGGER_LEVEL;
    }
    bits
}

/// Program I/O APIC redirection entry for `gsi`: deliver to this LAPIC as
/// `vector`, honoring ISO polarity/trigger flags, optionally leaving the
/// entry masked.
///
/// Write order matters: HIGH dword first (destination LAPIC id), LOW dword
/// second. Writing LOW first could arm a half-programmed entry that points
/// at whatever destination was there before.
fn route_gsi(gsi: u32, vector: u8, iso_flags: u16, masked: bool) {
    let index = gsi - IOAPIC_GSI_BASE.load(Ordering::Relaxed) as u32;
    debug_assert!(index < ioapic_redirection_entries(), "GSI {} out of range", gsi);
    let low_reg = IOREDTBL_BASE + 2 * index;
    let high_reg = low_reg + 1;

    let mut low = vector as u32; // delivery mode 000 (fixed), dest mode 0 (physical)
    low |= iso_to_redir_bits(iso_flags);
    if masked {
        low |= REDIR_MASKED;
    }
    let high = (lapic_id() as u32) << 24;

    ioapic_write(high_reg, high);
    ioapic_write(low_reg, low);
}

/// Read back a redirection entry (low, high) for verification tests.
pub fn read_redirection(gsi: u32) -> (u32, u32) {
    let index = gsi - IOAPIC_GSI_BASE.load(Ordering::Relaxed) as u32;
    let low_reg = IOREDTBL_BASE + 2 * index;
    (ioapic_read(low_reg), ioapic_read(low_reg + 1))
}

// ---------------------------------------------------------------------------
// Calibration + migration
// ---------------------------------------------------------------------------

/// Measure the LAPIC timer against the PIT (still driving `timer::ticks`
/// at 100 Hz): run the LAPIC timer at full speed for CALIBRATION_TICKS PIT
/// ticks and see how far it counted down.
///
/// The LVT timer entry stays MASKED the whole time: a mid-calibration LAPIC
/// delivery would try to EOI a controller that isn't in charge yet.
/// Requires interrupts to be enabled (PIT IRQs must fire).
fn calibrate_lapic_timer() -> Result<u32, &'static str> {
    // Divide configuration 0b1011 = divide by 1: count at raw bus/core
    // frequency for maximum resolution.
    lapic_write(LAPIC_TIMER_DCR, 0b1011);
    // One-shot mode, masked, vector irrelevant while masked.
    lapic_write(LAPIC_LVT_TIMER, LVT_MASKED | TIMER_VECTOR as u32);
    lapic_write(LAPIC_TIMER_ICR, 0xFFFF_FFFF);

    let start = timer::ticks();
    while timer::ticks() - start < CALIBRATION_TICKS {
        crate::hlt();
    }
    let elapsed = 0xFFFF_FFFFu32.wrapping_sub(lapic_read(LAPIC_TIMER_CCR));
    lapic_write(LAPIC_TIMER_ICR, 0); // stop the counter

    if elapsed == 0 {
        return Err("LAPIC timer did not count");
    }
    // elapsed counts over (CALIBRATION_TICKS / 100) seconds.
    let hz = elapsed as u64 * (timer::TICK_HZ / CALIBRATION_TICKS);
    LAPIC_TIMER_HZ.store(hz, Ordering::Relaxed);

    let reload = hz / LAPIC_TICK_HZ;
    if reload == 0 || reload > 0x0FFF_FFFF {
        return Err("LAPIC timer calibration out of sane range");
    }
    Ok(reload as u32)
}

/// The atomic switch: IOAPIC + LAPIC timer take over from the PIC/PIT.
///
/// Sequence (order matters — see the double-delivery note):
///   1. Program the keyboard redirection entry MASKED.
///   2. Flip the dispatch layer to APIC EOIs.
///   3. Mask every PIC line (the PIC pair is kept remapped but inert, as a
///      documented fallback).
///   4. Arm the LAPIC timer in periodic mode with the calibrated reload.
///   5. Unmask the keyboard entry.
/// Only now may real APIC interrupts arrive — programmed and routed.
pub fn migrate(madt: &MadtInfo) -> Result<(), &'static str> {
    if is_migrated() {
        return Ok(());
    }
    let reload = calibrate_lapic_timer()?;

    // 1. Keyboard: ISA IRQ 1 -> GSI via ISO lookup (usually identity).
    let (gsi, flags) = madt.resolve_isa_irq(KEYBOARD_ISA_IRQ);
    route_gsi(gsi, KEYBOARD_VECTOR, flags, true);

    // 2+3. The switch itself: from here on irq_dispatch EOI's the LAPIC,
    // and the PIC stops forwarding anything. Keyboard cannot be live on
    // both controllers at once — the entry above is still masked. LINT0's
    // ExtINT virtual wire is retired too: the IOAPIC owns IRQ routing now.
    super::interrupts::set_controller_apic();
    pic::disable();
    lapic_write(LAPIC_LVT_LINT0, LVT_MASKED);

    // 4. Periodic timer at the calibrated 100 Hz.
    lapic_write(LAPIC_TIMER_ICR, reload);
    lapic_write(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | LVT_TIMER_PERIODIC);

    // 5. Keyboard goes live on the IOAPIC.
    route_gsi(gsi, KEYBOARD_VECTOR, flags, false);

    MIGRATED.store(true, Ordering::Relaxed);
    Ok(())
}
