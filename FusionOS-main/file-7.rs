//! riscv64 framebuffer path (spec [7]): render into a RAM back buffer, then
//! copy only the dirty rects to fx_disp once per frame. Per-pass timings are
//! logged in cycles and milliseconds.
//!
//! Blur and lensing are not implemented yet; their passes are logged as zero
//! cycles rather than omitted, so the log shape does not change when they land.

use crate::screens::{self, Screen};
use crate::shape::Rect;
use crate::surface::{Surface, SurfaceMut};
use core::fmt::Write;

fn log_pass(frame: u32, pass: &str, cycles: u64) {
    let _ = writeln!(
        crate::Uart,
        "fb: frame {} pass={} cycles={} ms={}",
        frame,
        pass,
        cycles,
        cycles / crate::CYCLES_PER_MS
    );
}

/// Copy the given rects from the back buffer to the frame, clipped to both.
/// Returns the number of pixels written.
fn copy_dirty(target: &mut SurfaceMut, back: &Surface, rects: &[Rect]) -> u64 {
    let mut written = 0u64;
    for rect in rects {
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.right().min(target.width as i32).min(back.width() as i32);
        let y1 = rect.bottom().min(target.height as i32).min(back.height() as i32);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let run = (x1 - x0) as usize;
        for y in y0..y1 {
            let source = y as usize * back.width() as usize + x0 as usize;
            let destination = y as usize * target.stride as usize + x0 as usize;
            target.buf[destination..destination + run]
                .copy_from_slice(&back.pixels()[source..source + run]);
            written += run as u64;
        }
    }
    written
}

pub fn run(base: usize, w: usize, h: usize, stride: usize) {
    let px = stride / 4;
    // SAFETY: [base, base + h*stride) is the fx_disp frame; hart 0 is its
    // only writer.
    let buf = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, px * h) };
    let Some(mut target) = SurfaceMut::new(w as u32, h as u32, px as u32, buf) else {
        let _ = writeln!(crate::Uart, "fb: geometry {}x{} stride {} rejected", w, h, stride);
        crate::power_off(1);
    };

    let mut back = Surface::new(w as u32, h as u32);
    let full = [screens::full_rect(w as u32, h as u32)];
    let tab_bar = [screens::tab_bar_rect()];
    let mut frame = 0u32;

    // One frame per screen: a screen change dirties the whole panel.
    for (screen, tab) in [(Screen::Home, 0usize), (Screen::Calculator, 1), (Screen::Settings, 2)] {
        let draw_start = crate::mcycle();
        screens::draw(&mut back.as_mut(), screen, tab);
        let draw_end = crate::mcycle();
        let copied = copy_dirty(&mut target, &back, &full);
        let blit_end = crate::mcycle();
        log_pass(frame, "blur", 0);
        log_pass(frame, "lens", 0);
        log_pass(frame, "text", draw_end - draw_start);
        log_pass(frame, "blit", blit_end - draw_end);
        let _ = writeln!(
            crate::Uart,
            "fb: frame {} screen={:?} dirty_px={}",
            frame,
            screen,
            copied
        );
        frame += 1;
    }

    // Tab selection change on an unchanged screen: only the tab bar is dirty.
    let draw_start = crate::mcycle();
    screens::draw(&mut back.as_mut(), Screen::Settings, 3);
    let draw_end = crate::mcycle();
    let copied = copy_dirty(&mut target, &back, &tab_bar);
    let blit_end = crate::mcycle();
    log_pass(frame, "blur", 0);
    log_pass(frame, "lens", 0);
    log_pass(frame, "text", draw_end - draw_start);
    log_pass(frame, "blit", blit_end - draw_end);
    let _ = writeln!(crate::Uart, "fb: frame {} screen=Settings dirty_px={}", frame, copied);
}