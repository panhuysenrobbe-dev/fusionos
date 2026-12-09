//! Legacy 8259 Programmable Interrupt Controller (master + slave pair).
//!
//! Why the PIC and not the APIC: the APIC path requires ACPI table parsing
//! (RSDP -> RSDT/XSDT -> MADT) before the LAPIC or IOAPIC can even be
//! addressed — a subsystem of its own. The PIC is five port writes to remap,
//! works identically on every PC and every emulator, and fully covers a
//! single-core kernel with two devices (timer, keyboard). The dispatch layer
//! in interrupts.rs is controller-agnostic, so a later APIC migration
//! touches pic.rs and nothing else. See the design-decisions section.
//!
//! Remap: the 8259's factory default vectors (0x08-0x0F / 0x70-0x78) collide
//! with CPU exceptions — the original sin of the PC, kept for DOS
//! compatibility. We move them to 0x20-0x2F, right above the exception range.

use super::io::{inb, io_wait, outb};

pub const PIC_OFFSET_MASTER: u8 = 0x20; // IRQ 0-7  -> vectors 0x20-0x27
pub const PIC_OFFSET_SLAVE: u8 = 0x28; // IRQ 8-15 -> vectors 0x28-0x2F

const PIC1_CMD: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_CMD: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;

const CMD_EOI: u8 = 0x20; // non-specific end-of-interrupt
const ICW1_INIT: u8 = 0x10;
const ICW1_ICW4: u8 = 0x01;
const ICW4_8086: u8 = 0x01;
const OCW3_READ_ISR: u8 = 0x0B; // next read from CMD returns the ISR

/// Remap both PICs and mask every IRQ line. Devices unmask their own line
/// (timer, keyboard) when their handler is registered.
pub fn init() {
    // SAFETY: standard 8259 ports, present on every PC; the ICW sequence is
    // per the 8259A datasheet with io_wait() between writes because the PIC
    // is much slower than the CPU.
    unsafe {
        // ICW1: begin init, expect ICW4.
        outb(PIC1_CMD, ICW1_INIT | ICW1_ICW4);
        io_wait();
        outb(PIC2_CMD, ICW1_INIT | ICW1_ICW4);
        io_wait();
        // ICW2: vector offsets.
        outb(PIC1_DATA, PIC_OFFSET_MASTER);
        io_wait();
        outb(PIC2_DATA, PIC_OFFSET_SLAVE);
        io_wait();
        // ICW3: master has a slave on IRQ2 (bit 2); slave's cascade id is 2.
        outb(PIC1_DATA, 4);
        io_wait();
        outb(PIC2_DATA, 2);
        io_wait();
        // ICW4: 8086 mode (not the ancient MCS-80 mode).
        outb(PIC1_DATA, ICW4_8086);
        io_wait();
        outb(PIC2_DATA, ICW4_8086);
        io_wait();
        // Mask everything: no IRQ reaches the CPU until a driver says so.
        outb(PIC1_DATA, 0xFF);
        outb(PIC2_DATA, 0xFF);
    }
}

/// Allow an IRQ line through to the CPU.
pub fn clear_irq_mask(irq: u8) {
    debug_assert!(irq < 16);
    let port = if irq < 8 { PIC1_DATA } else { PIC2_DATA };
    let bit = 1 << (irq % 8);
    // SAFETY: PIC data port; read-modify-write of the mask register.
    unsafe { outb(port, inb(port) & !bit) };
}

/// Block an IRQ line.
pub fn set_irq_mask(irq: u8) {
    debug_assert!(irq < 16);
    let port = if irq < 8 { PIC1_DATA } else { PIC2_DATA };
    let bit = 1 << (irq % 8);
    // SAFETY: as above.
    unsafe { outb(port, inb(port) | bit) };
}

/// Non-specific EOI. Slave lines (IRQ 8-15) need EOI on BOTH controllers —
/// the slave raises the master's cascade line, which is its own in-service
/// bit on the master.
pub fn notify_eoi(irq: u8) {
    debug_assert!(irq < 16);
    // SAFETY: PIC command ports; EOI is the standard end-of-interrupt write.
    unsafe {
        if irq >= 8 {
            outb(PIC2_CMD, CMD_EOI);
        }
        outb(PIC1_CMD, CMD_EOI);
    }
}

/// EOI to the master only — used for spurious IRQ15 (see interrupts.rs).
pub fn notify_eoi_master_only() {
    // SAFETY: as above.
    unsafe { outb(PIC1_CMD, CMD_EOI) };
}

fn read_isr(master: bool) -> u8 {
    let cmd = if master { PIC1_CMD } else { PIC2_CMD };
    // SAFETY: OCW3 0x0B selects the In-Service Register for the next read.
    unsafe {
        outb(cmd, OCW3_READ_ISR);
        io_wait();
        inb(cmd)
    }
}

/// True if the "IRQ7" the CPU just took is spurious: the master 8259
/// delivers IRQ7 when an interrupt request glitches (line deasserted before
/// the CPU acknowledges). The giveaway: ISR bit 7 is CLEAR, meaning the PIC
/// never actually put IRQ7 in service.
pub fn irq7_is_spurious() -> bool {
    read_isr(true) & 0x80 == 0
}

/// Same for the slave's phantom: IRQ15, ISR bit 7 of the slave.
pub fn irq15_is_spurious() -> bool {
    read_isr(false) & 0x80 == 0
}

/// Mask all 16 lines and leave the PIC pair remapped but inert. Called
/// during the APIC migration: the 8259s stay initialized (MADT's PCAT_COMPAT
/// says they're physically there) as a documented fallback, they just stop
/// forwarding interrupts.
pub fn disable() {
    // SAFETY: PIC data ports; masking every line is always safe — pending
    // in-service bits stay set, which is fine since we never EOI them again.
    unsafe {
        outb(PIC1_DATA, 0xFF);
        outb(PIC2_DATA, 0xFF);
    }
}
