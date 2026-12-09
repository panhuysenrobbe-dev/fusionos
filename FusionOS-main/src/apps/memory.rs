//! R4 native Memory Browser over the six canonical Agent memory stores.
//!
//! The app owns only selection, scroll, and confirmation state. Every snapshot
//! re-reads the canonical records, and deletion calls their real storage APIs;
//! there is no app-local copy or Conversation-opt-out-as-delete shortcut.

use crate::agent::egress::{self, MemoryLayer};
use crate::agent::memory::{
    content, conversation, facts, intent, procedural, working,
};
use crate::spinlock::IrqSpinLock;
use crate::ui::app::UiEvent;
use crate::ui::compositor::Rect;
use crate::ui::font_ui::{self, Weight};
use crate::ui::settings;
use crate::ui::surface::SurfaceMut;
use crate::ui::text;
use crate::ui::theme::Token;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MARGIN: i32 = 10;
const TAB_HEIGHT: i32 = 24;
const TAB_GAP: i32 = 4;
const ROW_HEIGHT: i32 = 34;
const VISIBLE_ROWS: usize = 4;

/// Stable identity within one canonical layer. Procedural preferences and
/// Working tasks use their real compound keys because they have no numeric ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemoryKey {
    Fact(u32),
    Content(u32),
    Intent(u32),
    Working { device_id: String, task_id: String },
    Rule(u32),
    Preference { intent: String, app: String },
    Conversation(u64),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryEntry {
    pub key: MemoryKey,
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct MemorySnapshot {
    pub layer: MemoryLayer,
    pub entries: Vec<MemoryEntry>,
    pub selected: Option<MemoryEntry>,
    pub delete_pending: bool,
    pub scroll: usize,
    pub max_scroll: usize,
    pub available: bool,
    pub status: String,
}

struct Browser {
    layer: MemoryLayer,
    selected: Option<MemoryEntry>,
    delete_pending: bool,
    scroll: usize,
    status: String,
}

impl Browser {
    const fn new() -> Self {
        Self {
            layer: MemoryLayer::Facts,
            selected: None,
            delete_pending: false,
            scroll: 0,
            status: String::new(),
        }
    }
}

static BROWSER: IrqSpinLock<Browser> = IrqSpinLock::new(Browser::new());

#[derive(Clone, Copy, Debug)]
pub struct MemoryLayout {
    pub header: Rect,
    pub tabs: [Rect; 6],
    pub list: Rect,
    pub rows: [Rect; VISIBLE_ROWS],
    pub detail: Rect,
    pub close: Rect,
    pub delete: Rect,
}

pub fn layout(width: i32, height: i32) -> MemoryLayout {
    let width = width.max(0);
    let height = height.max(0);
    let tab_width = ((width - 2 * MARGIN - 2 * TAB_GAP) / 3).max(0) as u32;
    let tabs = core::array::from_fn(|index| {
        let column = index % 3;
        let row = index / 3;
        Rect::new(
            MARGIN + column as i32 * (tab_width as i32 + TAB_GAP),
            38 + row as i32 * (TAB_HEIGHT + TAB_GAP),
            tab_width,
            TAB_HEIGHT as u32,
        )
    });
    let list_y = 38 + 2 * (TAB_HEIGHT + TAB_GAP) + 4;
    let list = Rect::new(
        MARGIN,
        list_y,
        (width - 2 * MARGIN).max(0) as u32,
        (height - list_y - MARGIN).max(0) as u32,
    );
    let rows = core::array::from_fn(|index| {
        Rect::new(
            list.x,
            list.y + index as i32 * ROW_HEIGHT,
            list.w,
            (ROW_HEIGHT - 4) as u32,
        )
    });
    let detail = Rect::new(
        MARGIN,
        (height - 164).max(34) / 2,
        (width - 2 * MARGIN).max(0) as u32,
        164.min(height).max(0) as u32,
    );
    let button_y = detail.y + detail.h as i32 - 34;
    let button_width = (detail.w as i32 - 3 * 8).max(0) as u32 / 2;
    let close = Rect::new(detail.x + 8, button_y, button_width, 26);
    let delete = Rect::new(
        close.x + button_width as i32 + 8,
        button_y,
        button_width,
        26,
    );
    MemoryLayout {
        header: Rect::new(0, 0, width as u32, 34),
        tabs,
        list,
        rows,
        detail,
        close,
        delete,
    }
}

pub const fn layer_name(layer: MemoryLayer) -> &'static str {
    match layer {
        MemoryLayer::Facts => "Facts",
        MemoryLayer::Content => "Content",
        MemoryLayer::Intent => "Intent",
        MemoryLayer::Working => "Working",
        MemoryLayer::Procedural => "Procedural",
        MemoryLayer::Conversation => "Conversation",
    }
}

