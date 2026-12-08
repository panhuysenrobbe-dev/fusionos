//! Mock V4L2-style camera driver for FusionOS.
//!
//! The sensor is a mock backed by the RISC-V RAM window at [`CAM_BASE`]
//! (`0x5000_0000`). Only the deterministic frame generator [`fill_mock_frame`]
//! runs today: every real window access would be a volatile load inside
//! `unsafe`, and this driver adds no unsafe code.
//!
//! ## Frame layout
//!
//! * Resolution: [`WIDTH`] x [`HEIGHT`] = 1080 x 2340 pixels.
//! * Pixel format: ARGB8888, one pixel per `u32` word, `0xAARRGGBB`
//!   ([`V4L2_PIX_FMT_ARGB32`], fourcc `'B','A','2','4'`).
//! * Bytes per pixel: 4 ([`BYTES_PER_PIXEL`]).
//! * Stride: 1080 * 4 = 4320 bytes ([`STRIDE`]) - there is no row padding.
//! * Total: 4320 * 2340 = 10_108_800 bytes ([`FRAME_BYTES`]) = 2_527_200 pixels
//!   ([`FRAME_WORDS`]). One frame is one contiguous block with no header and no
//!   trailing metadata, so the window at `0x5000_0000` holds exactly one frame.

/// UNVERIFIED: mock V4L2 capture window in RISC-V RAM (one whole frame).
pub const CAM_BASE: usize = 0x5000_0000;

pub const WIDTH: usize = 1080;
pub const HEIGHT: usize = 2340;
pub const BYTES_PER_PIXEL: usize = 4;
/// 4320 bytes: 1080 pixels * 4 bytes, no padding.
pub const STRIDE: usize = WIDTH * BYTES_PER_PIXEL;
/// 2_527_200 pixels.
pub const FRAME_WORDS: usize = WIDTH * HEIGHT;
/// 10_108_800 bytes.
pub const FRAME_BYTES: usize = STRIDE * HEIGHT;

/// Packed `v4l2_fourcc('B','A','2','4')`, the `V4L2_PIX_FMT_ARGB32` value.
pub const V4L2_PIX_FMT_ARGB32: u32 = 0x3432_4142;

/// 16.16 fixed point one. This file uses no floating point and no libm.
pub const ONE: i64 = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameFormat {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub fourcc: u32,
    pub size_bytes: u32,
}

/// What `VIDIOC_G_FMT` returns: the only format this sensor produces.
pub const FORMAT: FrameFormat = FrameFormat {
    width: WIDTH as u32,
    height: HEIGHT as u32,
    stride: STRIDE as u32,
    fourcc: V4L2_PIX_FMT_ARGB32,
    size_bytes: FRAME_BYTES as u32,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraError {
    /// The device was closed (`VIDIOC_STREAMON` after `close`).
    NotOpen,
    /// `capture_frame` was called without `stream_on`.
    NotStreaming,
    /// The caller's buffer holds fewer than [`FRAME_WORDS`] pixels.
    BufferTooSmall,
    /// No camera is reachable: no confirmed register/RAM path.
    NoHardware,
}

/// One mock sensor pixel in ARGB8888, from a fixed-point gradient.
///
/// 