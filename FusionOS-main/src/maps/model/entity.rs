//! Complete ATLAS entity catalogue and deterministic round-trip codec.
//!
//! Every concrete entity is `MapEntity<GeometryType>`. Geometry contains no id,
//! provenance, source, timestamp, or confidence fields; those remain canonical
//! on the Commit 0 wrapper, including for the exact Lane schema.

use super::geometry::{Bounds, GeometryError, Point, Polygon, Polyline};
use super::junction::{JunctionControl, JunctionGeometry};
use super::lane::{LaneDirection, LaneGeometry, LaneRestriction};
use super::place::{PlaceCategory, PlaceGeometry};
use crate::maps::provenance::{MapEntity, Provenance, ProvenanceError, ProvenanceKind, Timestamp};
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

macro_rules! tuple_geometry {
    ($name:ident($inner:ty)) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name(pub $inner);

        impl GeometryCodec for $name {
            fn encode(&self, output: &mut String) {
                self.0.encode(output);
            }

            fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
                Ok(Self(<$inner>::decode(fields)?))
            }
        }
    };
}

tuple_geometry!(CountryGeometry(Polygon));
tuple_geometry!(RegionGeometry(Polygon));
tuple_geometry!(CityGeometry(Polygon));
tuple_geometry!(NeighbourhoodGeometry(Polygon));
tuple_geometry!(BuildingGeometry(Polygon));
tuple_geometry!(AddressGeometry(Point));
tuple_geometry!(RoadGeometry(Polyline));
tuple_geometry!(CarriagewayGeometry(Polyline));
tuple_geometry!(RampGeometry(RoadSegmentGeometry));
tuple_geometry!(BridgeGeometry(RoadSegmentGeometry));
tuple_geometry!(TunnelGeometry(RoadSegmentGeometry));
tuple_geometry!(PedestrianCrossingGeometry(Polyline));

