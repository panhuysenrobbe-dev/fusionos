//! Notes model: a scrolling list and a real editor over `notes_store`.
//!
//! The ring-3 application remains a thin view. It forwards taps and keys and
//! fetches formatted lines; note content lives only in the shared store used
//! by the Agent, terminal, palette search, and persistence. There is no second
//! app-side note cache to become stale.
//!
//! Two layouts share this model:
//! * phone (`width < 480`): list and editor are separate, full-width views;
//! * desktop (`width >= 480`): the list and editor are visible side by side.
//!
//! The original `line(view, index)` ABI is retained for existing consumers.
//! New native rendering uses `render_line(width, height, index)`, which also
//! supplies position, font size, and semantic color token. Both entry points
//! read the same model and store.

use super::canvas;
use super::notes_store::{self, NotesError};
use crate::spinlock::IrqSpinLock;
use crate::ui::theme::Token;
use alloc::string::String;

pub const VIEW_LIST: u8 = 0;
pub const VIEW_EDITOR: u8 = 1;

/// Width at which the workspace changes from stacked phone views to a split
/// desktop workspace. This is a layout threshold, not a hardware claim.
pub const DESKTOP_MIN_WIDTH: i32 = 480;
/// List geometry shared by rendering and hit-testing.
pub const ADD_RECT: (i32, i32, i32, i32) = (16, 40, 144, 32);
pub const ROW_Y0: i32 = 80;
pub const ROW_H: i32 = 56;
pub const ROW_X: (i32, i32) = (16, 288);
/// Legacy phone-editor geometry.
pub const SAVE_RECT: (i32, i32, i32, i32) = (16, 208, 80, 32);
/// Editor lines contain at most 32 ASCII columns, matching the draw-text ABI.
pub const WRAP: usize = 32;
pub const EDITOR_VISIBLE: usize = 8;
const CONTROLS_H: i32 = 32;

struct Model {
    view: u8,
    /// Zero means a new note; otherwise this is the shared-store note id.
    editing: u32,
    draft: [u8; notes_store::NOTE_CAP],
    draft_len: usize,
    /// Newest-first list offset, bounded by the current viewport on use.
    scroll: usize,
    notice: Option<&'static str>,
}

static MODEL: IrqSpinLock<Model> = IrqSpinLock::new(Model {
    view: VIEW_LIST,
    editing: 0,
    draft: [0; notes_store::NOTE_CAP],
    draft_len: 0,
    scroll: 0,
    notice: None,
});

/// Reset view state only. Tests reset the shared store separately.
pub fn reset() {
    let mut m = MODEL.lock();
    m.view = VIEW_LIST;
    m.editing = 0;
    m.draft = [0; notes_store::NOTE_CAP];
    m.draft_len = 0;
    m.scroll = 0;
    m.notice = None;
}

pub fn view() -> u8 {
    MODEL.lock().view
}

/// Current newest-first scrolling offset (test and accessibility hook).
pub fn scroll_offset() -> usize {
    MODEL.lock().scroll
}

/// Copy the draft out without holding the model lock for the caller.
pub fn draft_text() -> String {
    let m = MODEL.lock();
    String::from_utf8_lossy(&m.draft[..m.draft_len]).into_owned()
}

/// Number of complete note rows visible at this surface height.
pub fn visible_rows(height: i32) -> usize {
    let rows = (height.max(ROW_Y0 + CONTROLS_H + ROW_H) - ROW_Y0 - CONTROLS_H) / ROW_H;
    (rows as usize).clamp(1, notes_store::MAX_NOTES)
}

/// Left edge of the editor. Desktop uses a fixed 320 px list column so the
/// growing screen width benefits the editing pane rather than the note rows.
pub fn editor_x(width: i32) -> i32 {
    if width >= DESKTOP_MIN_WIDTH { 336 } else { 16 }
}

fn max_scroll(height: i32) -> usize {
    notes_store::count().saturating_sub(visible_rows(height))
}

fn clamp_scroll(height: i32) {
    let max = max_scroll(height);
    let mut m = MODEL.lock();
    m.scroll = m.scroll.min(max);
}

/// Scroll by a signed row count. Saturating arithmetic keeps repeated taps at
/// either end harmless and avoids signed/unsigned wraparound.
pub fn scroll(delta: i32) {
    scroll_layout(delta, 240);
}

