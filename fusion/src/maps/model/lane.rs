//! Lane geometry and confidence policy. Identity and provenance are supplied
//! by `MapEntity<LaneGeometry>`, never duplicated into this geometry.

use super::geometry::{GeometryError, Polyline};
use crate::maps::provenance::MapEntity;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaneDirection {
    Fwd,
    Left,
    Right,
    UTurn,
}

impl LaneDirection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fwd => "FWD",
            Self::Left => "LEFT",
            Self::Right => "RIGHT",
            Self::UTurn => "UTURN",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "FWD" => Some(Self::Fwd),
            "LEFT" => Some(Self::Left),
            "RIGHT" => Some(Self::Right),
            "UTURN" => Some(Self::UTurn),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaneRestriction {
    Car,
    Bus,
    Bike,
    Ev,
}

impl LaneRestriction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Car => "CAR",
            Self::Bus => "BUS",
            Self::Bike => "BIKE",
            Self::Ev => "EV",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "CAR" => Some(Self::Car),
            "BUS" => Some(Self::Bus),
            "BIKE" => Some(Self::Bike),
            "EV" => Some(Self::Ev),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaneGeometry {
    pub index: u8,
    pub direction: LaneDirection,
    /// Rust spelling of the schema's `isCorrect` field.
    pub is_correct: bool,
    pub polyline: Polyline,
    pub width_m: f32,
    pub restrictions: Vec<LaneRestriction>,
}

impl LaneGeometry {
    pub fn validate(&self) -> Result<(), GeometryError> {
        self.polyline.validate()?;
        if !self.width_m.is_finite() || self.width_m <= 0.0 {
            return Err(GeometryError::InvalidWidth);
        }
        Ok(())
    }
}

pub type Lane = MapEntity<LaneGeometry>;

pub const LANE_HIGHLIGHT_MIN_CONFIDENCE: f32 = 0.7;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaneConfidenceStatus {
    HighlightEligible,
    FlaggedLowConfidence,
}

/// Commit 4 will consume this in-memory classification to exclude uncertain
/// lane geometry from highlighting. Commit 1 performs no highlighting itself.
pub fn confidence_status(lane: &Lane) -> LaneConfidenceStatus {
    if lane.provenance.confidence < LANE_HIGHLIGHT_MIN_CONFIDENCE {
        LaneConfidenceStatus::FlaggedLowConfidence
    } else {
        LaneConfidenceStatus::HighlightEligible
    }
}
