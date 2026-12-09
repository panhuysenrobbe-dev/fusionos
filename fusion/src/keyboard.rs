//! PS/2 keyboard driver (IRQ1), scancode set 1.
//!
//! Structure:
//!   * `decode_scancode` — a PURE function (state + byte -> Option<char>).
//!     All the interesting logic lives here, which is what makes it testable
//!     without a human pressing keys: the self-test feeds it a byte sequence.
//!   * `on_keyboard_irq` — the interrupt-side plumbing: read port 0x60,
//!     decode, push into the ring buffer. Nothing else.
//!   * `poll_key` — consumer side for the kernel idle loop.
//!
//! Ring buffer concurrency: single producer (the IRQ1 handler) / single
//! consumer (the kernel idle loop). With exactly one writer and one reader,
//! two atomics (head, tail) are sufficient — a lock would add an IRQ-context
//! deadlock surface for zero benefit. A full buffer drops new keys (oldest
//! input is usually stalest, but dropping NEW input keeps the buffer's
//! contents ordered and the code obvious; typing bursts at 1000 WPM still
//! lose against a 256-entry buffer drained every idle iteration).

use crate::arch::x86_64::interrupts;
use crate::arch::x86_64::io::inb;
use crate::spinlock::SpinLock;
use core::sync::atomic::{AtomicUsize, Ordering};

const PS2_DATA_PORT: u16 = 0x60;
const KEY_BUFFER_SIZE: usize = 256;

// ---------------------------------------------------------------------------
// Scancode set 1 translation tables (make codes, index = scancode)
// ---------------------------------------------------------------------------

pub(crate) const SCANCODES_LOWER: [u8; 0x3A] = [
    0,    0,    b'1', b'2', b'3', b'4', b'5', b'6', // 0x00-0x07
    b'7', b'8', b'9', b'0', b'-', b'=', 0x08, b'\t', // 0x08-0x0F (0x08 = backspace)
    b'q', b'w', b'e', b'r', b't', b'y', b'u', b'i', // 0x10-0x17
    b'o', b'p', b'[', b']', b'\n', 0, b'a', b's',   // 0x18-0x1F (0x1D = LCTRL)
    b'd', b'f', b'g', b'h', b'j', b'k', b'l', b';', // 0x20-0x27
    b'\'', b'`', 0, b'\\', b'z', b'x', b'c', b'v',  // 0x28-0x2F (0x2A = LSHIFT)
    b'b', b'n', b'm', b',', b'.', b'/', 0, 0,       // 0x30-0x37 (0x36 = RSHIFT)
    0, b' ',                                        // 0x38-0x39 (0x38 = LALT)
];

pub(crate) const SCANCODES_UPPER: [u8; 0x3A] = [
    0,    0,    b'!', b'@', b'#', b'$', b'%', b'^',
    b'&', b'*', b'(', b')', b'_', b'+', 0x08, b'\t',
    b'Q', b'W', b'E', b'R', b'T', b'Y', b'U', b'I',
    b'O', b'P', b'{', b'}', b'\n', 0, b'A', b'S',
    b'D', b'F', b'G', b'H', b'J', b'K', b'L', b':',
    b'"', b'~', 0, b'|', b'Z', b'X', b'C', b'V',
    b'B', b'N', b'M', b'<', b'>', b'?', 0, 0,
    0, b' ',
];

// ---------------------------------------------------------------------------
// Pure decoder
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct DecoderState {
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
    capslock: bool,
    e0_prefix: bool,
}

impl DecoderState {
    pub const fn new() -> Self {
        DecoderState {
            lshift: false,
            rshift: false,
            lctrl: false,
            rctrl: false,
            capslock: false,
            e0_prefix: false,
        }
    }

    /// Either Ctrl currently held (the UI's chord detection, 6.5).
    pub fn ctrl(&self) -> bool {
        self.lctrl || self.rctrl
    }
}

const SCANCODE_LSHIFT: u8 = 0x2A;
const SCANCODE_RSHIFT: u8 = 0x36;
const SCANCODE_LCTRL: u8 = 0x1D;
const SCANCODE_CAPSLOCK: u8 = 0x3A;
const SCANCODE_E0_PREFIX: u8 = 0xE0;

