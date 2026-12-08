//! FusionOS riscv64 port for the Fusion F3 chip (riscv64gc-unknown-none-elf).
//!
//! Hart 0 enters from boot.s in M-mode, logs over the 16550-style console at
//! 0x1000_0000, then powers off (code 0; panic 1). Two build-time modes share
//! that entry point:
//!
//! * default — draw the static `fb::draw_home` screen into fx_disp once.
//! * `shell-ui` — the real platform shell (`src/platform/shell.rs` +
//!   `src/platform/apps.rs`, the same files the wasm build compiles) composes
//!   into a 240x480 ARGB8888 panel buffer on a 4 MiB bump heap; `demo-input`
//!   scripts taps through `ui::push_event`, i.e. the exact path a digitizer
//!   report takes.
//!
//! The Fusion SYS block reports its RAM size at +0x1C. qemu-system-riscv64
//! `virt` has no such block (its 16550 answers 0 there) and does not map
//! 0x1000_4000, so every fx_disp access is guarded by that one probe and the
//! same binary boots on the chip and on QEMU.

#![no_std]
#![no_main]

#[cfg(not(target_arch = "riscv64"))]
compile_error!("fusionos-riscv64 builds only for riscv64gc-unknown-none-elf");

extern crate alloc;

#[cfg(not(feature = "shell-ui"))]
#[path = "../../font8x8.rs"]
mod font8x8;
#[allow(dead_code)]
#[path = "../../ui/font_ui.rs"]
mod font_ui;
#[path = "../../ui/surface.rs"]
mod surface;
#[path = "../../ui/theme.rs"]
mod theme;
#[allow(dead_code)]
#[path = "../../platform/ui.rs"]
mod ui;

// Default build: the static home screen, drawn straight into fx_disp.
#[cfg(not(feature = "shell-ui"))]
mod fb;

// Real shell: the SAME source files the wasm build compiles. Never forked.
#[cfg(feature = "shell-ui")]
#[allow(dead_code)]
#[path = "../../platform/font.rs"]
mod font;
#[cfg(feature = "shell-ui")]
#[allow(dead_code)]
#[path = "../../platform/shell.rs"]
mod shell;
#[cfg(feature = "shell-ui")]
#[allow(dead_code)]
#[path = "../../platform/apps.rs"]
mod apps;
#[cfg(all(feature = "shell-ui", feature = "demo-input"))]
mod demo;

use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

core::arch::global_asm!(include_str!("boot.s"));

/// SYS block: +0 THR, +5 LSR, +4 power-off (32-bit store), +0x1C RAM size.
const SYS: usize = 0x1000_0000;
/// fx_disp: +0x08 base, +0x0C width, +0x10 height, +0x14 stride. Not mapped on
/// qemu-system-riscv64 virt, so it is only touched when SYS_BLOCK is set.
#[cfg(not(feature = "shell-ui"))]
const DISP: usize = 0x1000_4000;
/// qemu-system-riscv64 virt: SiFive test device. 0x5555 exits with code 0,
/// 0x3333 | code << 16 with a failure code.
const TEST: usize = 0x0010_0000;

/// True when the machine really has the Fusion SYS/fx_disp block.
static SYS_BLOCK: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Allocator
// ---------------------------------------------------------------------------

#[cfg(feature = "shell-ui")]
mod heap {
    use core::alloc::{GlobalAlloc, Layout};
    use core::sync::atomic::{AtomicUsize, Ordering};

    /// Bump heap reserved for the shell (wallpaper + home + layer surfaces,
    /// four glass panels and the blur scratch come to ~3.0 MiB at 240x480).
    pub const HEAP_SIZE: usize = 4 * 1024 * 1024;

    /// First byte after the loaded image AND the .stack region — linker-rv64.ld
    /// places .stack last, so the heap can overlap neither kernel nor stack.
    extern "C" {
        static __stack_top: u8;
    }

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    pub struct Bump;

    unsafe impl GlobalAlloc for Bump {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let base = (core::ptr::addr_of!(__stack_top) as usize + 15) & !15;
            let cur = match NEXT.load(Ordering::Relaxed) {
                0 => base,
                cur => cur,
            };
            let align = layout.align();
            let start = (cur + align - 1) & !(align - 1);
            let end = match start.checked_add(layout.size()) {
                Some(end) => end,
                None => return core::ptr::null_mut(),
            };
            // Growing past the reserved window fails the allocation rather than
            // handing out memory that is not there.
            if end > base + HEAP_SIZE {
                return core::ptr::null_mut();
            }
            NEXT.store(end, Ordering::Relaxed);
            start as *mut u8
        }

        /// Single-shot bump: individual blocks cannot be reclaimed.
        unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
    }
}

#[cfg(feature = "shell-ui")]
#[global_allocator]
static HEAP: heap::Bump = heap::Bump;

/// Default build: nothing allocates, so any allocation fails into the panic
/// handler (exit code 1). surface.rs links liballoc, which needs an allocator.
#[cfg(not(feature = "shell-ui"))]
struct NoHeap;