#[derive(Clone, Debug, PartialEq)]
pub struct BuildingEntranceGeometry {
    pub point: Point,
    pub level: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FloorGeometry {
    pub area: Polygon,
    pub level: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoadSegmentGeometry {
    pub polyline: Polyline,
    pub length_m: u32,
    pub lane_count: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrafficSignalGeometry {
    pub point: Point,
    pub signalized: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoadSignGeometry {
    pub point: Point,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParkingFacilityGeometry {
    pub area: Polygon,
    pub capacity: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChargingStationGeometry {
    pub point: Point,
    pub connectors: u8,
    pub power_kw: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransitStopGeometry {
    pub point: Point,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RouteGeometry {
    pub polyline: Polyline,
    pub distance_m: u64,
    pub duration_s: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RouteInstructionGeometry {
    pub point: Point,
    pub text: String,
    pub distance_m: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrafficIncidentGeometry {
    pub polyline: Polyline,
    pub description: String,
    pub severity: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoadRestrictionGeometry {
    pub polyline: Polyline,
    pub restriction: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageryAssetGeometry {
    pub bounds: Bounds,
    pub uri: String,
    pub reconstructed: bool,
}

macro_rules! entity_catalogue {
    ($($variant:ident($geometry:ty)),+ $(,)?) => {
        $(pub type $variant = MapEntity<$geometry>;)+

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum EntityKind {
            $($variant),+
        }

        impl EntityKind {
            pub const ALL: [Self; 28] = [$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant)),+
                }
            }

            pub fn from_str(value: &str) -> Option<Self> {
                match value {
                    $(stringify!($variant) => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        #[derive(Clone, Debug, PartialEq)]
        pub enum AnyEntity {
            $($variant($variant)),+
        }

        $(impl From<$variant> for AnyEntity {
            fn from(entity: $variant) -> Self {
                Self::$variant(entity)
            }
        })+

        impl AnyEntity {
            pub const fn kind(&self) -> EntityKind {
                match self {
                    $(Self::$variant(_) => EntityKind::$variant),+
                }
            }

            pub fn id(&self) -> &str {
                match self {
                    $(Self::$variant(entity) => &entity.id),+
                }
            }

            pub fn provenance(&self) -> &Provenance {
                match self {
                    $(Self::$variant(entity) => &entity.provenance),+
                }
            }

            pub fn as_lane(&self) -> Option<&Lane> {
                match self {
                    Self::Lane(lane) => Some(lane),
                    _ => None,
                }
            }

            pub fn serialize(&self) -> String {
                match self {
                    $(Self::$variant(entity) => serialize_typed(EntityKind::$variant, entity)),+
                }
            }

            pub fn deserialize(record: &str) -> Result<Self, CodecError> {
                let mut fields = Fields::new(record)?;
                fields.expect("ATLAS1")?;
                let kind = EntityKind::from_str(fields.next()?.as_ref())
                    .ok_or(CodecError::UnknownEntity)?;
                let id = fields.next()?.into_owned();
                let provenance_kind = ProvenanceKind::from_label(fields.next()?.as_ref())
                    .ok_or(CodecError::InvalidEnum)?;
                let source = fields.next()?.into_owned();
                let updated_at = Timestamp::from_unix_ms(parse(&mut fields)?);
                let confidence = parse(&mut fields)?;
                let provenance = Provenance::new(
                    provenance_kind,
                    source,
                    updated_at,
                    confidence,
                )?;
                let entity = match kind {
                    $(EntityKind::$variant => Self::$variant(MapEntity {
                        id,
                        geometry: <$geometry>::decode(&mut fields)?,
                        provenance,
                    })),+
                };
                fields.finish()?;
                Ok(entity)
            }
        }
    };
}

entity_catalogue!(
    Country(CountryGeometry),
    Region(RegionGeometry),
    City(CityGeometry),
    Neighbourhood(NeighbourhoodGeometry),
    Address(AddressGeometry),
    Building(BuildingGeometry),
    BuildingEntrance(BuildingEntranceGeometry),
    Floor(FloorGeometry),
    Road(RoadGeometry),
    Carriageway(CarriagewayGeometry),
    RoadSegment(RoadSegmentGeometry),
    Lane(LaneGeometry),
    Junction(JunctionGeometry),
    Ramp(RampGeometry),
    Bridge(BridgeGeometry),
    Tunnel(TunnelGeometry),
    TrafficSignal(TrafficSignalGeometry),
    RoadSign(RoadSignGeometry),
    PedestrianCrossing(PedestrianCrossingGeometry),
    ParkingFacility(ParkingFacilityGeometry),
    ChargingStation(ChargingStationGeometry),
    TransitStop(TransitStopGeometry),
    PlaceOfInterest(PlaceGeometry),
    Route(RouteGeometry),
    RouteInstruction(RouteInstructionGeometry),
    TrafficIncident(TrafficIncidentGeometry),
    RoadRestriction(RoadRestrictionGeometry),
    ImageryAsset(ImageryAssetGeometry),
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecError {
    UnexpectedEnd,
    InvalidRecord,
    TrailingFields,
    UnknownEntity,
    InvalidNumber,
    InvalidBoolean,
    InvalidEnum,
    InvalidEscape,
    TooManyItems,
    Geometry(GeometryError),
    Provenance(ProvenanceError),
}

impl From<GeometryError> for CodecError {
    fn from(error: GeometryError) -> Self {
        Self::Geometry(error)
    }
}

impl From<ProvenanceError> for CodecError {
    fn from(error: ProvenanceError) -> Self {
        Self::Provenance(error)
    }
}

trait GeometryCodec: Sized {
    fn encode(&self, output: &mut String);
    fn decode(fields: &mut Fields) -> Result<Self, CodecError>;
}

fn serialize_typed<G: GeometryCodec>(kind: EntityKind, entity: &MapEntity<G>) -> String {
    let mut output = String::new();
    output.push_str("ATLAS1");
    field(&mut output, kind.as_str());
    field(&mut output, &entity.id);
    field(&mut output, entity.provenance.kind.as_str());
    field(&mut output, &entity.provenance.source);
    display(&mut output, entity.provenance.updated_at.as_unix_ms());
    display(&mut output, entity.provenance.confidence);
    entity.geometry.encode(&mut output);
    output
}

fn field(output: &mut String, value: &str) {
    output.push('|');
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '|' => output.push_str("\\|"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            _ => output.push(character),
        }
    }
}

fn display(output: &mut String, value: impl core::fmt::Display) {
    output.push('|');
    write!(output, "{}", value).expect("String formatting cannot fail");
}

/// Streams delimiter-separated fields directly from a record.
///
/// Ordinary fields borrow their input slices and allocate nothing. A String is
/// created only for a field containing an escape sequence. This avoids the
/// per-record Vec and per-field Strings that exceeded the T3 fixture budget.
struct Fields<'a> {
    record: &'a str,
    position: usize,
    finished: bool,
}

impl<'a> Fields<'a> {
    fn new(record: &'a str) -> Result<Self, CodecError> {
        if record.is_empty() {
            Err(CodecError::InvalidRecord)
        } else {
            Ok(Self {
                record,
                position: 0,
                finished: false,
            })
        }
    }

    fn next(&mut self) -> Result<Cow<'a, str>, CodecError> {
        if self.finished {
            return Err(CodecError::UnexpectedEnd);
        }
        let bytes = self.record.as_bytes();
        let start = self.position;
        let mut segment_start = start;
        let mut cursor = start;
        let mut decoded: Option<String> = None;
        while cursor < bytes.len() {
            match bytes[cursor] {
                b'|' => {
                    let value = match decoded {
                        Some(mut output) => {
                            output.push_str(&self.record[segment_start..cursor]);
                            Cow::Owned(output)
                        }
                        None => Cow::Borrowed(&self.record[start..cursor]),
                    };
                    self.position = cursor + 1;
                    return Ok(value);
                }
                b'\\' => {
                    let output = decoded.get_or_insert_with(String::new);
                    output.push_str(&self.record[segment_start..cursor]);
                    cursor += 1;
                    let escaped = *bytes.get(cursor).ok_or(CodecError::InvalidEscape)?;
                    output.push(match escaped {
                        b'\\' => '\\',
                        b'|' => '|',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        _ => return Err(CodecError::InvalidEscape),
                    });
                    cursor += 1;
                    segment_start = cursor;
                }
                b'\n' | b'\r' => return Err(CodecError::InvalidRecord),
                _ => cursor += 1,
            }
        }
        self.finished = true;
        Ok(match decoded {
            Some(mut output) => {
                output.push_str(&self.record[segment_start..cursor]);
                Cow::Owned(output)
            }
            None => Cow::Borrowed(&self.record[start..cursor]),
        })
    }

    fn expect(&mut self, expected: &str) -> Result<(), CodecError> {
        if self.next()?.as_ref() == expected {
            Ok(())
        } else {
            Err(CodecError::InvalidRecord)
        }
    }

    fn finish(&self) -> Result<(), CodecError> {
        if self.finished {
            Ok(())
        } else {
            Err(CodecError::TrailingFields)
        }
    }
}

fn parse<T: core::str::FromStr>(fields: &mut Fields) -> Result<T, CodecError> {
    fields
        .next()?
        .parse()
        .map_err(|_| CodecError::InvalidNumber)
}

fn boolean(fields: &mut Fields) -> Result<bool, CodecError> {
    match fields.next()?.as_ref() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(CodecError::InvalidBoolean),
    }
}

fn count(fields: &mut Fields) -> Result<usize, CodecError> {
    let count: usize = parse(fields)?;
    if count > 10_000 {
        Err(CodecError::TooManyItems)
    } else {
        Ok(count)
    }
}

impl GeometryCodec for Point {
    fn encode(&self, output: &mut String) {
        display(output, self.x_m);
        display(output, self.y_m);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            x_m: parse(fields)?,
            y_m: parse(fields)?,
        })
    }
}

impl GeometryCodec for Polyline {
    fn encode(&self, output: &mut String) {
        display(output, self.points.len());
        for point in &self.points {
            point.encode(output);
        }
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        let length = count(fields)?;
        let mut points = Vec::with_capacity(length);
        for _ in 0..length {
            points.push(Point::decode(fields)?);
        }
        Ok(Self::new(points)?)
    }
}

impl GeometryCodec for Polygon {
    fn encode(&self, output: &mut String) {
        display(output, self.exterior.len());
        for point in &self.exterior {
            point.encode(output);
        }
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        let length = count(fields)?;
        let mut exterior = Vec::with_capacity(length);
        for _ in 0..length {
            exterior.push(Point::decode(fields)?);
        }
        Ok(Self::new(exterior)?)
    }
}

impl GeometryCodec for Bounds {
    fn encode(&self, output: &mut String) {
        self.min.encode(output);
        self.max.encode(output);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self::new(Point::decode(fields)?, Point::decode(fields)?)?)
    }
}

impl GeometryCodec for RoadSegmentGeometry {
    fn encode(&self, output: &mut String) {
        self.polyline.encode(output);
        display(output, self.length_m);
        display(output, self.lane_count);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            polyline: Polyline::decode(fields)?,
            length_m: parse(fields)?,
            lane_count: parse(fields)?,
        })
    }
}

impl GeometryCodec for BuildingEntranceGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        display(output, self.level);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            level: parse(fields)?,
        })
    }
}

impl GeometryCodec for FloorGeometry {
    fn encode(&self, output: &mut String) {
        self.area.encode(output);
        display(output, self.level);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            area: Polygon::decode(fields)?,
            level: parse(fields)?,
        })
    }
}

