//! Terminal model (Part 7.8): the terminal app's kernel-side state and
//! command interpreter.
//!
//! WHY KERNEL-SIDE (documented Part 7 deviation, same reasoning as the
//! notes store): the terminal is a thin ring-3 VIEW over this model
//! because
//!   1. the command set IS the five agent tools (§2b/§7.9), and those
//!      live exactly once in `agent::tools` — duplicating them inside a
//!      bytecode blob would fork the single source of truth;
//!   2. user tasks get 16 KiB stacks (USER_STACK_PAGES = 4); a 100-line
//!      scrollback plus a full repaint does not fit that budget;
//!   3. repaint-on-theme-change needs the TEXT, not last frame's pixels —
//!      the scrollback must outlive any single rendered frame.
//!
//! LOCK ORDER: TERMINAL is a LEAF lock. `key()` holds it only to edit
//! the input buffer and to append finished output lines; tool calls
//! (which take their own locks — the launcher, the notes store, the
//! settings broadcast) always happen UNLOCKED, on the copied-out input.
//!
//! The command grammar is deliberately NOT the agent's natural-language
//! grammar (§7.8: the terminal is the power-user escape hatch, not a
//! second agent). First word dispatches, ASCII case-insensitively:
//!   help | echo <text> | clear | open <app> | theme dark|light
//!   | accent coral|blue|green | note <text> | search <query>

use crate::spinlock::IrqSpinLock;

/// Scrollback depth (the view's rendering contract: the ring-3 blob can
/// ask for lines 0..TERM_LINES and the input line at index == count).
pub const TERM_LINES: usize = 100;
/// Max bytes per scrollback line (matches SYS_UI_DRAW_TEXT's 64-byte cap,
/// so every line is drawable in one call).
pub const LINE_CAP: usize = 64;
/// Max bytes in the input line being edited.
pub const INPUT_CAP: usize = 64;

/// Max output lines one command can emit (search: 1 summary + 8 hits).
const MAX_OUT: usize = 16;

/// The banner shown at boot and after every reset. Pure ASCII: the
/// view draws every line through SYS_UI_DRAW_TEXT, which REJECTS
/// non-printable-ASCII with -EINVAL (an em-dash would silently blank
/// the row).
const BANNER: &str = "fusionOS terminal - type 'help'";

/// The help text (8 lines — the view scrolls, the contract is bounded).
const HELP_LINES: [&str; 8] = [
    "commands: help echo clear open theme accent note search",
    "  echo <text>           print text",
    "  clear                 clear scrollback",
    "  open <app>            launch an app",
    "  theme dark|light      switch theme",
    "  accent coral|blue|green",
    "  note <text>           save to the shared notebook",
    "  search <query>        find apps and notes",
];

struct Terminal {
    /// Ring buffer: `head` is the OLDEST live line; `count` lines valid.
    lines: [[u8; LINE_CAP]; TERM_LINES],
    lens: [usize; TERM_LINES],
    head: usize,
    count: usize,
    input: [u8; INPUT_CAP],
    input_len: usize,
}

static TERMINAL: IrqSpinLock<Terminal> = IrqSpinLock::new(Terminal {
    lines: [[0; LINE_CAP]; TERM_LINES],
    lens: [0; TERM_LINES],
    head: 0,
    count: 0,
    input: [0; INPUT_CAP],
    input_len: 0,
});

/// One command's output, built on the stack — the tool path may not
/// allocate either (§8 discipline is a property of the whole UI, and a
/// fixed buffer keeps the failure mode "drop lines", never "OOM").
struct OutBuf {
    lines: [[u8; LINE_CAP]; MAX_OUT],
    lens: [usize; MAX_OUT],
    n: usize,
    /// `clear` empties the ring; the caller applies it under the lock.
    clear: bool,
}

impl OutBuf {
    fn new() -> Self {
        OutBuf {
            lines: [[0; LINE_CAP]; MAX_OUT],
            lens: [0; MAX_OUT],
            n: 0,
            clear: false,
        }
    }

