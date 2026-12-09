//! PS/2 mouse driver (IRQ12), classic 3-byte packets.
//!
//! The DECODER (`decode_packet`) is pure and unit-tested — the same
//! testability split as keyboard.rs. The IRQ handler only assembles
//! bytes and forwards relative motion to the input layer's pointer
//! state machine; `init` programs the PS/2 controller with BOUNDED
//! waits, so a missing or dead mouse costs microseconds, never boot
//! (§9). Wired into the boot sequence in 6.11.
//!
//! Buttons are decoded but not routed in v1: fusionOS is touch-first
//! (§5) and "pointer click = tap" is a Part 6.x polish item. The
//! pointer's job today is presence (move → appear → idle-hide).

use crate::arch::x86_64::interrupts;
use crate::arch::x86_64::io::{inb, outb};
use crate::println;
use crate::spinlock::SpinLock;
use core::sync::atomic::{AtomicUsize, Ordering};

const DATA_PORT: u16 = 0x60;
const CMD_PORT: u16 = 0x64;
const MOUSE_ACK: u8 = 0xFA;
/// Bounded controller waits: a dead controller is detected, not hung on.
const WAIT_ITERS: u32 = 100_000;

/// One decoded packet. `dy` is already converted to screen convention
/// (down-positive); `buttons` is the raw low-3-bit mask (bit 0 = left).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MouseMove {
    pub dx: i32,
    pub dy: i32,
    pub buttons: u8,
}

/// Decode one 3-byte packet. `None` = resync (the always-1 bit 3 of
/// byte 0 was clear) or X/Y overflow — the packet is DROPPED, because
/// clamping garbage motion is how cursors teleport (§6.7).
pub fn decode_packet(p: [u8; 3]) -> Option<MouseMove> {
    if p[0] & 0x08 == 0 {
        return None; // sync bit: we are misaligned — drop, resync
    }
    if p[0] & 0xC0 != 0 {
        return None; // X/Y overflow flags: motion unreliable
    }
    let dx = p[1] as i32 - if p[0] & 0x10 != 0 { 256 } else { 0 };
    let dy = p[2] as i32 - if p[0] & 0x20 != 0 { 256 } else { 0 };
    Some(MouseMove { dx, dy: -dy, buttons: p[0] & 0x07 })
}

// ---------------------------------------------------------------------------
// IRQ-side packet assembly
// ---------------------------------------------------------------------------

struct Assembly {
    buf: [u8; 3],
    len: usize,
}

static PACKET: SpinLock<Assembly> = SpinLock::new(Assembly { buf: [0; 3], len: 0 });
/// Packets dropped (resync/overflow). Counted here — §9 wants every
/// degradation visible, but IRQ context must not print; the count is
/// the log's raw material.
static DROPPED: AtomicUsize = AtomicUsize::new(0);

/// Dropped-packet count (diagnostics, tests).
pub fn dropped_packets() -> usize {
    DROPPED.load(Ordering::Relaxed)
}

fn on_mouse_irq() {
    // SAFETY: port 0x60 holds the byte the controller signalled IRQ12
    // for; reading it acknowledges the byte.
    let byte = unsafe { inb(DATA_PORT) };
    let mut movement = None;
    {
        let mut a = PACKET.lock();
        if a.len == 0 && byte & 0x08 == 0 {
            // First byte of a packet always has bit 3 set; anything
            // else means we lost sync — skip until a real leader.
            DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // Read len first: indexing borrows the whole guard mutably
        // (DerefMut), so `a.buf[a.len]` would double-borrow.
        let len = a.len;
        a.buf[len] = byte;
        a.len = len + 1;
        if a.len == 3 {
            a.len = 0;
            movement = decode_packet(a.buf);
            if movement.is_none() {
                DROPPED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    if let Some(mv) = movement {
        // pointer_move is IRQ-safe (no alloc, no print, IrqSpinLock).
        crate::ui::input::pointer_move(mv.dx, mv.dy, crate::timer::uptime_ms());
    }
}

// ---------------------------------------------------------------------------
// Controller programming (bounded waits only)
// ---------------------------------------------------------------------------

/// Wait until the controller's input buffer accepts a byte.
fn wait_write() -> bool {
    for _ in 0..WAIT_ITERS {
        // SAFETY: 0x64 is the PS/2 status port; bit 1 = input full.
        if unsafe { inb(CMD_PORT) } & 0x02 == 0 {
            return true;
        }
    }
    false
}

/// Wait until the controller's output buffer has a byte for us.
fn wait_read() -> bool {
    for _ in 0..WAIT_ITERS {
        // SAFETY: 0x64 is the PS/2 status port; bit 0 = output full.
        if unsafe { inb(CMD_PORT) } & 0x01 != 0 {
            return true;
        }
    }
    false
}

/// Send a byte TO the mouse (wrapped in the controller's 0xD4
/// passthrough) and await its ACK. False = no working mouse.
fn mouse_write(cmd: u8) -> bool {
    if !wait_write() {
        return false;
    }
    // SAFETY: 0x64 is the PS/2 command port; 0xD4 = "next byte to aux".
    unsafe { outb(CMD_PORT, 0xD4) };
    if !wait_write() {
        return false;
    }
    // SAFETY: 0x60 is the data port; the 0xD4 above routes this byte.
    unsafe { outb(DATA_PORT, cmd) };
    if !wait_read() {
        return false;
    }
    // SAFETY: 0x60 holds the mouse's response after wait_read(). (Bound
    // first: a leading `unsafe {}` parses as a statement, so the tail
    // comparison must not start with one.)
    let ack = unsafe { inb(DATA_PORT) };
    ack == MOUSE_ACK
}

/// Probe and enable the PS/2 mouse. Every step is bounded and every
/// failure downgrades to "no pointer" with a log line — boot continues.
pub fn init() {
    if !wait_write() {
        println!("[warn] mouse: controller stuck; pointer disabled");
        return;
    }
    // SAFETY: 0x64 command port; 0xA8 = enable the auxiliary device.
    unsafe { outb(CMD_PORT, 0xA8) };
    // Compaq status byte: set bit 1 (IRQ12 enable), keep the rest.
    if !wait_write() {
        println!("[warn] mouse: controller stuck; pointer disabled");
        return;
    }
    // SAFETY: 0x64 command port; 0x20 = read Compaq status byte.
    unsafe { outb(CMD_PORT, 0x20) };
    if !wait_read() {
        println!("[warn] mouse: no status byte; pointer disabled");
        return;
    }
    // SAFETY: 0x60 holds the status byte after the 0x20 command.
    let status = unsafe { inb(DATA_PORT) } | 0x02;
    if !wait_write() {
        println!("[warn] mouse: controller stuck; pointer disabled");
        return;
    }
    // SAFETY: 0x64 command port; 0x60 = write Compaq status byte.
    unsafe { outb(CMD_PORT, 0x60) };
    if !wait_write() {
        println!("[warn] mouse: controller stuck; pointer disabled");
        return;
    }
    // SAFETY: 0x60 is the data port; the 0x60 command above routes it.
    unsafe { outb(DATA_PORT, status) };
    if !mouse_write(0xF6) {
        println!("[info] mouse: no device answered; pointer disabled");
        return;
    }
    if !mouse_write(0xF4) {
        println!("[warn] mouse: enable-reporting refused; pointer disabled");
        return;
    }
    interrupts::register_irq_handler(12, on_mouse_irq);
    // The architecture backend handles IRQ12's cascade-line dependency.
    crate::arch::unmask_irq(2);
    crate::arch::unmask_irq(12);
    println!("[info] mouse: PS/2 pointer online (IRQ12)");
}