/// Feed one byte from the PS/2 data port; get a character, or None for
/// modifiers, releases, and keys we don't map (extended E0 keys: arrows,
/// etc. — ignored for now, noted for Part 4's console work).
pub fn decode_scancode(state: &mut DecoderState, scancode: u8) -> Option<char> {
    if scancode == SCANCODE_E0_PREFIX {
        state.e0_prefix = true;
        return None;
    }
    if state.e0_prefix {
        state.e0_prefix = false;
        // E0 1D = right Ctrl make; E0 9D = its break. Other extended
        // keys (arrows, etc.) stay unmapped for now.
        match scancode {
            SCANCODE_LCTRL => state.rctrl = true,
            x if x == SCANCODE_LCTRL | 0x80 => state.rctrl = false,
            _ => {}
        }
        return None;
    }

    // Break codes (key released): bit 7 set. Only modifiers matter.
    if scancode & 0x80 != 0 {
        match scancode & 0x7F {
            SCANCODE_LSHIFT => state.lshift = false,
            SCANCODE_RSHIFT => state.rshift = false,
            SCANCODE_LCTRL => state.lctrl = false,
            _ => {}
        }
        return None;
    }

    // Make codes (key pressed): modifiers first.
    match scancode {
        SCANCODE_LSHIFT => {
            state.lshift = true;
            return None;
        }
        SCANCODE_LCTRL => {
            state.lctrl = true;
            return None;
        }
        SCANCODE_RSHIFT => {
            state.rshift = true;
            return None;
        }
        SCANCODE_CAPSLOCK => {
            state.capslock = !state.capslock;
            return None;
        }
        _ => {}
    }

    let index = scancode as usize;
    if index >= SCANCODES_LOWER.len() {
        return None;
    }
    let lower = SCANCODES_LOWER[index];
    if lower == 0 {
        return None;
    }

    let shifted = state.lshift || state.rshift;
    let byte = if lower.is_ascii_lowercase() {
        // Letters: shift and capslock XOR (classic typewriter semantics).
        if shifted != state.capslock { SCANCODES_UPPER[index] } else { lower }
    } else if shifted {
        // Everything else: capslock does NOT apply, only shift.
        SCANCODES_UPPER[index]
    } else {
        lower
    };
    if byte == 0 {
        None
    } else {
        Some(byte as char)
    }
}

// ---------------------------------------------------------------------------
// Ring buffer (SPSC, lock-free)
// ---------------------------------------------------------------------------

static mut KEY_BUFFER: [u8; KEY_BUFFER_SIZE] = [0; KEY_BUFFER_SIZE];
/// Modifier flags per buffered key (bit 0 = Ctrl held at press time,
/// for the UI's chord detection in 6.5). Parallel to KEY_BUFFER, same
/// SPSC protocol.
static mut KEY_MODS: [u8; KEY_BUFFER_SIZE] = [0; KEY_BUFFER_SIZE];
const MOD_CTRL: u8 = 0x01;
/// Write index (producer = IRQ handler only).
static HEAD: AtomicUsize = AtomicUsize::new(0);
/// Read index (consumer = kernel idle loop only).
static TAIL: AtomicUsize = AtomicUsize::new(0);

/// Producer side, IRQ context. Drops the key if the buffer is full.
fn push_key(byte: u8, mods: u8) {
    let head = HEAD.load(Ordering::Relaxed);
    let next = (head + 1) % KEY_BUFFER_SIZE;
    if next == TAIL.load(Ordering::Acquire) {
        return; // full: drop new input, keep the buffer ordered
    }
    // SAFETY: HEAD is only written here (single producer), TAIL only read;
    // the slot at `head` is provably not being read (checked above).
    unsafe {
        KEY_BUFFER[head] = byte;
        KEY_MODS[head] = mods;
    }
    HEAD.store(next, Ordering::Release); // publish AFTER the byte is written
}

/// Consumer side: next decoded key WITH its Ctrl flag (the UI input
/// pump's view, 6.5).
pub fn poll_key_mod() -> Option<(char, bool)> {
    let tail = TAIL.load(Ordering::Relaxed);
    if tail == HEAD.load(Ordering::Acquire) {
        return None; // empty
    }
    // SAFETY: TAIL is only written here (single consumer); the slot was
    // published by the producer before HEAD advanced past it.
    let (byte, mods) = unsafe { (KEY_BUFFER[tail], KEY_MODS[tail]) };
    TAIL.store((tail + 1) % KEY_BUFFER_SIZE, Ordering::Release);
    Some((byte as char, mods & MOD_CTRL != 0))
}

/// Consumer side: next decoded key, or None (the shell's view; the
/// modifier byte is consumed with it and discarded).
pub fn poll_key() -> Option<char> {
    poll_key_mod().map(|(c, _)| c)
}

// ---------------------------------------------------------------------------
// Interrupt-side plumbing
// ---------------------------------------------------------------------------

static DECODER: SpinLock<DecoderState> = SpinLock::new(DecoderState::new());

/// IRQ1 handler: drain the data port, decode, buffer. Three operations, no
/// printing, no allocation — the IRQ context rules from interrupts.rs apply.
fn on_keyboard_irq() {
    // SAFETY: port 0x60 is the PS/2 data port; reading it acknowledges the
    // byte the controller is holding for us.
    let scancode = unsafe { inb(PS2_DATA_PORT) };
    let mut dec = DECODER.lock();
    if let Some(c) = decode_scancode(&mut dec, scancode) {
        // Ctrl state AFTER decode reflects the modifiers held for THIS
        // key (a Ctrl make/break itself returns None above).
        let mods = if dec.ctrl() { MOD_CTRL } else { 0 };
        if c.is_ascii() {
            push_key(c as u8, mods);
        }
    }
}

pub fn init() {
    interrupts::register_irq_handler(1, on_keyboard_irq);
    crate::arch::unmask_irq(1);
}
