#[cfg(target_arch = "riscv64")]
use core::sync::atomic::{AtomicU8, Ordering};

pub const MODE_COUNT: usize = 9;
pub const MAPS_MIN_WIDTH: usize = 240;
pub const MAPS_MIN_HEIGHT: usize = 240;
pub const MAPS_MIN_FRAMEBUFFER_BYTES: usize = MAPS_MIN_WIDTH * MAPS_MIN_HEIGHT * 4;
pub const SEEDED_MAP_DATA: &[u8] = b"F3MAP1|seeded-15km|v1|checksum=0x5A|EOM";

pub trait RasterTarget {
    fn size(&self) -> (i32, i32);
    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, alpha: u8);
    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, thickness: i32, alpha: u8);
    fn triangle(&mut self, p0: (i32, i32), p1: (i32, i32), p2: (i32, i32), color: u32, alpha: u8);
    fn circle(&mut self, cx: i32, cy: i32, r: i32, color: u32, alpha: u8);
    fn text(&mut self, x: i32, y: i32, scale: i32, color: u32, label: &str);
}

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
    pub const ALL: [Self; MODE_COUNT] = [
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

    pub const fn index(self) -> u8 {
        match self {
            Self::Vector => 0,
            Self::Satellite => 1,
            Self::Hybrid => 2,
            Self::Terrain => 3,
            Self::City3D => 4,
            Self::Night => 5,
            Self::Globe => 6,
            Self::Indoor => 7,
            Self::PhotorealExploration => 8,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Vector => "2D MAP",
            Self::Satellite => "SATELLITE",
            Self::Hybrid => "HYBRID",
            Self::Terrain => "TERRAIN",
            Self::City3D => "3D CITY",
            Self::Night => "NIGHT",
            Self::Globe => "GLOBE",
            Self::Indoor => "INDOOR",
            Self::PhotorealExploration => "PHOTOREAL EXPLORATION",
        }
    }

    pub const fn from_index(index: u8) -> Self {
        match index {
            1 => Self::Satellite,
            2 => Self::Hybrid,
            3 => Self::Terrain,
            4 => Self::City3D,
            5 => Self::Night,
            6 => Self::Globe,
            7 => Self::Indoor,
            8 => Self::PhotorealExploration,
            _ => Self::Vector,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapError {
    InvalidFramebuffer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

const MAX_ROADS: usize = 6;
const MAX_POINTS_PER_ROAD: usize = 8;
const MAX_BUILDINGS: usize = 24;
const MAX_POIS: usize = 16;

#[derive(Clone, Copy)]
struct Road {
    points: [Point; MAX_POINTS_PER_ROAD],
    len: usize,
}

const EMPTY_ROAD: Road = Road {
    points: [Point::new(0, 0); MAX_POINTS_PER_ROAD],
    len: 0,
};

#[derive(Clone, Copy)]
struct Building {
    center: Point,
    w: i32,
    h: i32,
    height: i32,
}

const EMPTY_BUILDING: Building = Building {
    center: Point::new(0, 0),
    w: 0,
    h: 0,
    height: 0,
};

#[derive(Clone, Copy)]
pub struct MapData {
    roads: [Road; MAX_ROADS],
    road_count: usize,
    buildings: [Building; MAX_BUILDINGS],
    building_count: usize,
    pois: [Point; MAX_POIS],
    poi_count: usize,
    bounds: i32,
}

impl MapData {
    pub fn from_bytes(bytes: Option<&[u8]>) -> Option<Self> {
        let source = match bytes {
            Some(value) => value,
            None => return None,
        };
        if !same_bytes(source, SEEDED_MAP_DATA) {
            return None;
        }
        Some(Self::seeded())
    }

    fn seeded() -> Self {
        const ROAD_0: [Point; 5] = [
            Point::new(80, 180),
            Point::new(300, 180),
            Point::new(500, 220),
            Point::new(720, 220),
            Point::new(940, 180),
        ];
        const ROAD_1: [Point; 4] = [
            Point::new(160, 70),
            Point::new(160, 360),
            Point::new(180, 650),
            Point::new(180, 930),
        ];
        const ROAD_2: [Point; 4] = [
            Point::new(420, 80),
            Point::new(430, 360),
            Point::new(410, 650),
            Point::new(450, 930),
        ];
        const ROAD_3: [Point; 4] = [
            Point::new(720, 60),
            Point::new(700, 340),
            Point::new(740, 640),
            Point::new(720, 940),
        ];
        const ROAD_4: [Point; 6] = [
            Point::new(50, 520),
            Point::new(250, 520),
            Point::new(500, 500),
            Point::new(700, 540),
            Point::new(860, 540),
            Point::new(960, 500),
        ];
        const ROAD_5: [Point; 5] = [
            Point::new(80, 780),
            Point::new(280, 760),
            Point::new(500, 780),
            Point::new(720, 760),
            Point::new(930, 780),
        ];
        const ROADS: [&[Point]; MAX_ROADS] = [&ROAD_0, &ROAD_1, &ROAD_2, &ROAD_3, &ROAD_4, &ROAD_5];

        let mut result = Self {
            roads: [EMPTY_ROAD; MAX_ROADS],
            road_count: 0,
            buildings: [EMPTY_BUILDING; MAX_BUILDINGS],
            building_count: 0,
            pois: [Point::new(0, 0); MAX_POIS],
            poi_count: 0,
            bounds: 1_000,
        };

        for (road_index, points) in ROADS.iter().copied().enumerate() {
            if road_index >= MAX_ROADS {
                break;
            }
            let len = points.len().min(MAX_POINTS_PER_ROAD);
            if let Some(road) = result.roads.get_mut(road_index) {
                road.len = 0;
                for (point_index, point) in points.iter().take(len).enumerate() {
                    if let Some(slot) = road.points.get_mut(point_index) {
                        *slot = *point;
                        road.len = road.len.saturating_add(1);
                    }
                }
            }
            result.road_count = road_index.saturating_add(1);
        }

        let mut index = 0usize;
        while index < MAX_BUILDINGS {
            let row = index / 6;
            let col = index % 6;
            let x = 120 + col as i32 * 140 + (index as i32 % 3) * 11;
            let y = 130 + row as i32 * 190 + (index as i32 % 5) * 7;
            if let Some(slot) = result.buildings.get_mut(index) {
                *slot = Building {
                    center: Point::new(x, y),
                    w: 38 + (index as i32 % 4) * 8,
                    h: 28 + (index as i32 % 3) * 6,
                    height: 24 + (index as i32 % 9) * 12,
                };
            }
            index = index.saturating_add(1);
        }
        result.building_count = MAX_BUILDINGS;

        let mut index = 0usize;
        while index < MAX_POIS {
            let x = 100 + (index as i32 % 4) * 240 + (index as i32 % 3) * 17;
            let y = 120 + (index as i32 / 4) * 220 + (index as i32 % 5) * 13;
            if let Some(slot) = result.pois.get_mut(index) {
                *slot = Point::new(x, y);
            }
            index = index.saturating_add(1);
        }
        result.poi_count = MAX_POIS;
        result
    }
}

#[derive(Clone, Copy)]
pub struct MapsApp {
    mode: RenderMode,
    data: Option<MapData>,
}

impl MapsApp {
    pub fn new(mode: RenderMode, bytes: Option<&[u8]>) -> Self {
        Self {
            mode,
            data: MapData::from_bytes(bytes),
        }
    }

    pub fn mode(&self) -> RenderMode {
        self.mode
    }

    pub fn toggle_mode(&mut self) -> RenderMode {
        let index = self.mode.index().saturating_add(1) % MODE_COUNT as u8;
        self.mode = RenderMode::from_index(index);
        self.mode
    }

    pub fn has_map_data(&self) -> bool {
        self.data.is_some()
    }

    pub fn render<T: RasterTarget>(&self, target: &mut T) -> Result<(), MapError> {
        let (width, height) = target.size();
        if width <= 0 || height <= 0 {
            return Err(MapError::InvalidFramebuffer);
        }
        match self.data {
            Some(ref data) => draw_mode(target, data, self.mode),
            None => draw_no_data(target),
        }
        Ok(())
    }
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut index = 0usize;
    while index < a.len() {
        match (a.get(index), b.get(index)) {
            (Some(&left), Some(&right)) if left == right => {}
            _ => return false,
        }
        index = index.saturating_add(1);
    }
    true
}

pub fn framebuffer_bytes(width: usize, height: usize) -> Option<usize> {
    let row = match width.checked_mul(4) {
        Some(value) => value,
        None => return None,
    };
    row.checked_mul(height)
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    land: u32,
    water: u32,
    road: u32,
    road_edge: u32,
    accent: u32,
    text: u32,
    muted: u32,
    roof: u32,
    roof_side: u32,
    shadow: u32,
    error: u32,
}

fn palette(mode: RenderMode) -> Palette {
    match mode {
        RenderMode::Night => Palette {
            bg: 0xFF08_0B_16,
            land: 0xFF12_1B_2A,
            water: 0xFF0B_2A_3A,
            road: 0xFF3A_44_58,
            road_edge: 0xFF1A_20_30,
            accent: 0xFF62_D0_FF,
            text: 0xFFF2_F6_FF,
            muted: 0xFF95_A3_B8,
            roof: 0xFF2D_3A_50,
            roof_side: 0xFF20_2A_3C,
            shadow: 0xFF00_00_00,
            error: 0xFFFF_6B_6B,
        },
        RenderMode::Satellite | RenderMode::Hybrid | RenderMode::PhotorealExploration => Palette {
            bg: 0xFF0D_1A_16,
            land: 0xFF2B_4A_2A,
            water: 0xFF13_3A_57,
            road: 0xFFD9_CB_A6,
            road_edge: 0xFF5A_53_42,
            accent: 0xFFFF_D1_66,
            text: 0xFFF5_F7_EF,
            muted: 0xFFB8_C4_A8,
            roof: 0xFFC5_8B_55,
            roof_side: 0xFF6E_4C_33,
            shadow: 0xFF00_00_00,
            error: 0xFFFF_6B_6B,
        },
        RenderMode::Terrain => Palette {
            bg: 0xFFE9_E0_C8,
            land: 0xFFB8_CB_8A,
            water: 0xFF78_A6_B8,
            road: 0xFFF7_F4_EA,
            road_edge: 0xFF6E_6A_58,
            accent: 0xFFB4_5F_06,
            text: 0xFF22_24_1D,
            muted: 0xFF60_63_56,
            roof: 0xFFD9_A0_66,
            roof_side: 0xFF8A_5A_38,
            shadow: 0xFF55_44_33,
            error: 0xFFB3_2D_2D,
        },
        _ => Palette {
            bg: 0xFFF4_F1_E8,
            land: 0xFFD8_E7_C8,
            water: 0xFF9E_CB_E5,
            road: 0xFFFF_FFFF,
            road_edge: 0xFF92_98_9E,
            accent: 0xFF22_77_D1,
            text: 0xFF1B_23_2E,
            muted: 0xFF67_70_7C,
            roof: 0xFFD5_DA_E2,
            roof_side: 0xFF9B_A3_AF,
            shadow: 0xFF76_7C_84,
            error: 0xFFC9_3A_3A,
        },
    }
}

struct Projector {
    width: i32,
    height: i32,
    scale: i64,
    half_extent: i64,
}

impl Projector {
    fn new(width: i32, height: i32, bounds: i32) -> Self {
        let safe_bounds = i64::from(bounds.max(1));
        let usable_w = i64::from((width - 48).max(1));
        let usable_h = i64::from((height - 96).max(1));
        let fit = usable_w.min(usable_h).max(1);
        Self {
            width,
            height,
            scale: fit.saturating_mul(1_000) / safe_bounds,
            half_extent: safe_bounds / 2,
        }
    }

    fn project(&self, point: Point) -> (i32, i32) {
        let dx = i64::from(point.x) - self.half_extent;
        let dy = i64::from(point.y) - self.half_extent;
        let x = i64::from(self.width) / 2 + dx.saturating_mul(self.scale) / 1_000;
        let y = i64::from(self.height) / 2 + dy.saturating_mul(self.scale) / 1_000;
        (x as i32, y as i32)
    }
}

fn draw_mode<T: RasterTarget>(target: &mut T, data: &MapData, mode: RenderMode) {
    let p = palette(mode);
    let (width, height) = target.size();
    let projector = Projector::new(width, height, data.bounds);

    match mode {
        RenderMode::Vector => {
            fill_background(target, p.bg);
            draw_grid(target, p.land, 80);
            draw_roads(target, data, &projector, p);
            draw_pois(target, data, &projector, p);
            draw_header(target, mode, "VECTOR ROADS AND POIS");
        }
        RenderMode::Satellite => {
            fill_background(target, p.bg);
            draw_satellite_tiles(target, p);
            draw_roads(target, data, &projector, p);
            draw_header(target, mode, "SCHEMATIC SATELLITE TILES");
        }
        RenderMode::Hybrid => {
            fill_background(target, p.bg);
            draw_satellite_tiles(target, p);
            draw_grid(target, p.road_edge, 160);
            draw_roads(target, data, &projector, p);
            draw_pois(target, data, &projector, p);
            draw_header(target, mode, "VECTOR OVER RASTER");
        }
        RenderMode::Terrain => {
            fill_background(target, p.bg);
            draw_terrain(target, &projector, p);
            draw_roads(target, data, &projector, p);
            draw_header(target, mode, "SCHEMATIC CONTOURS");
        }
        RenderMode::City3D => {
            fill_background(target, p.bg);
            draw_grid(target, p.land, 80);
            draw_roads(target, data, &projector, p);
            draw_city3d(target, data, &projector, p);
            draw_header(target, mode, "FIXTURE-DERIVED EXTRUSION");
        }
        RenderMode::Night => {
            fill_background(target, p.bg);
            draw_night_glows(target, data, &projector, p);
            draw_grid(target, p.land, 80);
            draw_roads(target, data, &projector, p);
            draw_pois(target, data, &projector, p);
            draw_header(target, mode, "NIGHT PALETTE");
        }
        RenderMode::Globe => {
            fill_background(target, p.bg);
            draw_globe(target, data, &projector, p);
            draw_header(target, mode, "SEEDED URBAN GLOBE");
        }
        RenderMode::Indoor => {
            fill_background(target, p.bg);
            draw_grid(target, p.land, 48);
            draw_indoor(target, p);
            draw_header(target, mode, "NO FLOOR FIXTURE");
        }
        RenderMode::PhotorealExploration => {
            fill_background(target, p.bg);
            draw_satellite_tiles(target, p);
            draw_roads(target, data, &projector, p);
            draw_city3d(target, data, &projector, p);
            draw_header(target, mode, "NO RECONSTRUCTED IMAGERY; CITY 3D FALLBACK");
        }
    }
}

fn fill_background<T: RasterTarget>(target: &mut T, color: u32) {
    let (width, height) = target.size();
    target.fill_rect(0, 0, width, height, color, 255);
}

fn draw_header<T: RasterTarget>(target: &mut T, mode: RenderMode, status: &'static str) {
    let (width, _height) = target.size();
    let p = palette(mode);
    target.fill_rect(0, 0, width, 32, p.bg, 230);
    target.text(8, 8, 2, p.text, mode.label());
    let status_x = (width / 2).max(8);
    target.text(status_x, 10, 1, p.muted, status);
    target.line(0, 31, width, 31, p.road_edge, 1, 180);
}

fn draw_no_data<T: RasterTarget>(target: &mut T) {
    let (width, height) = target.size();
    let bg = 0xFF14_18_24;
    let tile = 0xFF22_2C_3E;
    let text = 0xFFF6_F8_FF;
    let muted = 0xFFA8_B4_C8;
    let error = 0xFFFF_6B_6B;
    target.fill_rect(0, 0, width, height, bg, 255);
    target.fill_rect(12, 12, width.saturating_sub(24), height.saturating_sub(24), tile, 255);
    draw_grid(target, 0xFF35_42_5C, 48);
    target.fill_rect(24, 24, width.saturating_sub(48), 96, 0xFF0E_12_1C, 220);
    target.text(40, 40, 3, error, "NO MAP DATA");
    target.text(40, 76, 1, text, "Missing or corrupt map data");
    target.text(40, 96, 1, muted, "F3 safe default tile");
}

fn draw_grid<T: RasterTarget>(target: &mut T, color: u32, step: i32) {
    let (width, height) = target.size();
    let step = step.max(8);
    let mut x = 0i32;
    while x < width {
        target.line(x, 0, x, height, color, 1, 60);
        x = x.saturating_add(step);
    }
    let mut y = 0i32;
    while y < height {
        target.line(0, y, width, y, color, 1, 60);
        y = y.saturating_add(step);
    }
}

fn draw_satellite_tiles<T: RasterTarget>(target: &mut T, p: Palette) {
    const TILE_COLORS: [u32; 3] = [0xFF21_4A_2C, 0xFF37_5B_31, 0xFF12_3B_58];
    let (width, height) = target.size();
    let tile = 96i32;
    let mut y = 32i32;
    while y < height {
        let mut x = 0i32;
        while x < width {
            let tx = x / tile;
            let ty = y / tile;
            let phase = ((tx * 37 + ty * 61 + tx * ty * 3) % 3) as usize;
            let color = match TILE_COLORS.get(phase) {
                Some(&value) => value,
                None => p.land,
            };
            target.fill_rect(x, y, tile, tile, color, 255);
            target.line(x, y, x.saturating_add(tile), y, p.water, 1, 90);
            target.line(x, y, x, y.saturating_add(tile), p.water, 1, 90);
            x = x.saturating_add(tile);
        }
        y = y.saturating_add(tile);
    }
}

fn draw_terrain<T: RasterTarget>(target: &mut T, projector: &Projector, p: Palette) {
    let mut band = 0i32;
    while band < 7 {
        let x = 100 + band * 140;
        let left = projector.project(Point::new(x - 120, 120 + band * 80));
        let apex = projector.project(Point::new(x, 460 + band * 30));
        let right = projector.project(Point::new(x + 160, 120 + band * 80));
        let color = if band % 2 == 0 { p.land } else { p.water };
        target.triangle(left, apex, right, color, 70);
        band = band.saturating_add(1);
    }
    let mut line = 0i32;
    while line < 12 {
        let mut previous: Option<(i32, i32)> = None;
        let mut step = 0i32;
        while step < 10 {
            let x = step * 110;
            let y = 60 + line * 78 + ((step * step + line * 7) % 5 - 2) * 10;
            let point = projector.project(Point::new(x, y));
            if let Some(old) = previous {
                target.line(old.0, old.1, point.0, point.1, p.road_edge, 1, 150);
            }
            previous = Some(point);
            step = step.saturating_add(1);
        }
        line = line.saturating_add(1);
    }
}

fn draw_roads<T: RasterTarget>(target: &mut T, data: &MapData, projector: &Projector, p: Palette) {
    let mut road_index = 0usize;
    while road_index < data.road_count {
        if let Some(road) = data.roads.get(road_index) {
            let mut previous: Option<(i32, i32)> = None;
            let mut point_index = 0usize;
            while point_index < road.len {
                if let Some(point) = road.points.get(point_index) {
                    let screen = projector.project(*point);
                    if let Some(old) = previous {
                        target.line(old.0, old.1, screen.0, screen.1, p.road_edge, 5, 255);
                        target.line(old.0, old.1, screen.0, screen.1, p.road, 3, 255);
                    }
                    previous = Some(screen);
                }
                point_index = point_index.saturating_add(1);
            }
        }
        road_index = road_index.saturating_add(1);
    }
}

fn draw_pois<T: RasterTarget>(target: &mut T, data: &MapData, projector: &Projector, p: Palette) {
    let mut index = 0usize;
    while index < data.poi_count {
        if let Some(point) = data.pois.get(index) {
            let at = projector.project(*point);
            target.circle(at.0, at.1, 4, p.accent, 255);
            if index % 4 == 0 {
                target.text(at.0.saturating_add(6), at.1.saturating_sub(8), 1, p.text, "POI");
            }
        }
        index = index.saturating_add(1);
    }
}

fn draw_city3d<T: RasterTarget>(target: &mut T, data: &MapData, projector: &Projector, p: Palette) {
    let mut index = 0usize;
    while index < data.building_count {
        if let Some(building) = data.buildings.get(index) {
            let center = projector.project(building.center);
            let w = building.w.max(4);
            let h = building.h.max(4);
            let lift = 4 + building.height / 12;
            let shift = lift / 3;
            let x0 = center.0 - w / 2;
            let x1 = center.0 + w / 2;
            let y0 = center.1 - h / 2;
            let y1 = center.1 + h / 2;
            let b0 = (x0, y0);
            let b1 = (x1, y0);
            let b2 = (x1, y1);
            let _b3 = (x0, y1);
            let t0 = (x0 + shift, y0 - lift);
            let t1 = (x1 + shift, y0 - lift);
            let t2 = (x1 + shift, y1 - lift);
            let t3 = (x0 + shift, y1 - lift);
            target.triangle((b0.0 + 2, b0.1 + 2), (b1.0 + 2, b1.1 + 2), (b2.0 + 2, b2.1 + 2), p.shadow, 60);
            target.triangle(b0, b1, t1, p.roof_side, 255);
            target.triangle(b0, t1, t0, p.roof_side, 255);
            target.triangle(b1, b2, t2, p.roof_side, 255);
            target.triangle(b1, t2, t1, p.roof_side, 255);
            target.triangle(t0, t1, t2, p.roof, 255);
            target.triangle(t0, t2, t3, p.roof, 255);
            target.line(t0.0, t0.1, t1.0, t1.1, p.text, 1, 220);
            target.line(t1.0, t1.1, t2.0, t2.1, p.text, 1, 220);
            target.line(t2.0, t2.1, t3.0, t3.1, p.text, 1, 220);
            target.line(t3.0, t3.1, t0.0, t0.1, p.text, 1, 220);
        }
        index = index.saturating_add(1);
    }
}

fn draw_night_glows<T: RasterTarget>(target: &mut T, data: &MapData, projector: &Projector, p: Palette) {
    let mut index = 0usize;
    while index < data.poi_count {
        if let Some(point) = data.pois.get(index) {
            let at = projector.project(*point);
            target.circle(at.0, at.1, 26 + (index as i32 % 3) * 6, p.accent, 22);
            target.circle(at.0, at.1, 8, p.road, 44);
        }
        index = index.saturating_add(1);
    }
}

fn draw_globe<T: RasterTarget>(target: &mut T, data: &MapData, projector: &Projector, p: Palette) {
    let (width, height) = target.size();
    let center = (width / 2, height / 2);
    let radius = (width.min(height) / 3).max(20);
    if radius <= 20 {
        target.text(16, 48, 1, p.error, "GLOBE TOO SMALL");
        return;
    }
    target.circle(center.0, center.1, radius + 2, p.shadow, 180);
    target.circle(center.0, center.1, radius, p.water, 255);
    target.circle(center.0, center.1, radius - 3, p.land, 255);
    draw_globe_grid(target, center, radius, p.road_edge);
    draw_globe_roads(target, data, projector, center, radius, p);
}

fn draw_globe_grid<T: RasterTarget>(target: &mut T, center: (i32, i32), radius: i32, color: u32) {
    let mut fraction = -2i32;
    while fraction <= 2 {
        let offset = fraction * radius / 3;
        let half = integer_sqrt((radius * radius - offset * offset).max(0) as u32) as i32;
        target.line(center.0 - half, center.1 + offset, center.0 + half, center.1 + offset, color, 1, 110);
        target.line(center.0 + offset, center.1 - half, center.0 + offset, center.1 + half, color, 1, 110);
        fraction = fraction.saturating_add(1);
    }
}

fn draw_globe_roads<T: RasterTarget>(
    target: &mut T,
    data: &MapData,
    projector: &Projector,
    center: (i32, i32),
    radius: i32,
    p: Palette,
) {
    let mut road_index = 0usize;
    while road_index < data.road_count {
        if let Some(road) = data.roads.get(road_index) {
            let mut previous: Option<(i32, i32)> = None;
            let mut point_index = 0usize;
            while point_index < road.len {
                if let Some(point) = road.points.get(point_index) {
                    let flat = projector.project(*point);
                    let at = globe_project(flat, center, radius);
                    if let Some(old) = previous {
                        target.line(old.0, old.1, at.0, at.1, p.road, 2, 255);
                    }
                    previous = Some(at);
                }
                point_index = point_index.saturating_add(1);
            }
        }
        road_index = road_index.saturating_add(1);
    }
}

fn globe_project(point: (i32, i32), center: (i32, i32), radius: i32) -> (i32, i32) {
    let radius64 = i64::from(radius.max(1));
    let dx = i64::from(point.0 - center.0);
    let dy = i64::from(point.1 - center.1);
    let x = dx.saturating_mul(radius64) / 100;
    let flat_y = dy.saturating_mul(radius64) / 140;
    let inside = (radius64 * radius64 - x * x - flat_y * flat_y).max(0);
    let curvature = i64::from(integer_sqrt(inside.min(u32::MAX as i64) as u32));
    (
        center.0.saturating_add(x as i32),
        center.1.saturating_add(flat_y as i32).saturating_sub((curvature / 5) as i32),
    )
}

fn draw_indoor<T: RasterTarget>(target: &mut T, p: Palette) {
    let (width, height) = target.size();
    let panel_w = width.saturating_sub(48).max(1);
    target.fill_rect(24, height / 2 - 44, panel_w, 88, p.bg, 230);
    target.text(40, height / 2 - 28, 2, p.text, "INDOOR: NO FLOOR DATA");
    target.text(40, height / 2 + 4, 1, p.muted, "No inferred rooms or corridors");
    target.line(24, height / 2 - 44, width.saturating_sub(24), height / 2 - 44, p.error, 1, 180);
}

fn integer_sqrt(value: u32) -> u32 {
    if value == 0 {
        return 0;
    }
    let mut x = value;
    let mut y = x.saturating_add(1) / 2;
    while y < x {
        x = y;
        y = x.saturating_add(value / x) / 2;
    }
    x
}

#[cfg(target_arch = "riscv64")]
static MODE: AtomicU8 = AtomicU8::new(0);

#[cfg(target_arch = "riscv64")]
pub fn render_frame(
    base: usize,
    width: usize,
    height: usize,
    stride_bytes: usize,
    data: Option<&[u8]>,
    cycle: bool,
) -> Result<RenderMode, MapError> {
    let count = MODE_COUNT as u8;
    let current = MODE.load(Ordering::Relaxed) % count;
    let index = if cycle { current.saturating_add(1) % count } else { current };
    if cycle {
        MODE.store(index, Ordering::Relaxed);
    }
    let mode = RenderMode::from_index(index);
    let mut canvas = match unsafe { crate::f3_raster::Canvas::new(base, width, height, stride_bytes) } {
        Ok(value) => value,
        Err(_) => return Err(MapError::InvalidFramebuffer),
    };
    let app = MapsApp::new(mode, data);
    app.render(&mut canvas)?;
    Ok(mode)
}

#[cfg(target_arch = "riscv64")]
pub fn launch_frame(
    base: usize,
    width: usize,
    height: usize,
    stride_bytes: usize,
) -> Result<RenderMode, MapError> {
    render_frame(base, width, height, stride_bytes, Some(SEEDED_MAP_DATA), false)
}

#[cfg(target_arch = "riscv64")]
pub fn cycle_frame(
    base: usize,
    width: usize,
    height: usize,
    stride_bytes: usize,
) -> Result<RenderMode, MapError> {
    render_frame(base, width, height, stride_bytes, Some(SEEDED_MAP_DATA), true)
}