pub fn reset() {
    *BROWSER.lock() = Browser::new();
}

fn fact_entries() -> Vec<MemoryEntry> {
    facts::list()
        .unwrap_or_default()
        .into_iter()
        .map(|fact| MemoryEntry {
            key: MemoryKey::Fact(fact.id),
            title: format!("#{} {}", fact.id, fact.key),
            detail: format!(
                "Facts #{}\n{} = {}\nupdated {} ms",
                fact.id, fact.key, fact.value, fact.updated_at_ms
            ),
        })
        .collect()
}

fn content_entries() -> Vec<MemoryEntry> {
    content::list()
        .unwrap_or_default()
        .into_iter()
        .map(|item| MemoryEntry {
            key: MemoryKey::Content(item.id),
            title: format!("#{} {}", item.id, item.text),
            detail: format!(
                "Content #{}\n{}\ncaptured {} ms",
                item.id, item.text, item.captured_at_ms
            ),
        })
        .collect()
}

fn intent_entries() -> Vec<MemoryEntry> {
    intent::list()
        .unwrap_or_default()
        .into_iter()
        .map(|item| MemoryEntry {
            key: MemoryKey::Intent(item.id),
            title: format!("#{} {}: {}", item.id, item.kind.as_str(), item.text),
            detail: format!(
                "Intent #{}\nkind: {}\n{}\ncaptured {} ms",
                item.id,
                item.kind.as_str(),
                item.text,
                item.captured_at_ms
            ),
        })
        .collect()
}

fn working_entries() -> Vec<MemoryEntry> {
    working::list()
        .into_iter()
        .map(|task| {
            let handle = task.cross_device.as_ref().map_or_else(
                || String::from("no cross-device handle"),
                |handle| {
                    format!(
                        "handle {}: {}/{} ({} bytes)",
                        handle.id, handle.peer, handle.resource, handle.byte_count
                    )
                },
            );
            MemoryEntry {
                key: MemoryKey::Working {
                    device_id: task.device_id.clone(),
                    task_id: task.task_id.clone(),
                },
                title: format!("{}/{}", task.device_id, task.task_id),
                detail: format!(
                    "Working\n{}/{}\nstate: {}\n{}\nupdated {} ms",
                    task.device_id, task.task_id, task.state, handle, task.updated_at_ms
                ),
            }
        })
        .collect()
}

fn procedural_entries() -> Vec<MemoryEntry> {
    let (rules, preferences) = procedural::list();
    let mut entries = Vec::new();
    entries.extend(rules.into_iter().map(|rule| MemoryEntry {
        key: MemoryKey::Rule(rule.id),
        title: format!("rule #{} {}", rule.id, rule.condition),
        detail: format!(
            "Procedural rule #{}\nif: {}\naction: {}\n{}\nupdated {} ms",
            rule.id,
            rule.condition,
            rule.action,
            if rule.enabled { "enabled" } else { "disabled" },
            rule.updated_at_ms
        ),
    }));
    entries.extend(preferences.into_iter().map(|preference| MemoryEntry {
        key: MemoryKey::Preference {
            intent: preference.intent.clone(),
            app: preference.app.clone(),
        },
        title: format!("track {}/{}", preference.intent, preference.app),
        detail: format!(
            "Procedural preference\nintent: {}\napp: {}\ntrack: {:?}\nconfidence: {}\nlearned {} ms",
            preference.intent,
            preference.app,
            preference.track,
            preference.confidence_milli,
            preference.learned_at_ms
        ),
    }));
    entries
}

fn conversation_entries() -> Vec<MemoryEntry> {
    conversation::session_entries()
        .into_iter()
        .map(|entry| MemoryEntry {
            key: MemoryKey::Conversation(entry.id),
            title: format!("#{} {}/{}", entry.id, entry.tier.as_str(), entry.role.as_str()),
            detail: format!(
                "Conversation #{}\n{}/{}\n{}\nsensitivity: {}\n{}\ntimestamp {}",
                entry.id,
                entry.tier.as_str(),
                entry.role.as_str(),
                entry.text,
                entry.sensitivity.as_str(),
                if entry.persist { "persistent" } else { "session only" },
                entry.timestamp
            ),
        })
        .collect()
}

pub fn entries(layer: MemoryLayer) -> Vec<MemoryEntry> {
    match layer {
        MemoryLayer::Facts => fact_entries(),
        MemoryLayer::Content => content_entries(),
        MemoryLayer::Intent => intent_entries(),
        MemoryLayer::Working => working_entries(),
        MemoryLayer::Procedural => procedural_entries(),
        MemoryLayer::Conversation => conversation_entries(),
    }
}

