//! The five dock apps behind shell::App, in APP_NAMES order.
//!
//! Persistence surface used by wasm.rs:
//! - `Notes { notes, next_id }`, with `Note { id, title, body }`. At most 16
//!   notes; titles are limited to 48 bytes and bodies to 2048 bytes.
//! - `Settings { dark, accent, brightness, wifi, bluetooth, airplane }`.
//!   `accent` is an index into `shell::ACCENTS`.
//! - `Terminal { log, input, history }`: 128 scrollback lines, 32 history
//!   entries, and 128-byte input/history entries.
//! - `Calc { shown, acc, op, fresh }`; the display is at most 32 bytes.
//! - `DreamState`: pending flag, acceptance flag, counter, and fixed-size text.
//! Editor selection, focus, dream-view scrolling and active drags are
//! transient. All persisted text is printable ASCII (plus newlines in note
//! bodies, dream logs and the terminal log), so a 64 KiB save buffer covers
//! the complete documented maximum state.

#[path = "apps/dream.rs"]
pub mod dream;

use crate::font;
use crate::shell::{
    argb, hit, notify, rrect, theme, update_theme, wall_ms, App, ACCENTS,
    KEY_BACKSPACE, KEY_ENTER, KEY_ESCAPE, R,
};
use crate::surface::SurfaceMut;
use crate::theme::Token;
use crate::ui::{self, Event};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write};

pub const MAX_NOTES: usize = 16;
pub const NOTE_TITLE_MAX: usize = 48;
pub const NOTE_BODY_MAX: usize = 2048;
pub const TERMINAL_LOG_LINES: usize = 128;
pub const TERMINAL_HISTORY_MAX: usize = 32;
pub const TERMINAL_INPUT_MAX: usize = 128;
pub const CALC_SHOWN_MAX: usize = 32;
pub const DREAM_LOG_MAX: usize = 2048;

pub fn open(i: usize) -> Box<dyn App> {
    match i {
        0 => Box::new(Settings::new()),
        1 => Box::new(Notes::new()),
        2 => Box::new(Calc::new()),
        3 => Box::new(Clock { start: None, acc: 0, shown: (None, 0) }),
        _ => Box::new(Terminal::new()),
    }
}

const FONT_HEIGHT: i32 = 32;

/// Live colours for one draw pass. Everything is read from the shell theme at
/// draw time, so dark/light and accent changes reach every app immediately.
#[derive(Clone, Copy)]
struct Palette {
    card: u32,
    text: u32,
    muted: u32,
    accent: u32,
    on_accent: u32,
    ok: u32,
    line: u32,
}

fn palette() -> Palette {
    Palette {
        card: argb(Token::SurfaceRaised),
        text: argb(Token::TextPrimary),
        muted: argb(Token::TextSecondary),
        accent: argb(Token::Accent),
        on_accent: argb(Token::AccentContrast),
        ok: argb(Token::Success),
        line: argb(Token::Border),
    }
}

fn cell(body: R) -> i32 {
    (body.2 / 270).max(1)
}

/// App input and labels are printable ASCII. Return a prefix that fits
/// without splitting a glyph at the right edge.
fn prefix(s: &str, width: i32) -> &str {
    let mut used = 0;
    for i in 0..s.len() {
        used += font::measure(&s[i..i + 1], FONT_HEIGHT);
        if used > width {
            return &s[..i];
        }
    }
    s
}

fn centered(t: &mut SurfaceMut, (x, y, w, h): R, color: u32, s: &str) {
    let s = prefix(s, w);
    let left = x + (w - font::measure(s, FONT_HEIGHT)) / 2;
    font::draw(t, s, left, y + (h - FONT_HEIGHT) / 2, FONT_HEIGHT, color);
}

/// Show the most recent lines, including an empty line after a newline.
fn draw_tail(t: &mut SurfaceMut, body: R, s: &str, color: u32) {
    let c = cell(body);
    let width = body.2 - 24 * c;
    let height = body.3 - 16 * c;
    if width <= 0 || height < FONT_HEIGHT {
        return;
    }
    let leading = (12 * c).max(FONT_HEIGHT + c);
    let rows = (1 + (height - FONT_HEIGHT) / leading) as usize;
    let mut lines = Vec::new();
    for mut line in s.split('\n') {
        loop {
            let part = prefix(line, width);
            lines.push(part);
            if part.len() == line.len() {
                break;
            }
            line = &line[part.len().max(1)..];
        }
    }
    for (i, line) in lines[lines.len().saturating_sub(rows)..].iter().enumerate() {
        font::draw(
            t,
            line,
            body.0 + 12 * c,
            body.1 + 8 * c + i as i32 * leading,
            FONT_HEIGHT,
            color,
        );
    }
}

