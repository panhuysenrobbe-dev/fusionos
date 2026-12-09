//! riscv64 home screen for fx_disp (ARGB8888), drawn once.
//! Wallpaper gradient, anti-aliased text (font8x8, bilinear), vector icons,
//! glass dock/prompt (5-layer glass recipe, palette tokens).

use crate::font8x8::FONT8X8;

type R = (i32, i32, i32, i32);

const BG_SYSTEM: u32 = 0xFF0A_0A0F;
const ACCENT: u32 = 0xFFFF_6B5A;
const TEXT_PRIMARY: u32 = 0xFFFF_FFFF;
const TEXT_SECONDARY: u32 = 0xFFE0_E0E0;
const GLASS_BASE: u32 = 0x25FF_FFFF;
const GLASS_EDGE: u32 = 0x90FF_FFFF;
const GLASS_SHADOW: u32 = 0x4000_0000;
const GLASS_AMBIENT: u32 = 0x15DD_EEFF;

struct Frame<'a> {
    stride: usize,
    buf: &'a mut [u32],
}

/// bg*(255-a) + fg*a per channel; result opaque.
fn mix(bg: u32, fg: u32, a: i32) -> u32 {
    if a >= 255 {
        return fg;
    }
    let ch = |s: u32| {
        let b = ((bg >> s) & 255) as i32;
        let f = ((fg >> s) & 255) as i32;
        (((f * a + b * (255 - a) + 127) / 255) as u32) << s
    };
    ch(0) | ch(8) | ch(16) | 0xFF00_0000
}

/// Rounded rect blended over the frame; alpha runs linearly a0 (top) to a1 (bottom).
fn rrect(t: &mut Frame, (x, y, w, h): R, r: i32, color: u32, a0: i32, a1: i32) {
    let r = r.min(w / 2).min(h / 2).max(1);
    for py in 0..h {
        let qy = py.min(h - 1 - py);
        let a = a0 + (a1 - a0) * py / (h - 1).max(1);
        let (mut last_bg, mut last_a, mut out) = (0u32, -1, 0u32);
        for px in 0..w {
            let qx = px.min(w - 1 - px);
            let mut al = a;
            if qx < r && qy < r {
                let (dx, dy) = (2 * (r - qx) - 1, 2 * (r - qy) - 1);
                al = al * (128 - (dx * dx + dy * dy - 4 * r * r) * 255 / (8 * r)).clamp(0, 255) / 255;
            }
            if al == 0 {
                continue;
            }
            let i = ((y + py) * t.stride as i32 + x + px) as usize;
            if al >= 255 {
                t.buf[i] = color;
                continue;
            }
            let bg = t.buf[i];
            if bg != last_bg || al != last_a {
                (last_bg, last_a, out) = (bg, al, mix(bg, color, al));
            }
            t.buf[i] = out;
        }
    }
}

/// Anti-aliased text: each font8x8 pixel is `cell` px; coverage is bilinear, then sharpened.
fn text(t: &mut Frame, x: i32, y: i32, cell: i32, color: u32, s: &str) {
    let n = 8 * cell;
    for (ci, c) in s.bytes().enumerate() {
        let g = &FONT8X8[(c.wrapping_sub(0x20) as usize).min(95)];
        let x = x + ci as i32 * n;
        for oy in 0..n {
            let py = (2 * oy + 1) * 128 / cell - 128;
            let (gy, fy) = (py >> 8, py & 255);
            let row = |i: i32| if (0..8).contains(&i) { g[i as usize] as i32 } else { 0 };
            let (r0, r1) = (row(gy), row(gy + 1));
            if r0 | r1 == 0 {
                continue;
            }
            for ox in 0..n {
                let px = (2 * ox + 1) * 128 / cell - 128;
                let (gx, fx) = (px >> 8, px & 255);
                let bit = |r: i32, i: i32| if (0..8).contains(&i) { (r >> (7 - i)) & 1 } else { 0 };
                let v = (bit(r0, gx) * (256 - fx) + bit(r0, gx + 1) * fx) * (256 - fy)
                    + (bit(r1, gx) * (256 - fx) + bit(r1, gx + 1) * fx) * fy;
                let a = (((v >> 8) - 96) * 4).clamp(0, 255);
                if a > 0 {
                    let i = ((y + oy) * t.stride as i32 + x + ox) as usize;
                    t.buf[i] = mix(t.buf[i], color, a);
                }
            }
        }
    }
}

