//! Callable tool metadata, confirmation policy, and task execution records.
//!
//! Track A and any later caller share this registry. External effects require
//! explicit confirmation, Local effects execute without a prompt, and None is
//! reserved for pure reads/responses. Errors are returned to the caller: in
//! particular, `tool_unavailable` never triggers an implicit Track B request.

use super::builtin;
use crate::agent::memory::QueryReport;
use crate::agent::wire::mock_server;
use crate::spinlock::IrqSpinLock;
use crate::ui::compositor::WindowId;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

const MAX_TASK_RECORDS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SideEffect {
    None,
    Local,
    External,
}

impl SideEffect {
    pub const fn as_str(self) -> &'static str {
        match self {
            SideEffect::None => "None",
            SideEffect::Local => "Local",
            SideEffect::External => "External",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolAvailability {
    Available,
    /// Declared for introspection, excluded from executable wire tools.
    Phase5,
}

/// This shape maps directly to `available_tools[]` / `$defs.toolSpec` in
/// agent.wire.v1. `args_schema` is an inline JSON Schema object, not a string-
/// encoded schema, when serialized below.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToolSpec {
    pub id: &'static str,
    pub description: &'static str,
    pub args_schema: &'static str,
    pub side_effects: SideEffect,
    pub availability: ToolAvailability,
}

impl ToolSpec {
    pub const fn is_available(&self) -> bool {
        matches!(self.availability, ToolAvailability::Available)
    }
}

pub const REGISTRY: [ToolSpec; 8] = [
    ToolSpec {
        id: "open_app",
        description: "Open an installed application by app_id.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false,\"required\":[\"app_id\"],\"properties\":{\"app_id\":{\"type\":\"string\",\"minLength\":1}}}",
        side_effects: SideEffect::Local,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "read_clipboard",
        description: "Read the local clipboard without changing it.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false}",
        side_effects: SideEffect::None,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "write_clipboard",
        description: "Replace the local clipboard text.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false,\"required\":[\"text\"],\"properties\":{\"text\":{\"type\":\"string\",\"maxLength\":4096}}}",
        side_effects: SideEffect::Local,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "send_intent",
        description: "Send a confirmed intent to an app's declared exposure.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false,\"required\":[\"app_id\",\"intent_name\",\"payload\"],\"properties\":{\"app_id\":{\"type\":\"string\",\"minLength\":1},\"intent_name\":{\"type\":\"string\",\"minLength\":1},\"payload\":{\"type\":\"string\"}}}",
        side_effects: SideEffect::External,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "query_memory",
        description: "Query enabled memory layers through the deterministic router.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false,\"properties\":{\"text\":{\"type\":\"string\"},\"intent\":{\"type\":\"string\"},\"app\":{\"type\":\"string\"}}}",
        side_effects: SideEffect::None,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "respond",
        description: "Return response text without changing system state.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false,\"required\":[\"text\"],\"properties\":{\"text\":{\"type\":\"string\"}}}",
        side_effects: SideEffect::None,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "navigate_to",
        description: "Calculate a seeded A* route and update the shared map UI.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false,\"required\":[\"destination\"],\"properties\":{\"destination\":{\"type\":\"string\",\"minLength\":1,\"maxLength\":64}}}",
        side_effects: SideEffect::Local,
        availability: ToolAvailability::Available,
    },
    ToolSpec {
        id: "read_screen",
        description: "NOT YET AVAILABLE (Phase 5): read_screen() returns ScreenContext { app_id, ui_tree, frame } for the foreground app; calls return not_implemented.",
        args_schema: "{\"type\":\"object\",\"additionalProperties\":false}",
        side_effects: SideEffect::None,
        availability: ToolAvailability::Phase5,
    },
];

pub fn entries() -> &'static [ToolSpec] {
    &REGISTRY
}

pub fn entry(id: &str) -> Option<&'static ToolSpec> {
    REGISTRY.iter().find(|spec| spec.id == id)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confirmation {
    NotProvided,
    Confirmed,
    Declined,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolError {
    UnknownTool,
    InvalidArguments,
    ConfirmationRequired,
    Refused,
    ToolUnavailable,
    /// The declaration exists, but its Phase 5 implementation does not.
    NotImplemented,
    ExecutionFailed,
}

impl ToolError {
    pub const fn as_str(self) -> &'static str {
        match self {
            ToolError::UnknownTool => "unknown_tool",
            ToolError::InvalidArguments => "invalid_arguments",
            ToolError::ConfirmationRequired => "confirmation_required",
            ToolError::Refused => "refused",
            ToolError::ToolUnavailable => "tool_unavailable",
            ToolError::NotImplemented => "not_implemented",
            ToolError::ExecutionFailed => "execution_failed",
        }
    }
}

