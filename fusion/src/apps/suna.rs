//! Suna: an offline visual encyclopedia.
//!
//! The model owns search, scrolling, momentum and navigation. The ring-3 view
//! consumes dense canvas operations; article artwork is a bounded set of
//! rectangle runs generated from `ArtSpec`, with no bitmaps or allocation in
//! the frame loop.

use super::canvas::{self, CanvasOp, RectRun};
use crate::platform::suna_data::{all, find, Article, ArtSpec};
use crate::spinlock::IrqSpinLock;
use crate::ui::theme::Token;

pub const VIEW_LIST: u8 = 0;
pub const VIEW_ARTICLE: u8 = 1;
pub const QUERY_CAP: usize = 40;

const SEARCH: RectRun = RectRun {
    x: 16,
    y: 52,
    w: 0,
    h: 40,
    token: Token::SurfaceRaised,
};
const BACK: RectRun = RectRun {
    x: 12,
    y: 12,
    w: 88,
    h: 36,
    token: Token::Surface,
};
const LIST_TOP: i32 = 108;
const CARD_H: i32 = 236;
const GAP: i32 = 16;
const ART_ROWS: i32 = 16;
const ART_OPS: u64 = ART_ROWS as u64 + 1;
const CARD_OPS: u64 = ART_OPS + 4;
const LIST_CARD_BASE: u64 = 5;
const HEADER_H: i32 = 220;
const BODY_Y: i32 = 316;
const BODY_LINE_H: i32 = 24;
const ZOOM_MS: u64 = 240;
const MOMENTUM_DELAY_MS: u64 = 70;

#[derive(Clone, Copy)]
struct Model {
    view: u8,
    query: [u8; QUERY_CAP],
    query_len: usize,
    focused: bool,
    selected: usize,
    list_scroll: i32,
    article_scroll: i32,
    velocity: i32,
    last_drag: u64,
    last_tick: u64,
    zoom_active: bool,
    zoom_started: u64,
    zoom_from: RectRun,
}

impl Model {
    const fn new() -> Self {
        Self {
            view: VIEW_LIST,
            query: [0; QUERY_CAP],
            query_len: 0,
            focused: false,
            selected: 0,
            list_scroll: 0,
            article_scroll: 0,
            velocity: 0,
            last_drag: 0,
            last_tick: 0,
            zoom_active: false,
            zoom_started: 0,
            zoom_from: BACK,
        }
    }

    fn query(&self) -> &str {
        core::str::from_utf8(&self.query[..self.query_len]).unwrap_or("")
    }
}

static MODEL: IrqSpinLock<Model> = IrqSpinLock::new(Model::new());

fn contains(run: RectRun, x: i32, y: i32) -> bool {
    x >= run.x
        && x < run.x + run.w as i32
        && y >= run.y
        && y < run.y + run.h as i32
}

fn search_rect(width: i32) -> RectRun {
    RectRun {
        w: (width - 32).max(1) as u32,
        ..SEARCH
    }
}

fn contains_ascii_caseInsensitive(text: &str, query: &[u8]) -> bool {
    query.is_empty()
        || text
            .as_bytes()
            .windows(query.len())
            .any(|part| part.eq_ignore_ascii_case(query))
}

#[allow(non_snake_case)]
fn matches(article: &Article, query: &[u8]) -> bool {
    contains_ascii_caseInsensitive(article.title, query)
        || contains_ascii_caseInsensitive(article.subtitle, query)
}

fn filtered_index(query: &[u8], wanted: usize) -> Option<usize> {
    let mut ordinal = 0;
    for (index, article) in all().iter().enumerate() {
        if matches(article, query) {
            if ordinal == wanted {
                return Some(index);
            }
            ordinal += 1;
        }
    }
    None
}

fn filtered_count(query: &[u8]) -> usize {
    all().iter().filter(|article| matches(article, query)).count()
}

fn columns(width: i32) -> i32 {
    if width >= 600 { 2 } else { 1 }
}