impl GeometryCodec for TrafficSignalGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        display(output, self.signalized);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            signalized: boolean(fields)?,
        })
    }
}

impl GeometryCodec for RoadSignGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        field(output, &self.text);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            text: fields.next()?.into_owned(),
        })
    }
}

impl GeometryCodec for ParkingFacilityGeometry {
    fn encode(&self, output: &mut String) {
        self.area.encode(output);
        display(output, self.capacity);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            area: Polygon::decode(fields)?,
            capacity: parse(fields)?,
        })
    }
}

impl GeometryCodec for ChargingStationGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        display(output, self.connectors);
        display(output, self.power_kw);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            connectors: parse(fields)?,
            power_kw: parse(fields)?,
        })
    }
}

impl GeometryCodec for TransitStopGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        field(output, &self.name);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            name: fields.next()?.into_owned(),
        })
    }
}

impl GeometryCodec for RouteGeometry {
    fn encode(&self, output: &mut String) {
        self.polyline.encode(output);
        display(output, self.distance_m);
        display(output, self.duration_s);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            polyline: Polyline::decode(fields)?,
            distance_m: parse(fields)?,
            duration_s: parse(fields)?,
        })
    }
}

impl GeometryCodec for RouteInstructionGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        field(output, &self.text);
        display(output, self.distance_m);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            text: fields.next()?.into_owned(),
            distance_m: parse(fields)?,
        })
    }
}

