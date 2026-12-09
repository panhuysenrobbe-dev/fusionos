#![no_std]
#![no_main]
#![cfg_attr(
    any(feature = "shell-ui", feature = "demo-input"),
    feature(alloc_error_handler)
)]

extern crate alloc;

#[cfg(not(any(feature = "shell-ui", feature = "demo-input")))]
mod fb;
mod f3_raster;

#[path = "../../apps/maps/mod.rs"]
pub(crate) mod maps;
#[path = "../../apps/ai_chat_f3.rs"]
pub(crate) mod ai_chat;

#[cfg(feature = "demo-input")]
mod demo_input;
#[cfg(feature = "shell-ui")]
mod shell_ui;

#[path = "../../font8x8.rs"]
mod font8x8;
#[path = "../../ui/surface.rs"]
mod surface;
#[path = "../../ui/spring.rs"]
mod spring;
#[path = "../../ui/theme.rs"]
mod theme;

#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/apps.rs"]
mod apps;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/webapp.rs"]
mod webapp;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../ui/font_ui.rs"]
mod font;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/shell.rs"]
mod shell;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/ui.rs"]
mod ui;

use core::alloc::{GlobalAlloc, Layout};
use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicUsize, Ordering};

const SYS_CONSOLE: usize = 0x1000_0000;
const SYS_POWEROFF: usize = 0x1000_0004;
const SYS_RAM_SIZE: usize = 0x1000_001C;
const DISP_BASE: usize = 0x4000_0000;
const DISP_WIDTH: usize = 1080;
const DISP_HEIGHT: usize = 2340;
const DISP_STRIDE: usize = 4320;
/// 16 MiB: the spec [7] back buffer is 1080 * 2340 * 4 = 10,108,800 bytes,
/// which does not fit the previous 4 MiB heap.
const HEAP_SIZE: usize = 16 * 1024 * 1024;

pub const CYCLES_PER_MS: u64 = 100_000;
pub const MCYCLE_PER_MS: u64 = CYCLES_PER_MS;

pub struct Uart;

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            unsafe {
                core::ptr::write_volatile(SYS_CONSOLE as *mut u8, b);
            }
        }
        Ok(())
    }
}

fn print(args: core::fmt::Arguments) {
    let _ = Uart.write_fmt(args);
}

macro_rules! println {
    () => { print(format_args!("\n")); };
    ($($arg:tt)*) => { print(format_args!("{}\n", format_args!($($arg)*))); };
}

fn read_word(addr: usize) -> u32 {
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

pub fn power_off(code: u32) -> ! {
    unsafe {
        core::ptr::write_volatile(SYS_POWEROFF as *mut u32, code);
    }
    loop {
        core::hint::spin_loop();
    }
}

pub fn mcycle() -> u64 {
    let cycles: u64;
    unsafe {
        core::arch::asm!("csrr {}, mcycle", out(reg) cycles);
    }
    cycles
}

pub fn now_ms() -> u64 {
    mcycle() / CYCLES_PER_MS
}

extern "C" {
    static mut __bss_start: u8;
    static mut __bss_end: u8;
    static __stack_top: u8;
    static __kernel_end: u8;
}

unsafe fn zero_bss() {
    let mut p = core::ptr::addr_of_mut!(__bss_start);
    let end = core::ptr::addr_of!(__bss_end) as *mut u8;
    while p < end {
        p.write_volatile(0);
        p = p.add(1);
    }
}

struct BumpAllocator {
    next: AtomicUsize,
    end: AtomicUsize,
}

impl BumpAllocator {
    const fn new() -> Self {
        Self {
            next: AtomicUsize::new(0),
            end: AtomicUsize::new(0),
        }
    }

    unsafe fn init(&self) {
        let start = core::ptr::addr_of!(__kernel_end) as usize;
        self.next.store(start, Ordering::Relaxed);
        self.end.store(start + HEAP_SIZE, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for BumpAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut next = self.next.load(Ordering::Relaxed);
        loop {
            if next == 0 {
                return core::ptr::null_mut();
            }
            let aligned = (next + layout.align() - 1) & !(layout.align() - 1);
            let following = aligned + layout.size();
            if following > self.end.load(Ordering::Relaxed) {
                return core::ptr::null_mut();
            }
            match self.next.compare_exchange_weak(
                next,
                following,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return aligned as *mut u8,
                Err(actual) => next = actual,
            }
        }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[global_allocator]
static ALLOCATOR: BumpAllocator = BumpAllocator::new();

#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[alloc_error_handler]
fn alloc_error(layout: Layout) -> ! {
    println!("allocation failed: {:?}", layout);
    power_off(1)
}

#[no_mangle]
extern "C" fn kmain() -> ! {
    unsafe {
        zero_bss();
        ALLOCATOR.init();
    }

    let ram = read_word(SYS_RAM_SIZE);
    println!("FusionOS booting on Fusion F3 (rv64)");
    println!("RAM: {} MB", ram / (1024 * 1024));
    println!(
        "display: {}x{} stride {} at 0x{:x}",
        DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE, DISP_BASE
    );

    #[cfg(feature = "demo-input")]
    demo_input::run(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);

    #[cfg(all(feature = "shell-ui", not(feature = "demo-input")))]
    shell_ui::run(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);

    #[cfg(not(any(feature = "shell-ui", feature = "demo-input")))]
    {
        fb::draw_home(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);
        println!("home screen drawn");
    }

    println!("BOOT OK");
    power_off(0)
}

core::arch::global_asm!(
    ".section .text.boot, \"ax\"",
    ".globl _start",
    "_start:",
    "    la sp, {stack_top}",
    "    call {kmain}",
    "1:  j 1b",
    stack_top = sym __stack_top,
    kmain = sym kmain,
);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    print(format_args!("panic: {}\n", info));
    power_off(1)
}