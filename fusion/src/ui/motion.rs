//! Phase 2 ripple, Orb, and prompt motion in deterministic signed 16.16.
//!
//! Kernel context switches preserve GPRs but not XMM/FP state. These helpers
//! therefore use integer fixed point throughout, including square root, sine,
//! and cubic-bezier evaluation. No helper allocates or depends on a frame task.

use super::spring::{Fix, FIX_ONE};

/// Confirmed neutral surface reaction: white with a maximum alpha of 60/255.
pub const RIPPLE_RGBA: [u8; 4] = [255, 255, 255, 60];
/// Confirmed warm-coral Orb accent.
pub const ORB_ACCENT: u32 = 0x00FF_7A66;
/// Confirmed blue-charcoal system backdrop.
pub const SYSTEM_BACKGROUND: u32 = 0x0010_1218;
pub const RIPPLE_LIFETIME_MS: u64 = 400;
pub const ORB_PERIOD_MS: u64 = 1_000;
pub const PROMPT_FADE_MS: u64 = 300;

/// Browser animation tokens, shared by its semantic theme adapter.
pub const BROWSER_RIPPLE_GROW_MS: u32 = 160;
pub const BROWSER_RIPPLE_FADE_MS: u32 = 500;
pub const BROWSER_CARET_BLINK_MS: u32 = 500;
pub const BROWSER_TOAST_MS: u32 = 2_400;
pub const BROWSER_LOAD_SWEEP_MS: u32 = 1_200;

#[inline]
fn fix_mul(a: Fix, b: Fix) -> Fix {
    ((a as i128 * b as i128) >> 16) as Fix
}

/// One immutable visual sample of a pointer-driven ripple.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RippleFrame {
    pub origin_x: i32,
    pub origin_y: i32,
    pub radius: Fix,
    /// Straight alpha in the range 0..=60, never a signed value.
    pub alpha: u8,
    pub active: bool,
}

/// One bounded ripple. Dragging changes only its origin; the 400 ms clock and
/// base/growth parameters continue without a restart.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ripple {
    origin_x: i32,
    origin_y: i32,
    base_r: Fix,
    growth: Fix,
    started_ms: u64,
    tracking: bool,
    active: bool,
}

impl Ripple {
    pub const fn new() -> Self {
        Self {
            origin_x: 0,
            origin_y: 0,
            base_r: 0,
            growth: 0,
            started_ms: 0,
            tracking: false,
            active: false,
        }
    }

    /// Spawn synchronously on pointer-down. `growth` is px/sqrt(second).
    pub fn pointer_down(&mut self, x: i32, y: i32, base_r: Fix, growth: Fix, now_ms: u64) {
        self.origin_x = x;
        self.origin_y = y;
        self.base_r = base_r.max(0);
        self.growth = growth.max(0);
        self.started_ms = now_ms;
        self.tracking = true;
        self.active = true;
    }

    /// The visual origin follows the dragged pointer without resetting time.
    pub fn drag_to(&mut self, x: i32, y: i32) {
        if self.tracking && self.active {
            self.origin_x = x;
            self.origin_y = y;
        }
    }

    /// Pointer-up ends origin tracking, not the independent fade lifetime.
    pub fn pointer_up(&mut self) {
        self.tracking = false;
    }

    pub fn retire(&mut self) {
        self.tracking = false;
        self.active = false;
    }

    /// radius(t) = base_r + k*sqrt(t), alpha(t) = 60*clamp(1-t/0.4).
    /// At and after 400 ms both alpha and active are exactly zero/false.
    pub fn sample(&self, now_ms: u64) -> RippleFrame {
        let elapsed = now_ms.saturating_sub(self.started_ms);
        let visible_ms = elapsed.min(RIPPLE_LIFETIME_MS);
        // sqrt(seconds in 16.16) = isqrt(seconds << 16), still in 16.16.
        let seconds = (visible_ms as Fix * FIX_ONE) / 1000;
        let root_seconds = integer_sqrt((seconds as u64) << 16) as Fix;
        let radius = self.base_r + fix_mul(self.growth, root_seconds);
        let alpha = if elapsed >= RIPPLE_LIFETIME_MS || !self.active {
            0
        } else {
            (60 * (RIPPLE_LIFETIME_MS - elapsed) / RIPPLE_LIFETIME_MS) as u8
        };
        RippleFrame {
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            radius,
            alpha,
            active: self.active && elapsed < RIPPLE_LIFETIME_MS,
        }
    }
}

