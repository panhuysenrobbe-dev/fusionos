//! Convert compositor scene semantics into deterministic structured text.
//!
//! This is a semantic capture path, not a visual inference path: labels, roles,
//! bounds, and interaction state come from existing UI models and pure layout
//! functions. No framebuffer pixels are read, and no OCR or image model is
//! involved. Bounds remain in the Phase 2 virtual-pixel coordinate space.
//!
//! JSON object keys and child order are fixed. The UI registry and layout APIs
//! have deterministic iteration order, so an unchanged scene graph produces
//! byte-identical output on every capture.

use crate::agent::SearchResult;
use crate::ui::{agent_ui, app, compositor, home};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use compositor::Rect;
use core::fmt::Write;

/// Minimum width and height of a comfortable touch target in virtual pixels.
pub const MIN_TARGET_SIZE: u32 = 48;

/// One semantic UI node. Children are ordered exactly as emitted by the scene
/// adapters below; no hash maps or address-dependent ordering are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneNode {
    pub role: String,
    pub label: String,
    pub bounds: Rect,
    pub interactable: bool,
    pub children: Vec<SceneNode>,
}

impl SceneNode {
    pub fn new(role: &str, label: &str, bounds: Rect, interactable: bool) -> Self {
        Self {
            role: String::from(role),
            label: String::from(label),
            bounds,
            interactable,
            children: Vec::new(),
        }
    }

    /// A target is small when either dimension is below the 48-pixel minimum.
    /// The flag is geometric and therefore also applies to decorative nodes.
    pub fn small_target(&self) -> bool {
        self.bounds.w < MIN_TARGET_SIZE || self.bounds.h < MIN_TARGET_SIZE
    }

    /// Count this node and every interactable descendant exactly once.
    pub fn interactable_count(&self) -> usize {
        usize::from(self.interactable)
            + self
                .children
                .iter()
                .map(SceneNode::interactable_count)
                .sum::<usize>()
    }

    /// Serialize the complete tree. Key order, whitespace, escaping, and child
    /// order are part of the byte-stability contract.
    pub fn structured_text(&self) -> String {
        let mut output = String::new();
        self.write_json(&mut output);
        output
    }

    fn write_json(&self, output: &mut String) {
        output.push_str("{\"role\":");
        write_json_string(output, &self.role);
        output.push_str(",\"label\":");
        write_json_string(output, &self.label);
        write!(
            output,
            ",\"bounds\":{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}",
            self.bounds.x, self.bounds.y, self.bounds.w, self.bounds.h
        )
        .expect("writing to String cannot fail");
        write!(
            output,
            ",\"interactable\":{},\"small_target\":{},\"children\":[",
            self.interactable,
            self.small_target()
        )
        .expect("writing to String cannot fail");
        for (index, child) in self.children.iter().enumerate() {
            if index != 0 {
                output.push(',');
            }
            child.write_json(output);
        }
        output.push_str("]}");
    }
}

/// Capture the currently visible compositor scene without inspecting pixels.
/// Returns `None` before compositor initialization.
pub fn capture() -> Option<SceneNode> {
    let (width, height) = compositor::screen_dims()?;
    let scene = compositor::scene();
    let scene_name = match scene {
        compositor::Scene::Home => "home",
        compositor::Scene::App => "app",
        compositor::Scene::Split => "split",
        compositor::Scene::Overview => "overview",
    };
    let mut root = SceneNode::new(
        "screen",
        scene_name,
        Rect::new(0, 0, width, height),
        false,
    );

    match scene {
        compositor::Scene::Home => append_home(&mut root, width, height),
        compositor::Scene::App
        | compositor::Scene::Split
        | compositor::Scene::Overview => append_windows(&mut root),
    }

    // The palette is a topmost compositor overlay, independent of the scene.
    if compositor::palette_open() {
        root.children.push(palette_node(width));
    }
    Some(root)
}

fn translated(rect: Rect, offset_y: i32) -> Rect {
    Rect::new(rect.x, rect.y.saturating_add(offset_y), rect.w, rect.h)
}

