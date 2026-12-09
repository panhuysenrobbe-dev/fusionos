//! CPU-only Liquid Glass material with a bounded, inspectable draw list.
//!
//! The five HarmonyOS recipe layers are recorded explicitly so the compositor
//! and QEMU tests observe the same ordering. A bright backdrop inserts iOS's
//! 35% black dimmer BEFORE those five layers. `GlassFrame` owns a fixed array:
//! recording and drawing allocate nothing, regardless of rectangle size.
//!
//! All colors are 0x00RRGGBB plus a separate 8-bit alpha. Luminance is signed
//! 16.16 fixed point, matching the spring engine and preserving the kernel's
//! no-FP-register invariant. The backdrop blur is an exact separable box blur
//! with edge clamping. Its two passes use a 25-entry ring and sliding channel
//! sums, making the work O(pixels), with no temporary pixel buffer.

use super::compositor::Rect;
use super::spring::{Fix, FIX_ONE};
use super::surface::SurfaceMut;

pub const BLUR_RADIUS: i32 = 25;
pub const BASE_TINT_COLOR: u32 = 0x00FF_FFFF;
pub const BASE_TINT_ALPHA: u8 = 0x25;
pub const AMBIENT_COLOR: u32 = 0x00DD_EEFF;
pub const AMBIENT_ALPHA: u8 = 0x15;
pub const EDGE_COLOR: u32 = 0x00FF_FFFF;
/// HarmonyOS's literal #90FFFFFF recipe edge (hex 0x90).
pub const EDGE_RECIPE_ALPHA: u8 = 0x90;
pub const EDGE_REST_ALPHA: u8 = 30;
/// ColorOS's touch-timing table specifies the numeric endpoint 90.
pub const EDGE_TOUCH_ALPHA: u8 = 90;
pub const SHADOW_COLOR: u32 = 0;
pub const SHADOW_ALPHA: u8 = 0x40;
pub const SHADOW_OFFSET_Y: i32 = 5;
pub const SHADOW_RADIUS: i32 = 16;
pub const DIMMER_COLOR: u32 = 0;
/// round(0.35 * 255): 35% black, not an opaque backdrop replacement.
pub const DIMMER_ALPHA: u8 = 89;
pub const BRIGHT_LUMINANCE: Fix = FIX_ONE * 3 / 5;
pub const PANEL_COLOR: u32 = 0x0014_1419;
pub const TOUCH_RAMP_MS: u32 = 120;
pub const TOUCH_RELEASE_MS: u32 = 300;
pub const GLASS_DRAW_CALLS: usize = 5;
pub const MAX_DRAW_CALLS: usize = GLASS_DRAW_CALLS + 1;

/// ColorOS adaptive opacity: 210 + 40 * (0.5 - luminance).
/// Clamping luminance first also keeps malformed input within [190, 230].
pub fn panel_alpha(backdrop_luminance: Fix) -> u8 {
    let luminance = backdrop_luminance.clamp(0, FIX_ONE);
    let alpha = 210 * FIX_ONE + 40 * (FIX_ONE / 2 - luminance);
    ((alpha + FIX_ONE / 2) / FIX_ONE).clamp(0, 255) as u8
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlassLayer {
    Dimmer,
    Shadow,
    BackdropBlur,
    Base,
    Ambient,
    Edge,
}

/// One executable draw call. Base carries the recipe's white tint and the
/// adaptive dark panel fill together, so they remain ONE of the five layers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlassCommand {
    pub layer: GlassLayer,
    pub rect: Rect,
    pub color: u32,
    pub alpha: u8,
    pub radius: i32,
    pub panel_alpha: u8,
}

impl GlassCommand {
    const fn new(layer: GlassLayer, rect: Rect, color: u32, alpha: u8) -> Self {
        Self {
            layer,
            rect,
            color,
            alpha,
            radius: 0,
            panel_alpha: 0,
        }
    }

    /// Execute this single operation. Public for offscreen rendering and
    /// focused pixel tests; normal callers should draw the whole frame.
    pub fn draw(&self, target: &mut SurfaceMut) {
        match self.layer {
            GlassLayer::Dimmer => fill_alpha(target, self.rect, self.color, self.alpha),
            GlassLayer::Shadow => draw_shadow(target, self.rect),
            GlassLayer::BackdropBlur => blur_rect(target, self.rect),
            GlassLayer::Base => draw_base(target, self.rect, self.panel_alpha),
            GlassLayer::Ambient => draw_ambient(target, self.rect),
            GlassLayer::Edge => draw_edge(target, self.rect, self.alpha),
        }
    }
}