fn integer_sqrt(n: u64) -> u64 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Sine of one turn over the 1 s thinking period, using a monotonic quarter-
/// wave table and linear interpolation. Endpoints are exact and the first
/// quarter is strictly increasing, so the Orb always moves outward first.
fn sin_turn(elapsed_ms: u64) -> Fix {
    const QUARTER: [Fix; 17] = [
        0, 6_424, 12_785, 19_024, 25_080, 30_893, 36_410, 41_576, 46_341, 50_660, 54_491, 57_803,
        60_547, 62_714, 64_276, 65_175, 65_536,
    ];
    fn quarter_sin(x: Fix, table: &[Fix; 17]) -> Fix {
        if x >= FIX_ONE {
            return FIX_ONE;
        }
        let position = x * 16;
        let index = (position >> 16) as usize;
        let fraction = position & (FIX_ONE - 1);
        table[index] + fix_mul(table[index + 1] - table[index], fraction)
    }

    let phase = ((elapsed_ms % ORB_PERIOD_MS) as Fix * FIX_ONE) / ORB_PERIOD_MS as Fix;
    let turns = phase * 4;
    let quadrant = (turns >> 16) as u8;
    let offset = turns & (FIX_ONE - 1);
    match quadrant {
        0 => quarter_sin(offset, &QUARTER),
        1 => quarter_sin(FIX_ONE - offset, &QUARTER),
        2 => -quarter_sin(offset, &QUARTER),
        _ => -quarter_sin(FIX_ONE - offset, &QUARTER),
    }
}

/// scale = 1.0 + 0.1*sin(2*pi*t_since_thinking_start), period exactly 1 s.
pub fn orb_scale(t_since_thinking_start_ms: u64) -> Fix {
    FIX_ONE + sin_turn(t_since_thinking_start_ms) / 10
}

fn cubic_coordinate(t: Fix, p1: Fix, p2: Fix) -> Fix {
    let inverse = FIX_ONE - t;
    let inverse2 = fix_mul(inverse, inverse);
    let t2 = fix_mul(t, t);
    let a = 3 * fix_mul(fix_mul(inverse2, t), p1);
    let b = 3 * fix_mul(fix_mul(inverse, t2), p2);
    a + b + fix_mul(t2, t)
}

/// Evaluate cubic-bezier(0.2, 0, 0.1, 1). Binary inversion of x(t) is bounded
/// to 18 iterations and monotonic; y(0)=0 and y(1)=1 are explicit endpoints.
pub fn prompt_ease(progress: Fix) -> Fix {
    let progress = progress.clamp(0, FIX_ONE);
    if progress == 0 || progress == FIX_ONE {
        return progress;
    }
    let x1 = FIX_ONE / 5;
    let x2 = FIX_ONE / 10;
    let mut low = 0;
    let mut high = FIX_ONE;
    for _ in 0..18 {
        let middle = (low + high) / 2;
        if cubic_coordinate(middle, x1, x2) < progress {
            low = middle;
        } else {
            high = middle;
        }
    }
    cubic_coordinate((low + high) / 2, 0, FIX_ONE).clamp(0, FIX_ONE)
}

/// Prompt opacity from 0 to 255. The endpoint is exact at 300 ms and remains
/// complete thereafter; reduced-motion callers may skip directly to 255.
pub fn prompt_fade_alpha(elapsed_ms: u64) -> u8 {
    let elapsed = elapsed_ms.min(PROMPT_FADE_MS);
    let progress = (elapsed as Fix * FIX_ONE) / PROMPT_FADE_MS as Fix;
    ((prompt_ease(progress) * 255 + FIX_ONE / 2) / FIX_ONE) as u8
}
