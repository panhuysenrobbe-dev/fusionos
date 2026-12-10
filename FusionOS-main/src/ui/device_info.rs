//! Live Device Info rows for the native Settings application.
//!
//! Values are formatted on demand rather than cached: available RAM changes as
//! applications start and stop. The ARM64 row describes the validated QEMU
//! build only; it deliberately makes no physical-phone support claim.

use alloc::format;

/// Number of rows exposed through `TOOL_DEVICE_INFO_LINE`.
pub const LINE_COUNT: u64 = 3;

/// Return one bounded, printable Device Info row.
///
/// `None` is an unused slot, matching the other model-driven app ABIs.
pub fn line(index: u64) -> Option<([u8; 64], usize)> {
    let text = match index {
        0 => format!("OS version: fusionOS {}", env!("CARGO_PKG_VERSION")),
        1 => alloc::string::String::from("ARM64 build: QEMU ready"),
        2 => {
            // A whole-MiB display is stable and readable; the underlying value
            // still comes directly from the live physical-frame allocator.
            let available_mib = crate::memory::free_frame_count() / 256;
            format!("Available RAM: {} MiB", available_mib)
        }
        _ => return None,
    };

    let mut out = [0u8; 64];
    let bytes = text.as_bytes();
    let len = bytes.len().min(out.len());
    for (dst, &src) in out[..len].iter_mut().zip(&bytes[..len]) {
        *dst = if (0x20..=0x7e).contains(&src) { src } else { b'?' };
    }
    Some((out, len))
}
