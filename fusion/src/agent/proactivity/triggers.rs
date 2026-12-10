//! YOYO-style `if CONDITION then ACTION` triggers with scoped permissions.
//!
//! A trigger starts disabled and has exactly one explicit condition scope.
//! Evaluation reads only that scope: caller-supplied time, mocked location,
//! caller-supplied app state, or one enabled memory layer. The action is a
//! registry-backed wire `plan_step`; None/Local effects may fire unattended,
//! while External effects remain pending until confirmation at fire time.
//!
//! The bounded fire log is the memory-browser data source. It records every
//! dispatch, including a dispatch whose tool later returns an error, but never
//! records a disabled, unmatched, declined, or merely pending trigger.

use crate::agent::egress::{self, MemoryLayer};
use crate::agent::memory::{
    content, conversation, facts, intent, procedural, working, Query, QueryControl,
};
use crate::agent::tools::registry::{self, Confirmation, SideEffect, ToolError};
use crate::agent::wire::mock_server::{self, PlanStepKind};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_TRIGGERS: usize = 32;
const MAX_FIRE_RECORDS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Time,
    Location,
    AppState,
    Memory(MemoryLayer),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Condition {
    TimeAtOrAfter { at_ms: u64 },
    LocationIs { location: String },
    AppStateIs { app_id: String, state: String },
    MemoryContains { layer: MemoryLayer, text: String },
}

impl Condition {
    pub fn time_at_or_after(at_ms: u64) -> Self {
        Self::TimeAtOrAfter { at_ms }
    }

    pub fn location_is(location: &str) -> Self {
        Self::LocationIs {
            location: String::from(location),
        }
    }

    pub fn app_state_is(app_id: &str, state: &str) -> Self {
        Self::AppStateIs {
            app_id: String::from(app_id),
            state: String::from(state),
        }
    }

    pub fn memory_contains(layer: MemoryLayer, text: &str) -> Self {
        Self::MemoryContains {
            layer,
            text: String::from(text),
        }
    }

    pub const fn scope(&self) -> Scope {
        match self {
            Condition::TimeAtOrAfter { .. } => Scope::Time,
            Condition::LocationIs { .. } => Scope::Location,
            Condition::AppStateIs { .. } => Scope::AppState,
            Condition::MemoryContains { layer, .. } => Scope::Memory(*layer),
        }
    }

    fn valid(&self) -> bool {
        match self {
            Condition::TimeAtOrAfter { .. } => true,
            Condition::LocationIs { location } => !location.trim().is_empty(),
            Condition::AppStateIs { app_id, state } => {
                !app_id.trim().is_empty() && !state.trim().is_empty()
            }
            Condition::MemoryContains { text, .. } => !text.trim().is_empty(),
        }
    }
}

/// A typed wire plan step plus the arguments required by its registry tool.
/// Screen plan steps remain recognizable but are rejected at registration:
/// this runtime dispatches only through Commit 3's synchronous tool policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanStep {
    pub kind: PlanStepKind,
    pub args: Vec<(String, String)>,
}

impl PlanStep {
    pub fn new(kind: PlanStepKind) -> Self {
        Self {
            kind,
            args: Vec::new(),
        }
    }

    pub fn with_arg(mut self, key: &str, value: &str) -> Self {
        self.args.push((String::from(key), String::from(value)));
        self
    }