pub fn snapshot() -> MemorySnapshot {
    let (layer, selected, delete_pending, scroll, status) = {
        let browser = BROWSER.lock();
        (
            browser.layer,
            browser.selected.clone(),
            browser.delete_pending,
            browser.scroll,
            browser.status.clone(),
        )
    };
    let entries = entries(layer);
    let max_scroll = entries.len().saturating_sub(VISIBLE_ROWS);
    MemorySnapshot {
        layer,
        entries,
        selected,
        delete_pending,
        scroll: scroll.min(max_scroll),
        max_scroll,
        available: egress::memory_gate(layer),
        status,
    }
}

pub fn select_layer(layer: MemoryLayer) {
    let mut browser = BROWSER.lock();
    browser.layer = layer;
    browser.selected = None;
    browser.delete_pending = false;
    browser.scroll = 0;
    browser.status.clear();
}

fn inspect(index: usize) -> bool {
    let (layer, scroll) = {
        let browser = BROWSER.lock();
        (browser.layer, browser.scroll)
    };
    let Some(entry) = entries(layer).get(scroll + index).cloned() else {
        return false;
    };
    let mut browser = BROWSER.lock();
    browser.selected = Some(entry);
    browser.delete_pending = false;
    browser.status.clear();
    true
}

pub fn request_delete() -> bool {
    let mut browser = BROWSER.lock();
    if browser.selected.is_none() {
        return false;
    }
    browser.delete_pending = true;
    true
}

fn delete_canonical(key: &MemoryKey) -> Result<(), String> {
    match key {
        MemoryKey::Fact(id) => facts::remove(*id, facts::Confirmation::Confirmed)
            .map(|_| ())
            .map_err(|error| format!("Fact delete failed: {:?}", error)),
        MemoryKey::Content(id) => content::remove(*id)
            .map(|_| ())
            .map_err(|error| format!("Content delete failed: {:?}", error)),
        MemoryKey::Intent(id) => intent::remove(*id)
            .map(|_| ())
            .map_err(|error| format!("Intent delete failed: {:?}", error)),
        MemoryKey::Working { device_id, task_id } => working::remove_task(device_id, task_id)
            .map(|_| ())
            .map_err(|error| format!("Working delete failed: {:?}", error)),
        MemoryKey::Rule(id) => procedural::remove_rule(*id)
            .map_err(|error| format!("Rule delete failed: {:?}", error)),
        MemoryKey::Preference { intent, app } => procedural::remove_preference(intent, app)
            .map(|_| ())
            .map_err(|error| format!("Preference delete failed: {:?}", error)),
        MemoryKey::Conversation(id) => conversation::remove(*id)
            .map(|_| ())
            .map_err(|error| format!("Conversation delete failed: {:?}", error)),
    }
}

/// The second destructive action performs deletion. Fact confirmation remains
/// explicit, while Conversation removal affects Local and Cloud views at once.
pub fn confirm_delete() -> bool {
    let (key, layer, scroll) = {
        let browser = BROWSER.lock();
        if !browser.delete_pending {
            return false;
        }
        let Some(selected) = browser.selected.as_ref() else {
            return false;
        };
        (selected.key.clone(), browser.layer, browser.scroll)
    };
    let result = delete_canonical(&key);
    let remaining = entries(layer).len();
    let mut browser = BROWSER.lock();
    browser.selected = None;
    browser.delete_pending = false;
    browser.scroll = scroll.min(remaining.saturating_sub(VISIBLE_ROWS));
    let succeeded = result.is_ok();
    browser.status = match result {
        Ok(()) => String::from("Deleted from canonical memory"),
        Err(error) => error,
    };
    succeeded
}

pub fn close_detail() {
    let mut browser = BROWSER.lock();
    browser.selected = None;
    browser.delete_pending = false;
}

pub fn handle_event(event: UiEvent, width: i32, height: i32) -> bool {
    let lay = layout(width, height);
    match event {
        UiEvent::Tap { x, y } => {
            if BROWSER.lock().selected.is_some() {
                if lay.close.contains(x, y) {
                    close_detail();
                } else if lay.delete.contains(x, y) {
                    if BROWSER.lock().delete_pending {
                        confirm_delete();
                    } else {
                        request_delete();
                    }
                }
                return true;
            }
            if let Some(index) = lay.tabs.iter().position(|tab| tab.contains(x, y)) {
                select_layer(MemoryLayer::ALL[index]);
                return true;
            }
            if let Some(index) = lay.rows.iter().position(|row| row.contains(x, y)) {
                return inspect(index);
            }
            false
        }
        UiEvent::Swipe { x, y, dy, .. } if lay.list.contains(x, y) => {
            let layer = BROWSER.lock().layer;
            let maximum = entries(layer).len().saturating_sub(VISIBLE_ROWS);
            let mut browser = BROWSER.lock();
            browser.scroll = if dy < 0 {
                browser.scroll.saturating_add(1).min(maximum)
            } else if dy > 0 {
                browser.scroll.saturating_sub(1)
            } else {
                browser.scroll
            };
            true
        }
        UiEvent::Key('\x1b') => {
            close_detail();
            true
        }
        UiEvent::Repaint => true,
        _ => false,
    }
}

