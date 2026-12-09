//! Mode 3: schematic satellite substrate plus the complete vector hierarchy.

use super::{token, Context};
use crate::ui::theme::{Theme, Token};

pub fn render(context: &mut Context) {
    super::satellite::draw_raster(context);
    let palette = super::vector::TransportPalette {
        background: token(Theme::Dark, Token::Bg),
        road: token(Theme::Dark, Token::SurfaceRaised),
        road_edge: token(Theme::Dark, Token::TextSecondary),
        lane: token(Theme::Dark, Token::Warning),
        junction: token(Theme::Dark, Token::Warning),
        poi: token(Theme::Dark, Token::Info),
        route: token(Theme::Dark, Token::Accent),
        label_background: token(Theme::Dark, Token::Surface),
        label_text: token(Theme::Dark, Token::TextPrimary),
    };
    super::vector::draw_transport(context, palette, true);
    super::vector::draw_camera_marker(context);
    context.report.status = Some("Hybrid vector labels over schematic raster");
}