fn card_rect(ordinal: usize, width: i32, scroll: i32) -> RectRun {
    let columns = columns(width);
    let column = ordinal as i32 % columns;
    let row = ordinal as i32 / columns;
    let card_width = (width - 32 - GAP * (columns - 1)) / columns;
    RectRun {
        x: 16 + column * (card_width + GAP),
        y: LIST_TOP + row * (CARD_H + GAP) - scroll,
        w: card_width.max(1) as u32,
        h: CARD_H as u32,
        token: Token::SurfaceRaised,
    }
}

fn list_content_height(query: &[u8], width: i32) -> i32 {
    let count = filtered_count(query) as i32;
    let rows = (count + columns(width) - 1) / columns(width);
    LIST_TOP + rows * (CARD_H + GAP) + GAP
}

fn wrap_end(text: &str, columns: usize) -> usize {
    if text.len() <= columns {
        return text.len();
    }
    let mut end = columns.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end]
        .rfind(' ')
        .filter(|space| *space > end / 2)
        .unwrap_or(end)
}

/// Return one hard-bounded wrapped line without constructing a temporary
/// string. Source articles contain paragraphs separated by newlines.
fn body_line(body: &str, columns: usize, mut wanted: usize) -> Option<&str> {
    for paragraph in body.split('\n') {
        let mut rest = paragraph;
        loop {
            if rest.is_empty() {
                if wanted ==0 {
                    return Some("");
                }
                wanted -= 1;
                break;
            }
            let end = wrap_end(rest, columns);
            let line = &rest[..end];
            if wanted == 0 {
                return Some(line);
            }
            wanted -= 1;
            rest = rest[end..].trim_start_matches(' ');
            if rest.is_empty() {
                break;
            }
        }
    }
    None
}

fn body_columns(width: i32) -> usize {
    ((width - 40).max(80) as usize / 8).clamp(10, 96)
}

fn body_line_count(body: &str, columns: usize) -> usize {
    let mut count = 0;
    while count < 512 && body_line(body, columns, count).is_some() {
        count += 1;
    }
    count
}

fn chip_area(height: i32) -> i32 {
    (height - 60).max(BODY_Y + BODY_LINE_H)
}

fn article_max_scroll(article: &Article, width: i32, height: i32) -> i32 {
    let lines = body_line_count(article.body, body_columns(width)) as i32;
    let content = lines * BODY_LINE_H + 16;
    (content - (chip_area(height) - BODY_Y)).max(0)
}

fn list_max_scroll(model: &Model, width: i32, height: i32) -> i32 {
    (list_content_height(&model.query[..model.query_len], width) - height).max(0)
}

