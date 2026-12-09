//! Shared Liquid Glass renderer for the browser and RISC-V targets.
//!
//! The back buffer stores linear-light RGB. Every blend is performed in
//! linear light and `present` performs the only sRGB encode. Geometry is
//! expressed in points and converted through `units::pt_to_px`.

use super::spring::{self, Fix, Spring, FIX_ONE};
use super::surface::SurfaceMut;
use super::theme;
use super::units;

const TAB_COUNT: usize = 5;
const TAB_LABELS: [&str; TAB_COUNT] = ["HOME", "APPS", "SEARCH", "NOTES", "SETTINGS"];

const SRGB_LINEAR: [u32; 256] = [
    0, 304, 607, 911, 1214, 1518, 1821, 2125,
    2428, 2732, 3035, 3347, 3677, 4025, 4391, 4777,
    5182, 5605, 6049, 6512, 6995, 7499, 8023, 8568,
    9134, 9721, 10330, 10960, 11612, 12286, 12983, 13702,
    14444, 15209, 15996, 16807, 17642, 18500, 19382, 20289,
    21219, 22174, 23153, 24158, 25187, 26241, 27321, 28426,
    29557, 30713, 31896, 33105, 34340, 35601, 36889, 38204,
    39546, 40915, 42311, 43735, 45186, 46665, 48172, 49707,
    51269, 52861, 54480, 56128, 57805, 59511, 61246, 63010,
    64803, 66626, 68478, 70360, 72272, 74214, 76185, 78187,
    80220, 82283, 84376, 86500, 88656, 90842, 93059, 95307,
    97587, 99899, 102242, 104616, 107023, 109462, 111932, 114435,
    116971, 119538, 122139, 124772, 127438, 130136, 132868, 135633,
    138432, 141263, 144128, 147027, 149960, 152926, 155926, 158961,
    162029, 165132, 168269, 171441, 174647, 177888, 181164, 184475,
    187821, 191202, 194618, 198069, 201556, 205079, 208637, 212231,
    215861, 219526, 223228, 226966, 230740, 234551, 238398, 242281,
    246201, 250158, 254152, 258183, 262251, 266356, 270498, 274677,
    278894, 283149, 287441, 291771, 296138, 300544, 304987, 309469,
    313989, 318547, 323143, 327778, 332452, 337164, 341914, 346704,
    351533, 356400, 361307, 366253, 371238, 376262, 381326, 386429,
    391572, 396755, 401978, 407240, 412543, 417885, 423268, 428690,
    434154, 439657, 445201, 450786, 456411, 462077, 467784, 473531,
    479320, 485150, 491021, 496933, 502886, 508881, 514918, 520996,
    527115, 533276, 539479, 545724, 552011, 558340, 564712, 571125,
    577580, 584078, 590619, 597202, 603827, 610496, 617207, 623960,
    630757, 637597, 644480, 651406, 658375, 665387, 672443, 679542,
    686685, 693872, 701102, 708376, 715694, 723055, 730461, 737910,
    745404, 752942, 760525, 768151, 775822, 783538, 791298, 799103,
    806952, 814847, 822786, 830770, 838799, 846873, 854993, 863157,
    871367, 879622, 887923, 896269, 904661, 913099, 921582, 930111,
    938686, 947307, 955973, 964686, 973445, 982251, 991102, 1000000,
];

const fn inverse_srgb() -> [u8; 256] {
    let mut result = [0u8; 256];
    let mut linear = 0;
    while linear < 256 {
        let wanted = linear as u32 * 1_000_000 / 255;
        let mut best = 0u32;
        let mut best_delta = u32::MAX;
        let mut encoded = 0;
        while encoded < 256 {
            let value = SRGB_LINEAR[encoded];
            let delta = if value >= wanted {
                value - wanted
            } else {
                wanted - value
            };
            if delta < best_delta {
                best_delta = delta;
                best = encoded as u32;
            }
            encoded += 1;
        }
        result[linear] = best as u8;
        linear += 1;
    }
    result
}

const LINEAR_TO_SRGB: [u8; 256] = inverse_srgb();

#[derive(Clone, Copy)]
struct Box {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Copy)]
pub struct SpringSample {
    pub t: Fix,
    pub x: Fix,
    pub v: Fix,
}

#[derive(Clone, Copy)]
struct Motion {
    x: Fix,
    v: Fix,
    origin_x: Fix,
    origin_v: Fix,
    target: Fix,
    elapsed: Fix,
    spring: Spring,
    settled: bool,
}

