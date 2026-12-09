    #[cfg(feature = "demo-input")]
    demo_input::run(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);

    #[cfg(all(feature = "shell-ui", not(feature = "demo-input")))]
    shell_ui::run(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);

    #[cfg(not(any(feature = "shell-ui", feature = "demo-input")))]
    {
        fb::draw_home(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);
        println!("home screen drawn");
    }