pub fn scroll_layout(delta: i32, height: i32) {
    let max = max_scroll(height);
    let mut m = MODEL.lock();
    m.scroll = if delta < 0 {
        m.scroll.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        m.scroll.saturating_add(delta as usize).min(max)
    };
}

/// Open an existing shared-store note. Unknown ids are ignored.
pub fn open_note(id: u32) {
    let Some(note) = notes_store::get(id) else {
        return;
    };
    let mut m = MODEL.lock();
    m.editing = id;
    m.draft = [0; notes_store::NOTE_CAP];
    let len = note.len();
    m.draft[..len].copy_from_slice(&note.text().as_bytes()[..len]);
    m.draft_len = len;
    m.notice = None;
    m.view = VIEW_EDITOR;
}

fn new_note() {
    let mut m = MODEL.lock();
    m.editing = 0;
    m.draft = [0; notes_store::NOTE_CAP];
    m.draft_len = 0;
    m.notice = None;
    m.view = VIEW_EDITOR;
}

/// Save through the shared store, then return to the list on phone. Desktop
/// continues to show both panes because its layout does not depend on `view`.
pub fn save() {
    let (id, len) = {
        let m = MODEL.lock();
        (m.editing, m.draft_len)
    };
    let draft = {
        let m = MODEL.lock();
        let mut buf = [0u8; notes_store::NOTE_CAP];
        buf[..len].copy_from_slice(&m.draft[..len]);
        buf
    };
    let text = core::str::from_utf8(&draft[..len]).unwrap_or("");
    let result = if id == 0 {
        if len == 0 { Ok(0) } else { notes_store::create(text) }
    } else {
        notes_store::update(id, text).map(|_| id)
    };
    let mut m = MODEL.lock();
    match result {
        Ok(_) => {
            m.view = VIEW_LIST;
            m.editing = 0;
            m.scroll = 0;
            m.notice = None;
        }
        Err(NotesError::Full) => m.notice = Some("notebook is full"),
        Err(NotesError::NoSuchNote) => m.notice = Some("note was deleted"),
        Err(NotesError::InvalidId) => m.notice = Some("note id is invalid"),
    }
}

/// Append printable ASCII, insert a newline, or remove one UTF-8 scalar.
/// Editor-only on phone; on desktop a tap in the editing pane selects the
/// editor view first, after which this exact same path handles keys.
pub fn key(c: char) {
    let mut m = MODEL.lock();
    if m.view != VIEW_EDITOR {
        return;
    }
    m.notice = None;
    match c {
        '\x08' => {
            if m.draft_len > 0 {
                let mut n = m.draft_len - 1;
                while n > 0 && (m.draft[n] & 0xC0) == 0x80 {
                    n -= 1;
                }
                m.draft_len = n;
            }
        }
        '\n' => {
            if m.draft_len < notes_store::NOTE_CAP {
                let len = m.draft_len;
                m.draft[len] = b'\n';
                m.draft_len += 1;
            }
        }
        c if (' '..='~').contains(&c) => {
            if m.draft_len < notes_store::NOTE_CAP {
                let len = m.draft_len;
                m.draft[len] = c as u8;
                m.draft_len += 1;
            }
        }
        _ => {}
    }
}

/// Legacy 320x240 hit-testing entry point.
pub fn tap(x: i32, y: i32) {
    tap_layout(x, y, 320, 240);
}

/// Layout-aware hit-testing used by the native application.
pub fn tap_layout(x: i32, y: i32, width: i32, height: i32) {
    if in_rect(x, y, ADD_RECT) {
        new_note();
        return;
    }

    let controls_y = height - CONTROLS_H;
    let list_controls_active = view() == VIEW_LIST || width >= DESKTOP_MIN_WIDTH;
    if list_controls_active && y >= controls_y && y < controls_y + CONTROLS_H && x < 176 {
        if x < 80 {
            scroll_layout(-1, height);
        } else if x >= 88 {
            scroll_layout(1, height);
        }
        return;
    }

    if width >= DESKTOP_MIN_WIDTH && x >= editor_x(width) {
        let save_rect = (editor_x(width), height - CONTROLS_H, 80, CONTROLS_H);
        if in_rect(x, y, save_rect) {
            save();
        } else {
            // The desktop workspace keeps both panes visible; this state only
            // records which pane receives subsequent keyboard input.
            MODEL.lock().view = VIEW_EDITOR;
        }
        return;
    }

    match view() {
        VIEW_LIST => tap_list(x, y, height),
        VIEW_EDITOR => {
            if in_rect(x, y, SAVE_RECT) {
                save();
            }
        }
        _ => {}
    }
}

