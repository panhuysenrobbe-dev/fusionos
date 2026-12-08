pub extern "C" fn fusionos_width() -> u32 {
    WIDTH.load(Ordering::Relaxed)
}

pub extern "C" fn fusionos_height() -> u32 {
    HEIGHT.load(Ordering::Relaxed)
}