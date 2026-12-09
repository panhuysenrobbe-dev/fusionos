//! Compositor (design doc §3/§7, Part 6.4): scenes, windows, z-order,
//! focus, live thumbnails, and damage-tracked software composition.
//!
//! Architecture decisions, honestly owned:
//!
//! * **No backbuffer.** Composition paints damaged rectangles straight
//!   into the target (the framebuffer MMIO window in production, an
//!   in-memory Surface in tests). Tearing is a non-problem on the
//!   phone-class panel we emulate, and skipping the 3 MiB backbuffer is
//!   what keeps us far under the 8 MB budget. Damage tracking is what
//!   makes direct-to-fb correct: only rects that changed are rewritten.
//!   FULL-SCREEN REDRAWS ARE A BUG (§6.4): full damage is only ever
//!   marked on scene changes and theme switches, never per frame.
//!
//! * **Surfaces follow frames.** A window's surface is (re)allocated when
//!   its frame changes (fullscreen 3 MiB, split half 1.5 MiB) and freed
//!   when the window leaves the screen — allocation happens on LAYOUT,
//!   never on the render path (§8's 0-allocations-per-frame gate). An app
//!   whose surface is re-created must repaint (the 6.1 event model
//!   delivers that; the substrate clears to Token::Surface meanwhile).
//!
//! * **Thumbnails are render-to-texture, updated lazily.** Each window
//!   owns a fixed screen/8 thumbnail, refreshed ONLY when the app
//!   actually presented new pixels (damage_window) — never per compositor
//!   frame (§6.9's peanuts rule). Overview composites the cached thumbs.
//!
//! * **Per-app compose time cap is structural.** The compositor NEVER
//!   runs app code — it blits app-owned pixels. A "slow app" therefore
//!   cannot wedge a frame; the 4 ms cap of §6.4 is satisfied by
//!   construction, not by a watchdog.
//!
//! * **`with_window_surface` holds the lock across the callback.** This
//!   is the bring-up/test path. In 6.1 surfaces move into the app's own
//!   address space and this helper stays test-only.
//!
//! Budget accounting: every allocated byte (window surfaces + thumbnails)
//!   is charged against BUDGET_BYTES and returned on free; exhaustion
//!   degrades gracefully (window renders as flat Token::Surface + log).

use super::font_ui::{self, Weight};
use super::frame_clock::{self, Curve};
use super::settings;
use super::spring::{self, Fix, FIX_ONE};
use super::surface::{Surface, SurfaceMut};
use super::text;
use super::theme::{Accent, Theme, Token};
use crate::agent::SearchResult;
use crate::println;
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicI64, AtomicU64, Ordering};

/// Hard cap for all compositor-owned pixel buffers (§6.4).
pub const BUDGET_BYTES: usize = 8 * 1024 * 1024;
/// Concurrent windows. v1 needs: focused app + split partner + one
/// floating + one spare for the acceptance demo's second app.
pub const MAX_WINDOWS: usize = 4;
/// Damage list capacity. Overflow coalesces to the union (logged once) —
/// pathological, never steady-state.
const MAX_DAMAGE: usize = 32;
/// Thumbnails are screen/8 in each dimension.
const THUMB_DIV: u32 = 8;
/// Command palette band height (px) and inner padding. Pub: the input
/// router swallows taps inside the band (6.5).
pub const PALETTE_H: u32 = 80;
const PALETTE_PAD: u32 = 16;
/// Overview grid metrics.
const THUMB_TOP: u32 = 32;
const THUMB_GAP: u32 = 16;
/// Live overview cards use the design system's 12 px small-card radius.
pub const OVERVIEW_RADIUS: i32 = 12;
const OVERVIEW_ANIMATION_MS: u64 = 400;
/// Window border width (floating windows, overview thumbnails).
const BORDER: u32 = 2;

/// 16.16 transition progress: 0 = focused app fullscreen, 1 = final card.
static OVERVIEW_PROGRESS: AtomicI64 = AtomicI64::new(FIX_ONE);
/// Cancels stale spring callbacks after reset, immediate entry, or exit.
static OVERVIEW_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Pointer cursor glyph: an 8x8 accent square (6.11). The input layer
/// damages exactly this footprint around the old and new positions on
/// every move — the constant is shared so the two sides can never
/// disagree about the cursor's size.
pub const CURSOR_PX: u32 = 8;

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Axis-aligned rectangle. Negative origins are legal (windows may hang
/// off-screen); all consumers clip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Rect { x, y, w, h }
    }

    const fn right(self) -> i32 {
        self.x + self.w as i32
    }

    const fn bottom(self) -> i32 {
        self.y + self.h as i32
    }

    pub fn area(self) -> u64 {
        self.w as u64 * self.h as u64
    }

    pub fn intersect(self, o: Rect) -> Option<Rect> {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r > x && b > y {
            Some(Rect::new(x, y, (r - x) as u32, (b - y) as u32))
        } else {
            None
        }
    }

    fn union(self, o: Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(
            x,
            y,
            (self.right().max(o.right()) - x) as u32,
            (self.bottom().max(o.bottom()) - y) as u32,
        )
    }

    /// Point-in-rect (shell hit-testing: the Part 7 home screen's app
    /// row, orb, chips, and prompt field).
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

pub type WindowId = u32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
}