fn in_rect(x: i32, y: i32, r: (i32, i32, i32, i32)) -> bool {
    x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
}

fn tap_list(x: i32, y: i32, height: i32) {
    if x < ROW_X.0 || x >= ROW_X.0 + ROW_X.1 || y < ROW_Y0 {
        return;
    }
    let row = (y - ROW_Y0) / ROW_H;
    if row < 0 || row as usize >= visible_rows(height) {
        return;
    }
    clamp_scroll(height);
    let index = MODEL.lock().scroll + row as usize;
    let notes = notes_store::list_newest_first();
    if let Some(note) = notes.get(index) {
        open_note(note.id);
    }
}

// ---------------------------------------------------------------------------
// Legacy text-line ABI
// ---------------------------------------------------------------------------

/// Fetch one pre-formatted line for the original list/editor ABI.
pub fn line(view: u8, idx: u64) -> Option<([u8; 64], usize)> {
    let mut out = [0u8; 64];
    let n = match view {
        VIEW_LIST => list_line_layout(idx, 240, &mut out)?,
        VIEW_EDITOR => editor_line(idx, &mut out)?,
        _ => return None,
    };
    Some((out, n))
}

/// Sanitize arbitrary shared-store UTF-8 to the draw-text ABI's printable
/// ASCII subset. Truncation of source strings happens on char boundaries.
fn put(out: &mut [u8; 64], s: &str) -> usize {
    let b = s.as_bytes();
    let take = b.len().min(64);
    for i in 0..take {
        out[i] = if (0x20..=0x7e).contains(&b[i]) { b[i] } else { b'?' };
    }
    take
}

