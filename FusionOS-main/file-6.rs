//! Three real screens — Home, Calculator, Settings — drawn into a 32-bit
//! target through the shared shape/theme/units foundation. Every size is in
//! pt and converted with `units::pt_to_px`; every colour comes from theme.rs.

use super::shape::{self, Rect};
use super::surface::SurfaceMut;
use super::theme::{self, Token};
use super::units::{hairline_px, pt_to_px, LOGICAL_H, LOGICAL_W};
use crate::font8x8::FONT8X8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Home,
    Calculator,
    Settings,
}

pub const TAB_LABELS: [&str; 4] = ["Home", "Calc", "Settings", "Maps"];

pub fn full_rect(width: u32, height: u32) -> Rect {
    Rect::new(0, 0, width as i32, height as i32)
}

/// Spec [4]: floating capsule 62 pt tall, 22 pt side inset, 21 pt above the
/// bottom edge.
pub fn tab_bar_rect() -> Rect {
    let height = pt_to_px(62);
    let inset = pt_to_px(22);
    Rect::new(
        inset,
        pt_to_px(LOGICAL_H) - pt_to_px(21) - height,
        pt_to_px(LOGICAL_W) - 2 * inset,
        height,
    )
}

fn blend_rect(target: &mut SurfaceMut, x: i32, y: i32, w: i32, h: i32, color: u32) {
    let alpha = (color >> 24) as u8;
    if alpha == 0 {
        return;
    }
    for py in y..y + h {
        for px in x..x + w {
            if let Some(background) = target.get_pixel(px, py) {
                target.put_pixel(px, py, theme::blend_linear(background, color, alpha) | 0xFF00_0000);
            }
        }
    }
}

/// Draws `s` at 8x8 glyph cells scaled to `size_pt`; returns the advance.
fn text(target: &mut SurfaceMut, x: i32, y: i32, size_pt: i32, color: u32, s: &str) -> i32 {
    let cell = (pt_to_px(size_pt) / 8).max(1);
    let mut cursor = x;
    for byte in s.bytes() {
        let glyph = &FONT8X8[(byte.wrapping_sub(0x20) as usize).min(FONT8X8.len() - 1)];
        for row in 0..8 {
            let bits = glyph[row];
            for col in 0..8 {
                if bits & (0x80 >> col) != 0 {
                    blend_rect(
                        target,
                        cursor + col as i32 * cell,
                        y + row as i32 * cell,
                        cell,
                        cell,
                        color,
                    );
                }
            }
        }
        cursor += 8 * cell;
    }
    cursor - x
}

fn text_centered(target: &mut SurfaceMut, center_x: i32, y: i32, size_pt: i32, color: u32, s: &str) {
    let width = s.len() as i32 * pt_to_px(size_pt);
    text(target, center_x - width / 2, y, size_pt, color, s);
}

fn draw_tab_bar(target: &mut SurfaceMut, selected: usize) {
    let bar = tab_bar_rect();
    shape::fill_rounded(target, bar, bar.h / 2, theme::color(Token::GlassTint));
    shape::stroke_rounded(
        target,
        bar,
        bar.h / 2,
        hairline_px(),
        theme::SPECULAR_EDGE_START,
        theme::SPECULAR_EDGE_END,
    );
    let slot_w = bar.w / TAB_LABELS.len() as i32;
    for (index, label) in TAB_LABELS.iter().enumerate() {
        let slot = Rect::new(bar.x + index as i32 * slot_w, bar.y, slot_w, bar.h);
        if index == selected {
            let pill = Rect::new(
                slot.x + pt_to_px(6),
                slot.y + pt_to_px(8),
                slot.w - pt_to_px(12),
                slot.h - pt_to_px(16),
            );
            shape::fill_rounded(target, pill, pill.h / 2, theme::color(Token::GlassSelection));
        }
        let color = theme::color(if index == selected { Token::Accent } else { Token::TextPrimary });
        text_centered(
            target,
            slot.x + slot.w / 2,
            slot.y + (slot.h - pt_to_px(10)) / 2,
            10,
            color,
            label,
        );
    }
}

fn draw_home(target: &mut SurfaceMut, selected: usize) {
    let (w, h) = (target.width, target.height);
    target.fill_rect(0, 0, w, h, theme::color(Token::BgSystem));
    let cx = w as i32 / 2;
    text_centered(target, cx, pt_to_px(96), 34, theme::color(Token::TextPrimary), "09:41");
    text_centered(
        target,
        cx,
        pt_to_px(96 + 41),
        22,
        theme::color(Token::TextSecondary),
        "Friday, 14 June",
    );
    let field = Rect::new(
        pt_to_px(16),
        pt_to_px(220),
        pt_to_px(LOGICAL_W) - 2 * pt_to_px(16),
        pt_to_px(44),
    );
    shape::fill_rounded(target, field, field.h / 2, theme::color(Token::FillSearch));
    text(
        target,
        field.x + pt_to_px(16),
        field.y + (field.h - pt_to_px(17)) / 2,
        17,
        theme::color(Token::TextTertiary),
        "Search",
    );
    draw_tab_bar(target, selected);
}

