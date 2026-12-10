//! Scripted touch demo for the real portable shell.
//!
//! Input is injected exclusively through ui::push_event. The shell therefore
//! performs its normal hit-testing, dock handling, gesture routing, and
//! App::event dispatch; this module never opens an app or presses a calculator
//! key through app internals.

use crate::{mcycle, power_off, shell, ui, Uart, CYCLES_PER_MS};
use core::fmt::Write;
use ui::{Dir, Event, FrameTarget};

/// Logical frame pacing for the script. Advancing 40 ms per rendered frame
/// lets springs settle without idle-spinning in QEMU; normal shell operation
/// continues to use mcycle-derived time.
const FRAME_MS: u64 = 40;
const OPEN_FRAMES: u64 = 24;
const KEY_FRAMES: u64 = 4;

fn render_frames(target: FrameTarget, now: &mut u64, frames: &mut u64, count: u64) {
    for _ in 0..count {
        *now += FRAME_MS;
        ui::set_now_ms(*now);
        shell::frame(target);
        *frames += 1;
    }
}

fn tap(x: i32, y: i32) {
    assert!(ui::push_event(Event::Tap { x, y }), "demo event queue full");
    assert!(
        ui::push_event(Event::Release { dx: 0, dy: 0, dir: Dir::None }),
        "demo event queue full"
    );
}

fn tap_rect(rect: shell::R) {
    let (x, y, w, h) = rect;
    let (px, py) = (x + w / 2, y + h / 2);
    assert!(shell::hit(rect, px, py), "demo tap outside its target");
    tap(px, py);
}

/// Matches shell.rs's dock geometry. Slot 2 is Calculator; slot 3 is Clock.
fn dock_slot(w: i32, h: i32, index: i32) -> shell::R {
    let k = (w / 360).max(1);
    let margin = 16 * k;
    let dock_h = 56 * k;
    let y = h - 16 * k - dock_h;
    let dock_w = w - 2 * margin;
    let left = index * dock_w / 5;
    (
        margin + left,
        y,
        (index + 1) * dock_w / 5 - left,
        dock_h,
    )
}

/// Matches apps.rs's calculator grid and body geometry.
fn calculator_key(w: i32, h: i32, index: i32) -> shell::R {
    let k = (w / 360).max(1);
    let body = (0, 40 * k, w, h - 72 * k);
    let c = (body.2 / 270).max(1);
    let key_w = (body.2 - 36 * c) / 4;
    (
        body.0 + 12 * c + (index % 4) * (key_w + 4 * c),
        body.1 + 56 * c + (index / 4) * 44 * c,
        key_w,
        40 * c,
    )
}

/// KEYS = "789/456*123-C0=+": 1, 2, +, 3, 0, =.
fn enter_calculation(w: i32, h: i32, target: FrameTarget, now: &mut u64, frames: &mut u64) {
    for key in [8, 9, 15, 10, 13, 14] {
        tap_rect(calculator_key(w, h, key));
        render_frames(target, now, frames, KEY_FRAMES);
    }
}

fn go_home(w: i32, h: i32) {
    let k = (w / 360).max(1);
    let y = h - 8 * k;
    let y2 = h / 3;
    assert!(
        ui::push_event(Event::Swipe {
            x: w / 2,
            y,
            y2,
            dx: 0,
            dy: y2 - y,
            dir: Dir::Up,
        }),
        "demo event queue full"
    );
}

fn fail(message: &str) -> ! {
    let _ = writeln!(Uart, "DEMO FAIL: {}", message);
    power_off(1)
}

pub fn run(base: usize, w: usize, h: usize, stride: usize) -> ! {
    let target = FrameTarget { base, width: w, height: h, stride };
    let (w, h) = (w as i32, h as i32);
    let start = mcycle();
    let mut now = start / CYCLES_PER_MS;
    let mut frames = 0;

    // Construct the shell before injecting input.
    render_frames(target, &mut now, &mut frames, 2);

    // A lock-screen tap follows the same path as a real touchscreen tap.
    tap(w / 2, h / 2);
    render_frames(target, &mut now, &mut frames, KEY_FRAMES);
    let _ = writeln!(Uart, "DEMO: home unlocked");

    tap_rect(dock_slot(w, h, 2));
    render_frames(target, &mut now, &mut frames, OPEN_FRAMES);
    enter_calculation(w, h, target, &mut now, &mut frames);
    if !shell::demo_app_display_is("42") {
        fail("Calculator did not display 42 after 12+30=");
    }
    let _ = writeln!(Uart, "DEMO: Calculator accepted 12+30= and displays 42");

    go_home(w, h);
    render_frames(target, &mut now, &mut frames, OPEN_FRAMES);
    tap_rect(dock_slot(w, h, 3));
    render_frames(target, &mut now, &mut frames, OPEN_FRAMES);
    if shell::demo_active_app() != Some(3) {
        fail("Clock did not open from the dock");
    }
    let _ = writeln!(Uart, "DEMO: returned home and opened Clock");

    // The acceptance capture is taken at power-off and must contain Calculator
    // with 42. Revisit it through the ordinary dock/tap path after proving the
    // Clock launch, then leave that verified frame on the panel.
    go_home(w, h);
    render_frames(target, &mut now, &mut frames, OPEN_FRAMES);
    tap_rect(dock_slot(w, h, 2));
    render_frames(target, &mut now, &mut frames, OPEN_FRAMES);
    enter_calculation(w, h, target, &mut now, &mut frames);
    if !shell::demo_app_display_is("42") {
        fail("final Calculator capture did not display 42");
    }
    render_frames(target, &mut now, &mut frames, 2);

    let total = mcycle().saturating_sub(start);
    let _ = writeln!(
        Uart,
        "DEMO OK: Calculator 42 verified, Clock opened, frames={}, total mcycle={}",
        frames, total
    );
    let _ = writeln!(Uart, "BOOT OK");
    power_off(0)
}