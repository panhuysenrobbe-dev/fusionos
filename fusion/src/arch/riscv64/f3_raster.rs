use crate::font8x8::FONT8X8;
use crate::maps::RasterTarget;
use core::ptr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RasterError {
    NullFramebuffer,
    InvalidGeometry,
}

pub struct Canvas {
    base: *mut u32,
    width: i32,
    height: i32,
    stride: i32,
}

impl Canvas {
    pub unsafe fn new(
        base: usize,
        width: usize,
        height: usize,
        stride_bytes: usize,
    ) -> Result<Self, RasterError> {
        if base == 0 || width == 0 || height == 0 {
            return Err(RasterError::NullFramebuffer);
        }
        if width > i32::MAX as usize || height > i32::MAX as usize {
            return Err(RasterError::InvalidGeometry);
        }
        if stride_bytes < 4 || stride_bytes % 4 != 0 {
            return Err(RasterError::InvalidGeometry);
        }
        let stride = stride_bytes / 4;
        if stride < width || stride > i32::MAX as usize {
            return Err(RasterError::InvalidGeometry);
        }
        Ok(Self {
            base: base as *mut u32,
            width: width as i32,
            height: height as i32,
            stride: stride as i32,
        })
    }

    fn put_pixel(&mut self, x: i32, y: i32, color: u32, alpha: u8) {
        if alpha == 0 || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let offset = (i64::from(y) * i64::from(self.stride) + i64::from(x)) as usize;
        let color = color | 0xFF00_0000;
        unsafe {
            let pixel = self.base.add(offset);
            if alpha == u8::MAX {
                ptr::write_volatile(pixel, color);
            } else {
                let background = ptr::read_volatile(pixel);
                ptr::write_volatile(pixel, blend(background, color, alpha));
            }
        }
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, alpha: u8) {
        if alpha == 0 || w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let mut py = y0;
        while py < y1 {
            let mut px = x0;
            while px < x1 {
                self.put_pixel(px, py, color, alpha);
                px = px.saturating_add(1);
            }
            py = py.saturating_add(1);
        }
    }

    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, thickness: i32, alpha: u8) {
        let thickness = thickness.max(1);
        let radius = (thickness - 1) / 2;
        let mut x = i64::from(x0);
        let mut y = i64::from(y0);
        let end_x = i64::from(x1);
        let end_y = i64::from(y1);
        let dx = abs_i64(end_x - x);
        let dy = -abs_i64(end_y - y);
        let sx = if x < end_x { 1i64 } else { -1i64 };
        let sy = if y < end_y { 1i64 } else { -1i64 };
        let mut error = dx.saturating_add(dy);
        loop {
            self.fill_rect(x as i32 - radius, y as i32 - radius, thickness, thickness, color, alpha);
            if x == end_x && y == end_y {
                break;
            }
            let twice = error.saturating_mul(2);
            if twice >= dy {
                error = error.saturating_add(dy);
                x = x.saturating_add(sx);
            }
            if twice <= dx {
                error = error.saturating_add(dx);
                y = y.saturating_add(sy);
            }
        }
    }

    fn triangle(
        &mut self,
        p0: (i32, i32),
        p1: (i32, i32),
        p2: (i32, i32),
        color: u32,
        alpha: u8,
    ) {
        if alpha == 0 {
            return;
        }
        let y0 = min3(p0.1, p1.1, p2.1).max(0);
        let y1 = max3(p0.1, p1.1, p2.1).min(self.height - 1);
        if y0 > y1 {
            return;
        }
        let mut py = y0;
        while py <= y1 {
            let scan = i64::from(py) * 2 + 1;
            let mut xs = [0i32; 3];
            let mut count = 0usize;
            add_intersection(p0, p1, scan, &mut xs, &mut count);
            add_intersection(p1, p2, scan, &mut xs, &mut count);
            add_intersection(p2, p0, scan, &mut xs, &mut count);
            if count >= 2 {
                sort3(&mut xs, count);
                let start = match xs.get(0) {
                    Some(&value) => value.max(0),
                    None => continue,
                };
                let end = match xs.get(1) {
                    Some(&value) => value.min(self.width - 1),
                    None => continue,
                };
                let mut px = start;
                while px <= end {
                    self.put_pixel(px, py, color, alpha);
                    px = px.saturating_add(1);
                }
            }
            py = py.saturating_add(1);
        }
    }

    fn circle(&mut self, cx: i32, cy: i32, r: i32, color: u32, alpha: u8) {
        let radius = i64::from(r.max(0).min(4096));
        let center_x = i64::from(cx);
        let center_y = i64::from(cy);
        let start = -radius;
        let end = radius;
        let mut oy = start;
        while oy <= end {
            let mut ox = start;
            while ox <= end {
                if ox * ox + oy * oy <= radius * radius {
                    self.put_pixel((center_x + ox) as i32, (center_y + oy) as i32, color, alpha);
                }
                ox = ox.saturating_add(1);
            }
            oy = oy.saturating_add(1);
        }
    }

    fn text(&mut self, x: i32, y: i32, scale: i32, color: u32, label: &str) {
        if scale <= 0 {
            return;
        }
        let mut cursor_x = x;
        for byte in label.bytes() {
            if cursor_x >= self.width {
                break;
            }
            let shifted = byte.wrapping_sub(0x20) as usize;
            let index = if shifted < FONT8X8.len() {
                shifted
            } else if 31 < FONT8X8.len() {
                31
            } else {
                0
            };
            let glyph = match FONT8X8.get(index) {
                Some(value) => value,
                None => {
                    cursor_x = cursor_x.saturating_add(8 * scale);
                    continue;
                }
            };
            let mut row = 0usize;
            while row < 8 {
                let bits = match glyph.get(row) {
                    Some(&value) => value,
                    None => 0,
                };
                let mut col = 0usize;
                while col < 8 {
                    if bits & (0x80 >> col) != 0 {
                        let px = cursor_x.saturating_add(col as i32 * scale);
                        let py = y.saturating_add(row as i32 * scale);
                        self.fill_rect(px, py, scale, scale, color, 255);
                    }
                    col = col.saturating_add(1);
                }
                row = row.saturating_add(1);
            }
            cursor_x = cursor_x.saturating_add(8 * scale);
        }
    }
}

