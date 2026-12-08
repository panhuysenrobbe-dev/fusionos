//! FusionOS wasm32 web demo: pointer -> dock hit-test -> app state.
//!
//! Host contract (no imports, no allocator):
//!   fusionos_init(w, h), fusionos_resize(w, h) — reset to Home. The panel is
//!     fixed at 1080x2340; the arguments are ignored, so a CSS-sized canvas
//!     never becomes the framebuffer.
//!   fusionos_pointer(x, y, phase) — panel coordinates; phase 1 = down,
//!     2 = move, 0 = up or cancel.
//!   fusionos_tick(ms) — update-on-poll clock.
//!   fusionos_frame() -> 0xAARRGGBB fill colour of the current screen.
//!   fusionos_home() -> 1 on Home, 0 while a dock app is open.
//!   fusionos_width() / fusionos_height() -> 1080 / 2340.
//!   fusionos_time_ms() -> milliseconds accumulated by fusionos_tick.
//!
//! Dock: bottom 180 px of the panel, five 216 px slots — Settings, Notes,
//! Calculator, Clock, Terminal. A release inside the band opens that slot's
//! app and leaves Home; a release anywhere else returns to Home.

#![no_std]

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

pub const PANEL_W: i32 = 1080;
pub const PANEL_H: i32 = 2340;

const DOCK_TOP: i32 = PANEL_H - 180;
const SLOT_W: i32 = PANEL_W / 5;

const HOME_COLOUR: u32 = 0xFF0A_0A0F;
const APP_COLOURS: [u32; 5] = [
    0xFFFF_6B5A,
    0xFF2E_7D5B,
    0xFF3A_6EA5,
    0xFFB8_8A2E,
    0xFF6B_4FA0,
];

static PRESS: AtomicBool = AtomicBool::new(false);
static PRESS_X: AtomicI32 = AtomicI32::new(0);
static PRESS_Y: AtomicI32 = AtomicI32::new(0);
static APP: AtomicU32 = AtomicU32::new(0);
static NOW_MS: AtomicU32 = AtomicU32::new(0);

#[no_mangle]
pub extern "C" fn fusionos_init(_w: i32, _h: i32) {
    PRESS.store(false, Ordering::Relaxed);
    APP.store(0, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn fusionos_resize(_w: i32, _h: i32) {}

#[no_mangle]
pub extern "C" fn fusionos_pointer(x: i32, y: i32, phase: u32) {
    if phase == 1 {
        PRESS_X.store(x, Ordering::Relaxed);
        PRESS_Y.store(y, Ordering::Relaxed);
        PRESS.store(true, Ordering::Relaxed);
    } else if phase != 2 {
        let (px, py) = if PRESS.swap(false, Ordering::Relaxed) {
            (PRESS_X.load(Ordering::Relaxed), PRESS_Y.load(Ordering::Relaxed))
        } else {
            (x, y)
        };
        if px >= 0 && px < PANEL_W && py >= DOCK_TOP && py < PANEL_H {
            APP.store((px / SLOT_W) as u32 + 1, Ordering::Relaxed);
        } else {
            APP.store(0, Ordering::Relaxed);
        }
    }
}

#[no_mangle]
pub extern "C" fn fusionos_tick(ms: u32) {
    NOW_MS.store(NOW_MS.load(Ordering::Relaxed).wrapping_add(ms), Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn fusionos_frame() -> u32 {
    let app = APP.load(Ordering::Relaxed) as usize;
    if app >= 1 && app <= APP_COLOURS.len() {
        APP_COLOURS[app - 1]
    } else {
        HOME_COLOUR
    }
}

#[no_mangle]
pub extern "C" fn fusionos_home() -> u32 {
    if APP.load(Ordering::Relaxed) == 0 { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn fusionos_time_ms() -> u32 {
    NOW_MS.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn fusionos_width() -> i32 {
    PANEL_W
}

#[no_mangle]
pub extern "C" fn fusionos_height() -> i32 {
    PANEL_H
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}