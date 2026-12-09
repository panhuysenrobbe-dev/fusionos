//! Mode 6: purpose-built night palette, subtle illumination and AA labels.
//!
//! This is not an inverted day frame. Surfaces are authored from dark semantic
//! tokens, illumination is additive and low-alpha, and every emitted label is
//! recorded with its actual foreground/background WCAG contrast ratio.

use super::{fill_circle, token, Context};
use crate::maps::model::entity::AnyEntity;
use crate::ui::theme::{Theme, Token};

pub const MIN_LABEL_CONTRAST_MILLI: u32 = 4_500;

pub fn render(context: &mut Context) {
    let palette = super::vector::TransportPalette {
        background: token(Theme::Dark, Token::Bg),
        road: token(Theme::Dark, Token::SurfaceRaised),
        road_edge: token(Theme::Dark, Token::Border),
        lane: token(Theme::Dark, Token::Info),
        junction: token(Theme::Dark, Token::Warning),
        poi: token(Theme::Dark, Token::Success),
        route: token(Theme::Dark, Token::Accent),
        label_background: token(Theme::Dark, Token::Surface),
        label_text: token(Theme::Dark, Token::TextPrimary),
    };
    context.target.fill_rect(
        0,
        0,
        context.target.width,
        context.target.height,
        palette.background,
    );

    // Pools of light are painted before the hierarchy, never by brightening
    // the entire surface. Their low alpha retains road and label separation.
    for entity in &context.region.entities {
        let point = match entity {
            AnyEntity::Junction(junction) => Some(junction.geometry.point),
            AnyEntity::PlaceOfInterest(poi) if super::vector::numeric_suffix(&poi.id) % 20 == 0 => {
                Some(poi.geometry.point)
            }
            _ => None,
        };
        if let Some(point) = point {
            let at = context.project(point);
            fill_circle(
                context.target,
                at,
                9,
                token(Theme::Dark, Token::Warning),
                22,
            );
            fill_circle(context.target, at, 4, token(Theme::Dark, Token::Info), 20);
            context.report.illumination_sources += 1;
        }
    }
    super::vector::draw_transport(context, palette, true);
    super::vector::draw_camera_marker(context);
    context.report.status = Some("Night palette; labels audited at 4.5:1 minimum");
}
