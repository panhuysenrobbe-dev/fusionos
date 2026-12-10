//! FusionOS wasm32 web backend, sibling of src/arch/riscv64/main.rs.
//! The shell composes the UI into a 1080x2340 ARGB8888 buffer owned here
//! (stride 4320 bytes). Pixel bytes are B,G,R,A; the JS host converts them to
//! RGBA. No MMIO.

#![no_std]

#[cfg(not(target_arch = "wasm32"))]
compile_error!("fusionos-web builds only for wasm32-unknown-unknown");

extern crate alloc;

#[path = "../font8x8.rs"]
mod font8x8;
#[allow(dead_code)]
#[path = "../ui/font_ui.rs"]
mod font_ui;
#[allow(dead_code)]
#[path = "../ui/surface.rs"]
mod surface;
#[allow(dead_code)]
#[path = "../ui/spring.rs"]
mod spring;
#[allow(dead_code)]
#[path = "../ui/theme.rs"]
mod theme;
#[path = "../arch/riscv64/fb.rs"]
mod fb;
#[allow(dead_code)]
mod ui;
#[allow(dead_code)]
#[path = "font.rs"]
mod font;
#[allow(dead_code)]
#[path = "shell.rs"]
mod shell;
#[allow(dead_code)]
#[path = "apps.rs"]
mod apps;
#[path = "webapp.rs"]
mod webapp;

use alloc::string::String;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const W: usize = 1080;
const H: usize = 2340;
const STRIDE: usize = W * 4;
const CHUNK_LEN: usize = 4096;

static mut FRAME: [u32; W * H] = [0; W * H];
static mut DRAG_START: (i32, i32) = (0, 0);
static mut PAIR: [u32; 2] = [0; 2];
static mut CHUNK: [u8; CHUNK_LEN] = [0; CHUNK_LEN];
/// Fixed 64 KiB save buffer shared by the Dream and Enterprise sections.
const SAVE_CAP: usize = 64 * 1024;
/// `FUSOSv3\0` followed by two little-endian u32 section lengths.
const SAVE_HEADER: usize = 16;
const COMPOSITE_MAGIC: [u8; 8] = *b"FUSOSv3\0";
const DREAM_SAVE_CAP: usize = apps::dream::RECORD_HEADER + apps::dream::DREAM_LOG_CAP;
const ENTERPRISE_SAVE_BYTES: usize = shell::ENTERPRISE_SAVE_BYTES;
static mut SAVE: [u8; SAVE_CAP] = [0; SAVE_CAP];

// The OS heap (src/memory/heap.rs) needs x86 paging, so it cannot be reused here.
#[global_allocator]
static HEAP: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

#[link(wasm_import_module = "env")]
extern "C" {
    fn js_log(ptr: i32, len: i32);
}

struct Buf {
    b: [u8; 512],
    n: usize,
}

impl Write for Buf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let k = s.len().min(self.b.len() - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        Ok(())
    }
}

fn log(args: fmt::Arguments) {
    let mut b = Buf { b: [0; 512], n: 0 };
    let _ = b.write_fmt(args);
    unsafe { js_log(b.b.as_ptr() as i32, b.n as i32) };
}

fn frame_base() -> usize {
    core::ptr::addr_of_mut!(FRAME) as usize
}

fn target() -> ui::FrameTarget {
    ui::FrameTarget { base: frame_base(), width: W, height: H, stride: STRIDE }
}

fn pair((ptr, len): (usize, usize)) -> u32 {
    unsafe {
        PAIR = [ptr as u32, len as u32];
        core::ptr::addr_of!(PAIR) as u32
    }
}

#[no_mangle]
pub extern "C" fn os_init() {
    log(format_args!("FusionOS booting (wasm32 web)"));
    log(format_args!("BOOT OK"));
}

/// One UI step: set time, then the shell drains every queued event and draws.
#[no_mangle]
pub extern "C" fn os_frame(time_ms: u64) {
    ui::set_now_ms(time_ms);
    shell::frame(target());
}

/// Returns a linear-memory pointer to four i32s [x, y, w, h]; w == 0 means no changes in the last frame.
#[no_mangle]
pub extern "C" fn os_dirty() -> u32 {
    ui::FrameTarget::dirty_ptr() as u32
}

/// Queues events for the next os_frame.
/// `kind` is: 1 = press/tap (x, y), 2 = drag start (x, y), 3 = key (key),
/// 4 = drag (x = dx, y = dy), 5 = release (x = dx, y = dy).
/// Deltas are measured from the drag start. A release also produces the
/// shell's classified Swipe event when the gesture left the tap slop.
#[no_mangle]
pub extern "C" fn os_event(kind: i32, x: i32, y: i32, _x2: i32, _y2: i32, key: i32) {
    let mut swipe = None;
    let ev = match kind {
        1 => {
            unsafe { DRAG_START = (x, y) };
            ui::Event::Tap { x, y }
        }
        2 => {
            unsafe { DRAG_START = (x, y) };
            ui::Event::DragStart { x, y }
        }
        3 => ui::Event::KeyDown(key as u32),
        4 => {
            let (sx, sy) = unsafe { DRAG_START };
            ui::Event::Drag { x: sx + x, y: sy + y, dx: x, dy: y }
        }
        5 => {
            let (sx, sy) = unsafe { DRAG_START };
            let dir = ui::Dir::of(x, y);
            if dir != ui::Dir::None {
                swipe = Some(ui::Event::Swipe { x: sx, y: sy, y2: sy + y, dx: x, dy: y, dir });
            }
            ui::Event::Release { dx: x, dy: y, dir }
        }
        _ => return log(format_args!("event: unknown kind {}", kind)),
    };
    if !ui::push_event(ev) {
        log(format_args!("event dropped: queue full"));
    }
    if let Some(ev) = swipe {
        if !ui::push_event(ev) {
            log(format_args!("event dropped: queue full"));
        }
    }
}

