//! Closed-form fixed-point spring motion.
//!
//! Positions, velocities, times, responses, and damping fractions are signed
//! 16.16 values. The solver evaluates the analytic damped harmonic oscillator;
//! it does not integrate or clamp elapsed time.

pub type Fix = i64;

pub const FIX_ONE: Fix = 1 << 16;
pub const ONE: Fix = FIX_ONE;

/// Legacy fixed-point spring constants retained for callers that still refer
/// to the stiffness/damping representation. The response/damping solver below
/// does not integrate with these values.
pub const STIFFNESS: Fix = 250 << 16;
pub const DAMPING: Fix = 25 << 16;

/// Legacy maximum frame duration. `spring_solve` deliberately does not clamp
/// its elapsed-time argument.
pub const MAX_DT: Fix = ONE;

const PI: Fix = 205_887;
const TWO_PI: Fix = 411_775;
const SETTLED_EPSILON: Fix = FIX_ONE / 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Spring {
    pub response: Fix,
    pub damping: Fix,
}

impl Spring {
    pub const fn new(response: Fix, damping: Fix) -> Self {
        Self { response, damping }
    }

    pub fn solve(self, t: Fix, x0: Fix, v0: Fix) -> (Fix, Fix) {
        spring_solve(t, x0, v0, self.response, self.damping)
    }
}

/// response 0.50 s, damping 1.00.
pub const SMOOTH: Spring = Spring::new(FIX_ONE / 2, FIX_ONE);
/// response 0.50 s, damping 0.85.
pub const SNAPPY: Spring = Spring::new(FIX_ONE / 2, 55_706);
/// response 0.50 s, damping 0.70.
pub const BOUNCY: Spring = Spring::new(FIX_ONE / 2, 45_875);
/// response 0.15 s, damping 0.86.
pub const INTERACTIVE: Spring = Spring::new(9_830, 56_361);

/// The default application spring.
pub const SPRING: Spring = SMOOTH;
pub const DEFAULT: Spring = SMOOTH;
pub const SPRING_REST_GESTURE: Spring = INTERACTIVE;

fn mul(a: Fix, b: Fix) -> Fix {
    ((a as i128 * b as i128) >> 16) as Fix
}

fn div(a: Fix, b: Fix) -> Fix {
    (((a as i128) << 16) / b as i128) as Fix
}

fn sqrt(value: Fix) -> Fix {
    if value <= 0 {
        return 0;
    }
    let mut n = (value as u128) << 16;
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x as Fix
}

fn exp_neg(value: Fix) -> Fix {
    if value <= 0 {
        return FIX_ONE;
    }
    let mut shift = 0;
    while shift < 63 && (value >> shift) > FIX_ONE {
        shift += 1;
    }
    let reduced = value >> shift;
    let mut term = FIX_ONE;
    let mut sum = FIX_ONE;
    let mut n = 1;
    while n <= 12 {
        term = mul(term, reduced) / n;
        if n & 1 == 1 {
            sum -= term;
        } else {
            sum += term;
        }
        n += 1;
    }
    let mut result = sum;
    let mut count = 0;
    while count < shift {
        result = mul(result, result);
        count += 1;
    }
    result
}

fn reduce_angle(angle: Fix) -> Fix {
    let mut value = angle % TWO_PI;
    if value > PI {
        value -= TWO_PI;
    } else if value < -PI {
        value += TWO_PI;
    }
    value
}

fn sin_fixed(angle: Fix) -> Fix {
    let x = reduce_angle(angle);
    let x2 = mul(x, x);
    let mut term = x;
    let mut sum = x;
    let mut n = 1;
    while n <= 9 {
        term = mul(term, x2) / ((2 * n) * (2 * n + 1));
        if n & 1 == 1 {
            sum -= term;
        } else {
            sum += term;
        }
        n += 1;
    }
    sum
}

fn cos_fixed(angle: Fix) -> Fix {
    let x = reduce_angle(angle);
    let x2 = mul(x, x);
    let mut term = FIX_ONE;
    let mut sum = FIX_ONE;
    let mut n = 1;
    while n <= 9 {
        term = mul(term, x2) / ((2 * n - 1) * (2 * n));
        if n & 1 == 1 {
            sum -= term;
        } else {
            sum += term;
        }
        n += 1;
    }
    sum
}

/// Evaluate displacement and velocity relative to the spring target.
///
/// `x0` and `v0` are the displacement and velocity at `t == 0`. Retargeting
/// therefore preserves velocity by passing the current velocity as `v0`.
/// The elapsed time is evaluated directly and is not clamped.
pub fn spring_solve(
    t: Fix,
    x0: Fix,
    v0: Fix,
    response: Fix,
    damping: Fix,
) -> (Fix, Fix) {
    let omega = div(TWO_PI, response);
    let decay_rate = mul(damping, omega);

    if damping >= FIX_ONE {
        if damping == FIX_ONE {
            let decay = exp_neg(mul(decay_rate, t));
            let slope = v0 + mul(decay_rate, x0);
            let elapsed = mul(slope, t);
            return (
                mul(decay, x0 + elapsed),
                mul(decay, v0 - mul(decay_rate, elapsed)),
            );
        }

        let root = sqrt(mul(damping, damping) - FIX_ONE);
        let r1 = -decay_rate + mul(omega, root);
        let r2 = -decay_rate - mul(omega, root);
        let c1 = div(v0 - mul(r2, x0), r1 - r2);
        let c2 = x0 - c1;
        let e1 = exp_neg(mul(-r1, t));
        let e2 = exp_neg(mul(-r2, t));
        return (
            mul(c1, e1) + mul(c2, e2),
            mul(mul(c1, r1), e1) + mul(mul(c2, r2), e2),
        );
    }

    let frequency = mul(omega, sqrt(FIX_ONE - mul(damping, damping)));
    let decay = exp_neg(mul(decay_rate, t));
    let angle = mul(frequency, t);
    let sine = sin_fixed(angle);
    let cosine = cos_fixed(angle);
    let coefficient = div(v0 + mul(decay_rate, x0), frequency);
    let x = mul(decay, mul(x0, cosine) + mul(coefficient, sine));
    let velocity = mul(
        decay,
        mul(v0, cosine)
            - mul(
                div(
                    mul(decay_rate, v0)
                        + mul(mul(decay_rate, decay_rate) + mul(frequency, frequency), x0),
                    frequency,
                ),
                sine,
            ),
    );
    (x, velocity)
}

/// True once displacement and velocity are both effectively at rest.
pub fn is_settled(position: Fix, velocity: Fix) -> bool {
    position.unsigned_abs() <= SETTLED_EPSILON as u64
        && velocity.unsigned_abs() <= SETTLED_EPSILON as u64
}