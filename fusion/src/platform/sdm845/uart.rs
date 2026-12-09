//! Polling Qualcomm UARTDM transmit support for SDM845.
//!
//! This is a small early-console backend, not a complete GENI/QUP driver. The
//! DTB must identify a `qcom,msm-uartdm` node and supply its mapped register
//! extent. Firmware must already have enabled the clocks and pins and selected
//! a baud rate; this driver only masks UART interrupts, disables DMA, and uses
//! bounded FIFO polling. That boundary is intentional for first hardware boot.

use core::fmt;

const SR: usize = 0x08;
const IMR: usize = 0x14;
const DMEN: usize = 0x3c;
const TF: usize = 0x70;

/// UARTDM can accept another FIFO character when this status bit is set.
const SR_TX_READY: u32 = 1 << 2;
const WAIT_LIMIT: usize = 1_000_000;

/// One higher-half mapped Qualcomm UARTDM instance.
pub struct Sdm845Uart {
    base: usize,
}

impl Sdm845Uart {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    fn read(&self, offset: usize) -> u32 {
        // SAFETY: construction is restricted to a validated DTB UART extent;
        // all offsets are aligned 32-bit UARTDM registers. MMIO must be volatile.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }

    fn write(&self, offset: usize, value: u32) {
        // SAFETY: the same DTB/register contract as `read` applies to writes.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, value) };
    }

    /// Preserve firmware's baud, clock, and pin setup while selecting polling.
    ///
    /// # Safety
    /// `base` must be a writable device mapping of the DTB-described UARTDM.
    /// The caller must provide exclusive early-boot access to the instance.
    pub unsafe fn init(&self) {
        self.write(IMR, 0);
        self.write(DMEN, 0);
    }

    fn wait_transmit_space(&self) {
        // A broken clock or absent UART must not hang the whole kernel forever.
        // As with the PL011 backend, a timeout drops the current character; the
        // next formatted byte gets a fresh bounded polling window.
        for _ in 0..WAIT_LIMIT {
            if self.read(SR) & SR_TX_READY != 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    pub fn write_byte(&self, byte: u8) {
        self.wait_transmit_space();
        self.write(TF, u32::from(byte));
    }
}

impl fmt::Write for Sdm845Uart {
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
