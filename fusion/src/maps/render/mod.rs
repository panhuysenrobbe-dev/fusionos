//! ATLAS render pipeline: nine modes over the one Commit 1 seeded region.
//!
//! Every mode uses Phase 2 surfaces, typography, semantic tokens, glass and
//! shadows. Camera state lives in `RenderSession`, never in a mode, so switching
//! cannot reset position or heading. No mode loads an additional fixture.
//!
//! Commit 3 scope deviations caused by the existing fixture are explicit:
//! satellite/terrain pixels are deterministic schematic rasters (not sourced
//! imagery/elevation), and City 3D heights are visual fixture-derived extrusion
//! rather than claimed measured heights. Photoreal exploration requires an
//! ImageryAsset marked `reconstructed`; otherwise it falls back to mode 5.
//! Indoor draws Floor entities only and never invents an absent layout.

pub mod city3d;
pub mod globe;
pub mod hybrid;
pub mod indoor;
pub mod night;
pub mod satellite;
pub mod terrain;
pub mod vector;

use crate::maps::model::entity::AnyEntity;
use crate::maps::model::geometry::Point;
use crate::maps::model::{PerformanceTier, SeededRegion};
use crate::maps::positioning::gnss_fixture::GnssFixGeometry;
use crate::ui::compositor::Rect;
use crate::ui::font_ui::{self, Weight};
use crate::ui::surface::SurfaceMut;
use crate::ui::{glass, settings, text, theme};
use alloc::string::String;
use alloc::vec::Vec;

pub const REGION_WIDTH_M: u32 = 15_000;
pub const REGION_HEIGHT_M: u32 = 15_000;
pub const T1_RENDER_TARGET_MS: u64 = 16;
pub const T2_RENDER_TARGET_MS: u64 = 33;
pub const T3_RENDER_TARGET_MS: u64 = 200;
pub const CAMERA_REFERENCE: Point = Point::new(1_200, 1_800);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderMode {
    Vector,
    Satellite,
    Hybrid,
    Terrain,
    City3D,
    Night,
    Globe,
    Indoor,
    PhotorealExploration,
}

impl RenderMode {
    pub const ALL: [Self; 9] = [
        Self::Vector,
        Self::Satellite,
        Self::Hybrid,
        Self::Terrain,
        Self::City3D,
        Self::Night,
        Self::Globe,
        Self::Indoor,
        Self::PhotorealExploration,
    ];

    pub const fn number(self) -> u8 {
        match self {
            Self::Vector => 1,
            Self::Satellite => 2,
            Self::Hybrid => 3,
            Self::Terrain => 4,
            Self::City3D => 5,
            Self::Night => 6,
            Self::Globe => 7,
            Self::Indoor => 8,
            Self::PhotorealExploration => 9,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Vector => "Vector",
            Self::Satellite => "Satellite",
            Self::Hybrid => "Hybrid",
            Self::Terrain => "Terrain",
            Self::City3D => "City 3D",
            Self::Night => "Night",
            Self::Globe => "Globe",
            Self::Indoor => "Indoor",
            Self::PhotorealExploration => "Photoreal exploration",
        }
    }
}

/// Geographic coordinates use the Commit 2 fixture's equirectangular origin.
/// No mode mutates these values or owns a second camera copy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub lat: f64,
    pub lng: f64,
    pub heading: f32,
    pub zoom_milli: u32,
}

impl Camera {
    pub fn seeded() -> Self {
        GnssFixGeometry::from_point(Point::new(7_500, 7_500), 90.0, 0.0).into()
    }

    pub fn local_anchor(self) -> Point {
        GnssFixGeometry::from(self).local_point()
    }

    /// Shared ground projection for every mode. Height and globe displacement
    /// are mode-local additions; the geographic anchor and heading marker are
    /// always computed here and are therefore invariant across a switch.
    pub fn project(self, world: Point, width: u32, height: u32) -> ScreenPoint {
        Projection::new(self, width, height).project(world)
    }

    pub fn heading_marker(self, width: u32, height: u32) -> ScreenPoint {
        let (sin, cos) = heading_sin_cos(self.heading);
        ScreenPoint {
            x: width as i32 / 2 + sin / 500,
            y: height as i32 / 2 + 8 - cos / 500,
        }
    }
}