/// Applies a typed key to `s`, limiting its byte length; false for ignored keys.
fn edit(s: &mut String, k: u32, max: usize) -> bool {
    match k {
        KEY_BACKSPACE => {
            s.pop();
        }
        32..=126 => {
            if s.len() < max {
                s.push(k as u8 as char);
            }
        }
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// Dream Log
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct DreamState {
    pub pending: bool,
    /// True when the latest completed dream was accepted rather than discarded.
    pub accepted: bool,
    pub counter: u32,
    pub len: usize,
    pub text: [u8; DREAM_LOG_MAX],
}

impl DreamState {
    const fn new() -> Self {
        Self {
            pending: false,
            accepted: false,
            counter: 0,
            len: 0,
            text: [0; DREAM_LOG_MAX],
        }
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }
}

static DREAM: ui::Lock<DreamState> = ui::Lock::new(DreamState::new());

/// Accepted dreams are imported through Notes::create the next time the Notes
/// app is opened. Ids are assigned there so restored notebook ids stay unique.
static DREAM_NOTES: ui::Lock<Vec<Note>> = ui::Lock::new(Vec::new());

/// Copyable persistence handoff for the platform save/load implementation.
pub fn dream_snapshot() -> DreamState {
    *DREAM.lock()
}

/// Restore a previously saved dream without generating a replacement.
pub fn restore_dream(state: DreamState) {
    *DREAM.lock() = state;
}

pub fn dream_pending() -> bool {
    DREAM.lock().pending
}

/// Dream Log entries recorded so far, for the Enterprise dashboard.
pub fn dream_entry_count() -> usize {
    dream_snapshot().counter as usize
}

fn dream_text() -> String {
    String::from(DREAM.lock().text())
}

struct DreamWriter<'a> {
    state: &'a mut DreamState,
}

impl Write for DreamWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let available = DREAM_LOG_MAX - self.state.len;
        let n = s.len().min(available);
        let from = self.state.len;
        self.state.text[from..from + n].copy_from_slice(&s.as_bytes()[..n]);
        self.state.len += n;
        if n == s.len() { Ok(()) } else { Err(fmt::Error) }
    }
}

/// Conceptual six-layer memory mapping over shell state persisted today:
/// (1) Notes = notebook entries; (2) Terminal = command history;
/// (3) Calculator = display/operator state and calculation history;
/// (4) Settings = dark/light, accent, brightness and toggles;
/// (5) Notifications = the shell inbox; (6) AI chats = Ask FusionOS history.
/// This deterministic pass uses no LLM, allocation, or floating point.
pub fn run_local_dream() {
    // Both counters are read before DREAM is taken, and no guard outlives its
    // own statement, so at most one lock is held here and the acquisition order
    // matches accept_dream() (DREAM_NOTES -> DREAM).
    let activity = *DREAM_ACTIVITY.lock();
    let queued_notes = DREAM_NOTES.lock().len() as u32;

    let th = theme();
    let accent = ACCENTS
        .iter()
        .position(|&c| c == th.accent_colour())
        .unwrap_or(0);
    let mode = if th.dark { "dark" } else { "light" };

    let mut dream = DREAM.lock();
    if dream.pending {
        return;
    }
    dream.counter = dream.counter.wrapping_add(1).max(1);
    dream.len = 0;
    dream.accepted = false;
    let counter = dream.counter;
    {
        let mut out = DreamWriter { state: &mut *dream };
        let _ = writeln!(out, "FusionOS Dream Log #{}", counter);
        let _ = writeln!(
            out,
            "1 Notes: {} saved; latest {}",
            activity.notes.saturating_add(queued_notes),
            activity.recent(0)
        );
        let _ = writeln!(
            out,
            "2 Terminal: {} commands; latest {}",
            activity.terminal,
            activity.recent(1)
        );
        let _ = writeln!(
            out,
            "3 Calculator: {} calculations; latest {}",
            activity.calculations,
            activity.recent(2)
        );
        let _ = writeln!(
            out,
            "4 Settings: {}, accent {}, brightness {}",
            mode,
            accent + 1,
            th.brightness
        );
        let _ = writeln!(
            out,
            "5 Notifications: {} recorded; latest {}",
            activity.notifications,
            activity.recent(4)
        );
        let _ = writeln!(
            out,
            "6 AI chats: {} prompts; latest {}",
            activity.chats,
            activity.recent(5)
        );
    }
    dream.pending = true;
}

const DREAM_RECENT_MAX: usize = 64;

#[derive(Clone, Copy)]
struct DreamActivity {
    notes: u32,
    terminal: u32,
    calculations: u32,
    notifications: u32,
    chats: u32,
    recent: [[u8; DREAM_RECENT_MAX]; 6],
    recent_len: [usize; 6],
}

impl DreamActivity {
    const fn new() -> Self {
        Self {
            notes: 0,
            terminal: 0,
            calculations: 0,
            notifications: 0,
            chats: 0,
            recent: [[0; DREAM_RECENT_MAX]; 6],
            recent_len: [0; 6],
        }
    }

    fn recent(&self, layer: usize) -> &str {
        let len = self.recent_len[layer];
        if len == 0 {
            return "none";
        }
        core::str::from_utf8(&self.recent[layer][..len]).unwrap_or("none")
    }
}

static DREAM_ACTIVITY: ui::Lock<DreamActivity> = ui::Lock::new(DreamActivity::new());

/// Record a persisted item for the next deterministic local dream. Layer
/// numbers are zero-based in the order documented above run_local_dream().
pub fn record_dream_activity(layer: usize, text: &str) {
    if layer >= 6 {
        return;
    }
    let mut activity = DREAM_ACTIVITY.lock();
    match layer {
        0 => activity.notes = activity.notes.saturating_add(1),
        1 => activity.terminal = activity.terminal.saturating_add(1),
        2 => activity.calculations = activity.calculations.saturating_add(1),
        4 => activity.notifications = activity.notifications.saturating_add(1),
        5 => activity.chats = activity.chats.saturating_add(1),
        _ => {}
    }
    let mut len = text.len().min(DREAM_RECENT_MAX);
    while !text.is_char_boundary(len) {
        len -= 1;
    }
    activity.recent[layer] = [0; DREAM_RECENT_MAX];
    activity.recent[layer][..len].copy_from_slice(&text.as_bytes()[..len]);
    activity.recent_len[layer] = len;
}