/// 50/50 default; 30/70 is the "reference + work" split (§3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SplitRatio {
    FiftyFifty,
    ThirtySeventy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowMode {
    Fullscreen,
    Split(Side),
    /// Only windows of FLOATABLE apps may take this mode — enforced here
    /// (the app registry of 6.1 supplies the flag).
    Floating(Rect),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scene {
    Home,
    App,
    Split,
    Overview,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CompError {
    NoSuchWindow,
    /// Logged AND returned: the design doc wants the refusal visible.
    NotFloatable,
    BudgetExhausted,
    InvalidState,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WinState {
    Created,
    Focused,
    Background,
    Closing,
    Dead,
}

/// An APP-OWNED surface (6.1): frames allocated by the launcher, mapped
/// into the kernel's direct address space at `kva`, and aliased into the
/// app's own P4 by SYS_UI_SURFACE. The compositor only ever READS through
/// this view; it never allocates, reallocates, or frees it — the app
/// record owns the frames and frees them at kill/sweep, AFTER
/// compositor::kill has removed the window (the order is the safety
/// argument). The surface is SCREEN-SIZED (iOS model: apps always render
/// fullscreen; split/overview are cropped VIEWS), so window coordinates
/// equal screen coordinates and relayout never touches it.
#[derive(Clone, Copy)]
pub struct ExtSurface {
    pub kva: usize,
    pub w: u32,
    pub h: u32,
}

impl ExtSurface {
    /// Pixel view. SAFETY: sound as long as the app-record contract above
    /// holds (frames freed only after the window is gone from the
    /// compositor); kva maps w*h contiguous u32s in the boot address
    /// space, which every kernel context shares.
    fn pixels(&self) -> &'static [u32] {
        unsafe { core::slice::from_raw_parts(self.kva as *const u32, (self.w * self.h) as usize) }
    }

    fn pixels_mut(&self) -> &'static mut [u32] {
        // SAFETY: see pixels(); uniqueness is by window ownership (only
        // the owning app writes, via its own alias; the kernel writes
        // only through with_window_surface's locked path).
        unsafe { core::slice::from_raw_parts_mut(self.kva as *mut u32, (self.w * self.h) as usize) }
    }
}

struct Window {
    id: WindowId,
    app_id: u32,
    floatable: bool,
    mode: WindowMode,
    state: WinState,
    /// Current on-screen frame (None when hidden: background, overview,
    /// home). Surface is allocated at exactly this size.
    frame: Option<Rect>,
    surface: Option<Surface>,
    surface_bytes: usize,
    /// App-owned surface (6.1). When set, `surface`/`surface_bytes` stay
    /// None/0 and relayout never manages buffers for this window.
    ext: Option<ExtSurface>,
    /// screen/8 downscale of the last composed content.
    thumb: Option<Surface>,
    thumb_bytes: usize,
    /// Global damage sequence of this window's most recent app present.
    /// Tests use it to wait for one specific app, not unrelated UI damage.
    last_damage_sequence: u64,
}

struct Compositor {
    windows: [Option<Window>; MAX_WINDOWS],
    scene: Scene,
    overview: bool,
    palette: bool,
    /// 7.11 gate 12: the palette is a SEARCH field, not a static label.
    /// Query + cached results live here; they mutate on KEY events (task
    /// context, allocation allowed) and are only READ on the render path
    /// (§8's zero-allocation rule stays intact).
    palette_query: String,
    palette_results: Vec<SearchResult>,
    focused: Option<usize>,
    split_ratio: SplitRatio,
    damage: [Rect; MAX_DAMAGE],
    damage_len: usize,
    damage_coalesced: bool,
    screen_w: u32,
    screen_h: u32,
    budget_used: usize,
    last_present_px: u64,
    presents: u64,
    /// §6.9 metric: thumbnail refreshes (one per app damage, NEVER per
    /// compositor frame — the idle gate counts these).
    thumb_updates: u64,
    /// §6.8 frame timing (log-only): duration of the last/worst present
    /// in ms (10 ms tick granularity) and how many exceeded 33 ms.
    last_frame_dur_ms: u64,
    max_frame_dur_ms: u64,
    frames_over_33: u64,
    initialized: bool,
}

const EMPTY_DAMAGE: Rect = Rect { x: 0, y: 0, w: 0, h: 0 };

static COMPOSITOR: IrqSpinLock<Compositor> = IrqSpinLock::new(Compositor {
    windows: [None, None, None, None],
    scene: Scene::Home,
    overview: false,
    palette: false,
    palette_query: String::new(),
    palette_results: Vec::new(),
    focused: None,
    split_ratio: SplitRatio::FiftyFifty,
    damage: [EMPTY_DAMAGE; MAX_DAMAGE],
    damage_len: 0,
    damage_coalesced: false,
    screen_w: 0,
    screen_h: 0,
    budget_used: 0,
    last_present_px: 0,
    presents: 0,
    thumb_updates: 0,
    last_frame_dur_ms: 0,
    max_frame_dur_ms: 0,
    frames_over_33: 0,
    initialized: false,
});

impl Compositor {
    fn damage_all(&mut self) {
        self.damage(Rect::new(0, 0, self.screen_w, self.screen_h));
    }

    /// Insert a screen-space dirty rect, merging with any intersecting
    /// entry. Overflow coalesces everything into the bounding union —
    /// logged once per init, because full-screen redraws are a bug (§6.4)
    /// and coalescing is the admission that damage tracking lost.
    fn damage(&mut self, r: Rect) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        for i in 0..self.damage_len {
            if self.damage[i].intersect(r).is_some() {
                self.damage[i] = self.damage[i].union(r);
                // The union may now bridge other entries; fold greedily.
                let mut j = 0;
                while j < self.damage_len {
                    if j != i {
                        if let Some(_) = self.damage[i].intersect(self.damage[j]) {
                            self.damage[i] = self.damage[i].union(self.damage[j]);
                            self.damage[j] = self.damage[self.damage_len - 1];
                            self.damage_len -= 1;
                            continue;
                        }
                    }
                    j += 1;
                }
                return;
            }
        }
        if self.damage_len < MAX_DAMAGE {
            self.damage[self.damage_len] = r;
            self.damage_len += 1;
        } else {
            // NO PRINT HERE: damage() runs on the IRQ12 path since 6.11
            // (pointer_move -> damage_rect) and printk from IRQ context is
            // forbidden. The flag is reported by present() in task context.
            self.damage_coalesced = true;
            let mut u = self.damage[0];
            for i in 1..self.damage_len {
                u = u.union(self.damage[i]);
            }
            self.damage[0] = u.union(r);
            self.damage_len = 1;
        }
    }

    fn window_index(&self, id: WindowId) -> Option<usize> {
        self.windows
            .iter()
            .position(|w| matches!(w, Some(w) if w.id == id && w.state != WinState::Dead))
    }

    fn split_pair(&self) -> Option<(usize, usize)> {
        let mut left = None;
        let mut right = None;
        for (i, w) in self.windows.iter().enumerate() {
            let Some(w) = w else { continue };
            if w.state == WinState::Dead || w.state == WinState::Closing {
                continue;
            }
            match w.mode {
                WindowMode::Split(Side::Left) if left.is_none() => left = Some(i),
                WindowMode::Split(Side::Right) if right.is_none() => right = Some(i),
                _ => {}
            }
        }
        left.zip(right)
    }

    /// Derive the scene from window state (Overview is a forced overlay
    /// scene; palette is orthogonal).
    fn recompute_scene(&mut self) {
        if self.overview {
            self.scene = Scene::Overview;
        } else if self.split_pair().is_some() {
            self.scene = Scene::Split;
        } else if self.focused.is_some() {
            self.scene = Scene::App;
        } else {
            self.scene = Scene::Home;
        }
    }

    /// The frame a window occupies in the current scene (None = hidden).
    fn compute_frame(&self, idx: usize) -> Option<Rect> {
        let w = self.windows[idx].as_ref()?;
        if w.state == WinState::Dead || w.state == WinState::Closing {
            return None;
        }
        // Floating windows hover above App and Split scenes (§3 z-order:
        // app < floating < palette).
        if let WindowMode::Floating(r) = w.mode {
            return match self.scene {
                Scene::App | Scene::Split => Some(clamp_to_screen(r, self.screen_w, self.screen_h)),
                Scene::Home | Scene::Overview => None,
            };
        }
        match self.scene {
            Scene::Home | Scene::Overview => None,
            Scene::App => {
                if Some(idx) == self.focused {
                    Some(Rect::new(0, 0, self.screen_w, self.screen_h))
                } else {
                    None
                }
            }
            Scene::Split => {
                let (l, r) = self.split_pair()?;
                let lw = match self.split_ratio {
                    SplitRatio::FiftyFifty => self.screen_w / 2,
                    SplitRatio::ThirtySeventy => self.screen_w * 3 / 10,
                };
                if idx == l {
                    Some(Rect::new(0, 0, lw, self.screen_h))
                } else if idx == r {
                    Some(Rect::new(lw as i32, 0, self.screen_w - lw, self.screen_h))
                } else {
                    None
                }
            }
        }
    }

    /// Recompute frames; (de)allocate surfaces to match; damage what
    /// changed. THE allocation site — layout path, never render path.
    /// (Damage is recorded BEFORE mutating the window so the borrows of
    /// self.damage and self.windows never overlap.)
    fn relayout(&mut self) {
        for i in 0..MAX_WINDOWS {
            let new_frame = self.compute_frame(i);
            let old_frame = self.windows[i].as_ref().and_then(|w| w.frame);
            if old_frame == new_frame {
                continue;
            }
            if let Some(old) = old_frame {
                self.damage(old);
            }
            if let Some(f) = new_frame {
                self.damage(f);
            }
            // App-owned surfaces are never (de)allocated by layout: the
            // frame is a VIEW, the buffer is the app's (6.1).
            if self.windows[i].as_ref().is_some_and(|w| w.ext.is_some()) {
                if let Some(win) = self.windows[i].as_mut() {
                    win.frame = new_frame;
                }
                continue;
            }
            // Free the old surface (budget returned before charging new).
            // The budget write happens AFTER the window borrow ends (NLL).
            let mut freed = 0usize;
            if let Some(win) = self.windows[i].as_mut() {
                if win.surface.take().is_some() {
                    freed = win.surface_bytes;
                }
                win.surface_bytes = 0;
                win.frame = new_frame;
            }
            self.budget_used -= freed;
            // Allocate the new one at exactly the frame size.
            if let Some(f) = new_frame {
                let bytes = (f.w as usize) * (f.h as usize) * 4;
                if self.budget_used + bytes <= BUDGET_BYTES {
                    let mut s = Surface::new(f.w, f.h);
                    let clear = settings::token_color(Token::Surface);
                    s.as_mut().fill_rect(0, 0, f.w, f.h, clear);
                    if let Some(win) = self.windows[i].as_mut() {
                        win.surface = Some(s);
                        win.surface_bytes = bytes;
                    }
                    self.budget_used += bytes;
                } else {
                    println!("[warn] compositor: budget exhausted; window renders flat");
                }
            }
        }
    }

    fn free_window(&mut self, idx: usize) {
        if let Some(win) = self.windows[idx].take() {
            self.budget_used -= win.surface_bytes + win.thumb_bytes;
            if let Some(f) = win.frame {
                self.damage(f);
            }
        }
    }
}

