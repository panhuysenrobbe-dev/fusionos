//! Phase 3 egress permission controls on Phase 2 UI primitives.
//!
//! No permission, mode, kill-switch, request, or abort state is stored here.
//! Every action calls Commit 0 and every snapshot reads it back. Track B uses
//! its existing asynchronous lifecycle; visible results use Commit 7's panel.

use super::agent_panel::{self, PanelState, TrackAvailability};
use super::app::UiEvent;
use super::compositor::Rect;
use super::font_ui::{self, Weight};
use super::metrics;
use super::settings;
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use crate::agent::egress::{self, MemoryGates, MemoryLayer, RequestId};
use crate::agent::execution::track_b::{self, ScreenAction, TrackBError, TrackBPoll, TrackBStart};
use crate::agent::memory::procedural::Track;
use alloc::format;
use alloc::string::String;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionsSnapshot {
    pub gates: MemoryGates,
    pub local_only: bool,
    pub kill_switch: bool,
    pub panel_state: PanelState,
    pub visible_detail: String,
    pub track_b: TrackAvailability,
}

#[derive(Clone, Copy, Debug)]
pub struct PermissionsLayout {
    pub layers: [Rect; 6],
    pub local_only: Rect,
    pub kill_switch: Rect,
    pub status: Rect,
}

pub fn layout(w: u32, h: u32) -> PermissionsLayout {
    let m = metrics::for_screen(w, h);
    let width = (w as i32 - 2 * m.margin).max(1) as u32;
    let row_h = m.option_row_h.max(m.suggest_h) as u32;
    let layers = core::array::from_fn(|index| {
        Rect::new(
            m.margin,
            5 * m.gap + index as i32 * (row_h as i32 + m.gap),
            width,
            row_h,
        )
    });
    let button_y = layers[5].y + row_h as i32 + 2 * m.gap;
    let half = width.saturating_sub(m.gap as u32) / 2;
    let local_only = Rect::new(m.margin, button_y, half, row_h);
    let kill_switch = Rect::new(local_only.x + half as i32 + m.gap, button_y, half, row_h);
    let status = Rect::new(
        m.margin,
        button_y + row_h as i32 + m.gap,
        width,
        (h as i32 - m.margin - button_y - row_h as i32 - m.gap).max(0) as u32,
    );
    PermissionsLayout {
        layers,
        local_only,
        kill_switch,
        status,
    }
}

pub fn snapshot() -> PermissionsSnapshot {
    let panel = agent_panel::snapshot();
    PermissionsSnapshot {
        gates: egress::memory_gates(),
        local_only: egress::local_only(),
        kill_switch: egress::kill_switch_engaged(),
        panel_state: panel.state,
        visible_detail: panel.plan_step,
        track_b: agent_panel::track_availability(Track::B),
    }
}

/// Apply one layer switch immediately. A real disable uses Commit 0's request
/// record and ModeChanged abort, then projects the abort through Commit 7.
pub fn set_layer(
    layer: MemoryLayer,
    enabled: bool,
    now_ms: u64,
) -> Result<Option<RequestId>, agent_panel::PanelError> {
    let aborted = egress::set_memory_gate_at(layer, enabled, now_ms);
    if aborted.is_some() {
        agent_panel::show(
            PanelState::Error,
            &format!("Aborted: {} permission disabled", layer.wire_name()),
        )?;
    }
    changed();
    Ok(aborted)
}

pub fn toggle_layer(
    layer: MemoryLayer,
    now_ms: u64,
) -> Result<Option<RequestId>, agent_panel::PanelError> {
    set_layer(layer, !egress::memory_gate(layer), now_ms)
}

/// Local-only is the canonical Track B refusal mode. The existing transition
/// aborts in-flight work synchronously; LocalOnly remains the visible state.
pub fn set_local_only(
    enabled: bool,
    now_ms: u64,
) -> Result<Option<RequestId>, agent_panel::PanelError> {
    let aborted = egress::set_local_only(enabled, now_ms);
    if enabled {
        let detail = if aborted.is_some() {
            "Local-only: Track B disabled; in-flight task aborted"
        } else {
            "Local-only: Track B disabled"
        };
        agent_panel::show(PanelState::LocalOnly, detail)?;
    } else if egress::kill_switch_engaged() {
        agent_panel::show(
            PanelState::Error,
            "Online mode selected; kill switch still engaged",
        )?;
    } else {
        agent_panel::show(PanelState::Idle, "Online mode: Track B available")?;
    }
    changed();
    Ok(aborted)
}

/// The button is deliberately engage-only. Rearming remains an explicit
/// Commit 0 operation and can never be triggered by an accidental second tap.
pub fn press_kill_switch(now_ms: u64) -> Result<Option<RequestId>, agent_panel::PanelError> {
    let aborted = egress::engage_kill_switch(now_ms);
    let detail = if aborted.is_some() {
        "Kill switch engaged; in-flight task aborted"
    } else {
        "Kill switch engaged; no in-flight task"
    };
    agent_panel::show(PanelState::Error, detail)?;
    changed();
    Ok(aborted)
}

