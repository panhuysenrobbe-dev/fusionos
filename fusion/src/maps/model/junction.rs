//! Junction geometry. Connected segment IDs are references, not embedded
//! road entities, so each referenced entity retains its own typed provenance.

use super::geometry::Point;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JunctionControl {
    Uncontrolled,
    TrafficSignals,
    StopSign,
    Roundabout,
}

impl JunctionControl {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Uncontrolled => "UNCONTROLLED",
            Self::TrafficSignals => "TRAFFIC_SIGNALS",
            Self::StopSign => "STOP_SIGN",
            Self::Roundabout => "ROUNDABOUT",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "UNCONTROLLED" => Some(Self::Uncontrolled),
            "TRAFFIC_SIGNALS" => Some(Self::TrafficSignals),
            "STOP_SIGN" => Some(Self::StopSign),
            "ROUNDABOUT" => Some(Self::Roundabout),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JunctionGeometry {
    pub point: Point,
    pub connected_segments: Vec<String>,
    pub control: JunctionControl,
}
