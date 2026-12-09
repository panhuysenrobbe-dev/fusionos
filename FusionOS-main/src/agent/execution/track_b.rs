//! Asynchronous Track B screen execution through semantic text and input.
//!
//! The screen payload is Commit 2's structured scene text, never pixels. Its
//! byte count alone enters the existing egress indicator. A caller-supplied
//! clock drives both the mock request and the three-second step deadline;
//! there is no wall-clock read, sleeper, OCR, image model, or local inference.

use crate::agent::egress::{self, RequestId, RequestStatus};
use crate::agent::perception::screen_capture::{self, SceneNode};
use crate::agent::wire::mock_server;
use crate::spinlock::IrqSpinLock;
use crate::ui::{compositor::Rect, input};
use alloc::string::String;
use core::sync::atomic::{AtomicUsize, Ordering};

pub const STEP_TIMEOUT_MS: u64 = 3_000;
const POINTER_ID: u64 = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenActionKind {
    Tap,
    Swipe,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScreenAction {
    kind: ScreenActionKind,
    target_label: String,
}

impl ScreenAction {
    pub fn tap(target_label: &str) -> Self {
        Self {
            kind: ScreenActionKind::Tap,
            target_label: String::from(target_label),
        }
    }

    pub fn swipe() -> Self {
        Self {
            kind: ScreenActionKind::Swipe,
            target_label: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackBError {
    LocalOnlyRefused,
    Busy,
    SceneUnavailable,
    TargetUnavailable,
    EgressRefused,
    NoActiveStep,
    StepTimeout,
    RequestAborted,
    SyntheticInputFailed,
}

impl TrackBError {
    pub const fn as_str(self) -> &'static str {
        match self {
            TrackBError::LocalOnlyRefused => "local_only_track_b_refused",
            TrackBError::Busy => "track_b_step_in_progress",
            TrackBError::SceneUnavailable => "screen_scene_unavailable",
            TrackBError::TargetUnavailable => "screen_target_unavailable",
            TrackBError::EgressRefused => "track_b_egress_refused",
            TrackBError::NoActiveStep => "no_active_track_b_step",
            TrackBError::StepTimeout => "track_b_step_timeout",
            TrackBError::RequestAborted => "track_b_request_aborted",
            TrackBError::SyntheticInputFailed => "synthetic_pointer_failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackBStart {
    pub request_id: RequestId,
    pub screen_bytes: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackBPoll {
    InFlight { remaining_ms: u64 },
    Completed,
}

struct ActiveStep {
    task_id: String,
    request_id: RequestId,
    deadline_ms: u64,
    action: ScreenAction,
    target: Option<Rect>,
    screen: Rect,
}

static ACTIVE: IrqSpinLock<Option<ActiveStep>> = IrqSpinLock::new(None);
static LAST_STRUCTURED_TEXT: IrqSpinLock<String> = IrqSpinLock::new(String::new());
static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
static SYNTHETIC_EVENTS: AtomicUsize = AtomicUsize::new(0);

/// Begin one screen step. Local-only refusal precedes capture and accounting,
/// so a refused Track B cannot increment the execution counter or emit input.
pub fn start(
    task_id: &str,
    action: &ScreenAction,
    now_ms: u64,
) -> Result<TrackBStart, TrackBError> {
    if egress::local_only() {
        return Err(TrackBError::LocalOnlyRefused);
    }
    if ACTIVE.lock().is_some() {
        return Err(TrackBError::Busy);
    }
    ATTEMPTS.fetch_add(1, Ordering::Relaxed);

    let scene = screen_capture::capture().ok_or(TrackBError::SceneUnavailable)?;
    let structured_text = scene.structured_text();
    let screen = scene.bounds;
    let target = match action.kind {
        ScreenActionKind::Tap => Some(
            find_target(&scene, &action.target_label)
                .ok_or(TrackBError::TargetUnavailable)?,
        ),
        ScreenActionKind::Swipe => None,
    };
    let request_id = mock_server::start_track_b(
        task_id,
        structured_text.len(),
        now_ms,
        STEP_TIMEOUT_MS,
    )
    .map_err(|_| TrackBError::EgressRefused)?;

    *LAST_STRUCTURED_TEXT.lock() = structured_text;
    *ACTIVE.lock() = Some(ActiveStep {
        task_id: String::from(task_id),
        request_id,
        deadline_ms: now_ms.saturating_add(STEP_TIMEOUT_MS),
        action: action.clone(),
        target,
        screen,
    });
    Ok(TrackBStart {
        request_id,
        screen_bytes: LAST_STRUCTURED_TEXT.lock().len(),
    })
}

/// Poll the existing mock lifecycle. Input is applied only after the mock
/// request completes; a timeout or abort therefore cannot emit a late pointer.
pub fn poll(task_id: &str, now_ms: u64) -> Result<TrackBPoll, TrackBError> {
    let (request_id, deadline_ms) = {
        let active = ACTIVE.lock();
        let Some(step) = active.as_ref() else {
            return Err(TrackBError::NoActiveStep);
        };
        if step.task_id != task_id {
            return Err(TrackBError::NoActiveStep);
        }
        (step.request_id, step.deadline_ms)
    };

    if now_ms > deadline_ms {
        // Reuse the synchronous kill-switch abort rather than leaving an
        // orphaned request or adding a second request-lifecycle mechanism.
        egress::engage_kill_switch(now_ms);
        *ACTIVE.lock() = None;
        return Err(TrackBError::StepTimeout);
    }

    match mock_server::poll_mock_request(request_id, now_ms) {
        Ok(RequestStatus::InFlight { remaining_ms }) => {
            Ok(TrackBPoll::InFlight { remaining_ms })
        }
        Ok(RequestStatus::Completed { .. }) => {
            let result = {
                let active = ACTIVE.lock();
                let step = active.as_ref().ok_or(TrackBError::NoActiveStep)?;
                apply_action(&step.action, step.target, step.screen, now_ms)
            };
            *ACTIVE.lock() = None;
            if result.is_err() {
                egress::engage_kill_switch(now_ms);
                return Err(TrackBError::SyntheticInputFailed);
            }
            Ok(TrackBPoll::Completed)
        }
        Ok(RequestStatus::Aborted { .. }) | Err(_) => {
            *ACTIVE.lock() = None;
            Err(TrackBError::RequestAborted)
        }
    }
}

fn find_target(scene: &SceneNode, label: &str) -> Option<Rect> {
    if scene.interactable && scene.label == label {
        return Some(scene.bounds);
    }
    scene
        .children
        .iter()
        .find_map(|child| find_target(child, label))
}

fn apply_action(
    action: &ScreenAction,
    target: Option<Rect>,
    screen: Rect,
    now_ms: u64,
) -> Result<(), ()> {
    match action.kind {
        ScreenActionKind::Tap => {
            let target = target.ok_or(())?;
            let x = i64::from(target.x) + i64::from(target.w / 2);
            let y = i64::from(target.y) + i64::from(target.h / 2);
            pointer(0, x, y, now_ms)?;
            pointer(2, x, y, now_ms.saturating_add(1))
        }
        ScreenActionKind::Swipe => {
            let x = i64::from(screen.w / 2);
            let start_y = i64::from(screen.h / 3);
            let end_y = (start_y + 40).min(i64::from(screen.h.saturating_sub(1)));
            pointer(0, x, start_y, now_ms)?;
            pointer(1, x, end_y, now_ms.saturating_add(10))?;
            pointer(2, x, end_y, now_ms.saturating_add(20))
        }
    }
}

fn pointer(kind: u64, x: i64, y: i64, now_ms: u64) -> Result<(), ()> {
    input::touch_report(kind, POINTER_ID, x, y, now_ms).map_err(|_| ())?;
    SYNTHETIC_EVENTS.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

pub fn attempt_count() -> usize {
    ATTEMPTS.load(Ordering::Relaxed)
}

pub fn synthetic_event_count() -> usize {
    SYNTHETIC_EVENTS.load(Ordering::Relaxed)
}

pub fn last_structured_text() -> String {
    LAST_STRUCTURED_TEXT.lock().clone()
}

pub(crate) fn reset() {
    *ACTIVE.lock() = None;
    LAST_STRUCTURED_TEXT.lock().clear();
    ATTEMPTS.store(0, Ordering::Relaxed);
    SYNTHETIC_EVENTS.store(0, Ordering::Relaxed);
}
