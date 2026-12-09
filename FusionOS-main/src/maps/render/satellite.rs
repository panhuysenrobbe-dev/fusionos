//! Mode 2: deterministic schematic satellite raster over the seeded region.
//!
//! Commit 1 contains no imagery asset. These pixels are therefore deliberately
//! labelled schematic and are not represented as satellite photography. The
//! raster phase is derived from region coordinates, not random or external data.

use super::{blend, draw_label, fill_rect_alpha, token, Context, ScreenPoint};
use crate::ui::theme::{Theme, Token};

pub fn render(context: &mut Context) {
    draw_raster(context);
    let palette = super::vector::TransportPalette {
        background: token(Theme::Dark, Token::Bg),
        road: token(Theme::Dark, Token::TextTertiary),
        road_edge: token(Theme::Dark, Token::BgElevated),
        lane: token(Theme::Dark, Token::Success),
        junction: token(Theme::Dark, Token::Warning),
        poi: token(Theme::Dark, Token::Info),
        route: token(Theme::Dark, Token::Accent),
        label_background: token(Theme::Dark, Token::Surface),
        label_text: token(Theme::Dark, Token::TextPrimary),
    };
    super::vector::draw_transport(context, palette, false);
    super::vector::draw_camera_marker(context);
    context.report.status = Some("Schematic satellite; no imagery fixture");
}

pub(crate) fn draw_raster(context: &mut Context) {
    let dark = token(Theme::Dark, Token::BgElevated);
    let green = token(Theme::Dark, Token::Success);
    let blue = token(Theme::Dark, Token::Info);
    context
        .target
        .fill_rect(0, 0, context.target.width, context.target.height, dark);
    let tiles_x = 18u32;
    let tiles_y = 14u32;
    for tile_y in 0..tiles_y {
        for tile_x in 0..tiles_x {
            let phase = (tile_x * 37 + tile_y * 61 + tile_x * tile_y * 3) % 100;
            let base = if (tile_x + 2 * tile_y) % 11 == 0 {
                blue
            } else {
                green
            };
            let color = blend(dark, base, 35 + (phase % 70) as u8);
            let x = tile_x * context.target.width / tiles_x;
            let y = 24 + tile_y * context.target.height.saturating_sub(24) / tiles_y;
            let next_x = (tile_x + 1) * context.target.width / tiles_x;
            let next_y = 24 + (tile_y + 1) * context.target.height.saturating_sub(24) / tiles_y;
            fill_rect_alpha(
                context.target,
                super::Rect::new(x as i32, y as i32, next_x - x, next_y - y),
                color,
                u8::MAX,
            );
        }
    }
    draw_label(
        context,
        ScreenPoint {
            x: 5,
            y: context.target.height as i32 - 38,
        },
        "15 x 15 km seeded raster",
        token(Theme::Dark, Token::TextPrimary),
        token(Theme::Dark, Token::Surface),
    );
}