/// Returns a linear-memory pointer to two u32s [ptr, len]: the UTF-8 text the
/// user just submitted from the prompt bar. len == 0 means nothing new.
/// Read it before the next os_frame.
#[no_mangle]
pub extern "C" fn os_prompt_submitted() -> u32 {
    pair(shell::take_prompt())
}

/// Same layout as os_prompt_submitted: the API key the user just typed into
/// the chat sheet. JS stores it in localStorage only.
#[no_mangle]
pub extern "C" fn os_key_entered() -> u32 {
    pair(shell::take_key())
}

/// 1 once after Settings asked to remove the stored key, else 0.
#[no_mangle]
pub extern "C" fn os_key_removed() -> i32 {
    shell::key_removed() as i32
}

/// `has` is 1 when localStorage holds a key.
#[no_mangle]
pub extern "C" fn os_set_has_key(has: i32) {
    shell::set_has_key(has != 0);
}

/// Scratch buffer of 4096 bytes for os_ai_chunk text.
#[no_mangle]
pub extern "C" fn os_chunk_buf() -> i32 {
    core::ptr::addr_of_mut!(CHUNK) as i32
}

/// Appends UTF-8 bytes at `ptr` to the answer being streamed.
#[no_mangle]
pub extern "C" fn os_ai_chunk(ptr: i32, len: i32) {
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len.clamp(0, CHUNK_LEN as i32) as usize) };
    shell::ai_chunk(&String::from_utf8_lossy(bytes));
}

/// Marks the answer complete; an empty answer (failed request) shows a friendly error.
#[no_mangle]
pub extern "C" fn os_ai_done() {
    shell::ai_done();
}

/// `epoch_ms` is Date.now(); `east_min` is minutes east of UTC.
#[no_mangle]
pub extern "C" fn os_set_wall_clock(epoch_ms: u64, east_min: i32) {
    shell::set_wall_clock(epoch_ms, east_min as i64);
}

/// Returns the usual [ptr, len] pair. The browser stores these bytes in
/// localStorage unchanged. The v3 composite record contains the Dream state
/// followed by the Enterprise Dashboard state; old dream-only saves still load.
#[no_mangle]
pub extern "C" fn os_save() -> u32 {
    let ptr = core::ptr::addr_of_mut!(SAVE) as *mut u8;
    let out = unsafe { core::slice::from_raw_parts_mut(ptr, SAVE_CAP) };
    let dream = &mut out[SAVE_HEADER..SAVE_HEADER + DREAM_SAVE_CAP];
    let dream_len = apps::dream::save_state(dream).unwrap_or(0);
    let enterprise =
        &mut out[SAVE_HEADER + dream_len..SAVE_HEADER + dream_len + ENTERPRISE_SAVE_BYTES];
    let enterprise_len = shell::save_enterprise_state(enterprise).unwrap_or(0);
    out[..8].copy_from_slice(&COMPOSITE_MAGIC);
    out[8..12].copy_from_slice(&(dream_len as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(enterprise_len as u32).to_le_bytes());
    pair((ptr as usize, SAVE_HEADER + dream_len + enterprise_len))
}

/// Restore bytes returned by os_save. Empty, pre-v2 Dream-only, and malformed
/// composite payloads are handled without panicking or partially loading.
#[no_mangle]
pub extern "C" fn os_load(ptr: i32, len: i32) {
    let len = len.clamp(0, SAVE_CAP as i32) as usize;
    let input = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };

    if len < SAVE_HEADER || input[..8] != COMPOSITE_MAGIC {
        // Old localStorage save: Dream record only, Enterprise stays default.
        if !apps::dream::load_state(input) {
            log(format_args!("save: old or invalid Dream payload ignored"));
        }
        return;
    }

    let dream_len = u32::from_le_bytes([input[8], input[9], input[10], input[11]]) as usize;
    let enterprise_len =
        u32::from_le_bytes([input[12], input[13], input[14], input[15]]) as usize;
    if dream_len > DREAM_SAVE_CAP
        || enterprise_len > ENTERPRISE_SAVE_BYTES
        || SAVE_HEADER + dream_len + enterprise_len > len
    {
        log(format_args!("save: truncated composite payload ignored"));
        return;
    }

    let dream_ok = apps::dream::load_state(&input[SAVE_HEADER..SAVE_HEADER + dream_len]);
    let enterprise_ok = shell::load_enterprise_state(
        &input[SAVE_HEADER + dream_len..SAVE_HEADER + dream_len + enterprise_len],
    );
    if !dream_ok {
        log(format_args!("save: old or invalid Dream payload ignored"));
    }
    if !enterprise_ok {
        log(format_args!("save: invalid Enterprise Dashboard state ignored"));
    }
}

#[no_mangle]
pub extern "C" fn os_fb_ptr() -> i32 {
    frame_base() as i32
}

/// Length in bytes.
#[no_mangle]
pub extern "C" fn os_fb_len() -> i32 {
    (STRIDE * H) as i32
}

#[no_mangle]
pub extern "C" fn os_width() -> i32 {
    W as i32
}

#[no_mangle]
pub extern "C" fn os_height() -> i32 {
    H as i32
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    log(format_args!("[fail] panic: {}", info));
    core::arch::wasm32::unreachable()
}