/// Immutable per-frame projection. Caching the geographic anchor, heading and
/// scale avoids repeating floating-point coordinate conversion for every road
/// vertex and building corner; the integer projection arithmetic is unchanged.
#[derive(Clone, Copy)]
struct Projection {
    anchor: Point,
    sin: i32,
    cos: i32,
    scale: i64,
    center_x: i32,
    center_y: i32,
}

impl Projection {
    fn new(camera: Camera, width: u32, height: u32) -> Self {
        let (sin, cos) = heading_sin_cos(camera.heading);
        let usable_w = width.saturating_sub(24).max(1);
        let usable_h = height.saturating_sub(48).max(1);
        let fit = (i64::from(usable_w) * 1_000 / i64::from(REGION_WIDTH_M))
            .min(i64::from(usable_h) * 1_000 / i64::from(REGION_HEIGHT_M));
        let scale = (fit * i64::from(camera.zoom_milli.max(100)) / 1_000).max(1);
        Self {
            anchor: camera.local_anchor(),
            sin,
            cos,
            scale,
            center_x: width as i32 / 2,
            center_y: height as i32 / 2 + 8,
        }
    }

    fn project(self, world: Point) -> ScreenPoint {
        let dx = i64::from(world.x_m - self.anchor.x_m);
        let dy = i64::from(world.y_m - self.anchor.y_m);
        let rx = (dx * i64::from(self.cos) - dy * i64::from(self.sin)) / 10_000;
        let ry = (dx * i64::from(self.sin) + dy * i64::from(self.cos)) / 10_000;
        ScreenPoint {
            x: self.center_x + (rx * self.scale / 1_000) as i32,
            y: self.center_y + (ry * self.scale / 1_000) as i32,
        }
    }
}

impl From<GnssFixGeometry> for Camera {
    fn from(fix: GnssFixGeometry) -> Self {
        Self {
            lat: fix.lat,
            lng: fix.lng,
            heading: fix.hdg,
            zoom_milli: 1_000,
        }
    }
}

