//! 16550 UART driver for COM1 — the kernel's headless console.
//!
//! Why serial first, before anything else in Part 3: once this works, every
//! later failure (including panics with a broken VGA or broken memory
//! setup) is visible outside the emulator via `-serial stdio`.
//!
//! Line discipline: 115200 baud, 8 data bits, no parity, 1 stop bit ("8N1").
//! 115200 uses divisor 1, which is the ONLY divisor with zero baud-rate
//! error on the 1.8432 MHz UART clock (1.8432 MHz / 16 = 115200 exactly);
//! every slower rate introduces rounding error. It is also the universal
//! default for debug consoles, so no one ever has to guess.

use crate::arch::x86_64::io::{inb, outb};
use crate::spinlock::IrqSpinLock;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

const COM1: u16 = 0x3F8;

/// Register offsets from the port base.
const REG_DATA: u16 = 0; // RBR (read) / THR (write); DLL when DLAB=1
const REG_IER: u16 = 1; // interrupt enable; DLH when DLAB=1
const REG_FCR: u16 = 2; // FIFO control (write)
const REG_LCR: u16 = 3; // line control
const REG_MCR: u16 = 4; // modem control
const REG_LSR: u16 = 5; // line status

const LSR_DATA_READY: u8 = 1 << 0;
const LSR_TRANSMIT_EMPTY: u8 = 1 << 5;

/// False until `init()` completes; the log router checks this so prints
/// before serial init (or after a failed init) don't spin on a dead UART.
static INITIALIZED: AtomicBool = AtomicBool::new(false);

pub struct SerialPort {
    base: u16,
}

impl SerialPort {
    pub const fn new(base: u16) -> Self {
        SerialPort { base }
    }

    /// # Safety
    /// Must only be called for a UART actually present at `base`.
    unsafe fn init(&self) {
        // SAFETY: caller guarantees a 16550-compatible UART at `base`.
        unsafe {
            outb(self.base + REG_IER, 0x00); // polling driver: no UART interrupts
            outb(self.base + REG_LCR, 0x80); // DLAB on: divisor registers visible
            outb(self.base + REG_DATA, 0x01); // divisor low = 1  -> 115200 baud
            outb(self.base + REG_IER, 0x00); // divisor high = 0
            outb(self.base + REG_LCR, 0x03); // DLAB off, 8 data bits, no parity, 1 stop
            outb(self.base + REG_FCR, 0xC7); // FIFO on, clear RX+TX, 14-byte trigger
            outb(self.base + REG_MCR, 0x0B); // DTR + RTS + OUT2 (standard "ready")
        }
    }

    fn line_status(&self) -> u8 {
        // SAFETY: `base` names a UART (init contract); LSR is read-only status.
        unsafe { inb(self.base + REG_LSR) }
    }

    fn wait_transmit_ready(&self) {
        // Bounded spin: a wedged UART must not hang the whole kernel, and a
        // dropped byte in that situation is the lesser evil.
        for _ in 0..1_000_000 {
            if self.line_status() & LSR_TRANSMIT_EMPTY != 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    pub fn write_byte(&self, byte: u8) {
        self.wait_transmit_ready();
        // SAFETY: transmit-holding-register is empty (checked above).
        unsafe { outb(self.base + REG_DATA, byte) };
    }

    /// Hardware loopback self-test: MCR bit 4 wires Tx back to Rx inside the
    /// UART, so a byte we send must come straight back. Proves the port is
    /// alive without a host attached. Restores normal mode afterwards.
    pub fn loopback_self_test(&self) -> bool {
        // SAFETY: `base` names a UART (init contract); loopback is a
        // documented 16550 feature and normal mode is restored below.
        unsafe {
            outb(self.base + REG_MCR, 0x1E); // loopback + RTS + DTR
            outb(self.base + REG_DATA, 0xAE);
            let mut ok = false;
            for _ in 0..1_000_000 {
                if self.line_status() & LSR_DATA_READY != 0 {
                    ok = inb(self.base + REG_DATA) == 0xAE;
                    break;
                }
                core::hint::spin_loop();
            }
            outb(self.base + REG_MCR, 0x0B); // back to normal operation
            ok
        }
    }
}

impl fmt::Write for SerialPort {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            // Serial terminals expect CRLF; expand LF so headless logs don't
            // stair-step. VGA does its own thing — the two sinks differ here
            // on purpose, and log.rs keeps that knowledge out of the macros.
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

pub static SERIAL1: IrqSpinLock<SerialPort> = IrqSpinLock::new(SerialPort::new(COM1));

/// Initialize COM1. Call this FIRST in the boot sequence.
pub fn init() {
    // SAFETY: COM1 (0x3F8) is the standard PC UART; QEMU always provides it.
    unsafe { SERIAL1.lock().init() };
    INITIALIZED.store(true, Ordering::Release);
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    if !INITIALIZED.load(Ordering::Acquire) {
        return; // UART not up yet: VGA-only phase of boot, nothing lost
    }
    use core::fmt::Write;
    SERIAL1.lock().write_fmt(args).unwrap();
}