pub struct IntentReceipt {
    pub app_id: String,
    pub intent_name: String,
}

pub enum ToolOutput {
    None,
    Text(String),
    Window(WindowId),
    Memory(QueryReport),
    Intent(IntentReceipt),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskStatus {
    Completed,
    Failed,
    AwaitingConfirmation,
    Refused,
}

impl TaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::AwaitingConfirmation => "awaiting_confirmation",
            TaskStatus::Refused => "refused",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskRecord {
    pub task_id: String,
    pub tool_id: String,
    pub status: TaskStatus,
    /// Successful side-effecting or pure executions, never attempts alone.
    pub executions: u32,
}

static TASKS: IrqSpinLock<Vec<TaskRecord>> = IrqSpinLock::new(Vec::new());

pub fn task_record(task_id: &str) -> Option<TaskRecord> {
    TASKS
        .lock()
        .iter()
        .find(|record| record.task_id == task_id)
        .cloned()
}

fn record_task(task_id: &str, tool_id: &str, status: TaskStatus, executed: bool) {
    let mut tasks = TASKS.lock();
    if let Some(record) = tasks.iter_mut().find(|record| record.task_id == task_id) {
        record.tool_id = String::from(tool_id);
        record.status = status;
        if executed {
            record.executions = record.executions.saturating_add(1);
        }
        return;
    }
    if tasks.len() == MAX_TASK_RECORDS {
        tasks.remove(0);
    }
    tasks.push(TaskRecord {
        task_id: String::from(task_id),
        tool_id: String::from(tool_id),
        status,
        executions: u32::from(executed),
    });
}

/// Execute through the registry's single side-effect policy path.
pub fn execute(
    task_id: &str,
    tool_id: &str,
    args: &[(&str, &str)],
    confirmation: Confirmation,
) -> Result<ToolOutput, ToolError> {
    mock_server::validate_task_id(task_id).map_err(|_| ToolError::InvalidArguments)?;
    let spec = entry(tool_id).ok_or(ToolError::UnknownTool)?;
    if spec.side_effects == SideEffect::External {
        match confirmation {
            Confirmation::NotProvided => {
                record_task(task_id, tool_id, TaskStatus::AwaitingConfirmation, false);
                return Err(ToolError::ConfirmationRequired);
            }
            Confirmation::Declined => {
                // Refusal is a durable task outcome; the builtin is never called.
                record_task(task_id, tool_id, TaskStatus::Refused, false);
                return Err(ToolError::Refused);
            }
            Confirmation::Confirmed => {}
        }
    }

    match builtin::execute(spec, args) {
        Ok(output) => {
            record_task(task_id, tool_id, TaskStatus::Completed, true);
            Ok(output)
        }
        Err(error) => {
            record_task(task_id, tool_id, TaskStatus::Failed, false);
            Err(error)
        }
    }
}

pub fn reset() {
    TASKS.lock().clear();
    builtin::reset();
}

/// Validate every entry against the manually enforced wire `toolSpec` rules.
pub fn validate_available_tools() -> Result<(), mock_server::WireError> {
    for spec in entries() {
        mock_server::validate_tool_spec(spec)?;
    }
    Ok(())
}

/// Serialize the exact optional `available_tools` array accepted by wire v1.
pub fn available_tools_json() -> String {
    let mut json = String::from("[");
    let mut wrote_entry = false;
    for spec in entries().iter().filter(|spec| spec.is_available()) {
        if wrote_entry {
            json.push(',');
        }
        wrote_entry = true;
        json.push_str("{\"id\":");
        write_json_string(&mut json, spec.id);
        json.push_str(",\"description\":");
        write_json_string(&mut json, spec.description);
        json.push_str(",\"args_schema\":");
        json.push_str(spec.args_schema);
        write!(
            json,
            ",\"side_effects\":\"{}\"}}",
            spec.side_effects.as_str()
        )
        .expect("writing to String cannot fail");
    }
    json.push(']');
    json
}

/// Serialization is valid only when every entry validates and the bytes are
/// exactly the deterministic registry representation.
pub fn validate_serialized_available_tools(json: &str) -> Result<(), mock_server::WireError> {
    validate_available_tools()?;
    if json == available_tools_json() {
        Ok(())
    } else {
        Err(mock_server::WireError::InvalidToolSpec)
    }
}

fn write_json_string(output: &mut String, value: &str) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character <= '\u{1f}' => {
                write!(output, "\\u{:04x}", character as u32)
                    .expect("writing to String cannot fail");
            }
            character => output.push(character),
        }
    }
    output.push('"');
}