fn clamp_to_screen(r: Rect, w: u32, h: u32) -> Rect {
    let x = r.x.clamp(0, w.saturating_sub(1) as i32);
    let y = r.y.clamp(0, h.saturating_sub(1) as i32);
    let max_w = (w as i32 - x).max(1) as u32;
    let max_h = (h as i32 - y).max(1) as u32;
    Rect::new(x, y, r.w.min(max_w), r.h.min(max_h))
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

/// (Re)initialize against a target of screen_w × screen_h. Frees every
/// buffer; tests call this per case, production calls it once (6.11).
pub fn init(screen_w: u32, screen_h: u32) {
    super::osk::reset();
    OVERVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
    OVERVIEW_PROGRESS.store(FIX_ONE, Ordering::Relaxed);
    let mut c = COMPOSITOR.lock();
    for i in 0..MAX_WINDOWS {
        c.free_window(i);
    }
    c.scene = Scene::Home;
    c.overview = false;
    c.palette = false;
    c.focused = None;
    c.split_ratio = SplitRatio::FiftyFifty;
    c.damage_len = 0;
    c.damage_coalesced = false;
    c.screen_w = screen_w;
    c.screen_h = screen_h;
    c.budget_used = 0;
    c.last_present_px = 0;
    c.presents = 0;
    c.thumb_updates = 0;
    c.last_frame_dur_ms = 0;
    c.max_frame_dur_ms = 0;
    c.frames_over_33 = 0;
    c.initialized = true;
}

/// Register a window for an app. The `floatable` flag comes from the
/// app's AppFlags (6.1); the compositor enforces it at set_mode time.
pub fn register_window(app_id: u32, floatable: bool) -> Result<WindowId, CompError> {
    register_window_impl(app_id, floatable, None)
}

/// Register a window whose pixels live in an APP-OWNED surface (6.1).
/// See ExtSurface for the ownership contract.
pub fn register_window_with_surface(
    app_id: u32,
    floatable: bool,
    ext: ExtSurface,
) -> Result<WindowId, CompError> {
    register_window_impl(app_id, floatable, Some(ext))
}

fn register_window_impl(
    app_id: u32,
    floatable: bool,
    ext: Option<ExtSurface>,
) -> Result<WindowId, CompError> {
    let mut c = COMPOSITOR.lock();
    let idx = c
        .windows
        .iter()
        .position(|w| w.is_none())
        .ok_or(CompError::InvalidState)?;
    // Thumbnail: allocated at registration (lifecycle path), kept across
    // layouts — it is the window's identity in Overview.
    let tw = (c.screen_w / THUMB_DIV).max(1);
    let th = (c.screen_h / THUMB_DIV).max(1);
    let tbytes = (tw as usize) * (th as usize) * 4;
    if c.budget_used + tbytes > BUDGET_BYTES {
        return Err(CompError::BudgetExhausted);
    }
    let mut thumb = Surface::new(tw, th);
    let clear = settings::token_color(Token::Surface);
    thumb.as_mut().fill_rect(0, 0, tw, th, clear);
    c.budget_used += tbytes;

    let id = idx as WindowId;
    c.windows[idx] = Some(Window {
        id,
        app_id,
        floatable,
        mode: WindowMode::Fullscreen,
        state: WinState::Created,
        frame: None,
        surface: None,
        surface_bytes: 0,
        ext,
        thumb: Some(thumb),
        thumb_bytes: tbytes,
        last_damage_sequence: 0,
    });
    Ok(id)
}

/// Update focus without changing the current scene. Both immediate focus and
/// an animated Overview selection use this one state transition.
fn select_focused(c: &mut Compositor, idx: usize) {
    for (i, w) in c.windows.iter_mut().enumerate() {
        if let Some(w) = w.as_mut() {
            w.state = if i == idx { WinState::Focused } else { WinState::Background };
        }
    }
    if let Some(w) = c.windows[idx].as_mut() {
        w.mode = WindowMode::Fullscreen;
    }
    c.focused = Some(idx);
}

/// Focus a window: it goes fullscreen (focus = intent to use, §3) and
/// every other window falls to Background. Exactly one focus, always.
/// This programmatic form also cancels any in-flight Overview transition.
pub fn focus(id: WindowId) -> Result<(), CompError> {
    let mut c = COMPOSITOR.lock();
    let idx = c.window_index(id).ok_or(CompError::NoSuchWindow)?;
    OVERVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
    OVERVIEW_PROGRESS.store(0, Ordering::Relaxed);
    select_focused(&mut c, idx);
    c.overview = false;
    c.recompute_scene();
    c.relayout();
    Ok(())
}

pub fn set_mode(id: WindowId, mode: WindowMode) -> Result<(), CompError> {
    let mut c = COMPOSITOR.lock();
    let idx = c.window_index(id).ok_or(CompError::NoSuchWindow)?;
    if let WindowMode::Floating(_) = mode {
        if !c.windows[idx].as_ref().map_or(false, |w| w.floatable) {
            // The refusal is part of the contract (§6.1): visible, never
            // silent.
            println!("[info] compositor: floating refused for non-FLOATABLE window {}", id);
            return Err(CompError::NotFloatable);
        }
    }
    if let Some(w) = c.windows[idx].as_mut() {
        w.mode = mode;
    }
    c.recompute_scene();
    c.relayout();
    Ok(())
}

pub fn set_split_ratio(ratio: SplitRatio) {
    let mut c = COMPOSITOR.lock();
    c.split_ratio = ratio;
    c.relayout();
}

/// Kill: Closing → Dead (the teardown is synchronous here; the app
/// task's reaping is the launcher's job in 6.1). Budget is returned,
/// focus falls back to the most recently registered survivor — the
/// "back to where you came from" spatial rule (§3).
pub fn kill(id: WindowId) -> Result<(), CompError> {
    let mut c = COMPOSITOR.lock();
    let idx = c.window_index(id).ok_or(CompError::NoSuchWindow)?;
    if let Some(w) = c.windows[idx].as_mut() {
        w.state = WinState::Closing;
    }
    c.free_window(idx); // Closing → Dead: buffers returned, slot reusable.
    if c.focused == Some(idx) {
        c.focused = None;
        // Highest-index survivor ≈ most recent — good enough for v1's
        // four slots.
        for i in (0..MAX_WINDOWS).rev() {
            if let Some(w) = c.windows[i].as_mut() {
                w.state = WinState::Focused;
                w.mode = WindowMode::Fullscreen;
                c.focused = Some(i);
                break;
            }
        }
    }
    c.recompute_scene();
    c.relayout();
    Ok(())
}

// ---------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------

/// Immediate entry for programmatic navigation and deterministic geometry
/// tests. Gesture entry uses enter_overview_animated below.
pub fn enter_overview() {
    OVERVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
    OVERVIEW_PROGRESS.store(FIX_ONE, Ordering::Relaxed);
    let mut c = COMPOSITOR.lock();
    if !c.overview {
        c.overview = true;
        c.recompute_scene();
        c.relayout();
    }
    // Also repairs geometry when this immediate entry interrupts an exit.
    c.damage_all();
}

/// Publish one spring frame without holding the frame-clock lock. Entry
/// frames only redraw; the zero endpoint performs the real scene hand-off to
/// the selected app's full-resolution surface. A stale generation writes
/// nothing and, importantly, cannot close a newly reopened Overview.
fn overview_animation_frame(value: Fix, generation: u64) {
    if OVERVIEW_GENERATION.load(Ordering::Relaxed) != generation {
        return;
    }
    OVERVIEW_PROGRESS.store(value, Ordering::Relaxed);
    if value == 0 {
        let mut c = COMPOSITOR.lock();
        if c.overview {
            c.overview = false;
            c.recompute_scene();
            c.relayout();
            c.damage_all();
        }
        return;
    }
    if let Some((w, h)) = screen_dims() {
        damage_rect(Rect::new(0, 0, w, h));
    }
}

/// Gesture entry: the focused app's cached live surface starts fullscreen
/// and springs into its thumbnail card. Other running apps keep their own
/// cards beside it and become visible as the focused card shrinks. If an exit
/// is already travelling, this reverses from its current geometry instead of
/// snapping back to a synthetic start.
pub fn enter_overview_animated() {
    if settings::reduced_motion() {
        enter_overview();
        return;
    }
    let generation = OVERVIEW_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let from = {
        let mut c = COMPOSITOR.lock();
        let from = if c.overview {
            OVERVIEW_PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE)
        } else {
            c.overview = true;
            c.recompute_scene();
            c.relayout();
            0
        };
        c.damage_all();
        from
    };
    OVERVIEW_PROGRESS.store(from, Ordering::Relaxed);
    if from == FIX_ONE {
        return;
    }
    if frame_clock::animate(
        from,
        FIX_ONE,
        0,
        OVERVIEW_ANIMATION_MS,
        Curve::Spring(spring::DEFAULT),
        overview_animation_frame,
        generation,
    )
    .is_err()
    {
        OVERVIEW_PROGRESS.store(FIX_ONE, Ordering::Relaxed);
        if let Some((w, h)) = screen_dims() {
            damage_rect(Rect::new(0, 0, w, h));
        }
    }
}