impl Motion {
    fn new(x: Fix, target: Fix, spring: Spring) -> Self {
        Self {
            x,
            v: 0,
            origin_x: x - target,
            origin_v: 0,
            target,
            elapsed: 0,
            spring,
            settled: true,
        }
    }

    fn retarget(&mut self, target: Fix, spring: Spring) {
        self.origin_x = self.x - target;
        self.origin_v = self.v;
        self.target = target;
        self.elapsed = 0;
        self.spring = spring;
        self.settled = false;
    }

    fn tick(&mut self, dt: Fix) {
        self.elapsed = self.elapsed.saturating_add(dt);
        let (x, v) = spring::spring_solve(
            self.elapsed,
            self.origin_x,
            self.origin_v,
            self.spring.response,
            self.spring.damping,
        );
        self.x = self.target.saturating_add(x);
        self.v = v;
        self.settled = spring::is_settled(x, v);
    }

    fn sample(&self) -> SpringSample {
        SpringSample {
            t: self.elapsed,
            x: self.x,
            v: self.v,
        }
    }
}

pub struct Renderer {
    selected: usize,
    pill: Motion,
    app: Motion,
    app_index: usize,
    last_sample: SpringSample,
}

impl Renderer {
    pub fn new() -> Self {
        let target = fixed(tab_slot_left(0));
        let mut renderer = Self {
            selected: 0,
            pill: Motion::new(target, target, spring::SNAPPY),
            app: Motion::new(0, 0, spring::SPRING),
            app_index: 0,
            last_sample: SpringSample { t: 0, x: target, v: 0 },
        };
        renderer.last_sample = renderer.pill.sample();
        renderer
    }

    pub fn tick(&mut self, ms: u64) {
        let dt = ((ms as i128 * FIX_ONE as i128) / 1000) as Fix;
        self.pill.tick(dt);
        self.app.tick(dt);
        self.last_sample = self.pill.sample();
    }

    pub fn select(&mut self, index: usize) {
        let index = index.min(TAB_COUNT - 1);
        self.selected = index;
        self.pill
            .retarget(fixed(tab_slot_left(index)), spring::SNAPPY);
    }

    pub fn drag_select(&mut self, index: usize) {
        let index = index.min(TAB_COUNT - 1);
        self.selected = index;
        self.pill
            .retarget(fixed(tab_slot_left(index)), spring::INTERACTIVE);
    }

    pub fn open_app(&mut self, index: usize) {
        self.select(index);
        self.app_index = self.selected;
        self.app.retarget(FIX_ONE, spring::SPRING);
    }

