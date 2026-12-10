//! Place-of-interest geometry and the seeded fixture's bounded category set.

use super::geometry::Point;
use alloc::string::String;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceCategory {
    Residential,
    Retail,
    Food,
    Civic,
    Health,
    Education,
    Transport,
    Parking,
    Fuel,
    Recreation,
    Other,
}

impl PlaceCategory {
    pub const ALL: [Self; 11] = [
        Self::Residential,
        Self::Retail,
        Self::Food,
        Self::Civic,
        Self::Health,
        Self::Education,
        Self::Transport,
        Self::Parking,
        Self::Fuel,
        Self::Recreation,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Residential => "RESIDENTIAL",
            Self::Retail => "RETAIL",
            Self::Food => "FOOD",
            Self::Civic => "CIVIC",
            Self::Health => "HEALTH",
            Self::Education => "EDUCATION",
            Self::Transport => "TRANSPORT",
            Self::Parking => "PARKING",
            Self::Fuel => "FUEL",
            Self::Recreation => "RECREATION",
            Self::Other => "OTHER",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "RESIDENTIAL" => Some(Self::Residential),
            "RETAIL" => Some(Self::Retail),
            "FOOD" => Some(Self::Food),
            "CIVIC" => Some(Self::Civic),
            "HEALTH" => Some(Self::Health),
            "EDUCATION" => Some(Self::Education),
            "TRANSPORT" => Some(Self::Transport),
            "PARKING" => Some(Self::Parking),
            "FUEL" => Some(Self::Fuel),
            "RECREATION" => Some(Self::Recreation),
            "OTHER" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaceGeometry {
    pub point: Point,
    pub name: String,
    pub category: PlaceCategory,
}