#[cfg(not(feature = "shell-ui"))]
unsafe impl core::alloc::GlobalAlloc for NoHeap {
    unsafe fn alloc(&self, _: core::alloc::Layout) -> *mut u8 {
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
}

#[cfg(not(feature = "shell-ui"))]
#[global_allocator]
static HEAP: NoHeap = NoHeap;

// ---------------------------------------------------------------------------
// Console and power
// ---------------------------------------------------------------------------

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
/// qemu-system-riscv64 virt has no SYS block — there SYS+4 is that same 16550
/// MCR, so the SiFive test device performs the actual exit.
fn power_off(code: u32) -> ! {
    unsafe {
        core::arch::asm!("fence");
        if SYS_BLOCK.load(Ordering::Relaxed) {
            write_volatile((SYS + 4) as *mut u32, code);
        } else {
            let exit = if code == 0 { 0x5555 } else { 0x3333 | (code << 16) };
            write_volatile(TEST as *mut u32, exit);
        }
    }
    loop {}
}

// ---------------------------------------------------------------------------
// Panel buffer (shell build)
// ---------------------------------------------------------------------------

#[cfg(feature = "shell-ui")]
const PANEL_W: usize = 240;
#[cfg(feature = "shell-ui")]
const PANEL_H: usize = 480;

/// ARGB8888 pixels, stride PANEL_W * 4. Zero-initialised, so it costs .bss
/// bytes only — the chip's hex loader never has to carry it.
#[cfg(feature = "shell-ui")]
static mut PANEL: [u32; PANEL_W * PANEL_H] = [0; PANEL_W * PANEL_H];

#[cfg(feature = "shell-ui")]
fn panel_ptr() -> usize {
    core::ptr::addr_of_mut!(PANEL) as usize
}

/// Shared view of the composed panel, used by the demo's frame dump.
#[cfg(feature = "shell-ui")]
fn panel() -> &'static [u32] {
    // SAFETY: the shell is the only writer, and it does not run while a caller
    // holds this slice (the dump happens between frames).
    unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(PANEL) as *const u32,
            PANEL_W * PANEL_H,
        )
    }
}

// ---------------------------------------------------------------------------
// Entry
// ---------------------------------------------------------------------------

#[no_mangle]
extern "C" fn kernel_main() -> ! {
    let ram = r32(SYS + 0x1C) as usize;
    SYS_BLOCK.store(ram != 0, Ordering::Relaxed);

    let _ = writeln!(Uart, "FusionOS booting on Fusion F3 (rv64)");
    if ram != 0 {
        let _ = writeln!(Uart, "RAM: {} MB", ram >> 20);
    } else {
        let _ = writeln!(
            Uart,
            "[info] no Fusion SYS block at {:#x}: qemu-system-riscv64 virt",
            SYS
        );
    }

    #[cfg(feature = "shell-ui")]
    {
        shell_main(ram)
    }
    #[cfg(not(feature = "shell-ui"))]
    {
        static_main(ram)
    }
}

/// Default build: the one-shot home screen the static demo has always drawn.
#[cfg(not(feature = "shell-ui"))]
fn static_main(ram: usize) -> ! {
    if ram == 0 {
        let _ = writeln!(Uart, "[info] static home screen needs the Fusion display; nothing to draw here");
    } else {
        let base = r32(DISP + 0x08) as usize;
        let w = r32(DISP + 0x0C) as usize;
        let h = r32(DISP + 0x10) as usize;
        let stride = r32(DISP + 0x14) as usize;
        let _ = writeln!(Uart, "display: {}x{} stride {} at {:#x}", w, h, stride, base);

        let t0 = ui::mcycle();
        fb::draw_home(base, w, h, stride);
        let t1 = ui::mcycle();
        let _ = writeln!(Uart, "home screen drawn");
        let _ = writeln!(Uart, "cycles: draw={} total={}", t1 - t0, t1);
    }
    let _ = writeln!(Uart, "BOOT OK");
    power_off(0)
}

#[cfg(feature = "shell-ui")]
fn shell_main(ram: usize) -> ! {
    // Live heap: wallpaper + home + layer (3 x 240x480 u32) plus four glass
    // panels and the blur scratch, about 3.0 MiB. The panel itself is static.
    let need = heap::HEAP_SIZE + PANEL_W * PANEL_H * 4 + 0x8000;
    if ram != 0 && ram < need {
        let _ = writeln!(
            Uart,
            "[fail] shell-ui needs {} MiB of RAM; this machine reports {} KiB",
            need >> 20,
            ram >> 10
        );
        power_off(2);
    }

    let target = ui::FrameTarget {
        base: panel_ptr(),
        width: PANEL_W,
        height: PANEL_H,
        stride: PANEL_W * 4,
    };
    let t0 = ui::mcycle();

    #[cfg(feature = "demo-input")]
    {
        demo::run(target, t0)
    }
    #[cfg(not(feature = "demo-input"))]
    {
        const FRAMES: u32 = 90;
        for _ in 0..FRAMES {
            shell::frame(target);
        }
        let t1 = ui::mcycle();
        let _ = writeln!(Uart, "[shell] {} frames, cycles={}", FRAMES, t1 - t0);
        let _ = writeln!(Uart, "BOOT OK");
        power_off(0)
    }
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