fn dream_note_title(counter: u32) -> String {
    let Some(ms) = wall_ms() else {
        return format!("Dream Log #{}", counter);
    };
    let days = (ms / 86_400_000) as i64;
    let doe = (days + 719_468).rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = yoe + if month <= 2 { 1 } else { 0 };
    format!("Dream Log {:04}-{:02}-{:02} #{}", year, month, day, counter)
}

fn accept_dream() {
    let state = dream_snapshot();
    if !state.pending {
        return;
    }
    let title = dream_note_title(state.counter);
    let body = String::from(state.text());
    DREAM_NOTES.lock().push(Note { id: 0, title, body });
    let mut dream = DREAM.lock();
    dream.pending = false;
    dream.accepted = true;
    drop(dream);
    notify("Dream Log", "Accepted into Notes");
}

fn discard_dream() {
    let mut dream = DREAM.lock();
    dream.pending = false;
    dream.accepted = false;
    drop(dream);
    notify("Dream Log", "Pending dream discarded");
}

struct DreamView {
    open: bool,
    scroll: usize,
    drag: Option<(i32, usize)>,
}

static DREAM_VIEW: ui::Lock<DreamView> = ui::Lock::new(DreamView {
    open: false,
    scroll: 0,
    drag: None,
});

const SETTINGS: [&str; 3] = ["Wi-Fi", "Bluetooth", "Airplane mode"];
const DREAM_ROW: usize = 3;

pub struct Settings {
    pub dark: bool,
    pub accent: u8,
    pub brightness: u8,
    pub wifi: bool,
    pub bluetooth: bool,
    pub airplane: bool,
}

impl Settings {
    pub fn new() -> Self {
        *DREAM_VIEW.lock() = DreamView { open: false, scroll: 0, drag: None };
        let th = theme();
        let accent = ACCENTS
            .iter()
            .position(|&c| c == th.accent_colour())
            .unwrap_or(0) as u8;
        Settings {
            dark: th.dark,
            accent,
            brightness: th.brightness,
            wifi: true,
            bluetooth: false,
            airplane: false,
        }
    }

    /// Apply restored theme fields to the shell's live theme.
    pub fn apply_theme(&self) {
        let index = (self.accent as usize).min(ACCENTS.len() - 1);
        update_theme(|t| {
            t.dark = self.dark;
            t.accent = ACCENTS[index];
            t.brightness = self.brightness;
        });
    }

    fn open_dream() {
        if !dream_pending() {
            run_local_dream();
        }
        *DREAM_VIEW.lock() = DreamView { open: true, scroll: 0, drag: None };
    }

