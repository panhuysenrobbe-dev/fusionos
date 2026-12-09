//! Local consent modal for Sensitive Conversation writes.
//!
//! The pending entry lives here, not in the canonical log. Keep, Don't keep,
//! and the 30-second timeout all resolve through the same memory write path.

use super::app::UiEvent;
use super::compositor::Rect;
use super::font_ui::{self, Weight};
use super::metrics;
use super::settings;
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use crate::agent::memory::conversation::{
    self, ConversationEntry, ConversationError, Sensitivity, CONSENT_TIMEOUT_MS,
};
use crate::spinlock::IrqSpinLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsentDecision {
    Keep,
    DontKeep,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConsentResolution {
    pub id: u64,
    pub persist: bool,
    pub timed_out: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsentSnapshot {
    pub entry: ConversationEntry,
    pub requested_at_ms: u64,
    pub elapsed_ms: u64,
    pub remaining_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsentError {
    AlreadyPending,
    NotSensitive,
    NoPending,
    Write(ConversationError),
}

#[derive(Clone, Debug)]
struct PendingConsent {
    entry: ConversationEntry,
    requested_at_ms: u64,
}

static PENDING: IrqSpinLock<Option<PendingConsent>> = IrqSpinLock::new(None);

#[derive(Clone, Copy, Debug)]
pub struct ConsentLayout {
    pub dialog: Rect,
    pub dont_keep: Rect,
    pub keep: Rect,
}

pub fn layout(w: u32, h: u32) -> ConsentLayout {
    let m = metrics::for_screen(w, h);
    let dialog = Rect::new(
        m.margin,
        (h as i32 - 4 * m.option_row_h - 3 * m.gap) / 2,
        (w as i32 - 2 * m.margin).max(0) as u32,
        (4 * m.option_row_h + 3 * m.gap) as u32,
    );
    let button_w = dialog.w.saturating_sub(3 * m.gap as u32) / 2;
    let button_y = dialog.y + dialog.h as i32 - m.gap - m.option_row_h;
    let dont_keep = Rect::new(dialog.x + m.gap, button_y, button_w, m.option_row_h as u32);
    let keep = Rect::new(
        dont_keep.x + button_w as i32 + m.gap,
        button_y,
        button_w,
        m.option_row_h as u32,
    );
    ConsentLayout {
        dialog,
        dont_keep,
        keep,
    }
}

/// Hold a Sensitive write locally. No Conversation insertion occurs here.
pub(crate) fn request(entry: ConversationEntry, now_ms: u64) -> Result<(), ConsentError> {
    if entry.sensitivity != Sensitivity::Sensitive {
        return Err(ConsentError::NotSensitive);
    }
    let mut pending = PENDING.lock();
    if pending.is_some() {
        return Err(ConsentError::AlreadyPending);
    }
    *pending = Some(PendingConsent {
        entry,
        requested_at_ms: now_ms,
    });
    changed();
    Ok(())
}

pub(crate) fn reset() {
    *PENDING.lock() = None;
    changed();
}

pub fn is_pending() -> bool {
    PENDING.lock().is_some()
}

pub fn snapshot(now_ms: u64) -> Option<ConsentSnapshot> {
    PENDING.lock().as_ref().map(|pending| ConsentSnapshot {
        entry: pending.entry.clone(),
        requested_at_ms: pending.requested_at_ms,
        elapsed_ms: now_ms.saturating_sub(pending.requested_at_ms),
        remaining_ms: CONSENT_TIMEOUT_MS
            .saturating_sub(now_ms.saturating_sub(pending.requested_at_ms)),
    })
}

/// Resolve an explicit answer. An answer at or after the deadline cannot override
/// the safer timeout default, even if the delayed answer is Keep.
pub fn respond(decision: ConsentDecision, now_ms: u64) -> Result<ConsentResolution, ConsentError> {
    let pending = PENDING.lock().take().ok_or(ConsentError::NoPending)?;
    let timed_out = now_ms.saturating_sub(pending.requested_at_ms) >= CONSENT_TIMEOUT_MS;
    let persist = !timed_out && decision == ConsentDecision::Keep;
    resolve(pending, persist, timed_out)
}

/// Poll the modal without sleeping. At exactly 30 seconds the default applies.
pub fn poll(now_ms: u64) -> Result<Option<ConsentResolution>, ConsentError> {
    let expired = PENDING.lock().as_ref().is_some_and(|pending| {
        now_ms.saturating_sub(pending.requested_at_ms) >= CONSENT_TIMEOUT_MS
    });
    if !expired {
        return Ok(None);
    }
    respond(ConsentDecision::DontKeep, now_ms).map(Some)
}

fn resolve(
    pending: PendingConsent,
    persist: bool,
    timed_out: bool,
) -> Result<ConsentResolution, ConsentError> {
    let id = pending.entry.id;
    conversation::resolve_consent(pending.entry, persist).map_err(ConsentError::Write)?;
    changed();
    Ok(ConsentResolution {
        id,
        persist,
        timed_out,
    })
}

pub fn handle_event(event: UiEvent, now_ms: u64) -> bool {
    let UiEvent::Tap { x, y } = event else {
        return false;
    };
    let Some((w, h)) = super::compositor::screen_dims() else {
        return false;
    };
    if !is_pending() {
        return false;
    }
    let lay = layout(w, h);
    if lay.keep.contains(x, y) {
        let _ = respond(ConsentDecision::Keep, now_ms);
        true
    } else if lay.dont_keep.contains(x, y) {
        let _ = respond(ConsentDecision::DontKeep, now_ms);
        true
    } else {
        // The modal blocks every other tap while a write is pending.
        true
    }
}

pub fn render(target: &mut SurfaceMut) {
    let Some(pending) = snapshot(0) else {
        return;
    };
    let lay = layout(target.width, target.height);
    let m = metrics::for_screen(target.width, target.height);
    target.fill_rect(
        lay.dialog.x,
        lay.dialog.y,
        lay.dialog.w,
        lay.dialog.h,
        settings::token_color(Token::SurfaceRaised),
    );
    text::draw_text(
        target,
        lay.dialog.x + m.gap,
        lay.dialog.y + m.gap / 2,
        font_ui::BODY,
        Weight::Medium,
        settings::token_color(Token::Warning),
        "Sensitive conversation — keep after this session?",
    );
    text::draw_text(
        target,
        lay.dialog.x + m.gap,
        lay.dialog.y + m.gap / 2 + font_ui::BODY.line_height() as i32,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        &pending.entry.text,
    );
    text::draw_text(
        target,
        lay.dialog.x + m.gap,
        lay.dialog.y + m.gap / 2 + 2 * font_ui::BODY.line_height() as i32,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextSecondary),
        "No answer in 30 s: session only",
    );
    for (rect, label) in [(&lay.dont_keep, "Don't keep"), (&lay.keep, "Keep")] {
        target.fill_rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            settings::token_color(Token::Surface),
        );
        text::draw_text(
            target,
            rect.x + m.gap / 2,
            rect.y + m.gap,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            label,
        );
    }
}

fn changed() {
    super::home::mark_dirty();
    if let Some((w, h)) = super::compositor::screen_dims() {
        super::compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}
