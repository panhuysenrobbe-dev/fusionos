//! Early AArch64 serial console selection and PL011/QEMU support.
//!
//! DTB parsing happens before the first log write. An enabled Qualcomm UARTDM
//! node selects the SDM845 platform backend; its absence selects the PL011
//! mock/fallback used by QEMU `virt`. Both backends use bounded polling and the
//! same CRLF formatting, and the selected physical page is retained in the
//! final higher-half paging map.

use super::dtb::SerialDevice;
use crate::platform::sdm845::uart::Sdm845Uart;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// Physical PL011 UART0 base on QEMU `virt`.
pub const UART0_PHYSICAL_BASE: usize = 0x0900_0000;
/// Higher-half device alias used by PL011 after the early MMU trampoline.
pub const UART0_BASE: usize = 0xffff_8000_0900_0000;
const HIGHER_HALF_OFFSET: usize = 0xffff_8000_0000_0000;

const BACKEND_NONE: u8 = 0;
const BACKEND_PL011: u8 = 1;
const BACKEND_SDM845_UARTDM: u8 = 2;

const DR: usize = 0x00;
const FR: usize = 0x18;
const IBRD: usize = 0x24;
const FBRD: usize = 0x28;
const LCR_H: usize = 0x2c;
const CR: usize = 0x30;
const ICR: usize = 0x44;

const FR_BUSY: u32 = 1 << 3;
const FR_TXFF: u32 = 1 << 5;
const CR_UARTEN: u32 = 1 << 0;
const CR_TXE: u32 = 1 << 8;
const CR_RXE: u32 = 1 << 9;
const LCR_H_FEN: u32 = 1 << 4;
const LCR_H_WLEN_8: u32 = 0b11 << 5;

/// QEMU virt's 24 MHz UART clock divided for 115200 baud: 13 + 1/64.
const BAUD_INTEGER: u32 = 13;
const BAUD_FRACTION: u32 = 1;
const WAIT_LIMIT: usize = 1_000_000;

static INITIALIZED: AtomicBool = AtomicBool::new(false);
static BACKEND: AtomicU8 = AtomicU8::new(BACKEND_NONE);
static SELECTED_PHYSICAL_BASE: AtomicUsize = AtomicUsize::new(UART0_PHYSICAL_BASE);
static SELECTED_VIRTUAL_BASE: AtomicUsize = AtomicUsize::new(UART0_BASE);

/// One memory-mapped PL011 UART.
pub struct Pl011 {
    base: usize,
}

impl Pl011 {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    fn read(&self, offset: usize) -> u32 {
        // SAFETY: `base` names a PL011 and every offset used here is a valid
        // 32-bit UART register. Volatile access is required for MMIO.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }

    fn write(&self, offset: usize, value: u32) {
        // SAFETY: the same register contract as `read`; writes are volatile so
        // the compiler cannot coalesce or eliminate device operations.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, value) };
    }

    fn wait_not_busy(&self) {
        for _ in 0..WAIT_LIMIT {
            if self.read(FR) & FR_BUSY == 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn wait_transmit_space(&self) {
        for _ in 0..WAIT_LIMIT {
            if self.read(FR) & FR_TXFF == 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    /// Initialize polling mode. The caller must guarantee PL011 hardware at
    /// `base` and exclusive early-boot access to this instance.
    unsafe fn init(&self) {
        self.write(CR, 0);
        self.wait_not_busy();
        self.write(ICR, 0x7ff);
        self.write(IBRD, BAUD_INTEGER);
        self.write(FBRD, BAUD_FRACTION);
        self.write(LCR_H, LCR_H_FEN | LCR_H_WLEN_8);
        self.write(CR, CR_UARTEN | CR_TXE | CR_RXE);
    }

    pub fn write_byte(&self, byte: u8) {
        self.wait_transmit_space();
        self.write(DR, u32::from(byte));
    }
}

impl fmt::Write for Pl011 {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

/// PL011 storage used only when the DTB selects the QEMU mock/fallback.
pub static mut UART0: Pl011 = Pl011::new(UART0_BASE);

/// Select and initialize the console before the first architectural log write.
///
/// A missing DTB or parse failure passes `None` solely so QEMU can report the
/// error. On physical hardware, a valid DTB with an enabled Qualcomm UARTDM is
/// required for meaningful output; no speculative Qualcomm address is touched.
pub fn init(serial: Option<SerialDevice>) {
    if let Some(device) = serial {
        let physical = device.address as usize;
        let virtual_base = HIGHER_HALF_OFFSET + physical;
        let uart = Sdm845Uart::new(virtual_base);
        // SAFETY: the DTB parser validated this UARTDM and its early-map extent;
        // the boot CPU calls init once with exceptions masked and no other writer.
        unsafe { uart.init() };
        SELECTED_PHYSICAL_BASE.store(physical, Ordering::Relaxed);
        SELECTED_VIRTUAL_BASE.store(virtual_base, Ordering::Relaxed);
        BACKEND.store(BACKEND_SDM845_UARTDM, Ordering::Relaxed);
    } else {
        // SAFETY: this branch is selected for QEMU's PL011, or for its error-
        // reporting fallback when no usable DTB exists. P1 is single-core here.
        unsafe { (*core::ptr::addr_of!(UART0)).init() };
        SELECTED_PHYSICAL_BASE.store(UART0_PHYSICAL_BASE, Ordering::Relaxed);
        SELECTED_VIRTUAL_BASE.store(UART0_BASE, Ordering::Relaxed);
        BACKEND.store(BACKEND_PL011, Ordering::Relaxed);
    }
    INITIALIZED.store(true, Ordering::Release);
}

/// Physical MMIO page that the final paging code must preserve.
pub fn physical_base() -> usize {
    SELECTED_PHYSICAL_BASE.load(Ordering::Relaxed)
}

/// Stable backend label for boot diagnostics and CI's real fallback gate.
pub fn backend_name() -> &'static str {
    match BACKEND.load(Ordering::Acquire) {
        BACKEND_SDM845_UARTDM => "SDM845 UARTDM",
        BACKEND_PL011 => "QEMU PL011 mock/fallback",
        _ => "uninitialized",
    }
}

/// True only for the PL011 fallback, never for a discovered Qualcomm UART.
pub fn is_sdm845_mock() -> bool {
    BACKEND.load(Ordering::Acquire) == BACKEND_PL011
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    if !INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    use core::fmt::Write;
    match BACKEND.load(Ordering::Acquire) {
        BACKEND_PL011 => {
            // SAFETY: P1 has one boot CPU and masked exceptions; no concurrent
            // writer exists. Avoid a direct static_mut_refs reference.
            let uart = unsafe { &mut *core::ptr::addr_of_mut!(UART0) };
            uart.write_fmt(args).unwrap();
        }
        BACKEND_SDM845_UARTDM => {
            let base = SELECTED_VIRTUAL_BASE.load(Ordering::Relaxed);
            let mut uart = Sdm845Uart::new(base);
            uart.write_fmt(args).unwrap();
        }
        _ => {}
    }
}
