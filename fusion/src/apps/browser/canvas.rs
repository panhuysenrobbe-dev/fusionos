//! FusionOS implementations of Opus's Browser `Theme` and `Canvas` seams.
//!
//! Colors resolve through the live Settings/Phase 2 token path on every frame.
//! The glass primitive is not reimplemented here: it records the authoritative
//! five-command Phase 2 `GlassFrame`. Its blur command remains an explicit
//! compositor-only placeholder; the other four layers execute on `SurfaceMut`.

use super::ui::{Canvas, ColorToken, MetricToken, MotionToken, Rect, Rgba, Theme};
use crate::ui::font_ui::{FontSize, Weight};
use crate::ui::glass::{self, GlassFrame, GlassLayer};
use crate::ui::surface::SurfaceMut;
use crate::ui::{metrics, motion, settings, text, theme::Token};

/// Number of simultaneously visible Browser glass surfaces retained for tests.
/// Overflow still draws correctly; only inspection storage is bounded.
pub const MAX_GLASS_FRAMES: usize = 1;

/// Browser semantics mapped to FusionOS's iOS 27 base tokens. HarmonyOS 7
/// glass colors/geometry come from `ui::glass`, not a second Browser palette.
#[derive(Clone, Copy, Debug, Default)]
pub struct FusionTheme;

const fn rgba(argb: u32, alpha: u8) -> Rgba {
    Rgba {
        r: ((argb >> 16) & 0xff) as u8,
        g: ((argb >> 8) & 0xff) as u8,
        b: (argb & 0xff) as u8,
        a: alpha,
    }
}

fn semantic(token: Token) -> u32 {
    settings::token_color(token)
}

impl Theme for FusionTheme {
    fn color(&self, token: ColorToken) -> Rgba {
        if token == ColorToken::Ripple {
            let [r, g, b, a] = motion::RIPPLE_RGBA;
            return Rgba { r, g, b, a };
        }
        let (token, alpha) = match token {
            ColorToken::BaseBackground => (Token::Bg, u8::MAX),
            ColorToken::BaseLabel => (Token::TextPrimary, u8::MAX),
            ColorToken::BaseLabelSecondary => (Token::TextSecondary, u8::MAX),
            ColorToken::BaseLabelTertiary => (Token::TextTertiary, u8::MAX),
            ColorToken::BaseAccent => (Token::Accent, u8::MAX),
            ColorToken::BaseControlFill => (Token::Surface, u8::MAX),
            ColorToken::BaseControlFillSelected => (Token::SurfaceRaised, u8::MAX),
            ColorToken::BaseCritical => (Token::Error, u8::MAX),
            ColorToken::GlassShadow => (Token::Shadow, glass::SHADOW_ALPHA),
            ColorToken::GlassTint => (Token::SurfaceRaised, glass::BASE_TINT_ALPHA),
            ColorToken::GlassSpecular => (Token::TextPrimary, glass::AMBIENT_ALPHA),
            ColorToken::GlassRim => (Token::Border, glass::EDGE_RECIPE_ALPHA),
            ColorToken::Ripple => unreachable!(),
        };
        rgba(semantic(token), alpha)
    }

    fn metric(&self, token: MetricToken) -> i32 {
        use metrics::browser as token_value;
        match token {
            MetricToken::RadiusPanel => token_value::RADIUS_PANEL,
            MetricToken::RadiusControl => token_value::RADIUS_CONTROL,
            MetricToken::RadiusTab => token_value::RADIUS_TAB,
            MetricToken::SpaceXs => token_value::SPACE_XS,
            MetricToken::SpaceS => token_value::SPACE_S,
            MetricToken::SpaceM => token_value::SPACE_M,
            MetricToken::ChromeMargin => token_value::CHROME_MARGIN,
            MetricToken::TabStripHeight => token_value::TAB_STRIP_HEIGHT,
            MetricToken::ToolbarHeight => token_value::TOOLBAR_HEIGHT,
            MetricToken::ControlHeight => token_value::CONTROL_HEIGHT,
            MetricToken::IconSize => token_value::ICON_SIZE,
            MetricToken::IconStroke => token_value::ICON_STROKE,
            MetricToken::Hairline => token_value::HAIRLINE,
            MetricToken::TabMinWidth => token_value::TAB_MIN_WIDTH,
            MetricToken::TabMaxWidth => token_value::TAB_MAX_WIDTH,
            MetricToken::LoadBarHeight => token_value::LOAD_BAR_HEIGHT,
            MetricToken::TextBody => token_value::TEXT_BODY,
            MetricToken::TextCaption => token_value::TEXT_CAPTION,
            MetricToken::GlassShadowSize => glass::SHADOW_RADIUS,
            MetricToken::GlassBlurRadius => glass::BLUR_RADIUS,
            MetricToken::GlassSpecularHeight => token_value::GLASS_SPECULAR_HEIGHT,
            MetricToken::SwipeNavDistance => token_value::SWIPE_NAV_DISTANCE,
        }
    }

    fn motion(&self, token: MotionToken) -> u32 {
        match token {
            MotionToken::RippleGrowMs => motion::BROWSER_RIPPLE_GROW_MS,
            MotionToken::RippleFadeMs => motion::BROWSER_RIPPLE_FADE_MS,
            MotionToken::CaretBlinkMs => motion::BROWSER_CARET_BLINK_MS,
            MotionToken::ToastMs => motion::BROWSER_TOAST_MS,
            MotionToken::LoadSweepMs => motion::BROWSER_LOAD_SWEEP_MS,
        }
    }
}

