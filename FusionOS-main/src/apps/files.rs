//! Files app model over the mounted VFS/fusionFS backend.
//!
//! fusionFS v1 deliberately has a flat on-disk namespace. Files therefore
//! presents three grouped virtual folders rather than pretending that the disk
//! format has directory inodes: Notes contains `note.*`, Pictures contains
//! common image extensions, and System contains every other persisted file.
//! The names and bytes in those folders always come from the active backend —
//! virtio-blk/fusionFS when a disk exists, otherwise the existing fallback.
//!
//! The ring-3 view contains no file cache or formatting logic. This model owns
//! navigation, scrolling, preview classification, and bounded text wrapping.

use super::canvas::{self, CanvasOp};
use crate::spinlock::IrqSpinLock;
use crate::storage;
use crate::ui::theme::Token;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const VIEW_ROOT: u8 = 0;
pub const VIEW_FOLDER: u8 = 1;
pub const VIEW_PREVIEW: u8 = 2;

pub const PREVIEW_CAP: usize = 4096;
const ROW_Y: i32 = 72;
const ROW_H: i32 = 40;
const CONTROLS_H: i32 = 32;
const PREVIEW_LINE_H: i32 = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Folder {
    Notes,
    Pictures,
    System,
}

impl Folder {
    pub const ALL: [Folder; 3] = [Folder::Notes, Folder::Pictures, Folder::System];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Notes => "Notes",
            Self::Pictures => "Pictures",
            Self::System => "System",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewKind {
    None,
    Text,
    Image,
    Binary,
    ReadError,
}

struct Model {
    view: u8,
    folder: Folder,
    scroll: usize,
    name: [u8; crate::fusionfs::NAME_CAP],
    name_len: usize,
    preview: [u8; PREVIEW_CAP],
    preview_len: usize,
    kind: PreviewKind,
}

static MODEL: IrqSpinLock<Model> = IrqSpinLock::new(Model {
    view: VIEW_ROOT,
    folder: Folder::System,
    scroll: 0,
    name: [0; crate::fusionfs::NAME_CAP],
    name_len: 0,
    preview: [0; PREVIEW_CAP],
    preview_len: 0,
    kind: PreviewKind::None,
});

pub fn reset() {
    let mut model = MODEL.lock();
    model.view = VIEW_ROOT;
    model.folder = Folder::System;
    model.scroll = 0;
    model.name = [0; crate::fusionfs::NAME_CAP];
    model.name_len = 0;
    model.preview = [0; PREVIEW_CAP];
    model.preview_len = 0;
    model.kind = PreviewKind::None;
}

pub fn view() -> u8 {
    MODEL.lock().view
}

pub fn folder() -> Folder {
    MODEL.lock().folder
}

pub fn scroll_offset() -> usize {
    MODEL.lock().scroll
}

pub fn preview_kind() -> PreviewKind {
    MODEL.lock().kind
}

pub fn preview_len() -> usize {
    MODEL.lock().preview_len
}

/// Image detection is based on the persisted filename. The current app draws
/// a deliberate placeholder; it does not claim to decode any of these formats.
pub fn is_image_name(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    let extension = &name.as_bytes()[dot + 1..];
    [b"png".as_slice(), b"jpg", b"jpeg", b"bmp", b"gif"]
        .iter()
        .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

fn belongs(folder: Folder, name: &str) -> bool {
    match folder {
        Folder::Notes => name.starts_with("note."),
        Folder::Pictures => is_image_name(name),
        Folder::System => !name.starts_with("note.") && !is_image_name(name),
    }
}

fn entries(folder: Folder) -> Vec<String> {
    storage::list_files()
        .into_iter()
        .filter(|name| belongs(folder, name))
        .collect()
}

fn list_count(view: u8, folder: Folder) -> usize {
    if view == VIEW_ROOT {
        Folder::ALL.len()
    } else {
        entries(folder).len()
    }
}

pub fn visible_rows(height: i32) -> usize {
    ((height.max(ROW_Y + CONTROLS_H + ROW_H) - ROW_Y - CONTROLS_H) / ROW_H).max(1) as usize
}

fn max_list_scroll(height: i32) -> usize {
    let model = MODEL.lock();
    list_count(model.view, model.folder).saturating_sub(visible_rows(height))
}

fn max_preview_scroll(width: i32, height: i32) -> usize {
    let model = MODEL.lock();
    if model.kind != PreviewKind::Text {
        return 0;
    }
    let wrap = wrap_columns(width);
    wrapped_line_count(&model.preview[..model.preview_len], wrap)
        .saturating_sub(visible_preview_lines(height))
}

pub fn scroll_layout(delta: i32, width: i32, height: i32) {
    let max = if MODEL.lock().view == VIEW_PREVIEW {
        max_preview_scroll(width, height)
    } else {
        max_list_scroll(height)
    };
    let mut model = MODEL.lock();
    model.scroll = if delta < 0 {
        model.scroll.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        model.scroll.saturating_add(delta as usize).min(max)
    };
}

pub fn open_folder(folder: Folder) {
    let mut model = MODEL.lock();
    model.folder = folder;
    model.view = VIEW_FOLDER;
    model.scroll = 0;
    model.kind = PreviewKind::None;
    model.preview_len = 0;
}

/// Read and classify one real backend file. Large text is capped at 4 KiB;
/// every byte is sanitized before it can reach the printable-ASCII UI ABI.
pub fn open_file(name: &str) {
    if name.is_empty() || name.len() > crate::fusionfs::NAME_CAP {
        return;
    }
    let loaded = storage::read_file(name);
    let mut model = MODEL.lock();
    model.name = [0; crate::fusionfs::NAME_CAP];
    model.name[..name.len()].copy_from_slice(name.as_bytes());
    model.name_len = name.len();
    model.preview = [0; PREVIEW_CAP];
    model.preview_len = 0;
    model.scroll = 0;
    model.view = VIEW_PREVIEW;
    if is_image_name(name) {
        model.kind = if loaded.is_ok() {
            PreviewKind::Image
        } else {
            PreviewKind::ReadError
        };
        return;
    }
    match loaded {
        Ok(bytes) => match core::str::from_utf8(&bytes) {
            Ok(text) => {
                let take = text.len().min(PREVIEW_CAP);
                for (index, byte) in text.as_bytes()[..take].iter().copied().enumerate() {
                    model.preview[index] = match byte {
                        b'\n' => b'\n',
                        0x20..=0x7e => byte,
                        _ => b'?',
                    };
                }
                model.preview_len = take;
                model.kind = PreviewKind::Text;
            }
            Err(_) => model.kind = PreviewKind::Binary,
        },
        Err(_) => model.kind = PreviewKind::ReadError,
    }
}

pub fn tap_layout(x: i32, y: i32, width: i32, height: i32) {
    let view = MODEL.lock().view;
    if view != VIEW_ROOT && (40..64).contains(&y) {
        let mut model = MODEL.lock();
        model.view = if view == VIEW_PREVIEW {
            VIEW_FOLDER
        } else {
            VIEW_ROOT
        };
        model.scroll = 0;
        if model.view == VIEW_ROOT {
            model.kind = PreviewKind::None;
        }
        return;
    }

    let controls_y = height - CONTROLS_H;
    if (controls_y..height).contains(&y) && x < 176 {
        scroll_layout(if x < 80 { -1 } else { 1 }, width, height);
        return;
    }

    if view == VIEW_PREVIEW || !(ROW_Y..controls_y).contains(&y) {
        return;
    }
    let row = ((y - ROW_Y) / ROW_H) as usize;
    if row >= visible_rows(height) {
        return;
    }
    let index = MODEL.lock().scroll + row;
    if view == VIEW_ROOT {
        if let Some(folder) = Folder::ALL.get(index).copied() {
            open_folder(folder);
        }
        return;
    }
    let folder = MODEL.lock().folder;
    if let Some(name) = entries(folder).get(index).cloned() {
        open_file(&name);
    }
}

/// Name for a visible list row, exposed for deterministic model tests and
/// accessibility. It reflects the same scroll offset used by hit-testing.
pub fn row_text(row: usize) -> Option<([u8; 64], usize)> {
    let model = MODEL.lock();
    let index = model.scroll + row;
    let name = if model.view == VIEW_ROOT {
        Folder::ALL
            .get(index)
            .map(|folder| format!("[folder] {}", folder.title()))?
    } else if model.view == VIEW_FOLDER {
        let file = entries(model.folder).get(index)?.clone();
        format!("[file] {}", file)
    } else {
        return None;
    };
    Some(canvas::text_bytes(&name))
}

fn wrap_columns(width: i32) -> usize {
    ((width - 32).max(8) as usize / 8).clamp(8, 64)
}

fn wrapped_line_count(source: &[u8], wrap: usize) -> usize {
    source
        .split(|byte| *byte == b'\n')
        .map(|segment| segment.len().max(1).div_ceil(wrap))
        .sum()
}

fn wrapped_line(source: &[u8], wrap: usize, wanted: usize) -> Option<(usize, usize)> {
    let mut line = 0usize;
    let mut offset = 0usize;
    for segment in source.split(|byte| *byte == b'\n') {
        let chunks = segment.len().max(1).div_ceil(wrap);
        for chunk in 0..chunks {
            if line == wanted {
                let start = offset + chunk * wrap;
                let end = (start + wrap).min(offset + segment.len());
                return Some((start, end));
            }
            line += 1;
        }
        offset += segment.len() + 1;
    }
    None
}

fn visible_preview_lines(height: i32) -> usize {
    // Text starts at ROW_Y and the scroll controls own the bottom band.
    // Subtract both so the final 17 px row can never overlap those controls.
    ((height - ROW_Y - CONTROLS_H).max(PREVIEW_LINE_H) / PREVIEW_LINE_H) as usize
}

fn preview_text_op(width: i32, row: usize) -> Option<CanvasOp> {
    let model = MODEL.lock();
    let wrap = wrap_columns(width);
    let index = model.scroll + row;
    let (start, end) = wrapped_line(&model.preview[..model.preview_len], wrap, index)?;
    let mut bytes = [0u8; 64];
    let mut len = end - start;
    if len == 0 {
        bytes[0] = b' ';
        len = 1;
    } else {
        bytes[..len].copy_from_slice(&model.preview[start..end]);
    }
    let text = core::str::from_utf8(&bytes[..len]).unwrap_or(" ");
    Some(canvas::text(
        16,
        72 + row as i32 * PREVIEW_LINE_H,
        canvas::BODY_SIZE,
        Token::TextPrimary,
        text,
    ))
}

fn render_list(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    let (view, folder, scroll) = {
        let model = MODEL.lock();
        (model.view, model.folder, model.scroll)
    };
    let count = list_count(view, folder);
    let title = if view == VIEW_ROOT {
        "Files"
    } else {
        folder.title()
    };
    if index == 0 {
        return Some(canvas::text(16, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, title));
    }
    if index == 1 {
        let subtitle = if view == VIEW_ROOT {
            String::from("fusionFS grouped namespace")
        } else {
            format!("[back]  {} files", count)
        };
        return Some(canvas::text(16, 40, canvas::BODY_SIZE, Token::TextSecondary, &subtitle));
    }

    let rows = count.saturating_sub(scroll).min(visible_rows(height));
    let row_ops = if rows == 0 { 1 } else { rows * 2 };
    let row_base = 2u64;
    let controls = row_base + row_ops as u64;
    if index >= row_base && index < controls {
        if rows == 0 {
            return Some(canvas::text(
                16,
                ROW_Y + 8, canvas::BODY_SIZE,
                Token::TextTertiary,
                "No files",
            ));
        }
        let relative = (index - row_base) as usize;
        let row = relative / 2;
        if relative % 2 == 0 {
            return Some(canvas::rect(
                16,
                ROW_Y + row as i32 * ROW_H,
                (width - 32).max(1) as u32,
                40,
                Token::SurfaceRaised,
            ));
        }
        let (bytes, len) = row_text(row)?;
        let text = core::str::from_utf8(&bytes[..len]).unwrap_or("?");
        return Some(canvas::text(
            24,
            ROW_Y + 8 + row as i32 * ROW_H, canvas::BODY_SIZE,
            Token::TextPrimary,
            text,
        ));
    }
    if index == controls {
        return Some(canvas::text(16, height - 24, canvas::BODY_SIZE, Token::Accent, "[up]"));
    }
    if index == controls + 1 {
        let remaining = count.saturating_sub(scroll + rows);
        let label = if remaining == 0 {
            String::from("[down]")
        } else {
            format!("[down] +{}", remaining)
        };
        return Some(canvas::text(88, height - 24, canvas::BODY_SIZE, Token::Accent, &label));
    }
    None
}

fn render_preview(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    if index == 0 {
        let model = MODEL.lock();
        let name = core::str::from_utf8(&model.name[..model.name_len]).unwrap_or("File");
        return Some(canvas::text(16, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, name));
    }
    if index == 1 {
        return Some(canvas::text(16, 40, canvas::BODY_SIZE, Token::Accent, "[back]"));
    }
    let (kind, scroll, total) = {
        let model = MODEL.lock();
        let total = if model.kind == PreviewKind::Text {
            wrapped_line_count(&model.preview[..model.preview_len], wrap_columns(width))
        } else {
            0
        };
        (model.kind, model.scroll, total)
    };
    match kind {
        PreviewKind::Image => match index {
            2 => Some(canvas::rect(
                16,
                72,
                (width - 32).max(1) as u32,
                (height - 128).max(40) as u32,
                Token::Info,
            )),
            3 => Some(canvas::text(
                24,
                80,
                canvas::BODY_SIZE,
                Token::AccentContrast,
                "Image preview",
            )),
            4 => Some(canvas::text(
                24,
                112,
                canvas::BODY_SIZE,
                Token::AccentContrast,
                "decoder pending",
            )),
            _ => None,
        },
        PreviewKind::Text => {
            let rows = total
                .saturating_sub(scroll)
                .min(visible_preview_lines(height));
            let controls = 2 + rows as u64;
            if index >= 2 && index < controls {
                return preview_text_op(width, (index - 2) as usize);
            }
            if index == controls {
                return Some(canvas::text(16, height - 24, canvas::BODY_SIZE, Token::Accent, "[up]"));
            }
            if index == controls + 1 {
                let remaining = total.saturating_sub(scroll + rows);
                let label = if remaining == 0 {
                    String::from("[down]")
                } else {
                    format!("[down] +{}", remaining)
                };
                return Some(canvas::text(88, height - 24, canvas::BODY_SIZE, Token::Accent, &label));
            }
            None
        }
        PreviewKind::Binary if index == 2 => Some(canvas::text(
            16,
            72, canvas::BODY_SIZE,
            Token::TextSecondary,
            "Binary file; preview unavailable",
        )),
        PreviewKind::ReadError if index == 2 => Some(canvas::text(
            16,
            72, canvas::BODY_SIZE,
            Token::Error,
            "File could not be read",
        )),
        PreviewKind::None if index == 2 => Some(canvas::text(
            16,
            72, canvas::BODY_SIZE,
            Token::TextSecondary,
            "No file selected",
        )),
        _ => None,
    }
}

/// Fetch one frame operation. Indices are dense: `None` means end-of-frame.
pub fn render_op(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    if width < 64 || height < 128 {
        return None;
    }
    // Copy the discriminant before entering either renderer. Keeping the lock
    // guard as the match scrutinee would extend its temporary lifetime through
    // the match and deadlock when the renderer takes a short model snapshot.
    let view = MODEL.lock().view;
    match view {
        VIEW_ROOT | VIEW_FOLDER => render_list(width, height, index),
        VIEW_PREVIEW => render_preview(width, height, index),
        _ => None,
    }
}
