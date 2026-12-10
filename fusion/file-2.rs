src/platform/shell.rs
//! Portable UI core. Wallpaper, glass and app content are separate layers:
//! glass always samples the wallpaper, never previously composited chrome.

use crate::apps;
use crate::font;
use crate::spring::{spring_solve, ONE, SPRING};

const FIX_ONE: i64 = ONE;

/// 16.16 position/velocity adapter for `crate::spring::spring_solve`.
struct SpringState {
    position: i64,
    velocity: i64,
}

impl SpringState {
    const fn new(position: i64, _target: i64, velocity: i64) -> Self {
        SpringState { position, velocity }
    }

    fn position(&self) -> i64 {
        self.position
    }

    fn velocity(&self) -> i64 {
        self.velocity
    }

    fn advance(&mut self, profile: crate::spring::Spring, dt: i64) -> i64 {
        let (position, velocity) = spring_solve(profile, self.position, ONE, self.velocity, dt);
        self.position = position;
        self.velocity = velocity;
        position
    }
}
use crate::surface::SurfaceMut;
use crate::theme::Token;
use crate::ui::{self, Dir, Event, FrameTarget};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

/// (x, y, w, h) in pixels.
pub type R = (i32, i32, i32, i32);

pub const KEY_BACKSPACE: u32 = 8;
pub const KEY_ENTER: u32 = 13;
pub const KEY_ESCAPE: u32 = 27;
pub const APP_NAMES: [&str; 5] = ["Settings", "Notes", "Calculator", "Clock", "Terminal"];

const SCALE: i32 = 1000;
const STIFFNESS: i32 = 300;
const DAMPING: i32 = 30;
const RIPPLE_MS: u64 = 350;
const MAX_RIPPLES: usize = 8;
const WALLPAPER_MS: u64 = 100;
const REPLY: &str = "AI isn't available here yet";
/// No input for this long sleeps the shell into the lock screen.
const IDLE_MS: u64 = 60_000;
const BANNER_MS: u64 = 4_000;
const SLOTS: usize = 8;

// ---------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------

/// The five accent presets offered by the control centre, as 0x00RRGGBB.
pub const ACCENTS: [u32; 5] = [0x00DA_796E, 0x003F_9C9C, 0x007B_68D8, 0x00DF_A04A, 0x004A_90D9];

/// Everything the screens and the apps need to colour themselves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    /// 0x00RRGGBB.
    pub accent: u32,
    /// Backlight factor, 0 = black, 255 = full.
    pub brightness: u8,
}

impl Theme {
    pub const fn new() -> Self {
        Theme { dark: true, accent: ACCENTS[0], brightness: 255 }
    }

    pub fn bg(self) -> u32 {
        if self.dark { 0x0018_1A31 } else { 0x00EF_EDF5 }
    }

    pub fn surface(self) -> u32 {
        if self.dark { 0x0028_2C48 } else { 0x00FF_FFFF }
    }

    pub fn text(self) -> u32 {
        if self.dark { 0x00F2_F1F8 } else { 0x0017_1724 }
    }

    pub fn muted(self) -> u32 {
        if self.dark { 0x009E_9DB3 } else { 0x0062_607A }
    }

    pub fn accent_colour(self) -> u32 {
        self.accent & 0x00FF_FFFF
    }

    /// Black or white, whichever reads on top of the accent.
    pub fn on_accent(self) -> u32 {
        let c = self.accent_colour();
        let l = 299 * ((c >> 16) & 255) + 587 * ((c >> 8) & 255) + 114 * (c & 255);
        if l > 128_000 { 0x0012_1218 } else { 0x00FF_FFFF }
    }
}

static THEME: ui::Lock<Theme> = ui::Lock::new(Theme::new());

pub fn theme() -> Theme {
    *THEME.lock()
}

pub fn set_theme(t: Theme) {
    *THEME.lock() = t;
}

pub fn update_theme(f: impl FnOnce(&mut Theme)) {
    f(&mut THEME.lock());
}

pub fn bg() -> u32 {
    theme().bg()
}

pub fn surface() -> u32 {
    theme().surface()
}

pub fn text_colour() -> u32 {
    theme().text()
}

pub fn muted() -> u32 {
    theme().muted()
}

pub fn accent_colour() -> u32 {
    theme().accent_colour()
}

pub fn on_accent() -> u32 {
    theme().on_accent()
}

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

const NOTE_TITLE: usize = 32;
const NOTE_TEXT: usize = 96;

#[derive(Clone, Copy)]
struct Note {
    title: [u8; NOTE_TITLE],
    title_len: usize,
    text: [u8; NOTE_TEXT],
    text_len: usize,
    at: u64,
    seen: bool,
}

const EMPTY_NOTE: Note = Note {
    title: [0; NOTE_TITLE],
    title_len: 0,
    text: [0; NOTE_TEXT],
    text_len: 0,
    at: 0,
    seen: false,
};

impl Note {
    fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.text_len]).unwrap_or("")
    }

    fn stamp(&self) -> Label {
        let mut l = Label::empty();
        if self.at == 0 {
            let _ = write!(l, "--:--");
        } else {
            let m = self.at / 60_000;
            let _ = write!(l, "{:02}:{:02}", m / 60 % 24, m % 60);
        }
        l
    }
}

fn copy_str(s: &str, dst: &mut [u8]) -> usize {
    let mut n = s.len().min(dst.len());
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
    n
}

struct Inbox {
    slots: [Note; SLOTS],
    head: usize,
    len: usize,
}

impl Inbox {
    const fn new() -> Self {
        Inbox { slots: [EMPTY_NOTE; SLOTS], head: 0, len: 0 }
    }

    fn push(&mut self, note: Note) {
        if self.len == SLOTS {
            self.head = (self.head + 1) % SLOTS;
            self.len -= 1;
        }
        self.slots[(self.head + self.len) % SLOTS] = note;
        self.len += 1;
    }

    fn get(&self, i: usize) -> Note {
        self.slots[(self.head + i) % SLOTS]
    }

    fn remove(&mut self, i: usize) {
        if i >= self.len {
            return;
        }
        for j in i..self.len - 1 {
            let next = self.get(j + 1);
            self.slots[(self.head + j) % SLOTS] = next;
        }
        self.len -= 1;
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    fn first_unseen(&self) -> Option<usize> {
        (0..self.len).find(|&i| !self.get(i).seen)
    }

    fn mark(&mut self, i: usize) {
        if i < self.len {
            self.slots[(self.head + i) % SLOTS].seen = true;
        }
    }
}

static INBOX: ui::Lock<Inbox> = ui::Lock::new(Inbox::new());

/// Queue a notification. Fixed ring of eight, never allocates, safe to call
/// from an app event or draw.
pub fn notify(title: &str, text: &str) {
    let mut note = EMPTY_NOTE;
    note.title_len = copy_str(title, &mut note.title);
    note.text_len = copy_str(text, &mut note.text);
    note.at = wall_ms().unwrap_or(0);
    INBOX.lock().push(note);
}

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

const SUBMIT_MAX: usize = 512;
const KEY_MAX: usize = 256;
const ANSWER_MAX: usize = 8192;

/// Prompt bar and chat sheet plumbing. Kept outside the shell so the host can
/// hand text in and stream answers between frames, even before the first one.
struct Chat {
    submit: [u8; SUBMIT_MAX],
    submit_len: usize,
    key: [u8; KEY_MAX],
    key_len: usize,
    answer: [u8; ANSWER_MAX],
    answer_len: usize,
    has_key: bool,
    done: bool,
    remove: bool,
    dirty: bool,
}

impl Chat {
    const fn new() -> Self {
        Chat {
            submit: [0; SUBMIT_MAX],
            submit_len: 0,
            key: [0; KEY_MAX],
            key_len: 0,
            answer: [0; ANSWER_MAX],
            answer_len: 0,
            has_key: false,
            done: false,
            remove: false,
            dirty: false,
        }
    }

    fn answer_str(&self) -> &str {
        core::str::from_utf8(&self.answer[..self.answer_len]).unwrap_or("")
    }
}

static CHAT: ui::Lock<Chat> = ui::Lock::new(Chat::new());

/// Returns a linear-memory pointer and byte length: the prompt the user just
/// submitted. len == 0 means nothing new. Read it once.
pub fn take_prompt() -> (usize, usize) {
    let mut chat = CHAT.lock();
    let len = chat.submit_len;
    chat.submit_len = 0;
    (chat.submit.as_ptr() as usize, len)
}

/// Same layout as take_prompt: the API key typed into the chat sheet. The host
/// stores it; the shell never logs it and hands it out only once.
pub fn take_key() -> (usize, usize) {
    let mut chat = CHAT.lock();
    let len = chat.key_len;
    chat.key_len = 0;
    (chat.key.as_ptr() as usize, len)
}

/// 1 once after the chat sheet asked to remove the stored key, else 0.
pub fn key_removed() -> bool {
    let mut chat = CHAT.lock();
    let removed = chat.remove;
    chat.remove = false;
    removed
}

/// `has` is true when the host holds a key.
pub fn set_has_key(has: bool) {
    let mut chat = CHAT.lock();
    chat.has_key = has;
    chat.dirty = true;
}

/// Appends a streamed chunk to the answer being shown in the chat sheet.
pub fn ai_chunk(s: &str) {
    let mut chat = CHAT.lock();
    let from = chat.answer_len;
    let n = copy_str(s, &mut chat.answer[from..]);
    chat.answer_len = from + n;
    chat.dirty = true;
}

/// Marks the answer complete; an empty answer shows the friendly error.
pub fn ai_done() {
    let mut chat = CHAT.lock();
    chat.done = true;
    chat.dirty = true;
}

// ---------------------------------------------------------------------------
// Springs
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Spring {
    x: i32,
    v: i32,
    target: i32,
    x_rem: i32,
    v_rem: i32,
}

impl Spring {
    fn snap(&mut self) {
        self.x = self.target;
        self.v = 0;
        self.x_rem = 0;
        self.v_rem = 0;
    }

    fn step(&mut self, elapsed_ms: u64) {
        let mut ms = elapsed_ms.min(100) as i32;
        while ms > 0 {
            let error = self.target - self.x;
            if error.abs() <= 1 && self.v.abs() <= 24 {
                self.snap();
                break;
            }
            let dt = ms.min(4);
            ms -= dt;
            let impulse = (STIFFNESS * error - DAMPING * self.v) * dt + self.v_rem;
            self.v += impulse / SCALE;
            self.v_rem = impulse % SCALE;
            let travel = self.v * dt + self.x_rem;
            let next = self.x + travel / SCALE;
            self.x_rem = travel % SCALE;
            if (error > 0 && next >= self.target) || (error < 0 && next <= self.target) {
                self.snap();
                break;
            }
            self.x = next.clamp(0, SCALE);
            if (self.x == 0 && self.v < 0) || (self.x == SCALE && self.v > 0) {
                self.v = 0;
                self.x_rem = 0;
                self.v_rem = 0;
            }
        }
    }
}

pub trait App: Send {
    fn event(&mut self, ev: Event, body: R, now: u64) -> bool;
    fn update(&mut self, _now: u64) -> bool {
        false
    }
    fn draw(&self, t: &mut SurfaceMut, body: R, now: u64);
    /// Read-only verification hook for the riscv64 scripted-input demo.
    #[cfg(feature = "demo-input")]
    fn demo_display(&self) -> Option<&str> {
        None
    }
}

static WALL_BASE: AtomicU64 = AtomicU64::new(0);

pub fn set_wall_clock(epoch_ms: u64, east_min: i64) {
    let local = epoch_ms as i64 + east_min * 60_000 - ui::now_ms() as i64;
    WALL_BASE.store(local as u64, Ordering::Relaxed);
}

pub fn wall_ms() -> Option<u64> {
    match WALL_BASE.load(Ordering::Relaxed) {
        0 => None,
        b => Some(b.wrapping_add(ui::now_ms())),
    }
}

pub fn argb(token: Token) -> u32 {
    let th = theme();
    0xFF00_0000
        | match token {
            Token::Bg => th.bg(),
            Token::SurfaceRaised => th.surface(),
            Token::TextPrimary => th.text(),
            Token::TextSecondary => th.muted(),
            Token::Accent => th.accent_colour(),
            Token::AccentContrast => th.on_accent(),
            Token::Success => 0x004C_AF50,
            Token::Border => mix(th.surface(), th.text(), 40) & 0x00FF_FFFF,
            _ => th.text(),
        }
}

pub fn mix(bg: u32, fg: u32, a: i32) -> u32 {
    let a = a.clamp(0, 255) as u32;
    let a = a + (a >> 7);
    let b = 256 - a;
    let rb = ((bg & 0xFF00FF) * b + (fg & 0xFF00FF) * a) >> 8;
    let g = ((bg & 0x00FF00) * b + (fg & 0x00FF00) * a) >> 8;
    0xFF00_0000 | (rb & 0xFF00FF) | (g & 0x00FF00)
}

pub fn hit((x, y, w, h): R, px: i32, py: i32) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}

fn intersect(a: R, b: R) -> Option<R> {
    let (x, y) = (a.0.max(b.0), a.1.max(b.1));
    let (w, h) = ((a.0 + a.2).min(b.0 + b.2) - x, (a.1 + a.3).min(b.1 + b.3) - y);
    (w > 0 && h > 0).then_some((x, y, w, h))
}

fn union(a: Option<R>, (x, y, w, h): R) -> Option<R> {
    Some(match a {
        None => (x, y, w, h),
        Some((ax, ay, aw, ah)) => {
            let (x0, y0) = (ax.min(x), ay.min(y));
            (x0, y0, (ax + aw).max(x + w) - x0, (ay + ah).max(y + h) - y0)
        }
    })
}

fn join(a: Option<R>, b: Option<R>) -> Option<R> {
    match b {
        Some(r) => union(a, r),
        None => a,
    }
}

fn bounds(t: &SurfaceMut) -> R {
    (0, 0, t.stride as i32, (t.buf.len() / t.stride as usize) as i32)
}

fn corner(px: i32, py: i32, w: i32, h: i32, r: i32) -> i32 {
    let (qx, qy) = (px.min(w - 1 - px), py.min(h - 1 - py));
    if qx >= r || qy >= r {
        return 255;
    }
    let (dx, dy) = (2 * (r - qx) - 1, 2 * (r - qy) - 1);
    (128 - (dx * dx + dy * dy - 4 * r * r) * 255 / (8 * r)).clamp(0, 255)
}

fn fill_round(t: &mut SurfaceMut, rect: R, radius: i32, color: u32, a0: i32, a1: i32) {
    let Some((x, y, w, h)) = intersect(rect, bounds(t)) else { return };
    let r = radius.min(rect.2 / 2).min(rect.3 / 2).max(0);
    for py in y..y + h {
        let a = a0 + (a1 - a0) * (py - rect.1) / (rect.3 - 1).max(1);
        let row = py as usize * t.stride as usize;
        for px in x..x + w {
            let al = a * corner(px - rect.0, py - rect.1, rect.2, rect.3, r) / 255;
            let i = row + px as usize;
            t.buf[i] = mix(t.buf[i], color, al);
        }
    }
}

/// Opaque horizontal span of a rounded rectangle, in screen coordinates.
fn span((x, y, w, h): R, py: i32, radius: i32) -> (i32, i32) {
    let edge = (py - y).min(y + h - 1 - py);
    if edge < 0 {
        return (x, x);
    }
    let r = radius.min(w / 2).min(h / 2);
    let mut inset = 0;
    if edge < r {
        let ry = 2 * (r - edge) - 1;
        while inset < r {
            let rx = 2 * (r - inset) - 1;
            if rx * rx + ry * ry <= 4 * r * r {
                break;
            }
            inset += 1;
        }
    }
    (x + inset, x + w - inset)
}