const KEYS: [[&str; 4]; 4] = [
    ["7", "8", "9", "/"],
    ["4", "5", "6", "x"],
    ["1", "2", "3", "-"],
    ["C", "0", ".", "="],
];

fn draw_calculator(target: &mut SurfaceMut, selected: usize) {
    let (w, h) = (target.width as i32, target.height as i32);
    target.fill_rect(0, 0, target.width, target.height, theme::color(Token::BgSystem));
    let cell = pt_to_px(34) / 8;
    text(
        target,
        w - pt_to_px(16) - 8 * cell,
        pt_to_px(96),
        34,
        theme::color(Token::TextPrimary),
        "0",
    );

    let key = pt_to_px(80);
    let gap = pt_to_px(12);
    let pad_w = 4 * key + 3 * gap;
    let pad_h = 4 * key + 3 * gap;
    let pad_x = (w - pad_w) / 2;
    let pad_y = tab_bar_rect().y - pt_to_px(16) - pad_h;
    let panel = Rect::new(
        pad_x - pt_to_px(8),
        pad_y - pt_to_px(8),
        pad_w + pt_to_px(16),
        pad_h + pt_to_px(16),
    );
    shape::fill_rounded(target, panel, pt_to_px(24), theme::color(Token::GlassTint));
    for (row, keys) in KEYS.iter().enumerate() {
        for (col, label) in keys.iter().enumerate() {
            let rect = Rect::new(
                pad_x + col as i32 * (key + gap),
                pad_y + row as i32 * (key + gap),
                key,
                key,
            );
            let color = theme::color(if *label == "=" { Token::Accent } else { Token::BgTertiary });
            shape::fill_rounded(target, rect, key / 2, color);
            text_centered(
                target,
                rect.x + key / 2,
                rect.y + (key - pt_to_px(17)) / 2,
                17,
                theme::color(Token::TextPrimary),
                label,
            );
        }
    }
    draw_tab_bar(target, selected);
}

fn draw_settings(target: &mut SurfaceMut, selected: usize) {
    let (w, h) = (target.width as i32, target.height as i32);
    target.fill_rect(0, 0, target.width, target.height, theme::color(Token::BgSystem));
    text(target, pt_to_px(16), pt_to_px(64), 34, theme::color(Token::TextPrimary), "Settings");

    let inset = pt_to_px(16);
    let row_h = pt_to_px(52);
    let group_gap = pt_to_px(24);
    let groups: [(&str, [(&str, bool); 2]); 2] = [
        ("GENERAL", [("About", false), ("Display", true)]),
        ("SYSTEM", [("Sound", true), ("Maps", true)]),
    ];
    let mut y = pt_to_px(64 + 41 + 16);
    for (title, rows) in groups {
        let group = Rect::new(inset, y, w - 2 * inset, row_h * rows.len() as i32);
        shape::fill_rounded(target, group, pt_to_px(18), theme::color(Token::BgGroupedCell));
        text(
            target,
            group.x + pt_to_px(16),
            group.y - pt_to_px(18),
            13,
            theme::color(Token::TextSecondary),
            title,
        );
        for (index, (label, on)) in rows.iter().enumerate() {
            let row_y = group.y + index as i32 * row_h;
            if index > 0 {
                blend_rect(
                    target,
                    group.x + pt_to_px(16),
                    row_y,
                    group.w - pt_to_px(16),
                    hairline_px(),
                    theme::color(Token::Separator),
                );
            }
            text(
                target,
                group.x + pt_to_px(16),
                row_y + (row_h - pt_to_px(17)) / 2,
                17,
                theme::color(Token::TextPrimary),
                label,
            );
            let toggle_h = pt_to_px(32);
            let toggle_w = pt_to_px(52);
            let toggle = Rect::new(
                group.right() - pt_to_px(16) - toggle_w,
                row_y + (row_h - toggle_h) / 2,
                toggle_w,
                toggle_h,
            );
            shape::fill_rounded(target, toggle, toggle_h / 2, theme::color(Token::GlassTint));
            let knob = pt_to_px(26);
            let knob_x = if *on {
                toggle.right() - pt_to_px(3) - knob
            } else {
                toggle.x + pt_to_px(3)
            };
            shape::fill_rounded(
                target,
                Rect::new(knob_x, toggle.y + pt_to_px(3), knob, knob),
                knob / 2,
                theme::color(Token::TextPrimary),
            );
        }
        y += group.h + group_gap;
    }
    draw_tab_bar(target, selected);
}

pub fn draw(target: &mut SurfaceMut, screen: Screen, selected_tab: usize) {
    match screen {
        Screen::Home => draw_home(target, selected_tab),
        Screen::Calculator => draw_calculator(target, selected_tab),
        Screen::Settings => draw_settings(target, selected_tab),
    }
}