fn ctext(t: &mut Frame, w: i32, y: i32, cell: i32, color: u32, s: &str) {
    text(t, (w - s.len() as i32 * 8 * cell) / 2, y, cell, color, s);
}

/// Shape in icon units v: rounded rect (a, b, w, h).
fn sq(t: &mut Frame, x: i32, y: i32, v: i32, (a, b, w, h): R, r: i32, color: u32) {
    rrect(t, (x + a * v, y + b * v, w * v, h * v), r * v, color, 255, 255);
}

/// Thick line from (a, b) to (c, d) in icon units, stamped with round dots.
fn ln(t: &mut Frame, x: i32, y: i32, v: i32, (a, b): (i32, i32), (c, d): (i32, i32), th: i32, color: u32) {
    let (x0, y0, x1, y1, th) = (x + a * v, y + b * v, x + c * v, y + d * v, th * v);
    let n = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=n {
        let (px, py) = (x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n);
        rrect(t, (px - th / 2, py - th / 2, th, th), th / 2, color, 255, 255);
    }
}

/// Dock apps in home::DOCK_APPS order: settings, notes, calculator, clock, terminal.
fn icon(t: &mut Frame, i: usize, x: i32, y: i32, s: i32) {
    let v = s / 24;
    let tc = match i {
        0 => mix(BG_SYSTEM, TEXT_PRIMARY, 70),
        1 => ACCENT,
        2 => mix(ACCENT, TEXT_PRIMARY, 96),
        3 => mix(BG_SYSTEM, TEXT_PRIMARY, 110),
        _ => mix(BG_SYSTEM, TEXT_PRIMARY, 40),
    };
    let gc = if i == 4 { TEXT_PRIMARY } else { BG_SYSTEM };
    rrect(t, (x, y, s, s), 6 * v, tc, 255, 255);
    match i {
        0 => {
            for (dx, dy) in [(10, 0), (-10, 0), (0, 10), (0, -10), (7, 7), (7, -7), (-7, 7), (-7, -7)] {
                ln(t, x, y, v, (12, 12), (12 + dx, 12 + dy), 4, gc);
            }
            sq(t, x, y, v, (4, 4, 16, 16), 8, gc);
            sq(t, x, y, v, (9, 9, 6, 6), 3, tc);
        }
        1 => {
            sq(t, x, y, v, (6, 4, 12, 16), 2, gc);
            for (j, wd) in [8, 8, 5].into_iter().enumerate() {
                sq(t, x, y, v, (9, 8 + 4 * j as i32, wd, 2), 1, tc);
            }
        }
        2 => {
            sq(t, x, y, v, (6, 4, 12, 16), 2, gc);
            sq(t, x, y, v, (8, 6, 8, 4), 1, tc);
            for j in 0..3 {
                for k in 0..3 {
                    sq(t, x, y, v, (8 + 3 * k, 11 + 3 * j, 2, 2), 1, tc);
                }
            }
        }
        3 => {
            sq(t, x, y, v, (2, 2, 20, 20), 10, gc);
            sq(t, x, y, v, (4, 4, 16, 16), 8, tc);
            ln(t, x, y, v, (12, 12), (12, 6), 2, gc);
            ln(t, x, y, v, (12, 12), (16, 12), 2, gc);
        }
        _ => {
            ln(t, x, y, v, (6, 8), (11, 12), 2, gc);
            ln(t, x, y, v, (11, 12), (6, 16), 2, gc);
            sq(t, x, y, v, (13, 16, 6, 2), 1, gc);
        }
    }
}

/// 5-layer glass: shadow, 1px edge, base tint, adaptive dark panel, ambient gradient.
fn glass(t: &mut Frame, (x, y, w, h): R, r: i32) {
    for g in [8, 4] {
        rrect(t, (x - g, y + 5 - g, w + 2 * g, h + 2 * g), r + g, GLASS_SHADOW, 64, 64);
    }
    rrect(t, (x, y, w, h), r, GLASS_EDGE, 0x90, 0x90);
    let (i, r) = ((x + 1, y + 1, w - 2, h - 2), r - 1);
    rrect(t, i, r, GLASS_BASE, 0x25, 0x25);
    rrect(t, i, r, BG_SYSTEM, 230, 230);
    rrect(t, i, r, GLASS_AMBIENT, 0x15, 0);
}