    fn close_dream() {
        *DREAM_VIEW.lock() = DreamView { open: false, scroll: 0, drag: None };
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

fn setting_row(body: R, i: usize) -> R {
    let c = cell(body);
    let h = (20 * c).max(FONT_HEIGHT + 4 * c);
    (
        body.0 + 12 * c,
        body.1 + 8 * c + i as i32 * (h + 4 * c),
        body.2 - 24 * c,
        h,
    )
}

fn dream_back(body: R) -> R {
    let c = cell(body);
    (
        body.0 + 8 * c,
        body.1 + 4 * c,
        72 * c,
        (24 * c).max(FONT_HEIGHT + 4 * c),
    )
}

fn dream_button(body: R, index: usize) -> R {
    let c = cell(body);
    let h = (24 * c).max(FONT_HEIGHT + 8 * c);
    let gap = 4 * c;
    let width = (body.2 - 24 * c - gap) / 2;
    (
        body.0 + 12 * c + index as i32 * (width + gap),
        body.1 + body.3 - h - 8 * c,
        width,
        h,
    )
}

fn dream_text_rect(body: R) -> R {
    let c = cell(body);
    let back = dream_back(body);
    let accept = dream_button(body, 0);
    let top = back.1 + back.3 + 8 * c;
    (
        body.0 + 12 * c,
        top,
        body.2 - 24 * c,
        (accept.1 - 8 * c - top).max(0),
    )
}

/// Wrapped display lines, line leading, and completely visible row count.
fn dream_lines(body: R) -> (Vec<String>, i32, usize) {
    let area = dream_text_rect(body);
    let c = cell(body);
    let width = area.2 - 16 * c;
    let leading = (12 * c).max(FONT_HEIGHT + 2 * c);
    let rows = ((area.3 - 8 * c) / leading).max(1) as usize;
    let mut lines = Vec::new();
    if width > 0 {
        let text = dream_text();
        for mut line in text.split('\n') {
            loop {
                let part = prefix(line, width);
                lines.push(String::from(part));
                if part.len() == line.len() {
                    break;
                }
                line = &line[part.len().max(1)..];
            }
        }
    }
    if lines.is_empty() {
        lines.push(String::from("No pending dream."));
    }
    (lines, leading, rows)
}

fn dream_event(ev: Event, body: R) -> bool {
    match ev {
        Event::Tap { x, y } => {
            if hit(dream_back(body), x, y) {
                Settings::close_dream();
            } else if hit(dream_button(body, 0), x, y) {
                if dream_pending() {
                    accept_dream();
                }
                Settings::close_dream();
            } else if hit(dream_button(body, 1), x, y) {
                discard_dream();
                Settings::close_dream();
            }
            true
        }
        Event::DragStart { x, y } => {
            let mut view = DREAM_VIEW.lock();
            view.drag = if hit(dream_text_rect(body), x, y) {
                Some((0, view.scroll))
            } else {
                None
            };
            view.drag.is_some()
        }
        Event::Drag { dy, .. } => {
            let (lines, leading, rows) = dream_lines(body);
            let maximum = lines.len().saturating_sub(rows);
            let mut view = DREAM_VIEW.lock();
            let Some((_, initial)) = view.drag else {
                return false;
            };
            view.scroll = (initial as i32 - dy / leading.max(1))
                .clamp(0, maximum as i32) as usize;
            true
        }
        Event::Release { .. } => {
            let mut view = DREAM_VIEW.lock();
            let dragged = view.drag.take().is_some();
            dragged
        }
        Event::Swipe { dy, .. } => {
            let (lines, _, rows) = dream_lines(body);
            let maximum = lines.len().saturating_sub(rows);
            let mut view = DREAM_VIEW.lock();
            view.drag = None;
            if dy < 0 {
                view.scroll = view.scroll.saturating_add(rows).min(maximum);
            } else if dy > 0 {
                view.scroll = view.scroll.saturating_sub(rows);
            }
            true
        }
        Event::KeyDown(KEY_BACKSPACE) => {
            Settings::close_dream();
            true
        }
        _ => false,
    }
}

fn draw_dream(t: &mut SurfaceMut, body: R) {
    let p = palette();
    let c = cell(body);
    let back = dream_back(body);
    rrect(t, back, 8 * c, p.card, 255, 255);
    centered(t, back, p.text, "Back");
    font::draw(
        t,
        "Dream Log",
        back.0 + back.2 + 12 * c,
        back.1 + (back.3 - FONT_HEIGHT) / 2,
        FONT_HEIGHT,
        p.text,
    );

    let (lines, leading, rows) = dream_lines(body);
    let maximum = lines.len().saturating_sub(rows);
    let scroll = {
        let mut view = DREAM_VIEW.lock();
        view.scroll = view.scroll.min(maximum);
        view.scroll
    };
    let area = dream_text_rect(body);
    rrect(t, area, 8 * c, p.card, 255, 255);
    for (row, line) in lines.iter().skip(scroll).take(rows).enumerate() {
        font::draw(
            t,
            line,
            area.0 + 8 * c,
            area.1 + 4 * c + row as i32 * leading,
            FONT_HEIGHT,
            p.text,
        );
    }
    if maximum > 0 {
        let status = format!("{}/{}", scroll + 1, maximum + 1);
        font::draw(
            t,
            &status,
            area.0 + area.2 - 8 * c - font::measure(&status, 20),
            back.1 + (back.3 - 20) / 2,
            20,
            p.muted,
        );
    }

    for (index, label) in [(0, "Accept"), (1, "Discard")] {
        let button = dream_button(body, index);
        rrect(
            t,
            button,
            10 * c,
            if index == 0 { p.accent } else { p.card },
            255,
            255,
        );
        centered(
            t,
            button,
            if index == 0 { p.on_accent } else { p.text },
            label,
        );
    }
}

impl App for Settings {
    fn event(&mut self, ev: Event, body: R, _now: u64) -> bool {
        if DREAM_VIEW.lock().open {
            return dream_event(ev, body);
        }
        if let Event::Tap { x, y } = ev {
            if hit(setting_row(body, DREAM_ROW), x, y) {
                Settings::open_dream();
                return true;
            }
            if let Some(i) = (0..SETTINGS.len()).find(|&i| hit(setting_row(body, i), x, y)) {
                match i {
                    0 => self.wifi = !self.wifi,
                    1 => self.bluetooth = !self.bluetooth,
                    _ => self.airplane = !self.airplane,
                }
                return true;
            }
        }
        false
    }

    fn draw(&self, t: &mut SurfaceMut, body: R, _now: u64) {
        if DREAM_VIEW.lock().open {
            draw_dream(t, body);
            return;
        }
        let p = palette();
        let c = cell(body);
        let states = [self.wifi, self.bluetooth, self.airplane];
        for (i, name) in SETTINGS.iter().enumerate() {
            let r = setting_row(body, i);
            rrect(t, r, 6 * c, p.card, 255, 255);
            let on = states[i];
            let tr = (
                r.0 + r.2 - 22 * c,
                r.1 + (r.3 - 10 * c) / 2,
                16 * c,
                10 * c,
            );
            let left = r.0 + 6 * c;
            font::draw(
                t,
                prefix(name, tr.0 - 4 * c - left),
                left,
                r.1 + (r.3 - FONT_HEIGHT) / 2,
                FONT_HEIGHT,
                p.text,
            );
            rrect(t, tr, 5 * c, if on { p.ok } else { p.line }, 255, 255);
            let knob = (
                tr.0 + if on { 7 * c } else { c },
                tr.1 + c,
                8 * c,
                8 * c,
            );
            rrect(t, knob, 4 * c, p.text, 255, 255);
        }

        let row = setting_row(body, DREAM_ROW);
        let dream = dream_snapshot();
        rrect(t, row, 6 * c, p.card, 255, 255);
        font::draw(
            t,
            "Dream Log",
            row.0 + 6 * c,
            row.1 + (row.3 - FONT_HEIGHT) / 2,
            FONT_HEIGHT,
            p.text,
        );
        let status = if dream.pending {
            "Ready >"
        } else if dream.accepted {
            "Accepted - new >"
        } else {
            "None - create >"
        };
        let size = (6 * c).clamp(16, FONT_HEIGHT);
        font::draw(
            t,
            status,
            row.0 + row.2 - 6 * c - font::measure(status, size),
            row.1 + (row.3 - size) / 2,
            size,
            if dream.pending { p.accent } else { p.muted },
        );
    }
}

pub struct Note {
    pub id: u64,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoteFocus {
    Title,
    Body,
}

#[derive(Clone, Copy)]
struct NoteDrag {
    row: usize,
    offset: i32,
}

pub struct Notes {
    pub notes: Vec<Note>,
    pub next_id: u64,
    selected: Option<usize>,
    focus: NoteFocus,
    drag: Option<NoteDrag>,
    ignore_swipe: bool,
}

impl Notes {
    pub fn new() -> Self {
        let mut notes = Notes {
            notes: Vec::new(),
            next_id: 1,
            selected: None,
            focus: NoteFocus::Body,
            drag: None,
            ignore_swipe: false,
        };
        let queued = core::mem::take(&mut *DREAM_NOTES.lock());
        for note in queued {
            notes.insert(note.title, note.body);
        }
        notes
    }

    fn insert(&mut self, title: String, body: String) -> bool {
        if self.notes.len() >= MAX_NOTES {
            return false;
        }
        let mut id = self.next_id.max(1);
        while self.notes.iter().any(|note| note.id == id) {
            id = id.wrapping_add(1).max(1);
        }
        self.next_id = id.wrapping_add(1).max(1);
        self.notes.push(Note { id, title, body });
        true
    }

    fn create(&mut self) -> bool {
        if self.notes.len() >= MAX_NOTES {
            notify("Notes", "Note limit reached");
            return true;
        }
        if !self.insert(String::new(), String::new()) {
            return true;
        }
        self.selected = Some(self.notes.len() - 1);
        self.focus = NoteFocus::Title;
        record_dream_activity(0, "Untitled");
        true
    }

    fn remove(&mut self, row: usize) -> bool {
        if row >= self.notes.len() {
            return false;
        }
        self.notes.remove(row);
        true
    }

    fn row_at(&self, body: R, x: i32, y: i32) -> Option<usize> {
        (0..self.notes.len()).find(|&i| hit(note_row(body, i), x, y))
    }

    fn list_event(&mut self, ev: Event, body: R) -> bool {
        match ev {
            Event::Tap { x, y } => {
                self.ignore_swipe = false;
                if hit(note_add(body), x, y) {
                    return self.create();
                }
                if let Some(i) = self.row_at(body, x, y) {
                    self.selected = Some(i);
                    self.focus = NoteFocus::Body;
                    return true;
                }
                false
            }
            Event::DragStart { x, y } => {
                self.ignore_swipe = false;
                self.drag = self
                    .row_at(body, x, y)
                    .map(|row| NoteDrag { row, offset: 0 });
                self.drag.is_some()
            }
            Event::Drag { dx, dy, .. } => {
                let Some(drag) = &mut self.drag else {
                    return false;
                };
                if drag.offset == 0 && dy.abs() > dx.abs() {
                    return false;
                }
                let width = note_row(body, drag.row).2;
                let offset = dx.clamp(-width, 0);
                if offset == drag.offset {
                    return false;
                }
                drag.offset = offset;
                true
            }
            Event::Release { .. } => {
                let Some(drag) = self.drag.take() else {
                    return false;
                };
                self.ignore_swipe = true;
                if drag.offset < -note_row(body, drag.row).2 / 3 {
                    self.remove(drag.row);
                }
                true
            }
            Event::Swipe { .. } if self.ignore_swipe => {
                self.ignore_swipe = false;
                true
            }
            Event::Swipe { x, y, .. } => {
                if let Some(row) = self.row_at(body, x, y) {
                    return self.remove(row);
                }
                false
            }
            _ => false,
        }
    }

    fn editor_event(&mut self, ev: Event, body: R) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        match ev {
            Event::Tap { x, y } if hit(note_back(body), x, y) => {
                self.selected = None;
                true
            }
            Event::Tap { x, y } => {
                self.focus = if hit(note_title_rect(body), x, y) {
                    NoteFocus::Title
                } else {
                    NoteFocus::Body
                };
                true
            }
            Event::KeyDown(KEY_ESCAPE) => {
                self.selected = None;
                true
            }
            Event::KeyDown(KEY_ENTER) if self.focus == NoteFocus::Title => {
                self.focus = NoteFocus::Body;
                true
            }
            Event::KeyDown(KEY_ENTER) => {
                let note = &mut self.notes[index];
                if note.body.len() < NOTE_BODY_MAX {
                    note.body.push('\n');
                }
                true
            }
            Event::KeyDown(k) => {
                let note = &mut self.notes[index];
                match self.focus {
                    NoteFocus::Title => edit(&mut note.title, k, NOTE_TITLE_MAX),
                    NoteFocus::Body => edit(&mut note.body, k, NOTE_BODY_MAX),
                }
            }
            _ => false,
        }
    }

    fn draw_list(&self, t: &mut SurfaceMut, body: R) {
        let p = palette();
        let c = cell(body);
        let header = notes_header(body);
        let add = note_add(body);
        font::draw(
            t,
            "Notes",
            header.0,
            header.1 + (header.3 - FONT_HEIGHT) / 2,
            FONT_HEIGHT,
            p.text,
        );
        rrect(t, add, 8 * c, p.accent, 255, 255);
        centered(t, add, p.on_accent, "+");

        if self.notes.is_empty() {
            centered(t, note_row(body, 0), p.muted, "No notes yet");
            return;
        }

        let title_size = (8 * c).clamp(20, FONT_HEIGHT);
        let preview_size = (6 * c).clamp(14, 24);
        for (i, note) in self.notes.iter().enumerate() {
            let row = note_row(body, i);
            let offset = self
                .drag
                .filter(|drag| drag.row == i)
                .map_or(0, |drag| drag.offset);
            if offset < 0 {
                rrect(t, row, 10 * c, p.accent, 255, 255);
                centered(t, row, p.on_accent, "Delete");
            }
            let shifted = (row.0 + offset, row.1, row.2, row.3);
            rrect(t, shifted, 10 * c, p.card, 255, 255);
            let x = shifted.0 + 10 * c;
            let width = shifted.2 - 20 * c;
            let title = if note.title.is_empty() {
                "Untitled"
            } else {
                note.title.as_str()
            };
            let mut used = 0;
            let mut title_end = title.len();
            for (at, ch) in title.char_indices() {
                let mut buf = [0; 4];
                used += font::measure(ch.encode_utf8(&mut buf), title_size);
                if used > width {
                    title_end = at;
                    break;
                }
            }
            font::draw(
                t,
                &title[..title_end],
                x,
                shifted.1 + 4 * c,
                title_size,
                p.text,
            );
            let preview = note.body.split('\n').next().unwrap_or("");
            let preview = if preview.is_empty() && note.body.is_empty() {
                "No text"
            } else {
                preview
            };
            let mut used = 0;
            let mut preview_end = preview.len();
            for (at, ch) in preview.char_indices() {
                let mut buf = [0; 4];
                used += font::measure(ch.encode_utf8(&mut buf), preview_size);
                if used > width {
                    preview_end = at;
                    break;
                }
            }
            font::draw(
                t,
                &preview[..preview_end],
                x,
                shifted.1 + 25 * c,
                preview_size,
                p.muted,
            );
        }
    }

    fn draw_editor(&self, t: &mut SurfaceMut, body: R) {
        let Some(index) = self.selected else {
            return;
        };
        let note = &self.notes[index];
        let p = palette();
        let c = cell(body);
        let back = note_back(body);
        rrect(t, back, 8 * c, p.card, 255, 255);
        centered(t, back, p.text, "Back");

        let title_rect = note_title_rect(body);
        rrect(
            t,
            title_rect,
            8 * c,
            if self.focus == NoteFocus::Title { p.line } else { p.card },
            255,
            255,
        );
        let title = if self.focus == NoteFocus::Title {
            format!("{}_", note.title)
        } else {
            note.title.clone()
        };
        let title = if title.is_empty() { String::from("Title") } else { title };
        let colour = if note.title.is_empty() && self.focus != NoteFocus::Title {
            p.muted
        } else {
            p.text
        };
        font::draw(
            t,
            prefix(&title, title_rect.2 - 16 * c),
            title_rect.0 + 8 * c,
            title_rect.1 + (title_rect.3 - FONT_HEIGHT) / 2,
            FONT_HEIGHT,
            colour,
        );

        let editor = note_body_rect(body);
        if note.body.is_empty() && self.focus != NoteFocus::Body {
            draw_tail(t, editor, "No text", p.muted);
        } else {
            draw_tail(t, editor, &format!("{}_", note.body), p.text);
        }
    }
}

impl Default for Notes {
    fn default() -> Self {
        Self::new()
    }
}

fn notes_header(body: R) -> R {
    let c = cell(body);
    (
        body.0 + 8 * c,
        body.1 + 4 * c,
        body.2 - 16 * c,
        (24 * c).max(FONT_HEIGHT + 4 * c),
    )
}

fn note_add(body: R) -> R {
    let header = notes_header(body);
    (
        header.0 + header.2 - header.3,
        header.1,
        header.3,
        header.3,
    )
}

fn note_back(body: R) -> R {
    let c = cell(body);
    let header = notes_header(body);
    (header.0, header.1, 72 * c, header.3)
}

fn note_row(body: R, i: usize) -> R {
    let c = cell(body);
    let header = notes_header(body);
    let h = (48 * c).max(44);
    (
        body.0 + 8 * c,
        header.1 + header.3 + 4 * c + i as i32 * (h + 4 * c),
        body.2 - 16 * c,
        h,
    )
}

fn note_title_rect(body: R) -> R {
    let c = cell(body);
    let header = notes_header(body);
    (
        body.0 + 12 * c,
        header.1 + header.3 + 8 * c,
        body.2 - 24 * c,
        FONT_HEIGHT + 8 * c,
    )
}

fn note_body_rect(body: R) -> R {
    let c = cell(body);
    let title = note_title_rect(body);
    let y = title.1 + title.3 + 8 * c;
    (
        body.0,
        y,
        body.2,
        (body.1 + body.3 - y - 8 * c).max(0),
    )
}

impl App for Notes {
    fn event(&mut self, ev: Event, body: R, _now: u64) -> bool {
        if self.selected.is_some() {
            self.editor_event(ev, body)
        } else {
            self.list_event(ev, body)
        }
    }

    fn draw(&self, t: &mut SurfaceMut, body: R, _now: u64) {
        if self.selected.is_some() {
            self.draw_editor(t, body);
        } else {
            self.draw_list(t, body);
        }
    }
}

const KEYS: &[u8; 16] = b"789/456*123-C0=+";

fn calc_key(body: R, i: usize) -> R {
    let c = cell(body);
    let kw = (body.2 - 36 * c) / 4;
    (
        body.0 + 12 * c + (i % 4) as i32 * (kw + 4 * c),
        body.1 + 56 * c + (i / 4) as i32 * 44 * c,
        kw,
        40 * c,
    )
}

const CALC_SCALE: i64 = 1_000_000;

pub struct Calc {
    pub shown: String,
    /// Six-digit decimal fixed point.
    pub acc: i64,
    /// Pending operator; b'=' means none.
    pub op: u8,
    /// The next digit starts a new number.
    pub fresh: bool,
}

fn parse_fixed(s: &str) -> i64 {
    let (sign, s) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        _ => (1, s),
    };
    let mut parts = s.split('.');
    let whole = parts.next().unwrap_or("0").parse::<i64>().unwrap_or(0);
    let mut frac = 0;
    let mut place = CALC_SCALE / 10;
    for d in parts.next().unwrap_or("").bytes().take(6) {
        if d.is_ascii_digit() {
            frac += (d - b'0') as i64 * place;
        }
        place /= 10;
    }
    sign * whole.saturating_mul(CALC_SCALE).saturating_add(frac)
}

fn format_fixed(v: i64) -> String {
    let negative = v < 0;
    let n = (v as i128).abs();
    let whole = n / CALC_SCALE as i128;
    let mut frac = (n % CALC_SCALE as i128) as i64;
    let mut out = if negative {
        format!("-{}", whole)
    } else {
        format!("{}", whole)
    };
    if frac == 0 {
        return out;
    }
    out.push('.');
    let mut digits = [b'0'; 6];
    for i in (0..6).rev() {
        digits[i] = b'0' + (frac % 10) as u8;
        frac /= 10;
    }
    let mut len = 6;
    while len > 1 && digits[len - 1] == b'0' {
        len -= 1;
    }
    for b in &digits[..len] {
        out.push(*b as char);
    }
    out
}

impl Calc {
    pub fn new() -> Self {
        Calc {
            shown: String::from("0"),
            acc: 0,
            op: b'=',
            fresh: true,
        }
    }