/// Fixed-point shared-element progress: zero is the selected app fullscreen,
/// FIX_ONE is its resting Overview card.
pub fn overview_progress() -> Fix {
    OVERVIEW_PROGRESS.load(Ordering::Relaxed)
}

/// Immediate programmatic exit, retained for deterministic navigation tests.
pub fn leave_overview() {
    OVERVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
    OVERVIEW_PROGRESS.store(0, Ordering::Relaxed);
    let mut c = COMPOSITOR.lock();
    if c.overview {
        c.overview = false;
        // The scene is always DERIVED from live window state; whatever
        // changed while we were in Overview is reflected immediately.
        c.recompute_scene();
        c.relayout();
        c.damage_all();
    }
}

/// Select a card and spring it back to fullscreen. Focus changes immediately
/// so subsequent input and diagnostics name the chosen app, while Overview
/// remains the rendered scene until the zero-progress callback performs the
/// full-resolution surface hand-off.
pub fn focus_from_overview(id: WindowId) -> Result<(), CompError> {
    if settings::reduced_motion() || !is_overview() {
        return focus(id);
    }
    let (generation, from) = {
        let mut c = COMPOSITOR.lock();
        if !c.overview {
            drop(c);
            return focus(id);
        }
        // An invalid id must not cancel a healthy in-flight transition.
        let idx = c.window_index(id).ok_or(CompError::NoSuchWindow)?;
        let generation = OVERVIEW_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        select_focused(&mut c, idx);
        c.damage_all();
        let from = OVERVIEW_PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
        (generation, from)
    };
    if from == 0 {
        leave_overview();
        return Ok(());
    }
    if frame_clock::animate(
        from,
        0,
        0,
        OVERVIEW_ANIMATION_MS,
        Curve::Spring(spring::DEFAULT),
        overview_animation_frame,
        generation,
    )
    .is_err()
    {
        leave_overview();
    }
    Ok(())
}

/// Close Overview to its currently focused app using the same shared-element
/// exit as a card tap. With no selected app, immediate exit is the only valid
/// geometry and remains the graceful fallback.
pub fn leave_overview_animated() -> Result<(), CompError> {
    match focused() {
        Some(id) => focus_from_overview(id),
        None => {
            leave_overview();
            Ok(())
        }
    }
}

pub fn enter_palette() {
    let mut c = COMPOSITOR.lock();
    if !c.palette {
        c.palette = true;
        // Every open is a FRESH search: a stale query from last time
        // would be a lie about what the user is looking at (§9).
        c.palette_query.clear();
        c.palette_results.clear();
        let w = c.screen_w;
        c.damage(Rect::new(0, 0, w, PALETTE_H));
    }
}

pub fn leave_palette() {
    let mut c = COMPOSITOR.lock();
    if c.palette {
        c.palette = false;
        let w = c.screen_w;
        c.damage(Rect::new(0, 0, w, PALETTE_H));
    }
}

/// The palette's current results, cloned out (test + future row UI).
pub fn palette_results() -> Vec<SearchResult> {
    COMPOSITOR.lock().palette_results.clone()
}

/// One key while the palette is open (the input router sends these when
/// the palette is topmost). Printable chars extend the query, Backspace
/// edits, Enter opens the FIRST result, Escape closes.
///
/// Lock discipline: the query mutates under the COMPOSITOR lock, but
/// agent::tools::search (notes_store lock) and execute_intent (which
/// LAUNCHES and re-takes the compositor lock) run with it DROPPED —
/// the agent -> compositor nesting is one-way, and we never invert it.
pub fn palette_key(key: char) {
    enum After {
        None,
        Search(String),
        OpenFirst,
        Close,
    }
    let after = {
        let mut c = COMPOSITOR.lock();
        if !c.palette {
            return;
        }
        match key {
            '\x1b' => After::Close,
            '\n' => After::OpenFirst,
            '\x08' => {
                c.palette_query.pop();
                After::Search(c.palette_query.clone())
            }
            ch if !ch.is_control() && c.palette_query.chars().count() < 64 => {
                c.palette_query.push(ch);
                After::Search(c.palette_query.clone())
            }
            _ => After::None,
        }
    };
    match after {
        After::None => {}
        After::Close => leave_palette(),
        After::Search(q) => palette_search(&q),
        After::OpenFirst => open_palette_result(0),
    }
}

