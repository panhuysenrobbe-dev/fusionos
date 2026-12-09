//! Browser chrome for fusionOS: the tab strip, toolbar (back / forward /
//! reload), URL bar and the glass panel they sit on, drawn with nothing but
//! `fill_rect`, `draw_line` and `draw_text`.
//!
//! The DOM/CSS from Suna (`.browse-bar`, `.bb`, `.browse-addr`, `.browse-load`,
//! `.browse-note`) is replaced by a fixed layout ([`Layout`]) computed from
//! geometry tokens, plus small software routines for rounded shapes, the
//! 5-layer glass and ripples.
//!
//! Colours never appear as literals in this file. Every colour, size and
//! duration is a semantic token resolved by fusionOS's [`Theme`].

use alloc::string::String;
use alloc::vec::Vec;

use super::engine::{Browser, LoadError, LoadState, Tab, TabId};

// ===========================================================================
// Design tokens: Domain Ownership model
// ===========================================================================
//
// Each token belongs to exactly one design domain:
//   Base     -> iOS 27        (surfaces, labels, accent, controls)
//   Glass    -> HarmonyOS 7   (the 5 glass layers)
//   Ripple   -> ColorOS 17    (touch feedback colour + motion)
//   Geometry -> HyperOS 4     (radii, spacing, sizes)
//
// INTEGRATION SEAM: the token *values* live in fusionOS, not here. Implement
// [`Theme`] once by mapping these enums onto your token table (light/dark is
// decided there too). If your token names differ, only that `impl` changes;
// the browser code never needs to.

