// web/src/lib.rs
#![no_std]

use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

const NO_POINTER: i32 = -1;

static WIDTH: AtomicU32 = AtomicU32::new(0);
static HEIGHT: AtomicU32 = AtomicU32::new(0);
static FRAME: AtomicU32 = AtomicU32::new(0);
static TIME_MS: AtomicU32 = AtomicU32::new(0);

static PTR_X: AtomicI32 = AtomicI32::new(0);
static PTR_Y: AtomicI32 = AtomicI32::new(0);
static PTR_PHASE: AtomicI32 = AtomicI32::new(NO_POINTER);
static HOME_PENDING: AtomicU32 = AtomicU32::new(0);
static PRESS_X: AtomicI32 = AtomicI32::new(0);
static PRESS_Y: AtomicI32 = AtomicI32::new(0);
static PRESS_DOWN: AtomicU32 = AtomicU32::new(0);
static HOME_COUNT: AtomicU32 = AtomicU32::new(0);

#[no_mangle]
pub extern "C" fn fusionos_init(width: u32, height: u32) {
    WIDTH.store(width, Ordering::Relaxed);
    HEIGHT.store(height, Ordering::Relaxed);
    FRAME.store(0, Ordering::Relaxed);
    TIME_MS.store(0, Ordering::Relaxed);
    PTR_PHASE.store(NO_POINTER, Ordering::Relaxed);
    HOME_PENDING.store(0, Ordering::Relaxed);
    PRESS_DOWN.store(0, Ordering::Relaxed);
    HOME_COUNT.store(0, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn fusionos_resize(width: u32, height: u32) {
    WIDTH.store(width, Ordering::Relaxed);
    HEIGHT.store(height, Ordering::Relaxed);
}

/// Canvas pointer input, integer framebuffer pixels, (0, 0) at the top-left —
/// the same space as fusionos_width()/fusionos_height(), so the JS caller owns
/// the CSS-pixel scaling. The hit-test path is i32, so no f64/fixed-point or
/// libm is needed here.
/// `phase`: 1 = pointerdown, 2 = pointermove while pressed, 0 = pointerup/cancel.
#[no_mangle]
pub extern "C" fn fusionos_pointer(x: i32, y: i32, phase: i32) {
    PTR_X.store(x, Ordering::Relaxed);
    PTR_Y.store(y, Ordering::Relaxed);
    PTR_PHASE.store(phase, Ordering::Relaxed);
}

/// Home button, Escape or Home key. Queues the Home transition the navigation
/// path uses; fusionos_tick() applies it before the next frame is drawn.
#[no_mangle]
pub extern "C" fn fusionos_home() {
    HOME_PENDING.store(1, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn fusionos_tick(dt_ms: u32) {
    TIME_MS.fetch_add(dt_ms, Ordering::Relaxed);
    FRAME.fetch_add(1, Ordering::Relaxed);

    let phase = PTR_PHASE.swap(NO_POINTER, Ordering::Relaxed);
    if phase != NO_POINTER {
        let x = PTR_X.load(Ordering::Relaxed);
        let y = PTR_Y.load(Ordering::Relaxed);
        dispatch_pointer(x, y, phase);
    }
    if HOME_PENDING.swap(0, Ordering::Relaxed) != 0 {
        dispatch_home();
    }
}

#[no_mangle]
pub extern "C" fn fusionos_frame() -> u32 {
    FRAME.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn fusionos_time_ms() -> u32 {
    TIME_MS.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn fusionos_width() -> u32 {
    WIDTH.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn fusionos_height() -> u32 {
    HEIGHT.load(Ordering::Relaxed)
}

fn dispatch_pointer(x: i32, y: i32, phase: i32) {
    if phase == 1 {
        PRESS_X.store(x, Ordering::Relaxed);
        PRESS_Y.store(y, Ordering::Relaxed);
        PRESS_DOWN.store(1, Ordering::Relaxed);
    } else if phase == 2 && PRESS_DOWN.load(Ordering::Relaxed) != 0 {
        PRESS_X.store(x, Ordering::Relaxed);
        PRESS_Y.store(y, Ordering::Relaxed);
    } else {
        PRESS_DOWN.store(0, Ordering::Relaxed);
    }
}

fn dispatch_home() {
    HOME_COUNT.fetch_add(1, Ordering::Relaxed);
    PRESS_DOWN.store(0, Ordering::Relaxed);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}