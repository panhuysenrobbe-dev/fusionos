//! Deterministic 1 Hz GNSS fixtures generated from the Commit 1 road geometry.
//! No coordinates are stored in a parallel fixture file and no sample carries
//! provenance outside the canonical `MapEntity` wrapper.

use crate::maps::model::entity::AnyEntity;
use crate::maps::model::geometry::Point;
use crate::maps::model::SeededRegion;
use crate::maps::provenance::{
    EntityError, MapEntity, Provenance, ProvenanceError, ProvenanceKind, Timestamp,
};
use alloc::string::String;
use alloc::vec::Vec;

pub const GNSS_FIXTURE_SOURCE: &str = "ATLAS programmatic GNSS fixture";
pub const GNSS_FIXTURE_SPEED_MPS: u32 = 10;
const ORIGIN_LAT: f64 = 52.0;
const ORIGIN_LNG: f64 = 4.0;
const METERS_PER_DEGREE: f64 = 111_111.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GnssMode {
    UrbanCanyon,
    Tunnel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GnssFixGeometry {
    pub lat: f64,
    pub lng: f64,
    pub hdg: f32,
    pub accuracy_m: f32,
}

impl GnssFixGeometry {
    pub fn from_point(point: Point, hdg: f32, accuracy_m: f32) -> Self {
        Self {
            lat: ORIGIN_LAT + point.y_m as f64 / METERS_PER_DEGREE,
            lng: ORIGIN_LNG + point.x_m as f64 / METERS_PER_DEGREE,
            hdg,
            accuracy_m,
        }
    }

    /// Inverse of the fixture's local equirectangular scale. The deliberately
    /// fixed scale avoids platform-dependent trigonometry in the no-std kernel.
    pub fn local_point(self) -> Point {
        Point {
            x_m: ((self.lng - ORIGIN_LNG) * METERS_PER_DEGREE + 0.5) as i32,
            y_m: ((self.lat - ORIGIN_LAT) * METERS_PER_DEGREE + 0.5) as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GnssSampleGeometry {
    Fix(GnssFixGeometry),
    NoFix,
}

pub type GnssSample = MapEntity<GnssSampleGeometry>;

/// One seeded road segment used as the deterministic drive track.
#[derive(Clone, Debug, PartialEq)]
pub struct RoadTrack {
    pub road_id: String,
    pub start: Point,
    pub end: Point,
    pub length_m: u32,
}

impl RoadTrack {
    pub fn first_from_region(region: &SeededRegion) -> Option<Self> {
        region.entities.iter().find_map(|entity| match entity {
            AnyEntity::RoadSegment(segment) if segment.id == "road-000" => {
                let points = &segment.geometry.polyline.points;
                Some(Self {
                    road_id: segment.id.clone(),
                    start: *points.first()?,
                    end: *points.get(1)?,
                    length_m: segment.geometry.length_m,
                })
            }
            _ => None,
        })
    }

    pub fn nearest(region: &SeededRegion, point: Point) -> Option<(Self, f64)> {
        let mut nearest: Option<(Self, f64)> = None;
        for segment in region.entities.iter().filter_map(|entity| match entity {
            AnyEntity::RoadSegment(segment) => Some(segment),
            _ => None,
        }) {
            let points = &segment.geometry.polyline.points;
            let (Some(start), Some(end)) = (points.first(), points.get(1)) else {
                continue;
            };
            let track = Self {
                road_id: segment.id.clone(),
                start: *start,
                end: *end,
                length_m: segment.geometry.length_m,
            };
            let distance_squared = track.distance_squared(point);
            if nearest
                .as_ref()
                .is_none_or(|(_, best)| distance_squared < *best)
            {
                nearest = Some((track, distance_squared));
            }
        }
        nearest
    }

    pub fn point_at(&self, offset_m: u32) -> Point {
        let offset_m = offset_m.min(self.length_m) as i64;
        let length = i64::from(self.length_m.max(1));
        let interpolate = |start: i32, end: i32| {
            (i64::from(start) + (i64::from(end) - i64::from(start)) * offset_m / length) as i32
        };
        Point {
            x_m: interpolate(self.start.x_m, self.end.x_m),
            y_m: interpolate(self.start.y_m, self.end.y_m),
        }
    }

    pub fn offset_of(&self, point: Point) -> u32 {
        let dx = i64::from(self.end.x_m) - i64::from(self.start.x_m);
        let dy = i64::from(self.end.y_m) - i64::from(self.start.y_m);
        let length_squared = (dx * dx + dy * dy).max(1);
        let projection = (i64::from(point.x_m) - i64::from(self.start.x_m)) * dx
            + (i64::from(point.y_m) - i64::from(self.start.y_m)) * dy;
        let clamped = projection.clamp(0, length_squared);
        ((clamped * i64::from(self.length_m) + length_squared / 2) / length_squared) as u32
    }

    pub fn distance_squared(&self, point: Point) -> f64 {
        // Preserve an exact zero for integer points on the segment. Without
        // this integer collinearity path, floating projection can produce a
        // tiny nonzero residual even when the plotted point is exactly on-road.
        let integer_dx = i64::from(self.end.x_m) - i64::from(self.start.x_m);
        let integer_dy = i64::from(self.end.y_m) - i64::from(self.start.y_m);
        let integer_px = i64::from(point.x_m) - i64::from(self.start.x_m);
        let integer_py = i64::from(point.y_m) - i64::from(self.start.y_m);
        let integer_length_squared = (integer_dx * integer_dx + integer_dy * integer_dy).max(1);
        let integer_projection = integer_px * integer_dx + integer_py * integer_dy;
        if integer_px * integer_dy == integer_py * integer_dx
            && (0..=integer_length_squared).contains(&integer_projection)
        {
            return 0.0;
        }
        let dx = integer_dx as f64;
        let dy = integer_dy as f64;
        let length_squared = integer_length_squared as f64;
        let projection = integer_projection as f64 / length_squared;
        let projection = projection.clamp(0.0, 1.0);
        let nearest_x = self.start.x_m as f64 + dx * projection;
        let nearest_y = self.start.y_m as f64 + dy * projection;
        let error_x = point.x_m as f64 - nearest_x;
        let error_y = point.y_m as f64 - nearest_y;
        error_x * error_x + error_y * error_y
    }

    pub fn heading_deg(&self) -> f32 {
        let dx = self.end.x_m - self.start.x_m;
        let dy = self.end.y_m - self.start.y_m;
        if dx.abs() >= dy.abs() {
            if dx >= 0 {
                90.0
            } else {
                270.0
            }
        } else if dy >= 0 {
            180.0
        } else {
            0.0
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GnssFixtureStream {
    pub mode: GnssMode,
    pub track: RoadTrack,
    pub samples: Vec<GnssSample>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GnssFixtureError {
    MissingRoad,
    InvalidProvenance(ProvenanceError),
    InvalidEntity(EntityError),
}

impl From<ProvenanceError> for GnssFixtureError {
    fn from(error: ProvenanceError) -> Self {
        Self::InvalidProvenance(error)
    }
}

impl From<EntityError> for GnssFixtureError {
    fn from(error: EntityError) -> Self {
        Self::InvalidEntity(error)
    }
}

/// Generate one sample per second, including both endpoints of the duration.
/// Urban-canyon accuracy cycles through 8–15 m; tunnel samples have no fix.
pub fn generate(
    region: &SeededRegion,
    mode: GnssMode,
    duration_s: u32,
) -> Result<GnssFixtureStream, GnssFixtureError> {
    let track = RoadTrack::first_from_region(region).ok_or(GnssFixtureError::MissingRoad)?;
    let mut samples = Vec::with_capacity(duration_s as usize + 1);
    for second in 0..=duration_s {
        let offset_m = second.saturating_mul(GNSS_FIXTURE_SPEED_MPS);
        let geometry = match mode {
            GnssMode::UrbanCanyon => GnssSampleGeometry::Fix(GnssFixGeometry::from_point(
                track.point_at(offset_m),
                track.heading_deg(),
                (8 + second % 8) as f32,
            )),
            GnssMode::Tunnel => GnssSampleGeometry::NoFix,
        };
        let provenance = Provenance::new(
            ProvenanceKind::Fixture,
            GNSS_FIXTURE_SOURCE,
            Timestamp::from_unix_ms(u64::from(second) * 1_000),
            1.0,
        )?;
        samples.push(MapEntity::new(
            alloc::format!("gnss-{second:06}"),
            geometry,
            provenance,
        )?);
    }
    Ok(GnssFixtureStream {
        mode,
        track,
        samples,
    })
}