    fn press(&mut self, k: u8) {
        match k {
            b'0'..=b'9' => {
                if self.fresh || self.shown == "0" {
                    self.shown.clear();
                    self.fresh = false;
                }
                if self.shown.len() < 24 {
                    self.shown.push(k as char);
                }
            }
            b'C' => *self = Calc::new(),
            _ if self.fresh => self.op = k,
            _ => {
                let v = parse_fixed(&self.shown);
                let mut divide_by_zero = false;
                let next = match self.op {
                    b'+' => self.acc as i128 + v as i128,
                    b'-' => self.acc as i128 - v as i128,
                    b'*' => self.acc as i128 * v as i128 / CALC_SCALE as i128,
                    b'/' if v == 0 => {
                        divide_by_zero = true;
                        0
                    }
                    b'/' => self.acc as i128 * CALC_SCALE as i128 / v as i128,
                    _ => v as i128,
                };
                self.acc = next.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                self.shown = if divide_by_zero {
                    String::from("Error")
                } else {
                    format_fixed(self.acc)
                };
                self.op = k;
                self.fresh = true;
            }
        }
        if k == b'=' {
            record_dream_activity(2, &self.shown);
        }
    }
}

impl Default for Calc {
    fn default() -> Self {
        Self::new()
    }
}

impl App for Calc {
    #[cfg(feature = "demo-input")]
    fn demo_display(&self) -> Option<&str> {
        Some(self.shown.as_str())
    }

