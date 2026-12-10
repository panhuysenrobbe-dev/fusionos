//! fusionOS browser app: the browser shell from Suna, ported to `no_std` Rust.
//!
//! - [`engine`]: URL parsing, address-bar rules, tabs, back/forward history,
//!   navigation state. Pure logic, no drawing.
//! - [`ui`]: tab strip, toolbar, URL bar and the 5-layer glass, drawn with
//!   `fill_rect` / `draw_line` / `draw_text` through the [`ui::Canvas`] trait.
//! - this file: the app entry ([`BrowserApp`]) and its browser-local event type.
//!
//! Integration deviation from Opus's drop-in sketch: its sources landed as
//! `apps/{mod,ui,engine}.rs` and its module root replaced the existing app
//! exports. They are preserved under `apps::browser`; [`runtime`] maps real
//! FusionOS UI events, and [`canvas`] supplies live Phase 2 tokens and glass.
//! The engine remains an honest URL/loading placeholder with no web stack.
//!
//! Needs `alloc` (String / Vec), nothing from `std`. The crate root must have
//! `extern crate alloc;` and a global allocator, as any fusionOS app does.
//!
//! Host loop, once per frame:
//! ```ignore
//! for ev in compositor.events() { app.handle_event(&ev); }
//! app.tick(dt_ms);
//! app.drive(&mut loader);            // hand load requests to the network stub
//! loader.pump(app.browser_mut());    // every placeholder load fails visibly
//! if app.needs_redraw() { app.draw(&mut surface); }
//! ```

pub mod canvas;
pub mod engine;
pub mod runtime;
pub mod ui;

use alloc::string::ToString;

use engine::{Browser, NavError, PageLoader, Policy, SearchProvider, UrlError};
use ui::{
    Canvas, Chrome, DrawContext, Hit, MetricToken, PageRenderer, PlaceholderPage, Strings, Theme,
};

// ===========================================================================
// Input
// ===========================================================================
//
// INTEGRATION SEAM: if fusionOS already defines `UiEvent`, delete the three
// types below and `use` yours; the variants used are Tap, Swipe and KeyDown.
//
// How Suna's DOM events map:
//   click / pointerdown+pointerup (no movement)  -> UiEvent::Tap
//   pointerdown+move+pointerup (moved > slop)    -> UiEvent::Swipe
//   wheel / trackpad scroll                      -> UiEvent::Swipe (dx, dy)
//   keydown                                      -> UiEvent::KeyDown
//   input / beforeinput (typed characters)       -> UiEvent::KeyDown { key: Key::Char(c) }
//   keyup, pointerenter/hover, focus/blur        -> dropped. Suna used hover only
//                                                   to pre-fetch pages, which needs
//                                                   a network; focus is tracked
//                                                   by the app itself.
// If the compositor delivers raw pointer events instead of gestures, run them
// through [`GestureRecognizer`].

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Super / Command key.
    pub meta: bool,
}

impl Modifiers {
    /// Ctrl on most keyboards, Meta (Command) on Mac-style ones.
    pub fn command(&self) -> bool {
        self.ctrl || self.meta
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    F5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEvent {
    Tap {
        x: i32,
        y: i32,
    },
    /// Start point plus total movement; `duration_ms` lets the app tell a flick
    /// from a slow drag if it wants to.
    Swipe {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
        duration_ms: u32,
    },
    KeyDown {
        key: Key,
        mods: Modifiers,
    },
}

/// Turns raw pointer down/move/up into Tap or Swipe.
/// Only needed when the compositor doesn't do gesture recognition itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct GestureRecognizer {
    down: Option<(i32, i32, u32)>,
    last: (i32, i32),
    moved: bool,
}

impl GestureRecognizer {
    /// Movement below this still counts as a tap (finger jitter).
    pub const TAP_SLOP_PX: i32 = 10;

    pub fn pointer_down(&mut self, x: i32, y: i32, time_ms: u32) {
        self.down = Some((x, y, time_ms));
        self.last = (x, y);
        self.moved = false;
    }

    pub fn pointer_move(&mut self, x: i32, y: i32) {
        if let Some((sx, sy, _)) = self.down {
            self.last = (x, y);
            if (x - sx).abs() > Self::TAP_SLOP_PX || (y - sy).abs() > Self::TAP_SLOP_PX {
                self.moved = true;
            }
        }
    }