    fn push_bytes(&mut self, b: &[u8]) {
        if self.n >= MAX_OUT {
            return; // bounded: extra output drops, never grows
        }
        let n = b.len().min(LINE_CAP);
        self.lines[self.n] = [0; LINE_CAP];
        self.lines[self.n][..n].copy_from_slice(&b[..n]);
        self.lens[self.n] = n;
        self.n += 1;
    }

    fn push_str(&mut self, s: &str) {
        // Truncate at a CHAR BOUNDARY — search hits carry note titles,
        // which are arbitrary UTF-8 (the notes store argues the same).
        let mut len = s.len().min(LINE_CAP);
        while !s.is_char_boundary(len) {
            len -= 1;
        }
        self.push_bytes(&s.as_bytes()[..len]);
    }

    /// "noted #<id>" — hand-built; no formatting machinery in the kernel.
    fn push_noted(&mut self, id: u32) {
        let mut line = [0u8; LINE_CAP];
        let mut len = 0;
        for b in b"noted #" {
            line[len] = *b;
            len += 1;
        }
        push_ascii_num(&mut line, &mut len, id);
        self.push_bytes(&line[..len]);
    }

    /// "<n> result(s)" — the search summary line.
    fn push_result_count(&mut self, n: usize) {
        let mut line = [0u8; LINE_CAP];
        let mut len = 0;
        push_ascii_num(&mut line, &mut len, n as u32);
        for b in b" result(s)" {
            if len < LINE_CAP {
                line[len] = *b;
                len += 1;
            }
        }
        self.push_bytes(&line[..len]);
    }
}

/// Append a u32's decimal digits (no allocation — §8's discipline).
fn push_ascii_num(buf: &mut [u8; LINE_CAP], len: &mut usize, mut v: u32) {
    let mut tmp = [0u8; 10]; // u32::MAX is ten digits
    let mut n = 0;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 {
            break;
        }
    }
    for i in (0..n).rev() {
        if *len < LINE_CAP {
            buf[*len] = tmp[i];
            *len += 1;
        }
    }
}

