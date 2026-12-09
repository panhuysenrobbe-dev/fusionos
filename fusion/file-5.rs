//! Rounded-shape coverage masks.
//!
//! INTERIM: circular corners with analytic coverage. Spec [4] requires one
//! xi = 0.6 continuous-curvature squircle; this file is the single place to
//! change when that rasteriser lands. Every rounded shape on screen is drawn
//! through `fill_rounded` / `stroke_rounded`.

use super::surface::SurfaceMut;
use super::theme;

/// Axis-aligned rectangle in device pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

fn isqrt(n: u64) -> u64 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Signed distance from the centre of pixel (x, y) to the rounded rect, in
/// half-pixel units (negative inside).
fn distance(rect: Rect, radius: i32, x: i32, y: i32) -> i64 {
    let (l, t) = (2 * rect.x as i64, 2 * rect.y as i64);
    let (r, b) = (2 * rect.right() as i64, 2 * rect.bottom() as i64);
    let rad = 2 * radius as i64;
    let cx = 2 * x as i64 + 1;
    let cy = 2 * y as i64 + 1;
    let qx = (2 * cx - (l + r)).abs() - ((r - l) - rad);
    let qy = (2 * cy - (t + b)).abs() - ((b - t) - rad);
    let ox = qx.max(0) as u64;
    let oy = qy.max(0) as u64;
    isqrt(ox * ox + oy * oy) as i64 + qx.max(qy).min(0) - rad
}

/// Analytic coverage (0..=255) of pixel (x, y) by `rect` with corner `radius`.
pub fn rounded_coverage(rect: Rect, radius: i32, x: i32, y: i32) -> u8 {
    if rect.w <= 0 || rect.h <= 0 {
        return 0;
    }
    let radius = radius.clamp(0, rect.w.min(rect.h) / 2);
    let d = distance(rect, radius, x, y);
    (((1 - d).clamp(0, 2) * 255 + 1) / 2) as u8
}

/// Filled rounded rect, composited in linear light. `color` is 0xAARRGGBB.
pub fn fill_rounded(target: &mut SurfaceMut, rect: Rect, radius: i32, color: u32) {
    let alpha = (color >> 24) as u32;
    if alpha == 0 {
        return;
    }
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = rect.right().min(target.width as i32);
    let y1 = rect.bottom().min(target.height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let coverage = rounded_coverage(rect, radius, x, y) as u32;
            if coverage == 0 {
                continue;
            }
            if let Some(background) = target.get_pixel(x, y) {
                let a = (alpha * coverage / 255) as u8;
                target.put_pixel(x, y, theme::blend_linear(background, color, a) | 0xFF00_0000);
            }
        }
    }
}

fn lerp_argb(a: u32, b: u32, t: u32, span: u32) -> u32 {
    let mix = |shift: u32| {
        let from = ((a >> shift) & 0xff) as i32;
        let to = ((b >> shift) & 0xff) as i32;
        (from + (to - from) * t as i32 / span as i32) as u32
    };
    (mix(24) << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// Ring of `thickness` px just inside `rect`, its colour lerping from `start`
/// (top-left) to `end` (bottom-right) along the diagonal — the spec [3]
/// specular edge.
pub fn stroke_rounded(
    target: &mut SurfaceMut,
    rect: Rect,
    radius: i32,
    thickness: i32,
    start: u32,
    end: u32,
) {
    let inner = Rect::new(
        rect.x + thickness,
        rect.y + thickness,
        rect.w - 2 * thickness,
        rect.h - 2 * thickness,
    );
    let inner_radius = (radius - thickness).max(0);
    let span = (rect.w + rect.h).max(1);
    for y in rect.y.max(0)..rect.bottom().min(target.height as i32) {
        for x in rect.x.max(0)..rect.right().min(target.width as i32) {
            let outer = rounded_coverage(rect, radius, x, y) as i32;
            let inside = rounded_coverage(inner, inner_radius, x, y) as i32;
            let ring = (outer - inside).clamp(0, 255) as u32;
            if ring == 0 {
                continue;
            }
            let t = ((x - rect.x) + (y - rect.y)).clamp(0, span) as u32;
            let color = lerp_argb(start, end, t, span as u32);
            if let Some(background) = target.get_pixel(x, y) {
                let a = ((color >> 24) * ring / 255) as u8;
                target.put_pixel(x, y, theme::blend_linear(background, color, a) | 0xFF00_0000);
            }
        }
    }
}