/// Start the real Track B path and keep its visible projection in Commit 7.
pub fn start_track_b(
    task_id: &str,
    action: &ScreenAction,
    now_ms: u64,
) -> Result<TrackBStart, TrackBError> {
    match track_b::start(task_id, action, now_ms) {
        Ok(start) => {
            if agent_panel::show(PanelState::Executing { track: Track::B }, task_id).is_err() {
                return Err(TrackBError::LocalOnlyRefused);
            }
            Ok(start)
        }
        Err(error) => {
            let state = if error == TrackBError::LocalOnlyRefused {
                PanelState::LocalOnly
            } else {
                PanelState::Error
            };
            let _ = agent_panel::show(state, "Track B unavailable; no hidden retry");
            Err(error)
        }
    }
}

/// Poll the same Track B active step. Abort observation clears that step in
/// Track B itself; this wrapper only updates the existing visible panel.
pub fn poll_track_b(task_id: &str, now_ms: u64) -> Result<TrackBPoll, TrackBError> {
    match track_b::poll(task_id, now_ms) {
        Ok(TrackBPoll::Completed) => {
            let _ = agent_panel::show(PanelState::Idle, "Track B completed");
            Ok(TrackBPoll::Completed)
        }
        Ok(in_flight) => Ok(in_flight),
        Err(error) => {
            let local_only = egress::local_only();
            let detail = if local_only {
                "Local-only: Track B disabled; in-flight task aborted"
            } else if error == TrackBError::RequestAborted {
                "Track B aborted by egress permission change"
            } else {
                "Track B stopped"
            };
            let _ = agent_panel::show(
                if local_only {
                    PanelState::LocalOnly
                } else {
                    PanelState::Error
                },
                detail,
            );
            Err(error)
        }
    }
}

pub fn handle_event(event: UiEvent, now_ms: u64) -> bool {
    let UiEvent::Tap { x, y } = event else {
        return false;
    };
    let Some((w, h)) = super::compositor::screen_dims() else {
        return false;
    };
    let lay = layout(w, h);
    for (index, layer) in MemoryLayer::ALL.iter().copied().enumerate() {
        if lay.layers[index].contains(x, y) {
            let _ = toggle_layer(layer, now_ms);
            return true;
        }
    }
    if lay.local_only.contains(x, y) {
        let _ = set_local_only(!egress::local_only(), now_ms);
        return true;
    }
    if lay.kill_switch.contains(x, y) {
        let _ = press_kill_switch(now_ms);
        return true;
    }
    false
}

pub fn render(target: &mut SurfaceMut) {
    let snapshot = snapshot();
    let lay = layout(target.width, target.height);
    let m = metrics::for_screen(target.width, target.height);
    text::draw_text(
        target,
        m.margin,
        m.gap,
        font_ui::DISPLAY,
        Weight::Medium,
        settings::token_color(Token::TextPrimary),
        "Egress permissions",
    );
    for (index, layer) in MemoryLayer::ALL.iter().copied().enumerate() {
        let enabled = snapshot.gates.get(layer);
        control(
            target,
            lay.layers[index],
            &format!(
                "{}: {}",
                layer.wire_name(),
                if enabled { "on" } else { "off" }
            ),
            enabled,
        );
    }
    control(
        target,
        lay.local_only,
        if snapshot.local_only {
            "Local-only on"
        } else {
            "Local-only off"
        },
        snapshot.local_only,
    );
    control(
        target,
        lay.kill_switch,
        if snapshot.kill_switch {
            "Kill engaged"
        } else {
            "Kill switch"
        },
        snapshot.kill_switch,
    );
    target.fill_rect(
        lay.status.x,
        lay.status.y,
        lay.status.w,
        lay.status.h,
        settings::token_color(Token::BgElevated),
    );
    let track_b = if snapshot.track_b == TrackAvailability::Available {
        "Track B available"
    } else {
        "Track B disabled"
    };
    text::draw_text(
        target,
        lay.status.x + m.gap / 2,
        lay.status.y + m.gap / 2,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        &format!(
            "{} | {} | {}",
            snapshot.panel_state.label(),
            track_b,
            snapshot.visible_detail
        ),
    );
}

fn control(target: &mut SurfaceMut, rect: Rect, label: &str, active: bool) {
    let m = metrics::for_screen(target.width, target.height);
    target.fill_rect(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        settings::token_color(if active {
            Token::Accent
        } else {
            Token::Surface
        }),
    );
    text::draw_text(
        target,
        rect.x + m.gap / 2,
        rect.y + m.gap / 2,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(if active {
            Token::AccentContrast
        } else {
            Token::TextSecondary
        }),
        label,
    );
}

fn changed() {
    super::home::mark_dirty();
    if let Some((w, h)) = super::compositor::screen_dims() {
        super::compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}
