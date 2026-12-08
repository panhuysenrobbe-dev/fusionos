//! ATLAS core data model and deterministic regional-fixture loading.

pub mod entity;
pub mod geometry;
pub mod junction;
pub mod lane;
pub mod place;

use crate::maps::fixtures::fixture_file;
use alloc::vec::Vec;
use entity::{AnyEntity, CodecError};

pub const SEEDED_REGION_PATH: &str = "maps/fixtures/urban_15km.atlas";
pub const T3_LOAD_BUDGET_MS: u64 = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PerformanceTier {
    T1,
    T2,
    T3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeededRegion {
    pub entities: Vec<AnyEntity>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RegionStats {
    pub entity_count: usize,
    pub road_length_m: u64,
    pub junction_count: usize,
    pub poi_count: usize,
    pub lane_count: usize,
}

impl SeededRegion {
    pub fn parse(input: &str) -> Result<Self, CodecError> {
        let mut entities = Vec::new();
        for line in input.lines() {
            let record = line.trim();
            if record.is_empty() || record.starts_with('#') {
                continue;
            }
            entities.push(AnyEntity::deserialize(record)?);
        }
        Ok(Self { entities })
    }

    pub fn stats(&self) -> RegionStats {
        let mut stats = RegionStats {
            entity_count: self.entities.len(),
            ..RegionStats::default()
        };
        for entity in &self.entities {
            match entity {
                AnyEntity::RoadSegment(segment) => {
                    stats.road_length_m += segment.geometry.length_m as u64;
                }
                AnyEntity::Junction(_) => stats.junction_count += 1,
                AnyEntity::PlaceOfInterest(_) => stats.poi_count += 1,
                AnyEntity::Lane(_) => stats.lane_count += 1,
                _ => {}
            }
        }
        stats
    }
}

/// Load the same embedded bytes on every tier. The tier parameter makes the
/// performance contract explicit; QEMU measures T3 against the 200 ms budget.
pub fn load_seeded_region(tier: PerformanceTier) -> Result<SeededRegion, CodecError> {
    let fixture = fixture_file(SEEDED_REGION_PATH).ok_or(CodecError::InvalidRecord)?;
    match tier {
        PerformanceTier::T1 | PerformanceTier::T2 | PerformanceTier::T3 => {
            SeededRegion::parse(fixture.contents)
        }
    }
}
