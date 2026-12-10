//! ATLAS provenance and map-entity contract.
//!
//! Provenance is data, not a rendering hint: every `MapEntity` contains it by
//! construction. A struct literal that omits the field is a Rust compile error,
//! and the validating constructor rejects invalid confidence or empty sources.
//! Commit 0 ships no Verified production entities; Verified exists only for the
//! closed type contract and synthetic mixed-source tests.

use crate::ui::compositor::Rect;
use crate::ui::font_ui::{self, Weight};
use crate::ui::glass::{self, GlassFrame};
use crate::ui::settings;
use crate::ui::surface::SurfaceMut;
use crate::ui::text;
use crate::ui::theme::Token;
use alloc::string::String;

/// Caller-supplied Unix time in milliseconds. Tests and fixtures never read a
/// hidden wall clock, keeping provenance comparisons deterministic.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct Timestamp(u64);

impl Timestamp {
    pub const fn from_unix_ms(milliseconds: u64) -> Self {
        Self(milliseconds)
    }

    pub const fn as_unix_ms(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProvenanceKind {
    Verified,
    Fixture,
    Estimated,
    Live,
}

impl ProvenanceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::Fixture => "Fixture",
            Self::Estimated => "Estimated",
            Self::Live => "Live",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "Verified" => Some(Self::Verified),
            "Fixture" => Some(Self::Fixture),
            "Estimated" => Some(Self::Estimated),
            "Live" => Some(Self::Live),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProvenanceError {
    EmptySource,
    InvalidConfidence,
}

/// Normative metadata carried by every ATLAS entity.
#[derive(Clone, Debug, PartialEq)]
pub struct Provenance {
    pub kind: ProvenanceKind,
    pub source: String,
    pub updated_at: Timestamp,
    pub confidence: f32,
}

impl Provenance {
    pub fn new(
        kind: ProvenanceKind,
        source: impl Into<String>,
        updated_at: Timestamp,
        confidence: f32,
    ) -> Result<Self, ProvenanceError> {
        let provenance = Self {
            kind,
            source: source.into(),
            updated_at,
            confidence,
        };
        provenance.validate()?;
        Ok(provenance)
    }

    pub fn validate(&self) -> Result<(), ProvenanceError> {
        if self.source.trim().is_empty() {
            return Err(ProvenanceError::EmptySource);
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(ProvenanceError::InvalidConfidence);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntityError {
    EmptyId,
    InvalidProvenance(ProvenanceError),
}

/// The common ATLAS entity envelope used by later concrete geometry types.
/// `provenance` has no default and cannot be omitted from a struct literal.
/// Source, update time, and confidence live in one place rather than being
/// duplicated into potentially inconsistent entity fields.
#[derive(Clone, Debug, PartialEq)]
pub struct MapEntity<G> {
    pub id: String,
    pub geometry: G,
    pub provenance: Provenance,
}

impl<G> MapEntity<G> {
    pub fn new(
        id: impl Into<String>,
        geometry: G,
        provenance: Provenance,
    ) -> Result<Self, EntityError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(EntityError::EmptyId);
        }
        provenance
            .validate()
            .map_err(EntityError::InvalidProvenance)?;
        Ok(Self {
            id,
            geometry,
            provenance,
        })
    }
}

/// Zoom at or below this value displays the compact fixture marker. This is a
/// behavior threshold, not a new Phase 2 color, spacing, or typography token.
pub const FIXTURE_BADGE_MAX_ZOOM: f32 = 12.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewBadge {
    None,
    Fixture,
    MixedSources,
}

impl ViewBadge {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Fixture => "fx",
            Self::MixedSources => "Mixed sources",
        }
    }
}

/// Resolve one badge for the whole view. Mixed sources take priority at every
/// zoom so the warning is persistent; the compact `fx` marker is low-zoom only.
pub fn badge_for<'a>(
    entities: impl IntoIterator<Item = &'a Provenance>,
    zoom: f32,
) -> ViewBadge {
    let mut has_verified = false;
    let mut has_fixture = false;
    for provenance in entities {
        has_verified |= provenance.kind == ProvenanceKind::Verified;
        has_fixture |= provenance.kind == ProvenanceKind::Fixture;
    }
    if has_verified && has_fixture {
        ViewBadge::MixedSources
    } else if has_fixture && zoom <= FIXTURE_BADGE_MAX_ZOOM {
        ViewBadge::Fixture
    } else {
        ViewBadge::None
    }
}

/// Paint a badge with the existing Phase 2 glass recipe and typography. The
/// returned command frame lets QEMU verify that real glass was rendered.
pub fn render_badge(
    target: &mut SurfaceMut,
    rect: Rect,
    badge: ViewBadge,
) -> Option<GlassFrame> {
    if badge == ViewBadge::None || rect.w == 0 || rect.h == 0 {
        return None;
    }
    let frame = glass::render_glass(rect, 0);
    frame.draw(target);
    let label = badge.label();
    let text_width = label.len() as i32 * font_ui::TAB_LABEL.advance() as i32;
    let x = rect.x + (rect.w as i32 - text_width) / 2;
    let y = rect.y + (rect.h as i32 - font_ui::TAB_LABEL.height() as i32) / 2;
    text::draw_text(
        target,
        x,
        y,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        label,
    );
    Some(frame)
}
