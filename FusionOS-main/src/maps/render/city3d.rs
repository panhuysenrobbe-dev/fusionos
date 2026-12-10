//! Mode 5: individual 3D building footprints, landmarks and road furniture.
//!
//! The 200 footprints are anchored to the 200 canonical POIs. The fixture has
//! no Building or height records, so `display_height_m` is deterministic visual
//! extrusion only, never a claim of accurate measured real-world height. This
//! is the stricter honest resolution of the height requirement versus the fixed
//! Commit 1 fixture. Ten POIs receive one of ten seeded landmark mesh profiles.

use super::{
    draw_label, draw_line, fill_circle, fill_polygon, token, Context, Occlusion, ScreenPoint,
};
use crate::maps::model::entity::AnyEntity;
use crate::maps::model::geometry::Point;
use crate::maps::model::SeededRegion;
use crate::ui::theme::{Theme, Token};
use alloc::vec::Vec;

pub const LANDMARK_MESH_COUNT: usize = 10;
pub const OCCLUDED_ALPHA: u8 = 38; // round(0.15 * 255)
pub const OCCLUSION_ANIMATION_MS: i64 = 300;
pub const OCCLUSION_START_BEFORE_MS: i64 = 8_300;
pub const OCCLUSION_REACHED_BEFORE_MS: i64 = 8_000;
pub const OCCLUSION_RESTORE_START_AFTER_MS: i64 = 1_700;
pub const OCCLUSION_RESTORED_AFTER_MS: i64 = 2_000;
const VIEW_CORRIDOR_M: i64 = 500;

#[derive(Clone, Debug)]
struct Building<'a> {
    name: &'a str,
    center: Point,
    footprint: [Point; 4],
    display_height_m: u32,
    landmark_profile: Option<u8>,
}

pub fn render(context: &mut Context, occlusion: Option<Occlusion>) {
    let background = token(Theme::Light, Token::BgElevated);
    context.target.fill_rect(
        0,
        0,
        context.target.width,
        context.target.height,
        background,
    );
    let palette = super::vector::TransportPalette {
        background,
        road: token(Theme::Light, Token::Surface),
        road_edge: token(Theme::Light, Token::Border),
        lane: token(Theme::Light, Token::TextTertiary),
        junction: token(Theme::Light, Token::Warning),
        poi: token(Theme::Light, Token::Info),
        route: token(Theme::Light, Token::Accent),
        label_background: token(Theme::Light, Token::SurfaceRaised),
        label_text: token(Theme::Light, Token::TextPrimary),
    };
    super::vector::draw_transport(context, palette, false);

    let mut buildings = buildings(context.region);
    buildings.sort_by_key(|building| building.center.y_m);
    context.report.building_count = buildings.len();
    context.report.landmark_mesh_count = buildings
        .iter()
        .filter(|building| building.landmark_profile.is_some())
        .count();
    if let Some(occlusion) = occlusion {
        context.report.occlusion_alpha = opacity_at(occlusion.relative_ms);
    }
    for building in &buildings {
        let occluded =
            occlusion.is_some_and(|request| between_camera_and_route(request, building.center));
        if occluded {
            context.report.occluded_buildings += 1;
        }
        let alpha = if occluded {
            context.report.occlusion_alpha
        } else {
            u8::MAX
        };
        draw_building(context, building, alpha);
    }
    draw_furniture(context);
    for building in buildings
        .iter()
        .filter(|building| building.landmark_profile.is_some())
    {
        let at = context.project(building.center);
        draw_label(
            context,
            ScreenPoint {
                x: at.x + 3,
                y: at.y - 15,
            },
            building.name,
            palette.label_text,
            palette.label_background,
        );
    }
    super::vector::draw_camera_marker(context);
    context.report.status = Some("200 fixture-derived footprints; display heights only");
}

fn buildings(region: &SeededRegion) -> Vec<Building<'_>> {
    let mut result = Vec::new();
    for poi in region.entities.iter().filter_map(|entity| match entity {
        AnyEntity::PlaceOfInterest(poi) => Some(poi),
        _ => None,
    }) {
        let index = super::vector::numeric_suffix(&poi.id);
        let half_w = 55 + (index * 13 % 35) as i32;
        let half_h = 45 + (index * 17 % 30) as i32;
        let center = poi.geometry.point;
        let landmark_profile = if index % 20 == 0 {
            Some((index / 20) as u8)
        } else {
            None
        };
        result.push(Building {
            name: poi.geometry.name.as_str(),
            center,
            footprint: [
                Point::new(center.x_m - half_w, center.y_m - half_h),
                Point::new(center.x_m + half_w, center.y_m - half_h),
                Point::new(center.x_m + half_w, center.y_m + half_h),
                Point::new(center.x_m - half_w, center.y_m + half_h),
            ],
            display_height_m: 12 + (index * 37 % 85) as u32,
            landmark_profile,
        });
    }
    result
}

