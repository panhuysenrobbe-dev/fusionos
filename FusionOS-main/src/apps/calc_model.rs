//! Calculator model (Part 7.6): the calculator app's kernel-side state
//! and arithmetic engine.
//!
//! WHY KERNEL-SIDE (same documented Part 7 deviation as the terminal):
//! the view must survive theme repaints (text, not pixels), the 16 KiB
//! user stacks cannot hold an expression evaluator plus a redraw, and
//! hit-testing in hand-encoded ring-3 bytecode would need division the
//! Emit assembler does not teach. So the blob forwards raw tap
//! coordinates (TOOL_CALC_TAP) and the model maps them through the grid
//! tables below — the SAME consts the blob builder positions labels
//! with, so layout and hit-testing can never drift apart.
//!
//! Arithmetic is f64 through the target's soft-float ABI (the kernel
//! builds with `-sse +soft-float`; compiler_builtins supplies the ops).
//! The transcendental functions are hand-rolled (Taylor/Newton with
//! range reduction, ~1e-9 accurate) because core has no libm — and
//! because writing them is the point.

use crate::spinlock::IrqSpinLock;

/// The display band above the grid, in px.
pub const GRID_TOP: i32 = 48;
/// Expression buffer cap (the display wraps/clips beyond this; the cap
/// is the honest bound, §8).
pub const EXPR_CAP: usize = 48;
/// Display string cap for the syscall ABI (matches TERM_LINE's buffer).
pub const DISPLAY_CAP: usize = 64;

// -- Standard view: 4x5 grid of 80x32 cells ---------------------------------

pub const STD_COLS: usize = 4;
pub const STD_ROWS: usize = 5;
pub const STD_CELL_W: i32 = 80;
pub const STD_CELL_H: i32 = 32;
pub const STD_GRID: [[&str; STD_COLS]; STD_ROWS] = [
    ["C", "+/-", "%", "/"],
    ["7", "8", "9", "*"],
    ["4", "5", "6", "-"],
    ["1", "2", "3", "+"],
    ["fx", "0", ".", "="],
];

// -- Scientific view (flip): 5x6 grid of 64x32 cells ------------------------

pub const SCI_COLS: usize = 5;
pub const SCI_ROWS: usize = 6;
pub const SCI_CELL_W: i32 = 64;
pub const SCI_CELL_H: i32 = 32;
pub const SCI_GRID: [[&str; SCI_COLS]; SCI_ROWS] = [
    ["C", "+/-", "(", ")", "/"],
    ["sin", "cos", "tan", "ln", "log"],
    ["sqrt", "x^2", "^", "pi", "fx"],
    ["7", "8", "9", "*", "-"],
    ["4", "5", "6", "+", "="],
    ["1", "2", "3", "0", "."],
];

/// Operator keys draw in Accent (§2: the accent marks ACTION keys);
/// digits and editing keys stay TextPrimary. All labels are pure ASCII —
/// SYS_UI_DRAW_TEXT rejects anything else (-EINVAL).
pub fn is_accent_key(label: &str) -> bool {
    matches!(label, "+" | "-" | "*" | "/" | "=" | "%" | "^")
}

/// The key whose CELL contains (x, y) in the given view — the model's
/// half of the rendering contract.
fn hit(sci: bool, x: i32, y: i32) -> Option<&'static str> {
    if x < 0 || y < GRID_TOP {
        return None;
    }
    let (cw, ch, cols, rows) = if sci {
        (SCI_CELL_W, SCI_CELL_H, SCI_COLS, SCI_ROWS)
    } else {
        (STD_CELL_W, STD_CELL_H, STD_COLS, STD_ROWS)
    };
    let col = (x / cw) as usize;
    let row = ((y - GRID_TOP) / ch) as usize;
    if col >= cols || row >= rows {
        return None;
    }
    // Select down to the CELL: only `&'static str` unifies across grids.
    let label = if sci { SCI_GRID[row][col] } else { STD_GRID[row][col] };
    Some(label)
}

/// The cell CENTER of a key in the given view — used by the blob builder
/// for label placement and by tests to tap deterministically.
pub fn cell_center(sci: bool, row: usize, col: usize) -> (i32, i32) {
    let (cw, ch) = if sci {
        (SCI_CELL_W, SCI_CELL_H)
    } else {
        (STD_CELL_W, STD_CELL_H)
    };
    (
        col as i32 * cw + cw / 2,
        GRID_TOP + row as i32 * ch + ch / 2,
    )
}

