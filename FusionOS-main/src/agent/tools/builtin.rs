//! Built-in tool implementations behind `registry`'s confirmation policy.
//!
//! The v1 app-intent exposure is deliberately narrow: Notes exposes
//! `create_note` through the same shared notes model used by its UI. Every
//! other `(app_id, intent_name)` pair returns `tool_unavailable`; no fallback
//! track or implicit application launch is attempted.

use super::registry::{IntentReceipt, ToolError, ToolOutput, ToolSpec};
use super::eq_ci;
use crate::agent::memory::{self, Query};
use crate::apps::notes_store;
use crate::spinlock::IrqSpinLock;
use crate::ui::app;
use alloc::string::String;

pub const MAX_CLIPBOARD_BYTES: usize = 4096;

static CLIPBOARD: IrqSpinLock<String> = IrqSpinLock::new(String::new());

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntentExposure {
    pub app_id: &'static str,
    pub intent_name: &'static str,
}

pub const INTENT_EXPOSURES: [IntentExposure; 1] = [IntentExposure {
    app_id: "notes",
    intent_name: "create_note",
}];

pub fn intent_exposures() -> &'static [IntentExposure] {
    &INTENT_EXPOSURES
}

pub fn reset() {
    CLIPBOARD.lock().clear();
    crate::maps::ui::shared_reset();
}

pub(super) fn execute(
    spec: &ToolSpec,
    args: &[(&str, &str)],
) -> Result<ToolOutput, ToolError> {
    match spec.id {
        "open_app" => {
            validate_args(args, &["app_id"], &["app_id"])?;
            let app_id = required_nonempty(args, "app_id")?;
            let installed = app::list_installed();
            let Some(index) = installed
                .iter()
                .position(|entry| eq_ci(entry.name, app_id.trim()))
            else {
                return Err(ToolError::ToolUnavailable);
            };
            let window = app::launch(index).map_err(|_| ToolError::ExecutionFailed)?;
            Ok(ToolOutput::Window(window))
        }
        "read_clipboard" => {
            validate_args(args, &[], &[])?;
            Ok(ToolOutput::Text(CLIPBOARD.lock().clone()))
        }
        "write_clipboard" => {
            validate_args(args, &["text"], &["text"])?;
            let text = argument(args, "text").ok_or(ToolError::InvalidArguments)?;
            if text.len() > MAX_CLIPBOARD_BYTES {
                return Err(ToolError::InvalidArguments);
            }
            *CLIPBOARD.lock() = String::from(text);
            Ok(ToolOutput::None)
        }
        "send_intent" => {
            validate_args(
                args,
                &["app_id", "intent_name", "payload"],
                &["app_id", "intent_name", "payload"],
            )?;
            let app_id = required_nonempty(args, "app_id")?;
            let intent_name = required_nonempty(args, "intent_name")?;
            let payload = argument(args, "payload").ok_or(ToolError::InvalidArguments)?;
            send_intent(app_id, intent_name, payload)?;
            Ok(ToolOutput::Intent(IntentReceipt {
                app_id: String::from(app_id),
                intent_name: String::from(intent_name),
            }))
        }
        "query_memory" => {
            validate_args(args, &["text", "intent", "app"], &[])?;
            let report = memory::query(Query::new(
                argument(args, "text").unwrap_or(""),
                argument(args, "intent").unwrap_or(""),
                argument(args, "app").unwrap_or(""),
            ));
            Ok(ToolOutput::Memory(report))
        }
        "respond" => {
            validate_args(args, &["text"], &["text"])?;
            let text = argument(args, "text").ok_or(ToolError::InvalidArguments)?;
            Ok(ToolOutput::Text(String::from(text)))
        }
        "navigate_to" => {
            validate_args(args, &["destination"], &["destination"])?;
            let destination = required_nonempty(args, "destination")?;
            if destination.len() > 64 {
                return Err(ToolError::InvalidArguments);
            }
            let update = super::navigate_to(destination).map_err(|_| ToolError::ExecutionFailed)?;
            Ok(ToolOutput::Text(alloc::format!(
                "Route to {}: {} m, {} s; map generation {}",
                update.destination,
                update.distance_m,
                update.duration_s,
                update.generation
            )))
        }
        "read_screen" => {
            validate_args(args, &[], &[])?;
            // Signature and metadata only. No UI tree, pixels, secure state,
            // compositor state, or network request is touched before Phase 5.
            Err(ToolError::NotImplemented)
        }
        _ => Err(ToolError::UnknownTool),
    }
}

fn send_intent(app_id: &str, intent_name: &str, payload: &str) -> Result<(), ToolError> {
    if app::find_by_name(app_id).is_none()
        || !INTENT_EXPOSURES.iter().any(|exposure| {
            exposure.app_id == app_id && exposure.intent_name == intent_name
        })
    {
        return Err(ToolError::ToolUnavailable);
    }

    match (app_id, intent_name) {
        ("notes", "create_note") => {
            notes_store::create(payload).map_err(|_| ToolError::ExecutionFailed)?;
            Ok(())
        }
        // The exposure table and dispatcher must advance together. An entry
        // without a real implementation is unavailable, never a mock success.
        _ => Err(ToolError::ToolUnavailable),
    }
}

fn argument<'a>(args: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    args.iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, value)| *value)
}

fn required_nonempty<'a>(
    args: &[(&'a str, &'a str)],
    key: &str,
) -> Result<&'a str, ToolError> {
    let value = argument(args, key).ok_or(ToolError::InvalidArguments)?.trim();
    if value.is_empty() {
        Err(ToolError::InvalidArguments)
    } else {
        Ok(value)
    }
}

fn validate_args(
    args: &[(&str, &str)],
    allowed: &[&str],
    required: &[&str],
) -> Result<(), ToolError> {
    for (index, (key, _)) in args.iter().enumerate() {
        if !allowed.contains(key) || args[..index].iter().any(|(earlier, _)| earlier == key) {
            return Err(ToolError::InvalidArguments);
        }
    }
    for key in required {
        if argument(args, key).is_none() {
            return Err(ToolError::InvalidArguments);
        }
    }
    Ok(())
}