impl From<Camera> for GnssFixGeometry {
    fn from(camera: Camera) -> Self {
        Self {
            lat: camera.lat,
            lng: camera.lng,
            hdg: camera.heading,
            accuracy_m: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

impl ScreenPoint {
    pub fn pixel_delta(self, other: Self) -> u32 {
        self.x.abs_diff(other.x).max(self.y.abs_diff(other.y))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LabelSample {
    pub text: String,
    pub foreground: u32,
    pub background: u32,
    pub contrast_milli: u32,
    pub at: ScreenPoint,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FurnitureStats {
    pub intersections: usize,
    pub crosswalks: usize,
    pub traffic_lights: usize,
    pub stop_signs: usize,
    pub medians: usize,
    pub bollards: usize,
    pub lane_dividers: usize,
}

#[derive(Clone, Debug)]
pub struct RenderReport {
    pub requested_mode: RenderMode,
    pub effective_mode: RenderMode,
    pub camera: Camera,
    pub anchor_px: ScreenPoint,
    pub heading_marker_px: ScreenPoint,
    pub camera_reference_px: ScreenPoint,
    pub tier: PerformanceTier,
    pub consumed_entities: usize,
    pub region_width_m: u32,
    pub region_height_m: u32,
    pub labels: Vec<LabelSample>,
    pub building_count: usize,
    pub landmark_mesh_count: usize,
    pub furniture: FurnitureStats,
    pub illumination_sources: usize,
    pub occluded_buildings: usize,
    pub occlusion_alpha: u8,
    pub enabled: bool,
    pub status: Option<&'static str>,
}

impl RenderReport {
    fn new(mode: RenderMode, camera: Camera, tier: PerformanceTier, w: u32, h: u32) -> Self {
        Self {
            requested_mode: mode,
            effective_mode: mode,
            camera,
            anchor_px: ScreenPoint {
                x: w as i32 / 2,
                y: h as i32 / 2 + 8,
            },
            heading_marker_px: camera.heading_marker(w, h),
            camera_reference_px: camera.project(CAMERA_REFERENCE, w, h),
            tier,
            consumed_entities: 0,
            region_width_m: 0,
            region_height_m: 0,
            labels: Vec::new(),
            building_count: 0,
            landmark_mesh_count: 0,
            furniture: FurnitureStats::default(),
            illumination_sources: 0,
            occluded_buildings: 0,
            occlusion_alpha: u8::MAX,
            enabled: true,
            status: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Occlusion {
    pub camera: Point,
    pub maneuver: Point,
    /// Milliseconds relative to the maneuver: T-8000 through T+2000.
    pub relative_ms: i64,
}

pub struct RenderSession {
    mode: RenderMode,
    camera: Camera,
}

impl RenderSession {
    pub const fn new(mode: RenderMode, camera: Camera) -> Self {
        Self { mode, camera }
    }

    pub const fn mode(&self) -> RenderMode {
        self.mode
    }

    pub const fn camera(&self) -> Camera {
        self.camera
    }

    /// Only the discriminator changes. The camera is not even mutably borrowed.
    pub fn switch_mode(&mut self, mode: RenderMode) {
        self.mode = mode;
    }

    pub fn render(
        &self,
        target: &mut SurfaceMut,
        region: &SeededRegion,
        tier: PerformanceTier,
        occlusion: Option<Occlusion>,
    ) -> RenderReport {
        render(self.mode, self.camera, target, region, tier, occlusion)
    }
}

pub struct Context<'a, 'b, 'c> {
    pub target: &'a mut SurfaceMut<'b>,
    pub region: &'c SeededRegion,
    projection: Projection,
    pub report: &'a mut RenderReport,
}

impl Context<'_, '_, '_> {
    pub fn project(&self, point: Point) -> ScreenPoint {
        self.projection.project(point)
    }
}

pub fn render(
    mode: RenderMode,
    camera: Camera,
    target: &mut SurfaceMut,
    region: &SeededRegion,
    tier: PerformanceTier,
    occlusion: Option<Occlusion>,
) -> RenderReport {
    let mut report = RenderReport::new(mode, camera, tier, target.width, target.height);
    inspect_region(region, &mut report);
    let projection = Projection::new(camera, target.width, target.height);
    let mut context = Context {
        target,
        region,
        projection,
        report: &mut report,
    };
    match mode {
        RenderMode::Vector => vector::render(&mut context),
        RenderMode::Satellite => satellite::render(&mut context),
        RenderMode::Hybrid => hybrid::render(&mut context),
        RenderMode::Terrain => terrain::render(&mut context),
        RenderMode::City3D => city3d::render(&mut context, occlusion),
        RenderMode::Night => night::render(&mut context),
        RenderMode::Globe => globe::render(&mut context),
        RenderMode::Indoor => indoor::render(&mut context),
        RenderMode::PhotorealExploration => {
            if has_reconstructed_imagery(region) {
                // Reconstruction is the only eligible photoreal substrate. The
                // visualizer still uses deterministic local pixels, never a
                // network image or an invented real-world photograph.
                satellite::render(&mut context);
                city3d::render(&mut context, occlusion);
                context.report.effective_mode = RenderMode::PhotorealExploration;
                context.report.status = Some("Reconstructed imagery exploration");
            } else {
                city3d::render(&mut context, occlusion);
                context.report.effective_mode = RenderMode::City3D;
                context.report.status = Some("No reconstructed imagery; using mode 5 City 3D");
            }
        }
    }
    draw_chrome(&mut context);
    report
}

fn inspect_region(region: &SeededRegion, report: &mut RenderReport) {
    // This full pass is intentional for every mode, including disabled Indoor:
    // all nine consume the same region and its canonical entity provenance.
    report.consumed_entities = region.entities.len();
    for entity in &region.entities {
        if let AnyEntity::Region(area) = entity {
            for point in &area.geometry.0.exterior {
                report.region_width_m = report.region_width_m.max(point.x_m.max(0) as u32);
                report.region_height_m = report.region_height_m.max(point.y_m.max(0) as u32);
            }
        }
    }
}

fn has_reconstructed_imagery(region: &SeededRegion) -> bool {
    region.entities.iter().any(|entity| match entity {
        AnyEntity::ImageryAsset(asset) => asset.geometry.reconstructed,
        _ => false,
    })
}

pub(crate) fn token(theme_kind: theme::Theme, value: theme::Token) -> u32 {
    theme::color(theme_kind, theme::Accent::Blue, value)
}

pub(crate) fn current_token(value: theme::Token) -> u32 {
    settings::token_color(value)
}

pub(crate) fn blend(background: u32, foreground: u32, alpha: u8) -> u32 {
    if alpha == u8::MAX {
        return foreground;
    }
    let a = u32::from(alpha);
    let inverse = 255 - a;
    let channel = |shift: u32| {
        let fg = (foreground >> shift) & 0xff;
        let bg = (background >> shift) & 0xff;
        ((fg * a + bg * inverse + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub(crate) fn blend_pixel(target: &mut SurfaceMut, at: ScreenPoint, color: u32, alpha: u8) {
    // Opaque geometry dominates the map hot path. Avoid a read-back and channel
    // blending when the source completely replaces the destination; transparent
    // pixels need no work at all. This preserves the T1/T2/T3 timing contracts.
    if alpha == 0 {
        return;
    }
    if alpha == u8::MAX {
        target.put_pixel(at.x, at.y, color);
        return;
    }
    if let Some(background) = target.get_pixel(at.x, at.y) {
        target.put_pixel(at.x, at.y, blend(background, color, alpha));
    }
}

pub(crate) fn fill_rect_alpha(target: &mut SurfaceMut, rect: Rect, color: u32, alpha: u8) {
    let Some(rect) = rect.intersect(Rect::new(0, 0, target.width, target.height)) else {
        return;
    };
    if alpha == u8::MAX {
        target.fill_rect(rect.x, rect.y, rect.w, rect.h, color);
        return;
    }
    if alpha == 0 {
        return;
    }
    for y in rect.y..rect.y + rect.h as i32 {
        for x in rect.x..rect.x + rect.w as i32 {
            blend_pixel(target, ScreenPoint { x, y }, color, alpha);
        }
    }
}

pub(crate) fn draw_line(
    target: &mut SurfaceMut,
    start: ScreenPoint,
    end: ScreenPoint,
    color: u32,
    thickness: i32,
    alpha: u8,
) {
    let dx = (end.x - start.x).abs();
    let sx = if start.x < end.x { 1 } else { -1 };
    let dy = -(end.y - start.y).abs();
    let sy = if start.y < end.y { 1 } else { -1 };
    let mut error = dx + dy;
    let (mut x, mut y) = (start.x, start.y);
    let radius = (thickness.max(1) - 1) / 2;
    loop {
        for oy in -radius..=radius {
            for ox in -radius..=radius {
                blend_pixel(
                    target,
                    ScreenPoint {
                        x: x + ox,
                        y: y + oy,
                    },
                    color,
                    alpha,
                );
            }
        }
        if x == end.x && y == end.y {
            break;
        }
        let twice = 2 * error;
        if twice >= dy {
            error += dy;
            x += sx;
        }
        if twice <= dx {
            error += dx;
            y += sy;
        }
    }
}

pub(crate) fn draw_polyline(
    target: &mut SurfaceMut,
    points: &[ScreenPoint],
    color: u32,
    thickness: i32,
    alpha: u8,
) {
    for segment in points.windows(2) {
        draw_line(target, segment[0], segment[1], color, thickness, alpha);
    }
}

/// Scanline fill for the small polygons emitted by the map modes. The fixed
/// intersection array keeps drawing allocation-free; report labels are the only
/// per-frame allocations in this pipeline.
pub(crate) fn fill_polygon(target: &mut SurfaceMut, points: &[ScreenPoint], color: u32, alpha: u8) {
    if points.len() < 3 {
        return;
    }
    let min_y = points.iter().map(|point| point.y).min().unwrap_or(0).max(0);
    let max_y = points
        .iter()
        .map(|point| point.y)
        .max()
        .unwrap_or(-1)
        .min(target.height as i32 - 1);
    for y in min_y..=max_y {
        let mut intersections = [0i32; 24];
        let mut count = 0usize;
        for index in 0..points.len() {
            let a = points[index];
            let b = points[(index + 1) % points.len()];
            if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
                if count == intersections.len() {
                    continue;
                }
                let numerator = i64::from(b.x - a.x) * i64::from(y - a.y);
                intersections[count] = a.x + (numerator / i64::from(b.y - a.y)) as i32;
                count += 1;
            }
        }
        intersections[..count].sort_unstable();
        for pair in intersections[..count].chunks_exact(2) {
            let start = pair[0].max(0);
            let end = pair[1].min(target.width as i32 - 1);
            for x in start..=end {
                blend_pixel(target, ScreenPoint { x, y }, color, alpha);
            }
        }
    }
}

pub(crate) fn fill_circle(
    target: &mut SurfaceMut,
    center: ScreenPoint,
    radius: i32,
    color: u32,
    alpha: u8,
) {
    let radius = radius.max(0);
    for y in -radius..=radius {
        for x in -radius..=radius {
            if x * x + y * y <= radius * radius {
                blend_pixel(
                    target,
                    ScreenPoint {
                        x: center.x + x,
                        y: center.y + y,
                    },
                    color,
                    alpha,
                );
            }
        }
    }
}

pub(crate) fn draw_label(
    context: &mut Context,
    at: ScreenPoint,
    label: &str,
    foreground: u32,
    background: u32,
) {
    let foreground = theme::accessible_text(foreground, background);
    let contrast_milli = theme::contrast_ratio_milli(foreground, background);
    let width = text::measure_text(font_ui::TAB_LABEL, label) + 4;
    let height = font_ui::TAB_LABEL.height() + 4;
    let x =
        at.x.clamp(0, (context.target.width as i32 - width as i32).max(0));
    let y = at.y.clamp(
        28,
        (context.target.height as i32 - height as i32 - 18).max(28),
    );
    let rect = Rect::new(x, y, width, height);
    fill_rect_alpha(
        context.target,
        Rect::new(x + 1, y + 2, width, height),
        current_token(theme::Token::Shadow),
        100,
    );
    context.target.fill_rect(x, y, width, height, background);
    text::draw_text(
        context.target,
        x + 2,
        y + 2,
        font_ui::TAB_LABEL,
        Weight::Regular,
        foreground,
        label,
    );
    context.report.labels.push(LabelSample {
        text: String::from(label),
        foreground,
        background,
        contrast_milli,
        at: ScreenPoint {
            x: rect.x,
            y: rect.y,
        },
    });
}

fn draw_chrome(context: &mut Context) {
    // A small real Phase 2 glass swatch supplies material and elevation without
    // blurring map labels. All text remains on a known AA-audited backdrop.
    let swatch = Rect::new(5, 5, 24, 20);
    glass::render_glass(swatch, 0).draw(context.target);
    let foreground = current_token(theme::Token::TextPrimary);
    let background = current_token(theme::Token::SurfaceRaised);
    draw_label(
        context,
        ScreenPoint { x: 33, y: 5 },
        context.report.requested_mode.label(),
        foreground,
        background,
    );
    if let Some(status) = context.report.status {
        draw_label(
            context,
            ScreenPoint {
                x: 5,
                y: context.target.height as i32 - 19,
            },
            status,
            foreground,
            background,
        );
    }
}

/// Sixteen-segment fixed-point sine/cosine. Heading interpolation is shared by
/// every projection and does not use platform floating-point trigonometry.
fn heading_sin_cos(heading: f32) -> (i32, i32) {
    const SIN: [i32; 17] = [
        0, 3_827, 7_071, 9_238, 10_000, 9_238, 7_071, 3_827, 0, -3_827, -7_071, -9_238, -10_000,
        -9_238, -7_071, -3_827, 0,
    ];
    let normalized = ((heading % 360.0) + 360.0) % 360.0;
    let position = normalized * 16.0 / 360.0;
    let index = position as usize;
    let fraction = ((position - index as f32) * 10_000.0) as i32;
    let sin = SIN[index] + (SIN[index + 1] - SIN[index]) * fraction / 10_000;
    let cos_index = (index + 4) % 16;
    let cos = SIN[cos_index] + (SIN[cos_index + 1] - SIN[cos_index]) * fraction / 10_000;
    (sin, cos)
}
