//! Deterministic Dream Log generation and its small persisted shell state.
//!
//! Generation is pure over `DreamInput`; the global state only holds the
//! generated result awaiting Settings acceptance or dismissal.

use crate::ui::Lock;
use core::fmt::{self, Write};

pub const DREAM_LOG_CAP: usize = 768;
pub const RECORD_HEADER: usize = 16;
const ITEM_CAP: usize = 48;
const VERSION: u16 = 2;
const MAGIC: [u8; 4] = *b"DREM";

#[derive(Clone, Copy)]
pub struct DreamLog {
    bytes: [u8; DREAM_LOG_CAP],
    len: u16,
}

impl DreamLog {
    const fn new() -> Self {
        DreamLog { bytes: [0; DREAM_LOG_CAP], len: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn item(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            let _ = self.write_str("-");
            return;
        }
        let mut used = 0;
        for ch in text.chars() {
            let ch = if ch.is_control() { ' ' } else { ch };
            if used + ch.len_utf8() > ITEM_CAP {
                break;
            }
            used += ch.len_utf8();
            let _ = self.write_char(ch);
        }
    }
}

impl Write for DreamLog {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let at = self.len as usize;
        let mut n = text.len().min(DREAM_LOG_CAP - at);
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        self.bytes[at..at + n].copy_from_slice(&text.as_bytes()[..n]);
        self.len = (at + n) as u16;
        Ok(())
    }
}

/// Counts and already-selected recent/frequent items from persisted state.
/// Selecting those items remains the owner's responsibility, so generation
/// does not allocate or retain references to any app.
#[derive(Clone, Copy)]
pub struct DreamInput<'a> {
    pub notes: usize,
    pub latest_note: &'a str,
    pub terminal_history: usize,
    pub frequent_command: &'a str,
    pub calculator_results: usize,
    pub latest_calculation: &'a str,
    pub settings_dark: bool,
    pub settings_accent: usize,
    pub settings_brightness: u8,
    pub settings_toggles_on: usize,
    pub notifications: usize,
    pub latest_notification: &'a str,
    pub ai_chats: usize,
    pub latest_prompt: &'a str,
}

fn line(log: &mut DreamLog, layer: u8, name: &str, count: usize, item: &str) {
    let _ = write!(log, "{} {}: {}; ", layer, name, count);
    log.item(item);
    let _ = log.write_str("\n");
}

/// Conceptual six-layer memory, mapped only to state persisted by the shell:
/// 1. Notes: note count and newest note title.
/// 2. Terminal history: entry count and most frequent/recent command.
/// 3. Calculator state/history: result count and latest displayed result.
/// 4. Settings/Theme: dark/light, accent, brightness and enabled toggles.
/// 5. Notifications: stored notification count and newest notification.
/// 6. AI chats / Ask FusionOS: exchange count and most recent prompt.
/// This summariser is deterministic and integer-only: no LLM, allocation,
/// floating point, wall clock, or random input participates in the output.
pub fn run_local_dream(input: &DreamInput<'_>) -> DreamLog {
    let mut log = DreamLog::new();
    let _ = log.write_str("Dream Log\n");
    line(&mut log, 1, "Notes", input.notes, input.latest_note);
    line(
        &mut log,
        2,
        "Terminal",
        input.terminal_history,
        input.frequent_command,
    );
    line(
        &mut log,
        3,
        "Calculator",
        input.calculator_results,
        input.latest_calculation,
    );
    let mode = if input.settings_dark { "dark" } else { "light" };
    let _ = writeln!(
        log,
        "4 Settings: 1; {} accent={} brightness={} toggles={}",
        mode,
        input.settings_accent,
        input.settings_brightness,
        input.settings_toggles_on
    );
    line(
        &mut log,
        5,
        "Notifications",
        input.notifications,
        input.latest_notification,
    );
    line(&mut log, 6, "AI chats", input.ai_chats, input.latest_prompt);
    log
}

#[derive(Clone, Copy)]
struct State {
    log: DreamLog,
    counter: u32,
    pending: bool,
    accepted: bool,
}

impl State {
    const fn new() -> Self {
        State {
            log: DreamLog::new(),
            counter: 0,
            pending: false,
            accepted: false,
        }
    }