fn clip_bytes(text: &str, width: i32) -> &str {
    let cap = (width.max(0) as usize / 8).min(text.len());
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Convert either semantic-token or RGB data-file colours into canvas tokens.
/// Keeping this small adapter here lets the data file remain purely data.
trait ArtColour {
    fn art_token(self) -> Token;
}

impl ArtColour for Token {
    fn art_token(self) -> Token {
        self
    }
}

impl ArtColour for u32 {
    fn art_token(self) -> Token {
        let r = (self >> 16) & 255;
        let g = (self >> 8) & 255;
        let b = self & 255;
        if r > g.saturating_add(24) && r > b.saturating_add(24) {
            if g > 110 { Token::Warning } else { Token::Error }
        } else if g > r.saturating_add(20) && g > b.saturating_add(12) {
            Token::Success
        } else if b > r.saturating_add(16) {
            Token::Info
        } else if r > 180 && g > 130 {
            Token::Warning
        } else {
            Token::Accent
        }
    }
}

fn integer_sqrt(mut n: i32) -> i32 {
    n = n.max(0);
    let mut root = 0;
    while (root + 1) * (root + 1) <= n {
        root += 1;
    }
    root
}

fn art_row(rect: RectRun, row: i32, inset: i32, width: i32, token: Token) -> CanvasOp {
    let y = rect.y + row * rect.h as i32 / ART_ROWS;
    let next_y = rect.y + (row + 1) * rect.h as i32 / ART_ROWS;
    canvas::rect(
        rect.x + inset.clamp(0, rect.w as i32 / 2),
        y,
        width.clamp(1, rect.w as i32) as u32,
        (next_y - y).max(1) as u32,
        token,
    )
}

/// One dense drawing operation for the procedural illustration. Sixteen
/// scanline runs give discs, waves, chips, mountains, rings and aurora bands
/// without a per-pixel framebuffer pass or floating-point arithmetic.
fn art_op(spec: &ArtSpec, rect: RectRun, index: u64) -> Option<CanvasOp> {
    if rect.w == 0 || rect.h == 0 {
        return None;
    }
    if index == 0 {
        return Some(canvas::rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            spec.colors[0].art_token(),
        ));
    }
    if index > ART_ROWS as u64 {
        return None;
    }
    let row = index as i32 - 1;
    let w = rect.w as i32;
    let h = rect.h as i32;
    let colour = if row % 3 == 0 {
        spec.colors[2].art_token()
    } else {
        spec.colors[1].art_token()
    };
    let (inset, run_width) = match spec.shape % 6 {
        // Planet/disc with a small off-centre highlight on the other rows.
        0 => {
            let dy = row - 8;
            if dy.abs() <= 6 {
                let half = integer_sqrt(36 - dy * dy) * w / 18;
                ((w / 2 - half).max(0), (2 * half).max(1))
            } else {
                (w * 3 / 4 + row % 3, (w / 24).max(2))
            }
        }
        // Ocean waves; each run shifts gently instead of allocating a path.
        1 => {
            const WAVE: [i32; 16] = [0, 2, 4, 6, 7, 6, 4, 2, 0, -2, -4, -6, -7, -6, -4, -2];
            let run = w * 3 / 4;
            ((w - run) / 2 + WAVE[row as usize] * w / 80, run)
        }
        // A packaged chip and its pins.
        2 => {
            if (3..13).contains(&row) {
                (w / 5, w * 3 / 5)
            } else {
                let pin = (row % 4) * w / 16;
                (w / 8 + pin, (w / 12).max(2))
            }
        }
        // Mountain/volcano silhouette.
        3 => {
            let run = w * (row + 3) / 20;
            ((w - run) / 2 + w / 12, run.max(1))
        }
        // Concentric rounded rings, approximated by symmetric runs.
        4 => {
            let band = (row - 8).abs();
            let inset = band * w / 24;
            (inset, (w - 2 * inset).max(1))
        }
        // Aurora/auroral curtains: slanted, alternating vertical bands.
        _ => {
            let run = (w / 5).max(2);
            let travel = (w - run).max(1);
            (((row * 7 + (h / 16).max(1)) % 16) * travel / 16, run)
        }
    };
    Some(art_row(rect, row, inset, run_width, colour))
}

pub fn reset() {
    *MODEL.lock() = Model::new();
}

pub fn view() -> u8 {
    MODEL.lock().view
}

pub fn selected() -> Option<&'static Article> {
    let index = MODEL.lock().selected;
    all().get(index)
}

pub fn query_len() -> usize {
    MODEL.lock().query_len
}

fn open_article(index: usize, source: RectRun, now: u64) {
    if index >= all().len() {
        return;
    }
    let mut model = MODEL.lock();
    model.view = VIEW_ARTICLE;
    model.selected = index;
    model.focused = false;
    model.article_scroll = 0;
    model.velocity = 0;
    model.zoom_from = source;
    model.zoom_started = 0;
    model.zoom_active = true;
    model.last_tick = now;
}

pub fn back() -> bool {
    let mut model = MODEL.lock();
    if model.view != VIEW_ARTICLE {
        return false;
    }
    model.view = VIEW_LIST;
    model.article_scroll = 0;
    model.velocity = 0;
    model.zoom_active = false;
    true
}

/// Left-edge gestures use the same entry point as the shell's other apps.
pub fn edge_swipe() -> bool {
    back()
}