/// Three overlapping penumbra bands. Skip the card interior as well as all
/// pixels outside the damage; a nearly fullscreen card costs perimeter work.
fn shadow(out: &mut [u32], stride: usize, clip: R, card: R, r: i32, k: i32) {
    for (d, a) in [(6 * k, 12), (3 * k, 19), (k, 27)] {
        let outer = (card.0 - d, card.1 - d + (d + 1) / 2, card.2 + 2 * d, card.3 + 2 * d);
        let Some((x, y, w, h)) = intersect(clip, outer) else { continue };
        for py in y..y + h {
            let (l, u) = span(outer, py, r + d);
            let (cl, cu) = span(card, py, r);
            for (left, right) in [(l.max(x), u.min(cl).min(x + w)), (l.max(cu).max(x), u.min(x + w))] {
                if left < right {
                    let row = py as usize * stride;
                    for p in &mut out[row + left as usize..row + right as usize] {
                        *p = mix(*p, 0xFF00_0000, a);
                    }
                }
            }
        }
    }
}

/// Raised content surfaces used by the apps. Flat chrome/details use fill_round.
pub fn rrect(t: &mut SurfaceMut, rect: R, r: i32, color: u32, a0: i32, a1: i32) {
    let clip = bounds(t);
    let stride = t.stride as usize;
    shadow(t.buf, stride, clip, rect, r, (clip.2 / 360).max(1));
    fill_round(t, rect, r, color, a0, a1);
}

/// Compatibility with app layout units: one unit is eight pixels of line
/// height, not eight pixels of advance per character.
pub fn text(t: &mut SurfaceMut, x: i32, y: i32, cell: i32, color: u32, s: &str) {
    font::draw(t, s, x, y, 8 * cell, color);
}

pub fn ctext(t: &mut SurfaceMut, x: i32, w: i32, y: i32, cell: i32, color: u32, s: &str) {
    let h = 8 * cell;
    font::draw(t, s, x + (w - font::measure(s, h)) / 2, y, h, color);
}

/// Longest prefix of `s` that fits in `width` at `size`, never splitting a glyph.
fn fit(s: &str, width: i32, size: i32) -> &str {
    let mut used = 0;
    let mut buf = [0u8; 4];
    for (i, c) in s.char_indices() {
        used += font::measure(c.encode_utf8(&mut buf), size);
        if used > width {
            return &s[..i];
        }
    }
    s
}

/// Centre a single line in its rectangle; reduce its height only if needed.
fn centered(t: &mut SurfaceMut, (x, y, w, h): R, color: u32, s: &str) {
    let mut size = h;
    while size > 1 && font::measure(s, size) > w {
        size -= 1;
    }
    if size > 0 && w >= font::measure(s, size) {
        font::draw(t, s, x + (w - font::measure(s, size)) / 2, y + (h - size) / 2, size, color);
    }
}

/// Single line centred in `r` at a fixed size.
fn label_in(t: &mut SurfaceMut, r: R, color: u32, size: i32, s: &str) {
    let s = fit(s, r.2, size);
    font::draw(t, s, r.0 + (r.2 - font::measure(s, size)) / 2, r.1 + (r.3 - size) / 2, size, color);
}

/// Word-agnostic wrapped block showing its last `rows` lines.
fn wrap_tail(t: &mut SurfaceMut, r: R, s: &str, size: i32, color: u32) {
    if r.3 < size || r.2 <= 0 || size <= 0 {
        return;
    }
    let leading = size + size / 3;
    let rows = ((r.3 - size) / leading + 1) as usize;
    let mut lines = Vec::new();
    for line in s.split('\n') {
        let mut rest = line;
        loop {
            let part = fit(rest, r.2, size);
            let cut = part.len();
            lines.push(part);
            if cut >= rest.len() {
                break;
            }
            rest = &rest[cut.max(1)..];
        }
    }
    let start = lines.len().saturating_sub(rows);
    for (i, line) in lines[start..].iter().enumerate() {
        font::draw(t, line, r.0, r.1 + i as i32 * leading, size, color);
    }
}

fn disc(out: &mut [u32], stride: usize, clip: R, cx: i32, cy: i32, r: i32, color: u32, a: i32) {
    if let Some((x, y, w, h)) = intersect(clip, (cx - r, cy - r, 2 * r + 1, 2 * r + 1)) {
        for py in y..y + h {
            for px in x..x + w {
                let (dx, dy) = (px - cx, py - cy);
                if dx * dx + dy * dy <= r * r {
                    let i = py as usize * stride + px as usize;
                    out[i] = mix(out[i], color, a);
                }
            }
        }
    }
}

/// Flat tint over a rectangle; used by the lock screen scrim.
fn scrim(out: &mut [u32], stride: usize, clip: R, color: u32, a: i32) {
    if a <= 0 {
        return;
    }
    let (x, y, w, h) = clip;
    for py in y..y + h {
        let row = py as usize * stride;
        for p in &mut out[row + x as usize..row + (x + w) as usize] {
            *p = mix(*p, color, a);
        }
    }
}

/// Backlight: scale every composited channel once, at blit time.
fn dim(out: &mut [u32], stride: usize, clip: R, b: u8) {
    if b >= 255 {
        return;
    }
    let m = b as u32 + ((b as u32) >> 7);
    let (x, y, w, h) = clip;
    for py in y..y + h {
        let row = py as usize * stride;
        for p in &mut out[row + x as usize..row + (x + w) as usize] {
            let r = (((*p >> 16) & 255) * m) >> 8;
            let g = (((*p >> 8) & 255) * m) >> 8;
            let blue = ((*p & 255) * m) >> 8;
            *p = 0xFF00_0000 | (r << 16) | (g << 8) | blue;
        }
    }
}

/// Publishes the damage rectangle the host should upload; w == 0 means idle.
fn set_dirty(x: i32, y: i32, w: i32, h: i32) {
    let p = FrameTarget::dirty_ptr() as *mut i32;
    unsafe {
        *p = x;
        *p.add(1) = y;
        *p.add(2) = w;
        *p.add(3) = h;
    }
}

#[derive(Clone, Copy)]
struct Geo {
    k: i32,
    gap: i32,
    time_h: i32,
    date_h: i32,
    bar: R,
    dock: R,
}

fn geo(w: i32, h: i32) -> Geo {
    let k = (w / 360).max(1);
    let (m, gap) = (16 * k, 8 * k);
    let (dock_h, bar_h) = (56 * k, 32 * k);
    let dock_y = h - 16 * k - dock_h;
    Geo {
        k, gap, time_h: 54 * k, date_h: 22 * k,
        bar: (m, dock_y - gap - bar_h, w - 2 * m, bar_h),
        dock: (m, dock_y, w - 2 * m, dock_h),
    }
}

impl Geo {
    fn dock_slot(self, i: usize) -> R {
        let (x, y, w, h) = self.dock;
        let left = i as i32 * w / 5;
        (x + left, y, (i as i32 + 1) * w / 5 - left, h)
    }

    fn icon(self, i: usize) -> R {
        let (x, y, w, _) = self.dock_slot(i);
        let size = (32 * self.k).min(w);
        (x + (w - size) / 2, y + 4 * self.k, size, size)
    }

    fn slot(self, x: i32, y: i32) -> Option<usize> {
        hit(self.dock, x, y).then(|| ((x - self.dock.0) * 5 / self.dock.2) as usize)
    }

    fn clock(self, w: i32) -> R {
        (0, 64 * self.k, w, self.time_h + self.gap + self.date_h)
    }
}

// --- overlay layout -------------------------------------------------------

fn note_h(k: i32) -> i32 {
    350 * k
}

fn note_row(k: i32, w: i32, i: usize) -> R {
    (24 * k, 48 * k + i as i32 * 60 * k, w - 48 * k, 60 * k)
}

fn clear_rect(k: i32, w: i32) -> R {
    (w / 2 - 70 * k, 296 * k, 140 * k, 40 * k)
}

fn control_h(k: i32) -> i32 {
    280 * k
}

/// Four toggles: Wi-Fi, Bluetooth, Torch, dark/light.
fn tile_rect(k: i32, w: i32, i: usize) -> R {
    let (d, gap) = (64 * k, 10 * k);
    let left = (w - (4 * d + 3 * gap)) / 2;
    (left + i as i32 * (d + gap), 52 * k, d, d)
}

fn accent_rect(k: i32, w: i32, i: usize) -> R {
    let (d, gap) = (36 * k, 12 * k);
    let left = (w - (5 * d + 4 * gap)) / 2;
    (left + i as i32 * (d + gap), 168 * k, d, d)
}

fn slider_track(k: i32, w: i32) -> R {
    (24 * k, 240 * k, w - 48 * k, 10 * k)
}

fn slider_hit(k: i32, w: i32) -> R {
    (12 * k, 222 * k, w - 24 * k, 46 * k)
}

// --- app drawer / running apps -------------------------------------------

/// First grid row, below the sheet title and hint line.
const DRAWER_TOP: i32 = 96;

fn drawer_cell(k: i32, w: i32, i: usize) -> R {
    let margin = 16 * k;
    let cell = (w - 2 * margin) / 4;
    let top = DRAWER_TOP * k + (i / 4) as i32 * 104 * k;
    (margin + (i % 4) as i32 * cell, top, cell, 104 * k)
}

fn drawer_icon(k: i32, cell: R) -> R {
    let size = (56 * k).min(cell.2 - 16 * k).max(8);
    (cell.0 + (cell.2 - size) / 2, cell.1 + 6 * k, size, size)
}

fn drawer_hit(k: i32, w: i32, x: i32, y: i32) -> Option<usize> {
    (0..DRAWER.len()).find(|&i| hit(drawer_cell(k, w, i), x, y))
}

fn overview_card(k: i32, w: i32, h: i32, n: usize, i: usize) -> R {
    let (top, margin, gap) = (DRAWER_TOP * k, 16 * k, 12 * k);
    let count = n.max(1) as i32;
    let height = ((h - top - 24 * k - gap * (count - 1)) / count).clamp(72 * k, 220 * k);
    (margin, top + i as i32 * (height + gap), w - 2 * margin, height)
}

struct DrawerApp {
    name: &'static str,
    color: u32,
    glyph: [u8; 8],
}

/// Every installed app in drawer order. The first five keep the dock's
/// `apps::open` indices so launching stays identical; the rest go through the
/// same launcher.
const DRAWER: [DrawerApp; 13] = [
    DrawerApp { name: "Settings", color: 0xFF65_7290, glyph: [0x18, 0x5A, 0x7E, 0xE7, 0xE7, 0x7E, 0x5A, 0x18] },
    DrawerApp { name: "Notes", color: 0xFFAF_803D, glyph: [0x7C, 0x46, 0x7E, 0x42, 0x7A, 0x42, 0x7A, 0x7E] },
    DrawerApp { name: "Calculator", color: 0xFFB9_655A, glyph: [0x7E, 0x42, 0x7E, 0x00, 0x66, 0x66, 0x00, 0x66] },
    DrawerApp { name: "Clock", color: 0xFF46_8187, glyph: [0x3C, 0x42, 0x89, 0x89, 0x8D, 0x81, 0x42, 0x3C] },
    DrawerApp { name: "Terminal", color: 0xFF52_5772, glyph: [0x00, 0x40, 0x20, 0x10, 0x20, 0x4E, 0x00, 0x00] },
    DrawerApp { name: "Files", color: 0xFFB0_7A3C, glyph: [0x18, 0x24, 0x7E, 0x42, 0x42, 0x42, 0x42, 0x7E] },
    DrawerApp { name: "Gallery", color: 0xFF8A_5FA8, glyph: [0x7E, 0x42, 0x5A, 0x42, 0x66, 0x42, 0x42, 0x7E] },
    DrawerApp { name: "Weather", color: 0xFF5B_8FC7, glyph: [0x10, 0x92, 0x38, 0x7C, 0x7C, 0x38, 0x92, 0x10] },
    DrawerApp { name: "Paint", color: 0xFFC7_6A8A, glyph: [0x3C, 0x7E, 0x7E, 0x7E, 0x6E, 0x7E, 0x3C, 0x18] },
    DrawerApp { name: "Suna", color: 0xFF4A_90D9, glyph: [0x10, 0x38, 0x7C, 0xFE, 0x7C, 0x38, 0x10, 0x00] },
    DrawerApp { name: "Ask FusionOS", color: 0xFFDA_796E, glyph: [0x3C, 0x7E, 0x42, 0x5A, 0x5A, 0x7E, 0x3C, 0x18] },
    DrawerApp { name: "Enterprise", color: 0xFF4A_789C, glyph: [0x7E, 0x40, 0x7C, 0x40, 0x40, 0x7E, 0x00, 0x00] },
    DrawerApp { name: "Web Apps", color: 0xFF00_0000 | ACCENTS[1], glyph: [0x7E, 0x42, 0x7E, 0x42, 0x42, 0x42, 0x7E, 0x00] },
];

/// Same shape-drawn 8x8 icon style as the dock.
fn draw_glyph(t: &mut SurfaceMut, icon: R, glyph: &[u8; 8]) {
    let (x, y, size, _) = icon;
    let cell = (size / 14).max(1);
    let pad = (size - 8 * cell) / 2;
    for (gy, &bits) in glyph.iter().enumerate() {
        for gx in 0..8 {
            if bits & (128 >> gx) != 0 {
                fill_round(t, (x + pad + gx * cell, y + pad + gy as i32 * cell, cell, cell),
                           0, 0xFFF6_F5FA, 255, 255);
            }
        }
    }
}

fn draw_drawer(t: &mut SurfaceMut, k: i32, w: i32, off: i32) {
    let th = theme();
    label_in(t, (24 * k, 16 * k + off, w - 48 * k, 30 * k), th.text() | 0xFF00_0000, 22 * k, "All apps");
    label_in(t, (24 * k, 56 * k + off, w - 48 * k, 20 * k), th.muted() | 0xFF00_0000, 13 * k, "Swipe down to go home");
    for (i, app) in DRAWER.iter().enumerate() {
        let cell = drawer_cell(k, w, i);
        let cell = (cell.0, cell.1 + off, cell.2, cell.3);
        let icon = drawer_icon(k, cell);
        fill_round(t, icon, icon.2 / 4, app.color, 255, 232);
        draw_glyph(t, icon, &app.glyph);
        label_in(t, (cell.0, icon.1 + icon.2 + 4 * k, cell.2, 20 * k), th.text() | 0xFF00_0000, 14 * k, app.name);
    }
}

fn draw_overview(t: &mut SurfaceMut, k: i32, w: i32, h: i32, off: i32, recents: &[usize]) {
    let th = theme();
    label_in(t, (24 * k, 16 * k + off, w - 48 * k, 30 * k), th.text() | 0xFF00_0000, 22 * k, "Running apps");
    label_in(t, (24 * k, 56 * k + off, w - 48 * k, 20 * k), th.muted() | 0xFF00_0000, 13 * k, "Tap to open, swipe up to close");
    if recents.is_empty() {
        label_in(t, (24 * k, (DRAWER_TOP + 40) * k + off, w - 48 * k, 32 * k),
                 th.muted() | 0xFF00_0000, 16 * k, "Nothing open yet");
        return;
    }
    for (i, &app) in recents.iter().enumerate() {
        let card = overview_card(k, w, h, recents.len(), i);
        let card = (card.0, card.1 + off, card.2, card.3);
        rrect(t, card, 22 * k, mix(th.surface(), th.text(), 14) | 0xFF00_0000, 248, 248);
        let entry = &DRAWER[app % DRAWER.len()];
        let size = 48 * k;
        let icon = (card.0 + 18 * k, card.1 + 16 * k, size, size);
        fill_round(t, icon, size / 4, entry.color, 255, 232);
        draw_glyph(t, icon, &entry.glyph);
        font::draw(t, entry.name, icon.0 + size + 14 * k, card.1 + 16 * k + (size - 18 * k) / 2,
                   18 * k, th.text() | 0xFF00_0000);
        // Static thumbnail: the app's chrome shape, not live pixels.
        let shot = (card.0 + 18 * k, icon.1 + size + 14 * k, card.2 - 36 * k, card.3 - size - 60 * k);
        if shot.2 > 12 * k && shot.3 > 12 * k {
            fill_round(t, shot, 14 * k, mix(th.bg(), th.surface(), 70) | 0xFF00_0000, 255, 255);
            for row in 0..3 {
                let width = (shot.2 - 28 * k) * (3 - row) / 4;
                let bar = (shot.0 + 14 * k, shot.1 + (16 + row * 20) * k, width, 8 * k);
                fill_round(t, bar, 4 * k, th.muted() | 0xFF00_0000, 60, 60);
            }
        }
    }
}

