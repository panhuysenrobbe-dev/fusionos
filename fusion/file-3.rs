//! Deterministic UI motion in signed 16.16 fixed point.
//!
//! Springs use the closed-form solution of the damped harmonic oscillator,
//! not an Euler integrator. Consequently a frame's result depends only on
//! elapsed wall-clock time, not on how that time was divided into frames.
//!
//! Kernel context switches preserve GPRs but not floating-point state. All
//! motion therefore stays in integer fixed point, including exponential,
//! sine, cosine, and square-root evaluation.

/// Signed 16.16 fixed point.
pub type Fix = i64;

/// 1.0 in 16.16.
pub const FIX_ONE: Fix = 1 << 16;

const PI: Fix = 205_887;
const TWO_PI: Fix = 411_775;
const HALF_PI: Fix = 102_944;
const LN_TWO: Fix = 45_426;

/// Settle position threshold: 0.5 px.
pub const SETTLE_POSITION: Fix = FIX_ONE / 2;
/// Settle velocity threshold: 5 px/s.
pub const SETTLE_VELOCITY: Fix = 5 * FIX_ONE;

/// Response time and damping ratio, both in 16.16.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Spring {
    pub response: Fix,
    pub damping_ratio: Fix,
}

/// Appear/disappear and navigation push.
pub const SMOOTH: Spring = Spring {
    response: 32_768,
    damping_ratio: FIX_ONE,
};

/// Glass morphs, app open/close, and alerts.
pub const SNAPPY: Spring = Spring {
    response: 32_768,
    damping_ratio: 55_706,
};

/// Icon bounce only.
pub const BOUNCY: Spring = Spring {
    response: 32_768,
    damping_ratio: 45_875,
};

/// Finger tracking and tab lens.
pub const INTERACTIVE: Spring = Spring {
    response: 9_830,
    damping_ratio: 55_706,
};

/// Touch-down.
pub const PRESS: Spring = Spring {
    response: 9_830,
    damping_ratio: FIX_ONE,
};

/// Touch-up.
pub const RELEASE: Spring = Spring {
    response: 13_107,
    damping_ratio: 55_706,
};

/// Sheet rise/dismiss.
pub const SHEET: Spring = Spring {
    response: 18_350,
    damping_ratio: FIX_ONE,
};

/// All named presets, for tests and generic callers.
pub const PRESETS: [Spring; 7] =
    [SMOOTH, SNAPPY, BOUNCY, INTERACTIVE, PRESS, RELEASE, SHEET];

/// Position and velocity state for one animated property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MotionState {
    pub x: Fix,
    pub v: Fix,
}

impl MotionState {
    pub const fn new(x: Fix, v: Fix) -> Self {
        Self { x, v }
    }
}

/// One timestamped touch sample. Coordinates and velocities use the same
/// fixed-point unit as the animated property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchSample {
    pub x: Fix,
    pub y: Fix,
    pub time_ms: u64,
}

fn saturate(value: i128) -> Fix {
    if value > i64::MAX as i128 {
        i64::MAX
    } else if value < i64::MIN as i128 {
        i64::MIN
    } else {
        value as Fix
    }
}

#[inline]
fn fix_add(a: Fix, b: Fix) -> Fix {
    saturate(a as i128 + b as i128)
}

#[inline]
fn fix_sub(a: Fix, b: Fix) -> Fix {
    saturate(a as i128 - b as i128)
}

#[inline]
fn fix_mul(a: Fix, b: Fix) -> Fix {
    saturate((a as i128 * b as i128) >> 16)
}

#[inline]
fn fix_div(a: Fix, b: Fix) -> Fix {
    if b == 0 {
        return 0;
    }
    saturate(((a as i128) << 16) / b as i128)
}