    fn side_effect(&self) -> Result<SideEffect, TriggerError> {
        registry::entry(self.kind.as_str())
            .map(|spec| spec.side_effects)
            .ok_or(TriggerError::UnsupportedAction)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trigger {
    pub id: String,
    pub scope: Scope,
    pub condition: Condition,
    pub action: PlanStep,
    enabled: bool,
    pending_confirmation: bool,
}

impl Trigger {
    /// Creation alone never grants execution. The caller must explicitly call
    /// `enable`, and the separately supplied scope must match the condition.
    pub fn new(id: &str, scope: Scope, condition: Condition, action: PlanStep) -> Self {
        Self {
            id: String::from(id),
            scope,
            condition,
            action,
            enabled: false,
            pending_confirmation: false,
        }
    }

    pub fn enable(&mut self) {
        self.enabled = true;
    }

    pub fn disable(&mut self) {
        self.enabled = false;
        self.pending_confirmation = false;
    }

    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    pub const fn pending_confirmation(&self) -> bool {
        self.pending_confirmation
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppState<'a> {
    pub app_id: &'a str,
    pub state: &'a str,
}

/// Mockable condition inputs. There is no wall-clock, GPS, or application
/// enumeration hidden in this runtime; production callers supply snapshots.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EvaluationContext<'a> {
    pub now_ms: u64,
    pub location: Option<&'a str>,
    pub app_state: Option<AppState<'a>>,
}

impl<'a> EvaluationContext<'a> {
    pub const fn new(now_ms: u64) -> Self {
        Self {
            now_ms,
            location: None,
            app_state: None,
        }
    }

    pub const fn with_location(mut self, location: &'a str) -> Self {
        self.location = Some(location);
        self
    }

    pub const fn with_app_state(mut self, app_id: &'a str, state: &'a str) -> Self {
        self.app_state = Some(AppState { app_id, state });
        self
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FireRecord {
    pub trigger_id: String,
    pub fired_at_ms: u64,
    pub condition: Condition,
    pub action: PlanStep,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Evaluation {
    NotMatched,
    AwaitingConfirmation,
    Declined,
    Fired(FireRecord),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriggerError {
    InvalidId,
    InvalidCondition,
    ScopeMismatch,
    UnsupportedAction,
    DuplicateId,
    NotFound,
    Disabled,
    Capacity,
    FireLogCapacity,
    LayerDisabled(MemoryLayer),
    NoPendingConfirmation,
    ActionFailed(ToolError),
}

static TRIGGERS: IrqSpinLock<Vec<Trigger>> = IrqSpinLock::new(Vec::new());
static FIRE_LOG: IrqSpinLock<Vec<FireRecord>> = IrqSpinLock::new(Vec::new());

fn validate(trigger: &Trigger) -> Result<(), TriggerError> {
    mock_server::validate_task_id(&trigger.id).map_err(|_| TriggerError::InvalidId)?;
    if !trigger.condition.valid() {
        return Err(TriggerError::InvalidCondition);
    }
    if trigger.scope != trigger.condition.scope() {
        return Err(TriggerError::ScopeMismatch);
    }
    trigger.action.side_effect()?;
    Ok(())
}

pub fn register(trigger: Trigger) -> Result<(), TriggerError> {
    validate(&trigger)?;
    let mut triggers = TRIGGERS.lock();
    if triggers.iter().any(|existing| existing.id == trigger.id) {
        return Err(TriggerError::DuplicateId);
    }
    if triggers.len() >= MAX_TRIGGERS {
        return Err(TriggerError::Capacity);
    }
    triggers.push(trigger);
    Ok(())
}

/// Commit 9 file-scope deviation: editing a Procedural rule replaces its typed
/// trigger in this same registry. Validation, scope checks, enablement,
/// confirmation, dispatch, and fire logging are not duplicated in the UI.
pub fn replace(trigger: Trigger) -> Result<(), TriggerError> {
    validate(&trigger)?;
    let mut triggers = TRIGGERS.lock();
    let existing = triggers
        .iter_mut()
        .find(|existing| existing.id == trigger.id)
        .ok_or(TriggerError::NotFound)?;
    *existing = trigger;
    Ok(())
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<(), TriggerError> {
    let mut triggers = TRIGGERS.lock();
    let trigger = triggers
        .iter_mut()
        .find(|trigger| trigger.id == id)
        .ok_or(TriggerError::NotFound)?;
    if enabled {
        trigger.enable();
    } else {
        trigger.disable();
    }
    Ok(())
}

pub fn trigger(id: &str) -> Option<Trigger> {
    TRIGGERS
        .lock()
        .iter()
        .find(|trigger| trigger.id == id)
        .cloned()
}

/// Commit 8 file-scope deviation: the Procedural browser must list every
/// registered trigger before it can toggle one. This clone is read-only;
/// enablement still changes exclusively through `set_enabled` below.
pub fn list() -> Vec<Trigger> {
    TRIGGERS.lock().clone()
}

/// Evaluate one trigger without any standing confirmation. An External action
/// can only become pending here; its tool is not called and no fire is logged.
pub fn evaluate(
    id: &str,
    context: EvaluationContext<'_>,
) -> Result<Evaluation, TriggerError> {
    evaluate_inner(id, context, Confirmation::NotProvided)
}

/// Resolve only a trigger that previously returned AwaitingConfirmation.
/// Confirmation is supplied to this dispatch and is never stored as consent.
pub fn confirm(
    id: &str,
    confirmation: Confirmation,
    context: EvaluationContext<'_>,
) -> Result<Evaluation, TriggerError> {
    let pending = trigger(id)
        .ok_or(TriggerError::NotFound)?
        .pending_confirmation;
    if !pending {
        return Err(TriggerError::NoPendingConfirmation);
    }
    match confirmation {
        Confirmation::NotProvided => Ok(Evaluation::AwaitingConfirmation),
        Confirmation::Declined => {
            set_pending(id, false)?;
            Ok(Evaluation::Declined)
        }
        Confirmation::Confirmed => {
            set_pending(id, false)?;
            evaluate_inner(id, context, Confirmation::Confirmed)
        }
    }
}

fn evaluate_inner(
    id: &str,
    context: EvaluationContext<'_>,
    confirmation: Confirmation,
) -> Result<Evaluation, TriggerError> {
    let trigger = trigger(id).ok_or(TriggerError::NotFound)?;
    if !trigger.enabled {
        return Err(TriggerError::Disabled);
    }
    if trigger.scope != trigger.condition.scope() {
        return Err(TriggerError::ScopeMismatch);
    }
    if !condition_matches(&trigger.condition, context)? {
        if trigger.pending_confirmation {
            set_pending(id, false)?;
        }
        return Ok(Evaluation::NotMatched);
    }
    if trigger.action.side_effect()? == SideEffect::External
        && confirmation == Confirmation::NotProvided
    {
        set_pending(id, true)?;
        return Ok(Evaluation::AwaitingConfirmation);
    }
    fire(&trigger, context.now_ms, confirmation)
}

fn condition_matches(
    condition: &Condition,
    context: EvaluationContext<'_>,
) -> Result<bool, TriggerError> {
    match condition {
        Condition::TimeAtOrAfter { at_ms } => Ok(context.now_ms >= *at_ms),
        Condition::LocationIs { location } => {
            Ok(context.location.is_some_and(|current| current == location))
        }
        Condition::AppStateIs { app_id, state } => Ok(context.app_state.is_some_and(|current| {
            current.app_id == app_id && current.state == state
        })),
        Condition::MemoryContains { layer, text } => {
            // This check precedes query_timed. A disabled layer therefore
            // cannot even increment its query counter or inspect one record.
            if !egress::memory_gate(*layer) {
                return Err(TriggerError::LayerDisabled(*layer));
            }
            let query = Query::new(text, "", "");
            let control = QueryControl::new(0);
            let output = match layer {
                MemoryLayer::Procedural => procedural::query_timed(&query, &control),
                MemoryLayer::Facts => facts::query_timed(&query, &control),
                MemoryLayer::Working => working::query_timed(&query, &control),
                MemoryLayer::Content => content::query_timed(&query, &control),
                MemoryLayer::Intent => intent::query_timed(&query, &control),
                MemoryLayer::Conversation => conversation::query_timed(&query, &control),
            };
            Ok(!output.matches.is_empty())
        }
    }
}

fn fire(
    trigger: &Trigger,
    now_ms: u64,
    confirmation: Confirmation,
) -> Result<Evaluation, TriggerError> {
    let record = FireRecord {
        trigger_id: trigger.id.clone(),
        fired_at_ms: now_ms,
        condition: trigger.condition.clone(),
        action: trigger.action.clone(),
    };
    {
        let mut log = FIRE_LOG.lock();
        // Refuse before dispatch rather than dropping history or firing an
        // action that the memory browser could not account for.
        if log.len() >= MAX_FIRE_RECORDS {
            return Err(TriggerError::FireLogCapacity);
        }
        log.push(record.clone());
    }
    set_pending(&trigger.id, false)?;

    let args: Vec<(&str, &str)> = trigger
        .action
        .args
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    match registry::execute(
        &trigger.id,
        trigger.action.kind.as_str(),
        &args,
        confirmation,
    ) {
        Ok(_) => Ok(Evaluation::Fired(record)),
        Err(error) => Err(TriggerError::ActionFailed(error)),
    }
}

fn set_pending(id: &str, pending: bool) -> Result<(), TriggerError> {
    let mut triggers = TRIGGERS.lock();
    let trigger = triggers
        .iter_mut()
        .find(|trigger| trigger.id == id)
        .ok_or(TriggerError::NotFound)?;
    trigger.pending_confirmation = pending;
    Ok(())
}

/// Browser-facing snapshot: every entry retains its structured condition and
/// action rather than flattening them into an ambiguous display string.
pub fn fire_log() -> Vec<FireRecord> {
    FIRE_LOG.lock().clone()
}

pub fn reset() {
    TRIGGERS.lock().clear();
    FIRE_LOG.lock().clear();
}
