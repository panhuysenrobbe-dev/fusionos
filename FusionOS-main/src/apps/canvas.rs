//! Shared native-app canvas records carried over `SYS_TOOL`.
//!
//! Files, Gallery, and Weather keep their state and layout in kernel-side
//! models. Their ring-3 views fetch these bounded records and use only the
//! existing surface/token/text/present UI syscalls. A record is either one
//! semantic-color rectangle or one positioned text run; no app-specific pixel
//! format or hard-coded color crosses the syscall boundary.

use crate::ui::theme::Token;

pub const RECORD_SIZE: usize = 104;
pub const TEXT_CAP: usize = 64;
/// Generous bound for a full fusionFS inode list plus navigation and cards.
pub const MAX_OPS: u64 = 128;

/// Product font roles encoded in bytes 16..20 of a text record. Existing raw
/// classes remain valid; these additive classes make native call sites
/// self-describing without changing the ring-3 record layout.
pub const DISPLAY_SIZE: u8 = crate::ui::font_ui::RAW_DISPLAY;
pub const BODY_SIZE: u8 = crate::ui::font_ui::RAW_BODY;
pub const TAB_LABEL_SIZE: u8 = crate::ui::font_ui::RAW_TAB_LABEL;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextRun {
    pub x: i32,
    pub y: i32,
    pub size: u8,
    pub token: Token,
    pub bytes: [u8; TEXT_CAP],
    pub len: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RectRun {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub token: Token,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanvasOp {
    Text(TextRun),
    Rect(RectRun),
}

/// Sanitize arbitrary UTF-8 bytes to the printable-ASCII draw-text ABI.
pub fn text_bytes(source: &str) -> ([u8; TEXT_CAP], usize) {
    let mut out = [0; TEXT_CAP];
    let take = source.len().min(TEXT_CAP);
    for (index, byte) in source.as_bytes()[..take].iter().copied().enumerate() {
        out[index] = if (0x20..=0x7e).contains(&byte) {
            byte
        } else {
            b'?'
        };
    }
    (out, take)
}

pub fn text(x: i32, y: i32, size: u8, token: Token, source: &str) -> CanvasOp {
    let (bytes, len) = text_bytes(source);
    CanvasOp::Text(TextRun {
        x,
        y,
        size,
        token,
        bytes,
        len,
    })
}

pub const fn rect(x: i32, y: i32, w: u32, h: u32, token: Token) -> CanvasOp {
    CanvasOp::Rect(RectRun { x, y, w, h, token })
}

/// Clip a model-supplied operation to the caller's surface before it crosses
/// into ring 3. Text remains positioned text because SYS_UI_DRAW_TEXT already
/// clips glyphs. Rectangles become non-negative, in-bounds runs; an off-screen
/// rectangle has zero area and the view skips it without ending the frame.
pub fn clipped(op: CanvasOp, width: i32, height: i32) -> CanvasOp {
    let CanvasOp::Rect(run) = op else {
        return op;
    };
    let width = width.max(0) as i64;
    let height = height.max(0) as i64;
    let left = (run.x as i64).clamp(0, width);
    let top = (run.y as i64).clamp(0, height);
    let right = (run.x as i64 + run.w as i64).clamp(0, width);
    let bottom = (run.y as i64 + run.h as i64).clamp(0, height);
    CanvasOp::Rect(RectRun {
        x: left as i32,
        y: top as i32,
        w: right.saturating_sub(left) as u32,
        h: bottom.saturating_sub(top) as u32,
        token: run.token,
    })
}

/// Encode the stable userspace record. The return value is the operation kind:
/// 1 = text, 2 = rectangle. Zero is reserved by the syscall for end-of-frame.
///
/// Layout (all integers little-endian):
/// - 0: kind u64
/// - 8: x i32; 12: y i32
/// - 16: width u32 for Rect, font size u32 for Text
/// - 20: height u32 for Rect, zero for Text
/// - 24: semantic Token u32
/// - 32: text length u64; 40: text bytes[64]
pub fn encode(op: CanvasOp, out: &mut [u8; RECORD_SIZE]) -> u64 {
    out.fill(0);
    match op {
        CanvasOp::Text(run) => {
            out[0..8].copy_from_slice(&1u64.to_le_bytes());
            out[8..12].copy_from_slice(&run.x.to_le_bytes());
            out[12..16].copy_from_slice(&run.y.to_le_bytes());
            out[16..20].copy_from_slice(&(run.size as u32).to_le_bytes());
            out[24..28].copy_from_slice(&(run.token as u32).to_le_bytes());
            out[32..40].copy_from_slice(&(run.len as u64).to_le_bytes());
            out[40..40 + run.len].copy_from_slice(&run.bytes[..run.len]);
            1
        }
        CanvasOp::Rect(run) => {
            out[0..8].copy_from_slice(&2u64.to_le_bytes());
            out[8..12].copy_from_slice(&run.x.to_le_bytes());
            out[12..16].copy_from_slice(&run.y.to_le_bytes());
            out[16..20].copy_from_slice(&run.w.to_le_bytes());
            out[20..24].copy_from_slice(&run.h.to_le_bytes());
            out[24..28].copy_from_slice(&(run.token as u32).to_le_bytes());
            2
        }
    }
}
