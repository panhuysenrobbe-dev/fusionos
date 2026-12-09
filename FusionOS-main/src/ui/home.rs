//! Home screen and secondary app launcher: the agent conversation is the
//! primary surface; a four-column app grid, page dots, and a five-app dock
//! provide direct access to every registered app.
//!
//! The grid is responsive rather than padded with fake icons. It has four
//! columns and at most six rows; short panels expose fewer rows and therefore
//! paginate the real registry naturally. The 320x240 QEMU panel shows eight
//! apps per page, while a phone-sized panel can show the full 4x6 grid.
//!
//! The grid is REGISTRY-DRIVEN (app::list_installed): adding an app to the
//! registry — Files, Gallery, Weather, Suna, ... — makes it appear here with
//! no shell change, which is the Part 7 acceptance property.
//!
//! Rendering model: home owns an offscreen, screen-sized surface and
//! re-renders into it ONLY when state changed (the dirty flag). The
//! compositor's Home scene blits exactly the damaged clip rect from that
//! surface. The surface is allocated once in init, never on the frame path.
//!
//! Lock order (load-bearing, see agent_ui.rs): present() holds COMPOSITOR,
//! then HOME, then AGENT_UI and SETTINGS. Event handlers take these locks
//! separately and launch apps only after releasing HOME.

use super::agent_ui;
use super::app::{self, UiEvent};
use super::compositor::{self, Rect};
use super::font_ui::{self, Weight};
use super::frame_clock::{self, Curve};
use super::metrics;
use super::settings;
use super::spring::{self, Fix, FIX_ONE};
use super::surface::{Surface, SurfaceMut};
use super::text;
use super::theme::Token;
use crate::agent::Intent;
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use core::sync::atomic::{AtomicI64, AtomicU64, Ordering};

/// Dock order: the five canonical, directly launchable tools.
pub const DOCK_APPS: [&str; 5] = ["settings", "notes", "calculator", "clock", "terminal"];
/// Baseline dock height at 1x density. Runtime geometry uses metrics::for_screen.
pub const DOCK_H: u32 = 48;

/// Four columns, at most six rows, and therefore at most 24 icons per page.
pub const GRID_COLS: usize = 4;
pub const GRID_MAX_ROWS: usize = 6;
pub const GRID_CAPACITY: usize = GRID_COLS * GRID_MAX_ROWS;

struct Home {
    surface: Option<Surface>,
    dirty: bool,
    grid_open: bool,
    page: usize,
}

static HOME: IrqSpinLock<Home> = IrqSpinLock::new(Home {
    surface: None,
    dirty: true,
    grid_open: false,
    page: 0,
});

/// Drawer travel in 16.16: zero is fully closed and FIX_ONE is fully open.
/// `Home::grid_open` is the logical destination; this value is the visible
/// position, so a second swipe can reverse a transition without a jump.
static GRID_PROGRESS: AtomicI64 = AtomicI64::new(0);
/// Invalidates callbacks belonging to an interrupted or reset transition.
static GRID_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Gesture transitions share the compositor's 400 ms motion budget.
const GRID_ANIMATION_MS: u64 = 1_100;

/// The mock clock (7.3's greeting test): Some(hour) wins over the RTC.
static HOUR_OVERRIDE: IrqSpinLock<Option<u8>> = IrqSpinLock::new(None);

// ---------------------------------------------------------------------------
// Lifecycle and launcher state
// ---------------------------------------------------------------------------

/// Size the offscreen surface to the panel. Re-init on a resize reallocates
/// once and restores the primary conversation view.
pub fn init(w: u32, h: u32) {
    GRID_GENERATION.fetch_add(1, Ordering::Relaxed);
    GRID_PROGRESS.store(0, Ordering::Relaxed);
    let mut home = HOME.lock();
    home.surface = Some(Surface::new(w, h));
    home.dirty = true;
    home.grid_open = false;
    home.page = 0;
}

pub fn is_initialized() -> bool {
    HOME.lock().surface.is_some()
}

