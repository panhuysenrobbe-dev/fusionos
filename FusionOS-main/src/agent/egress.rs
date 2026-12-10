//! Agent egress controls and privacy-safe HQ activity metadata.
//!
//! Phase 3 uses a server-side mock only. This module does not open sockets,
//! load a model, or perform inference. It owns the policy state that decides
//! whether a mocked HQ request may exist and whether an existing request must
//! abort. Track A remains deterministic local structured-intent handling.
//!
//! Privacy boundary: the indicator stores only payload class and byte count.
//! Prompts, screen contents, task IDs, plan arguments, and model responses
//! never enter this module. Timing is supplied by the caller so the mock can
//! prove cancellation deadlines without sleeping in early kernel tests.

use crate::spinlock::IrqSpinLock;
use alloc::format;
use alloc::string::String;

/// The six memory layers have independent switches. They default to disabled
/// so no layer captures data merely because the Agent subsystem booted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryLayer {
    Conversation,
    Facts,
    Content,
    Intent,
    Working,
    Procedural,
}

impl MemoryLayer {
    pub const ALL: [MemoryLayer; 6] = [
        MemoryLayer::Facts,
        MemoryLayer::Content,
        MemoryLayer::Intent,
        MemoryLayer::Working,
        MemoryLayer::Procedural,
        MemoryLayer::Conversation,
    ];

    pub const fn wire_name(self) -> &'static str {
        match self {
            MemoryLayer::Facts => "facts",
            MemoryLayer::Content => "content",
            MemoryLayer::Intent => "intent",
            MemoryLayer::Working => "working",
            MemoryLayer::Procedural => "procedural",
            MemoryLayer::Conversation => "conversation",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryGates {
    facts: bool,
    content: bool,
    intent: bool,
    working: bool,
    procedural: bool,
    conversation: bool,
}

impl MemoryGates {
    const fn disabled() -> Self {
        Self {
            facts: false,
            content: false,
            intent: false,
            working: false,
            procedural: false,
            conversation: false,
        }
    }

    pub const fn get(self, layer: MemoryLayer) -> bool {
        match layer {
            MemoryLayer::Facts => self.facts,
            MemoryLayer::Content => self.content,
            MemoryLayer::Intent => self.intent,
            MemoryLayer::Working => self.working,
            MemoryLayer::Procedural => self.procedural,
            MemoryLayer::Conversation => self.conversation,
        }
    }

    fn set(&mut self, layer: MemoryLayer, enabled: bool) {
        match layer {
            MemoryLayer::Facts => self.facts = enabled,
            MemoryLayer::Content => self.content = enabled,
            MemoryLayer::Intent => self.intent = enabled,
            MemoryLayer::Working => self.working = enabled,
            MemoryLayer::Procedural => self.procedural = enabled,
            MemoryLayer::Conversation => self.conversation = enabled,
        }
    }
}

/// The only payload classes the Agent ↔ HQ indicator may expose.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PayloadType {
    StructuredIntent,
    ScreenVision,
    CrossDeviceResource,
}

impl PayloadType {
    pub const fn as_str(self) -> &'static str {
        match self {
            PayloadType::StructuredIntent => "structured-intent",
            PayloadType::ScreenVision => "screen-vision",
            PayloadType::CrossDeviceResource => "cross-device-resource",
        }
    }
}

/// Public indicator metadata. There is deliberately no payload slice, task ID,
/// prompt, screen graph, or response field in this structure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Indicator {
    pub active: bool,
    pub payload_type: Option<PayloadType>,
    pub byte_count: usize,
}

impl Indicator {
    const fn idle() -> Self {
        Self {
            active: false,
            payload_type: None,
            byte_count: 0,
        }
    }