// --- enterprise dashboard ------------------------------------------------

/// Index of the Enterprise entry in `DRAWER`.
const ENTERPRISE_DRAWER_INDEX: usize = 11;

/// Index of the Web Apps entry in `DRAWER`, hosted by `crate::webapp`.
const WEBAPP_DRAWER_INDEX: usize = 12;

const ENTERPRISE_TAB_NAMES: [&str; 4] = ["Overview", "Oath", "Experts", "Training"];
const ENTERPRISE_TAB_COUNT: usize = 4;

/// Transient dashboard state; nothing here is persisted.
#[derive(Clone, Copy)]
struct EnterpriseState {
    selected_tab: u8,
    hint_dismissed: bool,
    dream_entries: usize,
}

static ENTERPRISE_STATE: ui::Lock<EnterpriseState> = ui::Lock::new(EnterpriseState {
    selected_tab: 0,
    hint_dismissed: false,
    dream_entries: 0,
});

/// Four pills on one row, using the sheet's 24*k margins.
fn enterprise_tab_rect(k: i32, w: i32, i: usize, off: i32) -> R {
    let (margin, gap, height) = (24 * k, 8 * k, 32 * k);
    let count = ENTERPRISE_TAB_COUNT as i32;
    let width = (w - 2 * margin - (count - 1) * gap) / count;
    (margin + i as i32 * (width + gap), 84 * k + off, width, height)
}

/// Content area below the tab row, inset like the sheet title.
fn enterprise_content_rect(k: i32, w: i32, h: i32, off: i32) -> R {
    let top = 128 * k + off;
    (24 * k, top, w - 48 * k, (h + off - top - 24 * k).max(0))
}

fn enterprise_selected_tab() -> u8 {
    ENTERPRISE_STATE.lock().selected_tab
}

fn enterprise_hint_dismissed() -> bool {
    ENTERPRISE_STATE.lock().hint_dismissed
}

/// Records in the persisted Enterprise Dashboard section.
pub const ENTERPRISE_SAVE_LEN: usize = 2;
/// One record: u32 selected tab, u32 flags.
const ENTERPRISE_RECORD_LEN: usize = 8;
/// Serialized size of the whole section: two fixed-width records.
pub const ENTERPRISE_SAVE_BYTES: usize = ENTERPRISE_SAVE_LEN * ENTERPRISE_RECORD_LEN;

