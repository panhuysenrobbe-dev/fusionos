//! Validated Phase 3 wire contract and deterministic server-side mock.
//!
//! There is no transport, on-device runtime, GGUF loader, or local inference
//! here. `MODEL_ID` identifies the mocked server model; Track A uses the
//! existing deterministic grammar and never claims to be that model. Track B
//! reserves an egress-controlled mock request and validates every returned
//! plan step before execution code can consume it.

use super::super::egress::{self, EgressError, PayloadType, RequestId, RequestStatus};
use super::super::tools::registry::ToolSpec;
use super::super::{parse, Intent};
use alloc::vec::Vec;

pub const SCHEMA_VERSION: &str = "agent.wire.v1";
pub const MODEL_ID: &str = super::super::models::MAIN_BRAIN.id;
pub const MAX_TASK_ID_BYTES: usize = 64;
pub const MAX_PLAN_STEPS: usize = 16;
pub const SCHEMA_JSON: &str = include_str!("v1.json");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireError {
    SchemaVersionMismatch,
    ModelIdMismatch,
    TaskIdMismatch,
    InvalidTaskId,
    EmptyPlan,
    TooManyPlanSteps,
    UnknownPlanStepKind,
    InvalidToolSpec,
}

/// Plan-step names are a closed protocol set. Unknown names are hard errors;
/// they are never skipped, treated as no-ops, or converted into Track A work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanStepKind {
    OpenApp,
    ReadClipboard,
    WriteClipboard,
    SendIntent,
    QueryMemory,
    Respond,
    ScreenTap,
    ScreenSwipe,
    ScreenKey,
    NavigateTo,
}

impl PlanStepKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            PlanStepKind::OpenApp => "open_app",
            PlanStepKind::ReadClipboard => "read_clipboard",
            PlanStepKind::WriteClipboard => "write_clipboard",
            PlanStepKind::SendIntent => "send_intent",
            PlanStepKind::QueryMemory => "query_memory",
            PlanStepKind::Respond => "respond",
            PlanStepKind::ScreenTap => "screen_tap",
            PlanStepKind::ScreenSwipe => "screen_swipe",
            PlanStepKind::ScreenKey => "screen_key",
            PlanStepKind::NavigateTo => "navigate_to",
        }
    }

    pub fn from_wire(kind: &str) -> Result<Self, WireError> {
        match kind {
            "open_app" => Ok(PlanStepKind::OpenApp),
            "read_clipboard" => Ok(PlanStepKind::ReadClipboard),
            "write_clipboard" => Ok(PlanStepKind::WriteClipboard),
            "send_intent" => Ok(PlanStepKind::SendIntent),
            "query_memory" => Ok(PlanStepKind::QueryMemory),
            "respond" => Ok(PlanStepKind::Respond),
            "screen_tap" => Ok(PlanStepKind::ScreenTap),
            "screen_swipe" => Ok(PlanStepKind::ScreenSwipe),
            "screen_key" => Ok(PlanStepKind::ScreenKey),
            "navigate_to" => Ok(PlanStepKind::NavigateTo),
            _ => Err(WireError::UnknownPlanStepKind),
        }
    }
}

/// Typed representation of the fields validated after JSON decoding. Keeping
/// this separate from the screen/payload data prevents validation code from
/// accidentally copying private content into the egress indicator.
pub struct MockResponse<'a> {
    pub schema_version: &'a str,
    pub model_id: &'a str,
    pub task_id: &'a str,
    pub plan_steps: &'a [&'a str],
}

pub fn validate_task_id(task_id: &str) -> Result<(), WireError> {
    if task_id.is_empty() || task_id.len() > MAX_TASK_ID_BYTES {
        return Err(WireError::InvalidTaskId);
    }
    if task_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Ok(())
    } else {
        Err(WireError::InvalidTaskId)
    }
}

/// Enforce the `toolSpec` contract mirrored by `$defs.toolSpec` in v1.json.
/// The typed SideEffect enum makes the closed None/Local/External set total.
pub fn validate_tool_spec(spec: &ToolSpec) -> Result<(), WireError> {
    let args_schema = spec.args_schema.trim();
    if spec.id.is_empty()
        || spec.description.is_empty()
        || !args_schema.starts_with('{')
        || !args_schema.ends_with('}')
        || !SCHEMA_JSON.contains("\"toolSpec\": {")
        || !SCHEMA_JSON.contains("\"available_tools\": {")
    {
        return Err(WireError::InvalidToolSpec);
    }
    Ok(())
}

pub fn validate_envelope(
    schema_version: &str,
    model_id: &str,
    task_id: &str,
    expected_task_id: &str,
) -> Result<(), WireError> {
    if schema_version != SCHEMA_VERSION {
        return Err(WireError::SchemaVersionMismatch);
    }
    if model_id != MODEL_ID {
        return Err(WireError::ModelIdMismatch);
    }
    validate_task_id(task_id)?;
    if task_id != expected_task_id {
        return Err(WireError::TaskIdMismatch);
    }
    Ok(())
}

/// Validate the complete response before returning any steps to the caller.
pub fn validate_response(
    expected_task_id: &str,
    response: MockResponse<'_>,
) -> Result<Vec<PlanStepKind>, WireError> {
    validate_envelope(
        response.schema_version,
        response.model_id,
        response.task_id,
        expected_task_id,
    )?;
    if response.plan_steps.is_empty() {
        return Err(WireError::EmptyPlan);
    }
    if response.plan_steps.len() > MAX_PLAN_STEPS {
        return Err(WireError::TooManyPlanSteps);
    }
    let mut steps = Vec::new();
    for kind in response.plan_steps {
        steps.push(PlanStepKind::from_wire(kind)?);
    }
    Ok(steps)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackAError {
    Wire(WireError),
    UnknownIntent,
}

/// Deterministic structured-intent Track A. This succeeds in local-only mode
/// because it performs no HQ request and no model inference.
pub fn run_track_a(task_id: &str, prompt: &str) -> Result<Intent, TrackAError> {
    validate_task_id(task_id).map_err(TrackAError::Wire)?;
    parse(prompt).ok_or(TrackAError::UnknownIntent)
}

/// Begin a mocked screen-vision request. Only its size crosses the privacy
/// boundary; this function never receives the screen bytes themselves.
pub fn start_track_b(
    task_id: &str,
    screen_byte_count: usize,
    now_ms: u64,
    duration_ms: u64,
) -> Result<RequestId, EgressError> {
    validate_task_id(task_id).map_err(|_| EgressError::InvalidTaskId)?;
    egress::begin_request(
        PayloadType::ScreenVision,
        screen_byte_count,
        now_ms,
        duration_ms,
    )
}

/// Structured-intent HQ traffic uses the same gate and the same minimal
/// indicator metadata when online mode is explicitly selected.
pub fn start_structured_intent_hq(
    task_id: &str,
    payload_byte_count: usize,
    now_ms: u64,
    duration_ms: u64,
) -> Result<RequestId, EgressError> {
    validate_task_id(task_id).map_err(|_| EgressError::InvalidTaskId)?;
    egress::begin_request(
        PayloadType::StructuredIntent,
        payload_byte_count,
        now_ms,
        duration_ms,
    )
}

pub fn poll_mock_request(id: RequestId, now_ms: u64) -> Result<RequestStatus, EgressError> {
    egress::poll_request(id, now_ms)
}