    /// Renderable metadata only. This string cannot contain user content.
    pub fn metadata_line(self) -> String {
        match self.payload_type {
            Some(kind) if self.active => {
                format!("Agent <-> HQ: {} ({} bytes)", kind.as_str(), self.byte_count)
            }
            _ => String::from("Agent <-> HQ: idle"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestId(u64);

impl RequestId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AbortReason {
    KillSwitch,
    ModeChanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestStatus {
    InFlight { remaining_ms: u64 },
    Completed { completed_at_ms: u64 },
    Aborted { reason: AbortReason, aborted_at_ms: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EgressError {
    LocalOnly,
    KillSwitchEngaged,
    RequestInProgress,
    UnknownRequest,
    InvalidTaskId,
    InvalidDuration,
    EmptyPayload,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RequestPhase {
    Idle,
    InFlight,
    Completed,
    Aborted,
}

#[derive(Clone, Copy)]
struct RequestRecord {
    id: u64,
    phase: RequestPhase,
    started_at_ms: u64,
    completes_at_ms: u64,
    settled_at_ms: u64,
    abort_reason: Option<AbortReason>,
}

impl RequestRecord {
    const fn empty() -> Self {
        Self {
            id: 0,
            phase: RequestPhase::Idle,
            started_at_ms: 0,
            completes_at_ms: 0,
            settled_at_ms: 0,
            abort_reason: None,
        }
    }
}

struct Control {
    local_only: bool,
    kill_switch: bool,
    gates: MemoryGates,
    next_request_id: u64,
    mode_generation: u64,
    request: RequestRecord,
    indicator: Indicator,
}

static CONTROL: IrqSpinLock<Control> = IrqSpinLock::new(Control {
    local_only: true,
    kill_switch: false,
    gates: MemoryGates::disabled(),
    next_request_id: 1,
    mode_generation: 0,
    request: RequestRecord::empty(),
    indicator: Indicator::idle(),
});

/// Restore the privacy-preserving defaults between tests or explicit product
/// resets. This is not called by mode flips: an aborted request must remain
/// aborted rather than being silently retried.
pub fn reset() {
    *CONTROL.lock() = Control {
        local_only: true,
        kill_switch: false,
        gates: MemoryGates::disabled(),
        next_request_id: 1,
        mode_generation: 0,
        request: RequestRecord::empty(),
        indicator: Indicator::idle(),
    };
}

pub fn local_only() -> bool {
    CONTROL.lock().local_only
}

pub fn kill_switch_engaged() -> bool {
    CONTROL.lock().kill_switch
}

pub fn mode_generation() -> u64 {
    CONTROL.lock().mode_generation
}

/// Change modes and abort in-flight HQ work immediately when entering
/// local-only. Leaving local-only does not revive or retry that request.
pub fn set_local_only(enabled: bool, now_ms: u64) -> Option<RequestId> {
    let mut control = CONTROL.lock();
    if control.local_only == enabled {
        return None;
    }
    control.local_only = enabled;
    control.mode_generation = control.mode_generation.wrapping_add(1);
    if enabled {
        abort_locked(&mut control, AbortReason::ModeChanged, now_ms)
    } else {
        None
    }
}

/// Engage the kill switch. The state transition and abort timestamp are
/// synchronous; polling only observes the already-aborted request.
pub fn engage_kill_switch(now_ms: u64) -> Option<RequestId> {
    let mut control = CONTROL.lock();
    control.kill_switch = true;
    abort_locked(&mut control, AbortReason::KillSwitch, now_ms)
}

/// Explicitly permit new work. The old terminal record is intentionally kept.
pub fn rearm_kill_switch() {
    CONTROL.lock().kill_switch = false;
}

fn abort_locked(control: &mut Control, reason: AbortReason, now_ms: u64) -> Option<RequestId> {
    if control.request.phase != RequestPhase::InFlight {
        return None;
    }
    control.request.phase = RequestPhase::Aborted;
    control.request.settled_at_ms = now_ms;
    control.request.abort_reason = Some(reason);
    control.indicator.active = false;
    Some(RequestId(control.request.id))
}

/// Start one bounded server-side mock request. No background retry exists.
pub fn begin_request(
    payload_type: PayloadType,
    byte_count: usize,
    now_ms: u64,
    duration_ms: u64,
) -> Result<RequestId, EgressError> {
    if byte_count == 0 {
        return Err(EgressError::EmptyPayload);
    }
    if duration_ms == 0 {
        return Err(EgressError::InvalidDuration);
    }
    let mut control = CONTROL.lock();
    if control.local_only {
        return Err(EgressError::LocalOnly);
    }
    if control.kill_switch {
        return Err(EgressError::KillSwitchEngaged);
    }
    if control.request.phase == RequestPhase::InFlight {
        return Err(EgressError::RequestInProgress);
    }
    let id = control.next_request_id;
    control.next_request_id = control.next_request_id.wrapping_add(1).max(1);
    control.request = RequestRecord {
        id,
        phase: RequestPhase::InFlight,
        started_at_ms: now_ms,
        completes_at_ms: now_ms.saturating_add(duration_ms),
        settled_at_ms: 0,
        abort_reason: None,
    };
    control.indicator = Indicator {
        active: true,
        payload_type: Some(payload_type),
        byte_count,
    };
    Ok(RequestId(id))
}

/// Observe a request and complete it when its mock server deadline is due.
/// Aborted records never transition back to in-flight, including after a mode
/// change or kill-switch rearm.
pub fn poll_request(id: RequestId, now_ms: u64) -> Result<RequestStatus, EgressError> {
    let mut control = CONTROL.lock();
    if control.request.phase == RequestPhase::Idle || control.request.id != id.0 {
        return Err(EgressError::UnknownRequest);
    }
    match control.request.phase {
        RequestPhase::Idle => Err(EgressError::UnknownRequest),
        RequestPhase::InFlight => {
            if now_ms >= control.request.completes_at_ms {
                control.request.phase = RequestPhase::Completed;
                control.request.settled_at_ms = now_ms;
                control.indicator.active = false;
                Ok(RequestStatus::Completed { completed_at_ms: now_ms })
            } else {
                Ok(RequestStatus::InFlight {
                    remaining_ms: control.request.completes_at_ms - now_ms.max(
                        control.request.started_at_ms,
                    ),
                })
            }
        }
        RequestPhase::Completed => Ok(RequestStatus::Completed {
            completed_at_ms: control.request.settled_at_ms,
        }),
        RequestPhase::Aborted => Ok(RequestStatus::Aborted {
            reason: control.request.abort_reason.unwrap_or(AbortReason::ModeChanged),
            aborted_at_ms: control.request.settled_at_ms,
        }),
    }
}

pub fn indicator() -> Indicator {
    CONTROL.lock().indicator
}

pub fn memory_gates() -> MemoryGates {
    CONTROL.lock().gates
}

pub fn memory_gate(layer: MemoryLayer) -> bool {
    CONTROL.lock().gates.get(layer)
}

pub fn set_memory_gate(layer: MemoryLayer, enabled: bool) {
    CONTROL.lock().gates.set(layer, enabled);
}

/// Commit 9 file-scope deviation: interactive permission changes need the
/// caller's timestamp so disabling a layer can synchronously abort in-flight
/// work. This adds no state or abort reason; it reuses the Commit 0 record,
/// indicator, and ModeChanged lifecycle. The original setter remains the
/// non-interactive fixture/configuration path used by earlier commits.
pub fn set_memory_gate_at(
    layer: MemoryLayer,
    enabled: bool,
    now_ms: u64,
) -> Option<RequestId> {
    let mut control = CONTROL.lock();
    let changed = control.gates.get(layer) != enabled;
    control.gates.set(layer, enabled);
    if changed && !enabled {
        abort_locked(&mut control, AbortReason::ModeChanged, now_ms)
    } else {
        None
    }
}

/// Wire representation for one layer. Disabled layers are JSON null, never an
/// empty array; enabled layers carry only their gate state in Commit 0.
pub fn serialized_memory_layer(layer: MemoryLayer) -> &'static str {
    if memory_gate(layer) {
        "{\"enabled\":true}"
    } else {
        "null"
    }
}

/// Stable wire order matching wire/v1.json. No disabled layer becomes [].
pub fn memory_layers_json() -> String {
    format!(
        "{{\"facts\":{},\"content\":{},\"intent\":{},\"working\":{},\"procedural\":{}}}",
        serialized_memory_layer(MemoryLayer::Facts),
        serialized_memory_layer(MemoryLayer::Content),
        serialized_memory_layer(MemoryLayer::Intent),
        serialized_memory_layer(MemoryLayer::Working),
        serialized_memory_layer(MemoryLayer::Procedural),
    )
}
