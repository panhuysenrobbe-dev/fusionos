//! Bottom on-screen keyboard for native text fields.
//!
//! Focus is derived from the real UI state: the Agent prompt, Notes editor,
//! command palette, terminal, and focused Browser address field are supported.
//! The compositor owns pixels;
//! this module owns only keyboard layout, Shift/dismiss state, and hit-testing.
//! A key tap is delivered to the SAME consumer as a physical key, never as an
//! additional app tap. That single-consumer rule prevents double input.

use super::app::{self, UiEvent};
use super::compositor::{self, Rect};
use super::font_ui::{self, Weight};
use super::frame_clock::{self, Curve};
use super::settings;
use super::spring::{self, Fix, FIX_ONE};
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, Ordering};

/// Focus targets understood by the keyboard. Raw values are atomic ABI state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum TextTarget {
    AgentPrompt = 1,
    NotesEditor = 2,
    Palette = 3,
    Terminal = 4,
    BrowserAddress = 5,
}

static TARGET: AtomicU8 = AtomicU8::new(0);
static LAST_FOCUS: AtomicU8 = AtomicU8::new(0);
static DISMISSED: AtomicU8 = AtomicU8::new(0);
static SHIFT: AtomicBool = AtomicBool::new(false);
/// Visible panel position in 16.16: zero is below the screen, one is rest.
static PROGRESS: AtomicI64 = AtomicI64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);
const ANIMATION_MS: u64 = 280;

fn desired_target() -> u8 {
    // Compact desktop panels keep their established physical-key workflow.
    // Phone-class widths use the touch keyboard, including the 1080x2340 QEMU
    // target. The renderer itself remains size-independent and testable.
    if compositor::screen_dims().is_none_or(|(width, _)| width < 480) {
        return 0;
    }
    if compositor::palette_open() {
        return TextTarget::Palette as u8;
    }
    match compositor::scene() {
        compositor::Scene::Home => {
            if super::home::is_initialized()
                && super::agent_ui::prompt_focused()
            {
                TextTarget::AgentPrompt as u8
            } else {
                0
            }
        }
        compositor::Scene::App | compositor::Scene::Split => {
            let Some(window) = compositor::focused() else { return 0 };
            match app::name_for_window(window) {
                Some("notes") if crate::apps::notes_model::view()
                    == crate::apps::notes_model::VIEW_EDITOR =>
                {
                    TextTarget::NotesEditor as u8
                }
                Some("terminal") => TextTarget::Terminal as u8,
                Some("browser") if crate::apps::browser::runtime::address_focused() => {
                    TextTarget::BrowserAddress as u8
                }
                _ => 0,
            }
        }
        compositor::Scene::Overview => 0,
    }
}

/// Damage the full onscreen travel band. Every intermediate panel rectangle
/// lies inside this resting band, so one damage submission covers both the
/// newly exposed pixels and the previous keyboard frame.
fn damage_panel() {
    if let Some((w, h)) = compositor::screen_dims() {
        compositor::damage_rect(resting_panel(w, h));
    }
}

fn panel_animation_frame(value: Fix, generation: u64) {
    if GENERATION.load(Ordering::Relaxed) != generation {
        return;
    }
    PROGRESS.store(value.clamp(0, FIX_ONE), Ordering::Relaxed);
    damage_panel();
}

fn animate_panel(show: bool) {
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let from = PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
    let to = if show { FIX_ONE } else { 0 };
    // Before sti/frame-clock startup no callback can run. Snap there and for
    // Reduced Motion; live interactive focus uses the interrupt-driven spring.
    if settings::reduced_motion() || !frame_clock::is_started() || from == to {
        PROGRESS.store(to, Ordering::Relaxed);
        damage_panel();
        return;
    }
    if frame_clock::animate(
        from,
        to,
        0,
        ANIMATION_MS,
        Curve::Spring(spring::DEFAULT),
        panel_animation_frame,
        generation,
    )
    .is_err()
    {
        PROGRESS.store(to, Ordering::Relaxed);
    }
    damage_panel();
}

/// Synchronize visibility with the current focused field. Focus changes clear
/// an earlier dismissal; explicit dismissal lasts only until the next tap.
/// Logical visibility changes immediately while the panel springs from its
/// CURRENT position, allowing a new focus target to reverse an in-flight move.
pub fn sync_focus() {
    let desired = desired_target();
    let previous_focus = LAST_FOCUS.swap(desired, Ordering::Relaxed);
    if desired != previous_focus {
        DISMISSED.store(0, Ordering::Relaxed);
        SHIFT.store(false, Ordering::Relaxed);
    }
    let visible = if desired == 0 || DISMISSED.load(Ordering::Relaxed) == desired {
        0
    } else {
        desired
    };
    let previous = TARGET.swap(visible, Ordering::Relaxed);
    if previous != visible {
        animate_panel(visible != 0);
    }
}