fn push_node(
    nodes: &mut Vec<SceneNode>,
    role: &str,
    label: &str,
    bounds: Rect,
    interactable: bool,
) {
    nodes.push(SceneNode::new(role, label, bounds, interactable));
}

fn append_home(root: &mut SceneNode, width: u32, height: u32) {
    if !home::is_initialized() {
        return;
    }

    let empty_conversation = agent_ui::conversation_len() == 0;
    let layout = agent_ui::layout(width, height, empty_conversation);
    let grid_visible = home::grid_open() || home::grid_progress() > 0;
    let transitioning = home::grid_transitioning();
    let interactable = !transitioning;
    let offset_y = if grid_visible { home::grid_offset_px() } else { 0 };
    let mut nodes = Vec::new();

    if grid_visible {
        let grid = home::app_grid(width, height);
        let installed = app::list_installed();
        for (slot, icon) in grid.icons.iter().enumerate().take(grid.visible) {
            if let Some(entry) = installed.get(grid.first_app + slot) {
                push_node(
                    &mut nodes,
                    "app_icon",
                    entry.name,
                    translated(*icon, offset_y),
                    interactable,
                );
            }
        }
        for index in 0..grid.page_count {
            push_node(
                &mut nodes,
                "page_dot",
                &format!("Page {}", index + 1),
                translated(home::page_dot_rect(width, height, index, grid.page_count), offset_y),
                interactable,
            );
        }
    } else {
        // The transcript is interactive: tapping it enters reading mode.
        push_node(
            &mut nodes,
            "conversation",
            "Agent conversation",
            layout.conversation,
            interactable,
        );
        if empty_conversation {
            for (index, (label, _)) in agent_ui::SUGGESTIONS.iter().enumerate() {
                push_node(
                    &mut nodes,
                    "suggestion",
                    label,
                    layout.suggestions[index],
                    interactable,
                );
            }
        }
    }

    // Prompt and Orb remain above the launcher during grid transitions.
    push_node(
        &mut nodes,
        "text_field",
        "Agent prompt",
        layout.prompt,
        interactable,
    );
    push_node(&mut nodes, "button", "Agent options", layout.orb, interactable);

    if !grid_visible && agent_ui::options_open() {
        for (index, label) in agent_ui::OPTION_LABELS.iter().enumerate() {
            push_node(
                &mut nodes,
                "menu_item",
                label,
                layout.option_rows[index],
                interactable,
            );
        }
    }

    for (index, name) in home::DOCK_APPS.iter().enumerate() {
        push_node(
            &mut nodes,
            "dock_icon",
            name,
            translated(home::dock_slots(width, height)[index], offset_y),
            interactable,
        );
    }
    root.children = nodes;
}

fn append_windows(root: &mut SceneNode) {
    // Registry order is stable and avoids exposing internal window-slot order.
    for entry in app::list_installed() {
        let Some(id) = app::window_of_app_name(entry.name) else {
            continue;
        };
        if !compositor::is_alive(id) {
            continue;
        }
        let bounds = if compositor::is_overview() {
            compositor::thumbnail_rect(id)
        } else {
            compositor::window_bounds(id)
        };
        if let Some(bounds) = bounds {
            push_node(&mut root.children, "window", entry.name, bounds, true);
        }
    }
}

fn palette_node(width: u32) -> SceneNode {
    let mut palette = SceneNode::new(
        "dialog",
        "Command palette",
        Rect::new(0, 0, width, compositor::PALETTE_H),
        false,
    );
    push_node(
        &mut palette.children,
        "search_field",
        "Search apps and notes",
        Rect::new(16, 8, width.saturating_sub(32), 16),
        true,
    );
    for (index, result) in compositor::palette_results().iter().take(2).enumerate() {
        let label = match result {
            SearchResult::App { name, .. } => format!("app: {}", name),
            SearchResult::Note { title, .. } => format!("note: {}", title),
        };
        push_node(
            &mut palette.children,
            "search_result",
            &label,
            Rect::new(16, 32 + index as i32 * 24, width.saturating_sub(32), 14),
            true,
        );
    }
    palette
}

/// Escape a Rust string as one deterministic JSON string. UTF-8 is preserved;
/// control characters use lowercase, four-digit Unicode escapes.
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
