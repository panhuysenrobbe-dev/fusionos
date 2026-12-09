//! Phase 3 Procedural rule editor built from Phase 2 UI primitives.
//!
//! The only UI-owned data is the unconfirmed draft, focus, and status text.
//! Saving writes the canonical Procedural store and registers/replaces a typed
//! Commit 5 trigger. Evaluation, enablement, confirmation, dispatch, and the
//! fire log remain entirely in that runtime; this module never evaluates rules.

use super::app::UiEvent;
use super::compositor::Rect;
use super::font_ui::{self, Weight};
use super::metrics;
use super::settings;
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use crate::agent::egress::MemoryLayer;
use crate::agent::memory::procedural::{self, ProceduralError, Rule};
use crate::agent::proactivity::triggers::{
    self, Condition, PlanStep, Scope, Trigger, TriggerError,
};
use crate::agent::wire::mock_server::PlanStepKind;
use crate::spinlock::IrqSpinLock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_INPUT_CHARS: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleScope {
    Time,
    Location,
    AppState,
    Memory(MemoryLayer),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditField {
    Condition,
    Action,
    AppId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleDraft {
    pub id: Option<u32>,
    pub scope: RuleScope,
    pub app_id: String,
    pub condition: String,
    pub action_kind: PlanStepKind,
    pub action: String,
    pub enabled: bool,
}

impl RuleDraft {
    fn new() -> Self {
        Self {
            id: None,
            scope: RuleScope::Time,
            app_id: String::new(),
            condition: String::from("0"),
            action_kind: PlanStepKind::Respond,
            action: String::new(),
            enabled: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditorSnapshot {
    pub draft: RuleDraft,
    pub focus: EditField,
    pub status: String,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorError {
    Procedural(ProceduralError),
    Trigger(TriggerError),
    InvalidCondition,
    InvalidAction,
}

impl From<ProceduralError> for EditorError {
    fn from(error: ProceduralError) -> Self {
        Self::Procedural(error)
    }
}

impl From<TriggerError> for EditorError {
    fn from(error: TriggerError) -> Self {
        Self::Trigger(error)
    }
}

struct Editor {
    draft: RuleDraft,
    focus: EditField,
    status: String,
}

static EDITOR: IrqSpinLock<Editor> = IrqSpinLock::new(Editor {
    draft: RuleDraft {
        id: None,
        scope: RuleScope::Time,
        app_id: String::new(),
        condition: String::new(),
        action_kind: PlanStepKind::Respond,
        action: String::new(),
        enabled: false,
    },
    focus: EditField::Condition,
    status: String::new(),
});

#[derive(Clone, Copy, Debug)]
pub struct EditorLayout {
    pub scopes: [Rect; 4],
    pub layers: [Rect; 6],
    pub app_id: Rect,
    pub condition: Rect,
    pub action: Rect,
    pub enabled: Rect,
    pub save: Rect,
    pub rows: [Rect; 3],
}

pub fn layout(w: u32, h: u32) -> EditorLayout {
    let m = metrics::for_screen(w, h);
    let width = (w as i32 - 2 * m.margin).max(1) as u32;
    let scope_w = width.saturating_sub(3 * m.gap as u32) / 4;
    let scopes = core::array::from_fn(|index| {
        Rect::new(
            m.margin + index as i32 * (scope_w as i32 + m.gap),
            5 * m.gap,
            scope_w,
            m.suggest_h as u32,
        )
    });
    let layer_y = scopes[0].y + m.suggest_h + m.gap;
    let layer_w = width.saturating_sub(5 * m.gap as u32) / 6;
    let layers = core::array::from_fn(|index| {
        Rect::new(
            m.margin + index as i32 * (layer_w as i32 + m.gap),
            layer_y,
            layer_w,
            m.suggest_h as u32,
        )
    });
    let app_id = Rect::new(
        m.margin,
        layer_y + m.suggest_h + m.gap,
        width,
        m.prompt_h as u32,
    );
    let condition = Rect::new(
        m.margin,
        app_id.y + m.prompt_h + m.gap,
        width,
        m.prompt_h as u32,
    );
    let action = Rect::new(
        m.margin,
        condition.y + m.prompt_h + m.gap,
        width,
        m.prompt_h as u32,
    );
    let button_y = action.y + m.prompt_h + m.gap;
    let half = width.saturating_sub(m.gap as u32) / 2;
    let enabled = Rect::new(m.margin, button_y, half, m.option_row_h as u32);
    let save = Rect::new(
        enabled.x + half as i32 + m.gap,
        button_y,
        half,
        m.option_row_h as u32,
    );
    // Rule rows follow the action buttons; on short screens only the rows
    // that fully fit are interactive/painted. This prevents bottom-anchored
    // rows from overdrawing Save or receiving its tap events.
    let rows_y = button_y + m.option_row_h + m.gap;
    let rows_bottom = h as i32 - m.margin;
    let rows = core::array::from_fn(|index| {
        let y = rows_y + index as i32 * (m.option_row_h + m.gap);
        let height = if y + m.option_row_h <= rows_bottom {
            m.option_row_h as u32
        } else {
            0
        };
        Rect::new(m.margin, y, width, height)
    });
    EditorLayout {
        scopes,
        layers,
        app_id,
        condition,
        action,
        enabled,
        save,
        rows,
    }
}

pub fn reset() {
    *EDITOR.lock() = Editor {
        draft: RuleDraft::new(),
        focus: EditField::Condition,
        status: String::new(),
    };
    changed();
}

pub fn begin_create() {
    let mut editor = EDITOR.lock();
    editor.draft = RuleDraft::new();
    editor.focus = EditField::Condition;
    editor.status = String::from("Creating a disabled rule; enable explicitly to fire");
    drop(editor);
    changed();
}

pub fn begin_edit(id: u32) -> Result<(), EditorError> {
    let trigger = triggers::trigger(&trigger_id(id)).ok_or(TriggerError::NotFound)?;
    let (scope, app_id, condition) = draft_condition(&trigger.condition);
    let action = trigger
        .action
        .args
        .iter()
        .map(|(_, value)| value.as_str())
        .collect::<Vec<_>>()
        .join("|");
    let mut editor = EDITOR.lock();
    editor.draft = RuleDraft {
        id: Some(id),
        scope,
        app_id,
        condition,
        action_kind: trigger.action.kind,
        action,
        enabled: trigger.enabled(),
    };
    editor.focus = EditField::Condition;
    editor.status = format!("Editing Procedural rule {id}");
    drop(editor);
    changed();
    Ok(())
}

pub fn snapshot() -> EditorSnapshot {
    let editor = EDITOR.lock();
    EditorSnapshot {
        draft: editor.draft.clone(),
        focus: editor.focus,
        status: editor.status.clone(),
        rules: procedural::list().0,
    }
}

pub fn set_scope(scope: RuleScope) {
    EDITOR.lock().draft.scope = scope;
    changed();
}

pub fn set_app_id(text: &str) {
    EDITOR.lock().draft.app_id = bounded(text);
    changed();
}

pub fn set_condition(text: &str) {
    EDITOR.lock().draft.condition = bounded(text);
    changed();
}

pub fn set_action_kind(kind: PlanStepKind) {
    EDITOR.lock().draft.action_kind = kind;
    changed();
}

pub fn set_action(text: &str) {
    EDITOR.lock().draft.action = bounded(text);
    changed();
}

pub fn set_enabled(enabled: bool) {
    EDITOR.lock().draft.enabled = enabled;
    changed();
}

pub fn focus(field: EditField) {
    EDITOR.lock().focus = field;
    changed();
}

pub fn save(now_ms: u64) -> Result<u32, EditorError> {
    let result = save_inner(now_ms);
    let mut editor = EDITOR.lock();
    editor.status = match result {
        Ok(id) => format!("Saved Procedural rule {id} and Commit 5 trigger"),
        Err(error) => format!("Rule not saved: {:?}", error),
    };
    drop(editor);
    changed();
    result
}

fn save_inner(now_ms: u64) -> Result<u32, EditorError> {
    let draft = EDITOR.lock().draft.clone();
    let (scope, condition) = build_condition(&draft)?;
    let action = build_action(&draft)?;
    let condition_text = canonical_condition(&draft);
    let action_text = canonical_action(&draft);
    let mut trigger = Trigger::new("rule-preview", scope, condition, action);
    if draft.enabled {
        trigger.enable();
    }

    if let Some(id) = draft.id {
        trigger.id = trigger_id(id);
        let previous = triggers::trigger(&trigger.id).ok_or(TriggerError::NotFound)?;
        triggers::replace(trigger.clone())?;
        if let Err(error) =
            procedural::update_rule(id, &condition_text, &action_text, draft.enabled, now_ms)
        {
            let _ = triggers::replace(previous);
            return Err(EditorError::Procedural(error));
        }
        return Ok(id);
    }

    let id = procedural::add_rule(&condition_text, &action_text, now_ms)?;
    trigger.id = trigger_id(id);
    if let Err(error) = triggers::register(trigger) {
        let _ = procedural::remove_rule(id);
        return Err(EditorError::Trigger(error));
    }
    procedural::update_rule(id, &condition_text, &action_text, draft.enabled, now_ms)?;
    Ok(id)
}

fn build_condition(draft: &RuleDraft) -> Result<(Scope, Condition), EditorError> {
    let text = draft.condition.trim();
    if text.is_empty() {
        return Err(EditorError::InvalidCondition);
    }
    Ok(match draft.scope {
        RuleScope::Time => {
            let at_ms = text.parse().map_err(|_| EditorError::InvalidCondition)?;
            (Scope::Time, Condition::time_at_or_after(at_ms))
        }
        RuleScope::Location => (Scope::Location, Condition::location_is(text)),
        RuleScope::AppState => {
            if draft.app_id.trim().is_empty() {
                return Err(EditorError::InvalidCondition);
            }
            (
                Scope::AppState,
                Condition::app_state_is(draft.app_id.trim(), text),
            )
        }
        RuleScope::Memory(layer) => (
            Scope::Memory(layer),
            Condition::memory_contains(layer, text),
        ),
    })
}

fn build_action(draft: &RuleDraft) -> Result<PlanStep, EditorError> {
    let text = draft.action.trim();
    let step = PlanStep::new(draft.action_kind);
    Ok(match draft.action_kind {
        PlanStepKind::OpenApp => step.with_arg("app_id", text),
        PlanStepKind::ReadClipboard => step,
        PlanStepKind::WriteClipboard | PlanStepKind::Respond => step.with_arg("text", text),
        PlanStepKind::QueryMemory => step.with_arg("text", text),
        PlanStepKind::NavigateTo => step.with_arg("destination", text),
        PlanStepKind::SendIntent => {
            let mut parts = text.splitn(3, '|');
            let app_id = parts.next().unwrap_or("");
            let intent = parts.next().ok_or(EditorError::InvalidAction)?;
            let payload = parts.next().ok_or(EditorError::InvalidAction)?;
            if app_id.is_empty() || intent.is_empty() {
                return Err(EditorError::InvalidAction);
            }
            step.with_arg("app_id", app_id)
                .with_arg("intent_name", intent)
                .with_arg("payload", payload)
        }
        PlanStepKind::ScreenTap | PlanStepKind::ScreenSwipe | PlanStepKind::ScreenKey => {
            return Err(EditorError::InvalidAction);
        }
    })
}

fn canonical_condition(draft: &RuleDraft) -> String {
    match draft.scope {
        RuleScope::Time => format!("time >= {}", draft.condition.trim()),
        RuleScope::Location => format!("location = {}", draft.condition.trim()),
        RuleScope::AppState => format!("app {} = {}", draft.app_id.trim(), draft.condition.trim()),
        RuleScope::Memory(layer) => {
            format!("{} contains {}", layer.wire_name(), draft.condition.trim())
        }
    }
}

fn canonical_action(draft: &RuleDraft) -> String {
    if draft.action_kind == PlanStepKind::ReadClipboard {
        String::from("read_clipboard")
    } else {
        format!("{}: {}", draft.action_kind.as_str(), draft.action.trim())
    }
}

fn draft_condition(condition: &Condition) -> (RuleScope, String, String) {
    match condition {
        Condition::TimeAtOrAfter { at_ms } => (RuleScope::Time, String::new(), format!("{at_ms}")),
        Condition::LocationIs { location } => {
            (RuleScope::Location, String::new(), location.clone())
        }
        Condition::AppStateIs { app_id, state } => {
            (RuleScope::AppState, app_id.clone(), state.clone())
        }
        Condition::MemoryContains { layer, text } => {
            (RuleScope::Memory(*layer), String::new(), text.clone())
        }
    }
}

fn trigger_id(id: u32) -> String {
    format!("rule-{id}")
}

fn bounded(text: &str) -> String {
    text.chars().take(MAX_INPUT_CHARS).collect()
}

pub fn handle_event(event: UiEvent, now_ms: u64) -> bool {
    match event {
        UiEvent::Key('\u{8}') => {
            let mut editor = EDITOR.lock();
            match editor.focus {
                EditField::Condition => {
                    editor.draft.condition.pop();
                }
                EditField::Action => {
                    editor.draft.action.pop();
                }
                EditField::AppId => {
                    editor.draft.app_id.pop();
                }
            }
        }
        UiEvent::Key('\n') => {
            let _ = save(now_ms);
        }
        UiEvent::Key(character) if !character.is_control() => {
            let mut editor = EDITOR.lock();
            let value = match editor.focus {
                EditField::Condition => &mut editor.draft.condition,
                EditField::Action => &mut editor.draft.action,
                EditField::AppId => &mut editor.draft.app_id,
            };
            if value.chars().count() < MAX_INPUT_CHARS {
                value.push(character);
            }
        }
        UiEvent::Tap { x, y } => {
            let Some((w, h)) = super::compositor::screen_dims() else {
                return false;
            };
            let lay = layout(w, h);
            let snapshot = snapshot();
            for (index, scope) in [
                RuleScope::Time,
                RuleScope::Location,
                RuleScope::AppState,
                RuleScope::Memory(MemoryLayer::Facts),
            ]
            .iter()
            .copied()
            .enumerate()
            {
                if lay.scopes[index].contains(x, y) {
                    set_scope(scope);
                    return true;
                }
            }
            for (index, layer) in MemoryLayer::ALL.iter().copied().enumerate() {
                if lay.layers[index].contains(x, y) {
                    set_scope(RuleScope::Memory(layer));
                    return true;
                }
            }
            if lay.app_id.contains(x, y) {
                focus(EditField::AppId);
            } else if lay.condition.contains(x, y) {
                focus(EditField::Condition);
            } else if lay.action.contains(x, y) {
                focus(EditField::Action);
            } else if lay.enabled.contains(x, y) {
                set_enabled(!snapshot.draft.enabled);
            } else if lay.save.contains(x, y) {
                let _ = save(now_ms);
            } else if let Some((index, _)) = lay
                .rows
                .iter()
                .enumerate()
                .find(|(_, row)| row.contains(x, y))
            {
                if let Some(rule) = snapshot.rules.get(index) {
                    let _ = begin_edit(rule.id);
                }
            } else {
                return false;
            }
        }
        _ => return false,
    }
    changed();
    true
}

pub fn render(target: &mut SurfaceMut) {
    let snapshot = snapshot();
    let lay = layout(target.width, target.height);
    let m = metrics::for_screen(target.width, target.height);
    text::draw_text(
        target,
        m.margin,
        m.gap,
        font_ui::DISPLAY,
        Weight::Medium,
        settings::token_color(Token::TextPrimary),
        "Procedural rules",
    );
    for (index, label) in ["Time", "Location", "App", "Memory"].iter().enumerate() {
        let active = index == scope_index(snapshot.draft.scope);
        button(target, lay.scopes[index], label, active);
    }
    for (index, layer) in MemoryLayer::ALL.iter().copied().enumerate() {
        button(
            target,
            lay.layers[index],
            layer.wire_name(),
            snapshot.draft.scope == RuleScope::Memory(layer),
        );
    }
    field(
        target,
        lay.app_id,
        "App scope",
        &snapshot.draft.app_id,
        snapshot.focus == EditField::AppId,
    );
    field(
        target,
        lay.condition,
        "Condition",
        &snapshot.draft.condition,
        snapshot.focus == EditField::Condition,
    );
    field(
        target,
        lay.action,
        snapshot.draft.action_kind.as_str(),
        &snapshot.draft.action,
        snapshot.focus == EditField::Action,
    );
    button(
        target,
        lay.enabled,
        if snapshot.draft.enabled {
            "Enabled"
        } else {
            "Disabled"
        },
        snapshot.draft.enabled,
    );
    button(target, lay.save, "Save rule", true);
    for (index, row) in lay.rows.iter().copied().enumerate() {
        if row.h == 0 {
            continue;
        }
        target.fill_rect(
            row.x,
            row.y,
            row.w,
            row.h,
            settings::token_color(Token::Surface),
        );
        let line = snapshot.rules.get(index).map_or_else(
            || snapshot.status.clone(),
            |rule| format!("#{} {} -> {}", rule.id, rule.condition, rule.action),
        );
        text::draw_text(
            target,
            row.x + m.gap / 2,
            row.y + m.gap / 2,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            &line,
        );
    }
}

fn scope_index(scope: RuleScope) -> usize {
    match scope {
        RuleScope::Time => 0,
        RuleScope::Location => 1,
        RuleScope::AppState => 2,
        RuleScope::Memory(_) => 3,
    }
}

fn field(target: &mut SurfaceMut, rect: Rect, label: &str, value: &str, active: bool) {
    let m = metrics::for_screen(target.width, target.height);
    target.fill_rect(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        settings::token_color(if active {
            Token::BgElevated
        } else {
            Token::Surface
        }),
    );
    text::draw_text(
        target,
        rect.x + m.gap / 2,
        rect.y + m.gap / 2,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        &format!("{label}: {value}"),
    );
}

fn button(target: &mut SurfaceMut, rect: Rect, label: &str, active: bool) {
    let m = metrics::for_screen(target.width, target.height);
    target.fill_rect(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        settings::token_color(if active {
            Token::Accent
        } else {
            Token::Surface
        }),
    );
    text::draw_text(
        target,
        rect.x + m.gap / 2,
        rect.y + m.gap / 2,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(if active {
            Token::AccentContrast
        } else {
            Token::TextSecondary
        }),
        label,
    );
}

fn changed() {
    super::home::mark_dirty();
    if let Some((w, h)) = super::compositor::screen_dims() {
        super::compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}