    fn event(&mut self, ev: Event, body: R, _now: u64) -> bool {
        let k = match ev {
            Event::Tap { x, y } => match (0..16).find(|&i| hit(calc_key(body, i), x, y)) {
                Some(i) => KEYS[i],
                None => return false,
            },
            Event::KeyDown(KEY_ENTER) => b'=',
            Event::KeyDown(k) if k < 128 && KEYS.contains(&(k as u8)) => k as u8,
            _ => return false,
        };
        self.press(k);
        true
    }

    fn draw(&self, t: &mut SurfaceMut, body: R, _now: u64) {
        let p = palette();
        let c = cell(body);
        let d = (
            body.0 + 12 * c,
            body.1 + 8 * c,
            body.2 - 24 * c,
            40 * c,
        );
        rrect(t, d, 8 * c, p.card, 255, 255);
        let mut start = self.shown.len();
        let mut width = 0;
        while start > 0 {
            let advance = font::measure(&self.shown[start - 1..start], FONT_HEIGHT);
            if width + advance > d.2 - 16 * c {
                break;
            }
            width += advance;
            start -= 1;
        }
        font::draw(
            t,
            &self.shown[start..],
            d.0 + d.2 - 8 * c - width,
            d.1 + (d.3 - FONT_HEIGHT) / 2,
            FONT_HEIGHT,
            p.text,
        );
        for (i, &k) in KEYS.iter().enumerate() {
            let r = calc_key(body, i);
            let op = !k.is_ascii_digit();
            rrect(t, r, 8 * c, if op { p.accent } else { p.card }, 255, 255);
            let color = if op { p.on_accent } else { p.text };
            centered(t, r, color, core::str::from_utf8(&KEYS[i..i + 1]).unwrap());
        }
    }
}

struct Clock {
    /// Stopwatch: running since `start`, plus `acc` ms from earlier runs.
    start: Option<u64>,
    acc: u64,
    /// (wall seconds, stopwatch tenths) last drawn.
    shown: (Option<u64>, u64),
}

impl Clock {
    fn elapsed(&self, now: u64) -> u64 {
        self.acc + self.start.map_or(0, |s| now.saturating_sub(s))
    }

