//! Mode 7: the complete seeded region projected onto a local globe disc.
//!
//! The camera anchor remains the disc center. Ground positions are derived from
//! the shared camera projection before spherical displacement, so switching to
//! Globe cannot change latitude, longitude, heading, or the camera marker.

use super::{draw_label, draw_line, draw_polyline, fill_circle, token, Context, ScreenPoint};
use crate::maps::model::entity::AnyEntity;
use crate::ui::theme::{Theme, Token};
use alloc::vec::Vec;

pub fn render(context: &mut Context) {
    let background = token(Theme::Dark, Token::Bg);
    context.target.fill_rect(
        0,
        0,
        context.target.width,
        context.target.height,
        background,
    );
    let center = context.report.anchor_px;
    let radius = (context.target.width.min(context.target.height) / 3).max(20) as i32;
    fill_circle(
        context.target,
        center,
        radius + 2,
        token(Theme::Dark, Token::Shadow),
        180,
    );
    fill_circle(
        context.target,
        center,
        radius,
        token(Theme::Dark, Token::Info),
        u8::MAX,
    );
    fill_circle(
        context.target,
        center,
        radius - 3,
        token(Theme::Dark, Token::BgElevated),
        u8::MAX,
    );
    draw_globe_grid(context, center, radius);

    for entity in &context.region.entities {
        match entity {
            AnyEntity::RoadSegment(segment) => {
                let points = globe_points(context, &segment.geometry.polyline.points, radius);
                draw_polyline(
                    context.target,
                    &points,
                    token(Theme::Dark, Token::SurfaceRaised),
                    3,
                    u8::MAX,
                );
                if segment.id == "road-000" {
                    draw_polyline(
                        context.target,
                        &points,
                        token(Theme::Dark, Token::Accent),
                        1,
                        u8::MAX,
                    );
                }
            }
            AnyEntity::Lane(lane) => {
                let points = globe_points(context, &lane.geometry.polyline.points, radius);
                draw_polyline(
                    context.target,
                    &points,
                    token(Theme::Dark, Token::Success),
                    1,
                    140,
                );
            }
            AnyEntity::Junction(junction) => {
                let at = globe_project(context, junction.geometry.point, radius);
                fill_circle(
                    context.target,
                    at,
                    2,
                    token(Theme::Dark, Token::Warning),
                    u8::MAX,
                );
            }
            AnyEntity::PlaceOfInterest(poi) => {
                let at = globe_project(context, poi.geometry.point, radius);
                fill_circle(
                    context.target,
                    at,
                    1,
                    token(Theme::Dark, Token::Success),
                    u8::MAX,
                );
            }
            _ => {}
        }
    }
    draw_label(
        context,
        ScreenPoint {
            x: center.x - 35,
            y: center.y + radius + 3,
        },
        "Seeded urban globe",
        token(Theme::Dark, Token::TextPrimary),
        token(Theme::Dark, Token::Surface),
    );
    super::vector::draw_camera_marker(context);
}

fn globe_points(
    context: &Context,
    points: &[crate::maps::model::geometry::Point],
    radius: i32,
) -> Vec<ScreenPoint> {
    points
        .iter()
        .map(|point| globe_project(context, *point, radius))
        .collect()
}

fn globe_project(
    context: &Context,
    point: crate::maps::model::geometry::Point,
    radius: i32,
) -> ScreenPoint {
    let base = context.project(point);
    let center = context.report.anchor_px;
    let dx = base.x - center.x;
    let dy = base.y - center.y;
    let x = dx * radius / 100;
    let flat_y = dy * radius / 140;
    let inside = (radius * radius - x * x - flat_y * flat_y).max(0);
    let curvature = integer_sqrt(inside as u32) as i32;
    ScreenPoint {
        x: center.x + x,
        y: center.y + flat_y - curvature / 5,
    }
}

fn draw_globe_grid(context: &mut Context, center: ScreenPoint, radius: i32) {
    let grid = token(Theme::Dark, Token::Border);
    for fraction in [-2, -1, 0, 1, 2] {
        let y = center.y + fraction * radius / 3;
        let offset = y - center.y;
        let half = integer_sqrt((radius * radius - offset * offset).max(0) as u32) as i32;
        draw_line(
            context.target,
            ScreenPoint {
                x: center.x - half,
                y,
            },
            ScreenPoint {
                x: center.x + half,
                y,
            },
            grid,
            1,
            150,
        );
    }
    for fraction in [-2, -1, 0, 1, 2] {
        let x = center.x + fraction * radius / 3;
        let offset = x - center.x;
        let half = integer_sqrt((radius * radius - offset * offset).max(0) as u32) as i32;
        draw_line(
            context.target,
            ScreenPoint {
                x,
                y: center.y - half,
            },
            ScreenPoint {
                x,
                y: center.y + half,
            },
            grid,
            1,
            150,
        );
    }
}

fn integer_sqrt(value: u32) -> u32 {
    if value == 0 {
        return 0;
    }
    let mut x = value;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x
}
