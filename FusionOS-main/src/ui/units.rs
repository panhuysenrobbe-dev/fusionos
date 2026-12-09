//! Foundation units for the FusionOS UI (spec [0]).
//!
//! Display 1080x2340 px, SCALE 3.0, logical canvas 360x780 pt.
//! A 1 pt hairline snaps to exactly 1 device pixel.

pub const SCALE: i32 = 3;
pub const DISPLAY_W: i32 = 1080;
pub const DISPLAY_H: i32 = 2340;
pub const LOGICAL_W: i32 = 360;
pub const LOGICAL_H: i32 = 780;

/// Converts points to device pixels.
#[inline]
pub fn pt_to_px(pt: i32) -> i32 {
    pt * SCALE
}

/// Physical pixel size of a hairline.
#[inline]
pub fn hairline_px() -> i32 {
    1
}