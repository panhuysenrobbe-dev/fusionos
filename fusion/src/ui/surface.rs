//! Drawing surface (Part 6.2 foundation; the compositor builds on it in
//! 6.4): a clipped, bounds-checked 32-bit pixel target.
//!
//! Two flavors:
//!   * `SurfaceMut<'a>` — a borrowed view over any u32 buffer (a heap
//!     allocation now, the raw framebuffer MMIO window in 6.4). All
//!     drawing primitives take this, so the same code renders to a test
//!     buffer, an app's window surface, or the backbuffer unchanged.
//!   * `Surface` — an owning heap buffer, for tests and off-screen work
//!     (thumbnails in 6.4). Allocation happens at CREATION, never on the
//!     draw path (§8: 0 allocations per frame — the primitives below are
//!     all allocation-free by construction).
//!
//! Pixels are 0x00RRGGBB, matching theme::color and the framebuffer's
//! 32-bit mode. Every write is clipped: out-of-bounds coordinates are
//! dropped, never wrapped (§9 — a buggy caller must not corrupt memory).

use alloc::vec;
use alloc::vec::Vec;

/// A mutable view over a pixel buffer. `stride` is in PIXELS (not bytes)
/// and may exceed `width` (framebuffer pitch, sub-rectangles of a larger
/// surface in 6.4).
pub struct SurfaceMut<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub buf: &'a mut [u32],
}

impl<'a> SurfaceMut<'a> {
    /// None when the buffer cannot hold stride*(height-1)+width pixels —
    /// the caller's contract violation must not become an OOB write (§9).
    pub fn new(width: u32, height: u32, stride: u32, buf: &'a mut [u32]) -> Option<Self> {
        if width > stride {
            return None;
        }
        let need = if height == 0 {
            0
        } else {
            (stride as usize) * (height as usize - 1) + width as usize
        };
        if buf.len() < need {
            return None;
        }
        Some(SurfaceMut { width, height, stride, buf })
    }

    /// Set one pixel; out-of-bounds coordinates are dropped (clipped).
    #[inline]
    pub fn put_pixel(&mut self, x: i32, y: i32, color: u32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        self.buf[y as usize * self.stride as usize + x as usize] = color;
    }

    /// Read one pixel; None when out of bounds (tests use this to prove
    /// rendered output pixel-by-pixel against the font tables).
    #[inline]
    pub fn get_pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        Some(self.buf[y as usize * self.stride as usize + x as usize])
    }

    /// Filled rectangle, clipped to the surface. The first drawing
    /// primitive of the §7 set; stroke/rounded/line/blit land with the
    /// compositor that needs them.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: u32) {
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        // Saturating end coordinates: a rect may extend past the surface.
        let x1 = (x.max(0) as u32).saturating_add(w).min(self.width);
        let y1 = (y.max(0) as u32).saturating_add(h).min(self.height);
        for row in y0..y1 {
            let base = row as usize * self.stride as usize;
            for px in x0..x1 {
                self.buf[base + px as usize] = color;
            }
        }
    }
}

/// An owning, heap-allocated surface (stride == width). Used by tests
/// now; by thumbnails and the compositor backbuffer in 6.4.
pub struct Surface {
    width: u32,
    height: u32,
    buf: Vec<u32>,
}

impl Surface {
    /// Zeroed (transparent black) w*h surface.
    pub fn new(width: u32, height: u32) -> Self {
        Surface {
            width,
            height,
            buf: vec![0u32; (width as usize) * (height as usize)],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Borrow the whole buffer as a drawing target.
    pub fn as_mut(&mut self) -> SurfaceMut<'_> {
        SurfaceMut {
            width: self.width,
            height: self.height,
            stride: self.width,
            buf: &mut self.buf,
        }
    }

    /// Test/read-back access without a mutable borrow.
    pub fn get(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        Some(self.buf[y as usize * self.width as usize + x as usize])
    }

    /// Raw read access for blitters (compositor).
    pub fn pixels(&self) -> &[u32] {
        &self.buf
    }

    /// Allocated size in bytes — the compositor's budget unit.
    pub fn byte_len(&self) -> usize {
        self.buf.len() * 4
    }
}