impl GeometryCodec for TrafficIncidentGeometry {
    fn encode(&self, output: &mut String) {
        self.polyline.encode(output);
        field(output, &self.description);
        display(output, self.severity);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            polyline: Polyline::decode(fields)?,
            description: fields.next()?.into_owned(),
            severity: parse(fields)?,
        })
    }
}

impl GeometryCodec for RoadRestrictionGeometry {
    fn encode(&self, output: &mut String) {
        self.polyline.encode(output);
        field(output, &self.restriction);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            polyline: Polyline::decode(fields)?,
            restriction: fields.next()?.into_owned(),
        })
    }
}

impl GeometryCodec for ImageryAssetGeometry {
    fn encode(&self, output: &mut String) {
        self.bounds.encode(output);
        field(output, &self.uri);
        display(output, self.reconstructed);
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            bounds: Bounds::decode(fields)?,
            uri: fields.next()?.into_owned(),
            reconstructed: boolean(fields)?,
        })
    }
}

impl GeometryCodec for JunctionGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        display(output, self.connected_segments.len());
        for segment in &self.connected_segments {
            field(output, segment);
        }
        field(output, self.control.as_str());
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        let point = Point::decode(fields)?;
        let length = count(fields)?;
        let mut connected_segments = Vec::with_capacity(length);
        for _ in 0..length {
            connected_segments.push(fields.next()?.into_owned());
        }
        let control =
            JunctionControl::from_str(fields.next()?.as_ref()).ok_or(CodecError::InvalidEnum)?;
        Ok(Self {
            point,
            connected_segments,
            control,
        })
    }
}

impl GeometryCodec for PlaceGeometry {
    fn encode(&self, output: &mut String) {
        self.point.encode(output);
        field(output, &self.name);
        field(output, self.category.as_str());
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        Ok(Self {
            point: Point::decode(fields)?,
            name: fields.next()?.into_owned(),
            category: PlaceCategory::from_str(fields.next()?.as_ref())
                .ok_or(CodecError::InvalidEnum)?,
        })
    }
}

impl GeometryCodec for LaneGeometry {
    fn encode(&self, output: &mut String) {
        display(output, self.index);
        field(output, self.direction.as_str());
        display(output, self.is_correct);
        self.polyline.encode(output);
        display(output, self.width_m);
        display(output, self.restrictions.len());
        for restriction in &self.restrictions {
            field(output, restriction.as_str());
        }
    }

    fn decode(fields: &mut Fields) -> Result<Self, CodecError> {
        let index = parse(fields)?;
        let direction =
            LaneDirection::from_str(fields.next()?.as_ref()).ok_or(CodecError::InvalidEnum)?;
        let is_correct = boolean(fields)?;
        let polyline = Polyline::decode(fields)?;
        let width_m = parse(fields)?;
        let length = count(fields)?;
        let mut restrictions = Vec::with_capacity(length);
        for _ in 0..length {
            restrictions.push(
                LaneRestriction::from_str(fields.next()?.as_ref())
                    .ok_or(CodecError::InvalidEnum)?,
            );
        }
        let lane = Self {
            index,
            direction,
            is_correct,
            polyline,
            width_m,
            restrictions,
        };
        lane.validate()?;
        Ok(lane)
    }
}