/// Clear focus-derived state between tests. The next `sync_focus` performs a
/// fresh visibility decision; no rendering or input is hidden in reset().
pub fn reset() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    PROGRESS.store(0, Ordering::Relaxed);
    TARGET.store(0, Ordering::Relaxed);
    LAST_FOCUS.store(0, Ordering::Relaxed);
    DISMISSED.store(0, Ordering::Relaxed);
    SHIFT.store(false, Ordering::Relaxed);
}

pub fn visible() -> bool {
    TARGET.load(Ordering::Relaxed) != 0
}

pub fn shifted() -> bool {
    SHIFT.load(Ordering::Relaxed)
}

/// Current spring position, exposed for animation and accessibility tests.
pub fn progress() -> Fix {
    PROGRESS.load(Ordering::Relaxed)
}

pub fn target() -> Option<TextTarget> {
    match TARGET.load(Ordering::Relaxed) {
        1 => Some(TextTarget::AgentPrompt),
        2 => Some(TextTarget::NotesEditor),
        3 => Some(TextTarget::Palette),
        4 => Some(TextTarget::Terminal),
        5 => Some(TextTarget::BrowserAddress),
        _ => None,
    }
}

/// Resting bottom panel geometry. Small desktop test panels get 96 px (four
/// 24 px rows); the 1080x2340 phone gets a comfortable 360 px keyboard.
pub fn resting_panel(width: u32, height: u32) -> Rect {
    let keyboard_h = (height / 6).clamp(96, 360);
    Rect::new(0, height as i32 - keyboard_h as i32, width, keyboard_h)
}

/// Current visible geometry. Rendering, damage tests, and key hit-testing all
/// use this same translation, so a moving key never has a stale touch target.
pub fn panel(width: u32, height: u32) -> Rect {
    let rest = resting_panel(width, height);
    let hidden = FIX_ONE - PROGRESS.load(Ordering::Relaxed).clamp(0, FIX_ONE);
    let offset = ((hidden * rest.h as i64) >> 16) as i32;
    Rect::new(rest.x, rest.y + offset, rest.w, rest.h)
}

#[derive(Clone, Copy)]
struct KeySpec {
    row: u8,
    start: u8,
    span: u8,
    lower: &'static str,
    upper: &'static str,
    action: Action,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Char,
    Shift,
    Backspace,
    Enter,
    Dismiss,
}

const fn ch(row: u8, start: u8, lower: &'static str, upper: &'static str) -> KeySpec {
    KeySpec { row, start, span: 2, lower, upper, action: Action::Char }
}

/// Twenty layout units per row. The bottom row includes a dismiss key so the
/// keyboard cannot trap the user behind a covered Notes Save button.
const KEYS: [KeySpec; 31] = [
    ch(0, 0, "q", "Q"), ch(0, 2, "w", "W"), ch(0, 4, "e", "E"),
    ch(0, 6, "r", "R"), ch(0, 8, "t", "T"), ch(0, 10, "y", "Y"),
    ch(0, 12, "u", "U"), ch(0, 14, "i", "I"), ch(0, 16, "o", "O"),
    ch(0, 18, "p", "P"),
    ch(1, 1, "a", "A"), ch(1, 3, "s", "S"), ch(1, 5, "d", "D"),
    ch(1, 7, "f", "F"), ch(1, 9, "g", "G"), ch(1, 11, "h", "H"),
    ch(1, 13, "j", "J"), ch(1, 15, "k", "K"), ch(1, 17, "l", "L"),
    KeySpec { row: 2, start: 0, span: 3, lower: "shift", upper: "SHIFT", action: Action::Shift },
    ch(2, 3, "z", "Z"), ch(2, 5, "x", "X"), ch(2, 7, "c", "C"),
    ch(2, 9, "v", "V"), ch(2, 11, "b", "B"), ch(2, 13, "n", "N"),
    ch(2, 15, "m", "M"),
    KeySpec { row: 2, start: 17, span: 3, lower: "back", upper: "back", action: Action::Backspace },
    KeySpec { row: 3, start: 0, span: 12, lower: "space", upper: "space", action: Action::Char },
    KeySpec { row: 3, start: 12, span: 2, lower: "hide", upper: "hide", action: Action::Dismiss },
    KeySpec { row: 3, start: 14, span: 6, lower: "enter", upper: "enter", action: Action::Enter },
];

fn key_rect(panel: Rect, key: &KeySpec) -> Rect {
    let unit = panel.w as i32 / 20;
    let row_h = panel.h as i32 / 4;
    Rect::new(
        panel.x + key.start as i32 * unit,
        panel.y + key.row as i32 * row_h,
        (key.span as i32 * unit).max(1) as u32,
        row_h.max(1) as u32,
    )
}

