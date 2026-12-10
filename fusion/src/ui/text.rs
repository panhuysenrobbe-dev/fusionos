//! Text rendering (design doc §2/§7, Part 6.2): the "text run" drawing
//! primitive. Allocation-free, clipping, works on any SurfaceMut — the
//! same call renders into a test buffer, a window surface, or (in 6.4)
//! the compositor backbuffer.
//!
//! Baseline model: `y` is the TOP of the em box (no baseline metrics in a
//! bitmap family — the em box IS the glyph). Returns the advance in px so
//! callers can lay out runs end-to-end.

use super::font_ui::{self, FontSize, Weight};
use super::surface::SurfaceMut;

/// Draw `text` at (x, y) in `color` (0x00RRGGBB — always a semantic
/// token resolved by the caller; this module never sees a raw hex
/// literal). Returns the horizontal advance in px.
///
/// Clipping is total: any part of the string may hang off any edge of
/// the surface; only the visible pixels land (§9). Non-printable bytes
/// render as '?' (see font_ui::glyph_index).
pub fn draw_text(
    s: &mut SurfaceMut,
    x: i32,
    y: i32,
    size: FontSize,
    weight: Weight,
    color: u32,
    text: &str,
) -> u32 {
    draw_text_alpha(s, x, y, size, weight, color, u8::MAX, text)
}

/// Draw a text run through the prompt's cubic-bezier opacity envelope.
///
/// Partially transparent glyph pixels cannot satisfy WCAG AA: even black or
/// white converges toward the backdrop as alpha falls. To preserve BOTH the
/// Commit 4 fade timing and Commit 5's "every text run" rule, partial opacity
/// is an ordered-coverage reveal. Each visible glyph pixel is fully resolved
/// against its real backdrop; the envelope controls how many pixels are shown,
/// never their contrast. At 255 the ordinary opaque path is bit-identical.
pub fn draw_text_alpha(
    s: &mut SurfaceMut,
    x: i32,
    y: i32,
    size: FontSize,
    weight: Weight,
    color: u32,
    alpha: u8,
    text: &str,
) -> u32 {
    let mut pen = x;
    for &b in text.as_bytes() {
        draw_glyph(
            s,
            pen,
            y,
            size,
            weight,
            color,
            alpha,
            font_ui::glyph_index(b),
        );
        pen += size.advance() as i32;
    }
    (pen - x) as u32
}

/// Width of `text` if drawn at `size` — layout without touching pixels.
pub fn measure_text(size: FontSize, text: &str) -> u32 {
    (text.len() as u32) * size.advance()
}

/// Draw one glyph by table index. Every set bit becomes one put_pixel;
/// put_pixel clips, so this is automatically edge-safe on all four sides.
fn draw_glyph(
    s: &mut SurfaceMut,
    x: i32,
    y: i32,
    size: FontSize,
    weight: Weight,
    color: u32,
    alpha: u8,
    g: usize,
) {
    let h = size.height();
    let w = size.width();
    for row in 0..h {
        let bits = font_ui::glyph_row_weighted(size, g, row as usize, weight);
        if bits == 0 {
            continue;
        }
        for col in 0..w {
            if (bits >> (31 - col)) & 1 == 1 {
                let (px, py) = (x + col as i32, y + row as i32);
                if let Some(background) = s.get_pixel(px, py) {
                    // A 4x4 ordered matrix turns source alpha into coverage.
                    // The +15 biases the thresholds so alpha zero emits no
                    // pixels and low alpha values do not over-represent text.
                    const BAYER: [u8; 16] = [
                        0, 8, 2, 10,
                        12, 4, 14, 6,
                        3, 11, 1, 9,
                        15, 7, 13, 5,
                    ];
                    let matrix = BAYER
                        [(py.rem_euclid(4) * 4 + px.rem_euclid(4)) as usize] as u32;
                    let threshold = matrix * 16 + 15;
                    if alpha != u8::MAX && (alpha as u32) <= threshold {
                        continue;
                    }
                    // Check the actual backdrop, including native-app artwork,
                    // mixed semantic surfaces, and every fade intermediate.
                    // No visible text pixel may land below WCAG AA 4.5:1.
                    let color = super::theme::accessible_text(color, background);
                    s.put_pixel(px, py, color);
                }
            }
        }
    }
}