pub fn tap_layout(x: i32, y: i32, width: i32, height: i32, now: u64) {
    let snapshot = *MODEL.lock();
    if snapshot.view == VIEW_ARTICLE {
        if contains(BACK, x, y) {
            back();
            return;
        }
        if y >= chip_area(height) {
            let Some(article) = all().get(snapshot.selected) else {
                return;
            };
            let count = article.related.len();
            if count == 0 {
                return;
            }
            let gap = 8;
            let chip_width = (width - 32 - gap * (count as i32 - 1)) / count as i32;
            for (slot, slug) in article.related.iter().enumerate() {
                let rect = RectRun {
                    x: 16 + slot as i32 * (chip_width + gap),
                    y: chip_area(height) + 12,
                    w: chip_width.max(1) as u32,
                    h: 36,
                    token: Token::Accent,
                };
                if contains(rect, x, y) {
                    if let Some(next) = find(slug) {
                        if let Some(index) = all().iter().position(|item| core::ptr::eq(item, next)) {
                            open_article(
                                index,
                                RectRun {
                                    x: 0,
                                    y: 0,
                                    w: width.max(1) as u32,
                                    h: HEADER_H as u32,
                                    token: Token::SurfaceRaised,
                                },
                                now,
                            );
                        }
                    }
                    return;
                }
            }
        }
        return;
    }

    if contains(search_rect(width), x, y) {
        MODEL.lock().focused = true;
        return;
    }
    let count = filtered_count(&snapshot.query[..snapshot.query_len]);
    for ordinal in 0..count {
        let card = card_rect(ordinal, width, snapshot.list_scroll);
        if contains(card, x, y) {
            if let Some(index) = filtered_index(&snapshot.query[..snapshot.query_len], ordinal) {
                open_article(index, card, now);
            }
            return;
        }
    }
    MODEL.lock().focused = false;
}

/// Positive deltas move towards later content, matching Files scrolling.
pub fn scroll_layout(delta: i32, width: i32, height: i32, now: u64) {
    let mut model = MODEL.lock();
    let elapsed = now.saturating_sub(model.last_drag).clamp(1, 80) as i32;
    model.velocity = delta.saturating_mul(1000) / elapsed;
    model.last_drag = now;
    let old = if model.view == VIEW_ARTICLE {
        model.article_scroll
    } else {
        model.list_scroll
    };
    let max = if model.view == VIEW_ARTICLE {
        all().get(model.selected)
            .map_or(0, |article| article_max_scroll(article, width, height))
    } else {
        list_max_scroll(&model, width, height)
    };
    let next = old.saturating_add(delta).clamp(0, max);
    if model.view == VIEW_ARTICLE {
        model.article_scroll = next;
    } else {
        model.list_scroll = next;
    }
    if next == 0 || next == max {
        model.velocity = 0;
    }
}

/// Apply one printable key, Backspace, Enter or Escape. Search input is
/// bounded ASCII, so substring filtering and canvas text need no UTF-8 buffer.
pub fn key_layout(key: u32, width: i32, height: i32, now: u64) -> bool {
    if key == 27 {
        return back();
    }
    let mut model = MODEL.lock();
    if model.view != VIEW_LIST || !model.focused {
        return false;
    }
    match key {
        8 => {
            if model.query_len > 0 {
                model.query_len -= 1;
                model.list_scroll = 0;
            }
        }
        13 => {
            if let Some(index) = filtered_index(&model.query[..model.query_len], 0) {
                let source = card_rect(0, width, model.list_scroll);
                drop(model);
                open_article(index, source, now);
            }
        }
        32..=126 if model.query_len < QUERY_CAP => {
            model.query[model.query_len] = key as u8;
            model.query_len += 1;
            model.list_scroll = 0;
        }
        _ => return false,
    }
    let _ = height;
    true
}

