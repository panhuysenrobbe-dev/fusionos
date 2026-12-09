//! Minimal VGA text-mode driver.
//!
//! The VGA text buffer lives at physical 0xB8000: 80x25 cells, each cell a
//! 16-bit value (ASCII byte + attribute byte). The bootstrap identity-maps
//! the first 1 GiB, so we can write to it directly.

use crate::spinlock::IrqSpinLock;
use core::fmt;
use core::ptr::{read_volatile, write_volatile};

pub const BUFFER_HEIGHT: usize = 25;
pub const BUFFER_WIDTH: usize = 80;

/// VGA buffer as an array of 16-bit cells (little-endian: char | attr<<8).
/// Reached through the higher-half direct map (physical 0xB8000): works
/// before AND after the identity map is torn down in Part 4.3.
const VGA_BUFFER: *mut u16 = (crate::memory::PHYS_OFFSET + 0xb8000) as *mut u16;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Color {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Magenta = 5,
    Brown = 6,
    LightGray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    Pink = 13,
    Yellow = 14,
    White = 15,
}

/// Attribute byte: high nibble = background, low nibble = foreground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
struct ColorCode(u8);

impl ColorCode {
    const fn new(foreground: Color, background: Color) -> ColorCode {
        ColorCode((background as u8) << 4 | (foreground as u8))
    }
}

/// Screen writer state. Writes go to the last row; full screen scrolls up.
pub struct Writer {
    column_position: usize,
    color_code: ColorCode,
}

impl Writer {
    pub fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            byte => {
                if self.column_position >= BUFFER_WIDTH {
                    self.new_line();
                }
                let cell = VGA_BUFFER.wrapping_add((BUFFER_HEIGHT - 1) * BUFFER_WIDTH + self.column_position);
                let value = ((self.color_code.0 as u16) << 8) | byte as u16;
                unsafe { write_volatile(cell, value) };
                self.column_position += 1;
            }
        }
    }

    pub fn write_string(&mut self, s: &str) {
        for byte in s.bytes() {
            match byte {
                // printable ASCII or newline
                0x20..=0x7e | b'\n' => self.write_byte(byte),
                // unprintable -> solid block
                _ => self.write_byte(0xfe),
            }
        }
    }

    /// Scroll every row up by one and clear the bottom row.
    fn new_line(&mut self) {
        for row in 1..BUFFER_HEIGHT {
            for col in 0..BUFFER_WIDTH {
                let from = VGA_BUFFER.wrapping_add(row * BUFFER_WIDTH + col);
                let to = VGA_BUFFER.wrapping_add((row - 1) * BUFFER_WIDTH + col);
                unsafe { write_volatile(to, read_volatile(from)) };
            }
        }
        self.clear_row(BUFFER_HEIGHT - 1);
        self.column_position = 0;
    }

    fn clear_row(&mut self, row: usize) {
        let blank = ((self.color_code.0 as u16) << 8) | b' ' as u16;
        for col in 0..BUFFER_WIDTH {
            unsafe { write_volatile(VGA_BUFFER.wrapping_add(row * BUFFER_WIDTH + col), blank) };
        }
    }

    pub fn clear_screen(&mut self) {
        for row in 0..BUFFER_HEIGHT {
            self.clear_row(row);
        }
        self.column_position = 0;
    }
}

impl fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_string(s);
        Ok(())
    }
}

/// Global writer, guarded by a spinlock so `print!` is reentrant-safe.
pub static WRITER: IrqSpinLock<Writer> = IrqSpinLock::new(Writer {
    column_position: 0,
    color_code: ColorCode::new(Color::LightGreen, Color::Black),
});

pub fn clear_screen() {
    WRITER.lock().clear_screen();
}

/// Change the text color for everything printed from now on.
/// Used by the self-test harness: green = success, red = failure.
pub fn set_color(foreground: Color, background: Color) {
    WRITER.lock().color_code = ColorCode::new(foreground, background);
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    WRITER.lock().write_fmt(args).unwrap();
}
// NOTE: the print!/println! macros live in log.rs, which fans output out to
// BOTH this VGA writer and the serial port.