/// Re-run the search and cache the results. Called with NO locks held.
fn palette_search(query: &str) {
    let results = crate::agent::tools::search(query);
    let mut c = COMPOSITOR.lock();
    if !c.palette {
        return; // closed mid-search: the results would be stale
    }
    c.palette_results = results;
    let w = c.screen_w;
    c.damage(Rect::new(0, 0, w, PALETTE_H));
}

/// Tap a result row (gesture layer routes band taps here). Rows are
/// 14 px at y=32 and y=46 — the same constants the renderer uses.
pub fn palette_tap(_x: i32, y: i32) {
    let row = match y {
        32..=45 => 0,
        46..=59 => 1,
        _ => return, // the query line itself is not tappable
    };
    open_palette_result(row);
}

/// Open a result: apps ride the agent's one open_app path (narrated into
/// the conversation, §2a); a note opens the Notes app on that note.
fn open_palette_result(row: usize) {
    let result = {
        let c = COMPOSITOR.lock();
        if !c.palette {
            return;
        }
        c.palette_results.get(row).cloned()
    };
    let Some(result) = result else {
        return;
    };
    leave_palette();
    match result {
        SearchResult::App { name, .. } => {
            super::agent_ui::execute_intent(
                crate::agent::Intent::OpenApp(String::from(name)),
                &alloc::format!("open {}", name),
            );
        }
        SearchResult::Note { id, .. } => {
            super::agent_ui::execute_intent(
                crate::agent::Intent::OpenApp(String::from("notes")),
                "open notes",
            );
            crate::apps::notes_model::open_note(id);
        }
    }
}

pub fn set_theme(theme: Theme) {
    let _ = settings::set(settings::Key::Theme, settings::Value::Theme(theme));
    {
        let mut c = COMPOSITOR.lock();
        c.damage_all();
    }
    // The home screen's offscreen holds theme-dependent pixels; its
    // next blit must re-render them (Part 7.3: the conversation and the
    // whole home surface follow the theme).
    super::home::mark_dirty();
    // Every running app re-resolves its tokens and repaints (6.10). AFTER
    // the compositor lock drops: the app's repaint comes back in through
    // SYS_UI_PRESENT, which needs it.
    super::app::broadcast_event(super::app::UiEvent::Repaint);
}

pub fn set_accent(accent: Accent) {
    let _ = settings::set(settings::Key::Accent, settings::Value::Accent(accent));
    {
        let mut c = COMPOSITOR.lock();
        c.damage_all();
    }
    super::home::mark_dirty();
    super::app::broadcast_event(super::app::UiEvent::Repaint);
}

// ---------------------------------------------------------------------------
// Drawing access & damage
// ---------------------------------------------------------------------------

/// Draw into a window's surface (test/bring-up path — see module docs).
/// None when the window has no frame right now (hidden windows own no
/// surface). The callback runs under the compositor lock. Works for both
/// compositor-owned and app-owned (ext) surfaces.
pub fn with_window_surface<R>(id: WindowId, f: impl FnOnce(&mut SurfaceMut) -> R) -> Option<R> {
    let mut c = COMPOSITOR.lock();
    let idx = c.window_index(id)?;
    let win = c.windows[idx].as_mut()?;
    if let Some(e) = win.ext {
        // SAFETY-backed view of the app's frames (see ExtSurface).
        let mut view = SurfaceMut::new(e.w, e.h, e.w, e.pixels_mut())?;
        return Some(f(&mut view));
    }
    let surf = win.surface.as_mut()?;
    Some(f(&mut surf.as_mut()))
}

static DAMAGE_SEQUENCE: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Monotonic count of app/window damage submissions. Integration tests wait
/// on this instead of guessing how many scheduler yields a render needs.
pub fn damage_sequence() -> u64 {
    DAMAGE_SEQUENCE.load(core::sync::atomic::Ordering::Relaxed)
}

/// Global damage sequence of `id`'s most recent app present. Unlike the
/// global counter, this cannot be advanced by another window's activity.
pub fn window_damage_sequence(id: WindowId) -> Option<u64> {
    let c = COMPOSITOR.lock();
    let idx = c.window_index(id)?;
    c.windows[idx].as_ref().map(|w| w.last_damage_sequence)
}

/// The app presented new pixels in `rect` (WINDOW coordinates). This is
/// the ONLY path that refreshes thumbnails (§6.9) and the only steady-
/// state damage source.
pub fn damage_window(id: WindowId, rect: Rect) {
    let sequence = DAMAGE_SEQUENCE.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    let mut c = COMPOSITOR.lock();
    let Some(idx) = c.window_index(id) else { return };
    if let Some(window) = c.windows[idx].as_mut() {
        window.last_damage_sequence = sequence;
    }
    // Refresh the thumbnail's corresponding region (cheap nearest
    // downscale; only the damaged slice, §6.9).
    update_thumbnail(&mut c, idx, rect);
    // Screen damage only if the window is on screen; in Overview the
    // thumbnail's screen rect is what changed.
    let (frame, is_ext) = c
        .windows
        .get(idx)
        .and_then(|w| w.as_ref())
        .map(|w| (w.frame, w.ext.is_some()))
        .unwrap_or((None, false));
    if let Some(frame) = frame {
        if is_ext {
            // App-owned surfaces are screen-sized: window coords ARE
            // screen coords, and the frame is just the visible window
            // into them (split crops, fullscreen shows all).
            if let Some(vis) = rect.intersect(frame) {
                c.damage(vis);
            }
        } else {
            let surf_bounds = Rect::new(0, 0, frame.w, frame.h);
            if let Some(vis) = rect.intersect(surf_bounds) {
                c.damage(Rect::new(frame.x + vis.x, frame.y + vis.y, vis.w, vis.h));
            }
        }
    } else if c.scene == Scene::Overview {
        if let Some(t) = thumb_screen_rect(&c, idx) {
            c.damage(t);
        }
    }
}

/// Shell components (dock, palette — 6.5+/Part 7) damage screen space
/// directly.
pub fn damage_rect(r: Rect) {
    COMPOSITOR.lock().damage(r);
}

/// Nearest-neighbor downscale of the damaged window region into the
/// thumbnail. Ratios are arbitrary (fullscreen and split frames share
/// one fixed thumb size), so sample positions are computed per pixel.
fn update_thumbnail(c: &mut Compositor, idx: usize, rect: Rect) {
    let Some(win) = c.windows[idx].as_mut() else { return };
    // Pixels come from the app-owned surface when present, else the
    // compositor-owned one (field-disjoint borrows: surface/ext read,
    // thumb written).
    let (src, sw, sh): (&[u32], u32, u32) = if let Some(e) = win.ext {
        (e.pixels(), e.w, e.h)
    } else if let Some(s) = win.surface.as_ref() {
        (s.pixels(), s.width(), s.height())
    } else {
        return;
    };
    let Some(thumb) = win.thumb.as_mut() else { return };
    let (tw, th) = (thumb.width(), thumb.height());
    let bounds = Rect::new(0, 0, sw, sh);
    let Some(vis) = rect.intersect(bounds) else { return };
    // Damaged window region -> thumbnail pixel range (half-open).
    let tx0 = (vis.x as u32 * tw / sw).min(tw - 1);
    let ty0 = (vis.y as u32 * th / sh).min(th - 1);
    let tx1 = (((vis.right() as u32 - 1) * tw / sw) + 1).min(tw);
    let ty1 = (((vis.bottom() as u32 - 1) * th / sh) + 1).min(th);
    let mut t = thumb.as_mut();
    for ty in ty0..ty1 {
        for tx in tx0..tx1 {
            let sx = (tx * sw / tw) as usize;
            let sy = (ty * sh / th) as usize;
            let si = sy * sw as usize + sx;
            if si < src.len() {
                t.put_pixel(tx as i32, ty as i32, src[si]);
            }
        }
    }
    // §6.9: count only REAL refreshes (every early return above skips
    // this) — the idle gate asserts idling apps cause none.
    c.thumb_updates += 1;
}

