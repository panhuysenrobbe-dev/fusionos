//! W4A8 GEMV driver for the Fusion chip NPU (`fx_npx2`, generation 2+).
//!
//! Only the pure maths in [`gemv_w4a8_core`] runs today. Every real register
//! access needs `core::ptr::write_volatile` inside `unsafe`, and this driver
//! adds no unsafe code: the register plumbing is [`hw_write_ctrl`], a stub that
//! reports [`NpuError::NoHardware`].

use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Register / memory map and bitfields.
//
// Every constant below is UNVERIFIED: this repo contains no datasheet, header
// or memory-map document for the part. The values are transcribed from the RTL
// models `rtl/fx_npx2.v` (register window) and `rtl/fx_soc.v` (address decode),
// which are simulations, not silicon.
// ---------------------------------------------------------------------------

pub const NPU_BASE: usize = 0x6000_0000; // UNVERIFIED: 64 MB NPU memory window
pub const NPU_BYTES: usize = 64 * 1024 * 1024; // UNVERIFIED: window size
pub const GEMV_BASE: usize = 0x1000_5000; // UNVERIFIED: GEMV register block base

pub const REG_CTRL: usize = 0x00; // UNVERIFIED
pub const REG_STATUS: usize = 0x04; // UNVERIFIED
pub const REG_W_ADDR: usize = 0x08; // UNVERIFIED
pub const REG_W_STRIDE: usize = 0x0C; // UNVERIFIED
pub const REG_X_ADDR: usize = 0x10; // UNVERIFIED
pub const REG_Y_ADDR: usize = 0x14; // UNVERIFIED
pub const REG_B_ADDR: usize = 0x18; // UNVERIFIED
pub const REG_M: usize = 0x1C; // UNVERIFIED
pub const REG_N: usize = 0x20; // UNVERIFIED
pub const REG_FLAGS: usize = 0x24; // UNVERIFIED

pub const CTRL_START: u32 = 1 << 0; // UNVERIFIED: bit0 start
pub const CTRL_PIM: u32 = 1 << 1; // UNVERIFIED: bit1 PIM
pub const CTRL_PIM_RUN: u32 = CTRL_START | CTRL_PIM; // UNVERIFIED: == 3, written before a PIM run
pub const CTRL_IDLE: u32 = 0; // UNVERIFIED: leaves PIM mode

pub const STATUS_BUSY: u32 = 1 << 0; // UNVERIFIED
pub const STATUS_DONE: u32 = 1 << 1; // UNVERIFIED
pub const STATUS_ERROR: u32 = 1 << 2; // UNVERIFIED
pub const STATUS_PIM_AVAILABLE: u32 = 1 << 3; // UNVERIFIED

pub const FLAGS_OUT_8BIT: u32 = 1 << 8; // UNVERIFIED
pub const FLAGS_INT4_WEIGHTS: u32 = 1 << 12; // UNVERIFIED: gen-2 only

pub const W4_LOW_NIBBLE: u8 = 0x0F; // UNVERIFIED: 4-bit weight field
pub const W4_HIGH_SHIFT: u32 = 4; // UNVERIFIED: second weight lives in the high nibble
pub const W4_SIGN_BIT: u8 = 0x08; // UNVERIFIED: two's-complement sign of a nibble
pub const W4_MODULUS: i32 = 16; // UNVERIFIED: nibble range

pub const ACT_MIN: i32 = -128; // UNVERIFIED: 8-bit signed activations
pub const ACT_MAX: i32 = 127; // UNVERIFIED

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpuError {
    /// No NPU is reachable: not a riscv64 build, or no confirmed register path.
    NoHardware,
    /// Weight/activation buffer length does not match `rows` x `cols`.
    ShapeMismatch,
    /// Output allocation failed.
    OutOfMemory,
}

fn dequantize_w4(nibble: u8) -> i32 {
    // Sign-extend 4 bits: 0..=7 stay, 8..=15 map to -8..=-1. The nibble is
    // already the integer weight - there is no per-channel scale in W4A8.
    let value = (nibble & W4_LOW_NIBBLE) as i32;
    if nibble & W4_SIGN_BIT != 0 {
        value - W4_MODULUS
    } else {
        value
    }
}

