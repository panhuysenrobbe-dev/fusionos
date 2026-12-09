//! Deadline-driven animation clock. `on_tick` is the timer frame hook: one
//! solver step per tick advances every live animation.

use super::spring::{self, Spring, SPRING};
use core::sync::atomic::{AtomicBool, AtomicI64, Ordering};

/// Milliseconds of animation advanced per frame-hook tick.
const STEP_MS: u64 = 8;

/// Linear curve speed: 1/8 unit per millisecond, in 16.16.
const LINEAR_RATE: i64 = spring::ONE / 8;

pub enum Curve {
    Linear,
    Spring(Spring),
}

pub struct Animation {
    pub curve: Curve,
    pub position: i64,
    pub to: i64,
    pub velocity: i64,
}

/// Advance `anim` by `dt_ms`; returns true once it has arrived at `to`.
pub fn advance_animation(anim: &mut Animation, dt_ms: u64) -> bool {
    let dt = (dt_ms.min(1000) as i64) * spring::ONE / 1000;
    match anim.curve {
        Curve::Linear => {
            let step = (LINEAR_RATE * dt) >> 16;
            let remaining = anim.to.saturating_sub(anim.position);
            if remaining <= step {
                anim.position = anim.to;
                anim.velocity = 0;
                return true;
            }
            anim.position += step;
            anim.velocity = LINEAR_RATE * 1000;
        }
        Curve::Spring(s) => {
            let (position, velocity) =
                spring::spring_solve(s, anim.position, anim.to, anim.velocity, dt);
            anim.position = position;
            anim.velocity = velocity;
            if spring::is_settled(position, anim.to, velocity) {
                anim.position = anim.to;
                return true;
            }
        }
    }
    false
}

const SLOT_COUNT: usize = 8;

struct Slot {
    position: AtomicI64,
    target: AtomicI64,
    velocity: AtomicI64,
    live: AtomicBool,
}

const SLOT: Slot = Slot {
    position: AtomicI64::new(0),
    target: AtomicI64::new(0),
    velocity: AtomicI64::new(0),
    live: AtomicBool::new(false),
};

static SLOTS: [Slot; SLOT_COUNT] = [SLOT; SLOT_COUNT];

/// Start a spring animation from `from` to `to`; returns its slot, or `None`
/// when every slot is busy.
pub fn animate(from: i64, to: i64) -> Option<usize> {
    for (index, slot) in SLOTS.iter().enumerate() {
        if slot.live.load(Ordering::Relaxed) {
            continue;
        }
        slot.position.store(from, Ordering::Relaxed);
        slot.target.store(to, Ordering::Relaxed);
        slot.velocity.store(0, Ordering::Relaxed);
        slot.live.store(true, Ordering::Relaxed);
        return Some(index);
    }
    None
}

/// Current value of slot `index`, or `None` once it has settled.
pub fn value(index: usize) -> Option<i64> {
    let slot = SLOTS.get(index)?;
    if slot.live.load(Ordering::Relaxed) {
        Some(slot.position.load(Ordering::Relaxed))
    } else {
        None
    }
}

/// Timer frame hook: advance every live animation by one step.
pub fn on_tick() {
    for slot in SLOTS.iter() {
        if !slot.live.load(Ordering::Relaxed) {
            continue;
        }
        let mut anim = Animation {
            curve: Curve::Spring(SPRING),
            position: slot.position.load(Ordering::Relaxed),
            to: slot.target.load(Ordering::Relaxed),
            velocity: slot.velocity.load(Ordering::Relaxed),
        };
        if advance_animation(&mut anim, STEP_MS) {
            slot.live.store(false, Ordering::Relaxed);
        }
        slot.position.store(anim.position, Ordering::Relaxed);
        slot.velocity.store(anim.velocity, Ordering::Relaxed);
    }
}