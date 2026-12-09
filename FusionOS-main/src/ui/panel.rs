//! Liquid Glass panel renderer shared by the riscv64 framebuffer and the wasm
//! canvas. No allocation, no unsafe, no floating point. Colours are the
//! `crate::theme` tokens; geometry is in points with `px = pt * width / 360`.
//! Corners are rounded rectangles using the compositor's coverage routine;
//! they are not continuous-curvature squircles.

use crate::font8x8::FONT8X8;
use crate::theme::{
    ACCENT, BG_SYSTEM, GLASS_AMBIENT, GLASS_BASE, GLASS_EDGE, GLASS_SHADOW, GROUPED_CELL,
    TEXT_PRIMARY, TEXT_SECONDARY,
};

/// (x, y, w, h) in pixels.
pub type Rect = (i32, i32, i32, i32);

/// Logical canvas width in points.
const WIDTH_PT: i32 = 360;
const MARGIN_PT: i32 = 16;
const RADIUS_PT: i32 = 18;
const ROW_PT: i32 = 44;
const DISPLAY_PT: i32 = 28;
const BODY_PT: i32 = 17;
const LABEL_PT: i32 = 11;
const ICON_PT: i32 = 24;
const BAR_H_PT: i32 = 62;
const BAR_INSET_PT: i32 = 22;
const BAR_BOTTOM_PT: i32 = 21;
const SHADOW_DY_PT: i32 = 5;
const TAB_COUNT: i32 = 5;
const TAB_LABELS: [&str; TAB_COUNT as usize] = ["Set", "Notes", "Calc", "Clock", "Term"];
const CLOCK: &str = "09:41";
const DATE: &str = "Friday, 14 June";
const SYSTEM_ROWS: [(&str, &str); 3] = [
    ("Fusion F3", "RV64GC"),
    ("Memory", "512 MB"),
    ("Display", "1080x2340"),
];
const STATUS_ROWS: [(&str, &str); 2] = [("Battery", "100%"), ("Wi-Fi", "On")];

/// What the host wants on the home screen.
pub struct Home<'a> {
    /// Tab bar rectangle in pixels; the host owns it so hit testing and
    /// painting cannot drift apart.
    pub dock: Rect,
    pub selected: usize,
    pub prompt: &'a str,
    pub typing: bool,
}

/// Device pixels per point.
pub fn scale(width: i32) -> i32 {
    (width / WIDTH_PT).max(1)
}

/// The spec tab bar: 62 pt tall, 22 pt side inset, 21 pt above the bottom.
/// Only the riscv64 framebuffer entry uses it; the shell passes its own dock.
#[allow(dead_code)]
pub fn tab_bar(width: i32, height: i32) -> Rect {
    let k = scale(width);
    (BAR_INSET_PT * k, height - (BAR_BOTTOM_PT + BAR_H_PT) * k, width - 2 * BAR_INSET_PT * k, BAR_H_PT * k)
}

/// Paints the whole home screen inside `clip`: system background, clock,
/// grouped cells, prompt line, glass tab bar.
pub fn paint_home(buf: &mut [u32], stride: usize, width: i32, clip: Rect, home: &Home) {
    let k = scale(width);
    fill(buf, stride, clip, BG_SYSTEM);

    centered(buf, stride, clip, (0, 40 * k, width, DISPLAY_PT * k), cell(DISPLAY_PT * k), TEXT_PRIMARY, CLOCK);
    let body = cell(BODY_PT * k);
    centered(buf, stride, clip, (0, (40 + DISPLAY_PT + 8) * k, width, BODY_PT * k), body, TEXT_SECONDARY, DATE);

    let x = MARGIN_PT * k;
    let w = width - 2 * x;
    let top = 132 * k;
    grouped(buf, stride, clip, (x, top, w, 3 * ROW_PT * k), k, &SYSTEM_ROWS);
    grouped(buf, stride, clip, (x, top + (3 * ROW_PT + MARGIN_PT) * k, w, 2 * ROW_PT * k), k, &STATUS_ROWS);

    if !home.prompt.is_empty() {
        let y = home.dock.1 - (BODY_PT + 12) * k;
        let ink = if home.typing { TEXT_PRIMARY } else { TEXT_SECONDARY };
        text(buf, stride, clip, x, y, body, ink, home.prompt);
        if home.typing {
            text(buf, stride, clip, x + 8 * body * home.prompt.len() as i32, y, body, ink, "_");
        }
    }
    tabs(buf, stride, clip, home.dock, k, home.selected);
}

