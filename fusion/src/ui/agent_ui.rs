//! Agent UI (design doc §2a, Part 7.2): the conversation view, the prompt
//! field, the agent orb, and the suggestion chips — the interactive half
//! of the agent-first home screen. The agent CORE (parser + tools) lives
//! in crate::agent; this module owns presentation state and input.
//!
//! Lock discipline (load-bearing): the render path nests
//! COMPOSITOR -> HOME -> AGENT_UI -> SETTINGS. Nothing in this module
//! takes the compositor or home lock while holding AGENT_UI — event
//! handlers mutate state, DROP the guard, and only then call changed()
//! (which marks the home surface dirty and damages the compositor). The
//! one nested acquisition is render() taking SETTINGS (a leaf lock).
//!
//! v1 rendering notes:
//! * The conversation is the scrollback; the view always shows the tail
//!   (auto-scroll-to-bottom by construction). Scroll gestures are not
//!   routed by the Part 6 gesture layer, so manual scroll lands with the
//!   first input device that can produce them (Part 7.5+).
//! * Messages are single lines, clipped at the field edge — wrapping is
//!   a typography feature and belongs to the text engine, not here.
//! * The caret is the Accent token (the design doc's "coral caret" is
//!   the DEFAULT accent; the caret follows the user's accent choice like
//!   everything else).

use super::app::UiEvent;
use super::compositor::Rect;
use super::font_ui::{self, Weight};
use super::frame_clock::{self, Curve};
use super::metrics;
use super::settings;
use super::spring::{self, Fix};
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use crate::agent::cloud_provider::CloudProvider;
use crate::agent::{self, Intent, ModelProvider};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicI64, AtomicU64, Ordering};

// ---------------------------------------------------------------------------
// Layout (one function, shared by render, hit-testing, and the tests)
// ---------------------------------------------------------------------------

/// Baseline reserve below the prompt on a 320x240 panel. Runtime layouts use
/// metrics::for_screen so a phone dock and margin scale together.
pub const BOTTOM_RESERVE: u32 = 64;

/// The prompt's outer corner radius. The one-pixel inset border uses r - 1.
pub const PROMPT_RADIUS: i32 = 12;
const PROMPT_ANIMATION_MS: u64 = super::motion::PROMPT_FADE_MS;
const LINE_H: i32 = 24; // 17 px body on the 8 px layout grid

/// Everything the renderer draws and the hit-tester tests, in screen
/// coordinates. Derived from (w, h) only — same inputs, same layout, so
/// a pixel assert and a tap can never disagree about where a widget is.
#[derive(Clone, Copy, Debug)]
pub struct AgentLayout {
    pub conversation: Rect,
    pub suggestions: [Rect; 3],
    pub prompt: Rect,
    /// The orb's bounding box; the drawn circle is inscribed.
    pub orb: Rect,
    pub options: Rect,
    pub option_rows: [Rect; 2],
}

