//! x86_64 port I/O primitives.
//!
//! The UART, PIC, PIT and PS/2 controller all live in the legacy I/O port
//! space, accessed with `in`/`out`. These four functions are the only place
//! in the kernel that should contain those instructions.

use core::arch::asm;

/// Write a byte to an I/O port.
///
/// # Safety
/// The caller must know the port actually belongs to the device it intends
/// to drive; writing to arbitrary ports can hang or corrupt hardware state.
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: per the caller contract above.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read a byte from an I/O port.
///
/// # Safety
/// Same contract as `outb` — the caller must know what device owns the port.
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: per the caller contract above.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Write a 16-bit value to an I/O port.
///
/// # Safety
/// The caller must target a valid device register with 16-bit write semantics.
pub unsafe fn outw(port: u16, value: u16) {
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
             options(nomem, nostack, preserves_flags));
    }
}

/// Read a 16-bit value from an I/O port.
///
/// # Safety
/// The caller must target a valid device register with 16-bit read semantics.
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe {
        asm!("in ax, dx", in("dx") port, out("ax") value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Write a 32-bit value to PCI configuration space.
///
/// # Safety
/// The caller must target a valid configuration mechanism and register.
pub unsafe fn outl(port: u16, value: u32) {
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") value,
             options(nomem, nostack, preserves_flags));
    }
}

/// Read a 32-bit value from PCI configuration space.
///
/// # Safety
/// The caller must target a valid configuration mechanism and register.
pub unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    unsafe {
        asm!("in eax, dx", in("dx") port, out("eax") value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Tiny delay for legacy hardware that can't keep up with consecutive port
/// writes (the PIC between ICW bytes). Port 0x80 is historically unused
/// (POST diagnostic port), so writing to it is a safe ~1 µs stall.
pub fn io_wait() {
    // SAFETY: port 0x80 is unused on PC hardware; writing 0 is harmless.
    unsafe { outb(0x80, 0) };
}

/// Read a 64-bit Model-Specific Register.
///
/// # Safety
/// The caller must ensure `msr` exists on this CPU and is meaningful to read.
pub unsafe fn rdmsr(msr: u32) -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: per the caller contract.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi,
             options(nomem, nostack, preserves_flags));
    }
    ((hi as u64) << 32) | lo as u64
}

/// Write a 64-bit Model-Specific Register.
///
/// # Safety
/// The caller must ensure `msr` exists and that `value` is valid for it.
pub unsafe fn wrmsr(msr: u32, value: u64) {
    let lo = value as u32;
    let hi = (value >> 32) as u32;
    // SAFETY: per the caller contract.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") lo, in("edx") hi,
             options(nomem, nostack, preserves_flags));
    }
}

/// IA32_GS_BASE (0xC000_0101): the ACTIVE GS base. Kernel context per the
/// 5.5.6 protocol; swapgs exchanges it with IA32_KERNEL_GS_BASE.
pub const IA32_GS_BASE: u32 = 0xC000_0101;
/// IA32_KERNEL_GS_BASE (0xC000_0102): the INACTIVE GS base — holds the
/// kernel scratch while user code runs (user-context invariant).
pub const IA32_KERNEL_GS_BASE: u32 = 0xC000_0102;

/// Read the Time-Stamp Counter (added for the 5.6.2 GLOBAL A/B measurement;
/// kept as the kernel's generic cycle counter for future measurements —
/// currently no caller). Not serializing — on a single CPU with the
/// measured region bracketed tightly the reordering window is negligible
/// for cycle counts in the hundreds; add an lfence or cpuid fence if
/// sub-hundred-cycle precision ever matters.
#[allow(dead_code)]
pub fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: rdtsc is always available in long mode; CR4.TSD (which would
    // restrict it to ring 0) is clear, and we are ring 0 anyway.
    unsafe {
        asm!("rdtsc", out("eax") lo, out("edx") hi,
             options(nomem, nostack, preserves_flags));
    }
    ((hi as u64) << 32) | lo as u64
}