fn draw_building(context: &mut Context, building: &Building, alpha: u8) {
    let base = building.footprint.map(|point| context.project(point));
    let lift = 2 + (building.display_height_m / 12) as i32;
    let top = base.map(|point| ScreenPoint {
        x: point.x + lift / 3,
        y: point.y - lift,
    });
    let shadow = base.map(|point| ScreenPoint {
        x: point.x + 2,
        y: point.y + 2,
    });
    fill_polygon(
        context.target,
        &shadow,
        token(Theme::Light, Token::Shadow),
        alpha / 2,
    );
    let side = token(Theme::Light, Token::TextTertiary);
    let side_dark = token(Theme::Light, Token::Border);
    let roof = if building.landmark_profile.is_some() {
        token(Theme::Light, Token::Warning)
    } else {
        token(Theme::Light, Token::SurfaceRaised)
    };
    fill_polygon(
        context.target,
        &[base[0], base[1], top[1], top[0]],
        side_dark,
        alpha,
    );
    fill_polygon(
        context.target,
        &[base[1], base[2], top[2], top[1]],
        side,
        alpha,
    );
    fill_polygon(context.target, &top, roof, alpha);
    let min_x = top.iter().map(|point| point.x).min().unwrap_or(0);
    let max_x = top.iter().map(|point| point.x).max().unwrap_or(0);
    let min_y = top.iter().map(|point| point.y).min().unwrap_or(0);
    let max_y = top.iter().map(|point| point.y).max().unwrap_or(0);
    // A 2–3 pixel roof already has a filled footprint and two extruded sides;
    // four more full line draws only overdraw the same pixels. Keep detailed
    // outlines for larger roofs and every landmark mesh, not for tiny roofs.
    if building.landmark_profile.is_some() || max_x - min_x > 3 || max_y - min_y > 3 {
        let outline = token(Theme::Light, Token::TextPrimary);
        for index in 0..4 {
            draw_line(
                context.target,
                top[index],
                top[(index + 1) % 4],
                outline,
                1,
                alpha,
            );
        }
    }
    if let Some(profile) = building.landmark_profile {
        draw_landmark_mesh(context, top, lift, profile, alpha);
    }
}

/// Ten deterministic mesh profiles: setbacks, roof fins, and spires use the
/// landmark index to vary geometry while retaining the individual footprint.
fn draw_landmark_mesh(
    context: &mut Context,
    roof: [ScreenPoint; 4],
    lift: i32,
    profile: u8,
    alpha: u8,
) {
    let center = ScreenPoint {
        x: roof.iter().map(|point| point.x).sum::<i32>() / 4,
        y: roof.iter().map(|point| point.y).sum::<i32>() / 4,
    };
    let inset = 1 + i32::from(profile % 3);
    let upper = [
        ScreenPoint {
            x: roof[0].x + inset,
            y: roof[0].y - lift / 2,
        },
        ScreenPoint {
            x: roof[1].x - inset,
            y: roof[1].y - lift / 2,
        },
        ScreenPoint {
            x: roof[2].x - inset,
            y: roof[2].y - lift / 2,
        },
        ScreenPoint {
            x: roof[3].x + inset,
            y: roof[3].y - lift / 2,
        },
    ];
    fill_polygon(
        context.target,
        &upper,
        token(Theme::Light, Token::Info),
        alpha,
    );
    let apex = ScreenPoint {
        x: center.x + i32::from(profile % 2) * 2,
        y: center.y - 3 - i32::from(profile),
    };
    draw_line(
        context.target,
        center,
        apex,
        token(Theme::Light, Token::Warning),
        1 + i32::from(profile % 2),
        alpha,
    );
    fill_circle(
        context.target,
        apex,
        1 + i32::from(profile % 2),
        token(Theme::Light, Token::Error),
        alpha,
    );
}

fn between_camera_and_route(request: Occlusion, point: Point) -> bool {
    let dx = i64::from(request.maneuver.x_m - request.camera.x_m);
    let dy = i64::from(request.maneuver.y_m - request.camera.y_m);
    let px = i64::from(point.x_m - request.camera.x_m);
    let py = i64::from(point.y_m - request.camera.y_m);
    let length_squared = (dx * dx + dy * dy).max(1);
    let projection = px * dx + py * dy;
    if projection <= 0 || projection >= length_squared {
        return false;
    }
    let cross = px * dy - py * dx;
    // Compare squared distance without floating point. The corridor models the
    // perspective route frustum; it does not alter road or building geometry.
    (cross as i128 * cross as i128)
        <= VIEW_CORRIDOR_M as i128 * VIEW_CORRIDOR_M as i128 * length_squared as i128
}

pub fn occluding_building_count(region: &SeededRegion, camera: Point, maneuver: Point) -> usize {
    let request = Occlusion {
        camera,
        maneuver,
        relative_ms: -8_000,
    };
    buildings(region)
        .iter()
        .filter(|building| between_camera_and_route(request, building.center))
        .count()
}