/// A colour as the compositor wants it: straight (non-premultiplied) RGBA.
/// Only a [`Theme`] creates these; the browser only adjusts alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    /// Alpha multiplied by `num / den` (for fades and gradients).
    pub fn fade(self, num: i32, den: i32) -> Rgba {
        let den = den.max(1);
        let a = (self.a as i32 * num.clamp(0, den) / den) as u8;
        Rgba { a, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorToken {
    // --- Base: iOS 27 ---
    /// Window background behind everything.
    BaseBackground,
    /// Primary text and icons.
    BaseLabel,
    /// Secondary text (inactive tab titles, URL host).
    BaseLabelSecondary,
    /// Placeholder text and disabled icons.
    BaseLabelTertiary,
    /// Accent: load bar, caret, text selection, focused field ring.
    BaseAccent,
    /// Fill of a control at rest (the URL field).
    BaseControlFill,
    /// Fill of the selected control (active tab, focused URL field).
    BaseControlFillSelected,
    /// Errors and warnings ("not a secure address").
    BaseCritical,
    // --- Glass: HarmonyOS 7 (one per layer that has a colour) ---
    /// Layer 1: soft shadow halo outside the panel.
    GlassShadow,
    /// Layer 3: translucent body tint over the blurred backdrop.
    GlassTint,
    /// Layer 4: specular highlight at the top, fading downwards.
    GlassSpecular,
    /// Layer 5: hairline rim around the edge.
    GlassRim,
    // --- Ripple: ColorOS 17 ---
    Ripple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricToken {
    // --- Geometry: HyperOS 4 ---
    RadiusPanel,
    RadiusControl,
    RadiusTab,
    SpaceXs,
    SpaceS,
    SpaceM,
    /// Distance between the floating glass chrome and the window edges.
    ChromeMargin,
    TabStripHeight,
    ToolbarHeight,
    ControlHeight,
    IconSize,
    IconStroke,
    Hairline,
    TabMinWidth,
    TabMaxWidth,
    LoadBarHeight,
    TextBody,
    TextCaption,
    // --- Glass: HarmonyOS 7 ---
    /// Layer 1: width of the shadow halo, in px (one ring per px).
    GlassShadowSize,
    /// Layer 2: backdrop blur radius handed to the compositor.
    GlassBlurRadius,
    /// Layer 4: height of the specular band.
    GlassSpecularHeight,
    // --- Input geometry ---
    /// Horizontal swipe on the page needed for back / forward.
    SwipeNavDistance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionToken {
    // --- Ripple: ColorOS 17 ---
    RippleGrowMs,
    RippleFadeMs,
    // --- Base: iOS 27 ---
    CaretBlinkMs,
    ToastMs,
    LoadSweepMs,
}

/// Implemented by fusionOS: resolves semantic tokens to concrete values.
pub trait Theme {
    fn color(&self, token: ColorToken) -> Rgba;
    fn metric(&self, token: MetricToken) -> i32;
    fn motion(&self, token: MotionToken) -> u32;
}

impl<T: Theme + ?Sized> Theme for &T {
    fn color(&self, t: ColorToken) -> Rgba {
        (**self).color(t)
    }
    fn metric(&self, t: MetricToken) -> i32 {
        (**self).metric(t)
    }
    fn motion(&self, t: MotionToken) -> u32 {
        (**self).motion(t)
    }
}

// ===========================================================================
// Canvas: the compositor primitives
// ===========================================================================

/// INTEGRATION SEAM: wrap fusionOS's software compositor surface in this.
/// All coordinates are window-local pixels; colours are alpha-blended.
/// Drawing must be clipped to the surface: in windows smaller than the chrome
/// (under ~320×200) some shapes extend past the edge.
pub trait Canvas {
    fn size(&self) -> (i32, i32);
    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba);
    fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: Rgba);
    /// `y` is the top of a line box `size` px tall.
    fn draw_text(&mut self, x: i32, y: i32, text: &str, size: i32, color: Rgba);
    fn text_width(&self, text: &str, size: i32) -> i32;
    /// Draw FusionOS's authoritative Phase 2 glass material at `rect`.
    ///
    /// The production adapter records Shadow, BackdropBlur, Base, Ambient, and
    /// Edge. BackdropBlur is a visibly unavailable compositor-only placeholder;
    /// the other four commands execute without claiming software blur support.
    fn draw_glass(&mut self, rect: Rect);
}

// ===========================================================================
// Geometry helpers
// ===========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn cx(&self) -> i32 {
        self.x + self.w / 2
    }
    pub fn cy(&self) -> i32 {
        self.y + self.h / 2
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn inset(&self, d: i32) -> Rect {
        Rect::new(
            self.x + d,
            self.y + d,
            (self.w - 2 * d).max(0),
            (self.h - 2 * d).max(0),
        )
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// Integer square root (no libm on bare metal).
pub fn isqrt(n: i64) -> i64 {
    if n <= 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// How far a rounded corner pulls row `i` in (0 = outermost row).
fn corner_inset(radius: i32, i: i32) -> i32 {
    if i >= radius {
        return 0;
    }
    let r = radius as i64;
    let d2 = (2 * (r - i as i64) - 1).pow(2); // (2·dy)² at the pixel centre
    (r - isqrt(4 * r * r - d2) / 2) as i32
}

fn clamp_radius(r: Rect, radius: i32) -> i32 {
    radius.min(r.w / 2).min(r.h / 2).max(0)
}

/// Horizontal span `[x0, x1)` of row `y` inside a rounded rect.
fn row_span(r: Rect, radius: i32, y: i32) -> Option<(i32, i32)> {
    if y < r.y || y >= r.bottom() || r.is_empty() {
        return None;
    }
    let rad = clamp_radius(r, radius);
    let i = (y - r.y).min(r.bottom() - 1 - y);
    let ins = corner_inset(rad, i);
    Some((r.x + ins, r.right() - ins))
}

pub fn fill_round_rect(c: &mut dyn Canvas, r: Rect, radius: i32, color: Rgba) {
    if r.is_empty() || color.a == 0 {
        return;
    }
    let rad = clamp_radius(r, radius);
    for y in r.y..r.y + rad {
        if let Some((a, b)) = row_span(r, rad, y) {
            c.fill_rect(a, y, b - a, 1, color);
        }
    }
    c.fill_rect(r.x, r.y + rad, r.w, r.h - 2 * rad, color);
    for y in r.bottom() - rad..r.bottom() {
        if let Some((a, b)) = row_span(r, rad, y) {
            c.fill_rect(a, y, b - a, 1, color);
        }
    }
}

pub fn stroke_round_rect(c: &mut dyn Canvas, r: Rect, radius: i32, width: i32, color: Rgba) {
    if r.is_empty() || color.a == 0 || width <= 0 {
        return;
    }
    let rad = clamp_radius(r, radius);
    let inner = r.inset(width);
    let irad = (rad - width).max(0);
    let flat_top = r.y + rad.max(width);
    let flat_bot = r.bottom() - rad.max(width);
    for y in r.y..r.bottom() {
        if y == flat_top && flat_bot > flat_top {
            // Straight sides: two strips instead of one call per row.
            c.fill_rect(r.x, y, width, flat_bot - flat_top, color);
            c.fill_rect(r.right() - width, y, width, flat_bot - flat_top, color);
            continue;
        }
        if y > flat_top && y < flat_bot {
            continue;
        }
        let (ox0, ox1) = match row_span(r, rad, y) {
            Some(s) => s,
            None => continue,
        };
        match row_span(inner, irad, y) {
            Some((ix0, ix1)) => {
                c.fill_rect(ox0, y, ix0 - ox0, 1, color);
                c.fill_rect(ix1, y, ox1 - ix1, 1, color);
            }
            None => c.fill_rect(ox0, y, ox1 - ox0, 1, color),
        }
    }
}

// ===========================================================================
// 5-layer glass (HarmonyOS 7 domain)
// ===========================================================================

/// Draw the authoritative Phase 2 five-layer material.
///
/// Integration deviation: Opus approximated these layers with rounded shadow
/// rings, a stub blur, tint, a specular band, and a rim. FusionOS already owns
/// the real recipe, so this seam deliberately delegates without recreating it.
/// The theme/radius arguments remain at call sites for the surrounding chrome;
/// the material's own Phase 2 geometry and colors are authoritative here.
pub fn draw_glass(c: &mut dyn Canvas, t: &dyn Theme, r: Rect, radius: i32) {
    let _ = (t, radius);
    c.draw_glass(r);
}

// ===========================================================================
// Ripples (ColorOS 17 domain)
// ===========================================================================

#[derive(Clone, Debug)]
pub struct Ripple {
    bounds: Rect,
    corner: i32,
    cx: i32,
    cy: i32,
    max_r: i32,
    age_ms: u32,
}

impl Ripple {
    pub fn new(bounds: Rect, corner: i32, x: i32, y: i32) -> Ripple {
        let dx = (x - bounds.x).max(bounds.right() - x) as i64;
        let dy = (y - bounds.y).max(bounds.bottom() - y) as i64;
        Ripple {
            bounds,
            corner,
            cx: x,
            cy: y,
            max_r: isqrt(dx * dx + dy * dy) as i32,
            age_ms: 0,
        }
    }

    fn alive(&self, t: &dyn Theme) -> bool {
        self.age_ms < t.motion(MotionToken::RippleGrowMs) + t.motion(MotionToken::RippleFadeMs)
    }

    fn draw(&self, c: &mut dyn Canvas, t: &dyn Theme) {
        let grow = t.motion(MotionToken::RippleGrowMs).max(1) as i64;
        let fade = t.motion(MotionToken::RippleFadeMs).max(1) as i64;
        let age = self.age_ms as i64;
        // Ease-out (quadratic) growth.
        let p = (age * 1000 / grow).min(1000);
        let eased = 1000 - (1000 - p) * (1000 - p) / 1000;
        let r = (self.max_r as i64 * eased / 1000) as i32;
        // Full strength while growing, then fade out.
        let color = t.color(ColorToken::Ripple);
        let color = if age <= grow {
            color
        } else {
            color.fade((grow + fade - age) as i32, fade as i32)
        };
        if r <= 0 || color.a == 0 {
            return;
        }
        let top = (self.cy - r).max(self.bounds.y);
        let bot = (self.cy + r).min(self.bounds.bottom() - 1);
        for y in top..=bot {
            let dy = (y - self.cy) as i64;
            let hw = isqrt(r as i64 * r as i64 - dy * dy) as i32;
            if let Some((sx0, sx1)) = row_span(self.bounds, self.corner, y) {
                let x0 = (self.cx - hw).max(sx0);
                let x1 = (self.cx + hw + 1).min(sx1);
                if x0 < x1 {
                    c.fill_rect(x0, y, x1 - x0, 1, color);
                }
            }
        }
    }
}

// ===========================================================================
// Strings (Suna shipped English and Dutch)
// ===========================================================================

#[derive(Clone, Copy, Debug)]
pub struct Strings {
    pub new_tab: &'static str,
    pub address_placeholder: &'static str,
    pub loading: &'static str,
    pub failed: &'static str,
    pub insecure: &'static str,
    pub unsupported: &'static str,
    pub bad_address: &'static str,
    pub no_renderer: &'static str,
    pub no_renderer_detail: &'static str,
    pub new_tab_page: &'static str,
    pub search_unavailable: &'static str,
    pub no_blur: &'static str,
    pub tab_limit: &'static str,
}

impl Strings {
    pub const EN: Strings = Strings {
        new_tab: "New tab",
        address_placeholder: "Search or enter an address",
        loading: "Loading...",
        failed: "This page couldn't be loaded",
        insecure: "Only secure (https) addresses can be opened",
        unsupported: "This kind of address can't be opened",
        bad_address: "That address isn't valid",
        no_renderer: "Web pages can't be shown on fusionOS yet",
        no_renderer_detail: "The browser shell works; page rendering is a placeholder.",
        new_tab_page: "fusionOS new tab",
        search_unavailable: "Web search is unavailable; a provider will be chosen later",
        no_blur: "Backdrop blur unavailable: compositor support required",
        tab_limit: "The 16-tab limit has been reached",
    };
    pub const NL: Strings = Strings {
        new_tab: "Nieuw tabblad",
        address_placeholder: "Zoek of typ een adres",
        loading: "Laden...",
        failed: "Deze pagina kon niet geladen worden",
        insecure: "Alleen veilige (https) adressen kunnen open",
        unsupported: "Dit soort adres kan niet open",
        bad_address: "Dat adres klopt niet",
        no_renderer: "Webpagina's tonen kan nog niet op fusionOS",
        no_renderer_detail: "De browser zelf werkt; het tonen van pagina's is een plaatshouder.",
        new_tab_page: "fusionOS-nieuw tabblad",
        search_unavailable: "Webzoeken is niet beschikbaar; een provider wordt later gekozen",
        no_blur: "Achtergrondvervaging niet beschikbaar: compositor vereist",
        tab_limit: "De limiet van 16 tabbladen is bereikt",
    };
}

// ===========================================================================
// Layout
// ===========================================================================

#[derive(Clone, Debug, Default)]
pub struct TabSlot {
    pub id: TabId,
    pub rect: Rect,
    pub close: Rect,
}

/// Every rectangle of the chrome, computed from geometry tokens.
/// (Replaces the flexbox rows of `.browse-bar`.)
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub window: Rect,
    pub panel: Rect,
    pub tab_strip: Rect,
    pub tabs: Vec<TabSlot>,
    pub new_tab: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub address: Rect,
    pub load_bar: Rect,
    pub toast: Rect,
    /// The part of the page not covered by the floating chrome.
    pub page_safe: Rect,
}

impl Layout {
    pub fn compute(w: i32, h: i32, t: &dyn Theme, tabs: &[Tab]) -> Layout {
        let m = |k| t.metric(k);
        let margin = m(MetricToken::ChromeMargin);
        let s = m(MetricToken::SpaceS);
        let xs = m(MetricToken::SpaceXs);
        let strip_h = m(MetricToken::TabStripHeight);
        let bar_h = m(MetricToken::ToolbarHeight);
        let ctl = m(MetricToken::ControlHeight);
        let icon = m(MetricToken::IconSize);

        let window = Rect::new(0, 0, w, h);
        let panel = Rect::new(margin, margin, (w - 2 * margin).max(0), strip_h + bar_h);

        // Tab strip: tabs share the width between min and max, "+" on the right.
        let new_tab = Rect::new(
            panel.right() - s - ctl,
            panel.y + (strip_h - ctl) / 2,
            ctl,
            ctl,
        );
        let tab_strip = Rect::new(
            panel.x + s,
            panel.y,
            (new_tab.x - xs - panel.x - s).max(0),
            strip_h,
        );
        let n = tabs.len().max(1) as i32;
        let mut tw =
            (tab_strip.w / n).clamp(m(MetricToken::TabMinWidth), m(MetricToken::TabMaxWidth));
        if tw * n > tab_strip.w {
            tw = tab_strip.w / n; // many tabs: shrink below the minimum rather than overflow
        }
        let tab_h = strip_h - 2 * xs;
        let slots = tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let rect = Rect::new(
                    tab_strip.x + i as i32 * tw + xs / 2,
                    panel.y + xs,
                    tw - xs,
                    tab_h,
                );
                let cs = icon.min(rect.h);
                let close = Rect::new(rect.right() - xs - cs, rect.cy() - cs / 2, cs, cs);
                TabSlot {
                    id: tab.id,
                    rect,
                    close,
                }
            })
            .collect();

        // Toolbar: back, forward, reload, then the URL field.
        let row_y = panel.y + strip_h + (bar_h - ctl) / 2;
        let back = Rect::new(panel.x + s, row_y, ctl, ctl);
        let forward = Rect::new(back.right() + xs, row_y, ctl, ctl);
        let reload = Rect::new(forward.right() + xs, row_y, ctl, ctl);
        let address = Rect::new(
            reload.right() + s,
            row_y,
            (panel.right() - s - reload.right() - s).max(0),
            ctl,
        );

        let lb_h = m(MetricToken::LoadBarHeight);
        let inset = m(MetricToken::RadiusPanel).min(panel.w / 2);
        let load_bar = Rect::new(
            panel.x + inset,
            panel.bottom() - lb_h - 1,
            (panel.w - 2 * inset).max(0),
            lb_h,
        );

        let toast_w = (panel.w * 3 / 4).max(0);
        let toast = Rect::new(panel.cx() - toast_w / 2, panel.bottom() + s, toast_w, ctl);
        let top = panel.bottom() + m(MetricToken::SpaceM);
        let page_safe = Rect::new(
            margin,
            top,
            (w - 2 * margin).max(0),
            (h - top - margin).max(0),
        );

        Layout {
            window,
            panel,
            tab_strip,
            tabs: slots,
            new_tab,
            back,
            forward,
            reload,
            address,
            load_bar,
            toast,
            page_safe,
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Hit {
        if self.panel.contains(x, y) {
            for s in &self.tabs {
                if s.close.contains(x, y) {
                    return Hit::CloseTab(s.id);
                }
                if s.rect.contains(x, y) {
                    return Hit::Tab(s.id);
                }
            }
            let targets = [
                (self.new_tab, Hit::NewTab),
                (self.back, Hit::Back),
                (self.forward, Hit::Forward),
                (self.reload, Hit::Reload),
                (self.address, Hit::Address),
            ];
            for (r, h) in targets {
                if r.contains(x, y) {
                    return h;
                }
            }
            if self.tab_strip.contains(x, y) {
                return Hit::TabStrip;
            }
            return Hit::Chrome;
        }
        if self.window.contains(x, y) {
            Hit::Page
        } else {
            Hit::None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(TabId),
    CloseTab(TabId),
    NewTab,
    Back,
    Forward,
    Reload,
    Address,
    TabStrip,
    Chrome,
    Page,
    None,
}

// ===========================================================================
// URL field editing
// ===========================================================================

/// The editable address bar. `caret` is a byte index on a char boundary.
#[derive(Clone, Debug, Default)]
pub struct AddressField {
    pub focused: bool,
    pub text: String,
    pub caret: usize,
    /// Everything is selected right after focusing (typing replaces it).
    pub select_all: bool,
}

impl AddressField {
    /// Caps the buffer so a pasted novel can't eat kernel memory.
    pub const MAX_LEN: usize = 2048;

    pub fn focus(&mut self, current: &str) {
        self.focused = true;
        self.text = String::from(current);
        self.caret = self.text.len();
        self.select_all = !self.text.is_empty();
    }
    pub fn blur(&mut self) {
        self.focused = false;
        self.select_all = false;
    }
    fn clear_selection(&mut self) -> bool {
        if self.select_all {
            self.text.clear();
            self.caret = 0;
            self.select_all = false;
            return true;
        }
        false
    }
    pub fn insert(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.clear_selection();
        if self.text.len() + ch.len_utf8() > Self::MAX_LEN {
            return;
        }
        self.text.insert(self.caret, ch);
        self.caret += ch.len_utf8();
    }
    pub fn backspace(&mut self) {
        if self.clear_selection() || self.caret == 0 {
            return;
        }
        let prev = self.text[..self.caret]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.text.replace_range(prev..self.caret, "");
        self.caret = prev;
    }
    pub fn delete(&mut self) {
        if self.clear_selection() || self.caret >= self.text.len() {
            return;
        }
        let next = self.text[self.caret..]
            .char_indices()
            .nth(1)
            .map(|(i, _)| self.caret + i)
            .unwrap_or(self.text.len());
        self.text.replace_range(self.caret..next, "");
    }
    pub fn left(&mut self) {
        if self.select_all {
            self.select_all = false;
            self.caret = 0;
            return;
        }
        self.caret = self.text[..self.caret]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    pub fn right(&mut self) {
        if self.select_all {
            self.select_all = false;
            self.caret = self.text.len();
            return;
        }
        if let Some(c) = self.text[self.caret..].chars().next() {
            self.caret += c.len_utf8();
        }
    }
    pub fn home(&mut self) {
        self.select_all = false;
        self.caret = 0;
    }
    pub fn end(&mut self) {
        self.select_all = false;
        self.caret = self.text.len();
    }
}

// ===========================================================================
// Chrome state (everything the UI owns that the engine doesn't)
// ===========================================================================

#[derive(Clone, Debug, Default)]
pub struct Chrome {
    pub layout: Layout,
    pub address: AddressField,
    ripples: Vec<Ripple>,
    toast: Option<(&'static str, u32)>,
    clock_ms: u32,
}

impl Chrome {
    pub fn relayout(&mut self, w: i32, h: i32, t: &dyn Theme, browser: &Browser) {
        self.layout = Layout::compute(w, h, t, browser.tabs.tabs());
    }

    /// ColorOS-style touch feedback on whatever was tapped.
    pub fn ripple(&mut self, hit: Hit, x: i32, y: i32, t: &dyn Theme) {
        let l = &self.layout;
        let target = match hit {
            Hit::Tab(id) => l
                .tabs
                .iter()
                .find(|s| s.id == id)
                .map(|s| (s.rect, t.metric(MetricToken::RadiusTab))),
            Hit::CloseTab(id) => l
                .tabs
                .iter()
                .find(|s| s.id == id)
                .map(|s| (s.close, s.close.w / 2)),
            Hit::NewTab => Some((l.new_tab, l.new_tab.w / 2)),
            Hit::Back => Some((l.back, l.back.w / 2)),
            Hit::Forward => Some((l.forward, l.forward.w / 2)),
            Hit::Reload => Some((l.reload, l.reload.w / 2)),
            Hit::Address => Some((l.address, t.metric(MetricToken::RadiusControl))),
            Hit::TabStrip => Some((l.tab_strip, t.metric(MetricToken::RadiusPanel))),
            Hit::Chrome => Some((l.panel, t.metric(MetricToken::RadiusPanel))),
            Hit::Page => Some((l.window, t.metric(MetricToken::RadiusPanel))),
            Hit::None => None,
        };
        if let Some((r, corner)) = target {
            self.ripples.push(Ripple::new(r, corner, x, y));
            if self.ripples.len() > 8 {
                self.ripples.remove(0);
            }
        }
    }

    pub fn toast(&mut self, text: &'static str, t: &dyn Theme) {
        self.toast = Some((text, t.motion(MotionToken::ToastMs)));
    }

    /// Escape dismisses transient UI and address focus without navigating.
    pub fn dismiss(&mut self) -> bool {
        let dismissed = self.address.focused || self.toast.is_some();
        self.address.blur();
        self.toast = None;
        dismissed
    }

    /// Advances animations. Returns true while something still moves.
    pub fn tick(&mut self, dt_ms: u32, t: &dyn Theme, browser: &Browser) -> bool {
        self.clock_ms = self.clock_ms.wrapping_add(dt_ms);
        for r in &mut self.ripples {
            r.age_ms = r.age_ms.saturating_add(dt_ms);
        }
        self.ripples.retain(|r| r.alive(t));
        if let Some((_, left)) = &mut self.toast {
            *left = left.saturating_sub(dt_ms);
            if *left == 0 {
                self.toast = None;
            }
        }
        let loading = browser
            .tabs
            .active()
            .map(|t| t.is_loading())
            .unwrap_or(false);
        !self.ripples.is_empty() || self.toast.is_some() || loading || self.address.focused
    }

    fn caret_visible(&self, t: &dyn Theme) -> bool {
        let blink = t.motion(MotionToken::CaretBlinkMs).max(1);
        (self.clock_ms / blink) & 1 == 0
    }
}

// ===========================================================================
// Page area
// ===========================================================================

/// Draws the page itself.
pub trait PageRenderer {
    fn draw(
        &self,
        c: &mut dyn Canvas,
        t: &dyn Theme,
        s: &Strings,
        window: Rect,
        safe: Rect,
        tab: Option<&Tab>,
    );
}

/// STUB / placeholder. Why: showing a real web page needs an HTML parser, the
/// CSS cascade and layout, a JavaScript VM, image/font decoders and a
/// painter. That is a full web engine, explicitly out of scope, and fusionOS
/// deliberately has none. This card shows which page the tab is on and what
/// state its load is in, so the shell can be used end to end.
/// Replace it with a real `PageRenderer` (e.g. a reader-mode text renderer
/// fed by the [`super::engine::PageLoader`]) when one exists.
pub struct PlaceholderPage;

impl PageRenderer for PlaceholderPage {
    fn draw(
        &self,
        c: &mut dyn Canvas,
        t: &dyn Theme,
        s: &Strings,
        window: Rect,
        safe: Rect,
        tab: Option<&Tab>,
    ) {
        c.fill_rect(
            window.x,
            window.y,
            window.w,
            window.h,
            t.color(ColorToken::BaseBackground),
        );
        let body = t.metric(MetricToken::TextBody);
        let cap = t.metric(MetricToken::TextCaption);
        let pad = t.metric(MetricToken::SpaceM);
        let url = tab.and_then(|t| t.url());
        let new_tab = url.map(|u| u.is_new_tab()).unwrap_or(true);

        let (title, line1, line2, line_color) = match (new_tab, tab.map(|t| &t.state)) {
            (true, _) => (
                String::from("fusionOS"),
                s.new_tab_page,
                s.search_unavailable,
                ColorToken::BaseLabelSecondary,
            ),
            (false, Some(LoadState::Loading { .. })) => {
                (host_of(tab), s.loading, "", ColorToken::BaseLabelSecondary)
            }
            (false, Some(LoadState::Failed(e))) => (
                host_of(tab),
                s.failed,
                load_error_text(e),
                ColorToken::BaseCritical,
            ),
            _ => (
                host_of(tab),
                s.no_renderer,
                s.no_renderer_detail,
                ColorToken::BaseLabelSecondary,
            ),
        };

        let card_w = (safe.w - 2 * pad).min(body * 30).max(0);
        let lines = 1 + (!line2.is_empty()) as i32 + (!title.is_empty()) as i32;
        let card_h = pad * 2 + lines * body + (lines - 1) * t.metric(MetricToken::SpaceS);
        let card = Rect::new(
            safe.cx() - card_w / 2,
            safe.cy() - card_h / 2,
            card_w,
            card_h,
        );
        if card.is_empty() {
            return;
        }
        // The page card is flat: only the floating chrome owns a glass panel.
        fill_round_rect(
            c,
            card,
            t.metric(MetricToken::RadiusPanel),
            t.color(ColorToken::BaseControlFill),
        );
        let inner = card.w - 2 * pad;
        let mut y = card.y + pad;
        let step = body + t.metric(MetricToken::SpaceS);
        if !title.is_empty() {
            centred_text(
                c,
                card,
                y,
                &title,
                body,
                inner,
                t.color(ColorToken::BaseLabel),
            );
            y += step;
        }
        centred_text(c, card, y, line1, body, inner, t.color(line_color));
        y += step;
        if !line2.is_empty() {
            centred_text(
                c,
                card,
                y + (body - cap) / 2,
                line2,
                cap,
                inner,
                t.color(ColorToken::BaseLabelTertiary),
            );
        }
        // Backdrop blur is compositor-only. This visible notice prevents the
        // four software-drawn layers from being mistaken for a working blur.
        centred_text(
            c,
            safe,
            safe.bottom() - cap,
            s.no_blur,
            cap,
            safe.w,
            t.color(ColorToken::BaseLabelTertiary),
        );
    }
}

fn host_of(tab: Option<&Tab>) -> String {
    tab.and_then(|t| t.url())
        .map(|u| u.display_host())
        .unwrap_or_default()
}

fn load_error_text(e: &LoadError) -> &'static str {
    match e {
        LoadError::Network => "network error",
        LoadError::Tls => "secure connection failed",
        LoadError::Timeout => "timed out",
        LoadError::Unsupported => "loading is not supported yet",
        LoadError::Other(_) => "error",
    }
}

fn centred_text(
    c: &mut dyn Canvas,
    area: Rect,
    y: i32,
    text: &str,
    size: i32,
    max_w: i32,
    color: Rgba,
) {
    let fitted = fit_text(c, text, size, max_w);
    let w = c.text_width(&fitted, size);
    c.draw_text(area.cx() - w / 2, y, &fitted, size, color);
}

/// Truncates with "..." so `text` fits in `max_w` (binary search on chars).
pub fn fit_text(c: &dyn Canvas, text: &str, size: i32, max_w: i32) -> String {
    if c.text_width(text, size) <= max_w {
        return String::from(text);
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let mut s: String = chars[..mid].iter().collect();
        s.push_str("...");
        if c.text_width(&s, size) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut s: String = chars[..lo].iter().collect();
    s.push_str("...");
    s
}

/// The tail of `text[..caret]` that fits, so the caret stays visible while typing.
fn tail_fit<'a>(c: &dyn Canvas, text: &'a str, size: i32, max_w: i32) -> &'a str {
    let mut start = 0;
    while start < text.len() && c.text_width(&text[start..], size) > max_w {
        start += text[start..]
            .chars()
            .next()
            .map(|ch| ch.len_utf8())
            .unwrap_or(1);
    }
    &text[start..]
}

// ===========================================================================
// Icons (strokes only, replacing Suna's inline SVG paths)
// ===========================================================================

/// cos/sin × 1000 every 30°, for the reload arc (no trig on bare metal).
const CIRCLE: [(i32, i32); 12] = [
    (1000, 0),
    (866, 500),
    (500, 866),
    (0, 1000),
    (-500, 866),
    (-866, 500),
    (-1000, 0),
    (-866, -500),
    (-500, -866),
    (0, -1000),
    (500, -866),
    (866, -500),
];

#[derive(Clone, Copy)]
enum Icon {
    Back,
    Forward,
    Reload,
    Stop,
    Plus,
    Close,
    Lock,
}

fn draw_icon(c: &mut dyn Canvas, icon: Icon, r: Rect, size: i32, stroke: i32, col: Rgba) {
    let (cx, cy) = (r.cx(), r.cy());
    let h = size / 2;
    let q = size / 4;
    let mut line = |x0, y0, x1, y1| c.draw_line(x0, y0, x1, y1, stroke, col);
    match icon {
        Icon::Back => {
            line(cx + q / 2, cy - h + q / 2, cx - q, cy);
            line(cx - q, cy, cx + q / 2, cy + h - q / 2);
        }
        Icon::Forward => {
            line(cx - q / 2, cy - h + q / 2, cx + q, cy);
            line(cx + q, cy, cx - q / 2, cy + h - q / 2);
        }
        Icon::Reload => {
            let rad = h - stroke;
            let pt = |i: usize| {
                (
                    cx + CIRCLE[i % 12].0 * rad / 1000,
                    cy + CIRCLE[i % 12].1 * rad / 1000,
                )
            };
            for i in 2..12 {
                let (a, b) = (pt(i), pt(i + 1));
                line(a.0, a.1, b.0, b.1);
            }
            let tip = pt(0);
            line(tip.0, tip.1, tip.0 - q, tip.1 - q);
            line(tip.0, tip.1, tip.0 + q, tip.1 - q);
        }
        Icon::Stop | Icon::Close => {
            let d = if matches!(icon, Icon::Close) {
                q
            } else {
                h - q / 2
            };
            line(cx - d, cy - d, cx + d, cy + d);
            line(cx + d, cy - d, cx - d, cy + d);
        }
        Icon::Plus => {
            line(cx - h + q / 2, cy, cx + h - q / 2, cy);
            line(cx, cy - h + q / 2, cx, cy + h - q / 2);
        }
        Icon::Lock => {
            let bw = h + q / 2;
            let top = cy - q / 2;
            c.fill_rect(cx - bw / 2, top, bw, h, col);
            let mut line = |x0, y0, x1, y1| c.draw_line(x0, y0, x1, y1, stroke, col);
            line(cx - q, top, cx - q, top - q);
            line(cx + q, top, cx + q, top - q);
            line(cx - q, top - q, cx + q, top - q);
        }
    }
}

// ===========================================================================
// Drawing the whole browser
// ===========================================================================

pub struct DrawContext<'a> {
    pub theme: &'a dyn Theme,
    pub strings: &'a Strings,
    pub browser: &'a Browser,
    pub chrome: &'a Chrome,
    pub page: &'a dyn PageRenderer,
}

pub fn draw(c: &mut dyn Canvas, cx: &DrawContext) {
    let t = cx.theme;
    let l = &cx.chrome.layout;
    let active = cx.browser.tabs.active();

    // Page first: the chrome floats over it (iOS 27 floating glass).
    cx.page
        .draw(c, t, cx.strings, l.window, l.page_safe, active);

    draw_glass(c, t, l.panel, t.metric(MetricToken::RadiusPanel));
    draw_tabs(c, cx);
    draw_toolbar(c, cx);
    draw_address(c, cx);
    draw_load_bar(c, cx);
    for r in &cx.chrome.ripples {
        r.draw(c, t);
    }
    if let Some((text, _)) = cx.chrome.toast {
        let r = l.toast;
        fill_round_rect(c, r, r.h / 2, t.color(ColorToken::BaseControlFillSelected));
        let size = t.metric(MetricToken::TextCaption);
        let pad = t.metric(MetricToken::SpaceM);
        centred_text(
            c,
            r,
            r.cy() - size / 2,
            text,
            size,
            r.w - 2 * pad,
            t.color(ColorToken::BaseCritical),
        );
    }
}

fn draw_tabs(c: &mut dyn Canvas, cx: &DrawContext) {
    let t = cx.theme;
    let l = &cx.chrome.layout;
    let size = t.metric(MetricToken::TextCaption);
    let pad = t.metric(MetricToken::SpaceS);
    let icon = t.metric(MetricToken::IconSize);
    let stroke = t.metric(MetricToken::IconStroke);
    let active_id = cx.browser.tabs.active().map(|t| t.id);

    for slot in &l.tabs {
        let tab = match cx.browser.tabs.get(slot.id) {
            Some(t) => t,
            None => continue,
        };
        let is_active = Some(slot.id) == active_id;
        if is_active {
            fill_round_rect(
                c,
                slot.rect,
                t.metric(MetricToken::RadiusTab),
                t.color(ColorToken::BaseControlFillSelected),
            );
        }
        let title = if tab.url().map(|u| u.is_new_tab()).unwrap_or(true) {
            cx.strings.new_tab
        } else {
            tab.title()
        };
        let show_close = is_active || slot.rect.w >= t.metric(MetricToken::TabMinWidth);
        let text_right = if show_close {
            slot.close.x - pad / 2
        } else {
            slot.rect.right() - pad
        };
        let fitted = fit_text(c, title, size, text_right - slot.rect.x - pad);
        let col = if is_active {
            ColorToken::BaseLabel
        } else {
            ColorToken::BaseLabelSecondary
        };
        c.draw_text(
            slot.rect.x + pad,
            slot.rect.cy() - size / 2,
            &fitted,
            size,
            t.color(col),
        );
        if show_close {
            draw_icon(
                c,
                Icon::Close,
                slot.close,
                icon,
                stroke,
                t.color(ColorToken::BaseLabelSecondary),
            );
        }
    }
    draw_icon(
        c,
        Icon::Plus,
        l.new_tab,
        icon,
        stroke,
        t.color(ColorToken::BaseLabel),
    );
}

fn draw_toolbar(c: &mut dyn Canvas, cx: &DrawContext) {
    let t = cx.theme;
    let l = &cx.chrome.layout;
    let icon = t.metric(MetricToken::IconSize);
    let stroke = t.metric(MetricToken::IconStroke);
    let tab = cx.browser.tabs.active();
    let on = t.color(ColorToken::BaseLabel);
    let off = t.color(ColorToken::BaseLabelTertiary);
    let can_back = tab.map(|t| t.history.can_back()).unwrap_or(false);
    let can_fwd = tab.map(|t| t.history.can_forward()).unwrap_or(false);
    let loading = tab.map(|t| t.is_loading()).unwrap_or(false);
    draw_icon(
        c,
        Icon::Back,
        l.back,
        icon,
        stroke,
        if can_back { on } else { off },
    );
    draw_icon(
        c,
        Icon::Forward,
        l.forward,
        icon,
        stroke,
        if can_fwd { on } else { off },
    );
    draw_icon(
        c,
        if loading { Icon::Stop } else { Icon::Reload },
        l.reload,
        icon,
        stroke,
        on,
    );
}

fn draw_address(c: &mut dyn Canvas, cx: &DrawContext) {
    let t = cx.theme;
    let l = &cx.chrome.layout;
    let f = &cx.chrome.address;
    let r = l.address;
    if r.is_empty() {
        return;
    }
    let radius = t.metric(MetricToken::RadiusControl);
    // The omnibox is a flat control on the Browser's single glass panel.
    fill_round_rect(c, r, radius, t.color(ColorToken::BaseControlFill));
    if f.focused {
        stroke_round_rect(
            c,
            r,
            radius,
            t.metric(MetricToken::Hairline).max(1),
            t.color(ColorToken::BaseAccent),
        );
    }

    let size = t.metric(MetricToken::TextBody);
    let pad = t.metric(MetricToken::SpaceM);
    let icon = t.metric(MetricToken::IconSize);
    let stroke = t.metric(MetricToken::IconStroke);
    let ty = r.cy() - size / 2;
    let mut x = r.x + pad;
    let right = r.right() - pad;
    let url = cx.browser.tabs.active().and_then(|t| t.url());

    if f.focused {
        let shown = tail_fit(c, &f.text[..f.caret], size, right - x);
        if f.text.is_empty() {
            c.draw_text(
                x,
                ty,
                &fit_text(c, cx.strings.address_placeholder, size, right - x),
                size,
                t.color(ColorToken::BaseLabelTertiary),
            );
        } else {
            let start = f.caret - shown.len();
            let visible = fit_tail_end(c, &f.text[start..], size, right - x);
            if f.select_all {
                let w = c.text_width(visible, size);
                c.fill_rect(x, ty, w, size, t.color(ColorToken::BaseAccent).fade(1, 3));
            }
            c.draw_text(x, ty, visible, size, t.color(ColorToken::BaseLabel));
        }
        if cx.chrome.caret_visible(t) && !f.select_all {
            let cxp = x + c.text_width(shown, size);
            c.fill_rect(
                cxp,
                ty,
                stroke.max(1),
                size,
                t.color(ColorToken::BaseAccent),
            );
        }
        return;
    }

    match url {
        Some(u) if !u.is_new_tab() => {
            if u.is_secure() {
                let ir = Rect::new(x, r.cy() - icon / 2, icon, icon);
                draw_icon(
                    c,
                    Icon::Lock,
                    ir,
                    icon * 3 / 4,
                    stroke,
                    t.color(ColorToken::BaseLabelSecondary),
                );
                x += icon + t.metric(MetricToken::SpaceXs);
            }
            let host = u.display_host();
            c.draw_text(
                x,
                ty,
                &fit_text(c, &host, size, right - x),
                size,
                t.color(ColorToken::BaseLabel),
            );
        }
        _ => {
            let p = fit_text(c, cx.strings.address_placeholder, size, right - x);
            c.draw_text(x, ty, &p, size, t.color(ColorToken::BaseLabelTertiary));
        }
    }
}

/// Clips the end of `text` to `max_w` without an ellipsis (text after the caret).
fn fit_tail_end<'a>(c: &dyn Canvas, text: &'a str, size: i32, max_w: i32) -> &'a str {
    let mut end = text.len();
    while end > 0 && c.text_width(&text[..end], size) > max_w {
        end = text[..end]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    &text[..end]
}

fn draw_load_bar(c: &mut dyn Canvas, cx: &DrawContext) {
    let t = cx.theme;
    let r = cx.chrome.layout.load_bar;
    let tab = match cx.browser.tabs.active() {
        Some(t) => t,
        None => return,
    };
    let accent = t.color(ColorToken::BaseAccent);
    match tab.state {
        LoadState::Loading { progress: Some(p) } => {
            c.fill_rect(r.x, r.y, r.w * p as i32 / 1000, r.h, accent);
        }
        LoadState::Loading { progress: None } => {
            // Indeterminate: a third-width segment sweeping left to right.
            let period = t.motion(MotionToken::LoadSweepMs).max(1);
            let phase = (cx.chrome.clock_ms % period) as i32;
            let seg = r.w / 3;
            let x = r.x - seg + (r.w + seg) * phase / period as i32;
            let x0 = x.max(r.x);
            let x1 = (x + seg).min(r.right());
            if x1 > x0 {
                c.fill_rect(x0, r.y, x1 - x0, r.h, accent);
            }
        }
        _ => {}
    }
}
