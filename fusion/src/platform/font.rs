//! Proportional ASCII text for the shell's opaque ARGB8888 surfaces.

use crate::surface::SurfaceMut;

/// Width of a stored coverage bitmap, not the advance of a character.
pub const CELL_WIDTH: i32 = 16;
/// Height of a stored coverage bitmap.
pub const CELL_HEIGHT: i32 = 32;
/// Distance between successive line tops at native size.
pub const LINE_HEIGHT: i32 = CELL_HEIGHT;

/// A row-major, one-byte-per-pixel coverage mask and its layout metrics.
pub struct Glyph {
    /// Printable ASCII codepoint.
    pub codepoint: u8,
    /// Distance in pixels to the next character origin.
    pub advance: u8,
    /// Coverage from transparent (0) to opaque (255).
    pub coverage: [u8; (CELL_WIDTH * CELL_HEIGHT) as usize],
}

include!("font_data.rs");

// Keep one addressable instance even when the table is generated as a const.
static FONT: &[Glyph; 95] = &GLYPHS;

/// Look up a character, substituting the question mark outside printable ASCII.
pub fn glyph(c: char) -> &'static Glyph {
    let code = if (' '..='~').contains(&c) { c as u8 } else { b'?' };
    let g = &FONT[(code - b' ') as usize];
    debug_assert_eq!(g.codepoint, code);
    g
}

/// Measure the advance of a single line at the requested cell height.
pub fn measure(text: &str, size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    text.chars()
        .map(|c| i32::from(glyph(c).advance) * size / CELL_HEIGHT)
        .sum()
}

/// Draw a single line at its top-left cell origin, at the requested cell height.
pub fn draw(framebuffer: &mut SurfaceMut, text: &str, mut x: i32, y: i32, size: i32, colour: u32) {
    if size <= 0 {
        return;
    }
    let stride = framebuffer.stride as usize;
    let w = stride as i32;
    let h = (framebuffer.buf.len() / stride) as i32;
    let top = y.max(0);
    let bottom = (y + size).min(h);
    let cell_width = CELL_WIDTH * size / CELL_HEIGHT;
    for c in text.chars() {
        if x >= w {
            break;
        }
        let g = glyph(c);
        let left = x.max(0);
        let right = (x + cell_width).min(w);
        for py in top..bottom {
            let row = ((py - y) * CELL_HEIGHT / size * CELL_WIDTH) as usize;
            for px in left..right {
                let coverage = g.coverage[row + ((px - x) * CELL_HEIGHT / size) as usize] as u32;
                if coverage == 0 {
                    continue;
                }
                let p = &mut framebuffer.buf[py as usize * stride + px as usize];
                let a = coverage + (coverage >> 7);
                let b = 256 - a;
                let rb = (((*p & 0xFF00FF) * b + (colour & 0xFF00FF) * a) >> 8) & 0xFF00FF;
                let green = (((*p & 0x00FF00) * b + (colour & 0x00FF00) * a) >> 8) & 0x00FF00;
                *p = 0xFF00_0000 | rb | green;
            }
        }
        x += i32::from(g.advance) * size / CELL_HEIGHT;
    }
}

/// Draw the same coverage masks at a positive integral scale, clipping to the surface.
pub fn draw_scaled(text: &str, x: i32, y: i32, colour: u32, scale: i32, framebuffer: &mut SurfaceMut) {
    draw(framebuffer, text, x, y, CELL_HEIGHT * scale, colour);
}