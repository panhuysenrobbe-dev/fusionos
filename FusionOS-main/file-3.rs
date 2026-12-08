//! FusionOS riscv64 port for the Fusion F3 chip (riscv64gc-unknown-none-elf).
//!
//! Hart 0 enters from boot.s in M-mode, logs over the 16550-style console at
//! 0x1000_0000, draws the FusionOS home screen once into the fx_disp frame
//! using the shared UI theme/font/surface code, then powers off (code 0; panic 1).
//!
//! The two pieces of target support the shared UI stack needs live here:
//! a 4 MiB bump heap in RAM above the image (surface.rs and the shell link
//! liballoc) and a millisecond wall clock derived from mcycle for
//! `ui::set_now_ms`.

#![no_std]
#![no_main]

#[cfg(not(target_arch = "riscv64"))]
compile_error!("fusionos-riscv64 builds only for riscv64gc-unknown-none-elf");

extern crate alloc;

#[path = "../../font8x8.rs"]
mod font8x8;
#[allow(dead_code)]
#[path = "../../ui/font_ui.rs"]
mod font_ui;
#[allow(dead_code)]
#[path = "../../ui/surface.rs"]
mod surface;
#[allow(dead_code)]
#[path = "../../ui/theme.rs"]
mod theme;
mod fb;
#[allow(dead_code)]
#[path = "../../platform/ui.rs"]
mod ui;

use core::alloc::{GlobalAlloc, Layout};
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

core::arch::global_asm!(include_str!("boot.s"));

/// SYS block: +0 THR, +5 LSR, +4 power-off (32-bit store), +0x1C RAM size.
const SYS: usize = 0x1000_0000;
/// fx_disp: +0x08 base, +0x0C width, +0x10 height, +0x14 stride.
const DISP: usize = 0x1000_4000;

// ---------------------------------------------------------------------------
// Heap
// ---------------------------------------------------------------------------

/// Heap window size: room for the UI's small, long-lived allocations
/// (Vec/String in the shell) without competing with the whole-frame buffers.
pub const HEAP_SIZE: usize = 4 * 1024 * 1024;

extern "C" {
    /// First byte past the loaded image and its boot stack; defined by
    /// linker-rv64.ld / linker-riscv64.ld, 16-byte aligned.
    static __kernel_end: u8;
}

/// Next free byte of the heap; 0 means "nothing allocated yet" (the image
/// never starts at address 0, so 0 is a safe sentinel).
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn align_up(x: usize, a: usize) -> usize {
    (x + a - 1) & !(a - 1)
}

/// First byte of the heap window: the linker end symbol, 16-byte aligned.
pub fn heap_base() -> usize {
    align_up(core::ptr::addr_of!(__kernel_end) as usize, 16)
}

/// One-shot bump allocator over [heap_base, heap_base + HEAP_SIZE).
/// Allocation never frees — `dealloc` is a no-op and memory comes back only
/// with a reboot — and out-of-memory returns null so the caller handles it
/// (no panic, no overlap). Single hart, but the atomic cursor keeps the
/// GlobalAlloc signature intact without an unsafe static.
struct Bump;

unsafe impl GlobalAlloc for Bump {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let base = heap_base();
        let mut cursor = NEXT.load(Ordering::Relaxed);
        loop {
            let from = align_up(if cursor == 0 { base } else { cursor }, layout.align());
            let end = from + layout.size();
            if end > base + HEAP_SIZE {
                return core::ptr::null_mut();
            }
            match NEXT.compare_exchange_weak(cursor, end, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return from as *mut u8,
                Err(actual) => cursor = actual,
            }
        }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[global_allocator]
static HEAP: Bump = Bump;

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// Cycles per millisecond for the UI wall clock.
///
/// One number, from the machine's nominal clock: the Fusion F3 testbench and
/// the RV64 SoC targets run the core at 1 GHz (1 ns per cycle — the rate
/// sim/m4_selftest programs the display vsync for and NOTES_RV64.md records),
/// so one millisecond is 1e6 mcycle ticks.
///
/// QEMU `-machine virt` without `-icount` implements mcycle from the host
/// cycle counter, so there the derived milliseconds advance at the host rate;
/// only animation pacing and the idle timeout consume this value.
const CYCLES_PER_MS: u64 = 1_000_000;

/// Wall clock since reset, in milliseconds — the value `ui::set_now_ms` wants.
pub fn now_ms() -> u64 {
    mcycle() / CYCLES_PER_MS
}

fn mcycle() -> u64 {
    let c: u64;
    unsafe { core::arch::asm!("csrr {0}, mcycle", out(reg) c) };
    c
}

fn r32(addr: usize) -> u32 {
    unsafe { read_volatile(addr as *const u32) }
}

struct Uart;

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            // putc_ from sw/m4_selftest.c: wait for LSR.THRE, then byte store to THR.
            unsafe {
                while read_volatile((SYS + 5) as *const u8) & 0x20 == 0 {}
                write_volatile(SYS as *mut u8, b);
            }
        }
        Ok(())
    }
}

/// `R32(SYS + 4) = fails;` from sw/m4_selftest.c. Must be a 32-bit store:
/// byte stores to SYS+4 are the 16550 MCR and are ignored (sw/disp_test.c).
fn power_off(code: u32) -> ! {
    unsafe {
        core::arch::asm!("fence");
        write_volatile((SYS + 4) as *mut u32, code);
    }
    loop {}
}

#[no_mangle]
extern "C" fn kernel_main() -> ! {
    let ram = r32(SYS + 0x1C);
    let base = r32(DISP + 0x08) as usize;
    let w = r32(DISP + 0x0C) as usize;
    let h = r32(DISP + 0x10) as usize;
    let stride = r32(DISP + 0x14) as usize;

    let _ = writeln!(Uart, "FusionOS booting on Fusion F3 (rv64)");
    let _ = writeln!(Uart, "RAM: {} MB", ram >> 20);
    let _ = writeln!(Uart, "display: {}x{} stride {} at {:#x}", w, h, stride, base);
    let _ = writeln!(Uart, "heap: {} KiB bump at {:#x}", HEAP_SIZE >> 10, heap_base());

    let t0 = mcycle();
    fb::draw_home(base, w, h, stride);
    let t1 = mcycle();
    ui::set_now_ms(now_ms());

    let _ = writeln!(Uart, "home screen drawn");
    let _ = writeln!(Uart, "cycles: draw={} total={}", t1 - t0, t1);
    let _ = writeln!(Uart, "BOOT OK");
    power_off(0)
}

#[no_mangle]
extern "C" fn trap_handler() -> ! {
    let (cause, epc, tval): (usize, usize, usize);
    unsafe {
        core::arch::asm!(
            "csrr {0}, mcause",
            "csrr {1}, mepc",
            "csrr {2}, mtval",
            out(reg) cause,
            out(reg) epc,
            out(reg) tval,
        );
    }
    panic!("unexpected trap mcause={:#x} mepc={:#x} mtval={:#x}", cause, epc, tval);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(Uart, "[fail] panic: {}", info);
    power_off(1)
}