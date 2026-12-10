//! S4 dead-reckoning over a seeded road track. The input fix and IMU sample
//! use the canonical provenance wrapper; derived positions are explicitly
//! Estimated rather than being mislabeled as fresh fixture observations.

use super::gnss_fixture::{GnssFixGeometry, GnssSample, GnssSampleGeometry, RoadTrack};
use crate::maps::model::SeededRegion;
use crate::maps::provenance::{
    EntityError, MapEntity, Provenance, ProvenanceError, ProvenanceKind, Timestamp,
};

pub const MAX_DEAD_RECKON_GAP_S: u32 = 60;
pub const S4_FIXTURE_SOURCE: &str = "ATLAS deterministic S4 IMU fixture";
pub const S4_ESTIMATE_SOURCE: &str = "ATLAS S4 last-fix plus IMU estimate";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PositioningState {
    Gnss,
    S4DeadReckoning,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImuGeometry {
    pub hdg: f32,
}

pub type ImuSample = MapEntity<ImuGeometry>;

pub fn imu_fixture(hdg: f32, second: u32) -> Result<ImuSample, DeadReckonError> {
    Ok(MapEntity::new(
        alloc::format!("imu-{second:06}"),
        ImuGeometry { hdg },
        Provenance::new(
            ProvenanceKind::Fixture,
            S4_FIXTURE_SOURCE,
            Timestamp::from_unix_ms(u64::from(second) * 1_000),
            1.0,
        )?,
    )?)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeadReckonGeometry {
    pub lat: f64,
    pub lng: f64,
    pub hdg: f32,
}

pub type DeadReckonPosition = MapEntity<DeadReckonGeometry>;

#[derive(Clone, Debug, PartialEq)]
pub struct DeadReckonEstimate {
    pub state: PositioningState,
    pub gap_s: u32,
    pub position: DeadReckonPosition,
}

#[derive(Clone, Debug)]
pub struct DeadReckoner {
    last_fix: GnssSample,
    track: RoadTrack,
}

impl DeadReckoner {
    /// Seed S4 from an actual fix and snap it to the nearest seeded road. A fix
    /// outside its own reported accuracy is rejected rather than drifting from
    /// an arbitrary off-road origin.
    pub fn new(region: &SeededRegion, sample: &GnssSample) -> Result<Self, DeadReckonError> {
        if sample.provenance.kind != ProvenanceKind::Fixture {
            return Err(DeadReckonError::UnsupportedProvenance);
        }
        let GnssSampleGeometry::Fix(last_fix) = sample.geometry else {
            return Err(DeadReckonError::NoLastFix);
        };
        let point = last_fix.local_point();
        let (track, distance_squared) =
            RoadTrack::nearest(region, point).ok_or(DeadReckonError::NoLastFix)?;
        if distance_squared > (last_fix.accuracy_m * last_fix.accuracy_m) as f64 {
            return Err(DeadReckonError::OffRoadFix);
        }
        Ok(Self {
            last_fix: sample.clone(),
            track,
        })
    }

    pub const fn state(&self) -> PositioningState {
        PositioningState::Gnss
    }

    pub const fn track(&self) -> &RoadTrack {
        &self.track
    }

    /// Fuse the last fix, current IMU heading, and caller-retained speed. Each
    /// result is computed from the original fix, avoiding cumulative drift.
    pub fn bridge(
        &self,
        imu: &ImuSample,
        last_known_speed_mps: u32,
        gap_s: u32,
    ) -> Result<DeadReckonEstimate, DeadReckonError> {
        if gap_s > MAX_DEAD_RECKON_GAP_S {
            return Err(DeadReckonError::GapExceeded);
        }
        if imu.provenance.kind != ProvenanceKind::Fixture {
            return Err(DeadReckonError::UnsupportedProvenance);
        }
        if !imu.geometry.hdg.is_finite() {
            return Err(DeadReckonError::InvalidHeading);
        }
        let forward = self.track.heading_deg();
        let reverse = (forward as u32 + 180) % 360;
        let forward_error = angular_distance(imu.geometry.hdg, forward);
        let reverse_error = angular_distance(imu.geometry.hdg, reverse as f32);
        let travel_m = last_known_speed_mps.saturating_mul(gap_s);
        let GnssSampleGeometry::Fix(last_fix) = self.last_fix.geometry else {
            return Err(DeadReckonError::NoLastFix);
        };
        let start_offset_m = self.track.offset_of(last_fix.local_point());
        let offset_m = if forward_error <= 45.0 {
            start_offset_m.saturating_add(travel_m)
        } else if reverse_error <= 45.0 {
            start_offset_m.saturating_sub(travel_m)
        } else {
            return Err(DeadReckonError::WrongTurn);
        };
        let offset_m = offset_m.min(self.track.length_m);
        let hdg = if forward_error <= 45.0 {
            forward
        } else {
            reverse as f32
        };
        let fix = GnssFixGeometry::from_point(self.track.point_at(offset_m), hdg, 0.0);
        let geometry = DeadReckonGeometry {
            lat: fix.lat,
            lng: fix.lng,
            hdg: fix.hdg,
        };
        let confidence = self.last_fix.provenance.confidence * (1.0 - gap_s as f32 / 120.0);
        let position = MapEntity::new(
            alloc::format!("s4-{}-{gap_s:03}", self.track.road_id),
            geometry,
            Provenance::new(
                ProvenanceKind::Estimated,
                S4_ESTIMATE_SOURCE,
                Timestamp::from_unix_ms(
                    self.last_fix
                        .provenance
                        .updated_at
                        .as_unix_ms()
                        .saturating_add(u64::from(gap_s) * 1_000),
                ),
                confidence,
            )?,
        )?;
        Ok(DeadReckonEstimate {
            state: PositioningState::S4DeadReckoning,
            gap_s,
            position,
        })
    }
}

fn angular_distance(left: f32, right: f32) -> f32 {
    let difference = (left - right).abs() % 360.0;
    if difference > 180.0 {
        360.0 - difference
    } else {
        difference
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeadReckonError {
    NoLastFix,
    OffRoadFix,
    GapExceeded,
    InvalidHeading,
    WrongTurn,
    UnsupportedProvenance,
    InvalidProvenance(ProvenanceError),
    InvalidEntity(EntityError),
}

impl From<ProvenanceError> for DeadReckonError {
    fn from(error: ProvenanceError) -> Self {
        Self::InvalidProvenance(error)
    }
}

impl From<EntityError> for DeadReckonError {
    fn from(error: EntityError) -> Self {
        Self::InvalidEntity(error)
    }
}