    fn button(body: R, i: i32) -> R {
        let c = cell(body);
        let bw = (body.2 - 28 * c) / 2;
        let top = (120 * c).max(60 * c + 2 * FONT_HEIGHT + 8 * c);
        (
            body.0 + 12 * c + i * (bw + 4 * c),
            body.1 + top,
            bw,
            (24 * c).max(FONT_HEIGHT + 4 * c),
        )
    }
}

impl App for Clock {
    fn event(&mut self, ev: Event, body: R, now: u64) -> bool {
        let Event::Tap { x, y } = ev else {
            return false;
        };
        if hit(Clock::button(body, 0), x, y) {
            match self.start {
                Some(s) => {
                    self.acc += now.saturating_sub(s);
                    self.start = None;
                    notify("Clock", "Stopwatch stopped");
                }
                None => {
                    self.start = Some(now);
                    notify("Clock", "Stopwatch started");
                }
            }
        } else if hit(Clock::button(body, 1), x, y) {
            self.acc = 0;
            if self.start.is_some() {
                self.start = Some(now);
            }
            notify("Clock", "Stopwatch reset");
        } else {
            return false;
        }
        true
    }

    fn update(&mut self, now: u64) -> bool {
        let s = (wall_ms().map(|ms| ms / 1000), self.elapsed(now) / 100);
        if s == self.shown {
            return false;
        }
        self.shown = s;
        true
    }