fn capped(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

fn list_line_layout(idx: u64, height: i32, out: &mut [u8; 64]) -> Option<usize> {
    clamp_scroll(height);
    let visible = visible_rows(height);
    let controls = 2 + visible as u64 * 2;
    match idx {
        0 => Some(put(out, "Notes")),
        1 => Some(put(out, "[+] new note")),
        2..=7 | 8..=41 if idx < controls => {
            let row = ((idx - 2) / 2) as usize;
            let is_preview = idx % 2 == 1;
            let scroll = MODEL.lock().scroll;
            let notes = notes_store::list_newest_first();
            let note = notes.get(scroll + row)?;
            if is_preview {
                let text = note.text();
                let rest = match text.find('\n') {
                    Some(i) => &text[i + 1..],
                    None => "",
                };
                Some(put(out, if rest.is_empty() { "-" } else { capped(rest, 40) }))
            } else {
                Some(put(out, capped(note.title(), 30)))
            }
        }
        _ if idx == controls => {
            let offset = MODEL.lock().scroll;
            Some(put(out, if offset == 0 { "[up]" } else { "[up] newer" }))
        }
        _ if idx == controls + 1 => {
            let remaining = notes_store::count().saturating_sub(MODEL.lock().scroll + visible);
            if remaining == 0 {
                Some(put(out, "[down]"))
            } else {
                // The exact remaining count is useful and bounded to 19 rows.
                let mut n = put(out, "[down] +");
                if remaining >= 10 {
                    out[n] = b'0' + (remaining / 10) as u8;
                    n += 1;
                }
                out[n] = b'0' + (remaining % 10) as u8;
                Some(n + 1)
            }
        }
        _ => None,
    }
}

/// Split the draft into hard-newline and soft-wrapped display lines.
fn draft_lines<'a>(draft: &'a [u8], lines: &mut [&'a [u8]; 64]) -> usize {
    let mut n = 0;
    for segment in draft.split(|&b| b == b'\n') {
        if segment.is_empty() {
            if n < lines.len() {
                lines[n] = segment;
                n += 1;
            }
            continue;
        }
        for chunk in segment.chunks(WRAP) {
            if n >= lines.len() {
                return n;
            }
            lines[n] = chunk;
            n += 1;
        }
    }
    n
}

fn editor_line(idx: u64, out: &mut [u8; 64]) -> Option<usize> {
    let m = MODEL.lock();
    match idx {
        0 => Some(put(out, if m.editing == 0 { "New note" } else { "Edit note" })),
        1..=8 => {
            let mut lines: [&[u8]; 64] = [&[]; 64];
            let total = draft_lines(&m.draft[..m.draft_len], &mut lines);
            let visible = EDITOR_VISIBLE.min(total);
            let skip = total - visible;
            let slot = (idx - 1) as usize;
            if slot >= visible {
                return None;
            }
            let text = lines[skip + slot];
            if text.is_empty() {
                return None;
            }
            for (i, &b) in text.iter().enumerate() {
                out[i] = if (0x20..=0x7e).contains(&b) { b } else { b'?' };
            }
            Some(text.len())
        }
        9 => Some(put(out, "[save]")),
        10 => m.notice.map(|s| put(out, s)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Responsive native-rendering ABI
// ---------------------------------------------------------------------------

/// One positioned, semantically colored text run. The ring-3 blob performs no
/// layout arithmetic or formatting; it simply draws these runs in order.
pub struct RenderLine {
    pub x: i32,
    pub y: i32,
    pub size: u8,
    pub token: u8,
    pub bytes: [u8; 64],
    pub len: usize,
}

fn run(x: i32, y: i32, size: u8, token: Token, source: ([u8; 64], usize)) -> RenderLine {
    RenderLine {
        x,
        y,
        size,
        token: token as u8,
        bytes: source.0,
        len: source.1,
    }
}

fn positioned_list_line(idx: u64, height: i32, x: i32) -> Option<RenderLine> {
    let mut out = [0u8; 64];
    let len = list_line_layout(idx, height, &mut out)?;
    let visible = visible_rows(height) as u64;
    let controls = 2 + visible * 2;
    let result = match idx {
        0 => run(x, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, (out, len)),
        1 => run(
            x + 8,
            ADD_RECT.1 + 8,
            canvas::BODY_SIZE,
            Token::Accent,
            (out, len),
        ),
        _ if idx < controls => {
            let row = ((idx - 2) / 2) as i32;
            if idx % 2 == 0 {
                run(
                    x,
                    ROW_Y0 + 8 + row * ROW_H,
                    canvas::BODY_SIZE,
                    Token::TextPrimary,
                    (out, len),
                )
            } else {
                run(
                    x,
                    ROW_Y0 + 32 + row * ROW_H,
                    canvas::BODY_SIZE,
                    Token::TextSecondary,
                    (out, len),
                )
            }
        }
        _ if idx == controls => run(
            x,
            height - CONTROLS_H,
            canvas::BODY_SIZE,
            Token::Accent,
            (out, len),
        ),
        _ => run(
            x + 72,
            height - CONTROLS_H,
            canvas::BODY_SIZE,
            Token::Accent,
            (out, len),
        ),
    };
    Some(result)
}

/// Return one run for the responsive workspace, or `None` after the final run.
pub fn render_line(width: i32, height: i32, idx: u64) -> Option<RenderLine> {
    if width <= 0 || height <= 0 {
        return None;
    }
    if width < DESKTOP_MIN_WIDTH {
        return match view() {
            VIEW_LIST => positioned_list_line(idx, height, 16),
            VIEW_EDITOR => positioned_editor_line(idx, height, 16),
            _ => None,
        };
    }

    let visible = visible_rows(height) as u64;
    let editor_base = 2 + visible * 2 + 2;
    if idx < editor_base {
        positioned_list_line(idx, height, 16)
    } else {
        positioned_editor_line(idx - editor_base, height, editor_x(width))
    }
}

fn positioned_editor_line(idx: u64, height: i32, x: i32) -> Option<RenderLine> {
    let mut out = [0u8; 64];
    let len = editor_line(idx, &mut out)?;
    let result = match idx {
        0 => run(x, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, (out, len)),
        1..=8 => run(
            x,
            24 + idx as i32 * 24,
            canvas::BODY_SIZE,
            Token::TextPrimary,
            (out, len),
        ),
        9 => run(
            x + 8,
            height - CONTROLS_H,
            canvas::BODY_SIZE,
            Token::Accent,
            (out, len),
        ),
        _ => run(
            x + 96,
            height - CONTROLS_H,
            canvas::BODY_SIZE,
            Token::Warning,
            (out, len),
        ),
    };
    Some(result)
}
