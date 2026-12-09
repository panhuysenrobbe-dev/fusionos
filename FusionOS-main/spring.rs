//! Closed-form UI springs, Apple style: `response` is the undamped period and
//! `damping_ratio` picks the regime.
//!
//! f32 with no libm: `sin`, `cos`, `exp` and `sqrt` are local series/bit
//! helpers, so this file builds unchanged for riscv64 bare metal and wasm.
//! Velocity is state: `step` integrates the incoming `v`, so a retarget or a
//! gesture release inherits the finger velocity and never resets it to 0.

use core::f32::consts::{FRAC_PI_2, PI, TAU};

/// Rest thresholds: distance to target and speed, in px and px/s.
const SETTLE_DISTANCE: f32 = 0.5;
const SETTLE_SPEED: f32 = 5.0;

/// 1.0 in 16.16, for the legacy fixed-point entry point.
#[allow(dead_code)]
pub const ONE: i64 = 1 << 16;

#[derive(Clone, Copy)]
pub struct Spring {
    pub response: f32,
    pub damping_ratio: f32,
}

pub const SMOOTH: Spring = Spring { response: 0.50, damping_ratio: 1.00 };
pub const SNAPPY: Spring = Spring { response: 0.50, damping_ratio: 0.85 };
pub const BOUNCY: Spring = Spring { response: 0.50, damping_ratio: 0.70 };
pub const INTERACTIVE: Spring = Spring { response: 0.15, damping_ratio: 0.86 };
pub const PRESS: Spring = Spring { response: 0.15, damping_ratio: 1.00 };
pub const RELEASE: Spring = Spring { response: 0.20, damping_ratio: 0.85 };
pub const SHEET: Spring = Spring { response: 0.28, damping_ratio: 1.00 };

/// Legacy tuned spring (stiffness 250, damping 25, mass 1) for `spring_solve`.
#[allow(dead_code)]
pub const SPRING: Spring = Spring { response: 0.40, damping_ratio: 0.79 };

/// Advance `x`/`v` toward `target` over `dt` seconds. `dt` is never clamped.
pub fn step(s: Spring, x: f32, v: f32, target: f32, dt: f32) -> (f32, f32) {
    if dt <= 0.0 {
        return (x, v);
    }
    let y0 = x - target;
    let w0 = TAU / s.response;
    let z = s.damping_ratio;
    let (y1, v1) = if z < 1.0 {
        let a = z * w0;
        let wd = w0 * sqrt(1.0 - z * z);
        let e = exp(-a * dt);
        let sn = sin(wd * dt);
        let cs = cos(wd * dt);
        (
            e * (y0 * cs + (v + a * y0) / wd * sn),
            e * (v * cs - (a * v + w0 * w0 * y0) / wd * sn),
        )
    } else if z == 1.0 {
        let e = exp(-w0 * dt);
        let b = v + w0 * y0;
        (e * (y0 + b * dt), e * (v - w0 * b * dt))
    } else {
        let h = sqrt(z * z - 1.0);
        let r1 = -w0 * (z - h);
        let r2 = -w0 * (z + h);
        let c1 = (v - r2 * y0) / (r1 - r2);
        let c2 = (r1 * y0 - v) / (r1 - r2);
        let e1 = exp(r1 * dt);
        let e2 = exp(r2 * dt);
        (c1 * e1 + c2 * e2, r1 * c1 * e1 + r2 * c2 * e2)
    };
    let x1 = target + y1;
    if is_settled(x1, target, v1) {
        return (target, 0.0);
    }
    (x1, v1)
}

/// True once the spring is within the rest thresholds of `target`.
pub fn is_settled(x: f32, target: f32, v: f32) -> bool {
    abs(x - target) < SETTLE_DISTANCE && abs(v) < SETTLE_SPEED
}

/// Legacy 16.16 entry point, now delegating to the closed-form solver.
#[allow(dead_code)]
pub fn spring_solve(s: Spring, current: i64, target: i64, velocity: i64, dt: i64) -> (i64, i64) {
    let (x, v) = step(
        s,
        current as f32 / ONE as f32,
        velocity as f32 / ONE as f32,
        target as f32 / ONE as f32,
        dt as f32 / ONE as f32,
    );
    ((x * ONE as f32) as i64, (v * ONE as f32) as i64)
}

fn abs(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7fff_ffff)
}

fn round_i32(x: f32) -> i32 {
    if x >= 0.0 {
        (x + 0.5) as i32
    } else {
        (x - 0.5) as i32
    }
}

fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut g = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    for _ in 0..4 {
        g = 0.5 * (g + x / g);
    }
    g
}

