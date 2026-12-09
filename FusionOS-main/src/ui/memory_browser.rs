//! Phase 3 Memory Browser: six live memory layers on Phase 2 primitives.
//!
//! Every snapshot reads the canonical memory stores; this module owns only tab,
//! search, and unconfirmed editor state. Working has no browser mutation API.
//! Procedural toggles dispatch through Commit 5, Fact writes stay staged until
//! Confirm, and Conversation rows support retroactive session-only opt-out.

use super::app::UiEvent;
use super::compositor::Rect;
use super::font_ui::{self, Weight};
use super::metrics;
use super::settings;
use super::surface::SurfaceMut;
use super::text;
use super::theme::Token;
use crate::agent::egress::MemoryLayer;
use crate::agent::execution::selector::PREFERENCE_DECAY_MS;
use crate::agent::memory::{
    self, content, conversation, facts, intent, procedural, working, MemoryResult, Query,
};
use crate::agent::proactivity::triggers::{self, TriggerError};
use crate::spinlock::IrqSpinLock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_INPUT_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserError {
    Fact(facts::FactError),
    Trigger(TriggerError),
    NoFactEditor,
    NoPendingFactWrite,
}

impl From<facts::FactError> for BrowserError {
    fn from(error: facts::FactError) -> Self {
        Self::Fact(error)
    }
}

