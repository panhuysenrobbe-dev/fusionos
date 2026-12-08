//! Intent: one-gesture capture of ideas, notes, and supplied voice transcripts.
//!
//! A Voice record stores caller-supplied text only. This module has no audio
//! recorder or transcription model and makes no Essential Space hardware claim.

use super::{contains_ci, cursor, LayerOutput, MemoryMatch, MemoryResult, Query, QueryControl};
use crate::agent::egress::{self, MemoryLayer};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_ITEMS: usize = 64;
const MAX_ITEM_BYTES: usize = 2_048;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureKind {
    Idea,
    Note,
    Voice,
}

impl CaptureKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            CaptureKind::Idea => "idea",
            CaptureKind::Note => "note",
            CaptureKind::Voice => "voice",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntentError {
    Disabled,
    InvalidInput,
    Full,
    NotFound,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntentItem {
    pub id: u32,
    pub kind: CaptureKind,
    pub text: String,
    pub captured_at_ms: u64,
}

struct Store {
    items: Vec<IntentItem>,
    next_id: u32,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    items: Vec::new(),
    next_id: 1,
});

pub fn reset() {
    *STORE.lock() = Store {
        items: Vec::new(),
        next_id: 1,
    };
}

/// Capture exactly one user gesture. No confirmation dialog or multi-step
/// workflow is inserted; the independent Intent gate remains mandatory.
pub fn capture_one_gesture(kind: CaptureKind, text: &str, now_ms: u64) -> Result<u32, IntentError> {
    if !egress::memory_gate(MemoryLayer::Intent) {
        return Err(IntentError::Disabled);
    }
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_ITEM_BYTES {
        return Err(IntentError::InvalidInput);
    }
    let mut store = STORE.lock();
    if store.items.len() >= MAX_ITEMS {
        return Err(IntentError::Full);
    }
    let id = store.next_id;
    store.next_id = store.next_id.wrapping_add(1).max(1);
    store.items.push(IntentItem {
        id,
        kind,
        text: String::from(text),
        captured_at_ms: now_ms,
    });
    Ok(id)
}

/// Commit 8 file-scope deviation: the browser needs the complete live capture
/// list, which the query-only API could not represent for an empty query.
/// This read-only accessor keeps the Intent gate and adds no mutation path.
pub fn list() -> Result<Vec<IntentItem>, IntentError> {
    if !egress::memory_gate(MemoryLayer::Intent) {
        return Err(IntentError::Disabled);
    }
    Ok(STORE.lock().items.clone())
}

/// R4 deletion is real and gate-independent; no hidden capture copy remains.
pub fn remove(id: u32) -> Result<IntentItem, IntentError> {
    let mut store = STORE.lock();
    let index = store
        .items
        .iter()
        .position(|item| item.id == id)
        .ok_or(IntentError::NotFound)?;
    Ok(store.items.remove(index))
}

pub(crate) fn query_timed(query: &Query<'_>, control: &QueryControl) -> LayerOutput {
    let mut cursor = cursor(control);
    let mut matches = Vec::new();
    let store = STORE.lock();
    for item in &store.items {
        if !cursor.admit() {
            break;
        }
        if contains_ci(&item.text, query.text) || contains_ci(item.kind.as_str(), query.text) {
            matches.push(MemoryMatch::new(
                MemoryLayer::Intent,
                MemoryResult::Intent(item.clone()),
            ));
        }
    }
    drop(store);
    cursor.finish(matches, false)
}
