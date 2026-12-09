//! Conversation: one shared cross-tier log with session and persistent views.
//!
//! Both tiers read this same store. There is no second cloud or local log.
//! Sensitive writes remain in the local consent modal until the user answers;
//! an unanswered modal resolves to session-only after 30 seconds.
//!
//! Spec conflict resolution: "both models receive session_entries()" conflicts
//! with "Sensitive never reaches DeepSeek unless the user says keep". The
//! stricter privacy rule wins for the cloud read/wire projection: unapproved
//! Sensitive entries stay visible locally but are withheld from Cloud. The
//! canonical session_entries() view itself is never split or duplicated.

use super::{contains_ci, cursor, LayerOutput, MemoryMatch, MemoryResult, Query, QueryControl};
use crate::agent::egress::{self, MemoryLayer};
use crate::spinlock::IrqSpinLock;
use crate::ui::conversation_consent;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

pub const CONSENT_TIMEOUT_MS: u64 = 30_000;
pub const SCHEMA_VERSION_V2: &str = "agent.wire.v2";
pub const SCHEMA_V2_JSON: &str = include_str!("../wire/v2.json");
const MAX_ENTRIES: usize = 256;
const MAX_TEXT_BYTES: usize = 4_096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tier {
    Local,
    Cloud,
}

impl Tier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Cloud => "cloud",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sensitivity {
    Public,
    Sensitive,
}