    pub fn pointer_up(&mut self, x: i32, y: i32, time_ms: u32) -> Option<UiEvent> {
        self.pointer_move(x, y);
        let (sx, sy, t0) = self.down.take()?;
        if self.moved {
            Some(UiEvent::Swipe {
                x: sx,
                y: sy,
                dx: x - sx,
                dy: y - sy,
                duration_ms: time_ms.wrapping_sub(t0),
            })
        } else {
            Some(UiEvent::Tap { x: sx, y: sy })
        }
    }

    pub fn cancel(&mut self) {
        self.down = None;
    }
}

// ===========================================================================
// App entry
// ===========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Dutch,
}

pub struct BrowserConfig {
    pub search: SearchProvider,
    pub policy: Policy,
    pub language: Language,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        BrowserConfig {
            search: SearchProvider,
            policy: Policy::default(),
            language: Language::English,
        }
    }
}

/// The browser app. Generic over the theme so fusionOS passes its own token
/// table (`T` may be a reference, `&'static MyTheme`, thanks to the blanket impl).
pub struct BrowserApp<T: Theme> {
    theme: T,
    strings: Strings,
    browser: Browser,
    chrome: Chrome,
    page: PlaceholderPage,
    size: (i32, i32),
    dirty: bool,
}

impl<T: Theme> BrowserApp<T> {
    pub fn new(theme: T, config: BrowserConfig, width: i32, height: i32) -> Self {
        let strings = match config.language {
            Language::English => Strings::EN,
            Language::Dutch => Strings::NL,
        };
        let browser = Browser::new(config.search, config.policy);
        let mut app = BrowserApp {
            theme,
            strings,
            browser,
            chrome: Chrome::default(),
            page: PlaceholderPage,
            size: (width, height),
            dirty: true,
        };
        app.relayout();
        // A fresh window starts with the cursor in the address bar.
        app.chrome.address.focus("");
        app
    }

    pub fn browser(&self) -> &Browser {
        &self.browser
    }
    pub fn browser_mut(&mut self) -> &mut Browser {
        self.dirty = true; // load results arrive through here
        &mut self.browser
    }

    /// Opens an address or search in the active tab (Suna's `Browse.open` /
    /// `Browse.search`, e.g. "Search the web" for the current topic).
    pub fn open(&mut self, input: &str) -> Result<(), NavError> {
        self.chrome.address.blur();
        let r = self.browser.navigate_input(input).map(|_| ());
        self.after_nav(r)
    }

    pub fn resize(&mut self, width: i32, height: i32) {
        self.size = (width, height);
        self.relayout();
    }

    fn relayout(&mut self) {
        self.chrome
            .relayout(self.size.0, self.size.1, &self.theme, &self.browser);
        self.dirty = true;
    }

    /// Hands pending loads and cancellations to the network layer.
    pub fn drive(&mut self, loader: &mut dyn PageLoader) {
        self.browser.drive(loader);
    }

    /// Advances animations; returns true while the app wants more frames.
    pub fn tick(&mut self, dt_ms: u32) -> bool {
        let animating = self.chrome.tick(dt_ms, &self.theme, &self.browser);
        if animating {
            self.dirty = true;
        }
        animating
    }

    pub fn needs_redraw(&self) -> bool {
        self.dirty
    }

    pub fn draw(&mut self, canvas: &mut dyn Canvas) {
        if canvas.size() != self.size {
            let (w, h) = canvas.size();
            self.resize(w, h);
        }
        // Tab count/titles may have changed since the last layout.
        self.chrome
            .relayout(self.size.0, self.size.1, &self.theme, &self.browser);
        let page: &dyn PageRenderer = &self.page;
        let cx = DrawContext {
            theme: &self.theme,
            strings: &self.strings,
            browser: &self.browser,
            chrome: &self.chrome,
            page,
        };
        ui::draw(canvas, &cx);
        self.dirty = false;
    }

    /// Returns true when the event changed something on screen.
    pub fn handle_event(&mut self, ev: &UiEvent) -> bool {
        let changed = match *ev {
            UiEvent::Tap { x, y } => self.on_tap(x, y),
            UiEvent::Swipe { x, y, dx, dy, .. } => self.on_swipe(x, y, dx, dy),
            UiEvent::KeyDown { key, mods } => self.on_key(key, mods),
        };
        if changed {
            self.relayout();
        }
        changed
    }