/// Find a key's cell center in the CURRENT view (test hook; the view
/// itself never looks keys up — it paints the static grid).
pub fn key_pos(label: &str) -> Option<(i32, i32)> {
    let sci = CALC.lock().sci;
    // Indexed per cell: the two grids have different row widths, so
    // their slice types do not unify (same reason as ui::app::emit_grid).
    let (rows, cols) = if sci {
        (SCI_ROWS, SCI_COLS)
    } else {
        (STD_ROWS, STD_COLS)
    };
    for row in 0..rows {
        for col in 0..cols {
            let cell = if sci { SCI_GRID[row][col] } else { STD_GRID[row][col] };
            if cell == label {
                return Some(cell_center(sci, row, col));
            }
        }
    }
    None
}

struct Calc {
    expr: [u8; EXPR_CAP],
    len: usize,
    sci: bool,
    /// True right after '=': the next digit/dot starts a NEW expression,
    /// while an operator or function continues from the result.
    just_evaled: bool,
}

static CALC: IrqSpinLock<Calc> = IrqSpinLock::new(Calc {
    expr: [0; EXPR_CAP],
    len: 0,
    sci: false,
    just_evaled: false,
});

/// Back to the virgin state (boot and tests).
pub fn reset() {
    let mut c = CALC.lock();
    *c = Calc {
        expr: [0; EXPR_CAP],
        len: 0,
        sci: false,
        just_evaled: false,
    };
}

/// Which view the blob should paint (TOOL_CALC_STATE's payload).
pub fn scientific() -> bool {
    CALC.lock().sci
}

/// The display text, copied out behind the lock (TOOL_CALC_DISPLAY).
pub fn display() -> ([u8; DISPLAY_CAP], usize) {
    let c = CALC.lock();
    let mut out = [0u8; DISPLAY_CAP];
    out[..c.len].copy_from_slice(&c.expr[..c.len]);
    (out, c.len)
}

/// Evaluate an expression without touching the Calculator app's display or
/// scientific-view state. This is the agent tool's entry point: the SAME
/// recursive-descent parser and formatter as the '=' key, with no simulated
/// key presses and no global-state side effects.
pub fn evaluate_expression(expression: &str) -> Option<alloc::string::String> {
    let value = Parser::new(expression.trim()).run()?;
    let mut out = [0u8; DISPLAY_CAP];
    let len = fmt_f64(value, &mut out);
    // The parser already rejects non-finite results; this second check also
    // rejects values outside the display formatter's honest numeric range.
    if &out[..len] == b"err" {
        return None;
    }
    Some(alloc::string::String::from_utf8_lossy(&out[..len]).into_owned())
}

/// A tap at surface coordinates: hit-test in the active view, then
/// apply the key. Display-band and off-grid taps are ignored (§9).
pub fn tap(x: i32, y: i32) {
    let label = {
        let c = CALC.lock();
        hit(c.sci, x, y)
    };
    if let Some(label) = label {
        press(label);
    }
}

/// Apply one key by label (the tap path and the ktests share this).
pub fn press(label: &str) {
    let mut c = CALC.lock();
    match label {
        "C" => {
            c.len = 0;
            c.just_evaled = false;
        }
        "fx" => c.sci = !c.sci, // the ColorOS-style flip; expression keeps
        "=" => evaluate(&mut c),
        "+/-" => {
            // v1 semantics: toggle a leading minus. On a compound
            // expression that binds to the FIRST term — documented, and
            // the reason the serious calculators parenthesize instead.
            if c.len > 0 && c.expr[0] == b'-' {
                let len = c.len; // the guard derefs as a whole: locals first
                c.expr.copy_within(1..len, 0);
                c.len -= 1;
            } else if c.len < EXPR_CAP {
                let len = c.len;
                c.expr.copy_within(0..len, 1);
                c.expr[0] = b'-';
                c.len += 1;
            }
        }
        "sin" | "cos" | "tan" | "ln" | "log" | "sqrt" => {
            // Function keys WRAP the whole expression: "9" + sin ->
            // "sin(9)". Parentheses stay balanced by construction.
            wrap(&mut c, label);
        }
        "x^2" => wrap_postfix(&mut c, "^2"),
        _ => {
            // Digits, operators, parens, '.', 'pi': append, honoring
            // the just-evaled fresh-start rule.
            if c.just_evaled && is_value_start(label) {
                c.len = 0;
            }
            c.just_evaled = false;
            for &b in label.as_bytes() {
                if c.len < EXPR_CAP {
                    let len = c.len;
                    c.expr[len] = b;
                    c.len += 1;
                }
            }
        }
    }
}