/// Fixed-capacity material command list. Bright frames contain six calls:
/// dimmer first, then exactly five recipe layers. Other frames contain five.
#[derive(Clone, Copy, Debug)]
pub struct GlassFrame {
    commands: [Option<GlassCommand>; MAX_DRAW_CALLS],
    len: usize,
    panel_alpha: u8,
}

impl GlassFrame {
    pub const fn draw_call_count(&self) -> usize {
        self.len
    }

    pub const fn panel_alpha(&self) -> u8 {
        self.panel_alpha
    }

    pub fn command(&self, index: usize) -> Option<&GlassCommand> {
        if index >= self.len {
            return None;
        }
        self.commands[index].as_ref()
    }

    /// Draw in recorded order. Every primitive clips through SurfaceMut.
    pub fn draw(&self, target: &mut SurfaceMut) {
        for index in 0..self.len {
            if let Some(command) = self.commands[index] {
                command.draw(target);
            }
        }
    }
}

/// Record the regular glass material at its resting edge alpha.
pub fn render_glass(rect: Rect, backdrop_luminance: Fix) -> GlassFrame {
    render_glass_with_border(rect, backdrop_luminance, EDGE_REST_ALPHA)
}

/// Record a material with the current touch-reactive edge alpha.
pub fn render_glass_with_border(
    rect: Rect,
    backdrop_luminance: Fix,
    border_alpha: u8,
) -> GlassFrame {
    let mut commands = [None; MAX_DRAW_CALLS];
    let mut len = 0;
    if backdrop_luminance > BRIGHT_LUMINANCE {
        commands[len] = Some(GlassCommand::new(
            GlassLayer::Dimmer,
            rect,
            DIMMER_COLOR,
            DIMMER_ALPHA,
        ));
        len += 1;
    }

    // Elevation must be behind the material even though it is recipe layer 5.
    let shadow = GlassCommand {
        radius: SHADOW_RADIUS,
        ..GlassCommand::new(
            GlassLayer::Shadow,
            Rect::new(rect.x, rect.y + SHADOW_OFFSET_Y, rect.w, rect.h),
            SHADOW_COLOR,
            SHADOW_ALPHA,
        )
    };
    commands[len] = Some(shadow);
    commands[len + 1] = Some(GlassCommand {
        radius: BLUR_RADIUS,
        ..GlassCommand::new(GlassLayer::BackdropBlur, rect, 0, u8::MAX)
    });
    commands[len + 2] = Some(GlassCommand {
        panel_alpha: panel_alpha(backdrop_luminance),
        ..GlassCommand::new(GlassLayer::Base, rect, PANEL_COLOR, BASE_TINT_ALPHA)
    });
    commands[len + 3] = Some(GlassCommand::new(
        GlassLayer::Ambient,
        rect,
        AMBIENT_COLOR,
        AMBIENT_ALPHA,
    ));
    commands[len + 4] = Some(GlassCommand::new(
        GlassLayer::Edge,
        rect,
        EDGE_COLOR,
        border_alpha.min(EDGE_RECIPE_ALPHA),
    ));
    len += GLASS_DRAW_CALLS;

    GlassFrame {
        commands,
        len,
        panel_alpha: panel_alpha(backdrop_luminance),
    }
}

/// Touch-reactive edge state: 30 -> 90 over 120 ms while pressed, then back
/// over 300 ms. Starting a new transition preserves the currently shown alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchBorder {
    alpha: u8,
    start_alpha: u8,
    elapsed_ms: u32,
    pressed: bool,
}

impl TouchBorder {
    pub const fn new() -> Self {
        Self {
            alpha: EDGE_REST_ALPHA,
            start_alpha: EDGE_REST_ALPHA,
            elapsed_ms: 0,
            pressed: false,
        }
    }

    pub fn press(&mut self) {
        self.start_alpha = self.alpha;
        self.elapsed_ms = 0;
        self.pressed = true;
    }

