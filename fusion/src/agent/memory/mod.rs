//! Six independently gated memory layers and their fixed-order query router.
//!
//! Timing is injected as a deterministic per-record cost. Early-kernel tests do
//! not need a wall clock to prove the 50 ms contract: a layer stops admitting
//! records at its budget, returns the matches already gathered, and the router
//! still queries the next enabled layer. A cost of zero is the normal bounded
//! scan used by current in-memory fixtures.

use crate::agent::egress::{self, MemoryLayer};
use alloc::string::String;
use alloc::vec::Vec;

pub mod content;
pub mod conversation;
pub mod facts;
pub mod intent;
pub mod procedural;
pub mod working;

pub const LAYER_BUDGET_MS: u64 = 50;
pub const SHORT_CIRCUIT_CONFIDENCE_MILLI: u16 = 800;
pub const QUERY_ORDER: [MemoryLayer; 6] = [
    MemoryLayer::Procedural,
    MemoryLayer::Facts,
    MemoryLayer::Working,
    MemoryLayer::Content,
    MemoryLayer::Intent,
    MemoryLayer::Conversation,
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Query<'a> {
    pub text: &'a str,
    pub intent: &'a str,
    pub app: &'a str,
}

impl<'a> Query<'a> {
    pub const fn new(text: &'a str, intent: &'a str, app: &'a str) -> Self {
        Self { text, intent, app }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemoryResult {
    Conversation(conversation::ConversationEntry),
    Fact(facts::Fact),
    Content(content::ContentItem),
    Intent(intent::IntentItem),
    Working(working::WorkingTask),
    Procedural(procedural::ProceduralMatch),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryMatch {
    pub layer: MemoryLayer,
    pub result: MemoryResult,
}

impl MemoryMatch {
    pub(crate) fn new(layer: MemoryLayer, result: MemoryResult) -> Self {
        Self { layer, result }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerReport {
    pub layer: MemoryLayer,
    pub queried: bool,
    pub disabled: bool,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    pub match_count: usize,
}

impl LayerReport {
    const fn new(layer: MemoryLayer) -> Self {
        Self {
            layer,
            queried: false,
            disabled: false,
            timed_out: false,
            elapsed_ms: 0,
            match_count: 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryReport {
    pub matches: Vec<MemoryMatch>,
    pub layers: [LayerReport; 6],
    pub partial: bool,
    pub short_circuited: bool,
}

impl QueryReport {
    fn new() -> Self {
        Self {
            matches: Vec::new(),
            layers: core::array::from_fn(|index| LayerReport::new(QUERY_ORDER[index])),
            partial: false,
            short_circuited: false,
        }
    }

    pub fn layer(&self, layer: MemoryLayer) -> LayerReport {
        self.layers
            .iter()
            .copied()
            .find(|report| report.layer == layer)
            .unwrap_or_else(|| LayerReport::new(layer))
    }
}

/// Deterministic scan costs, in milliseconds per record examined. These values
/// model slow storage in tests; they do not pretend to measure host wall time.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QueryCosts {
    pub procedural_ms: u64,
    pub facts_ms: u64,
    pub working_ms: u64,
    pub content_ms: u64,
    pub intent_ms: u64,
    pub conversation_ms: u64,
}

impl QueryCosts {
    fn get(self, layer: MemoryLayer) -> u64 {
        match layer {
            MemoryLayer::Procedural => self.procedural_ms,
            MemoryLayer::Facts => self.facts_ms,
            MemoryLayer::Working => self.working_ms,
            MemoryLayer::Content => self.content_ms,
            MemoryLayer::Intent => self.intent_ms,
            MemoryLayer::Conversation => self.conversation_ms,
        }
    }
}

pub(crate) struct QueryControl {
    item_cost_ms: u64,
}

impl QueryControl {
    pub(crate) const fn new(item_cost_ms: u64) -> Self {
        Self { item_cost_ms }
    }
}

pub(crate) struct Cursor {
    item_cost_ms: u64,
    elapsed_ms: u64,
    timed_out: bool,
}

impl Cursor {
    fn new(control: &QueryControl) -> Self {
        Self {
            item_cost_ms: control.item_cost_ms,
            elapsed_ms: 0,
            timed_out: false,
        }
    }

    /// Admit one record only when its complete simulated scan fits the budget.
    /// Earlier matches remain available, which is the required partial result.
    pub(crate) fn admit(&mut self) -> bool {
        if self.elapsed_ms >= LAYER_BUDGET_MS {
            self.timed_out = true;
            return false;
        }
        self.elapsed_ms = self.elapsed_ms.saturating_add(self.item_cost_ms);
        if self.elapsed_ms > LAYER_BUDGET_MS {
            self.timed_out = true;
            return false;
        }
        true
    }

    fn finish(self, matches: Vec<MemoryMatch>, short_circuit: bool) -> LayerOutput {
        LayerOutput {
            matches,
            short_circuit,
            timed_out: self.timed_out,
            elapsed_ms: self.elapsed_ms,
        }
    }
}

pub(crate) struct LayerOutput {
    pub(crate) matches: Vec<MemoryMatch>,
    pub(crate) short_circuit: bool,
    pub(crate) timed_out: bool,
    pub(crate) elapsed_ms: u64,
}

pub(crate) fn cursor(control: &QueryControl) -> Cursor {
    Cursor::new(control)
}

pub(crate) fn contains_ci(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    let (haystack, needle) = (haystack.as_bytes(), needle.as_bytes());
    needle.len() <= haystack.len()
        && haystack.windows(needle.len()).any(|window| {
            window
                .iter()
                .zip(needle)
                .all(|(left, right)| left.eq_ignore_ascii_case(right))
        })
}

/// Query every enabled layer in the required order with unthrottled scans.
pub fn query(query: Query<'_>) -> QueryReport {
    query_with_costs(query, QueryCosts::default())
}

/// Query with deterministic per-record costs. Procedural confidence >= 0.8
/// short-circuits the complete router, so no Fact lookup occurs in that case.
pub fn query_with_costs(query: Query<'_>, costs: QueryCosts) -> QueryReport {
    let mut report = QueryReport::new();
    for index in 0..QUERY_ORDER.len() {
        let layer = QUERY_ORDER[index];
        if !egress::memory_gate(layer) {
            report.layers[index].disabled = true;
            continue;
        }
        let control = QueryControl::new(costs.get(layer));
        let output = match layer {
            MemoryLayer::Procedural => procedural::query_timed(&query, &control),
            MemoryLayer::Facts => facts::query_timed(&query, &control),
            MemoryLayer::Working => working::query_timed(&query, &control),
            MemoryLayer::Content => content::query_timed(&query, &control),
            MemoryLayer::Intent => intent::query_timed(&query, &control),
            MemoryLayer::Conversation => conversation::query_timed(&query, &control),
        };
        report.layers[index].queried = true;
        report.layers[index].timed_out = output.timed_out;
        report.layers[index].elapsed_ms = output.elapsed_ms;
        report.layers[index].match_count = output.matches.len();
        report.partial |= output.timed_out;
        report.matches.extend(output.matches);
        if output.short_circuit {
            report.short_circuited = true;
            break;
        }
    }
    report
}

/// Clear layer data between tests or an explicit product reset. Gate values
/// remain owned by Commit 0 and are deliberately not changed here.
pub fn reset() {
    conversation::reset();
    facts::reset();
    content::reset();
    intent::reset();
    working::reset();
    procedural::reset();
}

/// Return one layer's canonical name for logs and the later memory browser.
pub fn layer_name(layer: MemoryLayer) -> &'static str {
    layer.wire_name()
}

/// Allocate a lowercase token without splitting UTF-8 bytes inside a char.
pub(crate) fn ascii_lowercase(token: &str) -> String {
    let mut out = String::new();
    for character in token.chars() {
        out.extend(character.to_lowercase());
    }
    out
}
