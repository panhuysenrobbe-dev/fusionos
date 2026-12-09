//! riscv64 framebuffer entry for the fx_disp panel (ARGB8888). Every pixel is
//! drawn by the shared renderer in `crate::panel`; nothing is painted here.

use crate::panel::{self, Home};

pub fn draw_home(base: usize, w: usize, h: usize, stride: usize) {
    let px = stride / 4;
    // SAFETY: [base, base + h*stride) is the fx_disp frame; this is its only writer.
    let buf = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, px * h) };
    let (w, h) = (w as i32, h as i32);
    let home = Home { dock: panel::tab_bar(w, h), selected: 0, prompt: panel::PROMPT, typing: false };
    panel::paint_home(buf, px, w, (0, 0, w, h), &home);
}