    fn on_tap(&mut self, x: i32, y: i32) -> bool {
        let hit = self.chrome.layout.hit(x, y);
        self.chrome.ripple(hit, x, y, &self.theme);
        if hit != Hit::Address {
            self.chrome.address.blur();
        }
        match hit {
            Hit::Tab(id) => {
                self.browser.tabs.activate(id);
            }
            Hit::CloseTab(id) => self.close_tab(id),
            Hit::NewTab => self.new_tab(),
            Hit::Back => {
                let r = self.browser.back();
                let _ = self.after_nav(r);
            }
            Hit::Forward => {
                let r = self.browser.forward();
                let _ = self.after_nav(r);
            }
            Hit::Reload => self.reload_or_stop(),
            Hit::Address => {
                if !self.chrome.address.focused {
                    self.focus_address();
                }
            }
            Hit::TabStrip | Hit::Chrome | Hit::Page => {}
            Hit::None => return false,
        }
        true
    }

    fn on_swipe(&mut self, x: i32, y: i32, dx: i32, dy: i32) -> bool {
        let horizontal = dx.abs() > dy.abs() * 2;
        if !horizontal {
            return false; // vertical scrolling belongs to the (stub) page
        }
        match self.chrome.layout.hit(x, y) {
            // Swipe along the tab strip switches tabs.
            Hit::Tab(_) | Hit::TabStrip | Hit::NewTab => {
                self.browser.tabs.cycle(dx < 0);
                true
            }
            // Edge-style swipe on the page: right = back, left = forward.
            Hit::Page if dx.abs() >= self.theme.metric(MetricToken::SwipeNavDistance) => {
                let r = if dx > 0 {
                    self.browser.back()
                } else {
                    self.browser.forward()
                };
                self.after_nav(r).is_ok()
            }
            _ => false,
        }
    }