fn fit_line(value: &str, columns: usize) -> String {
    let mut output = String::new();
    for character in value.chars().take(columns) {
        output.push(if character == '\n' { ' ' } else { character });
    }
    output
}

fn wrapped_lines(value: &str, columns: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for source in value.split('\n') {
        let mut line = String::new();
        for character in source.chars() {
            if line.chars().count() == columns {
                lines.push(line);
                line = String::new();
            }
            line.push(character);
        }
        lines.push(line);
    }
    lines
}

/// Draw directly into the app-owned surface. Ring 3 supplies no model or pixel
/// pointers; all canonical reads and destructive operations stay kernel-side.
pub fn render(target: &mut SurfaceMut) -> MemorySnapshot {
    let width = target.width as i32;
    let height = target.height as i32;
    let lay = layout(width, height);
    let snapshot = snapshot();
    target.fill_rect(0, 0, target.width, target.height, settings::token_color(Token::Bg));
    text::draw_text(
        target,
        MARGIN,
        8,
        font_ui::DISPLAY,
        Weight::Medium,
        settings::token_color(Token::TextPrimary),
        "Memory",
    );

    for (index, layer) in MemoryLayer::ALL.iter().enumerate() {
        let tab = lay.tabs[index];
        target.fill_rect(
            tab.x,
            tab.y,
            tab.w,
            tab.h,
            settings::token_color(if *layer == snapshot.layer {
                Token::Accent
            } else {
                Token::SurfaceRaised
            }),
        );
        text::draw_text(
            target,
            tab.x + 5,
            tab.y + 7,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(if *layer == snapshot.layer {
                Token::AccentContrast
            } else {
                Token::TextPrimary
            }),
            layer_name(*layer),
        );
    }

    let title_columns = (lay.list.w as usize / font_ui::BODY.advance() as usize).max(1);
    for row_index in 0..VISIBLE_ROWS {
        let Some(entry) = snapshot.entries.get(snapshot.scroll + row_index) else {
            break;
        };
        let row = lay.rows[row_index];
        target.fill_rect(
            row.x,
            row.y,
            row.w,
            row.h,
            settings::token_color(Token::SurfaceRaised),
        );
        text::draw_text(
            target,
            row.x + 8,
            row.y + 8,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            &fit_line(&entry.title, title_columns.saturating_sub(2)),
        );
    }
    if snapshot.entries.is_empty() {
        text::draw_text(
            target,
            lay.list.x + 8,
            lay.list.y + 12,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextSecondary),
            if snapshot.available {
                "No memories in this layer"
            } else {
                "Layer gate is off"
            },
        );
    }

    if let Some(selected) = snapshot.selected.as_ref() {
        target.fill_rect(
            lay.detail.x,
            lay.detail.y,
            lay.detail.w,
            lay.detail.h,
            settings::token_color(Token::SurfaceRaised),
        );
        let columns = ((lay.detail.w as i32 - 16).max(1) as usize
            / font_ui::TAB_LABEL.advance() as usize)
            .max(1);
        for (index, line) in wrapped_lines(&selected.detail, columns).iter().take(6).enumerate() {
            text::draw_text(
                target,
                lay.detail.x + 8,
                lay.detail.y + 8 + index as i32 * 18,
                font_ui::TAB_LABEL,
                Weight::Regular,
                settings::token_color(Token::TextPrimary),
                line,
            );
        }
        for (button, label, token) in [
            (lay.close, "Close", Token::Surface),
            (
                lay.delete,
                if snapshot.delete_pending { "Confirm" } else { "Delete" },
                Token::Accent,
            ),
        ] {
            target.fill_rect(
                button.x,
                button.y,
                button.w,
                button.h,
                settings::token_color(token),
            );
            text::draw_text(
                target,
                button.x + 8,
                button.y + 7,
                font_ui::BODY,
                Weight::Medium,
                settings::token_color(if token == Token::Accent {
                    Token::AccentContrast
                } else {
                    Token::TextPrimary
                }),
                label,
            );
        }
    }
    snapshot
}