/// Clipped, alpha-aware Browser canvas over any real FusionOS surface.
pub struct SurfaceCanvas<'a, 'b> {
    target: &'a mut SurfaceMut<'b>,
    glass_frames: [Option<GlassFrame>; MAX_GLASS_FRAMES],
    glass_count: usize,
}

impl<'a, 'b> SurfaceCanvas<'a, 'b> {
    pub fn new(target: &'a mut SurfaceMut<'b>) -> Self {
        Self {
            target,
            glass_frames: [None; MAX_GLASS_FRAMES],
            glass_count: 0,
        }
    }

    pub fn glass_frame(&self, index: usize) -> Option<&GlassFrame> {
        self.glass_frames.get(index).and_then(Option::as_ref)
    }

    pub fn glass_count(&self) -> usize {
        self.glass_count
    }

    pub fn into_glass_frames(self) -> ([Option<GlassFrame>; MAX_GLASS_FRAMES], usize) {
        (self.glass_frames, self.glass_count)
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgba) {
        if color.a == 0 {
            return;
        }
        if color.a == u8::MAX {
            self.target.put_pixel(x, y, to_argb(color));
            return;
        }
        let Some(dst) = self.target.get_pixel(x, y) else {
            return;
        };
        let alpha = color.a as u32;
        let inverse = 255 - alpha;
        let channel = |src: u8, shift: u32| -> u32 {
            let old = (dst >> shift) & 0xff;
            (src as u32 * alpha + old * inverse + 127) / 255
        };
        let out = (channel(color.r, 16) << 16) | (channel(color.g, 8) << 8) | channel(color.b, 0);
        self.target.put_pixel(x, y, out);
    }

    fn brush(&mut self, x: i32, y: i32, width: i32, color: Rgba) {
        let radius = width.max(1) / 2;
        for py in y - radius..=y - radius + width.max(1) - 1 {
            for px in x - radius..=x - radius + width.max(1) - 1 {
                self.blend_pixel(px, py, color);
            }
        }
    }
}

const fn to_argb(color: Rgba) -> u32 {
    ((color.r as u32) << 16) | ((color.g as u32) << 8) | color.b as u32
}

/// Map Opus's logical point sizes to the existing bitmap-font roles.
fn font_size(size: i32) -> FontSize {
    match size {
        i32::MIN..=11 => FontSize::S11,
        12 => FontSize::S12,
        13..=14 => FontSize::S14,
        15..=16 => FontSize::S16,
        17 => FontSize::S17,
        18..=20 => FontSize::S20,
        21..=28 => FontSize::S28,
        _ => FontSize::S40,
    }
}

impl Canvas for SurfaceCanvas<'_, '_> {
    fn size(&self) -> (i32, i32) {
        (self.target.width as i32, self.target.height as i32)
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 || color.a == 0 {
            return;
        }
        if color.a == u8::MAX {
            self.target
                .fill_rect(x, y, w as u32, h as u32, to_argb(color));
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x as i64 + w as i64).min(self.target.width as i64) as i32;
        let y1 = (y as i64 + h as i64).min(self.target.height as i64) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_pixel(px, py, color);
            }
        }
    }

    fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: Rgba) {
        // Integer Bresenham with a square clipped brush. Internal Browser
        // strokes are 1–2 px, so this is deterministic and allocation-free.
        let (mut x, mut y) = (x0 as i64, y0 as i64);
        let (end_x, end_y) = (x1 as i64, y1 as i64);
        let dx = (end_x - x).abs();
        let sx = if x < end_x { 1 } else { -1 };
        let dy = -(end_y - y).abs();
        let sy = if y < end_y { 1 } else { -1 };
        let mut error = dx + dy;
        loop {
            self.brush(x as i32, y as i32, width, color);
            if x == end_x && y == end_y {
                break;
            }
            let twice = error * 2;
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

    fn draw_text(&mut self, x: i32, y: i32, value: &str, size: i32, color: Rgba) {
        text::draw_text_alpha(
            self.target,
            x,
            y,
            font_size(size),
            Weight::Regular,
            to_argb(color),
            color.a,
            value,
        );
    }

    fn text_width(&self, value: &str, size: i32) -> i32 {
        text::measure_text(font_size(size), value) as i32
    }

    fn draw_glass(&mut self, rect: Rect) {
        let frame = glass::render_glass(
            crate::ui::compositor::Rect::new(
                rect.x,
                rect.y,
                rect.w.max(0) as u32,
                rect.h.max(0) as u32,
            ),
            0,
        );
        for index in 0..frame.draw_call_count() {
            if let Some(command) = frame.command(index) {
                // Placeholder: only the compositor can provide a real backdrop.
                // Skip this layer rather than claiming a successful Browser blur;
                // PlaceholderPage displays the corresponding unavailable notice.
                if command.layer != GlassLayer::BackdropBlur {
                    command.draw(self.target);
                }
            }
        }
        if self.glass_count < MAX_GLASS_FRAMES {
            self.glass_frames[self.glass_count] = Some(frame);
        }
        self.glass_count = self.glass_count.saturating_add(1);
    }
}
