//! Log routing: where `print!`/`println!` output goes.
//!
//! On x86_64 every print goes to ALL THREE sinks, unconditionally: the VGA
//! text buffer, the framebuffer console (when GRUB supplied a graphics mode;
//! framebuffer::_print is a no-op until initialized), and COM1 serial. Keeping
//! the sinks in lockstep means interactive and headless runs see the same log.
//!
//! AArch64 has one DTB-selected serial sink: SDM845 UARTDM when firmware
//! reports it, or the PL011 QEMU mock/fallback otherwise. Target cfgs remain
//! confined to this router so `println!` stays architecture-neutral.
//!
//! Each sink receives its own `format_args!`: `fmt::Arguments` is neither Copy
//! nor Clone. LF->CRLF translation stays in each serial sink, not here.

/// Print through the selected architecture's early log sinks.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        #[cfg(target_arch = "x86_64")]
        {
            $crate::vga_buffer::_print(format_args!($($arg)*));
            $crate::framebuffer::_print(format_args!($($arg)*));
            $crate::serial::_print(format_args!($($arg)*));
        }
        #[cfg(target_arch = "aarch64")]
        {
            $crate::arch::aarch64::serial::_print(format_args!($($arg)*));
        }
    }};
}

/// Print with a trailing newline through the selected architecture's sinks.
#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}
