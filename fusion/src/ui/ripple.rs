//! Production pointer ripple: one bounded, allocation-free system overlay.
//!
//! Raw touch reports drive the model on pointer-down/move/up. The frame clock
//! damages its current bounds for 400 ms; composition blends a white ring over
//! the already-rendered scene. Reduced Motion retires it on the first frame.

use super::compositor::{self, Rect};
use super::frame_clock::{self, Curve};
use super::motion::{Ripple, RippleFrame, RIPPLE_LIFETIME_MS};
use super::spring::{Fix, FIX_ONE};
use super::surface::SurfaceMut;
use crate::spinlock::IrqSpinLock;
use core::sync::atomic::{AtomicU64, Ordering};

const BASE_RADIUS: Fix = 12 * FIX_ONE;
const GROWTH: Fix = 48 * FIX_ONE;
const WHITE: u32 = 0x00FF_FFFF;

static RIPPLE: IrqSpinLock<Ripple> = IrqSpinLock::new(Ripple::new());
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn bounds(frame: RippleFrame) -> Rect {
    let radius = ((frame.radius + FIX_ONE - 1) >> 16).max(1) as i32 + 1;
    Rect::new(
        frame.origin_x - radius,
        frame.origin_y - radius,
        (2 * radius) as u32,
        (2 * radius) as u32,
    )
}

fn damage(frame: RippleFrame) {
    if frame.radius > 0 {
        compositor::damage_rect(bounds(frame));
    }
}

fn damage_current() {
    let frame = RIPPLE.lock().sample(crate::timer::uptime_ms());
    damage(frame);
}

/// Spawn at pointer-down and arm the independent 400 ms fade.
pub fn pointer_down(x: i32, y: i32, now_ms: u64) {
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let spawned = {
        let mut ripple = RIPPLE.lock();
        ripple.pointer_down(x, y, BASE_RADIUS, GROWTH, now_ms);
        ripple.sample(now_ms)
    };
    // Lock order is COMPOSITOR -> RIPPLE during rendering, so damage only
    // after releasing the model guard here and in every other input path.
    damage(spawned);
    if frame_clock::animate(
        0,
        FIX_ONE,
        0,
        RIPPLE_LIFETIME_MS,
        Curve::Linear,
        frame,
        generation,
    )
    .is_err()
    {
        // Clock exhaustion must not leave an immortal overlay.
        RIPPLE.lock().retire();
    }
}

/// Track the dragged pointer and damage both the old and new ring origins.
pub fn pointer_move(x: i32, y: i32) {
    let old = {
        let mut ripple = RIPPLE.lock();
        let old = ripple.sample(crate::timer::uptime_ms());
        ripple.drag_to(x, y);
        old
    };
    damage(old);
    damage_current();
}

/// Pointer-up stops tracking while leaving the fade alive.
pub fn pointer_up() {
    RIPPLE.lock().pointer_up();
}

fn frame(value: Fix, generation: u64) {
    if GENERATION.load(Ordering::Relaxed) != generation {
        return;
    }
    if value >= FIX_ONE {
        let old = {
            let mut ripple = RIPPLE.lock();
            let old = ripple.sample(crate::timer::uptime_ms());
            ripple.retire();
            old
        };
        damage(old);
    } else {
        damage_current();
    }
}

pub fn reset() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    RIPPLE.lock().retire();
}

/// Blend the current ring into one compositor damage clip. Returns the number
/// of touched pixels so the existing frame metrics remain truthful.
pub fn render(target: &mut SurfaceMut, clip: Rect) -> u64 {
    let frame = RIPPLE.lock().sample(crate::timer::uptime_ms());
    if !frame.active || frame.alpha == 0 {
        return 0;
    }
    let Some(visible) = bounds(frame).intersect(clip) else {
        return 0;
    };
    let radius = (frame.radius >> 16).max(2) as i64;
    let outer = radius * radius;
    let inner = (radius - 2) * (radius - 2);
    let mut written = 0;
    for y in visible.y..visible.y + visible.h as i32 {
        for x in visible.x..visible.x + visible.w as i32 {
            let dx = (x - frame.origin_x) as i64;
            let dy = (y - frame.origin_y) as i64;
            let distance = dx * dx + dy * dy;
            if distance < inner || distance > outer {
                continue;
            }
            let Some(background) = target.get_pixel(x, y) else {
                continue;
            };
            let alpha = frame.alpha as u32;
            let inverse = 255 - alpha;
            let channel = |shift: u32| {
                let behind = (background >> shift) & 0xff;
                ((255 * alpha + behind * inverse + 127) / 255) << shift
            };
            target.put_pixel(x, y, channel(16) | channel(8) | channel(0));
            written += 1;
        }
    }
    written
}