/// Screen rect of a window's thumbnail in the Overview grid.
fn thumb_screen_rect(c: &Compositor, idx: usize) -> Option<Rect> {
    let mut x_cursor = {
        // Center the row of thumbnails.
        let mut total = 0u32;
        let mut n = 0u32;
        for w in c.windows.iter().flatten() {
            if w.state == WinState::Dead || w.state == WinState::Closing {
                continue;
            }
            if let Some(t) = w.thumb.as_ref() {
                total += t.width();
                n += 1;
            }
        }
        if n == 0 {
            return None;
        }
        let gaps = THUMB_GAP * (n - 1);
        ((c.screen_w.saturating_sub(total + gaps)) / 2) as i32
    };
    for (i, w) in c.windows.iter().enumerate() {
        let Some(w) = w else { continue };
        if w.state == WinState::Dead || w.state == WinState::Closing {
            continue;
        }
        let Some(t) = w.thumb.as_ref() else { continue };
        let mut r = Rect::new(x_cursor, THUMB_TOP as i32, t.width(), t.height());
        if i == idx {
            let progress = OVERVIEW_PROGRESS.load(Ordering::Relaxed);
            if c.focused == Some(idx) && progress < FIX_ONE {
                // Shared-element geometry: interpolate the focused card from
                // the fullscreen app frame to its normal overview position.
                let lerp = |start: i32, end: i32| {
                    start + (((end - start) as i64 * progress) >> 16) as i32
                };
                r = Rect::new(
                    lerp(0, r.x),
                    lerp(0, r.y),
                    lerp(c.screen_w as i32, r.w as i32).max(1) as u32,
                    lerp(c.screen_h as i32, r.h as i32).max(1) as u32,
                );
            }
            return Some(r);
        }
        x_cursor += t.width() as i32 + THUMB_GAP as i32;
    }
    None
}

// ---------------------------------------------------------------------------
// Present
// ---------------------------------------------------------------------------

/// Compose all damaged regions into `target`. Returns pixels written —
/// the damage-tracking metric the self-tests gate on. 0 damage = 0 px
/// = the idle case (the frame clock stays disarmed when nothing animates,
/// so this isn't even CALLED at idle; the counter proves it when it is).
pub fn present(target: &mut SurfaceMut) -> u64 {
    let start_ms = crate::timer::uptime_ms();
    // Focus-to-keyboard visibility is synchronized BEFORE taking the
    // compositor lock: the focus probe also reads app/home model locks.
    super::osk::sync_focus();
    let mut c = COMPOSITOR.lock();
    if !c.initialized {
        return 0;
    }
    let bounds = Rect::new(0, 0, target.width, target.height);
    let mut written = 0u64;
    let n = c.damage_len;
    for i in 0..n {
        let r = c.damage[i];
        if let Some(clip) = r.intersect(bounds) {
            written += render_rect(&mut c, target, clip);
        }
    }
    c.damage_len = 0;
    c.last_present_px = written;
    c.presents += 1;
    // The overflow warn lives HERE (task context) — damage() itself may
    // run inside IRQ12 (the 6.11 pointer path) where printing is forbidden.
    if c.damage_coalesced {
        c.damage_coalesced = false;
        println!("[warn] compositor: damage list overflow — coalescing");
    }
    // §6.8 frame timing, LOG-ONLY: the 10 ms tick granularity makes
    // this coarse, and a slow frame is a signal to investigate, never
    // a CI failure.
    let dur = crate::timer::uptime_ms().saturating_sub(start_ms);
    c.last_frame_dur_ms = dur;
    c.max_frame_dur_ms = c.max_frame_dur_ms.max(dur);
    if dur > 33 {
        c.frames_over_33 += 1;
        println!("[info] compositor: frame {} took {} ms (>33 ms budget)", c.presents, dur);
    }
    written
}

/// Render the whole scene, clipped to ONE damage rect. Painter's order:
/// background, app/split windows, floating windows, palette overlay.
fn render_rect(c: &mut Compositor, target: &mut SurfaceMut, clip: Rect) -> u64 {
    let mut written = 0u64;
    written += fill_clipped(target, clip, clip, settings::token_color(Token::Bg));

    match c.scene {
        Scene::Home => {
            // Part 7: the agent-first home screen. Home owns an
            // offscreen surface and re-renders it only when its state
            // changed; here we blit exactly the damaged clip, so the
            // damage metric stays honest for shell content too.
            // (Not initialized — VGA boot or a bare-compositor test —
            // blits nothing, leaving the plain Bg those tests assert.)
            written += super::home::blit_into(target, clip);
        }
        Scene::App | Scene::Split => {
            for i in 0..MAX_WINDOWS {
                let floating = matches!(
                    c.windows[i].as_ref().map(|w| w.mode),
                    Some(WindowMode::Floating(_))
                );
                if !floating {
                    written += blit_window(c, target, clip, i, false);
                }
            }
            for i in 0..MAX_WINDOWS {
                let floating = matches!(
                    c.windows[i].as_ref().map(|w| w.mode),
                    Some(WindowMode::Floating(_))
                );
                if floating {
                    written += blit_window(c, target, clip, i, true);
                }
            }
        }
        Scene::Overview => {
            // Background cards first, focused shared-element card last: at
            // the start of the spring it is fullscreen and must cover them.
            for want_focused in [false, true] {
                for i in 0..MAX_WINDOWS {
                    if (c.focused == Some(i)) != want_focused {
                        continue;
                    }
                    let Some(tr) = thumb_screen_rect(c, i) else { continue };
                    let border_col = if want_focused {
                        settings::token_color(Token::Accent)
                    } else {
                        settings::token_color(Token::Border)
                    };
                    if let Some(thumb) = c.windows[i].as_ref().and_then(|w| w.thumb.as_ref()) {
                        written += blit_thumbnail_card(target, thumb, tr, clip, border_col);
                    }
                }
            }
        }
    }

    // ColorOS surface reaction: above app/shell pixels, below system dialogs.
    written += super::ripple::render(target, clip);

    // Command palette: topmost overlay (§3 z-order).
    if c.palette {
        let band = Rect::new(0, 0, c.screen_w, PALETTE_H);
        if let Some(vis) = band.intersect(clip) {
            written += fill_clipped(target, vis, clip, settings::token_color(Token::SurfaceRaised));
            let line = Rect::new(0, PALETTE_H as i32 - 2, c.screen_w, 2);
            if let Some(l) = line.intersect(clip) {
                written += fill_clipped(target, l, clip, settings::token_color(Token::Accent));
            }
            // Query + results — drawn whole; pixels outside `clip` are
            // identical to what's already on screen (every change damages
            // exactly this band), so overdraw is harmless, never counted.
            let mut qx = PALETTE_PAD as i32;
            qx += text::draw_text(
                target, qx, 8, font_ui::BODY, Weight::Regular,
                settings::token_color(Token::TextPrimary), "> ",
            ) as i32;
            if c.palette_query.is_empty() {
                text::draw_text(
                    target, qx, 8, font_ui::BODY, Weight::Regular,
                    settings::token_color(Token::TextTertiary),
                    "Search apps and notes...",
                );
            } else {
                text::draw_text(
                    target, qx, 8, font_ui::BODY, Weight::Regular,
                    settings::token_color(Token::TextPrimary), &c.palette_query,
                );
            }
            // The caret follows the accent (§2c's "coral caret" is the
            // DEFAULT accent — same rule as the home prompt's caret).
            let caret_x = qx + c.palette_query.chars().count() as i32
                * font_ui::BODY.advance() as i32;
            target.fill_rect(
                caret_x, 8, 2, 16,
                settings::token_color(Token::Accent),
            );
            // Two visible rows (the band is 80 px — §2c's "rows, not
            // pages": more results are one keystroke of refinement away).
            for (i, result) in c.palette_results.iter().take(2).enumerate() {
                let y = 32 + i as i32 * 24;
                let color = settings::token_color(Token::TextSecondary);
                let (kind, label) = match result {
                    SearchResult::App { name, .. } => ("app: ", *name),
                    SearchResult::Note { title, .. } => ("note: ", title.as_str()),
                };
                let mut rx = PALETTE_PAD as i32 + 8;
                rx += text::draw_text(
                    target, rx, y, font_ui::BODY, Weight::Regular, color, kind,
                ) as i32;
                text::draw_text(target, rx, y, font_ui::BODY, Weight::Regular, color, label);
            }
        }
    }

    // On-screen keyboard: above scene content and the palette, below the
    // pointer. Its visibility was synchronized at the start of present().
    written += super::osk::render(target, clip, c.screen_w, c.screen_h);

    // Pointer cursor (6.11): the input layer owns the state machine and
    // damages the old/new footprints on every move; the compositor is the
    // ONLY renderer (§5/§6.5). Z-top — above the palette — and clipped
    // like everything else. Lock order note: pointer_state() takes the
    // input POINTER lock while we hold the compositor lock; the input
    // side never takes them in the opposite nesting (pointer_move drops
    // its guard before damage_rect), so the order is total.
    let (visible, px, py) = super::input::pointer_state();
    if visible {
        let cur = Rect::new(px, py, CURSOR_PX, CURSOR_PX);
        written += fill_clipped(target, cur, clip, settings::token_color(Token::Accent));
    }
    written
}