/// Font pixels per glyph pixel for a text height in device pixels.
fn cell(size: i32) -> i32 {
    (size / 8).max(1)
}

fn fill(buf: &mut [u32], stride: usize, clip: Rect, color: u32) {
    for py in clip.1..clip.1 + clip.3 {
        let row = py as usize * stride;
        buf[row + clip.0 as usize..row + (clip.0 + clip.2) as usize].fill(color);
    }
}

/// Source-over in sRGB, matching the compositor's own blend.
fn blend(dst: u32, rgb: u32, a: i32) -> u32 {
    if a >= 255 {
        return 0xFF00_0000 | rgb;
    }
    if a <= 0 {
        return dst;
    }
    let (a, b) = (a as u32, 255 - a as u32);
    let ch = |s: u32| (((dst >> s) & 255) * b + ((rgb >> s) & 255) * a + 127) / 255;
    0xFF00_0000 | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Corner coverage of a rounded rectangle; 255 inside, antialiased on the arc.
fn corner(px: i32, py: i32, w: i32, h: i32, r: i32) -> i32 {
    let (qx, qy) = (px.min(w - 1 - px), py.min(h - 1 - py));
    if qx >= r || qy >= r {
        return 255;
    }
    let (dx, dy) = (2 * (r - qx) - 1, 2 * (r - qy) - 1);
    (128 - (dx * dx + dy * dy - 4 * r * r) * 255 / (8 * r)).clamp(0, 255)
}

/// Rounded rectangle with the token's own alpha, scaled by a top-to-bottom
/// gradient `a0`..`a1` (0..255).
fn rrect(buf: &mut [u32], stride: usize, clip: Rect, rect: Rect, radius: i32, color: u32, a0: i32, a1: i32) {
    let token = (color >> 24) as i32;
    let rgb = color & 0x00FF_FFFF;
    let r = radius.min(rect.2 / 2).min(rect.3 / 2).max(1);
    let x0 = rect.0.max(clip.0);
    let y0 = rect.1.max(clip.1);
    let x1 = (rect.0 + rect.2).min(clip.0 + clip.2);
    let y1 = (rect.1 + rect.3).min(clip.1 + clip.3);
    for py in y0..y1 {
        let a = token * (a0 + (a1 - a0) * (py - rect.1) / (rect.3 - 1).max(1)) / 255;
        if a <= 0 {
            continue;
        }
        let row = py as usize * stride;
        for px in x0..x1 {
            let al = a * corner(px - rect.0, py - rect.1, rect.2, rect.3, r) / 255;
            if al > 0 {
                buf[row + px as usize] = blend(buf[row + px as usize], rgb, al);
            }
        }
    }
}

/// 8x8 font, `cell` device pixels per font pixel, drawn with the token alpha.
fn text(buf: &mut [u32], stride: usize, clip: Rect, x: i32, y: i32, cell: i32, color: u32, s: &str) {
    let a = (color >> 24) as i32;
    let rgb = color & 0x00FF_FFFF;
    for (ci, c) in s.bytes().enumerate() {
        let g = &FONT8X8[(c.wrapping_sub(0x20) as usize).min(95)];
        let left = x + ci as i32 * 8 * cell;
        for oy in 0..8 * cell {
            let bits = g[(oy / cell) as usize];
            let py = y + oy;
            if bits == 0 || py < clip.1 || py >= clip.1 + clip.3 {
                continue;
            }
            let row = py as usize * stride;
            for ox in 0..8 * cell {
                let px = left + ox;
                if bits & (0x80 >> (ox / cell)) == 0 || px < clip.0 || px >= clip.0 + clip.2 {
                    continue;
                }
                buf[row + px as usize] = blend(buf[row + px as usize], rgb, a);
            }
        }
    }
}

fn centered(buf: &mut [u32], stride: usize, clip: Rect, rect: Rect, cell: i32, color: u32, s: &str) {
    let w = 8 * cell * s.len() as i32;
    text(buf, stride, clip, rect.0 + (rect.2 - w) / 2, rect.1 + (rect.3 - 8 * cell) / 2, cell, color, s);
}

/// One grouped list cell: primary label left, secondary value right.
fn grouped(buf: &mut [u32], stride: usize, clip: Rect, rect: Rect, k: i32, rows: &[(&str, &str)]) {
    rrect(buf, stride, clip, rect, RADIUS_PT * k, GROUPED_CELL, 255, 255);
    let body = cell(BODY_PT * k);
    let pad = MARGIN_PT * k;
    for (i, (label, value)) in rows.iter().enumerate() {
        let y = rect.1 + i as i32 * ROW_PT * k + (ROW_PT * k - 8 * body) / 2;
        text(buf, stride, clip, rect.0 + pad, y, body, TEXT_PRIMARY, label);
        text(buf, stride, clip, rect.0 + rect.2 - pad - 8 * body * value.len() as i32, y, body, TEXT_SECONDARY, value);
    }
}

/// Glass tab bar: shadow, 1 px edge, ambient gradient, base tint, then one
/// slot per tab with a selection pill behind the selected icon and label.
fn tabs(buf: &mut [u32], stride: usize, clip: Rect, rect: Rect, k: i32, selected: usize) {
    let r = rect.3 / 2;
    rrect(buf, stride, clip, (rect.0, rect.1 + SHADOW_DY_PT * k, rect.2, rect.3), r, GLASS_SHADOW, 255, 255);
    rrect(buf, stride, clip, rect, r, GLASS_EDGE, 255, 255);
    let inner = (rect.0 + 1, rect.1 + 1, rect.2 - 2, rect.3 - 2);
    rrect(buf, stride, clip, inner, r - 1, GLASS_AMBIENT, 255, 0);
    rrect(buf, stride, clip, inner, r - 1, GLASS_BASE, 255, 255);
    let label = cell(LABEL_PT * k);
    let size = ICON_PT * k;
    for i in 0..TAB_COUNT {
        let left = rect.0 + i * rect.2 / TAB_COUNT;
        let slot = (left, rect.1, (i + 1) * rect.2 / TAB_COUNT - i * rect.2 / TAB_COUNT, rect.3);
        let on = i as usize == selected;
        if on {
            let inset = 6 * k;
            rrect(buf, stride, clip, (slot.0 + inset, slot.1 + inset, slot.2 - 2 * inset, slot.3 - 2 * inset),
                  (slot.3 - 2 * inset) / 2, GROUPED_CELL, 255, 255);
        }
        let icon = (slot.0 + (slot.2 - size) / 2, slot.1 + 8 * k, size, size);
        rrect(buf, stride, clip, icon, size / 4, if on { ACCENT } else { GLASS_BASE }, 255, 255);
        let name = TAB_LABELS[i as usize];
        text(buf, stride, clip, slot.0 + (slot.2 - 8 * label * name.len() as i32) / 2,
             icon.1 + size + 4 * k, label, if on { ACCENT } else { TEXT_SECONDARY }, name);
    }
}

/// Default prompt placeholder.
pub const PROMPT: &str = "Ask FusionOS";

/// Characters of prompt text that fit on one line at `width`.
pub fn prompt_room(width: i32) -> usize {
    let k = scale(width);
    ((width - 2 * MARGIN_PT * k) / (8 * cell(BODY_PT * k))).max(1) as usize
}

/// Opaque system background inside `clip`.
pub fn paint_base(buf: &mut [u32], stride: usize, clip: Rect) {
    fill(buf, stride, clip, BG_SYSTEM);
}