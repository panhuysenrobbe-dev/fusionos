#[cfg(not(any(feature = "shell-ui", feature = "demo-input")))]
{
    fb::draw_home(DISP_BASE, DISP_WIDTH, DISP_HEIGHT, DISP_STRIDE);
    println!("home screen drawn");
}