    fn draw(&self, t: &mut SurfaceMut, body: R, now: u64) {
        let p = palette();
        let c = cell(body);
        let time = match wall_ms() {
            Some(ms) => {
                let s = ms / 1000 % 86_400;
                format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
            }
            None => String::from("--:--:--"),
        };
        let row = |top| {
            (
                body.0 + 12 * c,
                body.1 + top,
                body.2 - 24 * c,
                FONT_HEIGHT,
            )
        };
        centered(t, row(16 * c), p.text, &time);
        centered(t, row(60 * c), p.muted, "STOPWATCH");
        let e = self.elapsed(now);
        let sw = format!("{:02}:{:02}.{}", e / 60_000, e / 1000 % 60, e / 100 % 10);
        centered(
            t,
            row((76 * c).max(60 * c + FONT_HEIGHT + 4 * c)),
            p.text,
            &sw,
        );
        for (i, label) in [
            (0, if self.start.is_some() { "Stop" } else { "Start" }),
            (1, "Reset"),
        ] {
            let b = Clock::button(body, i);
            rrect(
                t,
                b,
                12 * c,
                if i == 0 { p.accent } else { p.card },
                255,
                255,
            );
            let color = if i == 0 { p.on_accent } else { p.text };
            centered(t, b, color, label);
        }
    }
}

pub struct Terminal {
    pub log: String,
    pub input: String,
    pub history: Vec<String>,
}

impl Terminal {
    pub fn new() -> Self {
        Terminal {
            log: String::from("FusionOS terminal - type help\n"),
            input: String::new(),
            history: Vec::new(),
        }
    }

    fn trim_log(&mut self) {
        let newlines = self.log.bytes().filter(|&b| b == b'\n').count();
        if newlines <= TERMINAL_LOG_LINES {
            return;
        }
        let skip = newlines - TERMINAL_LOG_LINES;
        let mut seen = 0;
        let mut cut = 0;
        for (i, b) in self.log.bytes().enumerate() {
            if b == b'\n' {
                seen += 1;
                if seen == skip {
                    cut = i + 1;
                    break;
                }
            }
        }
        self.log.drain(..cut);
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl App for Terminal {
    fn event(&mut self, ev: Event, _body: R, _now: u64) -> bool {
        match ev {
            Event::KeyDown(KEY_ENTER) => {
                let cmd = core::mem::take(&mut self.input);
                self.log.push_str("> ");
                self.log.push_str(&cmd);
                self.log.push('\n');
                if !cmd.trim().is_empty() {
                    self.history.push(cmd.clone());
                    if self.history.len() > TERMINAL_HISTORY_MAX {
                        self.history.remove(0);
                    }
                    record_dream_activity(1, cmd.trim());
                }
                let out = match cmd.trim() {
                    "" => "",
                    "help" => "commands: help, echo TEXT, uname, clear",
                    "uname" => "FusionOS (wasm32)",
                    "clear" => {
                        self.log.clear();
                        ""
                    }
                    c => c.strip_prefix("echo ").unwrap_or("unknown command"),
                };
                if !out.is_empty() {
                    self.log.push_str(out);
                    self.log.push('\n');
                }
                if !cmd.trim().is_empty() {
                    notify("Terminal", cmd.trim());
                }
                self.trim_log();
                true
            }
            Event::KeyDown(k) => edit(&mut self.input, k, TERMINAL_INPUT_MAX),
            _ => false,
        }
    }

    fn draw(&self, t: &mut SurfaceMut, body: R, _now: u64) {
        let p = palette();
        draw_tail(
            t,
            body,
            &format!("{}> {}_", self.log, self.input),
            p.text,
        );
    }
}