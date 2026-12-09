    #[cfg(feature = "demo-input")]
    demo_input::run(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);

    #[cfg(not(feature = "demo-input"))]
    shell_ui::run(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);