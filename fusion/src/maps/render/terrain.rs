//! Mode 4: deterministic terrain-style hillshade and contour visualization.
//!
//! The seeded region has no elevation samples. Contours are a labelled visual
//! treatment of its coordinates, not claimed measured terrain or elevation.

use super::{draw_polyline, fill_polygon, token, Context};
use crate::maps::model::geometry::Point;
use crate::ui::theme::{Theme, Token};
use alloc::vec::Vec;

pub fn render(context: &mut Context) {
    let background = token(Theme::Light, Token::BgElevated);
    context.target.fill_rect(
        0,
        0,
        context.target.width,
        context.target.height,
        background,
    );
    let low = token(Theme::Light, Token::Success);
    let high = token(Theme::Light, Token::Warning);
    for band in 0..7i32 {
        let center_x = 1_500 + band * 2_000;
        let center_y = 7_500 - band * 500;
        let apex = context.project(Point::new(center_x, center_y + 2_400));
        let left = context.project(Point::new(center_x - 2_200, center_y - 1_600));
        let right = context.project(Point::new(center_x + 2_200, center_y - 1_600));
        fill_polygon(
            context.target,
            &[left, apex, right],
            if band % 2 == 0 { low } else { high },
            30,
        );
    }
    let contour = token(Theme::Light, Token::TextTertiary);
    for line in 0..15i32 {
        let mut points = Vec::with_capacity(16);
        for step in 0..16i32 {
            let x = step * 1_000;
            let bend = ((step * step + line * 7) % 5 - 2) * 120;
            let y = line * 1_000 + bend;
            points.push(context.project(Point::new(x, y)));
        }
        draw_polyline(context.target, &points, contour, 1, 150);
    }
    let palette = super::vector::TransportPalette {
        background,
        road: token(Theme::Light, Token::SurfaceRaised),
        road_edge: token(Theme::Light, Token::TextTertiary),
        lane: token(Theme::Light, Token::Warning),
        junction: token(Theme::Light, Token::Error),
        poi: token(Theme::Light, Token::Info),
        route: token(Theme::Light, Token::Accent),
        label_background: token(Theme::Light, Token::SurfaceRaised),
        label_text: token(Theme::Light, Token::TextPrimary),
    };
    super::vector::draw_transport(context, palette, true);
    super::vector::draw_camera_marker(context);
    context.report.status = Some("Schematic contours; no elevation fixture");
}