    pub fn release(&mut self) {
        self.start_alpha = self.alpha;
        self.elapsed_ms = 0;
        self.pressed = false;
    }

    pub fn advance(&mut self, elapsed_ms: u32) -> u8 {
        self.elapsed_ms = self.elapsed_ms.saturating_add(elapsed_ms);
        let (duration, destination) = if self.pressed {
            (TOUCH_RAMP_MS, EDGE_TOUCH_ALPHA)
        } else {
            (TOUCH_RELEASE_MS, EDGE_REST_ALPHA)
        };
        let progress = self.elapsed_ms.min(duration);
        let delta = destination as i32 - self.start_alpha as i32;
        self.alpha = (self.start_alpha as i32 + delta * progress as i32 / duration as i32) as u8;
        self.alpha
    }

    pub const fn alpha(&self) -> u8 {
        self.alpha
    }
}

fn clip(target: &SurfaceMut, rect: Rect) -> Option<Rect> {
    rect.intersect(Rect::new(0, 0, target.width, target.height))
}

fn blend(background: u32, foreground: u32, alpha: u8) -> u32 {
    if alpha == 0 {
        return background;
    }
    if alpha == u8::MAX {
        return foreground;
    }
    let alpha = alpha as u32;
    let inverse = 255 - alpha;
    let channel = |shift: u32| {
        let fg = (foreground >> shift) & 0xff;
        let bg = (background >> shift) & 0xff;
        ((fg * alpha + bg * inverse + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn blend_pixel(target: &mut SurfaceMut, x: i32, y: i32, color: u32, alpha: u8) {
    if let Some(background) = target.get_pixel(x, y) {
        target.put_pixel(x, y, blend(background, color, alpha));
    }
}

fn fill_alpha(target: &mut SurfaceMut, rect: Rect, color: u32, alpha: u8) {
    let Some(rect) = clip(target, rect) else {
        return;
    };
    for y in rect.y..rect.y + rect.h as i32 {
        for x in rect.x..rect.x + rect.w as i32 {
            blend_pixel(target, x, y, color, alpha);
        }
    }
}

/// Sixteen one-pixel elevation bands approximate the specified soft radius.
/// The center uses alpha 0x40; outer bands fade linearly to zero.
fn draw_shadow(target: &mut SurfaceMut, rect: Rect) {
    fill_alpha(target, rect, SHADOW_COLOR, SHADOW_ALPHA);
    for distance in 1..=SHADOW_RADIUS {
        let outer = Rect::new(
            rect.x - distance,
            rect.y - distance,
            rect.w.saturating_add(2 * distance as u32),
            rect.h.saturating_add(2 * distance as u32),
        );
        let Some(outer) = clip(target, outer) else {
            continue;
        };
        let alpha = (SHADOW_ALPHA as u32 * (SHADOW_RADIUS - distance + 1) as u32
            / (SHADOW_RADIUS + 1) as u32) as u8;
        for y in outer.y..outer.y + outer.h as i32 {
            for x in outer.x..outer.x + outer.w as i32 {
                let on_band = x == outer.x
                    || y == outer.y
                    || x == outer.x + outer.w as i32 - 1
                    || y == outer.y + outer.h as i32 - 1;
                if on_band {
                    blend_pixel(target, x, y, SHADOW_COLOR, alpha);
                }
            }
        }
    }
}

fn draw_base(target: &mut SurfaceMut, rect: Rect, adaptive_alpha: u8) {
    let Some(rect) = clip(target, rect) else {
        return;
    };
    for y in rect.y..rect.y + rect.h as i32 {
        for x in rect.x..rect.x + rect.w as i32 {
            if let Some(background) = target.get_pixel(x, y) {
                let tinted = blend(background, BASE_TINT_COLOR, BASE_TINT_ALPHA);
                target.put_pixel(x, y, blend(tinted, PANEL_COLOR, adaptive_alpha));
            }
        }
    }
}

fn draw_ambient(target: &mut SurfaceMut, rect: Rect) {
    let Some(clipped) = clip(target, rect) else {
        return;
    };
    let denominator = rect.h.saturating_sub(1).max(1) as i64;
    for y in clipped.y..clipped.y + clipped.h as i32 {
        let row = (y - rect.y).clamp(0, rect.h as i32) as i64;
        let alpha = (AMBIENT_ALPHA as i64 * (denominator - row).max(0) / denominator) as u8;
        for x in clipped.x..clipped.x + clipped.w as i32 {
            blend_pixel(target, x, y, AMBIENT_COLOR, alpha);
        }
    }
}

fn draw_edge(target: &mut SurfaceMut, rect: Rect, alpha: u8) {
    let Some(clipped) = clip(target, rect) else {
        return;
    };
    let right = rect.x + rect.w as i32 - 1;
    let bottom = rect.y + rect.h as i32 - 1;
    for y in clipped.y..clipped.y + clipped.h as i32 {
        for x in clipped.x..clipped.x + clipped.w as i32 {
            if x == rect.x || x == right || y == rect.y || y == bottom {
                blend_pixel(target, x, y, EDGE_COLOR, alpha);
            }
        }
    }
}

/// Exact separable box blur. A line pass keeps the previous 25 source pixels
/// in a ring, so writing output never corrupts samples needed by later pixels.
fn blur_rect(target: &mut SurfaceMut, rect: Rect) {
    let Some(rect) = clip(target, rect) else {
        return;
    };
    for y in rect.y..rect.y + rect.h as i32 {
        blur_line(rect.w, |offset, write| {
            let x = rect.x + offset;
            match write {
                Some(color) => {
                    target.put_pixel(x, y, color);
                    color
                }
                None => target.get_pixel(x, y).unwrap_or(0),
            }
        });
    }
    for x in rect.x..rect.x + rect.w as i32 {
        blur_line(rect.h, |offset, write| {
            let y = rect.y + offset;
            match write {
                Some(color) => {
                    target.put_pixel(x, y, color);
                    color
                }
                None => target.get_pixel(x, y).unwrap_or(0),
            }
        });
    }
}

const WINDOW: i32 = 2 * BLUR_RADIUS + 1;

fn blur_line<F>(len: u32, mut access: F)
where
    F: FnMut(i32, Option<u32>) -> u32,
{
    if len == 0 {
        return;
    }
    let last = len as i32 - 1;
    let mut ring = [0u32; BLUR_RADIUS as usize];
    let mut sums = [0u32; 3];
    for offset in -BLUR_RADIUS..=BLUR_RADIUS {
        add_channels(&mut sums, access(offset.clamp(0, last), None));
    }
    for (index, slot) in ring.iter_mut().enumerate() {
        *slot = access((index as i32 - BLUR_RADIUS).clamp(0, last), None);
    }

    let mut oldest = 0usize;
    for position in 0..=last {
        let original = access(position, None);
        let average = ((sums[0] / WINDOW as u32) << 16)
            | ((sums[1] / WINDOW as u32) << 8)
            | (sums[2] / WINDOW as u32);
        access(position, Some(average));

        let remove_at = (position - BLUR_RADIUS).clamp(0, last);
        let add_at = (position + BLUR_RADIUS + 1).clamp(0, last);
        let removed = original_pixel(remove_at, position, original, &ring, oldest, &mut access);
        let added = original_pixel(add_at, position, original, &ring, oldest, &mut access);
        subtract_channels(&mut sums, removed);
        add_channels(&mut sums, added);

        ring[oldest] = original;
        oldest = (oldest + 1) % BLUR_RADIUS as usize;
    }
}

fn original_pixel<F>(
    at: i32,
    current: i32,
    current_original: u32,
    ring: &[u32; BLUR_RADIUS as usize],
    oldest: usize,
    access: &mut F,
) -> u32
where
    F: FnMut(i32, Option<u32>) -> u32,
{
    if at == current {
        current_original
    } else if at < current {
        let age = (current - at) as usize;
        ring[(oldest + BLUR_RADIUS as usize - age) % BLUR_RADIUS as usize]
    } else {
        access(at, None)
    }
}

fn add_channels(sums: &mut [u32; 3], color: u32) {
    sums[0] += (color >> 16) & 0xff;
    sums[1] += (color >> 8) & 0xff;
    sums[2] += color & 0xff;
}

fn subtract_channels(sums: &mut [u32; 3], color: u32) {
    sums[0] -= (color >> 16) & 0xff;
    sums[1] -= (color >> 8) & 0xff;
    sums[2] -= color & 0xff;
}