fn integer_sqrt_u128(n: u128) -> u128 {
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

/// Square root of a non-negative 16.16 value.
fn fix_sqrt(value: Fix) -> Fix {
    if value <= 0 {
        return 0;
    }
    integer_sqrt_u128((value as u128) << 16) as Fix
}

/// e^-x for non-negative 16.16 x.
fn exp_negative(value: Fix) -> Fix {
    if value <= 0 {
        return FIX_ONE;
    }

    let whole = fix_div(value, LN_TWO) as i64;
    if whole >= 60 {
        return 0;
    }
    let remainder = fix_sub(value, (whole as Fix) * LN_TWO);

    let mut term = FIX_ONE;
    let mut sum = FIX_ONE;
    let mut divisor = 1;
    while divisor <= 18 {
        term = saturate(
            ((term as i128 * -(remainder as i128)) / divisor as i128) >> 16,
        );
        sum = fix_add(sum, term);
        divisor += 1;
    }

    let scale = if whole <= 0 {
        FIX_ONE
    } else {
        FIX_ONE >> whole as u32
    };
    fix_mul(sum, scale)
}

fn sin_reduced(value: Fix) -> Fix {
    let mut term = value;
    let mut sum = value;
    let squared = fix_mul(value, value);
    let mut divisor = 2;
    while divisor <= 22 {
        term = saturate(
            ((term as i128 * -(squared as i128)) / (divisor * (divisor + 1)) as i128)
                >> 16,
        );
        sum = fix_add(sum, term);
        divisor += 2;
    }
    sum
}

/// Sine of an angle in radians, 16.16.
fn fix_sin(angle: Fix) -> Fix {
    let mut reduced = angle % TWO_PI;
    if reduced > PI {
        reduced -= TWO_PI;
    } else if reduced < -PI {
        reduced += TWO_PI;
    }

    if reduced > HALF_PI {
        sin_reduced(PI - reduced)
    } else if reduced < -HALF_PI {
        sin_reduced(-PI - reduced)
    } else {
        sin_reduced(reduced)
    }
}

/// Cosine of an angle in radians, 16.16.
fn fix_cos(angle: Fix) -> Fix {
    fix_sin(fix_sub(HALF_PI, angle))
}

/// True when position and velocity satisfy the settle thresholds.
pub fn is_settled(x: Fix, target: Fix, v: Fix) -> bool {
    x.abs_diff(target) < SETTLE_POSITION as u64
        && v.unsigned_abs() < SETTLE_VELOCITY as u64
}

/// Closed-form damped-spring step.
///
/// `dt` is elapsed seconds in 16.16 and is deliberately not clamped. The
/// returned velocity is state for the next step. Once both settle thresholds
/// are met, the result snaps to `(target, 0)`.
pub fn step(s: &Spring, x: Fix, v: Fix, target: Fix, dt: Fix) -> (Fix, Fix) {
    if dt <= 0 {
        return (x, v);
    }

    let displacement = fix_sub(x, target);
    let angular = fix_div(TWO_PI, s.response);
    let zeta = s.damping_ratio;

    let (position, velocity) = if zeta < FIX_ONE {
        step_underdamped(angular, zeta, displacement, v, target, dt)
    } else if zeta == FIX_ONE {
        step_critical(angular, displacement, v, target, dt)
    } else {
        step_overdamped(angular, zeta, displacement, v, target, dt)
    };

    if is_settled(position, target, velocity) {
        (target, 0)
    } else {
        (position, velocity)
    }
}

fn step_underdamped(
    angular: Fix,
    zeta: Fix,
    displacement: Fix,
    velocity: Fix,
    target: Fix,
    dt: Fix,
) -> (Fix, Fix) {
    let damping = fix_mul(zeta, angular);
    let angular_damped = fix_mul(
        angular,
        fix_sqrt(fix_sub(FIX_ONE, fix_mul(zeta, zeta))),
    );
    let decay = exp_negative(fix_mul(damping, dt));
    let phase = fix_mul(angular_damped, dt);
    let cosine = fix_cos(phase);
    let sine = fix_sin(phase);
    let coefficient =
        fix_div(fix_add(velocity, fix_mul(damping, displacement)), angular_damped);
    let inner = fix_add(fix_mul(displacement, cosine), fix_mul(coefficient, sine));

    let position = fix_add(target, fix_mul(decay, inner));
    let velocity = fix_mul(
        decay,
        fix_sub(
            fix_sub(
                fix_mul(fix_mul(coefficient, angular_damped), cosine),
                fix_mul(fix_mul(displacement, angular_damped), sine),
            ),
            fix_mul(damping, inner),
        ),
    );
    (position, velocity)
}

fn step_critical(
    angular: Fix,
    displacement: Fix,
    velocity: Fix,
    target: Fix,
    dt: Fix,
) -> (Fix, Fix) {
    let decay = exp_negative(fix_mul(angular, dt));
    let coefficient = fix_add(velocity, fix_mul(angular, displacement));
    let inner = fix_add(displacement, fix_mul(coefficient, dt));
    let position = fix_add(target, fix_mul(decay, inner));
    let velocity = fix_mul(
        decay,
        fix_sub(coefficient, fix_mul(angular, inner)),
    );
    (position, velocity)
}

fn step_overdamped(
    angular: Fix,
    zeta: Fix,
    displacement: Fix,
    velocity: Fix,
    target: Fix,
    dt: Fix,
) -> (Fix, Fix) {
    let root = fix_sqrt(fix_sub(fix_mul(zeta, zeta), FIX_ONE));
    let slow = fix_mul(angular, fix_sub(zeta, root)).saturating_neg();
    let fast = fix_mul(angular, fix_add(zeta, root)).saturating_neg();
    let slow_decay = exp_negative(fix_mul(slow.saturating_neg(), dt));
    let fast_decay = exp_negative(fix_mul(fast.saturating_neg(), dt));
    let slow_coefficient = fix_div(
        fix_sub(velocity, fix_mul(fast, displacement)),
        fix_sub(slow, fast),
    );
    let fast_coefficient = fix_sub(displacement, slow_coefficient);

    let slow_position = fix_mul(slow_coefficient, slow_decay);
    let fast_position = fix_mul(fast_coefficient, fast_decay);
    let position = fix_add(target, fix_add(slow_position, fast_position));
    let velocity = fix_add(
        fix_mul(slow_coefficient, fix_mul(slow, slow_decay)),
        fix_mul(fast_coefficient, fix_mul(fast, fast_decay)),
    );
    (position, velocity)
}

/// Retarget without losing current velocity.
pub fn retarget(state: MotionState, target: Fix) -> (MotionState, Fix) {
    (MotionState::new(state.x, state.v), target)
}

/// Start release at the current position with the measured release velocity.
pub fn release(state: MotionState, release_velocity: (Fix, Fix)) -> MotionState {
    MotionState::new(state.x, release_velocity.0)
}

/// Average release velocity in units/second over the final 50 ms of touch
/// samples. The newest sample is the release sample; earlier samples remain
/// eligible through the inclusive 50 ms window.
pub fn release_velocity(samples: &[TouchSample], release_ms: u64) -> (Fix, Fix) {
    let mut first: Option<TouchSample> = None;
    let mut last: Option<TouchSample> = None;

    for sample in samples {
        if sample.time_ms > release_ms
            || release_ms.saturating_sub(sample.time_ms) > 50
        {
            continue;
        }
        if first.is_none() {
            first = Some(*sample);
        }
        last = Some(*sample);
    }

    let (Some(first), Some(last)) = (first, last) else {
        return (0, 0);
    };
    let elapsed = last.time_ms.saturating_sub(first.time_ms);
    if elapsed == 0 {
        return (0, 0);
    }

    let velocity_x = saturate(
        ((last.x as i128 - first.x as i128) * 1000) / elapsed as i128,
    );
    let velocity_y = saturate(
        ((last.y as i128 - first.y as i128) * 1000) / elapsed as i128,
    );
    (velocity_x, velocity_y)
}

// ---------------------------------------------------------------------------
// Existing Orb, prompt, and ripple APIs retained for current UI callers.
// ---------------------------------------------------------------------------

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
        0, 6_424, 12_785, 19_024, 25_080, 30_893, 36_410, 41_576, 46_341, 50_660,
        54_491, 57_803, 60_547, 62_714, 64_276, 65_175, 65_536,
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

#[cfg(test)]
mod tests {
    use super::*;

    const START: Fix = 100 * FIX_ONE;
    const TARGET: Fix = 0;
    const MAX_STEPS: usize = 12_000;

    fn advance_to(preset: Spring, fps: u64, seconds: usize) -> (Fix, Fix) {
        let dt = FIX_ONE / fps as Fix;
        let mut x = START;
        let mut v = 0;
        for _ in 0..seconds * fps as usize {
            (x, v) = step(&preset, x, v, TARGET, dt);
        }
        (x, v)
    }

    #[test]
    fn every_preset_settles() {
        for preset in PRESETS {
            let mut x = START;
            let mut v = 0;
            let mut settled = false;
            for _ in 0..MAX_STEPS {
                (x, v) = step(&preset, x, v, TARGET, FIX_ONE / 60);
                if x == TARGET && v == 0 {
                    settled = true;
                    break;
                }
            }
            assert!(settled, "preset did not settle: {:?}", preset);
        }
    }

    #[test]
    fn retarget_preserves_velocity() {
        let mut state = MotionState::new(START, 0);
        state = MotionState::new(
            step(&INTERACTIVE, state.x, state.v, 40 * FIX_ONE, FIX_ONE / 60).0,
            step(&INTERACTIVE, state.x, state.v, 40 * FIX_ONE, FIX_ONE / 60).1,
        );

        let (retargeted, target) = retarget(state, 80 * FIX_ONE);
        assert_eq!(retargeted.x, state.x);
        assert_eq!(retargeted.v, state.v);
        assert_eq!(target, 80 * FIX_ONE);
    }

    #[test]
    fn release_uses_measured_velocity() {
        let samples = [
            TouchSample { x: 10 * FIX_ONE, y: 20 * FIX_ONE, time_ms: 950 },
            TouchSample { x: 14 * FIX_ONE, y: 17 * FIX_ONE, time_ms: 975 },
            TouchSample { x: 18 * FIX_ONE, y: 14 * FIX_ONE, time_ms: 1_000 },
        ];
        let velocity = release_velocity(&samples, 1_000);
        assert_eq!(velocity, (160 * FIX_ONE, -120 * FIX_ONE));

        let state = MotionState::new(18 * FIX_ONE, 7 * FIX_ONE);
        let released = release(state, velocity);
        assert_eq!(released.x, state.x);
        assert_eq!(released.v, velocity.0);
    }

    #[test]
    fn release_velocity_uses_only_the_final_window() {
        let samples = [
            TouchSample { x: 0, y: 0, time_ms: 900 },
            TouchSample { x: 10 * FIX_ONE, y: 20 * FIX_ONE, time_ms: 950 },
            TouchSample { x: 18 * FIX_ONE, y: 14 * FIX_ONE, time_ms: 1_000 },
        ];
        assert_eq!(
            release_velocity(&samples, 1_000),
            (160 * FIX_ONE, -120 * FIX_ONE)
        );
    }

    #[test]
    fn positions_match_across_frame_rates() {
        for preset in PRESETS {
            for tenth in 1..=30 {
                let seconds = tenth as usize;
                let at_30 = advance_to(preset, 30, seconds).0;
                let at_60 = advance_to(preset, 60, seconds).0;
                let at_120 = advance_to(preset, 120, seconds).0;

                assert!(
                    at_30.abs_diff(at_60) <= SETTLE_POSITION as u64,
                    "30/60 mismatch for {:?} at {} s: {} vs {}",
                    preset,
                    seconds,
                    at_30,
                    at_60
                );
                assert!(
                    at_60.abs_diff(at_120) <= SETTLE_POSITION as u64,
                    "60/120 mismatch for {:?} at {} s: {} vs {}",
                    preset,
                    seconds,
                    at_60,
                    at_120
                );
            }
        }
    }

    #[test]
    fn preset_values_match_the_specification() {
        assert_eq!(SMOOTH, Spring { response: 32_768, damping_ratio: FIX_ONE });
        assert_eq!(SNAPPY, Spring { response: 32_768, damping_ratio: 55_706 });
        assert_eq!(BOUNCY, Spring { response: 32_768, damping_ratio: 45_875 });
        assert_eq!(INTERACTIVE, Spring { response: 9_830, damping_ratio: 55_706 });
        assert_eq!(PRESS, Spring { response: 9_830, damping_ratio: FIX_ONE });
        assert_eq!(RELEASE, Spring { response: 13_107, damping_ratio: 55_706 });
        assert_eq!(SHEET, Spring { response: 18_350, damping_ratio: FIX_ONE });
    }

    #[test]
    fn settle_thresholds_are_exact() {
        assert_eq!(SETTLE_POSITION, FIX_ONE / 2);
        assert_eq!(SETTLE_VELOCITY, 5 * FIX_ONE);
        assert!(is_settled(TARGET, TARGET, SETTLE_VELOCITY - 1));
        assert!(!is_settled(TARGET + SETTLE_POSITION, TARGET, 0));
        assert!(!is_settled(TARGET, TARGET, SETTLE_VELOCITY));
    }
}