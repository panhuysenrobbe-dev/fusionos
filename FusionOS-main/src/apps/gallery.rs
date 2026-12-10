//! Gallery app model: a three-column grid of semantic-color mock images.
//!
//! These six thumbnails deliberately contain no encoded image data. They are
//! honest solid-color placeholders, not decoder, camera, or file-import claims.
//! Share and Delete are also explicit UI mocks: they update a visible action
//! label without claiming that content was sent or persisted media was removed.
//! The model owns geometry, selection, and action state; the shared ring-3
//! canvas view only draws the returned rectangles and text.

use super::canvas::{self, CanvasOp, RectRun};
use crate::spinlock::IrqSpinLock;
use crate::ui::theme::Token;
use alloc::format;
use alloc::string::String;

pub const VIEW_GRID: u8 = 0;
pub const VIEW_FULL: u8 = 1;
pub const IMAGE_COUNT: usize = 6;
pub const COLUMNS: i32 = 3;

const GRID_Y: i32 = 72;
const GAP: i32 = 8;
const HORIZONTAL_PADDING: i32 = 16;
const TOKENS: [Token; IMAGE_COUNT] = [
    Token::Accent,
    Token::Info,
    Token::Success,
    Token::Warning,
    Token::Error,
    Token::SurfaceRaised,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MockAction {
    None,
    Share,
    Delete,
}

struct Model {
    view: u8,
    selected: usize,
    action: MockAction,
}

static MODEL: IrqSpinLock<Model> = IrqSpinLock::new(Model {
    view: VIEW_GRID,
    selected: 0,
    action: MockAction::None,
});

pub fn reset() {
    let mut model = MODEL.lock();
    model.view = VIEW_GRID;
    model.selected = 0;
    model.action = MockAction::None;
}

pub fn view() -> u8 {
    MODEL.lock().view
}

pub fn selected() -> Option<usize> {
    let model = MODEL.lock();
    (model.view == VIEW_FULL).then_some(model.selected)
}

pub fn last_action() -> MockAction {
    MODEL.lock().action
}

pub const fn image_token(index: usize) -> Option<Token> {
    if index < IMAGE_COUNT {
        Some(TOKENS[index])
    } else {
        None
    }
}

/// Exactly three columns and two rows. Height constrains the square size so all
/// six thumbnails remain visible on both the small test surface and phone mode.
pub fn thumbnail(index: usize, width: i32, height: i32) -> Option<RectRun> {
    if index >= IMAGE_COUNT || width < 64 || height < 128 {
        return None;
    }
    let by_width = (width - HORIZONTAL_PADDING * 2 - GAP * (COLUMNS - 1)).max(1) / COLUMNS;
    let by_height = (height - GRID_Y - GAP).max(1) / 2;
    let cell = crate::ui::metrics::grid_down(by_width.min(by_height)).max(8);
    let column = index as i32 % COLUMNS;
    let row = index as i32 / COLUMNS;
    Some(RectRun {
        x: HORIZONTAL_PADDING + column * (cell + GAP),
        y: GRID_Y + row * (cell + GAP),
        w: cell as u32,
        h: cell as u32,
        token: TOKENS[index],
    })
}

fn control_panel(width: i32, height: i32) -> RectRun {
    RectRun {
        x: 16,
        y: height - 80,
        w: (width - 32).max(1) as u32,
        h: 64,
        token: Token::Surface,
    }
}

pub fn share_button(width: i32, height: i32) -> RectRun {
    RectRun {
        x: 24,
        y: height - 40,
        w: crate::ui::metrics::grid_down((width - 56).max(8) / 2) as u32,
        h: 32,
        token: Token::SurfaceRaised,
    }
}

pub fn delete_button(width: i32, height: i32) -> RectRun {
    let share = share_button(width, height);
    RectRun {
        x: share.x + share.w as i32 + 8,
        w: share.w,
        ..share
    }
}

fn contains(run: RectRun, x: i32, y: i32) -> bool {
    (run.x..run.x + run.w as i32).contains(&x) && (run.y..run.y + run.h as i32).contains(&y)
}

pub fn tap_layout(x: i32, y: i32, width: i32, height: i32) {
    if MODEL.lock().view == VIEW_FULL {
        if (0..64).contains(&y) {
            reset();
        } else if contains(share_button(width, height), x, y) {
            MODEL.lock().action = MockAction::Share;
        } else if contains(delete_button(width, height), x, y) {
            MODEL.lock().action = MockAction::Delete;
        }
        return;
    }
    for index in 0..IMAGE_COUNT {
        let Some(run) = thumbnail(index, width, height) else {
            continue;
        };
        if contains(run, x, y) {
            let mut model = MODEL.lock();
            model.selected = index;
            model.action = MockAction::None;
            model.view = VIEW_FULL;
            return;
        }
    }
}

fn render_grid(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    match index {
        0 => Some(canvas::text(16, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, "Gallery")),
        1 => Some(canvas::text(
            16,
            40,
            canvas::BODY_SIZE,
            Token::TextSecondary,
            "6 semantic-color mocks",
        )),
        2..=7 => thumbnail((index - 2) as usize, width, height).map(CanvasOp::Rect),
        _ => None,
    }
}

fn render_full(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    let (selected, action) = {
        let model = MODEL.lock();
        (model.selected, model.action)
    };
    match index {
        0 => Some(canvas::rect(
            0,
            0,
            width as u32,
            height as u32,
            TOKENS[selected],
        )),
        1 => Some(canvas::rect(16, 16, 128, 40, Token::Surface)),
        2 => Some(canvas::text(
            24,
            24,
            canvas::BODY_SIZE,
            Token::TextPrimary,
            "[back] Gallery",
        )),
        3 => Some(CanvasOp::Rect(control_panel(width, height))),
        4 => {
            let label = match action {
                MockAction::None => format!("Mock image {}", selected + 1),
                MockAction::Share => String::from("Share mocked - not sent"),
                MockAction::Delete => String::from("Delete mocked - kept"),
            };
            Some(canvas::text(24, height - 64, canvas::BODY_SIZE, Token::TextPrimary, &label))
        }
        5 => Some(CanvasOp::Rect(share_button(width, height))),
        6 => {
            let button = share_button(width, height);
            Some(canvas::text(
                button.x + 8,
                button.y + 8, canvas::BODY_SIZE,
                Token::TextPrimary,
                "[share]",
            ))
        }
        7 => Some(CanvasOp::Rect(delete_button(width, height))),
        8 => {
            let button = delete_button(width, height);
            Some(canvas::text(
                button.x + 8,
                button.y + 8, canvas::BODY_SIZE,
                Token::TextPrimary,
                "[delete]",
            ))
        }
        _ => None,
    }
}

/// Fetch one dense frame operation; `None` is the normal end-of-frame.
pub fn render_op(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    if width < 64 || height < 128 {
        return None;
    }
    let view = MODEL.lock().view;
    match view {
        VIEW_GRID => render_grid(width, height, index),
        VIEW_FULL => render_full(width, height, index),
        _ => None,
    }
}