/// The static v1 suggestions (7.2). Submit acts immediately; Prefill
/// stages the prompt so the user can type the payload — "Take a note"
/// without a note is not a parseable intent, and a suggestion that
/// produces "I didn't understand" is a broken promise (§9).
pub const SUGGESTIONS: [(&str, SuggestionAction); 3] = [
    ("Open Settings", SuggestionAction::Submit("open settings")),
    ("Take a note", SuggestionAction::Prefill("note: ")),
    ("Make it dark", SuggestionAction::Submit("make it dark")),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SuggestionAction {
    Submit(&'static str),
    Prefill(&'static str),
}

/// The orb's long-press menu (7.2).
pub const OPTION_LABELS: [&str; 2] = ["Clear conversation", "Settings"];

pub fn layout(w: u32, h: u32, suggestions_visible: bool) -> AgentLayout {
    let m = metrics::for_screen(w, h);
    let body_bottom = h as i32 - m.bottom_reserve();

    // The orb is a bottom-right floating action button. It shares the
    // prompt's vertical band, so the prompt gives it room instead of
    // sliding underneath it. Both widgets sit above home's scaled dock.
    let orb = Rect::new(
        w as i32 - m.margin - 2 * m.orb_radius,
        body_bottom - 2 * m.orb_radius,
        (2 * m.orb_radius) as u32,
        (2 * m.orb_radius) as u32,
    );
    let prompt_rest = Rect::new(
        m.margin,
        body_bottom - m.prompt_h,
        (w as i32 - 2 * m.margin - orb.w as i32 - m.gap).max(0) as u32,
        m.prompt_h as u32,
    );
    // Only the prompt moves. Suggestions and conversation use prompt_rest,
    // keeping the rest of the home screen stable during the transition.
    let prompt = Rect::new(
        prompt_rest.x,
        prompt_rest.y + spring::fix_to_int(PROMPT_OFFSET.load(Ordering::Relaxed)) as i32,
        prompt_rest.w,
        prompt_rest.h,
    );

    // Chips retain their font-driven width while padding and gaps follow the
    // panel density. The right edge is clipped by the normal surface bounds.
    let mut chip_x = m.margin;
    let mut suggestions = [Rect::new(0, 0, 0, 0); 3];
    let sug_y = prompt_rest.y - m.gap - m.suggest_h;
    for (i, (label, _)) in SUGGESTIONS.iter().enumerate() {
        let content_w = (label.len() as i32 * font_ui::BODY.advance() as i32) + 2 * m.gap;
        let cw = metrics::grid_up_scaled(content_w, m.scale);
        suggestions[i] = Rect::new(chip_x, sug_y, cw as u32, m.suggest_h as u32);
        chip_x += cw + m.gap;
    }
    let convo_bottom = if suggestions_visible { sug_y } else { prompt_rest.y } - m.gap;
    let conversation = Rect::new(
        m.margin,
        m.conversation_top,
        (w as i32 - 2 * m.margin).max(0) as u32,
        (convo_bottom - m.conversation_top).max(0) as u32,
    );
    // A bottom-corner menu grows upward, never into the dock.
    let options = Rect::new(
        orb.x + orb.w as i32 - m.option_w,
        orb.y - m.gap - 2 * m.option_row_h,
        m.option_w as u32,
        (2 * m.option_row_h) as u32,
    );
    let option_rows = [
        Rect::new(options.x, options.y, options.w, m.option_row_h as u32),
        Rect::new(options.x, options.y + m.option_row_h, options.w, m.option_row_h as u32),
    ];
    AgentLayout { conversation, suggestions, prompt, orb, options, option_rows }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// The conversation is bounded (§8 discipline): 32 exchanges is several
/// screens of scrollback; past that the oldest drops. The prompt is
/// bounded at 128 characters — every grammar payload fits comfortably.
pub const MAX_EXCHANGES: usize = 32;
pub const MAX_PROMPT: usize = 128;

struct Exchange {
    user: String,
    agent: String,
}

struct AgentUi {
    conversation: Vec<Exchange>,
    prompt: String,
    prompt_focused: bool,
    options_open: bool,
    /// One local-cloud request is in flight. Submission stays single-flight
    /// so replies cannot overwrite or reorder their user exchanges.
    thinking: bool,
}

impl AgentUi {
    const fn fresh() -> Self {
        AgentUi {
            conversation: Vec::new(),
            prompt: String::new(),
            prompt_focused: true, // the home screen's prompt starts live
            options_open: false,
            thinking: false,
        }
    }

    fn push_line(&mut self, user: Option<&str>, agent: &str) {
        if let Some(u) = user {
            if self.conversation.len() >= MAX_EXCHANGES {
                self.conversation.remove(0);
            }
            self.conversation.push(Exchange {
                user: String::from(u),
                agent: String::from(agent),
            });
        } else if let Some(last) = self.conversation.last_mut() {
            last.agent = String::from(agent);
        }
    }
}

static AGENT_UI: IrqSpinLock<AgentUi> = IrqSpinLock::new(AgentUi::fresh());

/// Prompt translation in 16.16 fixed-point pixels. An atomic keeps layout()
/// callable while render() holds AGENT_UI, avoiding a recursive lock.
static PROMPT_OFFSET: AtomicI64 = AtomicI64::new(0);
/// Whole-control opacity: cubic-bezier(0.2, 0, 0.1, 1) over 300 ms.
static PROMPT_FADE: AtomicU64 = AtomicU64::new(255);
/// Wall-clock origin for the fade; zero means no fade is running.
static PROMPT_STARTED_MS: AtomicU64 = AtomicU64::new(0);
/// Invalidates an older animation callback after a hide/reset or a new tap.
static PROMPT_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Invalidates cloud completions and spinner ticks after reset or a new request.
static REQUEST_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Eight deterministic orb positions; atomically readable during rendering.
static SPINNER_PHASE: AtomicU64 = AtomicU64::new(0);
const SPINNER_INTERVAL_MS: u64 = 80;
/// One finite, spring-driven ambient Orb breath. It returns to zero and
/// retires its clock slot, preserving the compositor's 0 Hz idle contract.
static ORB_PULSE: AtomicI64 = AtomicI64::new(0);
static ORB_GENERATION: AtomicU64 = AtomicU64::new(0);
const ORB_PULSE_MS: u64 = 1_200;
/// The thinking pulse is periodic and independent of the one-shot halo above.
static THINKING_STARTED_MS: AtomicU64 = AtomicU64::new(0);
static THINKING_SCALE: AtomicI64 = AtomicI64::new(spring::FIX_ONE);
const PROMPT_ALPHA: u8 = 216;

// ---------------------------------------------------------------------------
// Lifecycle & queries
// ---------------------------------------------------------------------------

/// Boot-time init (7.10: after the frame clock, before home::init).
pub fn init() {
    PROMPT_GENERATION.fetch_add(1, Ordering::Relaxed);
    PROMPT_OFFSET.store(0, Ordering::Relaxed);
    PROMPT_FADE.store(255, Ordering::Relaxed);
    PROMPT_STARTED_MS.store(0, Ordering::Relaxed);
    REQUEST_GENERATION.fetch_add(1, Ordering::Relaxed);
    SPINNER_PHASE.store(0, Ordering::Relaxed);
    THINKING_STARTED_MS.store(0, Ordering::Relaxed);
    THINKING_SCALE.store(spring::FIX_ONE, Ordering::Relaxed);
    ORB_GENERATION.fetch_add(1, Ordering::Relaxed);
    ORB_PULSE.store(0, Ordering::Relaxed);
    *AGENT_UI.lock() = AgentUi::fresh();
}

/// Test hook: same as init, named for the test site.
pub fn reset() {
    init();
}

/// Frame-clock callback: publish opacity from this prompt's own wall-clock
/// origin, then redraw with no agent or frame-clock lock held. Using the
/// frame value here would let a stale clock delta complete a newly registered
/// fade early; the clock schedules repaints, not the fade's elapsed time.
fn prompt_animation_frame(_: Fix, generation: u64) {
    if PROMPT_GENERATION.load(Ordering::Relaxed) != generation {
        return;
    }
    let elapsed = crate::timer::uptime_ms()
        .saturating_sub(PROMPT_STARTED_MS.load(Ordering::Relaxed));
    PROMPT_FADE.store(
        super::motion::prompt_fade_alpha(elapsed) as u64,
        Ordering::Relaxed,
    );
    changed();
}

/// Distance from the resting prompt origin to exactly below the real panel.
/// This follows the scaled dock instead of assuming the 320x240 baseline.
fn prompt_travel() -> i64 {
    if let Some((w, h)) = super::compositor::screen_dims() {
        let m = metrics::for_screen(w, h);
        (m.prompt_h + m.bottom_reserve()) as i64
    } else {
        BOTTOM_RESERVE as i64 + 40
    }
}

/// Start one gentle Orb breath. The spring travels from zero to one; the
/// renderer maps its midpoint to maximum halo amplitude and its endpoint
/// back to zero. No repeating deadline is installed, so settled Home is idle.
pub fn pulse_orb() {
    let generation = ORB_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    ORB_PULSE.store(0, Ordering::Relaxed);
    if settings::reduced_motion() {
        return;
    }
    if frame_clock::animate(
        0,
        spring::FIX_ONE,
        0,
        ORB_PULSE_MS,
        Curve::Spring(spring::DEFAULT),
        orb_pulse_frame,
        generation,
    )
    .is_err()
    {
        ORB_PULSE.store(0, Ordering::Relaxed);
    }
}

fn orb_pulse_frame(value: Fix, generation: u64) {
    if ORB_GENERATION.load(Ordering::Relaxed) != generation {
        return;
    }
    let value = value.clamp(0, spring::FIX_ONE);
    let amplitude = if value <= spring::FIX_ONE / 2 {
        value * 2
    } else {
        (spring::FIX_ONE - value) * 2
    };
    ORB_PULSE.store(amplitude.clamp(0, spring::FIX_ONE), Ordering::Relaxed);
    changed();
}

/// Current halo amplitude in 16.16. Tests sample this same production value.
pub fn orb_pulse() -> Fix {
    ORB_PULSE.load(Ordering::Relaxed)
}

/// Focus the prompt and, when it was dismissed, fade the whole control in at
/// its resting position with cubic-bezier(0.2, 0, 0.1, 1). Reduced motion and
/// clock exhaustion both land exactly at full opacity.
pub fn show_prompt() {
    let dismissed = {
        let mut a = AGENT_UI.lock();
        let dismissed = !a.prompt_focused;
        a.prompt_focused = true;
        dismissed
    };
    if !dismissed {
        return;
    }

    let generation = PROMPT_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    // Fade at the resting position; the old offscreen translation is retained
    // only for the dismissed state and is not part of the entrance curve.
    PROMPT_OFFSET.store(0, Ordering::Relaxed);
    PROMPT_FADE.store(0, Ordering::Relaxed);
    if settings::reduced_motion() {
        PROMPT_STARTED_MS.store(0, Ordering::Relaxed);
        PROMPT_FADE.store(255, Ordering::Relaxed);
        return;
    }
    PROMPT_STARTED_MS.store(crate::timer::uptime_ms(), Ordering::Relaxed);
    if frame_clock::animate(
        0,
        spring::FIX_ONE,
        0,
        PROMPT_ANIMATION_MS,
        Curve::Linear,
        prompt_animation_frame,
        generation,
    )
    .is_err()
    {
        PROMPT_STARTED_MS.store(0, Ordering::Relaxed);
        PROMPT_FADE.store(255, Ordering::Relaxed);
    }
}

/// Dismiss to exactly one prompt-height below the screen. The next orb tap
/// therefore has a deterministic, fully offscreen spring start position.
fn hide_prompt() {
    PROMPT_GENERATION.fetch_add(1, Ordering::Relaxed);
    PROMPT_OFFSET.store(spring::fix_from_int(prompt_travel()), Ordering::Relaxed);
    PROMPT_FADE.store(0, Ordering::Relaxed);
    PROMPT_STARTED_MS.store(0, Ordering::Relaxed);
    AGENT_UI.lock().prompt_focused = false;
}

/// Current prompt translation in whole pixels (animation tests and layout
/// diagnostics observe the same value used by rendering and hit-testing).
pub fn prompt_offset_px() -> i32 {
    spring::fix_to_int(PROMPT_OFFSET.load(Ordering::Relaxed)) as i32
}

/// Current whole-control prompt opacity, including the production easing.
pub fn prompt_opacity() -> u8 {
    PROMPT_FADE.load(Ordering::Relaxed) as u8
}

/// Visible Orb scale derived from the actual thinking-start clock.
pub fn thinking_orb_scale() -> Fix {
    THINKING_SCALE.load(Ordering::Relaxed)
}

pub fn prompt_focused() -> bool {
    AGENT_UI.lock().prompt_focused
}

pub fn prompt_text() -> String {
    AGENT_UI.lock().prompt.clone()
}

pub fn conversation_len() -> usize {
    AGENT_UI.lock().conversation.len()
}

/// The newest exchange, cloned out (test + future reply UI).
pub fn last_exchange() -> Option<(String, String)> {
    AGENT_UI
        .lock()
        .conversation
        .last()
        .map(|e| (e.user.clone(), e.agent.clone()))
}

pub fn options_open() -> bool {
    AGENT_UI.lock().options_open
}

pub fn is_thinking() -> bool {
    AGENT_UI.lock().thinking
}

/// Explicit thinking-state hook for UI tests and future providers. Starting
/// a new generation retires any previous spinner callback; reset() does the
/// same for the actual cloud completion.
pub fn set_thinking(thinking: bool) {
    let generation = REQUEST_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    SPINNER_PHASE.store(0, Ordering::Relaxed);
    AGENT_UI.lock().thinking = thinking;
    THINKING_SCALE.store(spring::FIX_ONE, Ordering::Relaxed);
    if thinking {
        THINKING_STARTED_MS.store(crate::timer::uptime_ms(), Ordering::Relaxed);
        arm_spinner(generation);
    } else {
        THINKING_STARTED_MS.store(0, Ordering::Relaxed);
    }
    changed();
}

pub fn spinner_phase() -> u64 {
    SPINNER_PHASE.load(Ordering::Relaxed)
}

/// Keep the spinner on the same deadline-driven clock as the provider. A
/// failed spinner registration leaves a static, honest busy indicator; the
/// already-registered provider completion is unaffected.
fn arm_spinner(generation: u64) {
    if settings::reduced_motion() {
        return;
    }
    let _ = frame_clock::call_after(SPINNER_INTERVAL_MS, spinner_frame, generation);
}

fn spinner_frame(_: Fix, generation: u64) {
    if REQUEST_GENERATION.load(Ordering::Relaxed) != generation || !is_thinking() {
        return;
    }
    SPINNER_PHASE.fetch_add(1, Ordering::Relaxed);
    let elapsed = crate::timer::uptime_ms()
        .saturating_sub(THINKING_STARTED_MS.load(Ordering::Relaxed));
    THINKING_SCALE.store(super::motion::orb_scale(elapsed), Ordering::Relaxed);
    changed();
    arm_spinner(generation);
}

// ---------------------------------------------------------------------------
// Submit & execute
// ---------------------------------------------------------------------------

/// The typed path: record the user's line and ACCEPT the local-cloud request
/// without waiting for it. The one-second result arrives through the frame
/// task, so prompt input, animation, and compositor presents remain live.
/// A second programmatic submit while thinking is rejected without erasing or
/// appending anything; the keyboard path likewise leaves its prompt intact.
pub fn submit(text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let generation = {
        let mut a = AGENT_UI.lock();
        if a.thinking {
            return;
        }
        a.push_line(Some(text), "");
        a.prompt.clear();
        a.options_open = false;
        a.thinking = true;
        REQUEST_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
    };
    SPINNER_PHASE.store(0, Ordering::Relaxed);
    THINKING_STARTED_MS.store(crate::timer::uptime_ms(), Ordering::Relaxed);
    THINKING_SCALE.store(spring::FIX_ONE, Ordering::Relaxed);
    changed();

    let provider = CloudProvider::local();
    if provider
        .request_intent(String::from(text), cloud_completion, generation)
        .is_err()
    {
        cloud_registration_failed(generation);
        return;
    }
    arm_spinner(generation);
}

/// Provider callback in frame-task context. Check the generation BEFORE tool
/// execution, drop no locks across agent::execute, then check once more before
/// committing the reply. A reset therefore cannot paint a stale response.
fn cloud_completion(intent: Option<Intent>, generation: u64) {
    if REQUEST_GENERATION.load(Ordering::Relaxed) != generation || !is_thinking() {
        return;
    }
    let response = agent::respond_to_intent(intent);
    {
        let mut a = AGENT_UI.lock();
        if REQUEST_GENERATION.load(Ordering::Relaxed) != generation || !a.thinking {
            return;
        }
        a.thinking = false;
        a.push_line(None, &response.message);
    }
    SPINNER_PHASE.store(0, Ordering::Relaxed);
    THINKING_STARTED_MS.store(0, Ordering::Relaxed);
    THINKING_SCALE.store(spring::FIX_ONE, Ordering::Relaxed);
    changed();
}

/// Acceptance failure is not a parse failure: say the local provider is busy
/// rather than incorrectly claiming that the command was not understood.
fn cloud_registration_failed(generation: u64) {
    {
        let mut a = AGENT_UI.lock();
        if REQUEST_GENERATION.load(Ordering::Relaxed) != generation || !a.thinking {
            return;
        }
        a.thinking = false;
        a.push_line(None, "The local model is busy. Please try again.");
    }
    THINKING_STARTED_MS.store(0, Ordering::Relaxed);
    THINKING_SCALE.store(spring::FIX_ONE, Ordering::Relaxed);
    changed();
}

/// A SYSTEM-originated line (7.7: the Clock app's alarm and timer land in
/// the conversation — the OS narrates itself through the one channel,
/// §2a). `origin` renders as the dim "user" side ("[clock]"), `line` as
/// the reply ("Alarm: ..."). Lock discipline is submit()'s: mutate under
/// the guard, drop it, THEN changed() (which takes home + compositor).
pub fn post_system(origin: &str, line: &str) {
    {
        let mut a = AGENT_UI.lock();
        a.push_line(Some(origin), line);
    }
    changed();
}

/// The tapped path: an app-row icon, the options menu, or (later) a
/// search-result row narrates itself as the equivalent typed command and
/// rides the exact same core. One code path, one voice (§2a).
pub fn execute_intent(intent: Intent, user_line: &str) {
    AGENT_UI.lock().push_line(Some(user_line), "");
    let response = agent::execute(intent);
    AGENT_UI.lock().push_line(None, &response.message);
    changed();
}

/// State changed -> the home surface is stale and the compositor must
/// repaint. Called with NO agent-ui lock held (lock order is one-way).
fn changed() {
    super::home::mark_dirty();
    if let Some((w, h)) = super::compositor::screen_dims() {
        super::compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// One event in, consumed-or-not out (7.2 API). Hit order is z-order:
/// options menu, orb, suggestion chips, prompt field, conversation.
pub fn handle_event(ev: UiEvent) -> bool {
    let Some((w, h)) = super::compositor::screen_dims() else {
        return false;
    };
    match ev {
        UiEvent::Key(c) => handle_key(c),
        UiEvent::Tap { x, y } => handle_tap(x, y, w, h),
        UiEvent::LongPress { x, y } => handle_long_press(x, y, w, h),
        // Browser-only modified keys/content swipes are never generated for
        // the Agent shell; retain an explicit non-consuming fallback.
        UiEvent::KeyMod { .. } | UiEvent::Swipe { .. } | UiEvent::Repaint => false,
    }
}

/// What the handler must do AFTER dropping the state lock — submit runs
/// the agent (compositor lock possible), changed() damages. Keeping
/// these out of the guarded section is the deadlock rule.
enum After {
    Nothing,
    Redraw,
    Submit(String),
}

fn handle_key(c: char) -> bool {
    let after = {
        let mut a = AGENT_UI.lock();
        if !a.prompt_focused {
            return false;
        }
        match c {
            // Do not consume Enter or erase a command while the single-flight
            // provider is busy. The user can keep editing and submit later.
            '\n' if a.thinking => After::Nothing,
            '\n' => {
                let text = core::mem::take(&mut a.prompt);
                if text.trim().is_empty() {
                    After::Nothing
                } else {
                    After::Submit(text)
                }
            }
            // Escape clears (7.2); the prompt keeps its focus.
            '\x1b' => {
                a.prompt.clear();
                After::Redraw
            }
            '\x08' => {
                a.prompt.pop();
                After::Redraw
            }
            c if !c.is_control() && a.prompt.chars().count() < MAX_PROMPT => {
                a.prompt.push(c);
                After::Redraw
            }
            // Control keys we do not use are consumed silently: the
            // focused prompt owns the keyboard (§9: never leak half a
            // keystroke into two consumers).
            _ => After::Nothing,
        }
    };
    match after {
        After::Submit(text) => {
            submit(&text);
            true
        }
        After::Redraw => {
            changed();
            true
        }
        After::Nothing => true,
    }
}

fn handle_tap(x: i32, y: i32, w: u32, h: u32) -> bool {
    let (empty, options_open) = {
        let a = AGENT_UI.lock();
        (a.conversation.is_empty(), a.options_open)
    };
    let lay = layout(w, h, empty);

    if options_open {
        enum MenuOutcome {
            Closed,
            Cleared,
            OpenSettings,
        }
        let outcome = {
            let mut a = AGENT_UI.lock();
            a.options_open = false;
            match lay.option_rows.iter().position(|r| r.contains(x, y)) {
                Some(0) => {
                    a.conversation.clear();
                    MenuOutcome::Cleared
                }
                Some(1) => MenuOutcome::OpenSettings,
                // Tap outside the open menu just closes it.
                _ => MenuOutcome::Closed,
            }
        };
        match outcome {
            MenuOutcome::OpenSettings => {
                execute_intent(Intent::OpenApp(String::from("settings")), "open settings");
            }
            _ => changed(),
        }
        return true;
    }

    if lay.orb.contains(x, y) {
        // Tap = one ambient breath plus focus and the prompt's cubic fade.
        pulse_orb();
        show_prompt();
        changed();
        return true;
    }
    if empty {
        for (i, chip) in lay.suggestions.iter().enumerate() {
            if chip.contains(x, y) {
                match SUGGESTIONS[i].1 {
                    SuggestionAction::Submit(cmd) => submit(cmd),
                    SuggestionAction::Prefill(prefix) => {
                        AGENT_UI.lock().prompt = String::from(prefix);
                        show_prompt();
                        changed();
                    }
                }
                return true;
            }
        }
    }
    if lay.prompt.contains(x, y) {
        show_prompt();
        changed();
        return true;
    }
    if lay.conversation.contains(x, y) {
        // Tapping the transcript dismisses the prompt — reading mode.
        hide_prompt();
        changed();
        return true;
    }
    false
}

fn handle_long_press(x: i32, y: i32, w: u32, h: u32) -> bool {
    let empty = AGENT_UI.lock().conversation.is_empty();
    let lay = layout(w, h, empty);
    if lay.orb.contains(x, y) {
        {
            let mut a = AGENT_UI.lock();
            a.options_open = !a.options_open;
        }
        changed();
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Rendering (into home's offscreen surface; NEVER allocates)
// ---------------------------------------------------------------------------

/// Draw the conversation, suggestions, prompt, orb, thinking dot, and
/// the options menu. Called by home's ensure_fresh with the compositor
/// and home locks already held — this takes AGENT_UI and the SETTINGS
/// leaf only, and allocates nothing (§8).
pub fn render(target: &mut SurfaceMut) {
    let a = AGENT_UI.lock();
    let m = metrics::for_screen(target.width, target.height);
    let lay = layout(target.width, target.height, a.conversation.is_empty());

    // -- conversation: the tail that fits, newest at the bottom --------
    let total = a.conversation.len() * 2;
    let visible = (lay.conversation.h as i32 / LINE_H).max(0) as usize;
    let skip = total.saturating_sub(visible);
    for line in skip..total {
        let ex = &a.conversation[line / 2];
        let row = (line - skip) as i32;
        let y = lay.conversation.y + row * LINE_H;
        if line % 2 == 0 {
            let mut x = lay.conversation.x;
            x += text::draw_text(
                target, x, y, font_ui::BODY, Weight::Regular,
                settings::token_color(Token::TextSecondary), "> ",
            ) as i32;
            text::draw_text(
                target, x, y, font_ui::BODY, Weight::Regular,
                settings::token_color(Token::TextSecondary), &ex.user,
            );
        } else {
            text::draw_text(
                target, lay.conversation.x, y, font_ui::BODY, Weight::Regular,
                settings::token_color(Token::TextPrimary), &ex.agent,
            );
        }
    }

    // -- suggestions (only while the conversation is empty, 7.3) -------
    if a.conversation.is_empty() {
        for (i, chip) in lay.suggestions.iter().enumerate() {
            target.fill_rect(
                chip.x, chip.y, chip.w, chip.h,
                settings::token_color(Token::SurfaceRaised),
            );
            text::draw_text(
                target, chip.x + 8 * m.scale, chip.y + 8 * m.scale, font_ui::BODY, Weight::Regular,
                settings::token_color(Token::TextSecondary), SUGGESTIONS[i].0,
            );
        }
    }

    drop(a);
    render_prompt(target);
    render_chrome(target);
}

/// Draw the real prompt as a reusable home layer. The app launcher calls this
/// without painting conversation or suggestion pixels over its registry icons.
pub(super) fn render_prompt(target: &mut SurfaceMut) {
    let a = AGENT_UI.lock();
    let lay = layout(target.width, target.height, a.conversation.is_empty());
    let m = metrics::for_screen(target.width, target.height);
    let fade = prompt_opacity();

    // -- prompt field: dark surface, subtle border, 12 px corners --------
    let inner = Rect::new(
        lay.prompt.x + 1,
        lay.prompt.y + 1,
        lay.prompt.w.saturating_sub(2),
        lay.prompt.h.saturating_sub(2),
    );
    // The dark interior is genuinely translucent: rounded coverage and the
    // material alpha are both blended over the pixels already beneath it.
    fill_rounded_rect_alpha(
        target,
        inner,
        PROMPT_RADIUS - 1,
        settings::token_color(Token::Surface),
        ((PROMPT_ALPHA as u32 * fade as u32 + 127) / 255) as u8,
    );
    stroke_rounded_rect(
        target,
        lay.prompt,
        inner,
        PROMPT_RADIUS,
        PROMPT_RADIUS - 1,
        settings::token_color(Token::Border),
        fade,
    );
    let text_x = lay.prompt.x + 8 * m.scale;
    let text_y = lay.prompt.y + 8 * m.scale;
    let mut caret_x = text_x;
    if a.prompt.is_empty() {
        // Placeholder sits past the position-0 caret, not underneath it.
        text::draw_text_alpha(
            target, text_x + 8 * m.scale, text_y, font_ui::BODY, Weight::Regular,
            settings::token_color(Token::TextTertiary), fade, "Ask fusionOS...",
        );
    } else {
        // Monospace advance: the visible tail is a whole number of
        // glyphs; walk char boundaries from the right, never slicing
        // inside a multi-byte char.
        let adv = font_ui::BODY.advance() as usize;
        let budget = (lay.prompt.w as usize).saturating_sub(16) / adv;
        let n_chars = a.prompt.chars().count();
        let start = if n_chars > budget {
            a.prompt
                .char_indices()
                .nth(n_chars - budget)
                .map(|(i, _)| i)
                .unwrap_or(0)
        } else {
            0
        };
        let shown = &a.prompt[start..];
        text::draw_text_alpha(
            target, text_x, text_y, font_ui::BODY, Weight::Regular,
            settings::token_color(Token::TextPrimary), fade, shown,
        );
        caret_x += (shown.chars().count() * adv) as i32;
    }
    if a.prompt_focused && fade > 0 {
        let scale = metrics::for_screen(target.width, target.height).scale;
        let x = caret_x + scale;
        let y = lay.prompt.y + 8 * scale;
        let w = (2 * scale) as u32;
        let h = (lay.prompt.h as i32 - 16 * scale).max(1) as u32;
        let color = settings::token_color(Token::Accent);
        for row in 0..h as i32 {
            for col in 0..w as i32 {
                blend_pixel(target, x + col, y + row, color, fade);
            }
        }
    }

}

/// Agent chrome for the open App Grid: prompt, Orb, spinner, and options.
/// Keeping this on the existing home surface makes every visible control real
/// and preserves the single renderer and hit-testing geometry.
pub(super) fn render_launcher_chrome(target: &mut SurfaceMut) {
    render_prompt(target);
    render_chrome(target);
}

/// Draw the persistent agent layer above either home view (conversation or
/// app grid). Home calls this directly for the grid; render() calls it after
/// releasing AGENT_UI so the orb and its menu share one implementation.
pub(super) fn render_chrome(target: &mut SurfaceMut) {
    let a = AGENT_UI.lock();
    let m = metrics::for_screen(target.width, target.height);
    let lay = layout(target.width, target.height, a.conversation.is_empty());

    // -- the orb: a smooth coral FAB (the default Accent token) ---------
    // A low-alpha halo breathes outside the stable hit target. The base Orb
    // and prompt geometry never resize, so decorative motion cannot move a
    // control from beneath the user's finger.
    let pulse = ORB_PULSE.load(Ordering::Relaxed).clamp(0, spring::FIX_ONE);
    if pulse > 0 {
        let scale = metrics::for_screen(target.width, target.height).scale as i64;
        let expand = 1 + ((pulse * 3 * scale) >> 16) as i32;
        let halo = Rect::new(
            lay.orb.x - expand,
            lay.orb.y - expand,
            lay.orb.w + 2 * expand as u32,
            lay.orb.h + 2 * expand as u32,
        );
        let alpha = (20 + (pulse * 32 / spring::FIX_ONE) as u32) as u8;
        fill_circle_aa_alpha(target, halo, settings::token_color(Token::Accent), alpha);
    }
    let orb_scale = THINKING_SCALE.load(Ordering::Relaxed);
    let orb_w = ((lay.orb.w as i64 * orb_scale) >> 16).max(1) as u32;
    let orb_h = ((lay.orb.h as i64 * orb_scale) >> 16).max(1) as u32;
    let thinking_orb = Rect::new(
        lay.orb.x + (lay.orb.w as i32 - orb_w as i32) / 2,
        lay.orb.y + (lay.orb.h as i32 - orb_h as i32) / 2,
        orb_w,
        orb_h,
    );
    fill_circle_aa(target, thinking_orb, settings::token_color(Token::Accent));

    // Three contrast dots rotate INSIDE the orb. Reduced Motion leaves phase
    // zero static; the one-second provider deadline is unaffected.
    if a.thinking {
        draw_thinking_spinner(target, lay.orb, SPINNER_PHASE.load(Ordering::Relaxed));
    }

    // -- options menu (topmost within the home surface) -----------------
    if a.options_open {
        target.fill_rect(
            lay.options.x, lay.options.y, lay.options.w, lay.options.h,
            settings::token_color(Token::SurfaceRaised),
        );
        stroke_rect(target, lay.options, settings::token_color(Token::Border));
        for (i, row) in lay.option_rows.iter().enumerate() {
            text::draw_text(
                target, row.x + 8 * m.scale, row.y + 8 * m.scale,
                font_ui::BODY, Weight::Regular,
                settings::token_color(Token::TextPrimary), OPTION_LABELS[i],
            );
        }
    }
}

/// Leading spinner-dot center, derived from the same geometry as rendering.
/// Exposed so real-pixel tests inspect the production indicator rather than
/// guessing a second set of coordinates.
pub fn spinner_point(orb: Rect, phase: u64) -> (i32, i32) {
    const OFFSETS: [(i32, i32); 8] = [
        (0, -12), (9, -9), (12, 0), (9, 9),
        (0, 12), (-9, 9), (-12, 0), (-9, -9),
    ];
    let radius = (orb.w.min(orb.h) as i32 * 3 / 8).max(4);
    let (dx, dy) = OFFSETS[(phase % 8) as usize];
    (
        orb.x + orb.w as i32 / 2 + dx * radius / 12,
        orb.y + orb.h as i32 / 2 + dy * radius / 12,
    )
}

fn draw_thinking_spinner(target: &mut SurfaceMut, orb: Rect, phase: u64) {
    let dot_radius = (orb.w.min(orb.h) as i32 / 16).clamp(2, 4);
    for trail in 0..3u64 {
        let (x, y) = spinner_point(orb, phase + 8 - trail);
        fill_circle_aa(
            target,
            Rect::new(
                x - dot_radius,
                y - dot_radius,
                (2 * dot_radius + 1) as u32,
                (2 * dot_radius + 1) as u32,
            ),
            settings::token_color(Token::AccentContrast),
        );
    }
}

/// Blend two 0x00RRGGBB colors with integer 8-bit coverage. Keeping this
/// separate from the rasterizer also gives pixel tests the exact material
/// expectation without duplicating a rounding formula in the test harness.
fn blend_color(background: u32, color: u32, coverage: u8) -> u32 {
    if coverage == 0 {
        return background;
    }
    if coverage == u8::MAX {
        return color;
    }
    let alpha = coverage as u32;
    let inverse = 255 - alpha;
    let blend = |shift: u32| {
        let foreground = (color >> shift) & 0xff;
        let behind = (background >> shift) & 0xff;
        ((foreground * alpha + behind * inverse + 127) / 255) << shift
    };
    blend(16) | blend(8) | blend(0)
}

/// Expected interior color of the translucent prompt over a known background.
pub fn prompt_surface_color(background: u32) -> u32 {
    blend_color(background, settings::token_color(Token::Surface), PROMPT_ALPHA)
}

/// Blend one 0x00RRGGBB pixel with 8-bit coverage. Integer arithmetic keeps
/// the renderer deterministic and avoids saving FP state in kernel tasks.
fn blend_pixel(target: &mut SurfaceMut, x: i32, y: i32, color: u32, coverage: u8) {
    let Some(background) = target.get_pixel(x, y) else {
        return;
    };
    target.put_pixel(x, y, blend_color(background, color, coverage));
}

/// Anti-aliased circle with a one-pixel coverage ramp. Coordinates are
/// doubled so pixel centers and half-pixel edges stay in integer space.
fn fill_circle_aa(target: &mut SurfaceMut, bounds: Rect, color: u32) {
    fill_circle_aa_alpha(target, bounds, color, u8::MAX);
}

fn fill_circle_aa_alpha(target: &mut SurfaceMut, bounds: Rect, color: u32, alpha: u8) {
    let diameter = bounds.w.min(bounds.h) as i32;
    if diameter <= 1 {
        for row in 0..bounds.h as i32 {
            for col in 0..bounds.w as i32 {
                blend_pixel(target, bounds.x + col, bounds.y + row, color, alpha);
            }
        }
        return;
    }
    let inner = diameter - 1;
    let outer = diameter + 1;
    let inner_sq = inner * inner;
    let outer_sq = outer * outer;
    for row in 0..bounds.h as i32 {
        for col in 0..bounds.w as i32 {
            let dx = 2 * col - (bounds.w as i32 - 1);
            let dy = 2 * row - (bounds.h as i32 - 1);
            let distance_sq = dx * dx + dy * dy;
            let coverage = if distance_sq <= inner_sq {
                255
            } else if distance_sq >= outer_sq {
                0
            } else {
                (((outer_sq - distance_sq) * 255) / (outer_sq - inner_sq)) as u8
            };
            let coverage = ((coverage as u32 * alpha as u32 + 127) / 255) as u8;
            blend_pixel(target, bounds.x + col, bounds.y + row, color, coverage);
        }
    }
}

/// Coverage for a rounded rectangle, evaluated at the pixel center. The
/// signed distance uses doubled coordinates: -1/+1 are the half-pixel
/// inner/outer coverage thresholds around the geometric edge.
pub(super) fn rounded_coverage(rect: Rect, radius: i32, x: i32, y: i32) -> u8 {
    let px = 2 * (x - rect.x) + 1;
    let py = 2 * (y - rect.y) + 1;
    let half_w = rect.w as i32;
    let half_h = rect.h as i32;
    let radius = (2 * radius).min(half_w).min(half_h).max(0);
    let qx = (px - half_w).abs() - (half_w - radius);
    let qy = (py - half_h).abs() - (half_h - radius);
    let outside_x = qx.max(0) as u64;
    let outside_y = qy.max(0) as u64;
    let outside = isqrt(outside_x * outside_x + outside_y * outside_y) as i32;
    let inside = qx.max(qy).min(0);
    let distance = outside + inside - radius;
    if distance <= -1 {
        255
    } else if distance >= 1 {
        0
    } else {
        ((1 - distance) * 255 / 2) as u8
    }
}

/// Stroke only the ring between two rounded rectangles. Unlike filling the
/// outer rectangle first, this leaves the interior's underlying pixels intact
/// for a genuinely translucent material.
fn stroke_rounded_rect(
    target: &mut SurfaceMut,
    outer: Rect,
    inner: Rect,
    outer_radius: i32,
    inner_radius: i32,
    color: u32,
    alpha: u8,
) {
    for row in 0..outer.h as i32 {
        for col in 0..outer.w as i32 {
            let x = outer.x + col;
            let y = outer.y + row;
            let outer_coverage = rounded_coverage(outer, outer_radius, x, y) as u32;
            let inside_inner = x >= inner.x
                && y >= inner.y
                && x < inner.x + inner.w as i32
                && y < inner.y + inner.h as i32;
            let inner_coverage = if inside_inner {
                rounded_coverage(inner, inner_radius, x, y) as u32
            } else {
                0
            };
            let coverage = (outer_coverage * (255 - inner_coverage) + 127) / 255;
            let coverage = (coverage * alpha as u32 + 127) / 255;
            blend_pixel(target, x, y, color, coverage as u8);
        }
    }
}

/// Fill a rounded rectangle with coverage-blended edges. This primitive is
/// allocation-free and clips through SurfaceMut's bounds-checked writes.
pub(super) fn fill_rounded_rect(target: &mut SurfaceMut, rect: Rect, radius: i32, color: u32) {
    fill_rounded_rect_alpha(target, rect, radius, color, u8::MAX);
}

/// Rounded material with independent edge coverage and interior alpha.
pub(super) fn fill_rounded_rect_alpha(
    target: &mut SurfaceMut,
    rect: Rect,
    radius: i32,
    color: u32,
    alpha: u8,
) {
    for row in 0..rect.h as i32 {
        for col in 0..rect.w as i32 {
            let x = rect.x + col;
            let y = rect.y + row;
            let coverage = rounded_coverage(rect, radius, x, y);
            let coverage = ((coverage as u32 * alpha as u32 + 127) / 255) as u8;
            blend_pixel(target, x, y, color, coverage);
        }
    }
}

/// 1 px rectangle outline as four edge fills.
fn stroke_rect(target: &mut SurfaceMut, r: Rect, color: u32) {
    target.fill_rect(r.x, r.y, r.w, 1, color);
    target.fill_rect(r.x, r.y + r.h as i32 - 1, r.w, 1, color);
    target.fill_rect(r.x, r.y, 1, r.h, color);
    target.fill_rect(r.x + r.w as i32 - 1, r.y, 1, r.h, color);
}

/// Integer square root (floor), Newton's method — same reasoning as the
/// gesture engine's: kernel code stays off the FPU.
fn isqrt(n: u64) -> u64 {
    if n == 0 {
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
