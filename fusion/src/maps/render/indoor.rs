//! Mode 8: Floor-entity-only indoor rendering.
//!
//! No Floor fixture means no floor plan. The renderer disables itself with a
//! visible reason instead of inventing rooms, walls, corridors, or entrances.

use super::{draw_label, draw_polyline, fill_polygon, token, Context, ScreenPoint};
use crate::maps::model::entity::AnyEntity;
use crate::ui::theme::{Theme, Token};
use alloc::format;

pub const MISSING_FIXTURE_REASON: &str = "Indoor unavailable: no Floor fixture in seeded region";

pub fn render(context: &mut Context) {
    let background = token(Theme::Dark, Token::Bg);
    context.target.fill_rect(
        0,
        0,
        context.target.width,
        context.target.height,
        background,
    );
    let mut floor_count = 0usize;
    for floor in context
        .region
        .entities
        .iter()
        .filter_map(|entity| match entity {
            AnyEntity::Floor(floor) => Some(floor),
            _ => None,
        })
    {
        floor_count += 1;
        let points = floor
            .geometry
            .area
            .exterior
            .iter()
            .map(|point| context.project(*point))
            .collect::<alloc::vec::Vec<_>>();
        fill_polygon(
            context.target,
            &points,
            token(Theme::Dark, Token::SurfaceRaised),
            u8::MAX,
        );
        if let Some(first) = points.first().copied() {
            let mut closed = points.clone();
            closed.push(first);
            draw_polyline(
                context.target,
                &closed,
                token(Theme::Dark, Token::Info),
                2,
                u8::MAX,
            );
            draw_label(
                context,
                first,
                &format!("Level {}", floor.geometry.level),
                token(Theme::Dark, Token::TextPrimary),
                token(Theme::Dark, Token::Surface),
            );
        }
    }
    if floor_count == 0 {
        context.report.enabled = false;
        context.report.status = Some(MISSING_FIXTURE_REASON);
        draw_label(
            context,
            ScreenPoint {
                x: 12,
                y: context.target.height as i32 / 2 - 12,
            },
            MISSING_FIXTURE_REASON,
            token(Theme::Dark, Token::Warning),
            token(Theme::Dark, Token::Surface),
        );
        return;
    }
    context.report.status = Some("Indoor Floor entities only; no inferred layout");
}
