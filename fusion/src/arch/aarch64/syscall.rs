//! AArch64 `svc #0` syscall entry for the early cooperative scheduler.
//!
//! P3 Commit 2 deliberately implements only `SYS_YIELD` (number zero). The
//! lower-EL vector owns privilege transitions and stack layout; this module
//! validates the saved number, writes the x0 result, and asks the cooperative
//! task backend to switch to the next task. Unknown calls return `-ENOSYS`.

use core::sync::atomic::{AtomicBool, Ordering};

/// Yield the current task to the next cooperative task.
pub const SYS_YIELD: u64 = 0;
const ENOSYS: i64 = 38;

/// General and exception registers saved by the AArch64 SVC entry path.
///
/// This is the exact 272-byte prefix of `interrupts::ExceptionFrame`. The entry
/// stub owns construction and restoration; Rust may change saved general
/// registers but cannot manufacture an arbitrary frame and resume it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct SvcFrame {
    /// Saved `x0..x30`; arguments use `x0..x7`, the number uses `x8`, and the
    /// result returns in `x0` under the fusionOS AArch64 syscall ABI.
    pub x: [u64; 31],
    /// Saved user stack pointer.
    pub sp_el0: u64,
    /// Saved return address supplied by ELR_EL1.
    pub elr_el1: u64,
    /// Saved processor state supplied by SPSR_EL1.
    pub spsr_el1: u64,
}

const _: () = assert!(core::mem::size_of::<SvcFrame>() == 272);

/// Operations required from the AArch64 syscall-entry backend.
pub trait SyscallBackend {
    /// Arm SVC entry after vectors and the cooperative test tasks are ready.
    fn init();

    /// Handle one `svc #0` exception using its saved register frame.
    ///
    /// # Safety
    /// The frame must be the live, correctly saved frame supplied by the
    /// lower-EL synchronous exception entry path. The architecture backend
    /// retains ownership of stack switching and the eventual `eret`.
    unsafe fn svc_entry(frame: &mut SvcFrame);
}

/// Selected AArch64 syscall backend.
pub struct Aarch64Syscalls;

static ARMED: AtomicBool = AtomicBool::new(false);

impl SyscallBackend for Aarch64Syscalls {
    fn init() {
        ARMED.store(true, Ordering::Release);
    }

    unsafe fn svc_entry(frame: &mut SvcFrame) {
        assert!(ARMED.load(Ordering::Acquire), "ARM64 SVC arrived before syscall init");
        match frame.x[8] {
            SYS_YIELD => {
                // Validate and consume the incoming arguments before publishing
                // a result. The same saved frame is restored when this task is
                // selected again; x0 then becomes the EL0 return value.
                super::task::yield_from_svc(frame);
                frame.x[0] = 0;
            }
            _ => frame.x[0] = (-ENOSYS) as u64,
        }
    }
}

/// Arm the minimal SVC dispatcher on the boot CPU.
pub fn init() {
    Aarch64Syscalls::init();
}

/// Enter the Rust-side SVC boundary from the lower-EL vector stub.
///
/// # Safety
/// The caller must uphold `SyscallBackend::svc_entry`'s frame contract.
pub unsafe fn svc_entry(frame: &mut SvcFrame) {
    // SAFETY: the caller supplies the live frame required by the backend.
    unsafe { Aarch64Syscalls::svc_entry(frame) };
}