/// Digits, '.', and the constants start a new value after '='.
fn is_value_start(label: &str) -> bool {
    matches!(label, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "." | "pi")
}

/// expr -> "func(expr)" (wraps the running result after '=', too).
fn wrap(c: &mut Calc, func: &str) {
    let mut next = [0u8; EXPR_CAP];
    let fb = func.as_bytes();
    let inner = c.len;
    // func + '(' + inner + ')' must fit; else the key is ignored (§9).
    if fb.len() + 2 + inner > EXPR_CAP {
        return;
    }
    next[..fb.len()].copy_from_slice(fb);
    next[fb.len()] = b'(';
    next[fb.len() + 1..fb.len() + 1 + inner].copy_from_slice(&c.expr[..inner]);
    next[fb.len() + 1 + inner] = b')';
    c.expr = next;
    c.len = fb.len() + 2 + inner;
    c.just_evaled = false;
}

/// expr -> "(expr)^2" for the x^2 key.
fn wrap_postfix(c: &mut Calc, postfix: &str) {
    let pb = postfix.as_bytes();
    let inner = c.len;
    if 2 + inner + pb.len() > EXPR_CAP {
        return;
    }
    let mut next = [0u8; EXPR_CAP];
    next[0] = b'(';
    next[1..1 + inner].copy_from_slice(&c.expr[..inner]);
    next[1 + inner] = b')';
    next[2 + inner..2 + inner + pb.len()].copy_from_slice(pb);
    c.expr = next;
    c.len = 2 + inner + pb.len();
    c.just_evaled = false;
}

/// '=': parse and evaluate; the display becomes the formatted result
/// (or "err"). The just-evaled flag governs the NEXT key.
fn evaluate(c: &mut Calc) {
    let text = core::str::from_utf8(&c.expr[..c.len]).unwrap_or("");
    let result = Parser::new(text).run();
    let mut out = [0u8; DISPLAY_CAP];
    let n = match result {
        Some(v) => fmt_f64(v, &mut out),
        None => {
            out[..3].copy_from_slice(b"err");
            3
        }
    };
    let n = n.min(EXPR_CAP);
    c.expr = [0; EXPR_CAP];
    c.expr[..n].copy_from_slice(&out[..n]);
    c.len = n;
    c.just_evaled = true;
}

