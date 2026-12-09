//! Phase 3 Agent Panel: execution state projected onto Phase 2 primitives.
//!
//! The existing Agent prompt and Orb remain the only text-input and Orb
//! implementations. This module adds status, plan, track, and confirmation
//! presentation without introducing colors, type stops, or motion curves.
//! Rendering allocates nothing; state changes allocate only bounded Strings.

use super::agent_ui;
use super::app::UiEvent;
use super::compositor::Rect;
use super::font_ui::{self, Weight};
use super::metrics;
use super::settings;
use super::spring::{self, Fix, Spring, SpringState, FIX_ONE};
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use crate::agent::egress::{self, PayloadType};
use crate::agent::memory::procedural::Track;
use crate::agent::tools::registry::SideEffect;
use crate::spinlock::IrqSpinLock;
use alloc::string::String;

/// Exactly seven visible states; Executing carries its selected track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PanelState {
    Idle,
    Listening,
    Planning,
    Executing { track: Track },
    AwaitingConfirmation,
    Error,
    LocalOnly,
}

impl PanelState {
    pub const ALL: [PanelState; 7] = [
        PanelState::Idle,
        PanelState::Listening,
        PanelState::Planning,
        PanelState::Executing { track: Track::A },
        PanelState::AwaitingConfirmation,
        PanelState::Error,
        PanelState::LocalOnly,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            PanelState::Idle => "Idle",
            PanelState::Listening => "Listening",
            PanelState::Planning => "Planning",
            PanelState::Executing { .. } => "Executing",
            PanelState::AwaitingConfirmation => "Awaiting confirmation",
            PanelState::Error => "Error",
            PanelState::LocalOnly => "Local-only",
        }
    }

    const fn token(self) -> Token {
        match self {
            PanelState::Idle => Token::Success,
            PanelState::Listening | PanelState::Planning => Token::Accent,
            PanelState::Executing { .. } => Token::Info,
            PanelState::AwaitingConfirmation | PanelState::LocalOnly => Token::Warning,
            PanelState::Error => Token::Error,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackAvailability {
    Available,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PanelError {
    TrackBUnavailable,
    ConfirmationNotRequired,
    NoPendingConfirmation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelSnapshot {
    pub state: PanelState,
    pub plan_step: String,
    pub pending_track: Option<Track>,
    pub pending_side_effect: Option<SideEffect>,
}

struct Panel {
    state: PanelState,
    plan_step: String,
    pending_track: Option<Track>,
    pending_side_effect: Option<SideEffect>,
    dialog_motion: SpringState,
    dialog_at_ms: u64,
}

impl Panel {
    const fn new() -> Self {
        Self {
            state: PanelState::Idle,
            plan_step: String::new(),
            pending_track: None,
            pending_side_effect: None,
            dialog_motion: SpringState::new(0, 0, 0),
            dialog_at_ms: 0,
        }
    }

    fn snapshot(&self) -> PanelSnapshot {
        PanelSnapshot {
            state: self.state,
            plan_step: self.plan_step.clone(),
            pending_track: self.pending_track,
            pending_side_effect: self.pending_side_effect,
        }
    }

    fn clear_confirmation(&mut self) {
        self.pending_track = None;
        self.pending_side_effect = None;
        self.dialog_motion = SpringState::new(0, 0, 0);
    }
}

static PANEL: IrqSpinLock<Panel> = IrqSpinLock::new(Panel::new());

/// Shared render and hit-test geometry. All measurements derive from the
/// existing 8 pt metrics and Agent layout; none is a new visual token.
#[derive(Clone, Copy, Debug)]
pub struct PanelLayout {
    pub status: Rect,
    pub status_dot: Rect,
    pub state_card: Rect,
    pub dialog: Rect,
    pub confirm: Rect,
    pub decline: Rect,
}

pub fn layout(w: u32, h: u32, dialog_scale: Fix) -> PanelLayout {
    let m = metrics::for_screen(w, h);
    let agent = agent_ui::layout(w, h, false);
    let status = Rect::new(0, 0, w, m.suggest_h as u32);
    let dot = m.page_dot;
    let status_dot = Rect::new(m.margin, (m.suggest_h - dot) / 2, dot as u32, dot as u32);
    let card_bottom = agent.prompt.y - m.gap;
    let state_card = Rect::new(
        m.margin,
        m.conversation_top,
        (w as i32 - 2 * m.margin).max(0) as u32,
        (card_bottom - m.conversation_top).min(m.grid_cell_h).max(0) as u32,
    );

    let base_w = (w as i32 - 2 * m.margin).min(256 * m.scale).max(1) as u32;
    let base_h = (3 * m.option_row_h + 2 * m.gap).max(1) as u32;
    let scaled = dialog_scale.clamp(0, FIX_ONE);
    let dialog_w = ((base_w as i64 * scaled) >> 16).max(1) as u32;
    let dialog_h = ((base_h as i64 * scaled) >> 16).max(1) as u32;
    let dialog = Rect::new(
        (w as i32 - dialog_w as i32) / 2,
        (h as i32 - dialog_h as i32) / 2,
        dialog_w,
        dialog_h,
    );
    let button_h = ((m.option_row_h as i64 * scaled) >> 16).max(1) as u32;
    let gap = ((m.gap as i64 * scaled) >> 16).max(0) as i32;
    let button_w = dialog_w.saturating_sub(3 * gap as u32) / 2;
    let button_y = dialog.y + dialog.h as i32 - gap - button_h as i32;
    let confirm = Rect::new(dialog.x + gap, button_y, button_w, button_h);
    let decline = Rect::new(
        confirm.x + button_w as i32 + gap,
        button_y,
        button_w,
        button_h,
    );
    PanelLayout {
        status,
        status_dot,
        state_card,
        dialog,
        confirm,
        decline,
    }
}

pub const fn confirmation_spring() -> Spring {
    spring::SPRING_PRESS
}

pub fn reset() {
    *PANEL.lock() = Panel::new();
    changed();
}

pub fn snapshot() -> PanelSnapshot {
    PANEL.lock().snapshot()
}

pub fn intent_text() -> String {
    agent_ui::prompt_text()
}

pub fn track_availability(track: Track) -> TrackAvailability {
    if track == Track::B && egress::local_only() {
        TrackAvailability::Unavailable
    } else {
        TrackAvailability::Available
    }
}

/// Project a new execution state. Track B cannot enter Executing in
/// local-only mode; the visible fallback is LocalOnly, never a hidden retry.
pub fn show(state: PanelState, plan_step: &str) -> Result<(), PanelError> {
    if matches!(state, PanelState::Executing { track: Track::B })
        && track_availability(Track::B) == TrackAvailability::Unavailable
    {
        show(PanelState::LocalOnly, plan_step)?;
        return Err(PanelError::TrackBUnavailable);
    }
    {
        let mut panel = PANEL.lock();
        panel.state = state;
        panel.plan_step = String::from(plan_step);
        if state != PanelState::AwaitingConfirmation {
            panel.clear_confirmation();
        }
    }
    if matches!(state, PanelState::Listening | PanelState::Planning) {
        // Phase 2 Commit 4's real Orb pulse, including Reduced Motion policy.
        agent_ui::pulse_orb();
    }
    changed();
    Ok(())
}

/// Only External effects can open the modal. Its entrance starts at zero and
/// advances exclusively with SPRING_PRESS; no confirmation is implied yet.
pub fn request_confirmation(
    track: Track,
    side_effect: SideEffect,
    plan_step: &str,
    now_ms: u64,
) -> Result<(), PanelError> {
    if side_effect != SideEffect::External {
        return Err(PanelError::ConfirmationNotRequired);
    }
    {
        let mut panel = PANEL.lock();
        panel.state = PanelState::AwaitingConfirmation;
        panel.plan_step = String::from(plan_step);
        panel.pending_track = Some(track);
        panel.pending_side_effect = Some(side_effect);
        panel.dialog_motion = SpringState::new(0, FIX_ONE, 0);
        panel.dialog_at_ms = now_ms;
    }
    changed();
    Ok(())
}

pub fn advance_confirmation(now_ms: u64) -> Fix {
    let position = {
        let mut panel = PANEL.lock();
        if panel.state != PanelState::AwaitingConfirmation {
            return 0;
        }
        let elapsed = now_ms.saturating_sub(panel.dialog_at_ms);
        panel.dialog_at_ms = now_ms;
        let convertible = elapsed.min((i64::MAX / FIX_ONE) as u64) as Fix;
        let position = panel
            .dialog_motion
            .advance(spring::SPRING_PRESS, convertible * FIX_ONE / 1000);
        if spring::is_settled(position, FIX_ONE, panel.dialog_motion.velocity()) {
            panel.dialog_motion = SpringState::new(FIX_ONE, FIX_ONE, 0);
            FIX_ONE
        } else {
            position
        }
    };
    changed();
    position
}

pub fn confirmation_scale() -> Fix {
    PANEL.lock().dialog_motion.position()
}

fn pending_execution() -> Result<(Track, String), PanelError> {
    let panel = PANEL.lock();
    if panel.state != PanelState::AwaitingConfirmation {
        return Err(PanelError::NoPendingConfirmation);
    }
    Ok((
        panel
            .pending_track
            .ok_or(PanelError::NoPendingConfirmation)?,
        panel.plan_step.clone(),
    ))
}

pub fn confirm() -> Result<(), PanelError> {
    let (track, step) = pending_execution()?;
    show(PanelState::Executing { track }, &step)
}

pub fn decline() -> Result<(), PanelError> {
    pending_execution()?;
    show(PanelState::Idle, "")
}

/// Modal taps act only on the two real decisions. Every other event is
/// consumed while the sheet is open; otherwise the Phase 2 prompt owns input.
pub fn handle_event(event: UiEvent) -> bool {
    if snapshot().state == PanelState::AwaitingConfirmation {
        if let UiEvent::Tap { x, y } = event {
            if let Some((w, h)) = super::compositor::screen_dims() {
                let lay = layout(w, h, confirmation_scale());
                if lay.confirm.contains(x, y) {
                    let _ = confirm();
                } else if lay.decline.contains(x, y) {
                    let _ = decline();
                }
            }
        }
        return true;
    }
    agent_ui::handle_event(event)
}

fn changed() {
    super::home::mark_dirty();
    if let Some((w, h)) = super::compositor::screen_dims() {
        super::compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}

fn detail(snapshot: &PanelSnapshot) -> &'static str {
    match snapshot.state {
        PanelState::Idle => "Ready for an intent",
        PanelState::Listening => "Listening for an intent",
        PanelState::Planning => "Building a plan",
        PanelState::Executing { track: Track::A } => "Track A running",
        PanelState::Executing { track: Track::B } => "Track B running",
        PanelState::AwaitingConfirmation => "External side effect",
        PanelState::Error => "Agent error",
        PanelState::LocalOnly => "Track B unavailable",
    }
}

/// Draw into any Phase 2 surface. The caller owns background clearing.
pub fn render(target: &mut SurfaceMut) {
    let snapshot = snapshot();
    let lay = layout(target.width, target.height, confirmation_scale());
    let indicator = egress::indicator();
    let m = metrics::for_screen(target.width, target.height);

    target.fill_rect(
        lay.status.x,
        lay.status.y,
        lay.status.w,
        lay.status.h,
        settings::token_color(Token::BgElevated),
    );
    let status_color = if indicator.active {
        Token::Accent
    } else {
        Token::Border
    };
    agent_ui::fill_rounded_rect(
        target,
        lay.status_dot,
        m.page_dot / 2,
        settings::token_color(status_color),
    );
    let mut x = lay.status_dot.x + lay.status_dot.w as i32 + m.gap;
    let y = (m.suggest_h - font_ui::TAB_LABEL.height() as i32) / 2;
    x += text::draw_text(
        target,
        x,
        y,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextSecondary),
        "Agent <-> HQ: ",
    ) as i32;
    let metadata = match indicator.payload_type {
        Some(PayloadType::StructuredIntent) => "structured-intent",
        Some(PayloadType::ScreenVision) => "screen-vision",
        Some(PayloadType::CrossDeviceResource) => "cross-device-resource",
        None => "idle",
    };
    text::draw_text(
        target,
        x,
        y,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextSecondary),
        if indicator.active { metadata } else { "idle" },
    );

    target.fill_rect(
        lay.state_card.x,
        lay.state_card.y,
        lay.state_card.w,
        lay.state_card.h,
        settings::token_color(Token::Surface),
    );
    text::draw_text(
        target,
        lay.state_card.x + m.gap,
        lay.state_card.y + m.gap / 2,
        font_ui::BODY,
        Weight::Medium,
        settings::token_color(snapshot.state.token()),
        snapshot.state.label(),
    );
    text::draw_text(
        target,
        lay.state_card.x + m.gap,
        lay.state_card.y + m.gap / 2 + font_ui::BODY.line_height() as i32,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextSecondary),
        detail(&snapshot),
    );
    if matches!(snapshot.state, PanelState::Executing { .. }) && !snapshot.plan_step.is_empty() {
        text::draw_text(
            target,
            lay.state_card.x + m.gap,
            lay.state_card.y + lay.state_card.h as i32 - font_ui::TAB_LABEL.height() as i32,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            &snapshot.plan_step,
        );
    }

    // Real Phase 2 input and Orb, including the existing listening spinner.
    agent_ui::render_prompt(target);
    agent_ui::render_chrome(target);
    if snapshot.state == PanelState::AwaitingConfirmation {
        render_confirmation(target, lay, m.scale);
    }
}

fn render_confirmation(target: &mut SurfaceMut, lay: PanelLayout, scale: i32) {
    if confirmation_scale() <= 0 {
        return;
    }
    agent_ui::fill_rounded_rect(
        target,
        lay.dialog,
        super::press::corner_radius_panel(lay.dialog.h) as i32,
        settings::token_color(Token::SurfaceRaised),
    );
    if confirmation_scale() < FIX_ONE / 2 {
        return;
    }
    text::draw_text(
        target,
        lay.dialog.x + 8 * scale,
        lay.dialog.y + 8 * scale,
        font_ui::BODY,
        Weight::Medium,
        settings::token_color(Token::Warning),
        "Allow external effect?",
    );
    for (rect, label) in [(&lay.decline, "Decline"), (&lay.confirm, "Confirm")] {
        target.fill_rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            settings::token_color(Token::Surface),
        );
        text::draw_text(
            target,
            rect.x + 4 * scale,
            rect.y + 4 * scale,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            label,
        );
    }
}
