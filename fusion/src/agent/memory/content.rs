//! Content: automatically captured, user-visible items and a semantic index.
//!
//! The index is deliberately deterministic: normalized tokens and a small set
//! of documented concept aliases map captures to candidate items. It is not an
//! embedding model, OCR system, or claim of server-side semantic inference.

use super::{ascii_lowercase, cursor, LayerOutput, MemoryMatch, MemoryResult, Query, QueryControl};
use crate::agent::egress::{self, MemoryLayer};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_ITEMS: usize = 64;
const MAX_ITEM_BYTES: usize = 2_048;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContentError {
    Disabled,
    InvalidInput,
    Full,
    NotFound,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentItem {
    pub id: u32,
    pub text: String,
    pub captured_at_ms: u64,
}

#[derive(Clone)]
struct IndexEntry {
    concept: String,
    item_ids: Vec<u32>,
}

struct Store {
    items: Vec<ContentItem>,
    index: Vec<IndexEntry>,
    next_id: u32,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    items: Vec::new(),
    index: Vec::new(),
    next_id: 1,
});

pub fn reset() {
    *STORE.lock() = Store {
        items: Vec::new(),
        index: Vec::new(),
        next_id: 1,
    };
}

fn enabled() -> Result<(), ContentError> {
    if egress::memory_gate(MemoryLayer::Content) {
        Ok(())
    } else {
        Err(ContentError::Disabled)
    }
}

/// Auto-capture requires no confirmation, but it always requires the Content
/// gate. Every accepted item is returned by `list` for user visibility.
pub fn capture(text: &str, now_ms: u64) -> Result<u32, ContentError> {
    enabled()?;
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_ITEM_BYTES {
        return Err(ContentError::InvalidInput);
    }
    let mut store = STORE.lock();
    if store.items.len() >= MAX_ITEMS {
        return Err(ContentError::Full);
    }
    let id = store.next_id;
    store.next_id = store.next_id.wrapping_add(1).max(1);
    store.items.push(ContentItem {
        id,
        text: String::from(text),
        captured_at_ms: now_ms,
    });
    for concept in tokens(text) {
        match store
            .index
            .iter_mut()
            .find(|entry| entry.concept == concept)
        {
            Some(entry) => entry.item_ids.push(id),
            None => store.index.push(IndexEntry {
                concept,
                item_ids: alloc::vec![id],
            }),
        }
    }
    Ok(id)
}

/// Browser-facing snapshot: captures are never hidden behind a separate model.
pub fn list() -> Result<Vec<ContentItem>, ContentError> {
    enabled()?;
    Ok(STORE.lock().items.clone())
}

/// R4 deletion removes both the visible item and every semantic-index reference.
/// It is gate-independent so disabling capture cannot strand private content.
pub fn remove(id: u32) -> Result<ContentItem, ContentError> {
    let mut store = STORE.lock();
    let index = store
        .items
        .iter()
        .position(|item| item.id == id)
        .ok_or(ContentError::NotFound)?;
    let item = store.items.remove(index);
    for entry in &mut store.index {
        entry.item_ids.retain(|candidate| *candidate != id);
    }
    store.index.retain(|entry| !entry.item_ids.is_empty());
    Ok(item)
}

pub(crate) fn query_timed(query: &Query<'_>, control: &QueryControl) -> LayerOutput {
    let mut cursor = cursor(control);
    let query_concepts = tokens(query.text);
    let mut matches = Vec::new();
    let mut seen = Vec::new();
    let store = STORE.lock();
    for entry in &store.index {
        if !cursor.admit() {
            break;
        }
        if !query_concepts
            .iter()
            .any(|concept| *concept == entry.concept)
        {
            continue;
        }
        for id in &entry.item_ids {
            if seen.contains(id) {
                continue;
            }
            seen.push(*id);
            if let Some(item) = store.items.iter().find(|item| item.id == *id) {
                matches.push(MemoryMatch::new(
                    MemoryLayer::Content,
                    MemoryResult::Content(item.clone()),
                ));
            }
        }
    }
    drop(store);
    cursor.finish(matches, false)
}

fn tokens(text: &str) -> Vec<String> {
    let mut output = Vec::new();
    for raw in text.split(|character: char| !character.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let token = ascii_lowercase(raw);
        let concept = match token.as_str() {
            "car" | "automobile" | "cars" | "vehicles" => String::from("vehicle"),
            "thought" | "thoughts" | "ideas" => String::from("idea"),
            "notes" => String::from("note"),
            "audio" | "recording" | "recordings" => String::from("voice"),
            _ => token,
        };
        if !output.contains(&concept) {
            output.push(concept);
        }
    }
    output
}
