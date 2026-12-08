//! Foundation units for the FusionOS UI.
//! 
//! Based on Spec [0]:
//! Display: 1080x2340 px.
//! Scale: 3.0.
//! Logical Canvas: 360x780 pt.
//! Hairline: 1 pt -> 1 px.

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

/// Returns the physical pixel size of a 1pt hairline.
#[inline]
pub fn hairline_px() -> i32 {
    1
}