/// Blit one window's surface at its frame, plus border when floating.
/// Coordinate mapping differs by ownership: compositor-owned surfaces are
/// FRAME-sized (frame-relative coords), app-owned surfaces are
/// SCREEN-sized (window coords == screen coords, 6.1).
fn blit_window(c: &Compositor, target: &mut SurfaceMut, clip: Rect, idx: usize, border: bool) -> u64 {
    let Some(win) = c.windows[idx].as_ref() else { return 0 };
    let Some(frame) = win.frame else { return 0 };
    let mut written = 0;
    let vis = frame.intersect(clip);
    match (win.ext, win.surface.as_ref()) {
        (Some(e), _) => {
            if let Some(vis) = vis {
                written += blit_pixels(
                    target, e.pixels(), e.w, e.h, vis.x, vis.y, vis.x, vis.y, vis.w, vis.h, clip,
                );
            }
        }
        (None, Some(surf)) => {
            if let Some(vis) = vis {
                written += blit_pixels(
                    target,
                    surf.pixels(),
                    surf.width(),
                    surf.height(),
                    vis.x - frame.x,
                    vis.y - frame.y,
                    vis.x,
                    vis.y,
                    vis.w,
                    vis.h,
                    clip,
                );
            }
        }
        (None, None) => {
            // Budget-exhausted degradation: flat panel, no crash (§9).
            if let Some(vis) = vis {
                written += fill_clipped(target, vis, clip, settings::token_color(Token::Surface));
            }
        }
    }
    if border {
        written += stroke_clipped(target, frame, BORDER, clip, settings::token_color(Token::Border));
    }
    written
}

/// Coverage-blend one source pixel over the composed background.
fn blend_card_pixel(target: &mut SurfaceMut, x: i32, y: i32, color: u32, coverage: u8) {
    if coverage == 0 {
        return;
    }
    if coverage == u8::MAX {
        target.put_pixel(x, y, color);
        return;
    }
    let Some(background) = target.get_pixel(x, y) else {
        return;
    };
    let alpha = coverage as u32;
    let inverse = 255 - alpha;
    let channel = |shift: u32| {
        let fg = (color >> shift) & 0xff;
        let bg = (background >> shift) & 0xff;
        ((fg * alpha + bg * inverse + 127) / 255) << shift
    };
    target.put_pixel(x, y, channel(16) | channel(8) | channel(0));
}

/// Scale a live thumbnail into its current card frame and clip both border
/// and content to 12 px rounded corners. During the spring, dst grows to the
/// fullscreen frame; nearest-neighbor sampling remains allocation-free.
fn blit_thumbnail_card(
    target: &mut SurfaceMut,
    src: &Surface,
    dst: Rect,
    clip: Rect,
    border_color: u32,
) -> u64 {
    let outer = Rect::new(
        dst.x - BORDER as i32,
        dst.y - BORDER as i32,
        dst.w + 2 * BORDER,
        dst.h + 2 * BORDER,
    );
    let mut written = 0u64;
    if let Some(vis) = outer.intersect(clip) {
        for y in vis.y..vis.y + vis.h as i32 {
            for x in vis.x..vis.x + vis.w as i32 {
                let coverage = super::agent_ui::rounded_coverage(
                    outer,
                    OVERVIEW_RADIUS + BORDER as i32,
                    x,
                    y,
                );
                blend_card_pixel(target, x, y, border_color, coverage);
            }
        }
        written += vis.area();
    }

    let Some(vis) = dst.intersect(clip) else {
        return written;
    };
    for y in vis.y..vis.y + vis.h as i32 {
        for x in vis.x..vis.x + vis.w as i32 {
            let sx = ((x - dst.x) as u32 * src.width() / dst.w.max(1)) as i32;
            let sy = ((y - dst.y) as u32 * src.height() / dst.h.max(1)) as i32;
            let Some(color) = src.get(sx, sy) else {
                continue;
            };
            let coverage = super::agent_ui::rounded_coverage(dst, OVERVIEW_RADIUS, x, y);
            blend_card_pixel(target, x, y, color, coverage);
        }
    }
    written += vis.area();
    written
}

/// Copy the (src_x, src_y, w, h) region of a raw pixel buffer to
/// (dst_x, dst_y), clipped to `clip` (and implicitly to both buffers).
/// Returns px written.
#[allow(clippy::too_many_arguments)]
fn blit_pixels(
    target: &mut SurfaceMut,
    src_px: &[u32],
    src_w: u32,
    src_h: u32,
    src_x: i32,
    src_y: i32,
    dst_x: i32,
    dst_y: i32,
    w: u32,
    h: u32,
    clip: Rect,
) -> u64 {
    let dest = Rect::new(dst_x, dst_y, w, h);
    let Some(vis) = dest.intersect(clip) else { return 0 };
    let Some(vis) = vis.intersect(Rect::new(0, 0, target.width, target.height)) else {
        return 0;
    };
    let sox = src_x + (vis.x - dst_x);
    let soy = src_y + (vis.y - dst_y);
    let src_stride = src_w as usize;
    let dst_stride = target.stride as usize;
    for row in 0..vis.h {
        let sy = soy + row as i32;
        if sy < 0 || sy >= src_h as i32 {
            continue;
        }
        let sx0 = sox.max(0) as usize;
        let sx1 = (sox + vis.w as i32).min(src_w as i32);
        if sx1 <= sx0 as i32 {
            continue;
        }
        let skip = sx0 as i32 - sox;
        let run = (sx1 - sx0 as i32) as usize;
        let s_i = sy as usize * src_stride + sx0;
        let d_i = (vis.y + row as i32) as usize * dst_stride + (vis.x + skip) as usize;
        target.buf[d_i..d_i + run].copy_from_slice(&src_px[s_i..s_i + run]);
    }
    vis.area()
}

