//! Press feedback and HyperOS corner geometry.
//!
//! Scale uses the same signed 16.16 fixed point as the spring engine. A press
//! assigns 0.92 synchronously: there is no one-frame delay and no allocation.
//! Release reuses the current scale and installs a duration-derived velocity,
//! then advances with SPRING_PRESS. Longer taps therefore rebound faster
//! without restarting the spring or discarding its state.

use super::spring::{self, Fix, SpringState, FIX_ONE};

/// ColorOS elastic press destination, applied on frame zero.
pub const PRESS_SCALE: Fix = FIX_ONE * 92 / 100;
pub const REST_SCALE: Fix = FIX_ONE;
/// HarmonyOS feedback window, inside the required 80–120 ms range.
pub const PRESS_FEEDBACK_MS: u64 = 100;
/// Duration contribution saturates at the long-press threshold.
pub const MAX_REBOUND_DURATION_MS: u64 = 500;
/// The original Phase 2 acceptance limit is stricter than the later 5% restatement.
pub const MAX_PRESS_OVERSHOOT: Fix = FIX_ONE / 50;

/// HyperOS icon geometry: 48 px -> 12 px and 24 px -> 6 px.
pub const fn corner_radius_icon(size: u32) -> u32 {
    size / 4
}

/// HyperOS panel geometry: height / 8, capped at 24 px.
pub const fn corner_radius_panel(height: u32) -> u32 {
    let radius = height / 8;
    if radius > 24 {
        24
    } else {
        radius
    }
}

/// Longer taps produce a faster initial rebound. The result is scale/s in
/// 16.16, bounded to 0.5 scale/s so a held finger cannot create a hard fling.
pub const fn release_velocity_for_duration(duration_ms: u64) -> Fix {
    let bounded = if duration_ms > MAX_REBOUND_DURATION_MS {
        MAX_REBOUND_DURATION_MS
    } else {
        duration_ms
    };
    (bounded as Fix * FIX_ONE) / 1000
}

/// Stateful scale and feedback timing for one pressable control.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PressState {
    motion: SpringState,
    down_ms: u64,
    feedback_elapsed_ms: u64,
    pressed: bool,
    feedback_active: bool,
}

impl PressState {
    pub const fn new() -> Self {
        Self {
            motion: SpringState::new(REST_SCALE, REST_SCALE, 0),
            down_ms: 0,
            feedback_elapsed_ms: 0,
            pressed: false,
            feedback_active: false,
        }
    }

    /// Pointer-down: shrink immediately, before any advance or frame wait.
    pub fn press(&mut self, now_ms: u64) {
        self.motion = SpringState::new(PRESS_SCALE, PRESS_SCALE, 0);
        self.down_ms = now_ms;
        self.feedback_elapsed_ms = 0;
        self.pressed = true;
        self.feedback_active = true;
    }

    /// Pointer-up: keep the current position and install the rebound velocity.
    /// Returns false for an unmatched release, leaving the control untouched.
    pub fn release(&mut self, now_ms: u64) -> bool {
        if !self.pressed {
            return false;
        }
        let duration = now_ms.saturating_sub(self.down_ms);
        let position = self.motion.position();
        let velocity = release_velocity_for_duration(duration);
        self.motion = SpringState::new(position, REST_SCALE, velocity);
        self.pressed = false;
        true
    }

    /// Advance the independent feedback clock and, after release, the spring.
    /// The solver applies its own MAX_DT clamp to arbitrarily delayed frames.
    pub fn advance(&mut self, elapsed_ms: u64) -> Fix {
        if self.feedback_active {
            self.feedback_elapsed_ms = self.feedback_elapsed_ms.saturating_add(elapsed_ms);
            if self.feedback_elapsed_ms >= PRESS_FEEDBACK_MS {
                self.feedback_active = false;
            }
        }
        if !self.pressed {
            // Bound before fixed-point conversion; spring_step applies the
            // physical 1/120 s clamp after this overflow-safe conversion.
            let convertible = elapsed_ms.min((i64::MAX / FIX_ONE) as u64) as Fix;
            let dt = convertible * FIX_ONE / 1000;
            let position = self.motion.advance(spring::SPRING_PRESS, dt);
            if spring::is_settled(position, REST_SCALE, self.motion.velocity()) {
                self.motion = SpringState::new(REST_SCALE, REST_SCALE, 0);
            }
        }
        self.motion.position()
    }

    pub const fn scale(&self) -> Fix {
        self.motion.position()
    }

    pub const fn velocity(&self) -> Fix {
        self.motion.velocity()
    }

    pub const fn is_pressed(&self) -> bool {
        self.pressed
    }

    pub const fn feedback_active(&self) -> bool {
        self.feedback_active
    }

    pub const fn feedback_elapsed_ms(&self) -> u64 {
        self.feedback_elapsed_ms
    }
}