fn mac(acc: i32, weight: i32, activation: i32) -> i32 {
    // Saturating so an accumulated row can never panic on overflow.
    acc.saturating_add(weight.saturating_mul(activation))
}

/// Weights are packed two per byte, low nibble first, row by row. An odd
/// `rows * cols` leaves the high nibble of the last byte unused, so a length of
/// `rows * cols / 2` (even) or `rows * cols / 2 + 1` (odd) is accepted.
fn validate(
    weights_w4: &[u8],
    activations: &[i8],
    rows: usize,
    cols: usize,
) -> Result<(), NpuError> {
    if rows == 0 || cols == 0 {
        return Err(NpuError::ShapeMismatch);
    }
    let weights = rows.checked_mul(cols).ok_or(NpuError::ShapeMismatch)?;
    let packed = weights / 2 + weights % 2;
    if weights_w4.len() != packed || activations.len() != cols {
        return Err(NpuError::ShapeMismatch);
    }
    Ok(())
}

/// Unpacks 4-bit weights, dequantises them, and runs the W4A8 integer dot
/// product into an i32 accumulator. Pure: no MMIO, no unsafe, no panics.
pub fn gemv_w4a8_core(
    weights_w4: &[u8],
    activations: &[i8],
    rows: usize,
    cols: usize,
) -> Result<Vec<i32>, NpuError> {
    validate(weights_w4, activations, rows, cols)?;
    let mut out: Vec<i32> = Vec::new();
    out.try_reserve_exact(rows)
        .map_err(|_| NpuError::OutOfMemory)?;
    for r in 0..rows {
        let base = r * cols; // cannot overflow: validate checked rows * cols
        let mut acc: i32 = 0;
        for c in 0..cols {
            let idx = base + c;
            let byte = match weights_w4.get(idx / 2) {
                Some(b) => *b,
                None => return Err(NpuError::ShapeMismatch),
            };
            let nibble = if idx % 2 == 0 {
                byte & W4_LOW_NIBBLE
            } else {
                (byte >> W4_HIGH_SHIFT) & W4_LOW_NIBBLE
            };
            let a = match activations.get(c) {
                Some(v) => *v as i32,
                None => return Err(NpuError::ShapeMismatch),
            };
            acc = mac(acc, dequantize_w4(nibble), a);
        }
        out.push(acc);
    }
    Ok(out)
}

/// Writes the GEMV `CTRL` register.
///
/// UNVERIFIED and unimplemented: the write is `write_volatile` on
/// `GEMV_BASE + REG_CTRL`, i.e. `unsafe`, and this driver adds no unsafe code.
/// Once `src/arch/riscv64` exposes a safe MMIO helper, call it from here.
fn hw_write_ctrl(_value: u32) -> Result<(), NpuError> {
    Err(NpuError::NoHardware)
}

/// Takes the engine out of PIM mode by writing `CTRL = 0`.
pub fn npu_reset() -> Result<(), NpuError> {
    hw_write_ctrl(CTRL_IDLE)
}

/// Holds PIM mode for one run. Dropping it writes `CTRL = 0`, so an early
/// return can never leave the engine in PIM mode: drop-to-MMIO is the reset path.
struct PimSession;

impl PimSession {
    fn enter() -> Result<Self, NpuError> {
        hw_write_ctrl(CTRL_PIM_RUN)?;
        Ok(PimSession)
    }
}

impl Drop for PimSession {
    fn drop(&mut self) {
        let _ = npu_reset();
    }
}

fn run_hw(
    _weights_w4: &[u8],
    _activations: &[i8],
    _rows: usize,
    _cols: usize,
) -> Result<Vec<i32>, NpuError> {
    // TODO(hw): with a safe MMIO helper in place, write W/X/Y/B/M/N/FLAGS here,
    // start the engine and poll STATUS_DONE. Until then this guard is the whole
    // hardware path: it asks for PIM mode, fails, and drops back to CTRL = 0.
    let _pim = PimSession::enter()?;
    Err(NpuError::NoHardware)
}