/// Fill `rect` ∩ `clip` (and the target) with `color`. Returns px.
fn fill_clipped(target: &mut SurfaceMut, rect: Rect, clip: Rect, color: u32) -> u64 {
    let Some(vis) = rect.intersect(clip) else { return 0 };
    let Some(vis) = vis.intersect(Rect::new(0, 0, target.width, target.height)) else {
        return 0;
    };
    target.fill_rect(vis.x, vis.y, vis.w, vis.h, color);
    vis.area()
}

/// Stroke a rectangle's border (width `b`), clipped. Returns px.
fn stroke_clipped(target: &mut SurfaceMut, r: Rect, b: u32, clip: Rect, color: u32) -> u64 {
    let mut written = 0;
    let edges = [
        Rect::new(r.x - b as i32, r.y - b as i32, r.w + 2 * b, b), // top
        Rect::new(r.x - b as i32, r.y + r.h as i32, r.w + 2 * b, b), // bottom
        Rect::new(r.x - b as i32, r.y, b, r.h), // left
        Rect::new(r.x + r.w as i32, r.y, b, r.h), // right
    ];
    for e in edges {
        written += fill_clipped(target, e, clip, color);
    }
    written
}

// ---------------------------------------------------------------------------
// Introspection (self-tests, future shell)
// ---------------------------------------------------------------------------

/// Screen dimensions the compositor was initialized with (None before
/// init). The launcher sizes app surfaces from this.
pub fn screen_dims() -> Option<(u32, u32)> {
    let c = COMPOSITOR.lock();
    if c.initialized {
        Some((c.screen_w, c.screen_h))
    } else {
        None
    }
}

pub fn scene() -> Scene {
    COMPOSITOR.lock().scene
}

/// True after init() — the input layer's home-vs-shell routing decision
/// (a VGA boot never initializes the compositor; keys stay with the
/// text shell there).
pub fn is_initialized() -> bool {
    COMPOSITOR.lock().initialized
}

pub fn focused() -> Option<WindowId> {
    let c = COMPOSITOR.lock();
    c.focused.and_then(|i| c.windows[i].as_ref().map(|w| w.id))
}

pub fn is_alive(id: WindowId) -> bool {
    COMPOSITOR.lock().window_index(id).is_some()
}

/// Is the Overview scene active? (input router, 6.5)
pub fn is_overview() -> bool {
    COMPOSITOR.lock().overview
}

/// Is the command palette open? (input router's swallow region, 6.5)
pub fn palette_open() -> bool {
    COMPOSITOR.lock().palette
}

/// Current on-screen rect for a live overview card. During the entry spring
/// this is the animated shared-element frame, so tests and hit-testing see
/// exactly what the renderer draws.
pub fn thumbnail_rect(id: WindowId) -> Option<Rect> {
    let c = COMPOSITOR.lock();
    let idx = c.window_index(id)?;
    thumb_screen_rect(&c, idx)
}

/// Current visible App/Split window frame for semantic scene consumers.
/// Overview has separate animated thumbnail geometry; Home exposes no windows.
pub fn window_bounds(id: WindowId) -> Option<Rect> {
    let c = COMPOSITOR.lock();
    let idx = c.window_index(id)?;
    match c.scene {
        Scene::App | Scene::Split => c.windows[idx].as_ref()?.frame,
        Scene::Home | Scene::Overview => None,
    }
}

/// Hit-test the live scene: which window's on-screen area contains
/// (x, y)? Overview matches thumbnail rects; App/Split matches floating
/// windows first (they sit z-top), then the laid-out windows; Home
/// matches nothing (the launcher grid is Part 7). The palette is NOT a
/// window and never matches — the router swallows its band separately.
pub fn window_at(x: i32, y: i32) -> Option<WindowId> {
    let c = COMPOSITOR.lock();
    if !c.initialized {
        return None;
    }
    let point = Rect::new(x, y, 1, 1);
    match c.scene {
        Scene::Overview => {
            for i in 0..MAX_WINDOWS {
                let Some(tr) = thumb_screen_rect(&c, i) else { continue };
                if tr.intersect(point).is_some() {
                    return c.windows[i].as_ref().map(|w| w.id);
                }
            }
            None
        }
        Scene::App | Scene::Split => {
            for want_floating in [true, false] {
                for i in 0..MAX_WINDOWS {
                    let Some(w) = c.windows[i].as_ref() else { continue };
                    if w.state == WinState::Dead || w.state == WinState::Closing {
                        continue;
                    }
                    let floating = matches!(w.mode, WindowMode::Floating(_));
                    if floating != want_floating {
                        continue;
                    }
                    if let Some(f) = w.frame {
                        if f.intersect(point).is_some() {
                            return Some(w.id);
                        }
                    }
                }
            }
            None
        }
        Scene::Home => None,
    }
}

/// Cycle focus to the next/previous live window (3-finger horizontal
/// swipe, 6.5). No-op with fewer than two windows. Leaving Overview is
/// free: focus() already clears it.
pub fn focus_cycle(forward: bool) {
    let target = {
        let c = COMPOSITOR.lock();
        let mut alive = [0usize; MAX_WINDOWS];
        let mut n = 0usize;
        for (i, w) in c.windows.iter().enumerate() {
            if w.as_ref().is_some_and(|w| {
                w.state != WinState::Dead && w.state != WinState::Closing
            }) {
                alive[n] = i;
                n += 1;
            }
        }
        if n < 2 {
            return;
        }
        let next = match c.focused.and_then(|f| alive[..n].iter().position(|&i| i == f)) {
            Some(pos) if forward => (pos + 1) % n,
            Some(pos) => (pos + n - 1) % n,
            None => 0, // no focus: start at the oldest window
        };
        c.windows[alive[next]].as_ref().map(|w| w.id)
    };
    if let Some(id) = target {
        // A window that died between the two locks is an Err here —
        // fine, the router logs and swallows it (§6.7).
        let _ = focus(id);
    }
}

pub fn window_count() -> usize {
    COMPOSITOR.lock().windows.iter().flatten().count()
}

pub fn budget_used() -> usize {
    COMPOSITOR.lock().budget_used
}

/// Pixels written by the most recent present() — the damage metric.
pub fn last_present_pixels() -> u64 {
    COMPOSITOR.lock().last_present_px
}

/// Un-presented damage waiting for the frame loop (6.11). The production
/// idle loop polls exactly this: no damage, no present, no work — the
/// 0 Hz idle property (§6.9) observed at the screen.
pub fn damage_pending() -> bool {
    COMPOSITOR.lock().damage_len > 0
}

pub fn present_count() -> u64 {
    COMPOSITOR.lock().presents
}

/// §6.9 idle metric: real thumbnail refreshes so far. An idling app
/// moves this NEVER; a drawing app exactly once per damage.
pub fn thumb_update_count() -> u64 {
    COMPOSITOR.lock().thumb_updates
}

/// §6.8 frame timing (log-only): (last present ms, worst present ms,
/// frames over the 33 ms threshold). 10 ms tick granularity.
pub fn frame_timing() -> (u64, u64, u64) {
    let c = COMPOSITOR.lock();
    (c.last_frame_dur_ms, c.max_frame_dur_ms, c.frames_over_33)
}
