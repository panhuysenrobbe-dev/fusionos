//! Two-track selection, explicit A-to-B escalation, and Procedural learning.
//!
//! Track A is the default. A live, unexpired `(intent, app)` preference wins
//! before any tool runs; in particular, a B preference never automatically
//! becomes A. Only an explicit tool_unavailable, tool_error, or tool refusal
//! escalates A to B. Track B has no silent retry path.

use super::track_a::{self, ToolCall};
use super::track_b::{self, ScreenAction, TrackBError, TrackBPoll};
use crate::agent::egress::{self, MemoryLayer};
use crate::agent::memory::procedural::{self, Track};
use crate::agent::tools::registry::{Confirmation, ToolError, ToolOutput};
use crate::spinlock::IrqSpinLock;
use alloc::format;
use alloc::string::String;

pub const PREFERENCE_DECAY_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
const REINFORCED_CONFIDENCE_MILLI: u16 = 800;
const FAILED_CONFIDENCE_MILLI: u16 = 400;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisibleState {
    Running,
    Completed,
    AwaitingConfirmation,
    Refused,
    Aborted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionReport {
    pub task_id: String,
    pub track: Track,
    pub state: VisibleState,
    pub message: String,
}

/// A success preserves the registry output. The separately retained report is
/// the visible task state and intentionally contains no screen or tool payload.
pub struct ExecutionResult {
    pub report: ExecutionReport,
    pub output: Option<ToolOutput>,
}

static LAST_VISIBLE_STATE: IrqSpinLock<Option<ExecutionReport>> = IrqSpinLock::new(None);

pub fn execute(
    task_id: &str,
    intent: &str,
    app: &str,
    call: ToolCall<'_>,
    confirmation: Confirmation,
    screen_action: &ScreenAction,
    now_ms: u64,
) -> ExecutionResult {
    let tool_id = call.tool_id;
    if preferred_track(intent, app, now_ms) == Some(Track::B) {
        return start_b(task_id, intent, app, screen_action, now_ms, "procedural preference");
    }

    match track_a::execute(task_id, call, confirmation) {
        Ok(output) => {
            record_outcome(intent, app, Track::A, REINFORCED_CONFIDENCE_MILLI, now_ms, true);
            finish(
                ExecutionReport {
                    task_id: String::from(task_id),
                    track: Track::A,
                    state: VisibleState::Completed,
                    message: format!("tool_call {} completed", tool_id),
                },
                Some(output),
            )
        }
        Err(error) => {
            let Some(reason) = escalation_reason(error) else {
                record_outcome(intent, app, Track::A, FAILED_CONFIDENCE_MILLI, now_ms, false);
                let state = if error == ToolError::ConfirmationRequired {
                    VisibleState::AwaitingConfirmation
                } else {
                    VisibleState::Aborted
                };
                return finish(
                    ExecutionReport {
                        task_id: String::from(task_id),
                        track: Track::A,
                        state,
                        message: format!("tool_call {}: {}", tool_id, error.as_str()),
                    },
                    None,
                );
            };

            // Escalation itself reinforces B for the exact pair. A later run
            // starts on B without first repeating the known failing tool.
            record_outcome(intent, app, Track::B, REINFORCED_CONFIDENCE_MILLI, now_ms, true);
            start_b(task_id, intent, app, screen_action, now_ms, reason)
        }
    }
}

pub fn poll(task_id: &str, intent: &str, app: &str, now_ms: u64) -> ExecutionResult {
    match track_b::poll(task_id, now_ms) {
        Ok(TrackBPoll::InFlight { remaining_ms }) => finish(
            ExecutionReport {
                task_id: String::from(task_id),
                track: Track::B,
                state: VisibleState::Running,
                message: format!("screen_action in flight; {} ms remaining", remaining_ms),
            },
            None,
        ),
        Ok(TrackBPoll::Completed) => {
            record_outcome(intent, app, Track::B, REINFORCED_CONFIDENCE_MILLI, now_ms, true);
            finish(
                ExecutionReport {
                    task_id: String::from(task_id),
                    track: Track::B,
                    state: VisibleState::Completed,
                    message: String::from("screen_action completed"),
                },
                None,
            )
        }
        Err(error) => {
            record_outcome(intent, app, Track::B, FAILED_CONFIDENCE_MILLI, now_ms, false);
            finish(
                ExecutionReport {
                    task_id: String::from(task_id),
                    track: Track::B,
                    state: VisibleState::Aborted,
                    message: format!("screen_action aborted: {}", error.as_str()),
                },
                None,
            )
        }
    }
}

fn start_b(
    task_id: &str,
    intent: &str,
    app: &str,
    action: &ScreenAction,
    now_ms: u64,
    reason: &str,
) -> ExecutionResult {
    match track_b::start(task_id, action, now_ms) {
        Ok(started) => finish(
            ExecutionReport {
                task_id: String::from(task_id),
                track: Track::B,
                state: VisibleState::Running,
                message: format!(
                    "screen_action started after {}; request={} bytes={}",
                    reason,
                    started.request_id.get(),
                    started.screen_bytes
                ),
            },
            None,
        ),
        Err(error) => {
            if error != TrackBError::LocalOnlyRefused {
                record_outcome(intent, app, Track::B, FAILED_CONFIDENCE_MILLI, now_ms, false);
            }
            let state = if error == TrackBError::LocalOnlyRefused {
                VisibleState::Refused
            } else {
                VisibleState::Aborted
            };
            finish(
                ExecutionReport {
                    task_id: String::from(task_id),
                    track: Track::B,
                    state,
                    message: format!(
                        "screen_action refused after {}: {}",
                        reason,
                        error.as_str()
                    ),
                },
                None,
            )
        }
    }
}

/// Return a preference only inside its 30-day reinforcement window. Expiry is
/// evaluated from the stored timestamp and this caller-supplied simulated time.
pub fn preferred_track(intent: &str, app: &str, now_ms: u64) -> Option<Track> {
    let preference = procedural::preference(intent, app)?;
    if now_ms.saturating_sub(preference.learned_at_ms) >= PREFERENCE_DECAY_MS {
        None
    } else {
        Some(preference.track)
    }
}

fn escalation_reason(error: ToolError) -> Option<&'static str> {
    match error {
        ToolError::ToolUnavailable => Some("tool_unavailable"),
        ToolError::Refused => Some("refusal naming the tool"),
        ToolError::UnknownTool | ToolError::InvalidArguments | ToolError::ExecutionFailed => {
            Some("tool_error")
        }
        // A declared future tool must fail clearly, never escalate into an
        // unrelated screen-action track or trigger a capture side effect.
        ToolError::ConfirmationRequired | ToolError::NotImplemented => None,
    }
}