fn emit_to_focused_field(c: char, target: TextTarget) {
    match target {
        TextTarget::AgentPrompt => {
            super::home::handle_event(UiEvent::Key(c));
        }
        TextTarget::Palette => compositor::palette_key(c),
        TextTarget::NotesEditor | TextTarget::Terminal | TextTarget::BrowserAddress => {
            if let Some(window) = compositor::focused() {
                app::queue_event(window, UiEvent::Key(c));
            }
        }
    }
}

/// Handle one screen-space tap. `true` means the keyboard consumed it and the
/// gesture router must not also deliver an app tap. A dismissed keyboard wakes
/// on the next tap but still lets that tap reach the underlying field/button.
pub fn handle_tap(x: i32, y: i32) -> bool {
    sync_focus();
    let Some(target) = target() else {
        if DISMISSED.load(Ordering::Relaxed) != 0 {
            DISMISSED.store(0, Ordering::Relaxed);
            sync_focus();
        }
        return false;
    };
    let Some((width, height)) = compositor::screen_dims() else { return false };
    let panel = panel(width, height);
    if !panel.contains(x, y) {
        return false;
    }

    let mut tapped = None;
    for key in &KEYS {
        if key_rect(panel, key).contains(x, y) {
            tapped = Some(key);
            break;
        }
    }
    let Some(key) = tapped else { return true };
    match key.action {
        Action::Shift => {
            SHIFT.fetch_xor(true, Ordering::Relaxed);
            compositor::damage_rect(panel);
        }
        Action::Dismiss => {
            DISMISSED.store(target as u8, Ordering::Relaxed);
            SHIFT.store(false, Ordering::Relaxed);
            // Keep the outgoing pixels on the spring path instead of making
            // the keyboard vanish on the same tap that requests dismissal.
            sync_focus();
        }
        Action::Backspace => emit_to_focused_field('\x08', target),
        Action::Enter => emit_to_focused_field('\n', target),
        Action::Char => {
            let shifted = SHIFT.load(Ordering::Relaxed);
            let label = if shifted { key.upper } else { key.lower };
            let c = if label == "space" {
                ' '
            } else {
                label.as_bytes()[0] as char
            };
            emit_to_focused_field(c, target);
            if shifted {
                SHIFT.store(false, Ordering::Relaxed);
                compositor::damage_rect(panel);
            }
        }
    }
    true
}

/// Draw the keyboard above every scene and below the pointer cursor. Damage
/// accounting counts filled keyboard pixels only once, clipped to the same
/// rectangle the compositor is repainting.
pub fn render(target: &mut SurfaceMut, clip: Rect, width: u32, height: u32) -> u64 {
    // Outgoing pixels remain visible while progress springs to zero even
    // though logical input ownership has already left the keyboard.
    if !visible() && PROGRESS.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    let panel = panel(width, height);
    let mut written = fill_clipped(target, panel, clip, settings::token_color(Token::BgElevated));
    let shifted = shifted();
    for key in &KEYS {
        let rect = key_rect(panel, key);
        // A one-pixel inset makes adjacent keys visually distinct while the
        // full rectangles remain contiguous for reliable touch hit-testing.
        let face = Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.w.saturating_sub(2),
            rect.h.saturating_sub(2),
        );
        let face_token = if key.action == Action::Shift && shifted {
            Token::Accent
        } else {
            Token::SurfaceRaised
        };
        written += fill_clipped(target, face, clip, settings::token_color(face_token));
        let label = if shifted { key.upper } else { key.lower };
        let text_color = if key.action == Action::Shift && shifted {
            Token::AccentContrast
        } else if key.action == Action::Char {
            Token::TextPrimary
        } else {
            Token::Accent
        };
        let font = font_ui::BUTTON;
        let tx = rect.x + (rect.w as i32 - label.len() as i32 * font.advance() as i32) / 2;
        let ty = rect.y + (rect.h as i32 - font.height() as i32) / 2;
        text::draw_text(
            target,
            tx,
            ty,
            font,
            Weight::Medium,
            settings::token_color(text_color),
            label,
        );
    }
    written
}

fn fill_clipped(target: &mut SurfaceMut, rect: Rect, clip: Rect, color: u32) -> u64 {
    let Some(vis) = rect.intersect(clip) else { return 0 };
    target.fill_rect(vis.x, vis.y, vis.w, vis.h, color);
    vis.area()
}

/// Test/accessibility hook: center of the named key in this layout.
pub fn key_center(width: u32, height: u32, lower_label: &str) -> Option<(i32, i32)> {
    let panel = panel(width, height);
    let key = KEYS.iter().find(|key| key.lower == lower_label)?;
    let rect = key_rect(panel, key);
    Some((rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2))
}