fn card(t: &mut Frame, (x, y, w, h): R, r: i32, k: i32) {
    rrect(t, (x, y, w, h), r, mix(BG_SYSTEM, TEXT_PRIMARY, 48), 255, 255);
    rrect(t, (x + k, y + k, w - 2 * k, h - 2 * k), r - k, mix(BG_SYSTEM, TEXT_PRIMARY, 20), 255, 255);
}

pub fn draw_home(base: usize, w: usize, h: usize, stride: usize) {
    let px = stride / 4;
    // SAFETY: [base, base + h*stride) is the fx_disp frame; this is its only writer.
    let buf = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, px * h) };
    let mut t = Frame { stride: px, buf };
    let (w, h) = (w as i32, h as i32);
    let k = (w / 360).max(1);
    let (m, gap) = (16 * k, 8 * k);
    let (s1, s2, s3, s4) = (k, 4 * k / 3, 8 * k / 3, 14 * k / 3);
    let (tp, ts) = (TEXT_PRIMARY, TEXT_SECONDARY);

    // Wallpaper: Bg tinted with Accent at the top -> Bg.
    let top = mix(BG_SYSTEM, ACCENT, 64);
    for y in 0..h {
        let c = mix(top, BG_SYSTEM, 255 * y / (h - 1));
        for x in 0..w {
            t.buf[(y * px as i32 + x) as usize] = c;
        }
    }

    text(&mut t, m, 24 * k, s2, ts, "Good morning");
    ctext(&mut t, w, 64 * k, s4, tp, "09:41");
    ctext(&mut t, w, 64 * k + 8 * s4 + gap, s2, ts, "Friday, 14 June");

    // Widgets.
    let (cw, ch, cy) = ((w - 2 * m - gap) / 2, 96 * k, 144 * k);
    for (n, (label, value, sub)) in [("BATTERY", "100%", ""), ("FUSION F3", "RV64GC", "512 MB RAM")].into_iter().enumerate() {
        let x = m + n as i32 * (cw + gap);
        card(&mut t, (x, cy, cw, ch), 8 * k, k);
        text(&mut t, x + 8 * k, cy + 8 * k, s1, ts, label);
        text(&mut t, x + 8 * k, cy + 24 * k, s3, tp, value);
        if n == 0 {
            let bar = (x + 8 * k, cy + 66 * k, cw - 16 * k, 8 * k);
            rrect(&mut t, bar, 4 * k, mix(BG_SYSTEM, TEXT_PRIMARY, 48), 255, 255);
            rrect(&mut t, bar, 4 * k, ACCENT, 255, 255);
        } else {
            text(&mut t, x + 8 * k, cy + 66 * k, s2, ts, sub);
        }
    }

    // Dock and prompt bar.
    let (dock_h, bar_h) = (48 * k, 32 * k);
    let dock_y = h - 16 * k - dock_h;
    let bar_y = dock_y - gap - bar_h;
    let pw = w - 2 * m;
    glass(&mut t, (m, bar_y, pw, bar_h), bar_h / 2);
    text(&mut t, m + 40, bar_y + (bar_h - 8 * s2) / 2, s2, ts, "Ask FusionOS anything");
    let orb = 22 * k;
    let (ox, oy) = (m + pw - 5 * k - orb, bar_y + (bar_h - orb) / 2);
    rrect(&mut t, (ox, oy, orb, orb), orb / 2, ACCENT, 255, 255);
    rrect(&mut t, (ox + orb / 3, oy + orb / 3, orb / 3, orb / 3), orb / 6, TEXT_PRIMARY, 255, 255);

    glass(&mut t, (m, dock_y, pw, dock_h), 16 * k);
    let s = 32 * k;
    for i in 0..5 {
        let cx = m + (2 * i + 1) * pw / 10;
        icon(&mut t, i as usize, cx - s / 2, dock_y + (dock_h - s) / 2, s);
    }
}