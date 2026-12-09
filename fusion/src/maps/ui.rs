//! ATLAS map UI layered over the nine-mode renderer.
//!
//! `MapUi` owns exactly one `RenderSession` and one optional route. Toggling
//! the mode borrows neither field mutably except the session discriminator, so
//! route geometry, destination text, generation, and camera all survive.
//!
//! The floating search field, mode button, and bottom route card are drawn by
//! the real Phase 2 five-layer glass recipe. Their `GlassFrame`s are returned
//! for pixel/layer inspection; no screenshot-only or substitute material is
//! used. The shared instance is also the `navigate_to` agent-tool destination.

use super::model::entity::AnyEntity;
use super::model::geometry::Point;
use super::model::{load_seeded_region, PerformanceTier, SeededRegion};
use super::render::{self, Camera, RenderMode, RenderReport, RenderSession, ScreenPoint};
use super::routing::{Route, RouteGraph, RoutingError};
use crate::spinlock::IrqSpinLock;
use crate::ui::compositor::Rect;
use crate::ui::font_ui::{self, Weight};
use crate::ui::glass::{self, GlassFrame};
use crate::ui::surface::SurfaceMut;
use crate::ui::theme::Token;
use crate::ui::{settings, text};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MARGIN: i32 = 12;
const TOP_HEIGHT: u32 = 36;
const MODE_WIDTH: u32 = 52;
const CONTROL_GAP: i32 = 8;
const ROUTE_HEIGHT: u32 = 64;
static SHARED_UI: IrqSpinLock<Option<MapUi>> = IrqSpinLock::new(None);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationError {
    FixtureUnavailable,
    EmptyGraph,
    UnknownDestination,
    NoRoute,
}

