//! Proof capture for STEP 3: framebuffer frames, spring samples and pass
//! timings over SYS_CONSOLE. Frames are emitted as ASCII hex of the
//! 0xAARRGGBB word, most significant nibble first, so the stream survives any
//! testbench write path and text-only log redirection.

use core::fmt::Write;

const CHUNK_PIXELS: usize = 64;
const HEX: [u8; 16] = *b"0123456789abcdef";

fn write_ascii(bytes: &[u8]) {
    if let Ok(text) = core::str::from_utf8(bytes) {
        let mut uart = super::Uart;
        let _ = uart.write_str(text);
    }
}

fn write_pixels(base: usize, x: usize, y: usize, width: usize, stride: usize) {
    let mut hex = [0u8; CHUNK_PIXELS * 8];
    let mut done = 0;
    while done < width {
        let count = (width - done).min(CHUNK_PIXELS);
        for i in 0..count {
            let pixel = super::read_word(base + y * stride + (x + done + i) * 4);
            for nibble in 0..8 {
                hex[i * 8 + nibble] = HEX[((pixel >> (28 - 4 * nibble)) & 0xF) as usize];
            }
        }
        write_ascii(&hex[..count * 8]);
        done += count;
    }
}

/// `width` x `height` pixel window at (x, y) of the buffer at `base`.
/// `tag` must be one token without spaces.
pub fn dump_region(
    tag: &str,
    base: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    stride: usize,
) {
    super::print(format_args!(
        "FBDUMP {} width={} height={} stride={} x={} y={}\n",
        tag, width, height, stride, x, y
    ));
    for row in 0..height {
        write_pixels(base, x, y + row, width, stride);
        super::print(format_args!("\n"));
    }
    super::print(format_args!("FBDUMP_END {}\n", tag));
}

pub fn dump_frame(tag: &str, base: usize, width: usize, height: usize, stride: usize) {
    dump_region(tag, base, 0, 0, width, height, stride);
}

/// Logs whether the stride is a byte stride and the window fits RAM. Never
/// halts: a mismatch has to be reported, not worked around.
pub fn check_display(
    base: usize,
    width: usize,
    height: usize,
    stride: usize,
    ram_bytes: usize,
) -> bool {
    let needed = height * stride;
    let stride_ok = stride == width * 4;
    let fit = base.checked_add(needed).map_or(false, |end| end <= ram_bytes);
    super::print(format_args!(
        "proof: display 0x{:x}..0x{:x} ({} bytes) ram {} bytes stride_ok={} fit={}\n",
        base,
        base + needed,
        needed,
        ram_bytes,
        stride_ok,
        fit
    ));
    stride_ok && fit
}

/// True while `emitted` 60 fps frames have not caught up with sim time.
pub fn frame_due(now_ms: u64, start_ms: u64, emitted: u64) -> bool {
    now_ms.saturating_sub(start_ms) * 60 / 1000 > emitted
}

pub fn spring_begin(tag: &str) {
    super::print(format_args!("SPRINGCSV_BEGIN {}\n", tag));
    super::print(format_args!("t,x,v\n"));
}

/// `x` and `v` are the solver's raw signed 16.16 values (value * 65536).
pub fn spring_sample(t_ms: u64, x: i64, v: i64) {
    super::print(format_args!("{},{},{}\n", t_ms, x, v));
}

pub fn spring_end(tag: &str) {
    super::print(format_args!("SPRINGCSV_END {}\n", tag));
}

pub fn pass_cycles(pass: &str, start_cycles: u64) {
    let cycles = super::mcycle().wrapping_sub(start_cycles);
    super::print(format_args!(
        "TIMING {} cycles={} us={}\n",
        pass,
        cycles,
        cycles / (super::CYCLES_PER_MS / 1000)
    ));
}