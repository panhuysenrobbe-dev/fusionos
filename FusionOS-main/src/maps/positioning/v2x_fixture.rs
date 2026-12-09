//! Programmatic 1 Hz V2X signal fixtures and their provenance-gated UI.
//! Signal IDs and positions come directly from the seeded junction entities.

use crate::maps::model::entity::AnyEntity;
use crate::maps::model::geometry::Point;
use crate::maps::model::SeededRegion;
use crate::maps::provenance::{
    EntityError, MapEntity, Provenance, ProvenanceError, ProvenanceKind, Timestamp,
};
use crate::ui::compositor::Rect;
use crate::ui::font_ui::{self, Weight};
use crate::ui::glass::{self, GlassFrame};
use crate::ui::settings;
use crate::ui::surface::SurfaceMut;
use crate::ui::text;
use crate::ui::theme::Token;
use alloc::string::String;
use alloc::vec::Vec;

pub const V2X_FIXTURE_SOURCE: &str = "ATLAS programmatic V2X fixture";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignalState {
    Red,
    Yellow,
    Green,
}

impl SignalState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Red => "RED",
            Self::Yellow => "YELLOW",
            Self::Green => "GREEN",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct V2xSignalGeometry {
    pub signal_id: String,
    pub phase_remaining_s: u8,
    pub current_state: SignalState,
    pub position: Point,
}

pub type V2xSample = MapEntity<V2xSignalGeometry>;

#[derive(Clone, Debug, PartialEq)]
pub struct V2xFixtureStream {
    pub samples: Vec<V2xSample>,
}

impl V2xFixtureStream {
    pub fn sample_at(&self, signal_id: &str, second: u32) -> Option<&V2xSample> {
        self.samples.iter().find(|sample| {
            sample.geometry.signal_id == signal_id
                && sample.provenance.updated_at.as_unix_ms() == u64::from(second) * 1_000
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct V2xCountdownDisplay {
    pub text: String,
    pub provenance_label: &'static str,
}

/// Only Fixture and Verified signals are eligible for presentation. Estimated
/// and Live data cannot manufacture a countdown, and absent data stays absent.
pub fn countdown_display(sample: Option<&V2xSample>) -> Option<V2xCountdownDisplay> {
    let sample = sample?;
    match sample.provenance.kind {
        ProvenanceKind::Fixture | ProvenanceKind::Verified => {}
        ProvenanceKind::Estimated | ProvenanceKind::Live => return None,
    }
    let provenance_label = sample.provenance.kind.as_str();
    Some(V2xCountdownDisplay {
        text: alloc::format!(
            "{} {} {} s",
            provenance_label,
            sample.geometry.current_state.as_str(),
            sample.geometry.phase_remaining_s
        ),
        provenance_label,
    })
}

/// Render through the real Phase 2 glass and typography path. Returning None
/// leaves the target untouched when data is absent or provenance is ineligible.
pub fn render_countdown(
    target: &mut SurfaceMut,
    rect: Rect,
    sample: Option<&V2xSample>,
) -> Option<GlassFrame> {
    let display = countdown_display(sample)?;
    if rect.w == 0 || rect.h == 0 {
        return None;
    }
    let frame = glass::render_glass(rect, 0);
    frame.draw(target);
    let text_width = display.text.len() as i32 * font_ui::TAB_LABEL.advance() as i32;
    let x = rect.x + (rect.w as i32 - text_width) / 2;
    let y = rect.y + (rect.h as i32 - font_ui::TAB_LABEL.height() as i32) / 2;
    text::draw_text(
        target,
        x,
        y,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        &display.text,
    );
    Some(frame)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum V2xFixtureError {
    MissingJunctions,
    InvalidProvenance(ProvenanceError),
    InvalidEntity(EntityError),
}

impl From<ProvenanceError> for V2xFixtureError {
    fn from(error: ProvenanceError) -> Self {
        Self::InvalidProvenance(error)
    }
}

impl From<EntityError> for V2xFixtureError {
    fn from(error: EntityError) -> Self {
        Self::InvalidEntity(error)
    }
}

/// Generate one sample per junction per second. The deterministic 60 s cycle
/// is green for 30 s, yellow for 5 s, then red for 25 s; countdowns never wrap
/// through zero, keeping an absent signal distinct from a displayed zero.
pub fn generate(
    region: &SeededRegion,
    duration_s: u32,
) -> Result<V2xFixtureStream, V2xFixtureError> {
    let mut samples = Vec::new();
    let mut junction_count = 0usize;
    for junction in region.entities.iter().filter_map(|entity| match entity {
        AnyEntity::Junction(junction) => Some(junction),
        _ => None,
    }) {
        junction_count += 1;
        for second in 0..=duration_s {
            let phase = second % 60;
            let (current_state, phase_remaining_s) = match phase {
                0..=29 => (SignalState::Green, 30 - phase),
                30..=34 => (SignalState::Yellow, 35 - phase),
                _ => (SignalState::Red, 60 - phase),
            };
            let provenance = Provenance::new(
                ProvenanceKind::Fixture,
                V2X_FIXTURE_SOURCE,
                Timestamp::from_unix_ms(u64::from(second) * 1_000),
                1.0,
            )?;
            samples.push(MapEntity::new(
                alloc::format!("v2x-{}-{second:06}", junction.id),
                V2xSignalGeometry {
                    signal_id: junction.id.clone(),
                    phase_remaining_s: phase_remaining_s as u8,
                    current_state,
                    position: junction.geometry.point,
                },
                provenance,
            )?);
        }
    }
    if junction_count == 0 {
        return Err(V2xFixtureError::MissingJunctions);
    }
    Ok(V2xFixtureStream { samples })
}