/// Runs a W4A8 GEMV on the NPU, configuring PIM mode (`CTRL = 3`) first.
/// Without confirmed hardware access this returns [`NpuError::NoHardware`]
/// without touching memory.
pub fn npu_gemv(
    weights_w4: &[u8],
    activations: &[i8],
    rows: usize,
    cols: usize,
) -> Result<Vec<i32>, NpuError> {
    validate(weights_w4, activations, rows, cols)?;
    run_hw(weights_w4, activations, rows, cols)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn ctrl_pim_value_is_three() {
        assert_eq!(CTRL_PIM_RUN, 3);
    }

    #[test]
    fn dequantize_covers_all_nibbles() {
        let expected: [i32; 16] = [0, 1, 2, 3, 4, 5, 6, 7, -8, -7, -6, -5, -4, -3, -2, -1];
        for (nibble, want) in expected.iter().enumerate() {
            assert_eq!(dequantize_w4(nibble as u8), *want);
        }
    }

    #[test]
    fn gemv_signed_weights_odd_cols() {
        // rows = 2, cols = 3 -> 6 nibbles, so the last byte's high nibble is unused.
        // Row 0 weights = [1, -2, 3], row 1 weights = [-8, 7, 0].
        // Packed: 0xE1 (low 1, high -2=0xE), 0x83 (low 3, high -8=0x8), 0x07 (low 7).
        // Activations = [2, -3, 5].
        // Row 0 = 1*2 + (-2)*(-3) + 3*5 = 2 + 6 + 15 = 23.
        // Row 1 = (-8)*2 + 7*(-3) + 0*5 = -16 - 21 + 0 = -37.
        let weights = [0xE1u8, 0x83, 0x07];
        let acts = [2i8, -3, 5];
        assert_eq!(gemv_w4a8_core(&weights, &acts, 2, 3), Ok(vec![23, -37]));
    }

    #[test]
    fn gemv_accumulates_over_a_full_row() {
        // rows = 1, cols = 8, weights = [-8, 7] repeated -> every byte is 0x78.
        // Activations = [127, -128] repeated.
        // Each pair = -8*127 + 7*(-128) = -1016 - 896 = -1912; four pairs = -7648.
        let weights = [0x78u8; 4];
        let acts = [127i8, -128, 127, -128, 127, -128, 127, -128];
        assert_eq!(gemv_w4a8_core(&weights, &acts, 1, 8), Ok(vec![-7648]));
    }

    #[test]
    fn mac_saturates_instead_of_overflowing() {
        // The largest single W4A8 term is 8 * 128 = 1024, so a real matrix needs
        // more than two million columns to reach i32::MAX; the saturating MAC is
        // what keeps a debug build from panicking on the way there.
        assert_eq!(mac(i32::MAX, 8, 128), i32::MAX);
        assert_eq!(mac(i32::MIN, 8, -128), i32::MIN);
        assert_eq!(mac(-1016, 7, -128), -1912);
    }

    #[test]
    fn malformed_shapes_are_rejected() {
        let weights = [0u8; 3];
        let acts = [1i8, 2, 3, 4, 5, 6];
        assert_eq!(gemv_w4a8_core(&weights, &acts[..3], 2, 3), Ok(vec![0, 0]));
        assert_eq!(
            gemv_w4a8_core(&[0u8; 2], &acts[..3], 2, 3),
            Err(NpuError::ShapeMismatch)
        );
        assert_eq!(
            gemv_w4a8_core(&weights, &acts[..2], 2, 3),
            Err(NpuError::ShapeMismatch)
        );
        assert_eq!(
            gemv_w4a8_core(&weights, &acts[..3], 0, 3),
            Err(NpuError::ShapeMismatch)
        );
        assert_eq!(
            gemv_w4a8_core(&[], &[], usize::MAX, 2),
            Err(NpuError::ShapeMismatch)
        );
    }

    #[test]
    fn hardware_path_reports_no_hardware() {
        let weights = [0x00u8; 1];
        let acts = [1i8, 1];
        assert_eq!(npu_gemv(&weights, &acts, 1, 2), Err(NpuError::NoHardware));
        assert_eq!(npu_reset(), Err(NpuError::NoHardware));
    }
}