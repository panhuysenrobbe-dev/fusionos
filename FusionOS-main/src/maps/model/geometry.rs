//! Shared ATLAS geometry primitives. Provenance deliberately stays on
//! `MapEntity<G>`; none of these geometry types carries source or confidence.

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Point {
    pub x_m: i32,
    pub y_m: i32,
}

impl Point {
    pub const fn new(x_m: i32, y_m: i32) -> Self {
        Self { x_m, y_m }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeometryError {
    TooFewPoints,
    EmptyBounds,
    InvalidWidth,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Polyline {
    pub points: Vec<Point>,
}

impl Polyline {
    pub fn new(points: Vec<Point>) -> Result<Self, GeometryError> {
        if points.len() < 2 {
            return Err(GeometryError::TooFewPoints);
        }
        Ok(Self { points })
    }

    pub fn validate(&self) -> Result<(), GeometryError> {
        if self.points.len() < 2 {
            Err(GeometryError::TooFewPoints)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Polygon {
    pub exterior: Vec<Point>,
}

impl Polygon {
    pub fn new(exterior: Vec<Point>) -> Result<Self, GeometryError> {
        if exterior.len() < 3 {
            return Err(GeometryError::TooFewPoints);
        }
        Ok(Self { exterior })
    }

    pub fn validate(&self) -> Result<(), GeometryError> {
        if self.exterior.len() < 3 {
            Err(GeometryError::TooFewPoints)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    pub fn new(min: Point, max: Point) -> Result<Self, GeometryError> {
        let bounds = Self { min, max };
        bounds.validate()?;
        Ok(bounds)
    }

    pub fn validate(&self) -> Result<(), GeometryError> {
        if self.min.x_m >= self.max.x_m || self.min.y_m >= self.max.y_m {
            Err(GeometryError::EmptyBounds)
        } else {
            Ok(())
        }
    }

    pub const fn width_m(&self) -> i32 {
        self.max.x_m - self.min.x_m
    }

    pub const fn height_m(&self) -> i32 {
        self.max.y_m - self.min.y_m
    }
}
