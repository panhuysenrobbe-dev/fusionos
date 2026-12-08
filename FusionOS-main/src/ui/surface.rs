//! Mutable view over a 32-bpp framebuffer slice.
//!
//! `new` validates the geometry once; callers then index `buf` directly at
//! `y * stride + x`.

pub struct SurfaceMut<'a> {
    pub width: u32,
    pub height: u32,
    /// Pixels per scanline (never less than `width`).
    pub stride: u32,
    pub buf: &'a mut [u32],
}

impl<'a> SurfaceMut<'a> {
    pub fn new(width: u32, height: u32, stride: u32, buf: &'a mut [u32]) -> Option<Self> {
        if width == 0 || height == 0 || stride < width {
            return None;
        }
        let needed = (stride as usize).checked_mul(height as usize)?;
        if buf.len() < needed {
            return None;
        }
        Some(Self { width, height, stride, buf })
    }
}