/// Record 0 holds the selected tab and the hint flag, record 1 the saved Dream
/// entry count plus four reserved zero bytes. None when `out` is too small.
pub fn save_enterprise_state(out: &mut [u8]) -> Option<usize> {
    if out.len() < ENTERPRISE_SAVE_BYTES {
        return None;
    }
    let state = *ENTERPRISE_STATE.lock();
    out[..ENTERPRISE_SAVE_BYTES].fill(0);
    out[0..4].copy_from_slice(&(state.selected_tab as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(state.hint_dismissed as u32).to_le_bytes());
    out[8..12].copy_from_slice(&(state.dream_entries as u32).to_le_bytes());
    Some(ENTERPRISE_SAVE_BYTES)
}

/// Restore a section written by `save_enterprise_state`. Short input, an
/// out-of-range tab or non-zero reserved bytes leave the state untouched.
pub fn load_enterprise_state(bytes: &[u8]) -> bool {
    if bytes.len() < ENTERPRISE_SAVE_BYTES {
        return false;
    }
    let tab = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let flags = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if tab >= ENTERPRISE_TAB_COUNT as u32 || flags > 1 || bytes[12..16].iter().any(|&b| b != 0) {
        return false;
    }
    let mut state = ENTERPRISE_STATE.lock();
    state.selected_tab = tab as u8;
    state.hint_dismissed = flags == 1;
    true
}

fn blit_scaled(out: &mut [u32], stride: usize, damage: R, image: &[u32], pitch: usize, src: R, dst: R, radius: i32) {
    let Some((x, y, w, h)) = intersect(dst, damage) else { return };
    for py in y..y + h {
        let (l, u) = span(dst, py, radius);
        let row = py as usize * stride;let source = (src.1 + (py - dst.1) * src.3 / dst.3) as usize * pitch + src.0 as usize;
        for px in l.max(x)..u.min(x + w) {
            out[row + px as usize] = image[source + ((px - dst.0) * src.2 / dst.2) as usize];
        }
    }
}

// One intermediate image shared by both panels and all six 1-D sweeps.
// Sized when the display geometry changes, never in the frame loop.
static BLUR_SCRATCH: ui::Lock<Vec<u32>> = ui::Lock::new(Vec::new());

/// Sliding box with replicated edge samples. Q20 reciprocal keeps division
/// out of the pixel loop; horizontal and vertical sweeps use the same kernel.
fn box_line(src: &[u32], dst: &mut [u32], start: usize, step: usize, n: usize, r: usize, inv: u32) {
    let first = src[start];
    let channels = |p: u32| [(p >> 16) & 255, (p >> 8) & 255, p & 255];
    let mut sum = channels(first).map(|v| v * (r as u32 + 1));
    for j in 1..=r {
        let add = channels(src[start + j.min(n - 1) * step]);
        for c in 0..3 {
            sum[c] += add[c];
        }
    }
    for j in 0..n {
        let [red, green, blue] = sum.map(|v| ((v * inv + (1 << 19)) >> 20).min(255));
        dst[start + j * step] = 0xFF00_0000 | (red << 16) | (green << 8) | blue;
        let sub = channels(src[start + j.saturating_sub(r) * step]);
        let add = channels(src[start + (j + r + 1).min(n - 1) * step]);
        for c in 0..3 {
            sum[c] = sum[c] - sub[c] + add[c];
        }
    }
}

struct Glass {
    rect: R,
    radius: i32,
    dirty: bool,
    dirty_rect: Option<R>,
    source: Vec<u32>,
    pixels: Vec<u32>,
}

impl Glass {
    fn new(rect: R, radius: i32) -> Self {
        let len = rect.2.max(0) as usize * rect.3.max(0) as usize;
        Self {
            rect, radius, dirty: true, dirty_rect: Some(rect),
            source: vec![0; len], pixels: vec![0; len],
        }
    }

    fn invalidate(&mut self, area: R) {
        if let Some(r) = intersect(self.rect, area) {
            self.dirty = true;
            self.dirty_rect = union(self.dirty_rect, r);
        }
    }

    fn refresh(&mut self, wall: &[u32], screen: R, k: i32) -> bool {
        if !self.dirty {
            return false;
        }
        self.dirty = false;
        let Some((x, y, w, h)) = self.dirty_rect.take().and_then(|r| intersect(r, screen)) else {
            return false;
        };
        let (pw, ph) = (self.rect.2 as usize, self.rect.3 as usize);
        let mut changed = false;
        for py in y..y + h {
            let i = (py * screen.2 + x) as usize;
            let j = (py - self.rect.1) as usize * pw + (x - self.rect.0) as usize;
            let row = &wall[i..i + w as usize];
            let saved = &mut self.source[j..j + w as usize];
            if saved != row {
                saved.copy_from_slice(row);
                changed = true;
            }
        }
        if !changed {
            return false;
        }

        let mut scratch = BLUR_SCRATCH.lock();
        let r = (12 * k).max(1) as usize;
        let diameter = (2 * r + 1) as u32;
        let inv = ((1 << 20) + diameter / 2) / diameter;
        for pass in 0..3 {
            let input = if pass == 0 { &self.source } else { &self.pixels };
            for y in 0..ph {
                box_line(input, &mut scratch, y * pw, 1, pw, r, inv);
            }
            for x in 0..pw {
                box_line(&scratch, &mut self.pixels, x, pw, ph, r, inv);
            }
        }
        let tint = if theme().dark { 0xFFDA_E8FA } else { 0xFFFF_FFFF };
        for p in &mut self.pixels {
            *p = mix(*p, tint, 42);
        }
        for p in &mut self.pixels[..pw] {
            *p = mix(*p, 0xFFFF_FFFF, 108);
        }
        true
    }

    fn paint(&self, out: &mut [u32], stride: usize, clip: R) {
        self.paint_at(out, stride, clip, 0);
    }

    /// Paint the cached panel translated vertically, without recomputing blur.
    fn paint_at(&self, out: &mut [u32], stride: usize, clip: R, dy: i32) {
        let rect = (self.rect.0, self.rect.1 + dy, self.rect.2, self.rect.3);
        let Some((x, y, w, h)) = intersect(rect, clip) else { return };
        let (ox, oy, pw, ph) = rect;
        let r = self.radius.min(pw / 2).min(ph / 2).max(0);
        for py in y..y + h {
            let dst = py as usize * stride + x as usize;
            let src = ((py - oy) * pw + x - ox) as usize;
            let row = &mut out[dst..dst + w as usize];
            row.copy_from_slice(&self.pixels[src..src + w as usize]);
            if (py - oy).min(oy + ph - 1 - py) < r {
                for (left, right) in [(x, (ox + r).min(x + w)), ((ox + pw - r).max(x), x + w)] {
                    for px in left..right {
                        let j = (px - x) as usize;
                        let a = corner(px - ox, py - oy, pw, ph, r);
                        row[j] = mix(self.source[src + j], row[j], a);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Blob {
    x: i32,
    y: i32,
    r: i32,
    color: u32,
    alpha: i32,
}

impl Blob {
    fn rect(self) -> R {
        (self.x - self.r, self.y - self.r, 2 * self.r + 1, 2 * self.r + 1)
    }

    fn touches(self, (x, y, w, h): R) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        let dx = self.x - self.x.clamp(x, x + w - 1);
        let dy = self.y - self.y.clamp(y, y + h - 1);
        dx * dx + dy * dy < self.r * self.r
    }

    fn paint(self, out: &mut [u32], stride: usize, clip: R) {
        let Some((x, y, w, h)) = intersect(self.rect(), clip) else { return };
        // Normalize distance once per axis. Round the step up so every
        // nonzero sample is strictly inside the circle tested by touches().
        let step = ((256 << 12) + self.r - 1) / self.r;
        for py in y..y + h {
            let dy = (py - self.y).abs() * step >> 12;
            let dy2 = dy * dy;
            let mut sx = (x - self.x) * step;
            let row = py as usize * stride;
            for px in x..x + w {
                let dx = (sx.abs() + 4095) >> 12;
                let dy_ceil = ((py - self.y).abs() * step + 4095) >> 12;
                let d2 = dx * dx + dy2 + (dy_ceil - dy) * (dy_ceil + dy);
                let v = (256 - ((d2 + 255) >> 8)).max(0);
                let a = self.alpha * v * v >> 16;
                if a > 0 {
                    let i = row + px as usize;
                    out[i] = mix(out[i], self.color, a);
                }
                sx += step;
            }
        }
    }
}

/// Continuous ping-pong loop with zero speed at the turnarounds.
fn wave(now: u64, period: u64, phase: u64) -> i32 {
    let t = (now % period + phase) % period;
    let u = (t.min(period - t) * 2000 / period) as i32;
    u * u * (3000 - 2 * u) / 1_000_000
}

fn ease(p: i32) -> i32 {
    let p = p.clamp(0, SCALE);
    p * p * (3000 - 2 * p) / 1_000_000
}

#[derive(Clone, Copy)]
struct Scene {
    band: R,
    blobs: [Blob; 3],
}

impl Scene {
    fn new(now: u64, screen: R, g: Geo) -> Self {
        let (w, h) = (screen.2, screen.3);
        // Pin the gradient below the moving band. This lets the lower
        // wallpaper stay genuinely unchanged when no blob reaches the glass.
        let ceiling = g.bar.1.clamp(0, h);
        let band_h = (h / 4).min(ceiling);
        let band_y = (ceiling - band_h) * wave(now, 64_000, 7_000) / SCALE;
        Self {
            band: (0, band_y, w, band_h),
            blobs: [
                Blob {
                    x: -w / 8 + w * wave(now, 52_000, 5_000) / SCALE,
                    y: h / 8 + h / 3 * wave(now, 76_000, 18_000) / SCALE,
                    r: (w * 2 / 5).max(1), color: 0xFF85_66BB, alpha: 158,
                },
                Blob {
                    x: w / 3 + w * wave(now, 68_000, 31_000) / SCALE,
                    y: h / 3 + h / 3 * wave(now, 56_000, 3_000) / SCALE,
                    r: (w / 3).max(1), color: 0xFF3F_9C9C, alpha: 150,
                },
                Blob {
                    x: -w / 4 + w * 3 / 2 * wave(now, 80_000, 22_000) / SCALE,
                    y: h * 2 / 3 + h / 2 * wave(now, 88_000, 2_000) / SCALE,
                    r: (w * 3 / 8).max(1), color: 0xFFDA_796E, alpha: 165,
                },
            ],
        }
    }

    fn paint(self, wall: &mut [u32], screen: R, clip: R) {
        let (x, y, w, h) = clip;
        for py in y..y + h {
            let mut bg = mix(0xFF18_1A31, 0xFF32_2839, 255 * py / (screen.3 - 1).max(1));
            let by = py - self.band.1;
            if by >= 0 && by < self.band.3 {
                let p = 2 * by.min(self.band.3 - 1 - by) * 255 / self.band.3;
                bg = mix(bg, 0xFF48_5277, p * p >> 9);
            }
            let start = (py * screen.2 + x) as usize;
            wall[start..start + w as usize].fill(bg);
        }
        for blob in self.blobs {
            blob.paint(wall, screen.2 as usize, clip);
        }
    }
}

struct Wallpaper {
    pixels: Vec<u32>,
    scene: Option<Scene>,
    elapsed: u64,
}

impl Wallpaper {
    fn new(len: usize) -> Self {
        Self { pixels: vec![0; len], scene: None, elapsed: 0 }
    }

    fn update(&mut self, now: u64, elapsed: u64, visible: bool, screen: R, g: Geo, glass: &mut [Glass]) -> Option<R> {
        self.elapsed = self.elapsed.saturating_add(elapsed).min(WALLPAPER_MS);
        if !visible || (self.scene.is_some() && self.elapsed < WALLPAPER_MS) {
            return None;
        }
        self.elapsed = 0;
        let scene = Scene::new(now, screen, g);
        let mut areas = [None; 4];
        if let Some(old) = self.scene {
            if old.band != scene.band {
                areas[0] = union(Some(old.band), scene.band);
            }
            for (i, (&before, &after)) in old.blobs.iter().zip(&scene.blobs).enumerate() {
                if before == after {
                    continue;
                }
                for blob in [before, after] {
                    if let Some(r) = intersect(blob.rect(), screen) {
                        areas[i + 1] = union(areas[i + 1], r);
                        for panel in &mut *glass {
                            if blob.touches(panel.rect) {
                                panel.invalidate(r);
                            }
                        }
                    }
                }
            }
        } else {
            areas[0] = Some(screen);
        }
        self.scene = Some(scene);
        let mut damage = None;
        for r in areas.into_iter().flatten() {
            if let Some(clip) = intersect(r, screen) {
                scene.paint(&mut self.pixels, screen, clip);
                damage = union(damage, clip);
            }
        }
        damage
    }
}

// The longest English clock/date label fits in 32 ASCII bytes.
struct Label {
    bytes: [u8; 32],
    len: usize,
}

impl Label {
    fn empty() -> Self {
        Label { bytes: [0; 32], len: 0 }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap()
    }
}

impl Write for Label {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

fn clock_labels(minute: Option<u64>) -> (Label, Label) {
    const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June",
        "July", "August", "September", "October", "November", "December",
    ];
    let mut time = Label::empty();
    let mut date = Label::empty();
    let Some(minute) = minute else {
        let _ = write!(time, "--:--");
        return (time, date);
    };
    let _ = write!(time, "{:02}:{:02}", minute / 60 % 24, minute % 60);
    let days = (minute / 1440) as i64;
    let doe = (days + 719_468).rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let _ = write!(date, "{}, {} {}", DAYS[(days % 7) as usize], d, MONTHS[((mp + 2) % 12) as usize]);
    (time, date)
}

fn draw_clock(t: &mut SurfaceMut, g: Geo, w: i32, minute: Option<u64>) {
    let (_, y, _, _) = g.clock(w);
    let time = (g.gap, y, w - 2 * g.gap, g.time_h);
    let (clock, date) = clock_labels(minute);
    centered(t, time, text_colour() | 0xFF00_0000, clock.as_str());
    if minute.is_some() {
        let date_r = (time.0, y + g.time_h + g.gap, time.2, g.date_h);
        centered(t, date_r, muted() | 0xFF00_0000, date.as_str());
    }
}

fn draw_lock(t: &mut SurfaceMut, g: Geo, w: i32, h: i32, minute: Option<u64>, dy: i32) {
    let (clock, date) = clock_labels(minute);
    let size = 112 * g.k;
    let tr = (8 * g.k, h / 4 + dy, w - 16 * g.k, size);
    label_in(t, tr, text_colour() | 0xFF00_0000, size, clock.as_str());
    if minute.is_some() {
        let dr = (8 * g.k, tr.1 + size + 8 * g.k, tr.2, 28 * g.k);
        label_in(t, dr, muted() | 0xFF00_0000, 22 * g.k, date.as_str());
    }
    let hint = (0, h - 76 * g.k + dy, w, 24 * g.k);
    label_in(t, hint, text_colour() | 0xFF00_0000, 16 * g.k, "Swipe up to open");
}

fn draw_dock(t: &mut SurfaceMut, g: Geo) {
    const COLORS: [u32; 5] = [0xFF65_7290, 0xFFAF_803D, 0xFFB9_655A, 0xFF46_8187, 0xFF52_5772];
    const ICONS: [[u8; 8]; 5] = [
        [0x18, 0x5A, 0x7E, 0xE7, 0xE7, 0x7E, 0x5A, 0x18],
        [0x7C, 0x46, 0x7E, 0x42, 0x7A, 0x42, 0x7A, 0x7E],
        [0x7E, 0x42, 0x7E, 0x00, 0x66, 0x66, 0x00, 0x66],
        [0x3C, 0x42, 0x89, 0x89, 0x8D, 0x81, 0x42, 0x3C],
        [0x00, 0x40, 0x20, 0x10, 0x20, 0x4E, 0x00, 0x00],
    ];
    for (i, glyph) in ICONS.iter().enumerate() {
        let icon @ (x, y, size, _) = g.icon(i);
        fill_round(t, icon, size / 4, COLORS[i], 255, 230);
        let cell = (size / 14).max(1);
        let pad = (size - 8 * cell) / 2;
        for (gy, &bits) in glyph.iter().enumerate() {
            for gx in 0..8 {
                if bits & (128 >> gx) != 0 {
                    fill_round(t, (x + pad + gx * cell, y + pad + gy as i32 * cell, cell, cell),
                               0, 0xFFF6_F5FA, 255, 255);
                }
            }
        }
        let (sx, sy, sw, sh) = g.dock_slot(i);
        let label = (sx + 2 * g.k, sy + sh - 19 * g.k, sw - 4 * g.k, 16 * g.k);
        centered(t, label, text_colour() | 0xFF00_0000, APP_NAMES[i]);
    }
}

fn draw_prompt(t: &mut SurfaceMut, g: Geo, typing: bool, prompt: &str, reply: bool) {
    let (x, y, w, h) = g.bar;
    let size = h - 8 * g.k;
    let top = y + (h - size) / 2;
    let star = x + 10 * g.k;
    let left = star + font::measure("*", size) + g.gap;
    let space = x + w - 10 * g.k - left;
    let cursor = if typing { font::measure("_", size) } else { 0 };
    let chat = CHAT.lock();
    let label = if typing {
        prompt
    } else if reply {
        if !chat.answer_str().is_empty() {
            chat.answer_str()
        } else if chat.done {
            REPLY
        } else {
            "Thinking..."
        }
    } else {
        "Ask FusionOS..."
    };

    // Only walk the visible tail, even after a long typing session.
    let mut start = label.len();
    let mut width = 0;
    for (i, ch) in label.char_indices().rev() {
        let advance = font::measure(&label[i..i + ch.len_utf8()], size);
        if width + advance + cursor > space {
            break;
        }
        start = i;
        width += advance;
    }
    let color = if typing { text_colour() } else { muted() } | 0xFF00_0000;
    font::draw(t, "*", star, top, size, 0xFFFF_B4A8);
    font::draw(t, &label[start..], left, top, size, color);
    if typing && width + cursor <= space {
        font::draw(t, "_", left + width, top, size, color);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Notes,
    Control,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pull {
    None,
    Unlock,
    TopLeft,
    TopRight,
    Panel,
    Slider,
    Drawer,
    Sheet,
}

/// Full-height panes that slide up over Home: the app grid and the running-app
/// overview. Separate from Overlay, which drops from the top edge.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sheet {
    None,
    Drawer,
    Overview,
    Enterprise,
}

struct Shell {
    w: usize,
    h: usize,
    k: i32,
    wall: Wallpaper,
    /// Home bar, dock, notification shade, control centre.
    glass: [Glass; 4],
    home: Vec<u32>,
    layer: Vec<u32>,
    app: Option<Box<dyn App>>,
    app_idx: usize,
    zoom: Spring,
    last_ms: u64,
    last_input: u64,
    pressed: Option<usize>,
    drag: Option<(i32, i32, i32)>,
    start: (i32, i32),
    pull: Pull,
    prompt: String,
    typing: bool,
    reply: bool,
    key_input: String,
    key_focus: bool,
    clock_min: Option<u64>,
    lock_dy: i32,
    home_damage: Option<R>,
    layer_dirty: bool,
    ripples: Vec<(i32, i32, u64)>,
    prev_ripples: Option<R>,
    dirty: Option<R>,
    locked: bool,
    unlock: Spring,
    overlay: Overlay,
    overlay_pos: i32,
    overlay_open: bool,
    banner: Note,
    banner_on: bool,
    banner_born: u64,
    banner_anim: Spring,
    wifi: bool,
    bluetooth: bool,
    flashlight: bool,
    theme_seen: Theme,
    sheet: Sheet,
    sheet_pos: i32,
    sheet_open: bool,
    recents: Vec<usize>,
}

// ---------------------------------------------------------------------------
// On-screen keyboard
// ---------------------------------------------------------------------------

/// A focused text field. The field owns its existing buffer and focus flag;
/// this handle only identifies which field key output belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OskField {
    Prompt,
    ChatKey,
    Notes,
    SunaSearch,
    FilesRename,
}

/// One completed key tap, delivered on release (there is no key repeat).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OskKey {
    Char(char),
    Backspace,
    Enter,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OskAction {
    Char,
    Space,
    Shift,
    Backspace,
    Enter,
}

#[derive(Clone, Copy)]
struct OskKeySpec {
    row: u8,
    start: u8,
    span: u8,
    lower: &'static str,
    upper: &'static str,
    action: OskAction,
}

const fn osk_ch(row: u8, start: u8, lower: &'static str, upper: &'static str) -> OskKeySpec {
    OskKeySpec { row, start, span: 2, lower, upper, action: OskAction::Char }
}

/// Twenty layout units per row. Hit rectangles remain at full size while only
/// the drawn key face scales for press feedback.
const OSK_KEYS: [OskKeySpec; 30] = [
    osk_ch(0, 0, "q", "Q"), osk_ch(0, 2, "w", "W"), osk_ch(0, 4, "e", "E"),
    osk_ch(0, 6, "r", "R"), osk_ch(0, 8, "t", "T"), osk_ch(0, 10, "y", "Y"),
    osk_ch(0, 12, "u", "U"), osk_ch(0, 14, "i", "I"), osk_ch(0, 16, "o", "O"),
    osk_ch(0, 18, "p", "P"),
    osk_ch(1, 1, "a", "A"), osk_ch(1, 3, "s", "S"), osk_ch(1, 5, "d", "D"),
    osk_ch(1, 7, "f", "F"), osk_ch(1, 9, "g", "G"), osk_ch(1, 11, "h", "H"),
    osk_ch(1, 13, "j", "J"), osk_ch(1, 15, "k", "K"), osk_ch(1, 17, "l", "L"),
    osk_ch(2, 1, "z", "Z"), osk_ch(2, 3, "x", "X"), osk_ch(2, 5, "c", "C"),
    osk_ch(2, 7, "v", "V"), osk_ch(2, 9, "b", "B"), osk_ch(2, 11, "n", "N"),
    osk_ch(2, 13, "m", "M"),
    OskKeySpec { row: 2, start: 16, span: 4, lower: "<-", upper: "<-", action: OskAction::Backspace },
    OskKeySpec { row: 3, start: 0, span: 4, lower: "shift", upper: "SHIFT", action: OskAction::Shift },
    OskKeySpec { row: 3, start: 4, span: 10, lower: "space", upper: "space", action: OskAction::Space },
    OskKeySpec { row: 3, start: 14, span: 6, lower: "enter", upper: "enter", action: OskAction::Enter },
];

const OSK_SLIDE_MS: u64 = 200;
const OSK_QUEUE: usize = 8;
const OSK_PRESS_SCALE: i64 = FIX_ONE * 92 / 100;

struct Osk {
    field: Option<OskField>,
    shown: bool,
    shift: bool,
    /// Linear time progress; ease() is applied only to the drawn translation.
    progress: i32,
    last_ms: u64,
    pressed: Option<usize>,
    feedback: Option<usize>,
    pointer: (i32, i32),
    scale: SpringState,
    screen: (i32, i32),
    dirty: bool,
    pending: [Option<(OskField, OskKey)>; OSK_QUEUE],
    head: usize,
    len: usize,
}

impl Osk {
    const fn new() -> Self {
        Self {
            field: None,
            shown: false,
            shift: false,
            progress: 0,
            last_ms: 0,
            pressed: None,
            feedback: None,
            pointer: (0, 0),
            scale: SpringState::new(FIX_ONE, FIX_ONE, 0),
            screen: (1080, 2340),
            dirty: false,
            pending: [None; OSK_QUEUE],
            head: 0,
            len: 0,
        }
    }

    fn advance(&mut self, now: u64) {
        let elapsed = now.saturating_sub(self.last_ms).min(250);
        self.last_ms = now;
        if elapsed == 0 {
            return;
        }
        let old_progress = self.progress;
        let delta = (elapsed as i32 * SCALE / OSK_SLIDE_MS as i32).max(1);
        self.progress = if self.shown {
            (self.progress + delta).min(SCALE)
        } else {
            (self.progress - delta).max(0)
        };

        let old_scale = self.scale.position();
        if self.pressed.is_none() && self.feedback.is_some() {
            let dt = elapsed as i64 * FIX_ONE / 1000;
            let profile = SPRING;
            let position = self.scale.advance(profile, dt);
            if crate::spring::is_settled(position, FIX_ONE, self.scale.velocity()) {
                self.scale = SpringState::new(FIX_ONE, FIX_ONE, 0);
                self.feedback = None;
            }
        }
        self.dirty |= old_progress != self.progress || old_scale != self.scale.position();
    }

    fn push(&mut self, field: OskField, key: OskKey) {
        if self.len == OSK_QUEUE {
            self.head = (self.head + 1) % OSK_QUEUE;
            self.len -= 1;
        }
        let index = (self.head + self.len) % OSK_QUEUE;
        self.pending[index] = Some((field, key));
        self.len += 1;
    }

    fn pop(&mut self) -> Option<(OskField, OskKey)> {
        if self.len == 0 {
            return None;
        }
        let item = self.pending[self.head].take();
        self.head = (self.head + 1) % OSK_QUEUE;
        self.len -= 1;
        item
    }

    fn pop_for(&mut self, field: OskField) -> Option<OskKey> {
        let offset = (0..self.len).find(|&offset| {
            self.pending[(self.head + offset) % OSK_QUEUE]
                .is_some_and(|(owner, _)| owner == field)
        })?;
        let index = (self.head + offset) % OSK_QUEUE;
        let (_, key) = self.pending[index].take()?;
        for position in offset..self.len - 1 {
            let current = (self.head + position) % OSK_QUEUE;
            let next = (self.head + position + 1) % OSK_QUEUE;
            self.pending[current] = self.pending[next].take();
        }
        self.len -= 1;
        Some(key)
    }
}

static OSK: ui::Lock<Osk> = ui::Lock::new(Osk::new());

fn osk_now() -> u64 {
    wall_ms().unwrap_or_else(ui::now_ms)
}

fn osk_set_screen(width: i32, height: i32) {
    OSK.lock().screen = (width, height);
}

fn osk_panel_height(width: i32) -> i32 {
    let k = (width / 360).max(1);
    // Four 52*k key rows, three 2*k gaps and 4*k padding on both sides.
    222 * k
}

fn osk_panel(width: i32, height: i32, progress: i32) -> R {
    let panel_h = osk_panel_height(width);
    (0, height - panel_h * ease(progress) / SCALE, width, panel_h)
}

fn osk_key_rect(panel: R, spec: &OskKeySpec) -> R {
    let k = (panel.2 / 360).max(1);
    let (pad, gap) = (4 * k, 2 * k);
    let unit = (panel.2 - 2 * pad) / 20;
    (
        panel.0 + pad + spec.start as i32 * unit,
        panel.1 + pad + spec.row as i32 * (52 * k + gap),
        (spec.span as i32 * unit - gap).max(1),
        52 * k,
    )
}

fn osk_key_at(width: i32, height: i32, progress: i32, x: i32, y: i32) -> Option<usize> {
    let panel = osk_panel(width, height, progress);
    OSK_KEYS.iter().position(|spec| hit(osk_key_rect(panel, spec), x, y))
}

/// Focus a text field. Its owner keeps the real focus flag and buffer; showing
/// the OSK never creates a second editor or changes that focus state.
pub fn osk_show(field: OskField) {
    let now = osk_now();
    let mut osk = OSK.lock();
    osk.advance(now);
    if osk.field != Some(field) {
        osk.shift = false;
        osk.pressed = None;
        osk.feedback = None;
        osk.scale = SpringState::new(FIX_ONE, FIX_ONE, 0);
    }
    osk.field = Some(field);
    osk.shown = true;
    osk.dirty = true;
}

/// Slide down and immediately stop accepting key input for the old field.
pub fn osk_hide() {
    let now = osk_now();
    let mut osk = OSK.lock();
    osk.advance(now);
    osk.shown = false;
    osk.field = None;
    osk.pressed = None;
    osk.feedback = None;
    osk.scale = SpringState::new(FIX_ONE, FIX_ONE, 0);
    osk.dirty = true;
}

/// Hide only if `field` still owns the keyboard, so an old screen cannot
/// dismiss a keyboard just opened by another field.
pub fn osk_hide_field(field: OskField) {
    if OSK.lock().field == Some(field) {
        osk_hide();
    }
}

/// Logical visibility: true as soon as a field requests the keyboard, false
/// as soon as dismissal starts. Outgoing pixels remain until the slide ends.
pub fn osk_is_open() -> bool {
    OSK.lock().shown
}

/// Handle one press or release in screen coordinates. Returns true when the
/// OSK consumed it. A completed character/action is queued on release only.
pub fn osk_handle_touch(x: i32, y: i32, down: bool) -> bool {
    let now = osk_now();
    let mut osk = OSK.lock();
    osk.advance(now);
    osk.pointer = (x, y);
    if down {
        if !osk.shown || osk.progress == 0 {
            return false;
        }
        let (width, height) = osk.screen;
        if let Some(index) = osk_key_at(width, height, osk.progress, x, y) {
            osk.pressed = Some(index);
            osk.feedback = Some(index);
            osk.scale = SpringState::new(OSK_PRESS_SCALE, OSK_PRESS_SCALE, 0);
            osk.dirty = true;
            return true;
        }
        return hit(osk_panel(width, height, osk.progress), x, y);
    }

    let Some(index) = osk.pressed.take() else { return false };
    let position = osk.scale.position();
    osk.scale = SpringState::new(position, FIX_ONE, FIX_ONE / 3);
    osk.dirty = true;
    let (width, height) = osk.screen;
    if osk_key_at(width, height, osk.progress, x, y) != Some(index) {
        return true;
    }
    let spec = OSK_KEYS[index];
    match spec.action {
        OskAction::Shift => osk.shift = !osk.shift,
        action => {
            if let Some(field) = osk.field {
                let key = match action {
                    OskAction::Char => {
                        let label = if osk.shift { spec.upper } else { spec.lower };
                        OskKey::Char(label.as_bytes()[0] as char)
                    }
                    OskAction::Space => OskKey::Char(' '),
                    OskAction::Backspace => OskKey::Backspace,
                    OskAction::Enter => OskKey::Enter,
                    OskAction::Shift => unreachable!(),
                };
                osk.push(field, key);
            }
        }
    }
    true
}

fn osk_drag_to(x: i32, y: i32) -> bool {
    let mut osk = OSK.lock();
    if osk.pressed.is_none() {
        return false;
    }
    osk.pointer = (x, y);
    true
}

fn osk_event(ev: Event) -> bool {
    match ev {
        Event::Tap { x, y } | Event::DragStart { x, y } => osk_handle_touch(x, y, true),
        Event::Drag { x, y, .. } => osk_drag_to(x, y),
        Event::Release { .. } => {
            let (x, y) = OSK.lock().pointer;
            osk_handle_touch(x, y, false)
        }
        _ => false,
    }
}

fn osk_advance() {
    let now = osk_now();
    OSK.lock().advance(now);
}

fn osk_take_damage() -> Option<R> {
    let mut osk = OSK.lock();
    if !osk.dirty {
        return None;
    }
    osk.dirty = false;
    let (width, height) = osk.screen;
    Some((0, height - osk_panel_height(width), width, osk_panel_height(width)))
}

/// Oldest pending key for any field. External app wiring can use this, or the
/// non-destructive-to-other-fields `osk_take_key_for` variant below.
pub fn osk_take_key() -> Option<(OskField, OskKey)> {
    OSK.lock().pop()
}

/// Take the oldest key belonging to `field`, leaving every other field queued.
pub fn osk_take_key_for(field: OskField) -> Option<OskKey> {
    OSK.lock().pop_for(field)
}

/// Drop every queued key, so keys typed into a surface that just went home
/// cannot be delivered to whatever is focused next.
pub fn osk_clear_pending() {
    let mut osk = OSK.lock();
    for slot in &mut osk.pending {
        *slot = None;
    }
    osk.head = 0;
    osk.len = 0;
}

/// Draw the keyboard above shell/app content and below the final backlight
/// pass. The compositor supplies the damage rectangle separately.
pub fn osk_draw(t: &mut SurfaceMut) {
    let mut osk = OSK.lock();
    if osk.progress == 0 {
        return;
    }
    let (width, height) = (t.width as i32, t.height as i32);
    osk.screen = (width, height);
    let panel = osk_panel(width, height, osk.progress);
    let k = (width / 360).max(1);
    rrect(t, panel, 18 * k, argb(Token::Bg), 252, 252);
    for (index, spec) in OSK_KEYS.iter().enumerate() {
        let target = osk_key_rect(panel, spec);
        let scale = if osk.feedback == Some(index) { osk.scale.position() } else { FIX_ONE };
        let scaled_w = ((target.2 as i64 * scale) >> 16) as i32;
        let scaled_h = ((target.3 as i64 * scale) >> 16) as i32;
        let face = (
            target.0 + (target.2 - scaled_w) / 2,
            target.1 + (target.3 - scaled_h) / 2,
            scaled_w.max(1),
            scaled_h.max(1),
        );
        let selected = spec.action == OskAction::Shift && osk.shift;
        let background = if selected || spec.action == OskAction::Enter {
            argb(Token::Accent)
        } else {
            argb(Token::SurfaceRaised)
        };
        fill_round(t, face, 8 * k, background, 255, 255);
        let label = if osk.shift { spec.upper } else { spec.lower };
        let size = if label.len() > 2 { 12 * k } else { 20 * k };
        let ink = if selected || spec.action == OskAction::Enter {
            argb(Token::AccentContrast)
        } else {
            argb(Token::TextPrimary)
        };
        font::draw(
            t,
            label,
            target.0 + (target.2 - font::measure(label, size)) / 2,
            target.1 + (target.3 - size) / 2,
            size,
            ink,
        );
    }
}

static SHELL: ui::Lock<Option<Shell>> = ui::Lock::new(None);

/// Active dock index for scripted-input verification; no mutable app access.
#[cfg(feature = "demo-input")]
pub fn demo_active_app() -> Option<usize> {
    let shell = SHELL.lock();
    let shell = shell.as_ref()?;
    shell.app.as_ref()?;
    Some(shell.app_idx)
}

/// Verify rendered-model text without giving the input script app internals.
#[cfg(feature = "demo-input")]
pub fn demo_app_display_is(expected: &str) -> bool {
    let shell = SHELL.lock();
    shell
        .as_ref()
        .and_then(|shell| shell.app.as_ref())
        .and_then(|app| app.demo_display())
        .is_some_and(|display| display == expected)
}

pub fn frame(target: FrameTarget) {
    let mut guard = SHELL.lock();
    let shell = guard.get_or_insert_with(|| Shell::new(target.width, target.height));
    if (shell.w, shell.h) != (target.width, target.height) {
        shell.resize(target.width, target.height);
    }
    shell.frame(target);
}

impl Shell {
    fn panels(g: Geo, w: i32) -> [Glass; 4] {
        let panels = [
            Glass::new(g.bar, g.bar.3 / 2),
            Glass::new(g.dock, 16 * g.k),
            Glass::new((0, 0, w, note_h(g.k)), 20 * g.k),
            Glass::new((0, 0, w, control_h(g.k)), 20 * g.k),
        ];
        let largest = panels.iter().map(|p| p.pixels.len()).max().unwrap_or(0);
        BLUR_SCRATCH.lock().resize(largest, 0);
        panels
    }

    fn new(w: usize, h: usize) -> Self {
        let g = geo(w as i32, h as i32);
        let now = ui::now_ms();
        Self {
            w, h, k: g.k,
            wall: Wallpaper::new(w * h),
            glass: Self::panels(g, w as i32),
            home: vec![0; w * h],
            layer: vec![0; w * h],
            app: None, app_idx: 0, zoom: Spring::default(), last_ms: now, last_input: now,
            pressed: None, drag: None, start: (0, 0), pull: Pull::None,
            prompt: String::with_capacity(64), typing: false, reply: false,
            key_input: String::with_capacity(64), key_focus: false,
            clock_min: None, lock_dy: 0,
            home_damage: Some((0, 0, w as i32, h as i32)), layer_dirty: false,
            ripples: Vec::with_capacity(MAX_RIPPLES), prev_ripples: None, dirty: None,
            locked: !cfg!(target_arch = "wasm32"), unlock: Spring::default(),
            overlay: Overlay::None, overlay_pos: 0, overlay_open: false,
            banner: EMPTY_NOTE, banner_on: false, banner_born: 0, banner_anim: Spring::default(),
            wifi: true, bluetooth: false, flashlight: false, theme_seen: theme(),
            sheet: Sheet::None, sheet_pos: 0, sheet_open: false, recents: Vec::new(),
        }
    }

    fn resize(&mut self, w: usize, h: usize) {
        let g = geo(w as i32, h as i32);
        self.w = w;
        self.h = h;
        self.k = g.k;
        // A scale change alters both the panel footprint and kernel radius.
        self.wall = Wallpaper::new(w * h);
        self.glass = Self::panels(g, w as i32);
        self.home.resize(w * h, 0);
        self.layer.resize(w * h, 0);
        self.lock_dy = 0;
        self.home_damage = Some(self.full());
        self.dirty = self.home_damage;
        self.layer_dirty = self.app.is_some();
        self.pull = Pull::None;
        self.drag = None;
        self.sheet = Sheet::None;
        self.sheet_pos = 0;
        self.sheet_open = false;
    }

    fn full(&self) -> R {
        (0, 0, self.w as i32, self.h as i32)
    }

    fn body(&self) -> R {
        (0, 40 * self.k, self.w as i32, self.h as i32 - 72 * self.k)
    }

    fn card(&self, g: Geo) -> R {
        let (x, y, iw, ih) = g.icon(self.app_idx);
        let p = self.zoom.x;
        let lerp = |a, b| (a * (SCALE - p) + b * p + SCALE / 2) / SCALE;
        let (left, top) = (lerp(x, 0), lerp(y, 0));
        (left, top, lerp(x + iw, self.w as i32) - left, lerp(y + ih, self.h as i32) - top)
    }

    fn unlock(&mut self) {
        self.unlock.target = SCALE;
        self.pull = Pull::None;
        self.ripples.push((self.w as i32 / 2, self.h as i32 * 3 / 4, ui::now_ms()));
        if self.ripples.len() > MAX_RIPPLES {
            self.ripples.remove(0);
        }
    }

    fn lock(&mut self) {
        osk_hide();
        self.locked = true;
        self.unlock = Spring::default();
        self.overlay = Overlay::None;
        self.overlay_pos = 0;
        self.overlay_open = false;
        self.sheet = Sheet::None;
        self.sheet_pos = 0;
        self.sheet_open = false;
        self.pull = Pull::None;
        self.drag = None;
        self.pressed = None;
        self.typing = false;
        self.reply = false;
        self.key_focus = false;
        self.key_input.clear();
        self.lock_dy = 0;
        self.home_damage = Some(self.full());
        self.dirty = Some(self.full());
    }

    fn open_overlay(&mut self, which: Overlay) {
        osk_hide();
        if self.overlay != which {
            self.overlay = which;
            self.overlay_pos = 0;
        }
        self.overlay_open = true;
    }

    fn close_overlay(&mut self) {
        self.overlay_open = false;
        self.pull = Pull::None;
    }

    fn overlay_y(which: Overlay, pos: i32, k: i32) -> i32 {
        let height = match which {
            Overlay::Notes => note_h(k),
            Overlay::Control => control_h(k),
            Overlay::None => 0,
        };
        (pos.clamp(0, SCALE) - SCALE) * height / SCALE
    }

    fn overlay_damage(which: Overlay, pos: i32, w: i32, k: i32) -> Option<R> {
        if which == Overlay::None {
            return None;
        }
        let height = match which {
            Overlay::Notes => note_h(k),
            Overlay::Control => control_h(k),
            Overlay::None => return None,
        };
        let y = Self::overlay_y(which, pos, k);
        intersect((0, y - 8 * k, w, height + 16 * k), (0, 0, w, i32::MAX))
    }

    fn current_overlay_damage(&self) -> Option<R> {
        Self::overlay_damage(self.overlay, self.overlay_pos, self.w as i32, self.k)
    }

    fn banner_rect(&self, pos: i32) -> R {
        let k = self.k;
        let height = 88 * k;
        let y = -height + (12 * k + height) * pos.clamp(0, SCALE) / SCALE;
        (8 * k, y, self.w as i32 - 16 * k, height)
    }

    fn set_brightness(&mut self, x: i32) {
        let track = slider_track(self.k, self.w as i32);
        let value = ((x - track.0) * 255 / track.2.max(1)).clamp(0, 255) as u8;
        update_theme(|t| t.brightness = value);
        self.dirty = Some(self.full());
    }

    fn overlay_tap(&mut self, x: i32, y: i32) {
        let (w, k) = (self.w as i32, self.k);
        let dy = Self::overlay_y(self.overlay, self.overlay_pos, k);
        let local_y = y - dy;
        match self.overlay {
            Overlay::Notes => {
                if hit(clear_rect(k, w), x, local_y) {
                    INBOX.lock().clear();
                    self.banner_on = false;
                    self.banner_anim.target = 0;
                } else {
                    let len = INBOX.lock().len.min(4);
                    for i in 0..len {
                        let row = note_row(k, w, i);
                        if hit(row, x, local_y) && x >= row.0 + row.2 - 40 * k {
                            INBOX.lock().remove(i);
                            break;
                        }
                    }
                }
            }
            Overlay::Control => {
                if hit(slider_hit(k, w), x, local_y) {
                    self.set_brightness(x);
                    return;
                }
                for i in 0..4 {
                    if hit(tile_rect(k, w, i), x, local_y) {
                        match i {
                            0 => self.wifi = !self.wifi,
                            1 => self.bluetooth = !self.bluetooth,
                            2 => self.flashlight = !self.flashlight,
                            _ => update_theme(|t| t.dark = !t.dark),
                        }
                        break;
                    }
                }
                for i in 0..ACCENTS.len() {
                    if hit(accent_rect(k, w, i), x, local_y) {
                        update_theme(|t| t.accent = ACCENTS[i]);
                        break;
                    }
                }
            }
            Overlay::None => return,
        }
        self.dirty = join(self.dirty, self.current_overlay_damage());
    }

    fn overlay_event(&mut self, ev: Event) {
        let h = self.h as i32;
        match ev {
            Event::Tap { x, y } => self.overlay_tap(x, y),
            Event::DragStart { x, y } => {
                self.start = (x, y);
                let dy = Self::overlay_y(self.overlay, self.overlay_pos, self.k);
                if self.overlay == Overlay::Control
                    && hit(slider_hit(self.k, self.w as i32), x, y - dy)
                {
                    self.pull = Pull::Slider;
                    self.set_brightness(x);
                } else {
                    self.pull = Pull::Panel;
                }
            }
            Event::Drag { dx, dy, .. } => match self.pull {
                Pull::Slider => self.set_brightness(self.start.0 + dx),
                Pull::Panel => {
                    self.overlay_pos = (SCALE + dy * SCALE / (h / 3).max(1)).clamp(0, SCALE);
                }
                _ => {}
            },
            Event::Release { dy, .. } => {
                if self.pull == Pull::Panel {
                    self.overlay_open = dy >= -(h / 20).max(1);
                }
                self.pull = Pull::None;
            }
            Event::Swipe { y, y2, .. } if y2 < y => self.close_overlay(),
            _ => {}
        }
    }

    fn lock_event(&mut self, ev: Event) {
        let h = self.h as i32;
        match ev {
            Event::Tap { .. } => {
                self.locked = false;
                self.unlock = Spring::default();
                self.pull = Pull::None;
                self.home_damage = Some(self.full());
                self.dirty = Some(self.full());
            }
            Event::DragStart { x, y } => {
                self.start = (x, y);
                self.pull = Pull::Unlock;
            }
            Event::Drag { dy, .. } if self.pull == Pull::Unlock => {
                self.unlock.x = (-dy * SCALE / h.max(1)).clamp(0, SCALE);
                self.unlock.target = self.unlock.x;
                self.unlock.v = 0;
            }
            Event::Release { dy, .. } if self.pull == Pull::Unlock => {
                self.pull = Pull::None;
                self.unlock.target = if dy < -(h / 6).max(1) { SCALE } else { 0 };
            }
            Event::Swipe { y, y2, .. } if y.saturating_sub(y2) > h / 10 => self.unlock(),
            _ => {}
        }
    }

    fn event(&mut self, ev: Event, now: u64) {
        self.last_input = now;
        if let Event::Tap { x, y } = ev {
            if self.ripples.len() == MAX_RIPPLES {
                self.ripples.remove(0);
            }
            self.ripples.push((x, y, now));
        }
        if ev == Event::KeyDown(KEY_ESCAPE) {
            if self.locked {
                self.unlock();
            } else {
                self.go_home();
            }
            return;
        }
        if self.locked {
            self.lock_event(ev);
            return;
        }

        // Home gesture: an upward swipe returns from anything transient before
        // the dock, overlay, sheet and keyboard dispatch can claim it.
        if matches!(ev, Event::Swipe { dir: Dir::Up, .. })
            && (self.app.is_some()
                || self.overlay != Overlay::None
                || self.sheet != Sheet::None
                || osk_is_open()
                || self.drag.is_some()
                || self.pressed.is_some()
                || self.typing
                || self.reply
                || self.key_focus)
        {
            self.go_home();
            return;
        }

        // The dock remains a launcher even when another state would normally
        // consume input. Keep the complete gesture here so the following
        // DragStart/Release cannot also drive the newly opened app or sheet.
        let g = geo(self.w as i32, self.h as i32);
        match ev {
            Event::Tap { x, y } if hit(g.dock, x, y) => {
                self.start = (x, y);
                self.pressed = g.slot(x, y);
                self.pull = Pull::None;
                self.drag = None;
                return;
            }
            Event::DragStart { .. } if self.pressed.is_some() => return,
            Event::Drag { dx, dy, .. } if self.pressed.is_some() => {
                let (x, y) = (self.start.0 + dx, self.start.1 + dy);
                if self.pressed != g.slot(x, y) {
                    self.pressed = None;
                }
                return;
            }
            Event::Release { .. } if self.pressed.is_some() => {
                if let Some(i) = self.pressed.take() {
                    self.launch(i);
                }
                return;
            }
            _ => {}
        }

        if self.overlay != Overlay::None {
            self.overlay_event(ev);
            return;
        }
        if self.sheet != Sheet::None {
            self.sheet_event(ev);
            return;
        }

        let (w, h) = (self.w as i32, self.h as i32);
        match ev {
            Event::DragStart { x, y } => {
                self.start = (x, y);
                if y < h / 5 {
                    self.pull = if x < w / 2 { Pull::TopLeft } else { Pull::TopRight };
                } else if y > h / 2 && self.app.is_none() && !osk_is_open() && self.pressed.is_none() {
                    self.pull = Pull::Drawer;
                } else {
                    self.pull = Pull::None;
                    if self.app.is_some() {
                        self.app_event(ev, now);
                    }
                }
            }
            Event::Drag { dy, .. } => match self.pull {
                Pull::TopLeft | Pull::TopRight => {
                    let which = if self.pull == Pull::TopLeft { Overlay::Notes } else { Overlay::Control };
                    self.open_overlay(which);
                    self.overlay_pos = (dy * SCALE / (h / 3).max(1)).clamp(0, SCALE);
                }
                _ if self.app.is_some() => self.app_event(ev, now),
                _ => self.home_event(ev),
            },
            Event::Release { dy, .. } => {
                match self.pull {
                    Pull::TopLeft | Pull::TopRight => self.overlay_open = dy > (h / 20).max(1),
                    _ if self.app.is_some() => self.app_event(ev, now),
                    _ => self.home_event(ev),
                }
                self.pull = Pull::None;
            }
            Event::Swipe { x, y, y2, .. } if y < h / 5 && y2 > y => {
                self.open_overlay(if x < w / 2 { Overlay::Notes } else { Overlay::Control });
            }
            _ if self.app.is_some() => self.app_event(ev, now),
            _ => self.home_event(ev),
        }
    }

    /// Return every transient surface to the same clean Home state.
    fn go_home(&mut self) {
        osk_hide();
        osk_clear_pending();
        self.app = None;
        self.zoom = Spring::default();
        self.layer_dirty = false;
        self.overlay = Overlay::None;
        self.overlay_pos = 0;
        self.overlay_open = false;
        self.sheet = Sheet::None;
        self.sheet_pos = 0;
        self.sheet_open = false;
        self.pull = Pull::None;
        self.drag = None;
        self.pressed = None;
        self.start = (0, 0);
        self.typing = false;
        self.reply = false;
        self.key_focus = false;
        self.key_input.clear();
        self.home_damage = Some(self.full());
        self.dirty = Some(self.full());
    }

    fn app_event(&mut self, ev: Event, now: u64) {
        let h = self.h as i32;
        match ev {
            Event::DragStart { y, .. } if y >= h - 48 * self.k => {
                self.drag = Some((y, self.zoom.x, 0));
                self.zoom.target = self.zoom.x;
            }
            Event::Tap { y, .. } if y >= h - 48 * self.k => {
                self.drag = Some((y, self.zoom.x, 0));
                self.zoom.target = self.zoom.x;
            }
            Event::Drag { dy, .. } => {
                if let Some((_, initial, distance)) = &mut self.drag {
                    *distance = (-dy).clamp(0, h);
                    self.zoom.target = (*initial - *distance * SCALE / h).max(0);
                }
            }
            Event::Release { dy, .. } => {
                if self.drag.take().is_some() {
                    let distance = (-dy).clamp(0, h);
                    self.zoom.target = if distance == 0 || distance * 10 > h * 3 { 0 } else { SCALE };
                }
            }
            Event::Swipe { y, y2, .. } if y >= h - 48 * self.k && y2 < y => {
                self.drag = None;
                self.zoom.target = if y.saturating_sub(y2) > h * 3 / 10 { 0 } else { SCALE };
            }
            _ if self.drag.is_none() && self.zoom.target != 0 => {
                let body = self.body();
                if let Some(app) = &mut self.app {
                    self.layer_dirty |= app.event(ev, body, now);
                }
            }
            _ => {}
        }
    }

    fn home_event(&mut self, ev: Event) {
        let g = geo(self.w as i32, self.h as i32);
        if self.reply && self.chat_event(ev) {
            return;
        }
        let h = self.h as i32;
        match ev {
            Event::Swipe { dir: Dir::Up, .. } if !osk_is_open() => self.open_sheet(Sheet::Drawer),
            Event::Drag { dy, .. } if self.pull == Pull::Drawer => {
                let travel = (h / 3).max(1);
                self.sheet = Sheet::Drawer;
                self.sheet_open = true;
                self.sheet_pos = (-dy * SCALE / travel).clamp(0, SCALE);
                self.dirty = Some(self.full());
            }
            Event::Release { dy, .. } if self.pull == Pull::Drawer => {
                self.pull = Pull::None;
                self.sheet_open = dy < -(h / 10).max(1);
                self.dirty = Some(self.full());
            }
            Event::Tap { x, y } if hit(g.dock, x, y) => {
                if let Some(old) = self.pressed {
                    self.dirty = union(self.dirty, g.icon(old));
                }
                self.pressed = g.slot(x, y);
                if let Some(i) = self.pressed {
                    self.dirty = union(self.dirty, g.icon(i));
                }
            }
            Event::Drag { dx, dy, .. } if self.pressed.is_some() => {
                let (x, y) = (self.start.0 + dx, self.start.1 + dy);
                if self.pressed != g.slot(x, y) {
                    if let Some(i) = self.pressed.take() {
                        self.dirty = union(self.dirty, g.icon(i));
                    }
                }
            }
            Event::Release { .. } => {
                if let Some(i) = self.pressed.take() {
                    self.launch(i);
                }
            }
            Event::Tap { x, y } if hit(g.bar, x, y) => {
                self.prompt.clear();
                self.typing = true;
                self.reply = false;
                self.key_focus = false;
                osk_show(OskField::Prompt);
                self.home_damage = union(self.home_damage, g.bar);
                self.dirty = union(self.dirty, self.chat_rect());
            }
            Event::Tap { .. } if self.typing || self.reply => {
                self.typing = false;
                self.reply = false;
                self.key_focus = false;
                osk_hide();
                self.home_damage = union(self.home_damage, g.bar);
            }
            Event::KeyDown(c) if self.typing => {
                match c {
                    KEY_ENTER => {
                        if !self.prompt.is_empty() {
                            self.submit_prompt();
                        } else {
                            self.typing = false;
                        }
                    }
                    KEY_BACKSPACE => { self.prompt.pop(); }
                    32..=126 => self.prompt.push(c as u8 as char),
                    _ => return,
                }
                self.home_damage = union(self.home_damage, g.bar);
            }
            _ => {}
        }
    }

    fn draw_home(&mut self, g: Geo) {
        let full = self.full();
        for panel in &mut self.glass[..2] {
            if panel.refresh(&self.wall.pixels, full, g.k) {
                // Three box passes can propagate a changed source pixel
                // beyond the original dirty rect. Recompose the entire tile.
                self.home_damage = union(self.home_damage, panel.rect);
            }
        }
        let Some(mut area) = self.home_damage.take().and_then(|r| intersect(r, full)) else { return };
        let clock = g.clock(full.2);
        // Redrawing text/icons blends antialiased edges. Restore their whole
        // backing first so repeated partial redraws do not accumulate alpha.
        for r in [clock, g.bar, g.dock] {
            if intersect(area, r).is_some() {
                area = union(Some(area), r).unwrap();
            }
        }
        let (x, y, w, h) = intersect(area, full).unwrap();
        for py in y..y + h {
            let i = py as usize * self.w + x as usize;
            self.home[i..i + w as usize].copy_from_slice(&self.wall.pixels[i..i + w as usize]);
        }
        for panel in &self.glass[..2] {
            panel.paint(&mut self.home, self.w, (x, y, w, h));
        }
        let mut t = SurfaceMut::new(self.w as u32, self.h as u32,self.w as u32, &mut self.home).expect("home geometry");
        if intersect(area, clock).is_some() {
            draw_clock(&mut t, g, full.2, self.clock_min);
        }
        if intersect(area, g.bar).is_some() {
            draw_prompt(&mut t, g, self.typing, &self.prompt, self.reply);
        }
        if intersect(area, g.dock).is_some() {
            draw_dock(&mut t, g);
        }
        self.dirty = union(self.dirty, (x, y, w, h));
    }

    fn draw_locked(&mut self, g: Geo) {
        let full = self.full();
        let dy = -(self.h as i32) * self.unlock.x / SCALE;
        if dy != self.lock_dy {
            self.lock_dy = dy;
            self.home_damage = Some(full);
        }
        let Some((x, y, w, h)) = self.home_damage.take().and_then(|r| intersect(r, full)) else { return };
        for py in y..y + h {
            let i = py as usize * self.w + x as usize;
            self.home[i..i + w as usize].copy_from_slice(&self.wall.pixels[i..i + w as usize]);
        }
        let mut t = SurfaceMut::new(self.w as u32, self.h as u32, self.w as u32, &mut self.home).expect("lock geometry");
        draw_lock(&mut t, g, full.2, full.3, self.clock_min, dy);
        self.dirty = union(self.dirty, (x, y, w, h));
    }

    fn draw_layer(&mut self, now: u64) {
        let (w, h, k) = (self.w, self.h, self.k);
        let body = self.body();
        self.layer.fill(bg() | 0xFF00_0000);
        let mut t = SurfaceMut::new(w as u32, h as u32, w as u32, &mut self.layer).expect("layer geometry");
        let title = (8 * k, 4 * k, w as i32 - 16 * k, body.1 - 8 * k);
        let name = if self.app_idx < APP_NAMES.len() {
            APP_NAMES[self.app_idx]
        } else {
            DRAWER[self.app_idx % DRAWER.len()].name
        };
        centered(&mut t, title, text_colour() | 0xFF00_0000, name);
        let bar = ((w as i32 - 120 * k) / 2, h as i32 - 18 * k, 120 * k, 4 * k);
        fill_round(&mut t, bar, 2 * k, muted() | 0xFF00_0000, 255, 255);
        if let Some(app) = &self.app {
            app.draw(&mut t, body, now);
        }
    }

    fn advance_overlay(&mut self, elapsed: u64) {
        if self.overlay == Overlay::None {
            return;
        }
        let delta = (elapsed.min(40) as i32 * SCALE / 240).max(if elapsed > 0 { 1 } else { 0 });
        if self.overlay_open {
            self.overlay_pos = (self.overlay_pos + delta).min(SCALE);
        } else {
            self.overlay_pos = (self.overlay_pos - delta).max(0);
            if self.overlay_pos == 0 && self.pull != Pull::Panel {
                self.overlay = Overlay::None;
            }
        }
    }

    // --- drawer / running apps -------------------------------------------

    fn open_sheet(&mut self, which: Sheet) {
        osk_hide();
        if which == Sheet::Enterprise {
            ENTERPRISE_STATE.lock().dream_entries = apps::dream_entry_count();
        }
        if self.sheet != which {
            self.sheet = which;
            self.sheet_pos = 0;
        }
        self.sheet_open = true;
        self.pull = Pull::None;
        self.drag = None;
        self.dirty = Some(self.full());
    }

    fn close_sheet(&mut self) {
        self.sheet_open = false;
        self.pull = Pull::None;
        self.dirty = Some(self.full());
    }

    /// Same time-based slide as the overlays, no new physics.
    fn advance_sheet(&mut self, elapsed: u64) {
        if self.sheet == Sheet::None {
            return;
        }
        let before = self.sheet_pos;
        let delta = (elapsed.min(40) as i32 * SCALE / 220).max(if elapsed > 0 { 1 } else { 0 });
        if self.sheet_open {
            self.sheet_pos = (self.sheet_pos + delta).min(SCALE);
        } else {
            self.sheet_pos = (self.sheet_pos - delta).max(0);
            if self.sheet_pos == 0 {
                self.sheet = Sheet::None;
            }
        }
        if before != self.sheet_pos {
            self.dirty = Some(self.full());
        }
    }

    /// The one launch path for the dock, the drawer and the overview cards.
    fn launch(&mut self, i: usize) {
        osk_hide();
        self.overlay = Overlay::None;
        self.overlay_pos = 0;
        self.overlay_open = false;
        self.typing = false;
        self.reply = false;
        self.key_focus = false;
        if i == ENTERPRISE_DRAWER_INDEX {
            self.sheet = Sheet::None;
            self.sheet_pos = 0;
            self.sheet_open = false;
            self.open_sheet(Sheet::Enterprise);
            return;
        }
        self.sheet = Sheet::None;
        self.sheet_pos = 0;
        self.sheet_open = false;
        self.pull = Pull::None;
        self.drag = None;
        self.pressed = None;
        self.recents.retain(|&app| app != i);
        self.recents.insert(0, i);
        if self.recents.len() > 5 {
            self.recents.pop();
        }
        let app: Box<dyn App> = if i == WEBAPP_DRAWER_INDEX {
            Box::new(crate::webapp::WebAppContainer::new())
        } else {
            apps::open(i)
        };
        self.app = Some(app);
        self.app_idx = i;
        self.layer_dirty = true;
        self.zoom.target = SCALE;
        self.dirty = Some(self.full());
        self.home_damage = Some(self.full());
    }

    fn sheet_event(&mut self, ev: Event) {
        let (w, h, k) = (self.w as i32, self.h as i32, self.k);
        match ev {
            Event::Tap { x, y } => match self.sheet {
                Sheet::Drawer => {
                    if let Some(i) = drawer_hit(k, w, x, y) {
                        self.launch(i);
                    }
                }
                Sheet::Overview => {
                    let n = self.recents.len();
                    if let Some(i) = (0..n).find(|&i| hit(overview_card(k, w, h, n, i), x, y)) {
                        let app = self.recents[i];
                        self.launch(app);
                    }
                }
                Sheet::Enterprise => self.enterprise_tap(x, y),
                Sheet::None => {}
            },
            Event::Swipe { dir: Dir::Up, y, .. } => match self.sheet {
                Sheet::Drawer => self.open_sheet(Sheet::Overview),
                Sheet::Overview => {
                    let n = self.recents.len();
                    if let Some(i) = (0..n).find(|&i| hit(overview_card(k, w, h, n, i), w / 2, y)) {
                        self.recents.remove(i);
                        self.dirty = Some(self.full());
                    }
                }
                Sheet::Enterprise => {}
                Sheet::None => {}
            },
            Event::Swipe { dy, .. } if dy > 0 => match self.sheet {
                Sheet::Overview => self.open_sheet(Sheet::Drawer),
                _ => self.close_sheet(),
            },
            Event::DragStart { x, y } => {
                self.start = (x, y);
                self.pull = Pull::Sheet;
            }
            Event::Drag { dy, .. } if self.pull == Pull::Sheet => {
                self.sheet_pos = (SCALE + dy * SCALE / (h / 3).max(1)).clamp(0, SCALE);
                self.sheet_open = self.sheet_pos > SCALE / 2;
                self.dirty = Some(self.full());
            }
            Event::Release { .. } if self.pull == Pull::Sheet => {
                self.pull = Pull::None;
                self.sheet_open = self.sheet_pos > SCALE / 2;
                self.dirty = Some(self.full());
            }
            _ => {}
        }
    }

    fn draw_sheet(&self, out: &mut [u32], stride: usize) {
        if self.sheet == Sheet::None {
            return;
        }
        let (w, h, k) = (self.w as i32, self.h as i32, self.k);
        let off = h * (SCALE - ease(self.sheet_pos)) / SCALE;
        if off >= h {
            return;
        }
        let mut t = SurfaceMut::new(self.w as u32, self.h as u32, stride as u32, out)
            .expect("sheet geometry");
        let th = theme();
        rrect(&mut t, (0, off, w, h), 28 * k, mix(th.bg(), th.surface(), 60) | 0xFF00_0000, 250, 250);
        match self.sheet {
            Sheet::Drawer => draw_drawer(&mut t, k, w, off),
            Sheet::Overview => draw_overview(&mut t, k, w, h, off, &self.recents),
            Sheet::Enterprise => self.draw_enterprise(&mut t, off),
            Sheet::None => {}
        }
    }

    fn enterprise_tap(&mut self, x: i32, y: i32) {
        let k = self.k;
        let w = self.w as i32;
        for i in 0..ENTERPRISE_TAB_COUNT {
            if hit(enterprise_tab_rect(k, w, i, 0), x, y) {
                ENTERPRISE_STATE.lock().selected_tab = i as u8;
                self.dirty = Some(self.full());
                return;
            }
        }
        if enterprise_selected_tab() == 0 && !enterprise_hint_dismissed() {
            let content = enterprise_content_rect(k, w, self.h as i32, 0);
            let hint_y = (content.1 + content.3 - 44 * k).max(content.1);
            let hint = (content.0, hint_y, content.2, 36 * k);
            if hit(hint, x, y) {
                ENTERPRISE_STATE.lock().hint_dismissed = true;
                self.dirty = Some(self.full());
            }
        }
    }

    fn draw_enterprise(&self, t: &mut SurfaceMut, off: i32) {
        let k = self.k;
        let w = self.w as i32;
        let h = self.h as i32;
        let th = theme();
        let state = *ENTERPRISE_STATE.lock();

        label_in(t, (24 * k, 16 * k + off, w - 48 * k, 30 * k),
                 th.text() | 0xFF00_0000, 22 * k, "Enterprise");
        label_in(t, (24 * k, 52 * k + off, w - 48 * k, 20 * k),
                 th.muted() | 0xFF00_0000, 13 * k, "Swipe down to close");

        for i in 0..ENTERPRISE_TAB_COUNT {
            let rect = enterprise_tab_rect(k, w, i, off);
            let selected = i as u8 == state.selected_tab;
            let bg = if selected { th.accent_colour() | 0xFF00_0000 } else { th.surface() | 0xFF00_0000 };
            let fg = if selected { th.on_accent() | 0xFF00_0000 } else { th.text() | 0xFF00_0000 };
            fill_round(t, rect, rect.3 / 2, bg, 255, 255);
            label_in(t, rect, fg, 12 * k, ENTERPRISE_TAB_NAMES[i]);
        }

        let content = enterprise_content_rect(k, w, h, off);
        match state.selected_tab {
            0 => self.draw_enterprise_overview(t, content, state),
            1 => self.draw_enterprise_oath(t, content),
            2 => self.draw_enterprise_experts(t, content),
            _ => self.draw_enterprise_training(t, content),
        }
    }

    fn draw_enterprise_overview(&self, t: &mut SurfaceMut, content: R, state: EnterpriseState) {
        let k = self.k;
        let th = theme();
        let mut text = String::new();
        let _ = write!(text, "Saved Notes: no persisted notebook in web shell\n");
        let _ = write!(text, "AI chat sessions / messages: no persisted chat history\n");
        let _ = writeln!(text, "Dream Log entries: {}", state.dream_entries);
        let accent_names = ["Coral", "Teal", "Purple", "Orange", "Blue"];
        let accent_index = ACCENTS.iter().position(|&c| c == th.accent_colour()).unwrap_or(0);
        let mode = if th.dark { "dark" } else { "light" };
        let _ = writeln!(text, "Active settings: {} theme, {} accent, brightness {}",
                         mode, accent_names[accent_index], th.brightness);
        let _ = writeln!(text, "Active toggles: Wi-Fi {}, Bluetooth {}, Torch {}",
                         if self.wifi { "on" } else { "off" },
                         if self.bluetooth { "on" } else { "off" },
                         if self.flashlight { "on" } else { "off" });
        wrap_tail(t, content, &text, 16 * k, th.text() | 0xFF00_0000);

        if !state.hint_dismissed {
            let hint_y = (content.1 + content.3 - 44 * k).max(content.1);
            let hint = (content.0, hint_y, content.2, 36 * k);
            fill_round(t, hint, 10 * k,
                       mix(th.surface(), th.accent_colour(), 20) | 0xFF00_0000, 255, 255);
            label_in(t, hint, th.accent_colour() | 0xFF00_0000, 12 * k,
                     "Preview skeleton — tap to dismiss");
        }
    }

    fn draw_enterprise_oath(&self, t: &mut SurfaceMut, content: R) {
        let k = self.k;
        let th = theme();
        let title = (content.0, content.1, content.2, 28 * k);
        label_in(t, title, th.text() | 0xFF00_0000, 18 * k, "Oath Layer");
        let panel = (content.0, content.1 + 36 * k, content.2, 116 * k);
        rrect(t, panel, 14 * k, mix(th.surface(), th.text(), 12) | 0xFF00_0000, 248, 248);
        label_in(t, panel, th.muted() | 0xFF00_0000, 16 * k,
                 "No Oath Layer ruleset defined — nothing pending");
    }

    fn draw_enterprise_experts(&self, t: &mut SurfaceMut, content: R) {
        let k = self.k;
        let th = theme();
        let cols = 4;
        let rows = 3;
        let gap = 8 * k;
        let cell_w = (content.2 - (cols as i32 - 1) * gap) / cols as i32;
        let cell_h = 120 * k;
        let y = content.1;
        for i in 0..12 {
            let x = content.0 + (i % cols) as i32 * (cell_w + gap);
            let cell = (x, y + (i / cols) as i32 * (cell_h + gap), cell_w, cell_h);
            fill_round(t, cell, 10 * k, mix(th.surface(), th.text(), 10) | 0xFF00_0000, 255, 255);
            let mut name = Label::empty();
            let _ = write!(name, "AI Expert {}", i + 1);
            label_in(t, (cell.0, cell.1 + 6 * k, cell.2, 22 * k),
                     th.text() | 0xFF00_0000, 16 * k, name.as_str());
            label_in(t, (cell.0 + 6 * k, cell.1 + cell_h - 28 * k, cell.2 - 12 * k, 22 * k),
                     th.muted() | 0xFF00_0000, 11 * k, "Preview — not yet wired");
        }
        let humanity_y = content.1 + rows as i32 * (cell_h + gap) + 8 * k;
        let humanity = (content.0, humanity_y, content.2, 64 * k);
        rrect(t, humanity, 12 * k, mix(th.surface(), th.text(), 8) | 0xFF00_0000, 248, 248);
        label_in(t, humanity, th.muted() | 0xFF00_0000, 16 * k,
                 "Humanity counter: preview placeholder — no value wired");
    }

    fn draw_enterprise_training(&self, t: &mut SurfaceMut, content: R) {
        let k = self.k;
        let th = theme();
        label_in(t, (content.0, content.1, content.2, 28 * k),
                 th.text() | 0xFF00_0000, 18 * k, "Prompts used for Fusion-Core training");
        let chart = (content.0, content.1 + 36 * k, content.2, 160 * k);
        rrect(t, chart, 12 * k, mix(th.surface(), th.text(), 10) | 0xFF00_0000, 250, 250);
        label_in(t, (chart.0 + 8 * k, chart.1 + 8 * k, chart.2 - 16 * k, 20 * k),
                 th.text() | 0xFF00_0000, 12 * k, "Training data visualisation — preview");
        let base = chart.1 + chart.3 - 24 * k;
        let bar_w = 24 * k;
        let gap = 20 * k;
        let heights = [24 * k, 48 * k, 64 * k, 88 * k];
        let start = chart.0 + 24 * k;
        for (i, height) in heights.iter().copied().enumerate() {
            let rect = (start + i as i32 * (bar_w + gap), base - height, bar_w, height);
            fill_round(t, rect, 4 * k,
                       mix(th.accent_colour(), th.surface(), 150) | 0xFF00_0000, 255, 255);
            let mut num = Label::empty();
            let _ = write!(num, "{}", i + 1);
            label_in(t, (rect.0, rect.1 - 16 * k, rect.2, 14 * k),
                     th.muted() | 0xFF00_0000, 10 * k, num.as_str());
        }
        let note = (content.0, chart.1 + chart.3 + 8 * k, content.2, 64 * k);
        label_in(t, note, th.muted() | 0xFF00_0000, 14 * k,
                 "Preview data only — no on-chip prompt telemetry exists yet");
    }

    fn update_banner(&mut self, now: u64) {
        if self.banner_on && now.saturating_sub(self.banner_born) >= BANNER_MS {
            self.banner_on = false;
            self.banner_anim.target = 0;
        }
        if !self.banner_on && self.banner_anim.x == 0 && self.banner_anim.target == 0 {
            let next = INBOX.lock().first_unseen();
            if let Some(i) = next {
                let note = INBOX.lock().get(i);
                INBOX.lock().mark(i);
                self.banner = note;
                self.banner_on = true;
                self.banner_born = now;
                self.banner_anim.target = SCALE;
                self.dirty = union(self.dirty, self.banner_rect(self.banner_anim.x));
            }
        }
    }

    fn draw_banner(&self, out: &mut [u32], stride: usize, damage: R) {
        if self.banner_anim.x <= 0 {
            return;
        }
        let r = self.banner_rect(self.banner_anim.x);
        if intersect(r, damage).is_none() {
            return;
        }
        let k = self.k;
        let th = theme();
        let mut t = SurfaceMut::new(self.w as u32, self.h as u32, stride as u32, out).expect("banner geometry");
        fill_round(&mut t, r, 18 * k, mix(th.surface(), th.bg(), 45) | 0xFF00_0000, 246, 246);
        let title_size = 22 * k;
        let body_size = 15 * k;
        let x = r.0 + 18 * k;
        let width = r.2 - 36 * k;
        let title = fit(self.banner.title(), width, title_size);
        let y = r.1 + 12 * k;
        let colour = th.text() | 0xFF00_0000;
        // A one-pixel second pass gives the title a bold-ish weight.
        font::draw(&mut t, title, x, y, title_size, colour);
        font::draw(&mut t, title, x + 1, y, title_size, colour);
        let body = fit(self.banner.text(), width, body_size);
        font::draw(&mut t, body, x, r.1 + 48 * k, body_size, th.muted() | 0xFF00_0000);
        let stamp = self.banner.stamp();
        let sw = font::measure(stamp.as_str(), 12 * k);
        font::draw(&mut t, stamp.as_str(), r.0 + r.2 - 12 * k - sw, r.1 + 12 * k, 12 * k, th.muted() | 0xFF00_0000);
    }

    fn draw_notes(&self, t: &mut SurfaceMut, dy: i32) {
        let (w, k) = (self.w as i32, self.k);
        let th = theme();
        let title = (24 * k, 12 * k + dy, w - 48 * k, 28 * k);
        label_in(t, title, th.text() | 0xFF00_0000, 22 * k, "Notifications");
        let inbox = INBOX.lock();
        if inbox.len == 0 {
            label_in(t, (24 * k, 120 * k + dy, w - 48 * k, 32 * k), th.muted() | 0xFF00_0000, 16 * k, "No notifications");
        }
        for i in 0..inbox.len.min(4) {
            let note = inbox.get(i);
            let row @ (x, y, rw, _) = note_row(k, w, i);
            let row = (x, y + dy, rw, row.3);
            fill_round(t, row, 12 * k, mix(th.surface(), th.text(), 12) | 0xFF00_0000, 190, 190);
            let tx = row.0 + 12 * k;
            let tw = row.2 - 64 * k;
            let name = fit(note.title(), tw, 18 * k);
            font::draw(t, name, tx, row.1 + 7 * k, 18 * k, th.text() | 0xFF00_0000);
            font::draw(t, name, tx + 1, row.1 + 7 * k, 18 * k, th.text() | 0xFF00_0000);
            let body = fit(note.text(), tw, 13 * k);
            font::draw(t, body, tx, row.1 + 34 * k, 13 * k, th.muted() | 0xFF00_0000);
            let stamp = note.stamp();
            font::draw(t, stamp.as_str(), row.0 + row.2 - 58 * k, row.1 + 8 * k, 11 * k, th.muted() | 0xFF00_0000);
            label_in(t, (row.0 + row.2 - 36 * k, row.1 + 25 * k, 28 * k, 26 * k), th.muted() | 0xFF00_0000, 16 * k, "x");
        }
        let clear = clear_rect(k, w);
        let clear = (clear.0, clear.1 + dy, clear.2, clear.3);
        fill_round(t, clear, 18 * k, th.accent_colour() | 0xFF00_0000, 255, 255);
        label_in(t, clear, th.on_accent() | 0xFF00_0000, 15 * k, "Clear all");
    }

    fn draw_control(&self, t: &mut SurfaceMut, dy: i32) {
        let (w, k) = (self.w as i32, self.k);
        let th = theme();
        label_in(t, (24 * k, 10 * k + dy, w - 48 * k, 30 * k), th.text() | 0xFF00_0000, 22 * k, "Control center");
        let states = [self.wifi, self.bluetooth, self.flashlight, !th.dark];
        let names = ["Wi-Fi", "BT", "Torch", if th.dark { "Dark" } else { "Light" }];
        for i in 0..4 {
            let tile = tile_rect(k, w, i);
            let tile = (tile.0, tile.1 + dy, tile.2, tile.3);
            let color = if states[i] {
                th.accent_colour() | 0xFF00_0000
            } else {
                mix(th.surface(), th.text(), 16) | 0xFF00_0000
            };
            fill_round(t, tile, tile.2 / 3, color, 255, 255);
            let ink = if states[i] { th.on_accent() } else { th.text() } | 0xFF00_0000;
            label_in(t, tile, ink, 15 * k, names[i]);
        }
        for i in 0..ACCENTS.len() {
            let swatch = accent_rect(k, w, i);
            let swatch = (swatch.0, swatch.1 + dy, swatch.2, swatch.3);
            if ACCENTS[i] == th.accent_colour() {
                let ring = (swatch.0 - 4 * k, swatch.1 - 4 * k, swatch.2 + 8 * k, swatch.3 + 8 * k);
                fill_round(t, ring, ring.2 / 2, th.text() | 0xFF00_0000, 255, 255);
            }
            fill_round(t, swatch, swatch.2 / 2, ACCENTS[i] | 0xFF00_0000, 255, 255);
        }
        let track = slider_track(k, w);
        let track = (track.0, track.1 + dy, track.2, track.3);
        fill_round(t, track, track.3 / 2, mix(th.surface(), th.text(), 26) | 0xFF00_0000, 255, 255);
        let filled = (track.0, track.1, track.2 * th.brightness as i32 / 255, track.3);
        fill_round(t, filled, track.3 / 2, th.accent_colour() | 0xFF00_0000, 255, 255);
        let knob = (track.0 + filled.2 - 8 * k, track.1 - 6 * k, 16 * k, 22 * k);
        fill_round(t, knob, 8 * k, th.text() | 0xFF00_0000, 255, 255);
    }

    // --- chat sheet -------------------------------------------------------

    fn chat_rect(&self) -> R {
        let k = self.k;
        let (w, h) = (self.w as i32, self.h as i32);
        let height = 320 * k;
        (8 * k, h - 80 * k - height, w - 16 * k, height)
    }

    fn chat_close(&self) -> R {
        let k = self.k;
        let r = self.chat_rect();
        (r.0 + r.2 - 76 * k, r.1 + 8 * k, 68 * k, 32 * k)
    }

    fn chat_answer(&self) -> R {
        let k = self.k;
        let r = self.chat_rect();
        (r.0 + 18 * k, r.1 + 48 * k, r.2 - 36 * k, r.3 - 124 * k)
    }

    fn chat_field(&self) -> R {
        let k = self.k;
        let r = self.chat_rect();
        (r.0 + 18 * k, r.1 + r.3 - 66 * k, r.2 - 198 * k, 48 * k)
    }

    fn chat_action(&self) -> R {
        let k = self.k;
        let r = self.chat_rect();
        (r.0 + r.2 - 168 * k, r.1 + r.3 - 66 * k, 150 * k, 48 * k)
    }

    fn close_chat(&mut self) {
        osk_hide();
        self.reply = false;
        self.key_focus = false;
        self.dirty = union(self.dirty, self.chat_rect());
        self.home_damage = union(self.home_damage, geo(self.w as i32, self.h as i32).bar);
    }

    fn submit_prompt(&mut self) {
        let mut chat = CHAT.lock();
        let n = copy_str(&self.prompt, &mut chat.submit);
        chat.submit_len = n;
        chat.answer_len = 0;
        chat.done = false;
        chat.dirty = true;
        let has_key = chat.has_key;
        drop(chat);
        self.prompt.clear();
        self.typing = false;
        self.reply = true;
        self.key_focus = !has_key;
        if self.key_focus {
            osk_show(OskField::ChatKey);
        } else {
            osk_hide();
        }
        self.home_damage = union(self.home_damage, geo(self.w as i32, self.h as i32).bar);
        self.dirty = union(self.dirty, self.chat_rect());
    }

    fn submit_key(&mut self) {
        self.key_focus = false;
        osk_hide_field(OskField::ChatKey);
        if self.key_input.is_empty() {
            return;
        }
        let mut chat = CHAT.lock();
        let n = copy_str(&self.key_input, &mut chat.key);
        chat.key_len = n;
        chat.has_key = true;
        chat.dirty = true;
        drop(chat);
        self.key_input.clear();
        self.dirty = union(self.dirty, self.chat_rect());
    }

    fn remove_key(&mut self) {
        osk_hide_field(OskField::ChatKey);
        let mut chat = CHAT.lock();
        chat.remove = true;
        chat.has_key = false;
        chat.key_len = 0;
        chat.dirty = true;
        drop(chat);
        self.key_input.clear();
        self.key_focus = false;
        self.dirty = union(self.dirty, self.chat_rect());
    }

    fn chat_event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Tap { x, y } => {
                if !hit(self.chat_rect(), x, y) || hit(self.chat_close(), x, y) {
                    self.close_chat();
                } else if hit(self.chat_field(), x, y) {
                    self.key_focus = !CHAT.lock().has_key;
                    if self.key_focus {
                        osk_show(OskField::ChatKey);
                    } else {
                        osk_hide_field(OskField::ChatKey);
                    }
                    self.dirty = union(self.dirty, self.chat_rect());
                } else if hit(self.chat_action(), x, y) {
                    if CHAT.lock().has_key {
                        self.remove_key();
                    } else {
                        self.submit_key();
                    }
                }
                true
            }
            Event::KeyDown(k) if self.key_focus => {
                match k {
                    KEY_ENTER => self.submit_key(),
                    KEY_BACKSPACE => {
                        self.key_input.pop();
                    }
                    32..=126 if self.key_input.len() < KEY_MAX - 1 => {
                        self.key_input.push(k as u8 as char);
                    }
                    _ => {}
                }
                self.dirty = union(self.dirty, self.chat_rect());
                true
            }
            _ => false,
        }
    }

    /// Apply OSK output to the shell-owned fields using their existing String
    /// buffers. App-owned fields remain queued for their normal event/update
    /// path and are consumed with osk_take_key_for by that app's wiring.
    fn apply_osk_keys(&mut self) {
        while let Some(key) = osk_take_key_for(OskField::Prompt) {
            if !self.typing {
                continue;
            }
            match key {
                OskKey::Char(c) if c.is_ascii() && !c.is_ascii_control() => self.prompt.push(c),
                OskKey::Backspace => {
                    self.prompt.pop();
                }
                OskKey::Enter => {
                    if !self.prompt.is_empty() {
                        self.submit_prompt();
                    } else {
                        self.typing = false;
                        osk_hide_field(OskField::Prompt);
                    }
                }
                _ => {}
            }
            self.home_damage = union(self.home_damage, geo(self.w as i32, self.h as i32).bar);
        }
        while let Some(key) = osk_take_key_for(OskField::ChatKey) {
            if !self.reply || !self.key_focus {
                continue;
            }
            match key {
                OskKey::Char(c)
                    if c.is_ascii()
                        && !c.is_ascii_control()
                        && self.key_input.len() < KEY_MAX - 1 =>
                {
                    self.key_input.push(c);
                }
                OskKey::Backspace => {
                    self.key_input.pop();
                }
                OskKey::Enter => self.submit_key(),
                _ => {}
            }
            self.dirty = union(self.dirty, self.chat_rect());
        }
    }

    /// Picks up answers and key state that arrived between frames.
    fn sync_chat(&mut self) {
        let mut chat = CHAT.lock();
        if !chat.dirty {
            return;
        }
        chat.dirty = false;
        self.dirty = union(self.dirty, self.chat_rect());
        if self.reply {
            self.home_damage = union(self.home_damage, geo(self.w as i32, self.h as i32).bar);
        }
    }

    fn draw_chat(&self, out: &mut [u32], stride: usize, damage: R) {
        let k = self.k;
        let r = self.chat_rect();
        if intersect(r, damage).is_none() {
            return;
        }
        let th = theme();
        let mut t = SurfaceMut::new(self.w as u32, self.h as u32, stride as u32, out).expect("chat geometry");
        fill_round(&mut t, r, 20 * k, mix(th.surface(), th.bg(), 40) | 0xFF00_0000, 252, 252);
        let title = (r.0 + 18 * k, r.1 + 12 * k, r.2 - 140 * k, 30 * k);
        label_in(&mut t, title, th.text() | 0xFF00_0000, 20 * k, "Ask FusionOS");
        label_in(&mut t, self.chat_close(), th.muted() | 0xFF00_0000, 16 * k, "Close");

        let chat = CHAT.lock();
        let answer = self.chat_answer();
        let text = chat.answer_str();
        if text.is_empty() {
            let msg = if chat.done { REPLY } else { "Thinking..." };
            wrap_tail(&mut t, answer, msg, 16 * k, th.muted() | 0xFF00_0000);
        } else {
            wrap_tail(&mut t, answer, text, 16 * k, th.text() | 0xFF00_0000);
        }

        let field = self.chat_field();
        let action = self.chat_action();
        if chat.has_key {
            fill_round(&mut t, field, 12 * k, mix(th.surface(), th.text(), 10) | 0xFF00_0000, 200, 200);
            label_in(&mut t, field, th.muted() | 0xFF00_0000, 15 * k, "Key saved on this device");
            fill_round(&mut t, action, 12 * k, th.accent_colour() | 0xFF00_0000, 255, 255);
            label_in(&mut t, action, th.on_accent() | 0xFF00_0000, 15 * k, "Remove key");
        } else {
            fill_round(&mut t, field, 12 * k, mix(th.surface(), th.text(), 10) | 0xFF00_0000, 220, 220);
            let mut masked = String::new();
            for _ in self.key_input.chars() {
                masked.push('*');
            }
            if self.key_focus {
                masked.push('_');
            }
            let hint = if masked.is_empty() { "Type your DeepSeek key" } else { masked.as_str() };
            let ink = if masked.is_empty() { th.muted() } else { th.text() } | 0xFF00_0000;
            let shown = fit(hint, field.2 - 24 * k, 16 * k);
            font::draw(&mut t, shown, field.0 + 12 * k, field.1 + (field.3 - 16 * k) / 2, 16 * k, ink);
            fill_round(&mut t, action, 12 * k, th.accent_colour() | 0xFF00_0000, 255, 255);
            label_in(&mut t, action, th.on_accent() | 0xFF00_0000, 15 * k, "Save key");
        }
    }

    // --- compositing ------------------------------------------------------

    fn present(&mut self, target: FrameTarget) {
        let full = self.full();
        let g = geo(self.w as i32, self.h as i32);
        let stride = (target.stride / 4).max(self.w);
        let len = stride * target.height.max(1);
        let out = unsafe { core::slice::from_raw_parts_mut(target.base as *mut u32, len) };

        self.dirty = join(self.dirty, osk_take_damage());

        if self.overlay != Overlay::None {
            let idx = if self.overlay == Overlay::Notes { 2 } else { 3 };
            if self.glass[idx].refresh(&self.wall.pixels, full, g.k) {
                self.dirty = join(self.dirty, self.current_overlay_damage());
            }
        }

        let Some(damage) = self.dirty.take().and_then(|r| intersect(r, full)) else {
            set_dirty(0, 0, 0, 0);
            return;
        };

        let fullscreen_app = self.app.is_some() && self.zoom.x >= SCALE;
        let base: &[u32] = if fullscreen_app { &self.layer } else { &self.home };
        for py in damage.1..damage.1 + damage.3 {
            let src = py as usize * self.w + damage.0 as usize;
            let dst = py as usize * stride + damage.0 as usize;
            out[dst..dst + damage.2 as usize].copy_from_slice(&base[src..src + damage.2 as usize]);
        }
        if self.app.is_some() && self.zoom.x > 0 && self.zoom.x < SCALE {
            let card = self.card(g);
            blit_scaled(out, stride, damage, &self.layer, self.w, full, card, 20 * g.k);
        }
        if self.overlay != Overlay::None {
            let dy = Self::overlay_y(self.overlay, self.overlay_pos, g.k);
            let idx = if self.overlay == Overlay::Notes { 2 } else { 3 };
            self.glass[idx].paint_at(out, stride, damage, dy);
            {
                let mut t = SurfaceMut::new(self.w as u32, self.h as u32, stride as u32, out).expect("overlay geometry");
                match self.overlay {
                    Overlay::Notes => self.draw_notes(&mut t, dy),
                    Overlay::Control => self.draw_control(&mut t, dy),
                    Overlay::None => {}
                }
            }
        }
        self.draw_sheet(out, stride);
        self.draw_banner(out, stride, damage);
        if self.reply {
            self.draw_chat(out, stride, damage);
        }
        {
            let mut t = SurfaceMut::new(self.w as u32, self.h as u32, stride as u32, out)
                .expect("osk geometry");
            osk_draw(&mut t);
        }
        if self.flashlight {
            // Torch: a warm wash over everything already composited.
            scrim(out, stride, damage, 0xFFFF_F2C8, 90);
        }
        dim(out, stride, damage, theme().brightness);
        set_dirty(damage.0, damage.1, damage.2, damage.3);
    }

    fn frame(&mut self, target: FrameTarget) {
        let full = self.full();
        let g = geo(self.w as i32, self.h as i32);
        let now = ui::now_ms();
        let elapsed = now.saturating_sub(self.last_ms).min(100);
        self.last_ms = now;

        osk_set_screen(self.w as i32, self.h as i32);
        while let Some(ev) = ui::pop_event() {
            // Escape and upward swipes are home gestures: they must reach the
            // shell before the keyboard can claim them.
            let home_key = ev == Event::KeyDown(KEY_ESCAPE)
                || matches!(ev, Event::Swipe { dir: Dir::Up, .. });
            if home_key || self.locked || !osk_event(ev) {
                self.event(ev, now);
            }
            self.apply_osk_keys();
        }
        osk_advance();
        if !self.locked && now.saturating_sub(self.last_input) >= IDLE_MS {
            self.lock();
        }
        self.sync_chat();

        let th = theme();
        if th != self.theme_seen {
            self.theme_seen = th;
            self.home_damage = Some(full);
            self.dirty = Some(full);
            self.layer_dirty = self.app.is_some();
        }
        let minute = wall_ms().map(|ms| ms / 60_000);
        if minute != self.clock_min {
            self.clock_min = minute;
            self.home_damage = union(self.home_damage, g.clock(full.2));
        }

        self.unlock.step(elapsed);
        if self.locked && self.unlock.x >= SCALE {
            self.locked = false;
            self.unlock = Spring::default();
            self.lock_dy = 0;
            self.home_damage = Some(full);
            self.dirty = Some(full);
            self.last_input = now;
        }
        self.zoom.step(elapsed);
        if self.app.is_some() && self.zoom.x == 0 && self.zoom.target == 0 {
            self.app = None;
            osk_hide();
            self.layer_dirty = false;
            self.home_damage = Some(full);
        }
        if let Some(app) = &mut self.app {
            self.layer_dirty |= app.update(now);
        }
        self.update_banner(now);
        self.banner_anim.step(elapsed);

        let wallpaper_visible = self.locked || self.unlock.x > 0 || self.zoom.x < SCALE;
        if let Some(area) = self.wall.update(now, elapsed, wallpaper_visible, full, g, &mut self.glass) {
            self.home_damage = union(self.home_damage, area);
            self.dirty = union(self.dirty, area);
        }

        if self.locked {
            self.draw_locked(g);
        } else {
            self.draw_home(g);
            if self.app.is_some() {
                if self.layer_dirty {
                    self.draw_layer(now);
                    self.layer_dirty = false;
                }
                self.dirty = union(self.dirty, self.card(g));
            }
        }

        if self.overlay != Overlay::None {
            let which = self.overlay;
            let before = self.overlay_pos;
            self.advance_overlay(elapsed);
            if before != self.overlay_pos {
                self.dirty = join(self.dirty, Self::overlay_damage(which, before, self.w as i32, g.k));
                self.dirty = join(self.dirty, Self::overlay_damage(which, self.overlay_pos, self.w as i32, g.k));
            }
        }
        if self.sheet != Sheet::None {
            self.advance_sheet(elapsed);
        }
        if self.banner_on || self.banner_anim.x > 0 {
            self.dirty = union(self.dirty, (8 * g.k, -88 * g.k, self.w as i32 - 16 * g.k, 188 * g.k));
        }
        if self.reply {
            self.home_damage = union(self.home_damage, g.bar);
            self.dirty = union(self.dirty, self.chat_rect());
        }

        self.present(target);
    }
}