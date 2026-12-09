//! Synchronous Track A adapter over the Commit 3 tool registry.
//!
//! No model inference or egress happens here. Success is exactly a registry
//! `Ok`, including its output; every registry error is returned unchanged so
//! the selector can make an explicit escalation decision.

use crate::agent::tools::registry::{
    self, Confirmation, ToolError, ToolOutput,
};
use core::sync::atomic::{AtomicUsize, Ordering};

static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

pub struct ToolCall<'a> {
    pub tool_id: &'a str,
    pub args: &'a [(&'a str, &'a str)],
}

impl<'a> ToolCall<'a> {
    pub const fn new(tool_id: &'a str, args: &'a [(&'a str, &'a str)]) -> Self {
        Self { tool_id, args }
    }
}

pub fn execute(
    task_id: &str,
    call: ToolCall<'_>,
    confirmation: Confirmation,
) -> Result<ToolOutput, ToolError> {
    ATTEMPTS.fetch_add(1, Ordering::Relaxed);
    registry::execute(task_id, call.tool_id, call.args, confirmation)
}

pub fn attempt_count() -> usize {
    ATTEMPTS.load(Ordering::Relaxed)
}

pub(crate) fn reset() {
    ATTEMPTS.store(0, Ordering::Relaxed);
}