impl Sensitivity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Sensitive => "sensitive",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConversationEntry {
    pub id: u64,
    pub tier: Tier,
    pub role: Role,
    pub text: String,
    pub timestamp: u64,
    pub sensitivity: Sensitivity,
    pub persist: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteOutcome {
    Written(u64),
    AwaitingConsent(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConversationError {
    Disabled,
    InvalidInput,
    Full,
    NotFound,
    ConsentUnavailable,
}

struct Store {
    entries: Vec<ConversationEntry>,
    next_id: u64,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    entries: Vec::new(),
    next_id: 1,
});

pub fn reset() {
    *STORE.lock() = Store {
        entries: Vec::new(),
        next_id: 1,
    };
    conversation_consent::reset();
}

fn enabled() -> Result<(), ConversationError> {
    if egress::memory_gate(MemoryLayer::Conversation) {
        Ok(())
    } else {
        Err(ConversationError::Disabled)
    }
}

/// Deterministic local-only keyword rules. This is the no-std equivalent of a
/// small case-insensitive keyword regex; no model or network classifier exists.
pub fn classify(text: &str) -> Sensitivity {
    const SENSITIVE_PATTERNS: &[&str] = &[
        // Health.
        "health",
        "doctor",
        "hospital",
        "medication",
        "diagnosis",
        "symptom",
        // Finance.
        "finance",
        "bank",
        "payment",
        "credit card",
        "account number",
        "salary",
        "invoice",
        // Legal.
        "legal",
        "lawsuit",
        "attorney",
        "lawyer",
        "court",
        "contract",
        // Credentials and secrets.
        "password",
        "passwd",
        "credential",
        "api key",
        "secret",
        "token",
        "private key",
        "social security",
    ];
    if SENSITIVE_PATTERNS
        .iter()
        .any(|pattern| contains_ci(text, pattern))
    {
        Sensitivity::Sensitive
    } else {
        Sensitivity::Public
    }
}

/// Submit one turn. Public turns persist by default. A Sensitive turn allocates
/// its ID but is not inserted into the log until consent resolves the write.
pub fn write(
    tier: Tier,
    role: Role,
    text: &str,
    timestamp: u64,
) -> Result<WriteOutcome, ConversationError> {
    enabled()?;
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return Err(ConversationError::InvalidInput);
    }
    let sensitivity = classify(text);
    let id = {
        let mut store = STORE.lock();
        if store.entries.len() >= MAX_ENTRIES {
            return Err(ConversationError::Full);
        }
        let id = store.next_id;
        store.next_id = store.next_id.wrapping_add(1).max(1);
        id
    };
    let entry = ConversationEntry {
        id,
        tier,
        role,
        text: String::from(text),
        timestamp,
        sensitivity,
        persist: sensitivity == Sensitivity::Public,
    };
    if sensitivity == Sensitivity::Sensitive {
        conversation_consent::request(entry, timestamp)
            .map_err(|_| ConversationError::ConsentUnavailable)?;
        Ok(WriteOutcome::AwaitingConsent(id))
    } else {
        insert(entry)?;
        Ok(WriteOutcome::Written(id))
    }
}

fn insert(entry: ConversationEntry) -> Result<u64, ConversationError> {
    let mut store = STORE.lock();
    if store.entries.len() >= MAX_ENTRIES {
        return Err(ConversationError::Full);
    }
    let id = entry.id;
    store.entries.push(entry);
    Ok(id)
}

/// Called only by the consent modal after it has removed the pending local
/// request. Checking the gate again ensures a disable during consent blocks the
/// delayed write as well as new submissions.
pub(crate) fn resolve_consent(
    mut entry: ConversationEntry,
    persist: bool,
) -> Result<u64, ConversationError> {
    enabled()?;
    if entry.sensitivity != Sensitivity::Sensitive {
        return Err(ConversationError::InvalidInput);
    }
    entry.persist = persist;
    insert(entry)
}

/// Everything in the canonical current-session view, including persist:false.
/// Persistent survivors loaded by end_session become part of the new session's
/// readable context; there is still only one underlying Vec.
pub fn session_entries() -> Vec<ConversationEntry> {
    STORE.lock().entries.clone()
}

/// A filter over the same storage, never a second persistent log.
pub fn persistent_entries() -> Vec<ConversationEntry> {
    STORE
        .lock()
        .entries
        .iter()
        .filter(|entry| entry.persist)
        .cloned()
        .collect()
}

/// Read the shared session view for one serving tier. Cloud receives the same
/// entries except unapproved Sensitive turns, which the stricter privacy rule
/// keeps on-device until the user has explicitly chosen Keep.
pub fn read_for_tier(tier: Tier) -> Vec<ConversationEntry> {
    let entries = session_entries();
    match tier {
        Tier::Local => entries,
        Tier::Cloud => entries
            .into_iter()
            .filter(|entry| entry.sensitivity == Sensitivity::Public || entry.persist)
            .collect(),
    }
}

/// End the simulated session by dropping session-only entries. Pending consent
/// is cancelled without writing. Surviving persistent entries remain in the one
/// store and are readable in the next session.
pub fn end_session() {
    STORE.lock().entries.retain(|entry| entry.persist);
    conversation_consent::reset();
}

/// Retroactive opt-out is gate-independent: disabling new writes must never
/// prevent a user from making an existing entry non-persistent.
pub fn opt_out(id: u64) -> Result<ConversationEntry, ConversationError> {
    let mut store = STORE.lock();
    let entry = store
        .entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or(ConversationError::NotFound)?;
    entry.persist = false;
    Ok(entry.clone())
}

pub fn get(id: u64) -> Result<ConversationEntry, ConversationError> {
    STORE
        .lock()
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .cloned()
        .ok_or(ConversationError::NotFound)
}

/// R4 inspection deletes the actual record, not merely its persistence flag.
/// This cleanup is gate-independent and immediately affects every tier view.
pub fn remove(id: u64) -> Result<ConversationEntry, ConversationError> {
    let mut store = STORE.lock();
    let index = store
        .entries
        .iter()
        .position(|entry| entry.id == id)
        .ok_or(ConversationError::NotFound)?;
    Ok(store.entries.remove(index))
}

/// Wire v2's memory_conversation array. A disabled user gate emits an empty
/// array while session_entries() and the Memory Browser retain existing data.
pub fn memory_conversation_json(tier: Tier) -> String {
    if !egress::memory_gate(MemoryLayer::Conversation) {
        return String::from("[]");
    }
    let entries = read_for_tier(tier);
    let mut output = String::from("[");
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        write!(
            output,
            "{{\"id\":{},\"tier\":\"{}\",\"role\":\"{}\",\"text\":",
            entry.id,
            entry.tier.as_str(),
            entry.role.as_str(),
        )
        .expect("writing to String cannot fail");
        write_json_string(&mut output, &entry.text);
        write!(
            output,
            ",\"timestamp\":{},\"sensitivity\":\"{}\",\"persist\":{}}}",
            entry.timestamp,
            entry.sensitivity.as_str(),
            entry.persist,
        )
        .expect("writing to String cannot fail");
    }
    output.push(']');
    output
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

/// Generic local memory queries search the same session view. Both-tier model
/// reads use read_for_tier directly; this is not router/model integration.
pub(crate) fn query_timed(query: &Query<'_>, control: &QueryControl) -> LayerOutput {
    let mut cursor = cursor(control);
    let mut matches = Vec::new();
    let store = STORE.lock();
    for entry in &store.entries {
        if !cursor.admit() {
            break;
        }
        if contains_ci(&entry.text, query.text)
            || contains_ci(entry.tier.as_str(), query.text)
            || contains_ci(entry.role.as_str(), query.text)
        {
            matches.push(MemoryMatch::new(
                MemoryLayer::Conversation,
                MemoryResult::Conversation(entry.clone()),
            ));
        }
    }
    drop(store);
    cursor.finish(matches, false)
}