    pub fn close_app(&mut self) {
        self.app.retarget(0, spring::BOUNCY);
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn app_progress(&self) -> Fix {
        self.app.x
    }

    pub fn last_sample(&self) -> SpringSample {
        self.last_sample
    }

    pub fn render(&mut self, target: &mut SurfaceMut, back: &mut SurfaceMut) {
        draw_home(back);
        draw_app_frame(back, self.app.x, self.app_index);
        draw_tab_bar(back, self.selected, self.pill.x);
        present(back, target);
    }
}

fn px(points: i32) -> i32 {
    units::pt_to_px(points)
}

fn fixed(value: i32) -> Fix {
    (value as Fix) << 16
}

fn linear_channel(value: u32) -> u32 {
    SRGB_LINEAR[(value & 0xff) as usize] * 255 / 1_000_000
}

fn linear_pixel(color: u32) -> u32 {
    (linear_channel(color >> 16) << 16)
        | (linear_channel(color >> 8) << 8)
        | linear_channel(color)
}

fn encode_channel(value: u32) -> u32 {
    LINEAR_TO_SRGB[(value & 0xff) as usize] as u32
}

fn encode_pixel(color: u32) -> u32 {
    (encode_channel(color >> 16) << 16)
        | (encode_channel(color >> 8) << 8)
        | encode_channel(color)
}

fn blend_linear(background: u32, foreground: u32, alpha: u8) -> u32 {
    let alpha = alpha as u32;
    let inverse = 255 - alpha;
    let channel = |shift: u32| {
        let fg = (foreground >> shift) & 0xff;
        let bg = (background >> shift) & 0xff;
        ((fg * alpha + bg * inverse + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn put_linear(target: &mut SurfaceMut, x: i32, y: i32, color: u32) {
    target.put_pixel(x, y, color);
}

fn fill_linear_rect(target: &mut SurfaceMut, rect: Box, color: u32) {
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = rect.x.saturating_add(rect.w).min(target.width as i32);
    let y1 = rect.y.saturating_add(rect.h).min(target.height as i32);
    let color = linear_pixel(color);
    for y in y0..y1 {
        for x in x0..x1 {
            put_linear(target, x, y, color);
        }
    }
}

fn fill_linear_rect_alpha(target: &mut SurfaceMut, rect: Box, color: u32, alpha: u8) {
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = rect.x.saturating_add(rect.w).min(target.width as i32);
    let y1 = rect.y.saturating_add(rect.h).min(target.height as i32);
    let color = linear_pixel(color);
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(background) = target.get_pixel(x, y) {
                put_linear(target, x, y, blend_linear(background, color, alpha));
            }
        }
    }
}

fn squircle_contains(x: i32, y: i32, rect: Box, radius: i32) -> bool {
    let right = rect.x + rect.w - 1;
    let bottom = rect.y + rect.h - 1;
    let radius = radius.min(rect.w / 2).min(rect.h / 2).max(1);
    let center_x = if x < rect.x + radius {
        rect.x + radius
    } else if x > right - radius {
        right - radius
    } else {
        x
    };
    let center_y = if y < rect.y + radius {
        rect.y + radius
    } else if y > bottom - radius {
        bottom - radius
    } else {
        y
    };
    let dx = (x - center_x).abs() as i64;
    let dy = (y - center_y).abs() as i64;
    let dx2 = dx * dx;
    let dy2 = dy * dy;
    dx2 * dx2 + dy2 * dy2 <= (radius as i64) * (radius as i64) * (radius as i64) * (radius as i64)
}

fn fill_squircle(target: &mut SurfaceMut, rect: Box, radius: i32, color: u32) {
    fill_squircle_alpha(target, rect, radius, color, u8::MAX);
}

fn fill_squircle_alpha(
    target: &mut SurfaceMut,
    rect: Box,
    radius: i32,
    color: u32,
    alpha: u8,
) {
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = rect.x.saturating_add(rect.w).min(target.width as i32);
    let y1 = rect.y.saturating_add(rect.h).min(target.height as i32);
    let color = linear_pixel(color);
    for y in y0..y1 {
        for x in x0..x1 {
            if !squircle_contains(x, y, rect, radius) {
                continue;
            }
            if alpha == u8::MAX {
                put_linear(target, x, y, color);
            } else if let Some(background) = target.get_pixel(x, y) {
                put_linear(target, x, y, blend_linear(background, color, alpha));
            }
        }
    }
}

fn glyph(character: u8) -> [u8; 7] {
    match character {
        b'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        b'B' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        b'C' => [0x0f, 0x10, 0x10, 0x10, 0x10, 0x10, 0x0f],
        b'D' => [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
        b'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        b'F' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10],
        b'G' => [0x0f, 0x10, 0x10, 0x17, 0x11, 0x11, 0x0f],
        b'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        b'I' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x1f],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0c],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        b'M' => [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        b'P' => [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10],
        b'Q' => [0x0e, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0d],
        b'R' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        b'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        b'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1b, 0x11],
        b'X' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f],
        _ => [0; 7],
    }
}

fn text_cell(size_pt: i32) -> i32 {
    (px(size_pt) / 10).max(1)
}

fn text_width(text: &str, size_pt: i32) -> i32 {
    text.len() as i32 * 6 * text_cell(size_pt)
}

fn draw_text(target: &mut SurfaceMut, text: &str, x: i32, y: i32, size_pt: i32, color: u32) {
    let cell = text_cell(size_pt);
    let mut pen = x;
    for byte in text.bytes() {
        let rows = glyph(byte);
        for row in 0..7 {
            for column in 0..5 {
                if rows[row] & (1 << (4 - column)) != 0 {
                    fill_linear_rect(
                        target,
                        Box {
                            x: pen + column * cell,
                            y: y + row * cell,
                            w: cell,
                            h: cell,
                        },
                        color,
                    );
                }
            }
        }
        pen += 6 * cell;
    }
}

fn draw_icon(target: &mut SurfaceMut, center_x: i32, center_y: i32, index: usize, color: u32) {
    let size = px(18);
    let half = size / 2;
    let left = center_x - half;
    let top = center_y - half;
    match index {
        0 => {
            fill_linear_rect(target, Box { x: left + px(3), y: top + px(7), w: px(12), h: px(9) }, color);
            fill_linear_rect(target, Box { x: left + px(6), y: top + px(3), w: px(6), h: px(6) }, color);
        }
        1 => {
            for row in 0..2 {
                for column in 0..2 {
                    fill_linear_rect(
                        target,
                        Box {
                            x: left + px(2) + column * px(8),
                            y: top + px(2) + row * px(8),
                            w: px(6),
                            h: px(6),
                        },
                        color,
                    );
                }
            }
        }
        2 => {
            fill_linear_rect(target, Box { x: left + px(3), y: top + px(3), w: px(9), h: px(2) }, color);
            fill_linear_rect(target, Box { x: left + px(3), y: top + px(3), w: px(2), h: px(9) }, color);
            fill_linear_rect(target, Box { x: left + px(3), y: top + px(10), w: px(9), h: px(2) }, color);
            fill_linear_rect(target, Box { x: left + px(10), y: top + px(3), w: px(2), h: px(9) }, color);
            fill_linear_rect(target, Box { x: left + px(11), y: top + px(11), w: px(5), h: px(2) }, color);
        }
        3 => {
            fill_linear_rect(target, Box { x: left + px(3), y: top + px(2), w: px(12), h: px(14) }, color);
            fill_linear_rect(target, Box { x: left + px(5), y: top + px(5), w: px(8), h: px(1) }, theme::BG_SYSTEM);
            fill_linear_rect(target, Box { x: left + px(5), y: top + px(8), w: px(8), h: px(1) }, theme::BG_SYSTEM);
            fill_linear_rect(target, Box { x: left + px(5), y: top + px(11), w: px(5), h: px(1) }, theme::BG_SYSTEM);
        }
        _ => {
            fill_linear_rect(target, Box { x: left + px(6), y: top + px(2), w: px(6), h: px(14) }, color);
            fill_linear_rect(target, Box { x: left + px(2), y: top + px(6), w: px(14), h: px(6) }, color);
            fill_linear_rect(target, Box { x: left + px(5), y: top + px(5), w: px(8), h: px(8) }, theme::BG_SYSTEM);
        }
    }
}

fn tab_box() -> Box {
    Box {
        x: px(22),
        y: px(units::LOGICAL_H - 21 - 62),
        w: px(units::LOGICAL_W - 44),
        h: px(62),
    }
}

fn tab_slot_width() -> i32 {
    px((units::LOGICAL_W - 44 - 10) / TAB_COUNT as i32)
}

fn tab_slot_left(index: usize) -> i32 {
    tab_box().x + px(5) + tab_slot_width() * index as i32
}

fn glass_alpha() -> u8 {
    (theme::GLASS_TINT & 0xff) as u8
}

pub fn draw_home(back: &mut SurfaceMut) {
    let width = px(units::LOGICAL_W);
    let height = px(units::LOGICAL_H);
    fill_linear_rect(
        back,
        Box { x: 0, y: 0, w: width, h: height },
        theme::BG_SYSTEM,
    );

    fill_squircle(
        back,
        Box { x: px(22), y: px(88), w: px(316), h: px(150) },
        px(24),
        theme::BG_GROUPED_CELL,
    );
    draw_text(back, "FUSIONOS", px(40), px(112), 17, theme::TEXT_PRIMARY);
    draw_text(back, "LIQUID GLASS", px(40), px(142), 10, theme::TEXT_SECONDARY);
    draw_text(back, "READY", px(40), px(190), 10, theme::TEXT_TERTIARY);
    fill_squircle(
        back,
        Box { x: px(286), y: px(112), w: px(8), h: px(8) },
        px(4),
        theme::SYSTEM_GREEN,
    );

    fill_squircle(
        back,
        Box { x: px(22), y: px(254), w: px(150), h: px(170) },
        px(24),
        theme::BG_TERTIARY,
    );
    draw_text(back, "TODAY", px(40), px(278), 10, theme::TEXT_SECONDARY);
    draw_text(back, "HOME", px(40), px(310), 17, theme::TEXT_PRIMARY);
    fill_squircle(
        back,
        Box { x: px(40), y: px(360), w: px(8), h: px(8) },
        px(4),
        theme::SYSTEM_RED,
    );

    fill_squircle(
        back,
        Box { x: px(188), y: px(254), w: px(150), h: px(170) },
        px(24),
        theme::BG_GROUPED_CELL,
    );
    draw_text(back, "SYSTEM", px(206), px(278), 10, theme::TEXT_SECONDARY);
    draw_text(back, "APPS", px(206), px(310), 17, theme::TEXT_PRIMARY);
    fill_linear_rect(
        back,
        Box { x: px(206), y: px(360), w: px(96), h: px(1) },
        theme::SEPARATOR,
    );

    fill_squircle(
        back,
        Box { x: px(22), y: px(450), w: px(316), h: px(52) },
        px(18),
        theme::FILL_SEARCH,
    );
    draw_text(back, "SEARCH", px(44), px(468), 10, theme::TEXT_SECONDARY);

    fill_squircle(
        back,
        Box { x: px(22), y: px(520), w: px(316), h: px(180) },
        px(24),
        theme::BG_GROUPED_CELL,
    );
    draw_text(back, "NOTES", px(40), px(548), 10, theme::TEXT_SECONDARY);
    draw_text(back, "GLASS", px(40), px(580), 17, theme::TEXT_PRIMARY);
    fill_linear_rect(
        back,
        Box { x: px(40), y: px(630), w: px(250), h: px(1) },
        theme::SEPARATOR,
    );
}

pub fn draw_app_frame(back: &mut SurfaceMut, progress: Fix, app_index: usize) {
    if progress <= 0 {
        return;
    }
    let width = px(units::LOGICAL_W);
    let height = px(units::LOGICAL_H);
    let icon_x = tab_slot_left(app_index);
    let icon_y = tab_box().y + px(6);
    let icon_w = tab_slot_width();
    let icon_h = px(50);

    fill_linear_rect_alpha(
        back,
        Box { x: 0, y: 0, w: width, h: height },
        theme::DIM_SCRIM,
        theme::DIM_SCRIM_ALPHA,
    );

    let frame = Box {
        x: lerp(icon_x, 0, progress),
        y: lerp(icon_y, 0, progress),
        w: lerp(icon_w, width, progress),
        h: lerp(icon_h, height, progress),
    };
    fill_squircle(back, frame, px(24), theme::BG_GROUPED_CELL);
    draw_text(
        back,
        TAB_LABELS[app_index],
        frame.x + px(22),
        frame.y + px(28),
        17,
        theme::TEXT_PRIMARY,
    );
    fill_squircle(
        back,
        Box {
            x: frame.x + px(22),
            y: frame.y + px(84),
            w: frame.w - px(44),
            h: px(120),
        },
        px(24),
        theme::BG_TERTIARY,
    );
    draw_text(
        back,
        "OPEN",
        frame.x + px(40),
        frame.y + px(112),
        10,
        theme::TEXT_SECONDARY,
    );
}

pub fn draw_tab_bar(back: &mut SurfaceMut, selected: usize, pill_x: Fix) {
    let tab = tab_box();
    fill_squircle_alpha(
        back,
        tab,
        tab.h / 2,
        theme::TEXT_PRIMARY,
        glass_alpha(),
    );

    let pill = Box {
        x: (pill_x >> 16) as i32,
        y: tab.y + px(6),
        w: tab_slot_width(),
        h: px(50),
    };
    fill_squircle_alpha(
        back,
        pill,
        pill.h / 2,
        theme::GLASS_SELECTION,
        theme::GLASS_SELECTION_ALPHA,
    );

    let icon_y = tab.y + px(19);
    let label_y = tab.y + px(43);
    for index in 0..TAB_COUNT {
        let color = if index == selected {
            theme::ACCENT
        } else {
            theme::TEXT_SECONDARY
        };
        let center_x = tab_slot_left(index) + tab_slot_width() / 2;
        draw_icon(back, center_x, icon_y, index, color);
        let label = TAB_LABELS[index];
        let width = text_width(label, 10);
        draw_text(back, label, center_x - width / 2, label_y, 10, color);
    }
}

fn lerp(from: i32, to: i32, progress: Fix) -> i32 {
    from + ((((to - from) as i128) * progress as i128) >> 16) as i32
}

pub fn present(back: &mut SurfaceMut, target: &mut SurfaceMut) {
    let width = back.width.min(target.width);
    let height = back.height.min(target.height);
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            if let Some(color) = back.get_pixel(x, y) {
                target.put_pixel(x, y, encode_pixel(color));
            }
        }
    }
}