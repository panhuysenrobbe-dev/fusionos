//! Mode 1: semantic vector geometry and the shared transport drawing layer.

use super::{
    current_token, draw_label, draw_line, draw_polyline, fill_circle, token, Context, ScreenPoint,
};
use crate::maps::model::entity::AnyEntity;
use crate::maps::model::geometry::Point;
use crate::ui::theme::{Theme, Token};
use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub(crate) struct TransportPalette {
    pub background: u32,
    pub road: u32,
    pub road_edge: u32,
    pub lane: u32,
    pub junction: u32,
    pub poi: u32,
    pub route: u32,
    pub label_background: u32,
    pub label_text: u32,
}

pub(crate) fn day_palette() -> TransportPalette {
    TransportPalette {
        background: token(Theme::Light, Token::Bg),
        road: token(Theme::Light, Token::SurfaceRaised),
        road_edge: token(Theme::Light, Token::Border),
        lane: token(Theme::Light, Token::TextTertiary),
        junction: token(Theme::Light, Token::Warning),
        poi: token(Theme::Light, Token::Info),
        route: token(Theme::Light, Token::Accent),
        label_background: token(Theme::Light, Token::SurfaceRaised),
        label_text: token(Theme::Light, Token::TextPrimary),
    }
}

pub fn render(context: &mut Context) {
    let palette = day_palette();
    context.target.fill_rect(
        0,
        0,
        context.target.width,
        context.target.height,
        palette.background,
    );
    draw_transport(context, palette, true);
}

/// Shared by Vector, Hybrid, Terrain, Night and City 3D. It consumes canonical
/// RoadSegment, Lane, Junction and POI entities; no parallel render fixture is
/// built. City 3D adds its extrusion and furniture after this ground pass.
pub(crate) fn draw_transport(
    context: &mut Context,
    palette: TransportPalette,
    show_poi_labels: bool,
) {
    for entity in &context.region.entities {
        match entity {
            AnyEntity::RoadSegment(segment) => {
                let points = projected(context, &segment.geometry.polyline.points);
                draw_polyline(context.target, &points, palette.road_edge, 5, u8::MAX);
                draw_polyline(context.target, &points, palette.road, 3, u8::MAX);
                if segment.id == "road-000" {
                    draw_polyline(context.target, &points, palette.route, 1, u8::MAX);
                }
            }
            AnyEntity::Lane(lane) => {
                let points = projected(context, &lane.geometry.polyline.points);
                draw_polyline(context.target, &points, palette.lane, 1, 150);
            }
            _ => {}
        }
    }
    for entity in &context.region.entities {
        match entity {
            AnyEntity::Junction(junction) => {
                let at = context.project(junction.geometry.point);
                fill_circle(context.target, at, 3, palette.junction, u8::MAX);
                draw_label(
                    context,
                    ScreenPoint {
                        x: at.x + 4,
                        y: at.y - 6,
                    },
                    junction.id.as_str(),
                    palette.label_text,
                    palette.label_background,
                );
            }
            AnyEntity::PlaceOfInterest(poi) => {
                let at = context.project(poi.geometry.point);
                fill_circle(context.target, at, 2, palette.poi, u8::MAX);
                if show_poi_labels && numeric_suffix(&poi.id) % 20 == 0 {
                    draw_label(
                        context,
                        ScreenPoint {
                            x: at.x + 3,
                            y: at.y + 2,
                        },
                        poi.geometry.name.as_str(),
                        palette.label_text,
                        palette.label_background,
                    );
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn projected(context: &Context, points: &[Point]) -> Vec<ScreenPoint> {
    points.iter().map(|point| context.project(*point)).collect()
}

pub(crate) fn numeric_suffix(id: &str) -> usize {
    let digit_count = id.bytes().rev().take_while(u8::is_ascii_digit).count();
    id.as_bytes()[id.len() - digit_count..]
        .iter()
        .fold(0usize, |value, byte| value * 10 + usize::from(*byte - b'0'))
}

pub(crate) fn draw_camera_marker(context: &mut Context) {
    let center = context.report.anchor_px;
    let heading = context.report.heading_marker_px;
    let color = current_token(Token::Accent);
    fill_circle(context.target, center, 4, color, u8::MAX);
    draw_line(context.target, center, heading, color, 2, u8::MAX);
}