    fn encode(&self, out: &mut [u8]) -> Option<usize> {
        let total = RECORD_HEADER + self.log.len as usize;
        if out.len() < total {
            return None;
        }
        out[..RECORD_HEADER].fill(0);
        out[..4].copy_from_slice(&MAGIC);
        out[4..6].copy_from_slice(&VERSION.to_le_bytes());
        out[6..8].copy_from_slice(&self.log.len.to_le_bytes());
        out[8..12].copy_from_slice(&self.counter.to_le_bytes());
        out[12] = self.pending as u8;
        out[13] = self.accepted as u8;
        out[RECORD_HEADER..total]
            .copy_from_slice(&self.log.bytes[..self.log.len as usize]);
        Some(total)
    }

    fn decode(input: &[u8]) -> Option<Self> {
        if input.len() < RECORD_HEADER || input[..4] != MAGIC {
            return None;
        }
        if u16::from_le_bytes([input[4], input[5]]) != VERSION {
            return None;
        }
        let log_len = u16::from_le_bytes([input[6], input[7]]) as usize;
        if log_len > DREAM_LOG_CAP || input.len() < RECORD_HEADER + log_len {
            return None;
        }
        let pending = match input[12] {
            0 => false,
            1 => true,
            _ => return None,
        };
        let accepted = match input[13] {
            0 => false,
            1 => true,
            _ => return None,
        };
        if pending && accepted || input[14] != 0 || input[15] != 0 {
            return None;
        }
        let text = &input[RECORD_HEADER..RECORD_HEADER + log_len];
        core::str::from_utf8(text).ok()?;
        let mut log = DreamLog::new();
        log.bytes[..log_len].copy_from_slice(text);
        log.len = log_len as u16;
        Some(State {
            log,
            counter: u32::from_le_bytes([input[8], input[9], input[10], input[11]]),
            pending,
            accepted,
        })
    }
}

static STATE: Lock<State> = Lock::new(State::new());

/// Generate and publish one pending dream. The returned counter is stable
/// until the next generation and can be used in the accepted note's title.
pub fn generate(input: &DreamInput<'_>) -> u32 {
    let log = run_local_dream(input);
    let mut state = STATE.lock();
    state.counter = state.counter.wrapping_add(1);
    state.log = log;
    state.pending = true;
    state.accepted = false;
    state.counter
}

/// Lines currently stored in the dream log, excluding its title line.
pub fn entry_count() -> usize {
    let state = STATE.lock();
    state.log.as_str().lines().filter(|line| !line.is_empty()).count().saturating_sub(1)
}

/// The pending text and its counter, without changing either state flag.
pub fn pending() -> Option<(DreamLog, u32)> {
    let state = STATE.lock();
    if state.pending {
        Some((state.log, state.counter))
    } else {
        None
    }
}

pub fn was_accepted() -> bool {
    STATE.lock().accepted
}

/// Mark the current dream accepted. Settings uses the returned copy to create
/// its note; acceptance clears the pending row but retains the accepted text
/// and flag for persistence.
pub fn accept() -> Option<(DreamLog, u32)> {
    let mut state = STATE.lock();
    if !state.pending {
        return None;
    }
    state.pending = false;
    state.accepted = true;
    Some((state.log, state.counter))
}

/// Drop a pending dream. The monotonic counter is retained so a later dream
/// cannot reuse an accepted note's counter.
pub fn discard() {
    let mut state = STATE.lock();
    state.log = DreamLog::new();
    state.pending = false;
    state.accepted = false;
}

pub fn reset() {
    *STATE.lock() = State::new();
}

/// Writer for the os_save v2 dream record, all integers little-endian:
/// `DREM`, u16 version, u16 log length, u32 counter, u8 pending, u8 accepted,
/// two reserved zero bytes, then the bounded UTF-8 log. No length prefix or
/// capacity value is trusted without checking it against the fixed buffer.
pub fn save_state(out: &mut [u8]) -> Option<usize> {
    let state = *STATE.lock();
    state.encode(out)
}

/// Restore a v2 record. An empty record represents an older save with no
/// dream section and loads the default state. Malformed/unsupported payloads
/// also fail closed to that default instead of partially changing state.
pub fn load_state(input: &[u8]) -> bool {
    if input.is_empty() {
        reset();
        return true;
    }
    match State::decode(input) {
        Some(state) => {
            *STATE.lock() = state;
            true
        }
        None => {
            reset();
            false
        }
    }
}