/// Advance zoom and momentum once per frame. Returns true when a repaint is
/// needed. No work is performed while the model is settled.
pub fn tick(now: u64, width: i32, height: i32) -> bool {
    let mut model = MODEL.lock();
    if model.last_tick == 0 {
        model.last_tick = now;
        return model.zoom_active;
    }
    let elapsed = now.saturating_sub(model.last_tick).min(50);
    if elapsed == 0 {
        return false;
    }
    model.last_tick = now;
    let mut changed = false;

    if model.zoom_active {
        model.zoom_started = model
            .zoom_started
            .saturating_add(elapsed.saturating_mul(1000) / ZOOM_MS);
        if model.zoom_started >= 1000 {
            model.zoom_started = 1000;
            model.zoom_active = false;
        }
        changed = true;
    }

    if model.velocity != 0 && now.saturating_sub(model.last_drag) >= MOMENTUM_DELAY_MS {
        let delta = model.velocity.saturating_mul(elapsed as i32) / 1000;
        let old = if model.view == VIEW_ARTICLE {
            model.article_scroll
        } else {
            model.list_scroll
        };
        let max = if model.view == VIEW_ARTICLE {
            all().get(model.selected)
                .map_or(0, |article| article_max_scroll(article, width, height))
        } else {
            list_max_scroll(&model, width, height)
        };
        let next = old.saturating_add(delta).clamp(0, max);
        if model.view == VIEW_ARTICLE {
            model.article_scroll = next;
        } else {
            model.list_scroll = next;
        }
        model.velocity = model.velocity * 7 / 8;
        if next == 0 || next == max || delta == 0 || model.velocity.abs() < 12 {
            model.velocity = 0;
        }
        changed |= next != old;
    }
    changed
}

fn render_list(model: &Model, width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    match index {
        0 => return Some(canvas::text(16, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, "Suna")),
        1 => {
            return Some(canvas::text(
                16,
                36,
                canvas::BODY_SIZE,
                Token::TextSecondary,
                "Offline visual encyclopedia",
            ));
        }
        2 => return Some(CanvasOp::Rect(search_rect(width))),
        3 => {
            let query = model.query();
            let (text, token) = if query.is_empty() {
                ("Search articles", Token::TextTertiary)
            } else {
                (query, Token::TextPrimary)
            };
            return Some(canvas::text(28, 64, canvas::BODY_SIZE, token, text));
        }
        4 => {
            return Some(canvas::text(
                28,
                84,
                12,
                Token::TextSecondary,
                if model.focused { "Type to filter" } else { "Tap to search" },
            ));
        }
        _ => {}
    }

    let count = filtered_count(&model.query[..model.query_len]);
    if count == 0 {
        return (index == LIST_CARD_BASE).then(|| {
            canvas::text(16, LIST_TOP + 24, canvas::BODY_SIZE, Token::TextSecondary, "No matching articles")
        });
    }
    let mut base = LIST_CARD_BASE;
    for ordinal in 0..count {
        let card = card_rect(ordinal, width, model.list_scroll);
        if card.y >= height || card.y + card.h as i32 <= LIST_TOP {
            continue;
        }
        if index < base + CARD_OPS {
            let article = &all()[filtered_index(&model.query[..model.query_len], ordinal)?];
            let art = RectRun {
                x: card.x,
                y: card.y,
                w: card.w,
                h: 156,
                token: Token::Surface,
            };
            return match index - base {
                0 => Some(CanvasOp::Rect(card)),
                1..=17 => art_op(&article.art, art, index - base - 1),
                18 => Some(canvas::text(
                    card.x + 12,
                    card.y + 168,
                    canvas::BODY_SIZE,
                    Token::TextPrimary,
                    clip_bytes(article.title, card.w as i32 - 24),
                )),
                19 => Some(canvas::text(
                    card.x + 12,
                    card.y + 194,
                    14,
                    Token::TextSecondary,
                    clip_bytes(article.subtitle, card.w as i32 - 24),
                )),
                20 => Some(canvas::text(
                    card.x + 12,
                    card.y + 216,
                    12,
                    Token::Accent,
                    "Open article",
                )),
                _ => None,
            };
        }
        base += CARD_OPS;
    }
    None
}