// ---------------------------------------------------------------------------
// The evaluator: recursive descent, f64 via the soft-float ABI.
//   expr   := term (('+' | '-') term)*
//   term   := factor (('*' | '/' | '%') factor)*
//   factor := unary ('^' factor)?              (right-associative)
//   unary  := '-' unary | prim
//   prim   := number | '(' expr ')' | 'pi' | func '(' expr ')'
// ---------------------------------------------------------------------------

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Parser {
            s: text.as_bytes(),
            i: 0,
        }
    }

    /// Some(v) only when the WHOLE input parsed to a finite number.
    fn run(&mut self) -> Option<f64> {
        if self.s.is_empty() {
            return None;
        }
        let v = self.expr()?;
        if self.i == self.s.len() && v.is_finite() {
            Some(v)
        } else {
            None
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn eat_str(&mut self, lit: &[u8]) -> bool {
        if self.s[self.i..].starts_with(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        loop {
            if self.eat(b'+') {
                v += self.term()?;
            } else if self.eat(b'-') {
                v -= self.term()?;
            } else {
                return Some(v);
            }
        }
    }

    fn term(&mut self) -> Option<f64> {
        let mut v = self.factor()?;
        loop {
            if self.eat(b'*') {
                v *= self.factor()?;
            } else if self.eat(b'/') {
                v /= self.factor()?;
            } else if self.eat(b'%') {
                let d = self.factor()?;
                if d == 0.0 {
                    return None;
                }
                v -= f_trunc(v / d) * d; // f64 remainder, by hand
            } else {
                return Some(v);
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.eat(b'^') {
            let exp = self.factor()?;
            f_pow(base, exp)
        } else {
            Some(base)
        }
    }

    fn unary(&mut self) -> Option<f64> {
        if self.eat(b'-') {
            Some(-self.unary()?)
        } else {
            self.prim()
        }
    }

    fn prim(&mut self) -> Option<f64> {
        match self.peek()? {
            b'0'..=b'9' | b'.' => self.number(),
            b'(' => {
                self.i += 1;
                let v = self.expr()?;
                if self.eat(b')') {
                    Some(v)
                } else {
                    None
                }
            }
            b'p' => {
                if self.eat_str(b"pi") {
                    Some(PI)
                } else {
                    None
                }
            }
            b's' => {
                // Longest match first: "sqrt" before "sin".
                if self.eat_str(b"sqrt") {
                    self.arg().and_then(f_sqrt)
                } else if self.eat_str(b"sin") {
                    self.arg().map(f_sin)
                } else {
                    None
                }
            }
            b'c' => {
                if self.eat_str(b"cos") {
                    self.arg().map(f_cos)
                } else {
                    None
                }
            }
            b't' => {
                if self.eat_str(b"tan") {
                    self.arg().map(f_tan)
                } else {
                    None
                }
            }
            b'l' => {
                if self.eat_str(b"ln") {
                    self.arg().and_then(f_ln)
                } else if self.eat_str(b"log") {
                    self.arg().and_then(f_log10)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The parenthesized argument of a function call.
    fn arg(&mut self) -> Option<f64> {
        if !self.eat(b'(') {
            return None;
        }
        let v = self.expr()?;
        if self.eat(b')') {
            Some(v)
        } else {
            None
        }
    }

    /// A run of digits and dots — core's dec2flt parser does the rest
    /// (f64 FromStr lives in core, no_std-clean).
    fn number(&mut self) -> Option<f64> {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9') | Some(b'.')) {
            self.i += 1;
        }
        core::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse::<f64>()
            .ok()
    }
}

// ---------------------------------------------------------------------------
// Hand-rolled transcendentals (core has no libm). Range reduction first,
// then a short Taylor/Newton series — ~1e-9 accuracy, plenty for 6
// displayed decimals.
// ---------------------------------------------------------------------------

const PI: f64 = 3.141592653589793;
const TAU: f64 = 6.283185307179586;
const LN2: f64 = 0.6931471805599453;
const LN10: f64 = 2.302585092994046;

/// trunc/round live in std (libm), not in core — so: by hand. The f64->i64
/// `as` cast truncates toward zero and saturates; below 2^52 every f64 is
/// an exact integer, so the round trip is exact in the useful range.
fn f_trunc(x: f64) -> f64 {
    if x.is_nan() || x.is_infinite() || x.abs() >= 9007199254740992.0 {
        x
    } else {
        x as i64 as f64
    }
}

/// Round half away from zero (f64::round's semantics).
fn f_round(x: f64) -> f64 {
    if x < 0.0 {
        f_trunc(x - 0.5)
    } else {
        f_trunc(x + 0.5)
    }
}

fn f_sin(mut x: f64) -> f64 {
    // Reduce to [-pi, pi] — Taylor converges fast there.
    x -= f_round(x / TAU) * TAU;
    let x2 = x * x;
    let mut term = x;
    let mut sum = x;
    let mut n = 1u32;
    for _ in 0..12 {
        term *= -x2 / ((n + 1) * (n + 2)) as f64;
        sum += term;
        n += 2;
    }
    sum
}

fn f_cos(x: f64) -> f64 {
    f_sin(x + PI / 2.0)
}

fn f_tan(x: f64) -> f64 {
    let c = f_cos(x);
    if c == 0.0 {
        f64::NAN
    } else {
        f_sin(x) / c
    }
}

fn f_sqrt(x: f64) -> Option<f64> {
    if x < 0.0 {
        return None;
    }
    if x == 0.0 {
        return Some(0.0);
    }
    // Newton from x/2: converges quadratically for our range.
    let mut g = x / 2.0;
    for _ in 0..40 {
        g = (g + x / g) / 2.0;
    }
    Some(g)
}

fn f_ln(x: f64) -> Option<f64> {
    if x <= 0.0 {
        return None;
    }
    // Reduce x to [0.5, 1]: ln(x) = k*ln2 + ln(x / 2^k).
    let mut r = x;
    let mut k = 0i32;
    while r > 1.0 {
        r /= 2.0;
        k += 1;
    }
    while r < 0.5 {
        r *= 2.0;
        k -= 1;
    }
    // ln(r) = 2*atanh(z), z = (r-1)/(r+1) in [-1/3, 0] — 24 terms are
    // far past 1e-12 there.
    let z = (r - 1.0) / (r + 1.0);
    let z2 = z * z;
    let mut term = z;
    let mut sum = z;
    let mut n = 3u32;
    for _ in 0..24 {
        term *= z2;
        sum += term / n as f64;
        n += 2;
    }
    Some(k as f64 * LN2 + 2.0 * sum)
}

fn f_log10(x: f64) -> Option<f64> {
    f_ln(x).map(|v| v / LN10)
}

/// e^x: reduce x = k*ln2 + r with |r| <= ln2/2, Taylor on r, scale by
/// 2^k by hand.
fn f_exp(x: f64) -> f64 {
    let k = f_round(x / LN2) as i32;
    let r = x - k as f64 * LN2;
    let mut term = 1.0f64;
    let mut sum = 1.0f64;
    for n in 1..20u32 {
        term *= r / n as f64;
        sum += term;
    }
    let mut out = sum;
    if k >= 0 {
        for _ in 0..k {
            out *= 2.0;
        }
    } else {
        for _ in 0..(-k) {
            out /= 2.0;
        }
    }
    out
}

/// b^e: integer exponents (|e| <= 64) get exact repeated multiplication
/// (handles negative bases); anything else goes through e^(e*ln b) and
/// needs a positive base.
fn f_pow(b: f64, e: f64) -> Option<f64> {
    if e == f_trunc(e) && e.abs() <= 64.0 {
        let mut out = 1.0f64;
        let n = e.abs() as u32;
        for _ in 0..n {
            out *= b;
        }
        Some(if e < 0.0 { 1.0 / out } else { out })
    } else if b > 0.0 {
        f_ln(b).map(|lb| f_exp(e * lb))
    } else {
        None
    }
}

/// Format v into `out`: integers print bare; fractions get up to 6
/// decimals (round-half-up at the sixth), trailing zeros trimmed.
/// Non-finite and |v| >= 1e15 print "err" (the display is 64 bytes —
/// honesty over width).
fn fmt_f64(v: f64, out: &mut [u8; DISPLAY_CAP]) -> usize {
    if !v.is_finite() {
        out[..3].copy_from_slice(b"err");
        return 3;
    }
    let neg = v < 0.0;
    let a = if neg { -v } else { v };
    if a >= 1e15 {
        out[..3].copy_from_slice(b"err");
        return 3;
    }
    let scaled = f_round(a * 1e6) as u64; // < 1e21, fits u64
    let int = scaled / 1_000_000;
    let mut frac = scaled % 1_000_000;
    let mut n = 0;
    if neg && scaled > 0 {
        out[n] = b'-';
        n += 1;
    }
    // Integer part (10 u64 digits of scratch are enough under 1e15+1).
    let mut tmp = [0u8; 20];
    let mut t = 0;
    let mut iv = int;
    loop {
        tmp[t] = b'0' + (iv % 10) as u8;
        iv /= 10;
        t += 1;
        if iv == 0 {
            break;
        }
    }
    for i in (0..t).rev() {
        out[n] = tmp[i];
        n += 1;
    }
    if frac > 0 {
        // Trim trailing zeros from the six fixed fraction digits.
        let mut digits = [0u8; 6];
        for i in (0..6).rev() {
            digits[i] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        let mut keep = 6;
        while keep > 0 && digits[keep - 1] == b'0' {
            keep -= 1;
        }
        if keep > 0 {
            out[n] = b'.';
            n += 1;
            for d in digits.iter().take(keep) {
                out[n] = *d;
                n += 1;
            }
        }
    }
    n
}
