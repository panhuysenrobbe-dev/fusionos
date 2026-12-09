//! FusionOS wasm32 web backend, sibling of src/arch/riscv64/main.rs.
//! The shell composes the UI into a 1080x2340 ARGB8888 buffer owned here
//! (stride 4320 bytes). Pixel bytes are B,G,R,A; the JS host converts them to
//! RGBA. No MMIO.
//!
//! ## Persistence (`os_save` / `os_load`)
//!
//! One fixed 64 KiB static buffer, no allocation, no panics. Layout:
//!
//! 