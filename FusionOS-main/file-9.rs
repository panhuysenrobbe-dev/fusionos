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