/// ASCII case-insensitive equality. Duplicated from agent.rs on purpose:
/// that copy is private and this one is four lines — sharing it would
/// couple two modules that only share TOOLS, not grammars.
fn eq_ci(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

/// Reset the model and show the banner. Called at boot and by tests.
pub fn reset() {
    let mut t = TERMINAL.lock();
    t.lines = [[0; LINE_CAP]; TERM_LINES];
    t.lens = [0; TERM_LINES];
    t.head = 0;
    t.count = 0;
    t.input = [0; INPUT_CAP];
    t.input_len = 0;
    push_line(&mut t, BANNER.as_bytes());
}

/// Feed one key into the terminal (the view forwards every Key event).
pub fn key(c: char) {
    match c {
        '\n' => {
            // Copy the input out, UNLOCK, execute, re-lock to append —
            // the TERMINAL lock never wraps a tool call (leaf lock).
            let (input, len) = {
                let mut t = TERMINAL.lock();
                let buf = t.input;
                let len = t.input_len;
                t.input = [0; INPUT_CAP];
                t.input_len = 0;
                (buf, len)
            };
            let out = execute(&input[..len]);
            let mut t = TERMINAL.lock();
            if out.clear {
                t.head = 0;
                t.count = 0;
            }
            for i in 0..out.n {
                push_line(&mut t, &out.lines[i][..out.lens[i]]);
            }
        }
        '\x08' => {
            let mut t = TERMINAL.lock();
            if t.input_len > 0 {
                t.input_len -= 1;
                let n = t.input_len; // local: no aliasing borrow on t
                t.input[n] = 0;
            }
        }
        c if (' '..='~').contains(&c) => {
            let mut t = TERMINAL.lock();
            if t.input_len < INPUT_CAP {
                let n = t.input_len; // local: no aliasing borrow on t
                t.input[n] = c as u8;
                t.input_len = n + 1;
            }
        }
        // Control keys: ignored (§9 — never crash on input).
        _ => {}
    }
}

/// How many scrollback lines are live right now.
pub fn scroll_count() -> usize {
    TERMINAL.lock().count
}

/// Line `i` (0 = oldest). Returns the fixed buffer + live length so the
/// syscall layer can copy out without holding the lock.
pub fn line(i: usize) -> Option<([u8; LINE_CAP], usize)> {
    let t = TERMINAL.lock();
    if i >= t.count {
        return None;
    }
    let slot = (t.head + i) % TERM_LINES;
    Some((t.lines[slot], t.lens[slot]))
}

/// The input line being edited (rendered by the view with "> " + caret).
pub fn input_line() -> ([u8; INPUT_CAP], usize) {
    let t = TERMINAL.lock();
    (t.input, t.input_len)
}

/// Append one line to the ring; the oldest line falls off when full.
fn push_line(t: &mut Terminal, bytes: &[u8]) {
    let n = bytes.len().min(LINE_CAP);
    let slot = if t.count < TERM_LINES {
        let s = (t.head + t.count) % TERM_LINES;
        t.count += 1;
        s
    } else {
        let s = t.head;
        t.head = (t.head + 1) % TERM_LINES;
        s
    };
    t.lines[slot] = [0; LINE_CAP];
    t.lines[slot][..n].copy_from_slice(&bytes[..n]);
    t.lens[slot] = n;
}

/// Parse and run one input line. Called UNLOCKED — tool calls take their
/// own locks here (the launcher for `open`, the notes store for `note`
/// and `search`, the settings broadcast for `theme`/`accent`).
fn execute(input: &[u8]) -> OutBuf {
    use crate::agent::tools::{self, ToolError};
    use crate::agent::SearchResult;
    use crate::ui::theme::{Accent, Theme};

    let mut out = OutBuf::new();
    let text = core::str::from_utf8(input).unwrap_or("").trim();
    if text.is_empty() {
        return out; // Enter on an empty line is a no-op
    }
    let (cmd, rest) = match text.find(' ') {
        Some(i) => (&text[..i], text[i + 1..].trim()),
        None => (text, ""),
    };

    if eq_ci(cmd, "help") {
        for l in HELP_LINES {
            out.push_str(l);
        }
    } else if eq_ci(cmd, "echo") {
        out.push_str(rest);
    } else if eq_ci(cmd, "clear") {
        out.clear = true;
    } else if eq_ci(cmd, "open") {
        if rest.is_empty() {
            out.push_str("usage: open <app>");
        } else {
            match tools::open_app(rest) {
                Ok(_) => out.push_str("ok"),
                Err(ToolError::NoSuchApp) => out.push_str("no such app"),
                Err(_) => out.push_str("launch failed"),
            }
        }
    } else if eq_ci(cmd, "theme") {
        let theme = if eq_ci(rest, "dark") {
            Some(Theme::Dark)
        } else if eq_ci(rest, "light") {
            Some(Theme::Light)
        } else {
            None
        };
        match theme {
            Some(t) => {
                let _ = tools::set_theme(t);
                out.push_str("ok");
            }
            None => out.push_str("usage: theme dark|light"),
        }
    } else if eq_ci(cmd, "accent") {
        let accent = if eq_ci(rest, "coral") {
            Some(Accent::Coral)
        } else if eq_ci(rest, "blue") {
            Some(Accent::Blue)
        } else if eq_ci(rest, "green") {
            Some(Accent::Green)
        } else {
            None
        };
        match accent {
            Some(a) => {
                let _ = tools::set_accent(a);
                out.push_str("ok");
            }
            None => out.push_str("usage: accent coral|blue|green"),
        }
    } else if eq_ci(cmd, "note") {
        if rest.is_empty() {
            out.push_str("usage: note <text>");
        } else {
            match tools::note(rest) {
                Ok(id) => out.push_noted(id),
                Err(_) => out.push_str("notes store is full"),
            }
        }
    } else if eq_ci(cmd, "search") {
        if rest.is_empty() {
            out.push_str("usage: search <query>");
        } else {
            let results = tools::search(rest);
            out.push_result_count(results.len());
            for r in results.iter() {
                match r {
                    SearchResult::App { name, .. } => out.push_str(name),
                    SearchResult::Note { title, .. } => out.push_str(title),
                }
            }
        }
    } else {
        // ASCII only, for the same SYS_UI_DRAW_TEXT reason as BANNER.
        out.push_str("unknown command - try 'help'");
    }
    out
}
