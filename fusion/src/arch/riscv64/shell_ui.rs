//! Real-shell fx_disp backend.
//!
//! The shell owns damage tracking. Its first frame publishes full-panel damage
//! (the sole startup clear); later frames write only the rectangle returned by
//! FrameTarget::dirty_ptr(). No full-frame shadow copy or repaint lives here.

use crate::{shell, ui};
use core::fmt::Write;

/// Stop after two consecutive damage-free frames. The bound keeps a perpetual
/// animation from preventing the simulator's normal power-off.
const IDLE_FRAMES: u64 = 2;
const MAX_FRAMES: u64 = 120;
/// Leave enough virtual time between frames for input/animation processing.
const FRAME_MS: u64 = 34;

fn dirty_rect() -> [i32; 4] {
    let p = ui::FrameTarget::dirty_ptr();
    // SAFETY: dirty_ptr addresses the shell's static four-i32 dirty slot. The
    // preceding shell::frame finished publishing it on this single-hart path.
    unsafe { [*p, *p.add(1), *p.add(2), *p.add(3)] }
}

pub fn run(base: usize, w: usize, h: usize, stride: usize) {
    let target = ui::FrameTarget { base, width: w, height: h, stride };
    let started = crate::mcycle();
    let _ = writeln!(crate::Uart, "shell-ui: real shell+apps mounted");

    let mut frames = 0;
    let mut idle = 0;
    while frames < MAX_FRAMES && idle < IDLE_FRAMES {
        let draw_start = crate::mcycle();
        ui::set_now_ms(draw_start / crate::MCYCLE_PER_MS);
        shell::frame(target);
        let [x, y, dw, dh] = dirty_rect();
        let draw_end = crate::mcycle();
        frames += 1;
        idle = if dw == 0 || dh == 0 { idle + 1 } else { 0 };
        let _ = writeln!(
            crate::Uart,
            "shell-ui: frame {} draw={} cycles dirty=({}, {}) {}x{}",
            frames - 1,
            draw_end - draw_start,
            x,
            y,
            dw,
            dh
        );

        if idle < IDLE_FRAMES && frames < MAX_FRAMES {
            let deadline = draw_start + FRAME_MS * crate::MCYCLE_PER_MS;
            while crate::mcycle() < deadline {}
        }
    }

    let _ = writeln!(
        crate::Uart,
        "shell-ui: {} frames total={} cycles",
        frames,
        crate::mcycle() - started
    );
}