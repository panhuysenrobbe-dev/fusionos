//! x86_64 architecture backend.
//!
//! Portable code uses the operations re-exported by `arch`: opaque
//! address-space handles, saved task contexts, interrupt-state tokens, and
//! generic IRQ-controller operations. Register and instruction details stay in
//! this module tree.

pub mod apic;
pub mod gdt;
pub mod interrupts;
pub mod io;
pub mod paging;
pub mod pic;
pub mod syscall;
pub mod task;

pub(crate) use crate::memory::frame_allocator;
pub(crate) use crate::memory::phys_to_virt;

pub use task::{
    initial_kernel_context, initial_user_context, new_user_task_entry_state,
    prepare_kernel_task, prepare_user_task, switch_context,
};

/// Saved local-interrupt state returned by `save_and_disable_interrupts`.
pub type InterruptState = u64;

/// Halt the CPU until the next interrupt.
pub fn hlt() {
    // SAFETY: hlt only waits for the next interrupt and has no memory or
    // stack effects beyond the architectural halt itself.
    unsafe { core::arch::asm!("hlt", options(nomem, nostack, preserves_flags)) };
}

/// Enable maskable interrupts. The crate root calls this exactly once, after
/// the IDT, handlers, PIC/APIC configuration, and EOI paths are all ready.
pub fn enable_interrupts() {
    // SAFETY: the caller upholds the boot-order contract described above.
    unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
}

/// Save RFLAGS and disable local maskable interrupts atomically with respect
/// to the following critical section.
pub fn save_and_disable_interrupts() -> InterruptState {
    let rflags: u64;
    // SAFETY: pushfq/pop read only flags; cli is the point of the exercise.
    unsafe {
        core::arch::asm!(
            "pushfq",
            "pop {}",
            "cli",
            out(reg) rflags,
            options(nomem, preserves_flags)
        );
    }
    rflags
}

/// Restore interrupt state returned by `save_and_disable_interrupts`.
///
/// # Safety
/// The state must come from the same logical CPU and be restored in nested
/// critical-section order. Restoring arbitrary RFLAGS would corrupt CPU state.
pub unsafe fn restore_interrupts(rflags: InterruptState) {
    // SAFETY: the caller supplies a previously saved RFLAGS value.
    unsafe {
        core::arch::asm!(
            "push {}",
            "popfq",
            in(reg) rflags,
            options(nomem)
        );
    }
}

/// Return the opaque handle of the active address space.
pub fn current_address_space() -> u64 {
    paging::read_cr3().as_u64()
}

/// Switch to an address-space handle returned by the paging backend.
///
/// # Safety
/// The target hierarchy must keep the currently executing kernel code, stack,
/// and scheduler data mapped. The caller must exclude interrupt entry until
/// the corresponding task-context switch is complete.
pub unsafe fn switch_address_space(space: u64) {
    // SAFETY: the caller upholds the address-space contract above.
    unsafe { paging::write_cr3(space) };
}

/// Initialize the legacy IRQ controller and return its diagnostic vector
/// range. Every line remains masked until its driver calls `unmask_irq`.
pub fn init_irq_controller() -> (u8, u8) {
    pic::init();
    (pic::PIC_OFFSET_MASTER, pic::PIC_OFFSET_SLAVE + 7)
}

/// Allow one initialized device's IRQ line through the legacy controller.
pub fn unmask_irq(irq: u8) {
    pic::clear_irq_mask(irq);
}

/// Acknowledge an IRQ through the currently active controller (PIC or APIC).
pub fn acknowledge_irq(irq: u8) {
    interrupts::irq_ack(irq);
}