fn record_outcome(
    intent: &str,
    app: &str,
    track: Track,
    confidence_milli: u16,
    now_ms: u64,
    reinforce: bool,
) {
    if !egress::memory_gate(MemoryLayer::Procedural) {
        return;
    }
    // A failure records the selected track without refreshing its reinforcement
    // timestamp. Thus even repeated failures cannot postpone the 30-day decay.
    let learned_at_ms = if reinforce {
        now_ms
    } else {
        procedural::preference(intent, app)
            .map(|preference| preference.learned_at_ms)
            .unwrap_or(now_ms)
    };
    let _ = procedural::learn_track_preference(
        intent,
        app,
        track,
        confidence_milli,
        learned_at_ms,
    );
}

fn finish(report: ExecutionReport, output: Option<ToolOutput>) -> ExecutionResult {
    *LAST_VISIBLE_STATE.lock() = Some(report.clone());
    ExecutionResult { report, output }
}

pub fn last_visible_state() -> Option<ExecutionReport> {
    LAST_VISIBLE_STATE.lock().clone()
}

/// Reset execution instrumentation, not Procedural memory. Learned preferences
/// survive by design and remain subject to the caller-supplied decay clock.
pub fn reset() {
    track_a::reset();
    track_b::reset();
    *LAST_VISIBLE_STATE.lock() = None;
}