    fn on_key(&mut self, key: Key, mods: Modifiers) -> bool {
        // Shortcuts first (same as desktop browsers).
        if mods.command() {
            match key {
                Key::Char('t') | Key::Char('T') => {
                    self.new_tab();
                    return true;
                }
                Key::Char('w') | Key::Char('W') => {
                    if let Some(id) = self.browser.tabs.active().map(|t| t.id) {
                        self.close_tab(id);
                    }
                    return true;
                }
                Key::Char('l') | Key::Char('L') => {
                    self.focus_address();
                    return true;
                }
                Key::Char('r') | Key::Char('R') => {
                    self.reload_or_stop();
                    return true;
                }
                Key::Tab => {
                    self.browser.tabs.cycle(!mods.shift);
                    return true;
                }
                Key::Char('a') | Key::Char('A') if self.chrome.address.focused => {
                    let f = &mut self.chrome.address;
                    f.select_all = !f.text.is_empty();
                    return true;
                }
                _ => {}
            }
        }
        if mods.alt {
            match key {
                Key::Left => {
                    let r = self.browser.back();
                    return self.after_nav(r).is_ok();
                }
                Key::Right => {
                    let r = self.browser.forward();
                    return self.after_nav(r).is_ok();
                }
                _ => {}
            }
        }
        if key == Key::F5 {
            self.reload_or_stop();
            return true;
        }

        if key == Key::Escape {
            return self.chrome.dismiss();
        }

        let f = &mut self.chrome.address;
        if !f.focused {
            return false;
        }
        match key {
            Key::Char(c) if !mods.command() => f.insert(c),
            Key::Backspace => f.backspace(),
            Key::Delete => f.delete(),
            Key::Left => f.left(),
            Key::Right => f.right(),
            Key::Home | Key::Up => f.home(),
            Key::End | Key::Down => f.end(),
            Key::Escape => f.blur(),
            Key::Enter => {
                let text = core::mem::take(&mut f.text);
                f.blur();
                if !text.trim().is_empty() {
                    let r = self.browser.navigate_input(&text).map(|_| ());
                    if self.after_nav(r).is_err() {
                        // Keep what was typed so it can be fixed.
                        self.chrome.address.focus(&text);
                        self.chrome.address.select_all = false;
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn new_tab(&mut self) {
        if self.browser.tabs.len() >= engine::TabManager::MAX_TABS {
            self.chrome.toast(self.strings.tab_limit, &self.theme);
            return;
        }
        self.browser.new_tab();
        self.focus_address();
    }

    fn close_tab(&mut self, id: engine::TabId) {
        if self.browser.close_tab(id) {
            // Closing the last tab keeps Browser open on a fresh fusionOS page.
            self.browser.new_tab();
            self.chrome.address.focus("");
        }
    }

    fn reload_or_stop(&mut self) {
        let loading = self
            .browser
            .tabs
            .active()
            .map(|t| t.is_loading())
            .unwrap_or(false);
        if loading {
            self.browser.stop();
        } else {
            let r = self.browser.reload();
            let _ = self.after_nav(r);
        }
    }

    fn focus_address(&mut self) {
        let current = self
            .browser
            .tabs
            .active()
            .and_then(|t| t.url())
            .filter(|u| !u.is_new_tab())
            .map(|u| u.to_string())
            .unwrap_or_default();
        self.chrome.address.focus(&current);
    }

    /// Shows a toast for navigation errors the user should know about.
    fn after_nav(&mut self, r: Result<(), NavError>) -> Result<(), NavError> {
        if let Err(e) = r {
            let msg = match e {
                NavError::Insecure => Some(self.strings.insecure),
                NavError::UnsupportedScheme | NavError::InternalOrigin => {
                    Some(self.strings.unsupported)
                }
                NavError::BadInput(UrlError::Empty) => None,
                NavError::BadInput(_) => Some(self.strings.bad_address),
                NavError::SearchUnavailable => Some(self.strings.search_unavailable),
                NavError::NoTab | NavError::NothingToGoTo => None,
            };
            if let Some(m) = msg {
                self.chrome.toast(m, &self.theme);
            }
        }
        self.dirty = true;
        r
    }
}

// ===========================================================================
// Tests: drive the whole app headless with a recording canvas.
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::engine::{LoadState, StubLoader};
    use super::ui::{ColorToken, MotionToken, Rect, Rgba};
    use super::*;
    use alloc::vec::Vec;

    /// Test-only theme. The values are arbitrary placeholders that make the
    /// geometry testable; they are NOT fusionOS tokens.
    struct TestTheme;
    impl Theme for TestTheme {
        fn color(&self, t: ColorToken) -> Rgba {
            let n = t as u8;
            Rgba {
                r: n,
                g: n,
                b: n,
                a: 128,
            }
        }
        fn metric(&self, t: MetricToken) -> i32 {
            use MetricToken::*;
            match t {
                RadiusPanel => 20,
                RadiusControl => 12,
                RadiusTab => 10,
                SpaceXs => 4,
                SpaceS => 8,
                SpaceM => 16,
                ChromeMargin => 8,
                TabStripHeight => 40,
                ToolbarHeight => 48,
                ControlHeight => 36,
                IconSize => 20,
                IconStroke => 2,
                Hairline => 1,
                TabMinWidth => 80,
                TabMaxWidth => 220,
                LoadBarHeight => 2,
                TextBody => 16,
                TextCaption => 13,
                GlassShadowSize => 6,
                GlassBlurRadius => 24,
                GlassSpecularHeight => 18,
                SwipeNavDistance => 80,
            }
        }
        fn motion(&self, t: MotionToken) -> u32 {
            match t {
                MotionToken::RippleGrowMs => 250,
                MotionToken::RippleFadeMs => 200,
                MotionToken::CaretBlinkMs => 530,
                MotionToken::ToastMs => 2500,
                MotionToken::LoadSweepMs => 1200,
            }
        }
    }

    /// Records calls and checks every primitive stays on the surface.
    struct Rec {
        w: i32,
        h: i32,
        rects: usize,
        lines: usize,
        texts: Vec<alloc::string::String>,
        blurs: usize,
        strict: bool,
    }
    impl Canvas for Rec {
        fn size(&self) -> (i32, i32) {
            (self.w, self.h)
        }
        fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, _c: Rgba) {
            assert!(w >= 0 && h >= 0, "negative rect {} {} {} {}", x, y, w, h);
            assert!(
                !self.strict
                    || x >= -10 && y >= -10 && x + w <= self.w + 10 && y + h <= self.h + 10,
                "off-surface {} {} {} {}",
                x,
                y,
                w,
                h
            );
            self.rects += 1;
        }
        fn draw_line(&mut self, _: i32, _: i32, _: i32, _: i32, _: i32, _: Rgba) {
            self.lines += 1;
        }
        fn draw_text(&mut self, _x: i32, _y: i32, text: &str, _s: i32, _c: Rgba) {
            self.texts.push(text.into());
        }
        fn text_width(&self, text: &str, size: i32) -> i32 {
            text.chars().count() as i32 * size / 2
        }
        fn draw_glass(&mut self, _: Rect) {
            // Host-side logic tests only observe that the glass primitive was
            // exercised; QEMU inspects the real GlassFrame layers separately.
            self.blurs += 1;
        }
    }

    fn canvas() -> Rec {
        Rec {
            w: 1280,
            h: 800,
            rects: 0,
            lines: 0,
            texts: Vec::new(),
            blurs: 0,
            strict: true,
        }
    }
    fn key(c: char) -> UiEvent {
        UiEvent::KeyDown {
            key: Key::Char(c),
            mods: Modifiers::default(),
        }
    }
    fn press(k: Key) -> UiEvent {
        UiEvent::KeyDown {
            key: k,
            mods: Modifiers::default(),
        }
    }
    fn typed(app: &mut BrowserApp<TestTheme>, s: &str) {
        for c in s.chars() {
            app.handle_event(&key(c));
        }
    }

    #[test]
    fn search_is_unavailable_and_https_load_failure_is_visible() {
        let mut app = BrowserApp::new(TestTheme, BrowserConfig::default(), 1280, 800);
        let mut loader = StubLoader::default();
        typed(&mut app, "volcano");
        app.handle_event(&press(Key::Enter));
        assert_eq!(app.browser().tabs.active().unwrap().state, LoadState::Idle);
        assert_eq!(app.chrome.address.text, "volcano");
        let mut c = canvas();
        app.draw(&mut c);
        assert!(c
            .texts
            .iter()
            .any(|text| text.contains("search is unavailable")));
        assert!(c.texts.iter().any(|text| text.contains("compositor")));

        // Ctrl+L, type a domain, Enter. The placeholder loader must fail.
        app.handle_event(&UiEvent::KeyDown {
            key: Key::Char('l'),
            mods: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        });
        typed(&mut app, "rust-lang.org");
        app.handle_event(&press(Key::Enter));
        app.drive(&mut loader);
        loader.pump(app.browser_mut());
        assert_eq!(
            app.browser().tabs.active().unwrap().state,
            LoadState::Failed(engine::LoadError::Unsupported)
        );
        assert_eq!(
            app.browser().tabs.active().unwrap().title(),
            "rust-lang.org"
        );

        // Back returns to the fusionOS new-tab page; swipe right is back.
        app.handle_event(&UiEvent::KeyDown {
            key: Key::Char('l'),
            mods: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        });
        typed(&mut app, "example.com");
        app.handle_event(&press(Key::Enter));
        app.drive(&mut loader);
        loader.pump(app.browser_mut());
        app.handle_event(&UiEvent::Swipe {
            x: 600,
            y: 500,
            dx: 200,
            dy: 10,
            duration_ms: 150,
        });
        assert_eq!(
            app.browser().tabs.active().unwrap().url().unwrap().host,
            "rust-lang.org"
        );

        let mut c = canvas();
        app.tick(16);
        app.draw(&mut c);
        assert!(c.rects > 50 && c.lines > 5);
        assert_eq!(c.blurs, 1);
        assert!(c.texts.iter().any(|t| t == "rust-lang.org"));
        assert!(c
            .texts
            .iter()
            .any(|t| t.contains("loading is not supported")));
        assert!(!app.needs_redraw());
    }

    #[test]
    fn tabs_via_taps_and_keys() {
        let mut app = BrowserApp::new(TestTheme, BrowserConfig::default(), 1280, 800);
        let plus = app.chrome.layout.new_tab;
        app.handle_event(&UiEvent::Tap {
            x: plus.cx(),
            y: plus.cy(),
        });
        app.handle_event(&UiEvent::KeyDown {
            key: Key::Char('t'),
            mods: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        });
        assert_eq!(app.browser().tabs.len(), 3);
        assert_eq!(app.chrome.layout.tabs.len(), 3);
        let first = app.chrome.layout.tabs[0].clone();
        app.handle_event(&UiEvent::Tap {
            x: first.rect.x + 10,
            y: first.rect.cy(),
        });
        assert_eq!(app.browser().tabs.active_index(), 0);
        app.handle_event(&UiEvent::Swipe {
            x: first.rect.cx(),
            y: first.rect.cy(),
            dx: -120,
            dy: 0,
            duration_ms: 100,
        });
        assert_eq!(app.browser().tabs.active_index(), 1);
        let close = app.chrome.layout.tabs[1].close;
        app.handle_event(&UiEvent::Tap {
            x: close.cx(),
            y: close.cy(),
        });
        assert_eq!(app.browser().tabs.len(), 2);
        for _ in 0..2 {
            app.handle_event(&UiEvent::KeyDown {
                key: Key::Char('w'),
                mods: Modifiers {
                    meta: true,
                    ..Default::default()
                },
            });
        }
        assert_eq!(app.browser().tabs.len(), 1);
        assert_eq!(
            app.browser().tabs.active().unwrap().url(),
            Some(&engine::Url::new_tab())
        );
        let mut c = canvas();
        app.draw(&mut c);
    }

    #[test]
    fn insecure_address_shows_toast_and_keeps_text() {
        let mut app = BrowserApp::new(
            TestTheme,
            BrowserConfig {
                language: Language::Dutch,
                ..Default::default()
            },
            800,
            600,
        );
        typed(&mut app, "http://example.com");
        app.handle_event(&press(Key::Enter));
        assert!(app.chrome.address.focused);
        assert_eq!(app.chrome.address.text, "http://example.com");
        let mut c = canvas();
        c.w = 800;
        c.h = 600;
        app.draw(&mut c);
        assert!(c.texts.iter().any(|t| t.starts_with("Alleen veilige")));
        // Toast and ripples expire.
        let mut frames = 0;
        app.handle_event(&press(Key::Escape));
        assert!(!app.chrome.dismiss());
        while app.tick(100) {
            frames += 1;
            assert!(frames < 100);
        }
    }

    #[test]
    fn editing_and_gestures() {
        let mut app = BrowserApp::new(TestTheme, BrowserConfig::default(), 1280, 800);
        typed(&mut app, "héllo");
        app.handle_event(&press(Key::Left));
        app.handle_event(&press(Key::Backspace));
        app.handle_event(&press(Key::Home));
        app.handle_event(&press(Key::Delete));
        assert_eq!(app.chrome.address.text, "élo");

        let mut g = GestureRecognizer::default();
        g.pointer_down(100, 100, 0);
        g.pointer_move(104, 103);
        assert_eq!(
            g.pointer_up(104, 103, 90),
            Some(UiEvent::Tap { x: 100, y: 100 })
        );
        g.pointer_down(100, 100, 0);
        g.pointer_move(180, 110);
        assert_eq!(
            g.pointer_up(250, 110, 200),
            Some(UiEvent::Swipe {
                x: 100,
                y: 100,
                dx: 150,
                dy: 10,
                duration_ms: 200
            })
        );
        assert_eq!(g.pointer_up(1, 1, 1), None);
    }

    #[test]
    fn tiny_and_odd_window_sizes_dont_panic() {
        for (w, h) in [(1, 1), (40, 30), (320, 200), (3840, 2160)] {
            let mut app = BrowserApp::new(TestTheme, BrowserConfig::default(), w, h);
            for _ in 0..20 {
                app.handle_event(&UiEvent::KeyDown {
                    key: Key::Char('t'),
                    mods: Modifiers {
                        ctrl: true,
                        ..Default::default()
                    },
                });
            }
            typed(
                &mut app,
                "a very long search query that will never fit in a tiny address bar at all",
            );
            // Windows smaller than the chrome itself rely on the compositor's clipping.
            let mut c = Rec {
                w,
                h,
                rects: 0,
                lines: 0,
                texts: Vec::new(),
                blurs: 0,
                strict: w >= 320,
            };
            app.tick(300);
            app.draw(&mut c);
        }
    }
}
