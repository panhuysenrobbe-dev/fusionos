// Once, outside the loop:
let mut seq_start_ms = 0u64;
let mut seq_frames = 0u64;

// In the repaint loop, after the frame is completely drawn:
if crate::proof::frame_due(crate::now_ms(), seq_start_ms, seq_frames) {
    crate::proof::dump_region(
        "tabswitch", presented_base, 0, TAB_BAR_Y_PX, DISP_WIDTH, TAB_BAR_H_PX, DISP_STRIDE,
    );
    seq_frames += 1;
}

// After each full screen is drawn:
crate::proof::dump_frame("home", presented_base, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);

// Around the spring step for the pill / press scale:
crate::proof::spring_begin("tabpill");
crate::proof::spring_sample(crate::now_ms(), x_raw_16_16, v_raw_16_16);
crate::proof::spring_end("tabpill");