/// Exact occlusion envelope. The fade begins at T-8.3 s and reaches alpha 38 at
/// T-8 s. Restoration begins at T+1.7 s and reaches opaque exactly at T+2 s.
pub fn opacity_at(relative_ms: i64) -> u8 {
    if relative_ms < -OCCLUSION_START_BEFORE_MS || relative_ms >= OCCLUSION_RESTORED_AFTER_MS {
        return u8::MAX;
    }
    if relative_ms < -OCCLUSION_REACHED_BEFORE_MS {
        let progress = relative_ms + OCCLUSION_START_BEFORE_MS;
        return interpolate_alpha(u8::MAX, OCCLUDED_ALPHA, progress);
    }
    if relative_ms < OCCLUSION_RESTORE_START_AFTER_MS {
        return OCCLUDED_ALPHA;
    }
    interpolate_alpha(
        OCCLUDED_ALPHA,
        u8::MAX,
        relative_ms - OCCLUSION_RESTORE_START_AFTER_MS,
    )
}

fn interpolate_alpha(start: u8, end: u8, elapsed_ms: i64) -> u8 {
    let progress =
        (elapsed_ms.clamp(0, OCCLUSION_ANIMATION_MS) * 1_000 / OCCLUSION_ANIMATION_MS) as i32;
    let eased = ease_in_out_milli(progress);
    (i32::from(start) + (i32::from(end) - i32::from(start)) * eased / 1_000) as u8
}

/// Fixed-point ease-in-out: 2t² for the first half, then 1-(-2t+2)²/2.
pub fn ease_in_out_milli(progress_milli: i32) -> i32 {
    let t = progress_milli.clamp(0, 1_000) as i64;
    if t < 500 {
        (2 * t * t / 1_000) as i32
    } else {
        let inverse = 2_000 - 2 * t;
        (1_000 - inverse * inverse / 2_000) as i32
    }
}

fn draw_furniture(context: &mut Context) {
    for junction in context
        .region
        .entities
        .iter()
        .filter_map(|entity| match entity {
            AnyEntity::Junction(junction) => Some(junction),
            _ => None,
        })
    {
        let at = context.project(junction.geometry.point);
        let stats = &mut context.report.furniture;
        stats.intersections += 1;

        // Four crosswalk stripes per approach.
        for stripe in -2..=2 {
            let a = ScreenPoint {
                x: at.x - 6 + stripe * 2,
                y: at.y - 6,
            };
            let b = ScreenPoint {
                x: a.x,
                y: at.y - 3,
            };
            draw_line(
                context.target,
                a,
                b,
                token(Theme::Light, Token::TextPrimary),
                1,
                u8::MAX,
            );
        }
        stats.crosswalks += 1;

        let pole = ScreenPoint {
            x: at.x + 6,
            y: at.y - 7,
        };
        draw_line(
            context.target,
            pole,
            ScreenPoint {
                x: pole.x,
                y: pole.y + 7,
            },
            token(Theme::Light, Token::TextTertiary),
            1,
            u8::MAX,
        );
        for (offset, color) in [(0, Token::Error), (2, Token::Warning), (4, Token::Success)] {
            fill_circle(
                context.target,
                ScreenPoint {
                    x: pole.x,
                    y: pole.y + offset,
                },
                1,
                token(Theme::Light, color),
                u8::MAX,
            );
        }
        stats.traffic_lights += 1;

        let sign = ScreenPoint {
            x: at.x - 8,
            y: at.y + 4,
        };
        fill_circle(
            context.target,
            sign,
            3,
            token(Theme::Light, Token::Error),
            u8::MAX,
        );
        draw_line(
            context.target,
            sign,
            ScreenPoint {
                x: sign.x,
                y: sign.y + 5,
            },
            token(Theme::Light, Token::TextTertiary),
            1,
            u8::MAX,
        );
        stats.stop_signs += 1;

        draw_line(
            context.target,
            ScreenPoint {
                x: at.x - 8,
                y: at.y + 8,
            },
            ScreenPoint {
                x: at.x + 8,
                y: at.y + 8,
            },
            token(Theme::Light, Token::Warning),
            2,
            u8::MAX,
        );
        stats.medians += 1;

        for offset in [-5, 0, 5] {
            fill_circle(
                context.target,
                ScreenPoint {
                    x: at.x + offset,
                    y: at.y + 10,
                },
                1,
                token(Theme::Light, Token::TextPrimary),
                u8::MAX,
            );
        }
        stats.bollards += 1;

        for offset in [-2, 2] {
            draw_line(
                context.target,
                ScreenPoint {
                    x: at.x + offset,
                    y: at.y - 10,
                },
                ScreenPoint {
                    x: at.x + offset,
                    y: at.y - 7,
                },
                token(Theme::Light, Token::TextSecondary),
                1,
                u8::MAX,
            );
        }
        stats.lane_dividers += 1;
    }
}