fn zoom_rect(source: RectRun, width: i32, progress: u64) -> RectRun {
    let p = progress.min(1000) as i32;
    let eased = p * p * (3000 - 2 * p) / 1_000_000;
    let lerp = |from: i32, to: i32| from + (to - from) * eased / 1000;
    RectRun {
        x: lerp(source.x, 0),
        y: lerp(source.y, 0),
        w: lerp(source.w as i32, width).max(1) as u32,
        h: lerp(source.h as i32, HEADER_H).max(1) as u32,
        token: source.token,
    }
}

fn render_article(model: &Model, width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    let article = all().get(model.selected)?;
    let header = if model.zoom_active {
        zoom_rect(model.zoom_from, width, model.zoom_started)
    } else {
        RectRun {
            x: 0,
            y: 0,
            w: width.max(1) as u32,
            h: HEADER_H as u32,
            token: Token::SurfaceRaised,
        }
    };
    if index < ART_OPS {
        return art_op(&article.art, header, index);
    }
    match index - ART_OPS {
        0 => return Some(CanvasOp::Rect(BACK)),
        1 => return Some(canvas::text(24, 22, canvas::BODY_SIZE, Token::TextPrimary, "< Back")),
        2 => {
            return Some(canvas::text(
                16,
                236,
                canvas::DISPLAY_SIZE,
                Token::TextPrimary,
                clip_bytes(article.title, width - 32),
            ));
        }
        3 => {
            return Some(canvas::text(
                16,
                276,
                canvas::BODY_SIZE,
                Token::TextSecondary,
                clip_bytes(article.subtitle, width - 32),
            ));
        }
        _ => {}
    }

    let body_base = ART_OPS + 4;
    let columns = body_columns(width);
    let total = body_line_count(article.body, columns);
    let first = (model.article_scroll / BODY_LINE_H).max(0) as usize;
    let bottom = chip_area(height);
    let mut visible = 0usize;
    for line in first..total {
        let y = BODY_Y + line as i32 * BODY_LINE_H - model.article_scroll;
        if y >= BODY_Y && y + BODY_LINE_H <= bottom {
            visible += 1;
        }
    }
    if index >= body_base && index < body_base + visible as u64 {
        let slot = (index - body_base) as usize;
        let line = first + slot;
        let text = body_line(article.body, columns, line)?;
        let y = BODY_Y + line as i32 * BODY_LINE_H - model.article_scroll;
        return Some(canvas::text(20, y, canvas::BODY_SIZE, Token::TextPrimary, text));
    }

    let chips_base = body_base + visible as u64;
    let related = article.related.len();
    if index == chips_base {
        return Some(canvas::rect(
            0,
            bottom,
            width.max(1) as u32,
            (height - bottom).max(1) as u32,
            Token::Surface,
        ));
    }
    if related == 0 {
        return None;
    }
    let chip_ops = related as u64 * 2;
    if index > chips_base && index <= chips_base + chip_ops {
        let relative = index - chips_base - 1;
        let slot = (relative / 2) as usize;
        let gap = 8;
        let chip_width = (width - 32 - gap * (related as i32 - 1)) / related as i32;
        let rect = RectRun {
            x: 16 + slot as i32 * (chip_width + gap),
            y: bottom + 12,
            w: chip_width.max(1) as u32,
            h: 36,
            token: Token::SurfaceRaised,
        };
        if relative % 2 == 0 {
            return Some(CanvasOp::Rect(rect));
        }
        let linked = find(article.related[slot])?;
        return Some(canvas::text(
            rect.x + 8,
            rect.y + 10,
            14,
            Token::Accent,
            clip_bytes(linked.title, rect.w as i32 - 16),
        ));
    }
    None
}

/// Fetch one dense frame operation. Off-screen cards and body lines emit no
/// operations, keeping scrolling and zoom frames bounded by the viewport.
pub fn render_op(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    if width < 240 || height < 320 || index >= canvas::MAX_OPS as u64 {
        return None;
    }
    let model = *MODEL.lock();
    match model.view {
        VIEW_LIST => render_list(&model, width, height, index),
        VIEW_ARTICLE => render_article(&model, width, height, index),
        _ => None,
    }
}