fn exp(x: f32) -> f32 {
    let n = round_i32(x * 1.442_695);
    let r = x - (n as f32) * 0.693_147_2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..=12 {
        term *= r / k as f32;
        sum += term;
    }
    let e = n.saturating_add(127);
    if e <= 0 {
        return 0.0;
    }
    if e >= 255 {
        return f32::from_bits(0x7f80_0000);
    }
    sum * f32::from_bits((e as u32) << 23)
}

fn sin_series(r: f32) -> f32 {
    let r2 = r * r;
    r * (1.0
        + r2 * (-1.0 / 6.0
            + r2 * (1.0 / 120.0
                + r2 * (-1.0 / 5040.0
                    + r2 * (1.0 / 362_880.0 + r2 * (-1.0 / 39_916_800.0))))))
}

fn cos_series(r: f32) -> f32 {
    let r2 = r * r;
    1.0 + r2
        * (-0.5
            + r2 * (1.0 / 24.0
                + r2 * (-1.0 / 720.0 + r2 * (1.0 / 40_320.0 + r2 * (-1.0 / 3_628_800.0)))))
}

fn sin(x: f32) -> f32 {
    let r = x - (round_i32(x * (1.0 / TAU)) as f32) * TAU;
    let q = round_i32(r * (2.0 / PI));
    let s = r - (q as f32) * FRAC_PI_2;
    match q & 3 {
        0 => sin_series(s),
        1 => cos_series(s),
        2 => -sin_series(s),
        _ => -cos_series(s),
    }
}

fn cos(x: f32) -> f32 {
    sin(x + FRAC_PI_2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: [Spring; 7] = [SMOOTH, SNAPPY, BOUNCY, INTERACTIVE, PRESS, RELEASE, SHEET];

    fn run(s: Spring, x: f32, v: f32, target: f32, dt: f32, steps: u32) -> (f32, f32) {
        let mut state = (x, v);
        for _ in 0..steps {
            state = step(s, state.0, state.1, target, dt);
        }
        state
    }

    #[test]
    fn every_preset_settles() {
        for s in PRESETS.iter() {
            let (x, v) = run(*s, 0.0, 0.0, 240.0, 1.0 / 60.0, 600);
            assert!(x == 240.0);
            assert!(v == 0.0);
        }
    }

    #[test]
    fn retarget_keeps_velocity() {
        let (x, v) = run(SMOOTH, 0.0, 0.0, 200.0, 1.0 / 60.0, 10);
        assert!(abs(v) > 100.0);
        let (_, kept) = step(SMOOTH, x, v, -150.0, 1.0e-6);
        assert!(abs(kept - v) < 1.0);
    }

    #[test]
    fn release_inherits_finger_velocity() {
        let (x, _) = run(INTERACTIVE, 40.0, 0.0, 40.0, 1.0 / 60.0, 3);
        let (_, v) = step(RELEASE, x, 900.0, 300.0, 1.0e-6);
        assert!(abs(v - 900.0) < 1.0);
    }

    #[test]
    fn instantaneous_retarget_is_a_no_op() {
        assert!(step(BOUNCY, 12.0, -340.0, 90.0, 0.0) == (12.0, -340.0));
    }

    #[test]
    fn frame_rates_agree() {
        for s in PRESETS.iter() {
            for &k in [1u32, 3, 6].iter() {
                let a = run(*s, 0.0, 0.0, 1000.0, 1.0 / 30.0, k);
                let b = run(*s, 0.0, 0.0, 1000.0, 1.0 / 60.0, k * 2);
                let c = run(*s, 0.0, 0.0, 1000.0, 1.0 / 120.0, k * 4);
                assert!(abs(a.0 - b.0) < 0.5);
                assert!(abs(a.0 - c.0) < 0.5);
                assert!(abs(b.0 - c.0) < 0.5);
            }
        }
    }

    #[test]
    fn overdamped_settles_without_overshoot() {
        let s = Spring { response: 0.40, damping_ratio: 1.60 };
        let mut state = (0.0f32, 0.0f32);
        let mut peak = 0.0f32;
        for _ in 0..600 {
            state = step(s, state.0, state.1, 100.0, 1.0 / 60.0);
            if state.0 > peak {
                peak = state.0;
            }
        }
        assert!(state.0 == 100.0);
        assert!(state.1 == 0.0);
        assert!(peak <= 100.0);
    }

    #[test]
    fn dt_is_not_clamped() {
        let (x, _) = step(SMOOTH, 0.0, 0.0, 1000.0, 0.5);
        assert!(x > 900.0);
    }

    #[test]
    fn math_helpers_match_reference_values() {
        assert!(abs(sqrt(2.0) - 1.414_213_5) < 1.0e-6);
        assert!(abs(sin(FRAC_PI_2) - 1.0) < 1.0e-6);
        assert!(abs(cos(PI) + 1.0) < 1.0e-6);
        assert!(abs(exp(1.0) - 2.718_281_8) < 1.0e-5);
        assert!(exp(-1000.0) == 0.0);
    }
}