impl From<RoutingError> for NavigationError {
    fn from(error: RoutingError) -> Self {
        match error {
            RoutingError::UnknownStart | RoutingError::EmptyGraph => Self::EmptyGraph,
            RoutingError::UnknownDestination => Self::UnknownDestination,
            RoutingError::NoPath => Self::NoRoute,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NavigationUpdate {
    pub destination: String,
    pub distance_m: u64,
    pub duration_s: u32,
    pub instruction_count: usize,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MapUiSnapshot {
    pub mode: RenderMode,
    pub camera: Camera,
    pub destination: Option<String>,
    pub route_distance_m: Option<u64>,
    pub route_duration_s: Option<u32>,
    pub route_instruction_count: usize,
    pub route_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapLayout {
    pub search: Rect,
    pub mode_button: Rect,
    pub route_card: Option<Rect>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiAction {
    None,
    ModeChanged(RenderMode),
}

pub struct MapUiReport {
    pub render: RenderReport,
    pub layout: MapLayout,
    pub search_glass: GlassFrame,
    pub mode_glass: GlassFrame,
    pub route_glass: Option<GlassFrame>,
    pub route_visible: bool,
    pub route_generation: u64,
}

pub struct MapUi {
    session: RenderSession,
    route: Option<Route>,
    destination: Option<String>,
    route_generation: u64,
}

impl MapUi {
    pub fn new(camera: Camera) -> Self {
        Self {
            session: RenderSession::new(RenderMode::Vector, camera),
            route: None,
            destination: None,
            route_generation: 0,
        }
    }

    pub fn mode(&self) -> RenderMode {
        self.session.mode()
    }

    pub fn camera(&self) -> Camera {
        self.session.camera()
    }

    pub fn route(&self) -> Option<&Route> {
        self.route.as_ref()
    }

    pub fn destination(&self) -> Option<&str> {
        self.destination.as_deref()
    }

    pub fn route_generation(&self) -> u64 {
        self.route_generation
    }

    /// Cycle 1 -> 2 -> ... -> 9 -> 1. This is the only mode mutation path.
    pub fn toggle_mode(&mut self) -> RenderMode {
        let current = RenderMode::ALL
            .iter()
            .position(|mode| *mode == self.mode())
            .unwrap_or(0);
        let next = RenderMode::ALL[(current + 1) % RenderMode::ALL.len()];
        self.session.switch_mode(next);
        next
    }

    pub fn tap(&mut self, point: ScreenPoint, width: u32, height: u32) -> UiAction {
        let layout = self.layout(width, height);
        if layout.mode_button.contains(point.x, point.y) {
            UiAction::ModeChanged(self.toggle_mode())
        } else {
            UiAction::None
        }
    }

    /// Resolve a seeded POI by exact id or case-insensitive display name, snap
    /// origin and destination to the canonical graph, then run A*.
    pub fn navigate(
        &mut self,
        region: &SeededRegion,
        destination: &str,
    ) -> Result<NavigationUpdate, NavigationError> {
        let destination = resolve_destination(region, destination)?;
        let graph = RouteGraph::from_region(region);
        let origin = graph
            .nearest_node(self.camera().local_anchor())
            .ok_or(NavigationError::EmptyGraph)?;
        let goal = graph
            .nearest_node(destination.point)
            .ok_or(NavigationError::EmptyGraph)?;
        let route = graph.find_route(origin, goal)?;
        let update = NavigationUpdate {
            destination: destination.name.clone(),
            distance_m: route.distance_m,
            duration_s: route.duration_s,
            instruction_count: route.instructions.len(),
            generation: self.route_generation.saturating_add(1),
        };
        self.route = Some(route);
        self.destination = Some(destination.name);
        self.route_generation = update.generation;
        Ok(update)
    }

    pub fn layout(&self, width: u32, height: u32) -> MapLayout {
        let width_i32 = width as i32;
        let mode_width = MODE_WIDTH.min(width / 3).max(1);
        let search_width = (width_i32 - MARGIN * 2 - CONTROL_GAP - mode_width as i32).max(1) as u32;
        let search = Rect::new(MARGIN, MARGIN, search_width, TOP_HEIGHT.min(height));
        let mode_button = Rect::new(
            MARGIN + search_width as i32 + CONTROL_GAP,
            MARGIN,
            mode_width,
            TOP_HEIGHT.min(height),
        );
        let route_card = self.route.as_ref().map(|_| {
            Rect::new(
                MARGIN,
                (height as i32 - MARGIN - ROUTE_HEIGHT as i32).max(0),
                width.saturating_sub((MARGIN * 2) as u32).max(1),
                ROUTE_HEIGHT.min(height),
            )
        });
        MapLayout {
            search,
            mode_button,
            route_card,
        }
    }

    /// Render map first, active route second, and glass controls last.
    pub fn render(
        &self,
        target: &mut SurfaceMut,
        region: &SeededRegion,
        tier: PerformanceTier,
    ) -> MapUiReport {
        let render_report = self.session.render(target, region, tier, None);
        if let Some(route) = &self.route {
            let points = route
                .points
                .iter()
                .map(|point| self.camera().project(*point, target.width, target.height))
                .collect::<Vec<_>>();
            render::draw_polyline(
                target,
                &points,
                settings::token_color(Token::Accent),
                3,
                u8::MAX,
            );
            if let Some(first) = points.first().copied() {
                render::fill_circle(
                    target,
                    first,
                    3,
                    settings::token_color(Token::Success),
                    u8::MAX,
                );
            }
            if let Some(last) = points.last().copied() {
                render::fill_circle(
                    target,
                    last,
                    3,
                    settings::token_color(Token::Error),
                    u8::MAX,
                );
            }
        }

        let layout = self.layout(target.width, target.height);
        let search_glass = glass::render_glass(layout.search, 0);
        search_glass.draw(target);
        let mode_glass = glass::render_glass(layout.mode_button, 0);
        mode_glass.draw(target);
        let route_glass = layout.route_card.map(|rect| {
            let frame = glass::render_glass(rect, 0);
            frame.draw(target);
            frame
        });

        let foreground = settings::token_color(Token::TextPrimary);
        let search_text = self.destination.as_deref().unwrap_or("Search destination");
        draw_fitted_text(target, layout.search, search_text, foreground);
        let mode_label = format!("{}/9", self.mode().number());
        draw_fitted_text(target, layout.mode_button, &mode_label, foreground);
        if let (Some(rect), Some(route)) = (layout.route_card, &self.route) {
            let summary = format!(
                "{} | {} min",
                format_distance(route.distance_m),
                route.duration_s.saturating_add(59) / 60
            );
            draw_fitted_text(
                target,
                Rect::new(rect.x, rect.y, rect.w, 28),
                &summary,
                foreground,
            );
            let instruction = route
                .instructions
                .iter()
                .find(|instruction| instruction.text.starts_with("Turn "))
                .or_else(|| route.instructions.last());
            if let Some(instruction) = instruction {
                draw_fitted_text(
                    target,
                    Rect::new(rect.x, rect.y + 30, rect.w, rect.h.saturating_sub(30)),
                    &instruction.text,
                    foreground,
                );
            }
        }
        MapUiReport {
            render: render_report,
            layout,
            search_glass,
            mode_glass,
            route_glass,
            route_visible: self.route.is_some(),
            route_generation: self.route_generation,
        }
    }

    pub fn snapshot(&self) -> MapUiSnapshot {
        MapUiSnapshot {
            mode: self.mode(),
            camera: self.camera(),
            destination: self.destination.clone(),
            route_distance_m: self.route.as_ref().map(|route| route.distance_m),
            route_duration_s: self.route.as_ref().map(|route| route.duration_s),
            route_instruction_count: self
                .route
                .as_ref()
                .map_or(0, |route| route.instructions.len()),
            route_generation: self.route_generation,
        }
    }
}

struct Destination {
    name: String,
    point: Point,
}

fn resolve_destination(region: &SeededRegion, query: &str) -> Result<Destination, NavigationError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(NavigationError::UnknownDestination);
    }
    region
        .entities
        .iter()
        .filter_map(|entity| match entity {
            AnyEntity::PlaceOfInterest(poi) => Some(poi),
            _ => None,
        })
        .find(|poi| poi.id == query || eq_ascii_case_insensitive(&poi.geometry.name, query))
        .map(|poi| Destination {
            name: poi.geometry.name.clone(),
            point: poi.geometry.point,
        })
        .ok_or(NavigationError::UnknownDestination)
}

fn eq_ascii_case_insensitive(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(left, right)| left.eq_ignore_ascii_case(&right))
}

fn draw_fitted_text(target: &mut SurfaceMut, rect: Rect, label: &str, color: u32) {
    if rect.w < 12 || rect.h < font_ui::TAB_LABEL.height() {
        return;
    }
    let capacity = ((rect.w - 12) / font_ui::TAB_LABEL.advance()).max(1) as usize;
    let fitted = label.chars().take(capacity).collect::<String>();
    text::draw_text(
        target,
        rect.x + 6,
        rect.y + (rect.h as i32 - font_ui::TAB_LABEL.height() as i32) / 2,
        font_ui::TAB_LABEL,
        Weight::Regular,
        color,
        &fitted,
    );
}

fn format_distance(distance_m: u64) -> String {
    if distance_m >= 1_000 {
        format!("{}.{} km", distance_m / 1_000, distance_m % 1_000 / 100)
    } else {
        format!("{} m", distance_m)
    }
}

/// The registry and SYS_TOOL both call this one shared mutation path.
pub fn shared_navigate(destination: &str) -> Result<NavigationUpdate, NavigationError> {
    let region =
        load_seeded_region(PerformanceTier::T3).map_err(|_| NavigationError::FixtureUnavailable)?;
    let mut shared = SHARED_UI.lock();
    let ui = shared.get_or_insert_with(|| MapUi::new(Camera::seeded()));
    ui.navigate(&region, destination)
}

pub fn shared_snapshot() -> Option<MapUiSnapshot> {
    SHARED_UI.lock().as_ref().map(MapUi::snapshot)
}

pub fn shared_reset() {
    *SHARED_UI.lock() = None;
}