/// Release the offscreen surface and return to the uninitialized shell state.
/// Used by resolution-specific tests so a large phone surface cannot leak into
/// later cases; production resize continues to use init(w, h).
pub fn deinit() {
    GRID_GENERATION.fetch_add(1, Ordering::Relaxed);
    GRID_PROGRESS.store(0, Ordering::Relaxed);
    let mut home = HOME.lock();
    home.surface = None;
    home.dirty = true;
    home.grid_open = false;
    home.page = 0;
}

/// Any state the home surface shows has changed. The next present re-renders
/// the offscreen once.
pub fn mark_dirty() {
    HOME.lock().dirty = true;
}

/// Mark the offscreen stale and damage its compositor destination. No HOME
/// lock is held here, preserving the one-way lock order.
fn shell_changed() {
    mark_dirty();
    if let Some((w, h)) = compositor::screen_dims() {
        compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}

pub fn grid_open() -> bool {
    HOME.lock().grid_open
}

/// Open the secondary launcher immediately at its first page. Programmatic
/// navigation keeps this deterministic form; swipe gestures use the spring
/// variant below.
pub fn open_grid() {
    GRID_GENERATION.fetch_add(1, Ordering::Relaxed);
    GRID_PROGRESS.store(FIX_ONE, Ordering::Relaxed);
    {
        let mut home = HOME.lock();
        home.grid_open = true;
        home.page = 0;
    }
    // An interrupted close can leave the offscreen containing Agent content
    // even when the logical destination was already open, so always invalidate.
    shell_changed();
}

/// Return to the agent conversation immediately, retaining the selected page.
pub fn close_grid() {
    GRID_GENERATION.fetch_add(1, Ordering::Relaxed);
    GRID_PROGRESS.store(0, Ordering::Relaxed);
    HOME.lock().grid_open = false;
    shell_changed();
}

/// Publish one drawer spring frame. Only the closed endpoint changes which
/// offscreen scene is rendered; every open/closing frame reuses those pixels
/// at a new translation and therefore only damages the compositor destination.
fn grid_animation_frame(value: Fix, generation: u64) {
    if GRID_GENERATION.load(Ordering::Relaxed) != generation {
        return;
    }
    GRID_PROGRESS.store(value, Ordering::Relaxed);
    if value == 0 {
        // Closed content changes from grid to Agent and must be re-rendered.
        shell_changed();
    } else if let Some((w, h)) = compositor::screen_dims() {
        // Including the open endpoint: only translation changed. Re-rendering
        // an identical phone-sized grid here would double the frame cost.
        compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}

/// Spring the drawer open from its CURRENT position. `velocity` is normalized
/// progress per second in 16.16, inherited from the releasing swipe.
pub fn open_grid_animated(velocity: Fix) {
    let generation = GRID_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let from = GRID_PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
    {
        let mut home = HOME.lock();
        home.grid_open = true;
        home.page = 0;
    }
    shell_changed();
    if settings::reduced_motion() || from == FIX_ONE {
        GRID_PROGRESS.store(FIX_ONE, Ordering::Relaxed);
        shell_changed();
        return;
    }
    if frame_clock::animate(
        from,
        FIX_ONE,
        velocity.max(0),
        GRID_ANIMATION_MS,
        Curve::Spring(spring::SPRING_REST_GESTURE),
        grid_animation_frame,
        generation,
    )
    .is_err()
    {
        // Clock exhaustion must degrade to a usable launcher, not a hidden one.
        GRID_PROGRESS.store(FIX_ONE, Ordering::Relaxed);
        shell_changed();
    }
}

/// Spring the drawer closed from its current visible position. The logical
/// destination changes immediately, while grid pixels remain until progress
/// reaches zero; a reversed swipe therefore never exposes a blank frame.
pub fn close_grid_animated(velocity: Fix) {
    let generation = GRID_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let from = GRID_PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
    HOME.lock().grid_open = false;
    shell_changed();
    if settings::reduced_motion() || from == 0 {
        GRID_PROGRESS.store(0, Ordering::Relaxed);
        shell_changed();
        return;
    }
    if frame_clock::animate(
        from,
        0,
        velocity.min(0),
        GRID_ANIMATION_MS,
        Curve::Spring(spring::SPRING_REST_GESTURE),
        grid_animation_frame,
        generation,
    )
    .is_err()
    {
        GRID_PROGRESS.store(0, Ordering::Relaxed);
        shell_changed();
    }
}

/// Immediate toggle retained for non-gesture callers and deterministic tests.
pub fn toggle_grid() {
    if grid_open() {
        close_grid();
    } else {
        open_grid();
    }
}

/// Gesture toggle. The router supplies a signed velocity in the destination
/// direction, so both opening and closing preserve the finger's momentum.
pub fn toggle_grid_animated(velocity: Fix) {
    if grid_open() {
        close_grid_animated(velocity);
    } else {
        open_grid_animated(velocity);
    }
}

/// Current fixed-point drawer position (test, accessibility, and diagnostics).
pub fn grid_progress() -> Fix {
    GRID_PROGRESS.load(Ordering::Relaxed)
}

/// Whole-pixel translation applied to the drawer surface by blit_into().
pub fn grid_offset_px() -> i32 {
    let Some((_w, h)) = compositor::screen_dims() else {
        return 0;
    };
    let progress = GRID_PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
    (((FIX_ONE - progress) * h as i64) >> 16) as i32
}

/// True while visible geometry differs from its logical destination.
pub fn grid_transitioning() -> bool {
    let target = if grid_open() { FIX_ONE } else { 0 };
    GRID_PROGRESS.load(Ordering::Relaxed) != target
}

pub fn current_page() -> usize {
    HOME.lock().page
}

fn select_page(page: usize) {
    let changed = {
        let mut home = HOME.lock();
        let changed = home.grid_open && home.page != page;
        if changed {
            home.page = page;
        }
        changed
    };
    if changed {
        shell_changed();
    }
}

// ---------------------------------------------------------------------------
// Greeting
// ---------------------------------------------------------------------------

fn greeting_word(hour: u8) -> &'static str {
    match hour {
        5..=11 => "morning",
        12..=17 => "afternoon",
        _ => "evening",
    }
}

fn current_hour() -> u8 {
    match *HOUR_OVERRIDE.lock() {
        Some(h) => h,
        None => crate::rtc::hour(),
    }
}

/// Test hook: pin the time-of-day (None returns to the real RTC).
pub fn set_hour_override(hour: Option<u8>) {
    *HOUR_OVERRIDE.lock() = hour;
}

/// The full greeting line. Allocates — test and API path only; the renderer
/// draws the same line from borrowed pieces instead.
pub fn greeting() -> String {
    let name = settings::name();
    alloc::format!("Good {}, {}", greeting_word(current_hour()), name.as_str())
}

// ---------------------------------------------------------------------------
// Grid, page-dot, and dock geometry
// ---------------------------------------------------------------------------

/// One concrete page. `icons` contains up to 24 populated entries; only the
/// first `visible` entries are rendered or hit-tested. Empty slots are zero.
#[derive(Clone, Copy, Debug)]
pub struct AppGrid {
    pub icons: [Rect; GRID_CAPACITY],
    pub rows: usize,
    pub page: usize,
    pub page_count: usize,
    pub first_app: usize,
    pub visible: usize,
}

/// Pure grid layout, used under HOME by render and outside HOME by events.
fn grid_for_page(w: u32, h: u32, requested_page: usize) -> AppGrid {
    let m = metrics::for_screen(w, h);
    let app_count = app::list_installed().len();
    let available_h = (h as i32 - m.bottom_reserve() - m.grid_top).max(m.grid_cell_h);
    let rows = (available_h / m.grid_cell_h).clamp(1, GRID_MAX_ROWS as i32) as usize;
    let per_page = rows * GRID_COLS;
    let page_count = app_count.max(1).div_ceil(per_page);
    let page = requested_page.min(page_count - 1);
    let first_app = page * per_page;
    let visible = app_count.saturating_sub(first_app).min(per_page);
    let mut icons = [Rect::new(0, 0, 0, 0); GRID_CAPACITY];
    let cell_w = metrics::grid_down_scaled(w as i32 / GRID_COLS as i32, m.scale)
        .max(m.grid_icon);
    for (slot, icon) in icons.iter_mut().enumerate().take(visible) {
        let col = slot % GRID_COLS;
        let row = slot / GRID_COLS;
        let cell_x = col as i32 * cell_w;
        *icon = Rect::new(
            metrics::grid_down_scaled(cell_x + (cell_w - m.grid_icon) / 2, m.scale),
            m.grid_top + row as i32 * m.grid_cell_h,
            m.grid_icon as u32,
            m.grid_icon as u32,
        );
    }
    AppGrid { icons, rows, page, page_count, first_app, visible }
}

/// Current page layout. Rendering uses grid_for_page directly to avoid a
/// recursive HOME lock.
pub fn app_grid(w: u32, h: u32) -> AppGrid {
    let page = HOME.lock().page;
    grid_for_page(w, h, page)
}

/// One page dot, centered as part of a `page_count`-dot strip above the dock.
pub fn page_dot_rect(w: u32, h: u32, index: usize, page_count: usize) -> Rect {
    let m = metrics::for_screen(w, h);
    let count = page_count.max(1) as i32;
    let strip_w = count * m.page_dot + (count - 1) * m.page_dot_gap;
    Rect::new(
        metrics::grid_down_scaled(
            (w as i32 - strip_w) / 2 + index as i32 * (m.page_dot + m.page_dot_gap),
            m.scale,
        ),
        h as i32 - m.dock_h - 2 * m.page_dot,
        m.page_dot as u32,
        m.page_dot as u32,
    )
}

/// Five dock slots in screen coordinates, evenly spread across the band.
pub fn dock_slots(w: u32, h: u32) -> [Rect; DOCK_APPS.len()] {
    let m = metrics::for_screen(w, h);
    let mut slots = [Rect::new(0, 0, 0, 0); DOCK_APPS.len()];
    let band_y = h as i32 - m.dock_h;
    for (i, slot) in slots.iter_mut().enumerate() {
        let cx = ((2 * i + 1) * w as usize / (2 * DOCK_APPS.len())) as i32;
        *slot = Rect::new(
            metrics::grid_down_scaled(cx - m.dock_icon / 2, m.scale),
            band_y + m.gap,
            m.dock_icon as u32,
            m.dock_icon as u32,
        );
    }
    slots
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

fn launch_named(name: &'static str) {
    // A grid/dock tap narrates the same command as the typed prompt: one
    // tool path, one conversation, one app lifecycle implementation.
    agent_ui::execute_intent(
        Intent::OpenApp(String::from(name)),
        &alloc::format!("open {}", name),
    );
}

/// Home-scene events. The dock is always live. While the grid is open it owns
/// icons, dots, and blank space; the persistent orb still returns to the
/// conversation. Returns false only for an uninitialized home or an unhandled
/// agent event.
pub fn handle_event(ev: UiEvent) -> bool {
    if !is_initialized() {
        return false;
    }

    // During travel the visible controls are translated every frame. Consume
    // touches rather than hit-testing stale resting rectangles or delivering
    // a tap to the conversation underneath; a second swipe remains the
    // interrupt mechanism and Escape can still close the drawer.
    if grid_transitioning() && matches!(ev, UiEvent::Tap { .. } | UiEvent::LongPress { .. }) {
        return true;
    }

    if matches!(ev, UiEvent::Key('\x1b')) && grid_open() {
        close_grid();
        return true;
    }

    if let UiEvent::Tap { x, y } = ev {
        let Some((w, h)) = compositor::screen_dims() else {
            return false;
        };
        for (i, slot) in dock_slots(w, h).iter().enumerate() {
            if slot.contains(x, y) {
                launch_named(DOCK_APPS[i]);
                return true;
            }
        }

        if grid_open() {
            let grid = app_grid(w, h);
            for index in 0..grid.page_count {
                if page_dot_rect(w, h, index, grid.page_count).contains(x, y) {
                    select_page(index);
                    return true;
                }
            }

            // The orb is a persistent layer, not a grid icon. Tapping it
            // returns to the conversation before agent_ui starts the spring.
            let agent_layout = agent_ui::layout(w, h, agent_ui::conversation_len() == 0);
            if agent_layout.orb.contains(x, y) {
                close_grid();
            } else if agent_layout.prompt.contains(x, y) {
                // The launcher keeps the real prompt visible. Route its taps
                // to Agent focus handling instead of consuming them as blank
                // grid space or accidentally launching an overlapped icon.
                agent_ui::handle_event(ev);
                return true;
            } else {
                for (slot, icon) in grid.icons.iter().enumerate().take(grid.visible) {
                    if icon.contains(x, y) {
                        let app_index = grid.first_app + slot;
                        if let Some(entry) = app::list_installed().get(app_index) {
                            launch_named(entry.name);
                        }
                        return true;
                    }
                }
                // Blank grid space is consumed; it must not reach the hidden
                // conversation or prompt underneath.
                return true;
            }
        }
    }
    agent_ui::handle_event(ev)
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn draw_icon(target: &mut SurfaceMut, rect: Rect, glyph: u8) {
    // One physical pixel of low-alpha elevation, then a one-pixel border.
    // The inset face preserves the original glyph geometry and token color.
    let shadow = Rect::new(rect.x, rect.y + 1, rect.w, rect.h);
    agent_ui::fill_rounded_rect_alpha(
        target,
        shadow,
        12,
        settings::token_color(Token::Shadow),
        112,
    );
    agent_ui::fill_rounded_rect(
        target,
        rect,
        12,
        settings::token_color(Token::Border),
    );
    let face = Rect::new(
        rect.x + 1,
        rect.y + 1,
        rect.w.saturating_sub(2),
        rect.h.saturating_sub(2),
    );
    agent_ui::fill_rounded_rect(
        target,
        face,
        11,
        settings::token_color(Token::SurfaceRaised),
    );
    let mut encoded = [0u8; 4];
    let glyph = (glyph as char).encode_utf8(&mut encoded);
    let size = font_ui::DISPLAY;
    let tx = rect.x + (rect.w as i32 - size.advance() as i32) / 2;
    let ty = rect.y + (rect.h as i32 - size.height() as i32) / 2;
    text::draw_text(
        target,
        tx,
        ty,
        size,
        Weight::Medium,
        settings::token_color(Token::Accent),
        glyph,
    );
}

fn draw_dock(target: &mut SurfaceMut, w: u32, h: u32) {
    let m = metrics::for_screen(w, h);
    let band_y = h as i32 - m.dock_h;
    target.fill_rect(0, band_y, w, m.dock_h as u32, settings::token_color(Token::BgElevated));
    for (i, slot) in dock_slots(w, h).iter().enumerate() {
        let glyph = app::find_by_name(DOCK_APPS[i])
            .and_then(|index| app::list_installed().get(index))
            .map_or(b'?', |entry| entry.icon.glyph);
        draw_icon(target, *slot, glyph);
    }
}

impl Home {
    /// Re-render the offscreen iff stale. Called with HOME held from the
    /// compositor's blit path; nested locks follow HOME -> AGENT_UI/SETTINGS.
    fn ensure_fresh(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let (w, h) = (surface.width(), surface.height());
        let m = metrics::for_screen(w, h);
        let greeting_y = 8 * m.scale;
        let t = &mut surface.as_mut();
        t.fill_rect(0, 0, w, h, settings::token_color(Token::Bg));

        if self.grid_open || GRID_PROGRESS.load(Ordering::Relaxed) > 0 {
            text::draw_text(
                t,
                m.margin,
                greeting_y,
                font_ui::DISPLAY,
                Weight::Medium,
                settings::token_color(Token::TextPrimary),
                "Applications",
            );
            let grid = grid_for_page(w, h, self.page);
            let installed = app::list_installed();
            for (slot, icon) in grid.icons.iter().enumerate().take(grid.visible) {
                let Some(entry) = installed.get(grid.first_app + slot) else {
                    continue;
                };
                draw_icon(t, *icon, entry.icon.glyph);
                let label_width = entry.name.len() as i32 * font_ui::BODY.advance() as i32;
                let cell_center = icon.x + icon.w as i32 / 2;
                text::draw_text(
                    t,
                    metrics::grid_down_scaled(cell_center - label_width / 2, m.scale),
                    icon.y + icon.h as i32,
                    font_ui::BODY,
                    Weight::Regular,
                    settings::token_color(Token::TextSecondary),
                    entry.name,
                );
            }
            for index in 0..grid.page_count {
                let color = if index == grid.page { Token::Accent } else { Token::Border };
                agent_ui::fill_rounded_rect(
                    t,
                    page_dot_rect(w, h, index, grid.page_count),
                    m.page_dot / 2,
                    settings::token_color(color),
                );
            }
        } else {
            // Primary agent home: greeting plus conversation, suggestions,
            // prompt, and persistent orb.
            let name = settings::name();
            let size = font_ui::DISPLAY;
            let color = settings::token_color(Token::TextPrimary);
            let mut x = m.margin;
            x += text::draw_text(t, x, greeting_y, size, Weight::Medium, color, "Good ") as i32;
            x += text::draw_text(t, x, greeting_y, size, Weight::Medium, color, greeting_word(current_hour())) as i32;
            x += text::draw_text(t, x, greeting_y, size, Weight::Medium, color, ", ") as i32;
            text::draw_text(t, x, greeting_y, size, Weight::Medium, color, name.as_str());
            agent_ui::render(t);
        }

        draw_dock(t, w, h);
        if self.grid_open || GRID_PROGRESS.load(Ordering::Relaxed) > 0 {
            // Prompt and Orb stay above grid and dock pixels. The prompt is
            // the same rendered/focusable widget used by the conversation.
            agent_ui::render_launcher_chrome(t);
        }
        self.dirty = false;
    }
}

/// The compositor's Home scene arm: copy exactly the damaged clip rect from
/// the offscreen surface. During a gesture the SAME registry-driven drawer
/// pixels are translated from below the panel; no parallel launcher or
/// per-frame surface allocation exists. Zero when home was never initialized.
pub fn blit_into(target: &mut SurfaceMut, clip: Rect) -> u64 {
    let mut home = HOME.lock();
    home.ensure_fresh();
    let Some(surface) = home.surface.as_ref() else {
        return 0;
    };
    let progress = GRID_PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
    let drawer_visible = home.grid_open || progress > 0;
    let offset = if drawer_visible && progress < FIX_ONE {
        (((FIX_ONE - progress) * surface.height() as i64) >> 16) as i32
    } else {
        0
    };
    let pixels = surface.pixels();
    let sw = surface.width() as usize;
    let sh = surface.height() as i32;
    let mut written = 0u64;
    let x0 = clip.x.max(0);
    let y0 = clip.y.max(0);
    let x1 = (clip.x + clip.w as i32).min(target.width as i32);
    let y1 = (clip.y + clip.h as i32).min(target.height as i32);
    for row in y0..y1 {
        let source_row = row - offset;
        // The compositor has already painted Bg into the uncovered band.
        if !(0..sh).contains(&source_row) {
            continue;
        }
        let (xa, xb) = (x0 as usize, x1 as usize);
        if xb <= xa {
            continue;
        }
        let src_base = source_row as usize * sw;
        let src = &pixels[src_base + xa..src_base + xb];
        let dst_base = row as usize * target.stride as usize;
        target.buf[dst_base + xa..dst_base + xb].copy_from_slice(src);
        written += (xb - xa) as u64;
    }
    written
}