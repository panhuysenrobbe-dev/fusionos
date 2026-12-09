//! Procedural: persistent if-condition/action rules and learned track choices.
//!
//! Preferences are keyed by the complete `(intent, app)` pair. A matching
//! confidence of 800 milli-confidence (0.8) or greater short-circuits the
//! memory router; weaker preferences remain useful results without hiding
//! Facts or any later layer.

use super::{
    contains_ci, cursor, LayerOutput, MemoryMatch, MemoryResult, Query, QueryControl,
    SHORT_CIRCUIT_CONFIDENCE_MILLI,
};
use crate::agent::egress::{self, MemoryLayer};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_RULES: usize = 64;
const MAX_PREFERENCES: usize = 64;
const MAX_FIELD_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Track {
    A,
    B,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    pub id: u32,
    pub condition: String,
    pub action: String,
    pub enabled: bool,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackPreference {
    pub intent: String,
    pub app: String,
    pub track: Track,
    pub confidence_milli: u16,
    pub learned_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProceduralMatch {
    Rule(Rule),
    Preference(TrackPreference),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProceduralError {
    Disabled,
    InvalidInput,
    Full,
    NotFound,
}

struct Store {
    rules: Vec<Rule>,
    preferences: Vec<TrackPreference>,
    next_rule_id: u32,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    rules: Vec::new(),
    preferences: Vec::new(),
    next_rule_id: 1,
});

pub fn reset() {
    *STORE.lock() = Store {
        rules: Vec::new(),
        preferences: Vec::new(),
        next_rule_id: 1,
    };
}

fn enabled() -> Result<(), ProceduralError> {
    if egress::memory_gate(MemoryLayer::Procedural) {
        Ok(())
    } else {
        Err(ProceduralError::Disabled)
    }
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_FIELD_BYTES
}

pub fn add_rule(condition: &str, action: &str, now_ms: u64) -> Result<u32, ProceduralError> {
    enabled()?;
    if !valid(condition) || !valid(action) {
        return Err(ProceduralError::InvalidInput);
    }
    let mut store = STORE.lock();
    if store.rules.len() >= MAX_RULES {
        return Err(ProceduralError::Full);
    }
    let id = store.next_rule_id;
    store.next_rule_id = store.next_rule_id.wrapping_add(1).max(1);
    store.rules.push(Rule {
        id,
        condition: String::from(condition.trim()),
        action: String::from(action.trim()),
        enabled: true,
        updated_at_ms: now_ms,
    });
    Ok(id)
}

/// Commit 9 file-scope deviation: the rule editor must change the canonical
/// Procedural record rather than maintaining a UI-only edited copy. Trigger
/// evaluation and enablement remain owned by the Commit 5 runtime.
pub fn update_rule(
    id: u32,
    condition: &str,
    action: &str,
    enabled: bool,
    now_ms: u64,
) -> Result<(), ProceduralError> {
    self::enabled()?;
    if !valid(condition) || !valid(action) {
        return Err(ProceduralError::InvalidInput);
    }
    let mut store = STORE.lock();
    let rule = store
        .rules
        .iter_mut()
        .find(|rule| rule.id == id)
        .ok_or(ProceduralError::NotFound)?;
    rule.condition = String::from(condition.trim());
    rule.action = String::from(action.trim());
    rule.enabled = enabled;
    rule.updated_at_ms = now_ms;
    Ok(())
}

/// Remove a rule for R4 inspection or roll back a failed trigger registration.
/// Cleanup remains available after the capture gate is disabled.
pub fn remove_rule(id: u32) -> Result<(), ProceduralError> {
    let mut store = STORE.lock();
    let index = store
        .rules
        .iter()
        .position(|rule| rule.id == id)
        .ok_or(ProceduralError::NotFound)?;
    store.rules.remove(index);
    Ok(())
}

/// Learned preferences are canonical Procedural records too. Delete the exact
/// case-insensitive pair used by preference lookup, without adding a UI store.
pub fn remove_preference(intent: &str, app: &str) -> Result<TrackPreference, ProceduralError> {
    let mut store = STORE.lock();
    let index = store
        .preferences
        .iter()
        .position(|preference| eq_ci(&preference.intent, intent) && eq_ci(&preference.app, app))
        .ok_or(ProceduralError::NotFound)?;
    Ok(store.preferences.remove(index))
}

/// Learn or strengthen one exact pair. Updating a pair never creates a second
/// competing preference, keeping selection deterministic.
pub fn learn_track_preference(
    intent: &str,
    app: &str,
    track: Track,
    confidence_milli: u16,
    now_ms: u64,
) -> Result<(), ProceduralError> {
    enabled()?;
    if !valid(intent) || !valid(app) {
        return Err(ProceduralError::InvalidInput);
    }
    let (intent, app) = (intent.trim(), app.trim());
    let mut store = STORE.lock();
    if let Some(existing) = store
        .preferences
        .iter_mut()
        .find(|preference| eq_ci(&preference.intent, intent) && eq_ci(&preference.app, app))
    {
        existing.track = track;
        existing.confidence_milli = confidence_milli.min(1_000);
        existing.learned_at_ms = now_ms;
        return Ok(());
    }
    if store.preferences.len() >= MAX_PREFERENCES {
        return Err(ProceduralError::Full);
    }
    store.preferences.push(TrackPreference {
        intent: String::from(intent),
        app: String::from(app),
        track,
        confidence_milli: confidence_milli.min(1_000),
        learned_at_ms: now_ms,
    });
    Ok(())
}

pub fn preference(intent: &str, app: &str) -> Option<TrackPreference> {
    if !egress::memory_gate(MemoryLayer::Procedural) {
        return None;
    }
    STORE
        .lock()
        .preferences
        .iter()
        .find(|preference| eq_ci(&preference.intent, intent) && eq_ci(&preference.app, app))
        .cloned()
}

/// Commit 8 file-scope deviation: expose both live Procedural collections for
/// the browser. Empty-query routing cannot enumerate rules or all exact pairs.
/// The snapshots remain gate-controlled and read-only.
pub fn list() -> (Vec<Rule>, Vec<TrackPreference>) {
    if !egress::memory_gate(MemoryLayer::Procedural) {
        return (Vec::new(), Vec::new());
    }
    let store = STORE.lock();
    (store.rules.clone(), store.preferences.clone())
}

pub(crate) fn query_timed(query: &Query<'_>, control: &QueryControl) -> LayerOutput {
    let mut cursor = cursor(control);
    let mut matches = Vec::new();
    let store = STORE.lock();
    for preference in &store.preferences {
        if !cursor.admit() {
            break;
        }
        if !eq_ci(&preference.intent, query.intent) || !eq_ci(&preference.app, query.app) {
            continue;
        }
        let short_circuit = preference.confidence_milli >= SHORT_CIRCUIT_CONFIDENCE_MILLI;
        matches.push(MemoryMatch::new(
            MemoryLayer::Procedural,
            MemoryResult::Procedural(ProceduralMatch::Preference(preference.clone())),
        ));
        if short_circuit {
            drop(store);
            return cursor.finish(matches, true);
        }
    }
    for rule in &store.rules {
        if !cursor.admit() {
            break;
        }
        if rule.enabled && contains_ci(&rule.condition, query.text) {
            matches.push(MemoryMatch::new(
                MemoryLayer::Procedural,
                MemoryResult::Procedural(ProceduralMatch::Rule(rule.clone())),
            ));
        }
    }
    drop(store);
    cursor.finish(matches, false)
}

fn eq_ci(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .all(|(left, right)| left.eq_ignore_ascii_case(&right))
}