impl RasterTarget for Canvas {
    fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, alpha: u8) {
        Canvas::fill_rect(self, x, y, w, h, color, alpha)
    }

    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, thickness: i32, alpha: u8) {
        Canvas::line(self, x0, y0, x1, y1, color, thickness, alpha)
    }

    fn triangle(&mut self, p0: (i32, i32), p1: (i32, i32), p2: (i32, i32), color: u32, alpha: u8) {
        Canvas::triangle(self, p0, p1, p2, color, alpha)
    }

    fn circle(&mut self, cx: i32, cy: i32, r: i32, color: u32, alpha: u8) {
        Canvas::circle(self, cx, cy, r, color, alpha)
    }

    fn text(&mut self, x: i32, y: i32, scale: i32, color: u32, label: &str) {
        Canvas::text(self, x, y, scale, color, label)
    }
}

fn blend(bg: u32, fg: u32, alpha: u8) -> u32 {
    let a = u32::from(alpha);
    let inverse = 255 - a;
    let channel = |shift: u32| {
        let b = (bg >> shift) & 0xFF;
        let f = (fg >> shift) & 0xFF;
        ((f * a + b * inverse + 127) / 255) << shift
    };
    0xFF00_0000 | channel(16) | channel(8) | channel(0)
}

fn abs_i64(value: i64) -> i64 {
    if value < 0 { value.saturating_neg() } else { value }
}

fn min3(a: i32, b: i32, c: i32) -> i32 {
    a.min(b).min(c)
}

fn max3(a: i32, b: i32, c: i32) -> i32 {
    a.max(b).max(c)
}

fn add_intersection(
    a: (i32, i32),
    b: (i32, i32),
    scan: i64,
    xs: &mut [i32; 3],
    count: &mut usize,
) {
    let ay = i64::from(a.1) * 2;
    let by = i64::from(b.1) * 2;
    if !((ay <= scan && by > scan) || (by <= scan && ay > scan)) {
        return;
    }
    if *count >= xs.len() {
        return;
    }
    let denominator = i128::from(by - ay);
    if denominator == 0 {
        return;
    }
    let numerator = (i128::from(b.0) - i128::from(a.0)) * i128::from(scan - ay);
    let x = i64::from(a.0).saturating_add((numerator / denominator) as i64);
    let clamped = x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    if let Some(slot) = xs.get_mut(*count) {
        *slot = clamped;
        *count = count.saturating_add(1);
    }
}

fn swap_slots(xs: &mut [i32; 3], a: usize, b: usize) {
    if a == b {
        return;
    }
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    let (left, right) = xs.split_at_mut(low + 1);
    if let (Some(first), Some(second)) = (left.get_mut(low), right.get_mut(high - low - 1)) {
        core::mem::swap(first, second);
    }
}

fn sort3(xs: &mut [i32; 3], count: usize) {
    let mut a = match xs.get(0) {
        Some(&value) => value,
        None => return,
    };
    let mut b = match xs.get(1) {
        Some(&value) => value,
        None => return,
    };
    if a > b {
        swap_slots(xs, 0, 1);
        core::mem::swap(&mut a, &mut b);
    }
    if count > 2 {
        let mut c = match xs.get(2) {
            Some(&value) => value,
            None => return,
        };
        if b > c {
            swap_slots(xs, 1, 2);
            core::mem::swap(&mut b, &mut c);
        }
        if a > b {
            swap_slots(xs, 0, 1);
        }
    }
}