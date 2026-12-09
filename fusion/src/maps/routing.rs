//! Deterministic A* routing over the canonical ATLAS road/junction graph.
//!
//! Road polylines supply directed-cost, bidirectional edges. Junction records
//! supply the other edges through their typed `connected_segments` references;
//! the nearest endpoint of each referenced road is the connector. No routing
//! fixture, invented street, or parallel map topology is introduced.
//!
//! The fixture has no speed-limit or live-traffic records. Estimated time is
//! therefore explicitly based on `ASSUMED_SPEED_MM_PER_S` (30 km/h), not a
//! traffic-aware or measured travel-time claim.

use super::model::entity::AnyEntity;
use super::model::geometry::Point;
use super::model::SeededRegion;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

pub const ASSUMED_SPEED_MM_PER_S: u64 = 8_333; // 30 km/h, rounded down.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoutingError {
    UnknownStart,
    UnknownDestination,
    EmptyGraph,
    NoPath,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteNode {
    pub id: String,
    pub point: Point,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Edge {
    to: usize,
    distance_m: u64,
}

#[derive(Clone, Debug)]
struct RoadRecord {
    id: String,
    nodes: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct RouteGraph {
    nodes: Vec<RouteNode>,
    adjacency: Vec<Vec<Edge>>,
    roads: Vec<RoadRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteInstruction {
    pub point: Point,
    pub text: String,
    /// Distance from the preceding instruction to this maneuver or arrival.
    pub distance_m: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Route {
    pub node_ids: Vec<String>,
    pub points: Vec<Point>,
    pub distance_m: u64,
    pub duration_s: u32,
    pub instructions: Vec<RouteInstruction>,
}

impl RouteGraph {
    pub fn from_region(region: &SeededRegion) -> Self {
        let mut graph = Self {
            nodes: Vec::new(),
            adjacency: Vec::new(),
            roads: Vec::new(),
        };
        graph.add_roads(region);
        graph.add_junctions(region);
        graph
    }

    pub fn nodes(&self) -> &[RouteNode] {
        &self.nodes
    }

    pub fn node_index(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == id)
    }

    pub fn nearest_node(&self, point: Point) -> Option<usize> {
        let mut nearest = None;
        let mut nearest_distance = u64::MAX;
        for (index, node) in self.nodes.iter().enumerate() {
            let distance = geometric_distance(point, node.point);
            // Strict comparison gives deterministic first-seeded-node tie breaks.
            if distance < nearest_distance {
                nearest = Some(index);
                nearest_distance = distance;
            }
        }
        nearest
    }

    /// Find the least-distance path with integer A*. The Euclidean heuristic is
    /// admissible for the seeded fixture, whose road lengths equal geometry.
    pub fn find_route(&self, start: usize, goal: usize) -> Result<Route, RoutingError> {
        if start >= self.nodes.len() {
            return Err(RoutingError::UnknownStart);
        }
        if goal >= self.nodes.len() {
            return Err(RoutingError::UnknownDestination);
        }
        if self.nodes.is_empty() {
            return Err(RoutingError::EmptyGraph);
        }

        let count = self.nodes.len();
        let mut open = vec![false; count];
        let mut closed = vec![false; count];
        let mut g_score = vec![u64::MAX; count];
        let mut came_from = vec![usize::MAX; count];
        let mut came_distance = vec![0_u64; count];
        open[start] = true;
        g_score[start] = 0;

        while let Some(current) = self.lowest_open_score(&open, &g_score, goal) {
            if current == goal {
                return Ok(self.reconstruct(
                    start,
                    goal,
                    &came_from,
                    &came_distance,
                    g_score[goal],
                ));
            }
            open[current] = false;
            closed[current] = true;
            for edge in &self.adjacency[current] {
                if closed[edge.to] {
                    continue;
                }
                let tentative = g_score[current].saturating_add(edge.distance_m);
                if tentative < g_score[edge.to] {
                    came_from[edge.to] = current;
                    came_distance[edge.to] = edge.distance_m;
                    g_score[edge.to] = tentative;
                    open[edge.to] = true;
                }
            }
        }
        Err(RoutingError::NoPath)
    }

    pub fn route_between_ids(&self, start: &str, goal: &str) -> Result<Route, RoutingError> {
        let start = self.node_index(start).ok_or(RoutingError::UnknownStart)?;
        let goal = self
            .node_index(goal)
            .ok_or(RoutingError::UnknownDestination)?;
        self.find_route(start, goal)
    }

    fn add_roads(&mut self, region: &SeededRegion) {
        for segment in region.entities.iter().filter_map(|entity| match entity {
            AnyEntity::RoadSegment(segment) => Some(segment),
            _ => None,
        }) {
            let mut road_nodes = Vec::with_capacity(segment.geometry.polyline.points.len());
            for (index, point) in segment.geometry.polyline.points.iter().enumerate() {
                road_nodes.push(self.add_node(format!("{}:{}", segment.id, index), *point));
            }
            let geometric_lengths = segment
                .geometry
                .polyline
                .points
                .windows(2)
                .map(|pair| geometric_distance(pair[0], pair[1]))
                .collect::<Vec<_>>();
            let geometric_total = geometric_lengths.iter().sum::<u64>().max(1);
            let canonical_length = u64::from(segment.geometry.length_m);
            let mut assigned = 0_u64;
            for index in 0..road_nodes.len().saturating_sub(1) {
                let remaining = canonical_length.saturating_sub(assigned);
                let distance_m = if index + 2 == road_nodes.len() {
                    remaining.max(1)
                } else {
                    (canonical_length * geometric_lengths[index] / geometric_total).max(1)
                };
                assigned = assigned.saturating_add(distance_m);
                self.add_bidirectional(road_nodes[index], road_nodes[index + 1], distance_m);
            }
            self.roads.push(RoadRecord {
                id: segment.id.clone(),
                nodes: road_nodes,
            });
        }
    }

    fn add_junctions(&mut self, region: &SeededRegion) {
        for junction in region.entities.iter().filter_map(|entity| match entity {
            AnyEntity::Junction(junction) => Some(junction),
            _ => None,
        }) {
            let junction_node = self.add_node(junction.id.clone(), junction.geometry.point);
            for road_id in &junction.geometry.connected_segments {
                let Some(road) = self.roads.iter().find(|road| road.id == *road_id) else {
                    continue;
                };
                let Some(endpoint) = road.nodes.iter().copied().min_by_key(|index| {
                    geometric_distance(junction.geometry.point, self.nodes[*index].point)
                }) else {
                    continue;
                };
                let distance_m =
                    geometric_distance(junction.geometry.point, self.nodes[endpoint].point);
                self.add_bidirectional(junction_node, endpoint, distance_m);
            }
        }
    }

    fn add_node(&mut self, id: String, point: Point) -> usize {
        let index = self.nodes.len();
        self.nodes.push(RouteNode { id, point });
        self.adjacency.push(Vec::new());
        index
    }

    fn add_bidirectional(&mut self, a: usize, b: usize, distance_m: u64) {
        self.adjacency[a].push(Edge { to: b, distance_m });
        self.adjacency[b].push(Edge { to: a, distance_m });
    }

    fn lowest_open_score(&self, open: &[bool], g_score: &[u64], goal: usize) -> Option<usize> {
        let goal_point = self.nodes[goal].point;
        let mut best = None;
        let mut best_score = u64::MAX;
        for (index, is_open) in open.iter().enumerate() {
            if !is_open {
                continue;
            }
            let score = g_score[index]
                .saturating_add(geometric_distance(self.nodes[index].point, goal_point));
            if score < best_score {
                best = Some(index);
                best_score = score;
            }
        }
        best
    }

    fn reconstruct(
        &self,
        start: usize,
        goal: usize,
        came_from: &[usize],
        came_distance: &[u64],
        distance_m: u64,
    ) -> Route {
        let mut indices = vec![goal];
        let mut legs = Vec::new();
        let mut current = goal;
        while current != start {
            legs.push(came_distance[current]);
            current = came_from[current];
            indices.push(current);
        }
        indices.reverse();
        legs.reverse();
        let points = indices
            .iter()
            .map(|index| self.nodes[*index].point)
            .collect::<Vec<_>>();
        let node_ids = indices
            .iter()
            .map(|index| self.nodes[*index].id.clone())
            .collect::<Vec<_>>();
        Route {
            node_ids,
            instructions: instructions_for(&points, &legs),
            points,
            distance_m,
            duration_s: estimated_duration_s(distance_m),
        }
    }
}

pub fn estimated_duration_s(distance_m: u64) -> u32 {
    if distance_m == 0 {
        return 0;
    }
    let milliseconds = distance_m.saturating_mul(1_000);
    let seconds = milliseconds.saturating_add(ASSUMED_SPEED_MM_PER_S - 1) / ASSUMED_SPEED_MM_PER_S;
    seconds.max(1).min(u64::from(u32::MAX)) as u32
}

fn instructions_for(points: &[Point], legs: &[u64]) -> Vec<RouteInstruction> {
    let mut instructions = Vec::new();
    let Some(start) = points.first().copied() else {
        return instructions;
    };
    instructions.push(RouteInstruction {
        point: start,
        text: "Start navigation".to_string(),
        distance_m: 0,
    });
    let mut distance_since_instruction = 0_u64;
    for (leg_index, leg_distance) in legs.iter().enumerate() {
        distance_since_instruction = distance_since_instruction.saturating_add(*leg_distance);
        let vertex = leg_index + 1;
        if vertex + 1 == points.len() {
            instructions.push(RouteInstruction {
                point: points[vertex],
                text: "Arrive at destination".to_string(),
                distance_m: display_distance(distance_since_instruction),
            });
            continue;
        }
        let incoming = vector(points[vertex - 1], points[vertex]);
        let outgoing = vector(points[vertex], points[vertex + 1]);
        let cross = incoming.0 * outgoing.1 - incoming.1 * outgoing.0;
        if cross == 0 {
            continue;
        }
        let direction = if cross > 0 { "left" } else { "right" };
        instructions.push(RouteInstruction {
            point: points[vertex],
            text: format!(
                "Turn {} in {} m",
                direction,
                display_distance(distance_since_instruction)
            ),
            distance_m: display_distance(distance_since_instruction),
        });
        distance_since_instruction = 0;
    }
    instructions
}

fn display_distance(distance_m: u64) -> u32 {
    distance_m.min(u64::from(u32::MAX)) as u32
}

fn vector(from: Point, to: Point) -> (i64, i64) {
    (i64::from(to.x_m - from.x_m), i64::from(to.y_m - from.y_m))
}

pub fn geometric_distance(a: Point, b: Point) -> u64 {
    // Take absolute values before widening. Squaring a negative i64 cast
    // directly to u128 overflows even for small negative map coordinates.
    let dx = (i64::from(a.x_m) - i64::from(b.x_m)).unsigned_abs();
    let dy = (i64::from(a.y_m) - i64::from(b.y_m)).unsigned_abs();
    integer_sqrt(
        (u128::from(dx) * u128::from(dx) + u128::from(dy) * u128::from(dy))
            .min(u128::from(u64::MAX)) as u64,
    )
}

fn integer_sqrt(value: u64) -> u64 {
    if value == 0 {
        return 0;
    }
    let mut x = value;
    let mut y = (x / 2).saturating_add(1);
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x
}