impl From<TriggerError> for BrowserError {
    fn from(error: TriggerError) -> Self {
        Self::Trigger(error)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FactEdit {
    pub id: u32,
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserSnapshot {
    pub tab: MemoryLayer,
    pub search: String,
    pub lines: Vec<String>,
    pub pending_fact: Option<FactEdit>,
}

struct Browser {
    tab: MemoryLayer,
    search: String,
    editor: Option<FactEdit>,
    pending_fact: Option<FactEdit>,
}

impl Browser {
    const fn new() -> Self {
        Self {
            tab: MemoryLayer::Facts,
            search: String::new(),
            editor: None,
            pending_fact: None,
        }
    }
}

static BROWSER: IrqSpinLock<Browser> = IrqSpinLock::new(Browser::new());

#[derive(Clone, Copy, Debug)]
pub struct BrowserLayout {
    pub tabs: [Rect; 6],
    pub body: Rect,
    pub input: Rect,
    pub dialog: Rect,
    pub confirm: Rect,
    pub decline: Rect,
}

/// Geometry is shared by drawing, row hit-testing, and pixel assertions.
pub fn layout(w: u32, h: u32, tab: MemoryLayer) -> BrowserLayout {
    let m = metrics::for_screen(w, h);
    let tab_y = 5 * m.gap;
    let tab_w = (w as i32 - 2 * m.margin - 5 * m.gap).max(6) as u32 / 6;
    let tabs = core::array::from_fn(|index| {
        Rect::new(
            m.margin + index as i32 * (tab_w as i32 + m.gap),
            tab_y,
            tab_w,
            m.suggest_h as u32,
        )
    });
    let has_input = matches!(tab, MemoryLayer::Facts | MemoryLayer::Content);
    let input = if has_input {
        Rect::new(
            m.margin,
            h as i32 - m.margin - m.prompt_h,
            (w as i32 - 2 * m.margin).max(0) as u32,
            m.prompt_h as u32,
        )
    } else {
        Rect::new(0, 0, 0, 0)
    };
    let body_y = tab_y + m.suggest_h + m.gap;
    let body_bottom = if has_input {
        input.y - m.gap
    } else {
        h as i32 - m.margin
    };
    let body = Rect::new(
        m.margin,
        body_y,
        (w as i32 - 2 * m.margin).max(0) as u32,
        (body_bottom - body_y).max(0) as u32,
    );
    let dialog = Rect::new(
        m.margin,
        (h as i32 - 3 * m.option_row_h - 2 * m.gap) / 2,
        (w as i32 - 2 * m.margin).max(0) as u32,
        (3 * m.option_row_h + 2 * m.gap) as u32,
    );
    let button_w = dialog.w.saturating_sub(3 * m.gap as u32) / 2;
    let button_y = dialog.y + dialog.h as i32 - m.gap - m.option_row_h;
    let decline = Rect::new(dialog.x + m.gap, button_y, button_w, m.option_row_h as u32);
    let confirm = Rect::new(
        decline.x + button_w as i32 + m.gap,
        button_y,
        button_w,
        m.option_row_h as u32,
    );
    BrowserLayout {
        tabs,
        body,
        input,
        dialog,
        confirm,
        decline,
    }
}

pub fn reset() {
    *BROWSER.lock() = Browser::new();
    changed();
}

pub fn selected_tab() -> MemoryLayer {
    BROWSER.lock().tab
}

/// Changing tabs discards unconfirmed editor state; a hidden modal can never
/// write later. Search text is retained so returning to Content is stable.
pub fn select_tab(tab: MemoryLayer) {
    let mut browser = BROWSER.lock();
    if browser.tab != tab {
        browser.editor = None;
        browser.pending_fact = None;
    }
    browser.tab = tab;
    drop(browser);
    changed();
}

pub fn snapshot() -> BrowserSnapshot {
    let (tab, search, pending_fact) = {
        let browser = BROWSER.lock();
        (
            browser.tab,
            browser.search.clone(),
            browser.pending_fact.clone(),
        )
    };
    let lines = live_lines(tab, &search);
    BrowserSnapshot {
        tab,
        search,
        lines,
        pending_fact,
    }
}

pub fn set_search(text: &str) {
    let mut browser = BROWSER.lock();
    if browser.tab == MemoryLayer::Content {
        browser.search.clear();
        browser.search.extend(text.chars().take(MAX_INPUT_CHARS));
    }
    drop(browser);
    changed();
}

/// Start editing without opening confirmation or writing the Fact.
pub fn begin_fact_edit(id: u32) -> Result<(), BrowserError> {
    let fact = facts::get(id)?;
    let mut browser = BROWSER.lock();
    browser.editor = Some(FactEdit {
        id: fact.id,
        key: fact.key,
        value: fact.value,
    });
    drop(browser);
    changed();
    Ok(())
}

/// Stage a complete edit directly. The canonical Fact remains unchanged until
/// `confirm_fact_edit`; this is also the non-interactive UI adapter boundary.
pub fn stage_fact_edit(id: u32, value: &str) -> Result<(), BrowserError> {
    let fact = facts::get(id)?;
    let mut browser = BROWSER.lock();
    browser.pending_fact = Some(FactEdit {
        id: fact.id,
        key: fact.key,
        value: String::from(value),
    });
    drop(browser);
    changed();
    Ok(())
}

pub fn request_fact_write() -> Result<(), BrowserError> {
    let mut browser = BROWSER.lock();
    let edit = browser.editor.clone().ok_or(BrowserError::NoFactEditor)?;
    browser.pending_fact = Some(edit);
    drop(browser);
    changed();
    Ok(())
}

pub fn confirm_fact_edit(now_ms: u64) -> Result<u32, BrowserError> {
    let edit = {
        BROWSER
            .lock()
            .pending_fact
            .clone()
            .ok_or(BrowserError::NoPendingFactWrite)?
    };
    let id = facts::put(
        &edit.key,
        &edit.value,
        facts::Confirmation::Confirmed,
        now_ms,
    )?;
    let mut browser = BROWSER.lock();
    browser.pending_fact = None;
    browser.editor = None;
    drop(browser);
    changed();
    Ok(id)
}

pub fn cancel_fact_edit() -> Result<(), BrowserError> {
    let mut browser = BROWSER.lock();
    if browser.pending_fact.is_none() {
        return Err(BrowserError::NoPendingFactWrite);
    }
    browser.pending_fact = None;
    browser.editor = None;
    drop(browser);
    changed();
    Ok(())
}

/// The only Procedural mutation exposed by the browser. It uses the actual
/// Commit 5 registry, so disabled evaluation and the fire log cannot diverge.
pub fn toggle_trigger(id: &str) -> Result<bool, BrowserError> {
    let enabled = !triggers::trigger(id)
        .ok_or(BrowserError::Trigger(TriggerError::NotFound))?
        .enabled();
    triggers::set_enabled(id, enabled)?;
    changed();
    Ok(enabled)
}

/// Conversation opt-out remains available even when its gate is disabled. The
/// row stays in the session view but immediately leaves persistent_entries().
pub fn opt_out_conversation(id: u64) -> Result<(), conversation::ConversationError> {
    conversation::opt_out(id)?;
    changed();
    Ok(())
}

fn live_lines(tab: MemoryLayer, search: &str) -> Vec<String> {
    match tab {
        MemoryLayer::Facts => match facts::list() {
            Ok(facts) => {
                let mut lines = alloc::vec![String::from("FACTS — tap a row to edit")];
                lines.extend(facts.iter().map(|fact| {
                    format!(
                        "#{} {} = {} · updated {}",
                        fact.id, fact.key, fact.value, fact.updated_at_ms
                    )
                }));
                lines
            }
            Err(error) => alloc::vec![format!("FACTS unavailable: {:?}", error)],
        },
        MemoryLayer::Content => content_lines(search),
        MemoryLayer::Intent => match intent::list() {
            Ok(items) => {
                let mut lines = alloc::vec![String::from("INTENT — one-gesture captures")];
                lines.extend(items.iter().map(|item| {
                    format!(
                        "#{} {}: {} · captured {}",
                        item.id,
                        item.kind.as_str(),
                        item.text,
                        item.captured_at_ms
                    )
                }));
                lines
            }
            Err(error) => alloc::vec![format!("INTENT unavailable: {:?}", error)],
        },
        MemoryLayer::Working => {
            let mut lines = alloc::vec![String::from("WORKING — live · read-only")];
            lines.extend(working::list().iter().map(|task| {
                let handle = task.cross_device.as_ref().map_or_else(
                    || String::from("no handle"),
                    |handle| format!("handle {}: {} bytes", handle.id, handle.byte_count),
                );
                format!(
                    "{} / {} = {} · {} · updated {}",
                    task.device_id, task.task_id, task.state, handle, task.updated_at_ms
                )
            }));
            lines
        }
        MemoryLayer::Procedural => procedural_lines(),
        MemoryLayer::Conversation => conversation_lines(),
    }
}

fn conversation_lines() -> Vec<String> {
    let mut lines = alloc::vec![String::from(
        "CONVERSATION — shared session · tap a row for session only",
    )];
    lines.extend(conversation::session_entries().iter().map(|entry| {
        format!(
            "#{} {}/{} · {} · {} · {} · {}",
            entry.id,
            entry.tier.as_str(),
            entry.role.as_str(),
            entry.text,
            entry.sensitivity.as_str(),
            if entry.persist {
                "persistent"
            } else {
                "session only"
            },
            entry.timestamp,
        )
    }));
    lines
}

fn content_lines(search: &str) -> Vec<String> {
    let mut lines = alloc::vec![if search.trim().is_empty() {
        String::from("CONTENT — captures")
    } else {
        format!("CONTENT — semantic results for '{search}'")
    }];
    if search.trim().is_empty() {
        match content::list() {
            Ok(items) => lines.extend(items.iter().map(|item| {
                format!(
                    "#{} {} · captured {}",
                    item.id, item.text, item.captured_at_ms
                )
            })),
            Err(error) => lines.push(format!("Content unavailable: {:?}", error)),
        }
        return lines;
    }
    let report = memory::query(Query::new(search, "", ""));
    for matched in report.matches {
        if let MemoryResult::Content(item) = matched.result {
            lines.push(format!(
                "#{} {} · captured {}",
                item.id, item.text, item.captured_at_ms
            ));
        }
    }
    if lines.len() == 1 {
        lines.push(String::from("No semantic matches"));
    }
    lines
}

fn procedural_lines() -> Vec<String> {
    let mut lines = alloc::vec![String::from("TRIGGERS — tap a row to toggle")];
    for trigger in triggers::list() {
        lines.push(format!(
            "{} · {} · {}",
            trigger.id,
            if trigger.enabled() {
                "enabled"
            } else {
                "disabled"
            },
            trigger.action.kind.as_str()
        ));
    }
    let (rules, preferences) = procedural::list();
    lines.push(String::from("RULES"));
    for rule in rules {
        lines.push(format!(
            "#{} {} -> {} · {}",
            rule.id,
            rule.condition,
            rule.action,
            if rule.enabled { "enabled" } else { "disabled" }
        ));
    }
    lines.push(String::from("TRACK PREFERENCES"));
    for preference in preferences {
        lines.push(format!(
            "Track {:?} · {}/{} · confidence {} · learned {} · decays {}",
            preference.track,
            preference.intent,
            preference.app,
            preference.confidence_milli,
            preference.learned_at_ms,
            preference.learned_at_ms.saturating_add(PREFERENCE_DECAY_MS)
        ));
    }
    lines.push(String::from("FIRE LOG"));
    for fire in triggers::fire_log() {
        lines.push(format!(
            "FIRED {} · {} · {}",
            fire.trigger_id,
            fire.fired_at_ms,
            fire.action.kind.as_str()
        ));
    }
    lines
}

/// Tabs, rows, modal buttons, and the bounded Content/Fact keyboard editor.
pub fn handle_event(event: UiEvent) -> bool {
    let Some((w, h)) = super::compositor::screen_dims() else {
        return false;
    };
    match event {
        UiEvent::Key(character) => handle_key(character),
        UiEvent::Tap { x, y } => handle_tap(x, y, w, h),
        UiEvent::KeyMod { .. }
        | UiEvent::Swipe { .. }
        | UiEvent::LongPress { .. }
        | UiEvent::Repaint => false,
    }
}

fn handle_key(character: char) -> bool {
    let mut browser = BROWSER.lock();
    if browser.pending_fact.is_some() {
        return true;
    }
    let editing = browser.editor.is_some();
    match (editing, character) {
        (true, '\n') => {
            browser.pending_fact = browser.editor.clone();
        }
        (true, '\x1b') => {
            browser.editor = None;
        }
        _ => {
            let content = browser.tab == MemoryLayer::Content;
            let target = if editing {
                &mut browser.editor.as_mut().expect("editor checked").value
            } else if content {
                &mut browser.search
            } else {
                return false;
            };
            match character {
                '\n' => {}
                '\x1b' => target.clear(),
                '\x08' => {
                    target.pop();
                }
                character
                    if !character.is_control() && target.chars().count() < MAX_INPUT_CHARS =>
                {
                    target.push(character);
                }
                _ => return true,
            }
        }
    }
    drop(browser);
    changed();
    true
}

fn handle_tap(x: i32, y: i32, w: u32, h: u32) -> bool {
    let snapshot = snapshot();
    let lay = layout(w, h, snapshot.tab);
    if snapshot.pending_fact.is_some() {
        if lay.confirm.contains(x, y) {
            let _ = confirm_fact_edit(0);
        } else if lay.decline.contains(x, y) {
            let _ = cancel_fact_edit();
        }
        return true;
    }
    for (index, tab) in MemoryLayer::ALL.iter().copied().enumerate() {
        if lay.tabs[index].contains(x, y) {
            select_tab(tab);
            return true;
        }
    }
    if lay.input.contains(x, y) {
        return true;
    }
    if !lay.body.contains(x, y) {
        return false;
    }
    let row = ((y - lay.body.y) as u32 / font_ui::TAB_LABEL.line_height()) as usize;
    match snapshot.tab {
        MemoryLayer::Facts if row > 0 => {
            if let Some(fact) = facts::list()
                .ok()
                .and_then(|items| items.get(row - 1).cloned())
            {
                let _ = begin_fact_edit(fact.id);
            }
            true
        }
        MemoryLayer::Procedural if row > 0 => {
            if let Some(trigger) = triggers::list().get(row - 1) {
                let _ = toggle_trigger(&trigger.id);
            }
            true
        }
        MemoryLayer::Conversation if row > 0 => {
            if let Some(entry) = conversation::session_entries().get(row - 1) {
                let _ = opt_out_conversation(entry.id);
            }
            true
        }
        _ => true,
    }
}

/// Draw live data into any Phase 2 surface. The caller owns the background.
pub fn render(target: &mut SurfaceMut) {
    let snapshot = snapshot();
    let lay = layout(target.width, target.height, snapshot.tab);
    let m = metrics::for_screen(target.width, target.height);
    text::draw_text(
        target,
        m.margin,
        m.gap,
        font_ui::DISPLAY,
        Weight::Medium,
        settings::token_color(Token::TextPrimary),
        "Memory",
    );
    for (index, tab) in MemoryLayer::ALL.iter().copied().enumerate() {
        let rect = lay.tabs[index];
        let active = tab == snapshot.tab;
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
            rect.y + m.gap,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(if active {
                Token::AccentContrast
            } else {
                Token::TextSecondary
            }),
            memory::layer_name(tab),
        );
    }
    target.fill_rect(
        lay.body.x,
        lay.body.y,
        lay.body.w,
        lay.body.h,
        settings::token_color(Token::BgElevated),
    );
    for (index, line) in snapshot.lines.iter().enumerate() {
        let y = lay.body.y + index as i32 * font_ui::TAB_LABEL.line_height() as i32;
        if y + font_ui::TAB_LABEL.height() as i32 > lay.body.y + lay.body.h as i32 {
            break;
        }
        let token = if line.starts_with("FIRED") {
            Token::Warning
        } else if line
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_uppercase())
        {
            Token::TextSecondary
        } else {
            Token::TextPrimary
        };
        text::draw_text(
            target,
            lay.body.x + m.gap / 2,
            y,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(token),
            line,
        );
    }
    if lay.input.w > 0 {
        target.fill_rect(
            lay.input.x,
            lay.input.y,
            lay.input.w,
            lay.input.h,
            settings::token_color(Token::Surface),
        );
        let value = if snapshot.tab == MemoryLayer::Content {
            format!("Search: {}", snapshot.search)
        } else {
            BROWSER.lock().editor.as_ref().map_or_else(
                || String::from("Tap a Fact to edit"),
                |edit| format!("Edit {}: {}", edit.key, edit.value),
            )
        };
        text::draw_text(
            target,
            lay.input.x + m.gap,
            lay.input.y + m.gap,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            &value,
        );
    }
    if let Some(edit) = snapshot.pending_fact {
        render_confirmation(target, lay, &edit);
    }
}

fn render_confirmation(target: &mut SurfaceMut, lay: BrowserLayout, edit: &FactEdit) {
    let m = metrics::for_screen(target.width, target.height);
    target.fill_rect(
        lay.dialog.x,
        lay.dialog.y,
        lay.dialog.w,
        lay.dialog.h,
        settings::token_color(Token::SurfaceRaised),
    );
    text::draw_text(
        target,
        lay.dialog.x + m.gap,
        lay.dialog.y + m.gap / 2,
        font_ui::BODY,
        Weight::Medium,
        settings::token_color(Token::Warning),
        "Confirm Fact write?",
    );
    text::draw_text(
        target,
        lay.dialog.x + m.gap,
        lay.dialog.y + m.gap / 2 + font_ui::BODY.line_height() as i32,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        &format!("{} = {}", edit.key, edit.value),
    );
    for (rect, label) in [(&lay.decline, "Cancel"), (&lay.confirm, "Confirm")] {
        target.fill_rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            settings::token_color(Token::Surface),
        );
        text::draw_text(
            target,
            rect.x + m.gap / 2,
            rect.y + m.gap,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            label,
        );
    }
}

fn changed() {
    super::home::mark_dirty();
    if let Some((w, h)) = super::compositor::screen_dims() {
        super::compositor::damage_rect(Rect::new(0, 0, w, h));
    }
}
