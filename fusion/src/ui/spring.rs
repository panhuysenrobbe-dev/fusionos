//! Deterministic response/damping-fraction spring motion for the UI.
//!
//! **Fixed-point everywhere (16.16 in i64), zero floating point.** The
//! context switch saves only the GPR set, not XMM registers, so an `f32`
//! spring in one kernel task could leak FP state into another after
//! preemption.

/// 1.0 in 16.16.
pub const ONE: i64 = 1 << 16;

/// Stiffness 250, damping 25, mass 1.0, all in 16.16.
pub const STIFFNESS: i64 = 250 << 16;
pub const DAMPING: i64 = 25 << 16;
pub const MASS: i64 = ONE;

/// Longest integrator step: 1/120 s, which keeps the explicit step stable.
pub const MAX_STEP: i64 = ONE / 120;

/// Longest frame the solver integrates: 1 s (at most 120 substeps).
pub const MAX_DT: i64 = ONE;

/// Clamp on displacement and velocity: 16384.0 in 16.16. Keeps every
/// intermediate product far inside i64.
const LIMIT: i64 = 1 << 30;

/// Rest threshold for position and velocity: 1/64 in 16.16.
const EPSILON: i64 = ONE / 64;

#[derive(Clone, Copy)]
pub struct Spring {
    pub stiffness: i64,
    pub damping: i64,
    pub mass: i64,
}

/// The one tuned UI spring.
pub const SPRING: Spring = Spring {
    stiffness: STIFFNESS,
    damping: DAMPING,
    mass: MASS,
};

fn clamp(value: i64) -> i64 {
    value.clamp(-LIMIT, LIMIT)
}

/// Integrate `s` from `current` toward `target` over `dt` seconds (16.16),
/// keeping the incoming velocity. Returns `(position, velocity)`.
pub fn spring_solve(s: Spring, current: i64, target: i64, velocity: i64, dt: i64) -> (i64, i64) {
    let mut position = current;
    let mut velocity = clamp(velocity);
    let mut remaining = dt.clamp(0, MAX_DT);
    let mass = s.mass.max(1);
    while remaining > 0 {
        let step = if remaining < MAX_STEP { remaining } else { MAX_STEP };
        remaining -= step;
        let force = ((s.stiffness * clamp(target.saturating_sub(position))) >> 16)
            - ((s.damping * velocity) >> 16);
        velocity = clamp(velocity + (((force / mass) * step) >> 16));
        position += (velocity * step) >> 16;
    }
    (position, velocity)
}

/// True once the spring has effectively reached rest at `target`.
pub fn is_settled(position: i64, target: i64, velocity: i64) -> bool {
    target.abs_diff(position) <= EPSILON as u64 && velocity.unsigned_abs() <= EPSILON as u64
}