//! Architecture selection and the small ISA-facing kernel interface.
//!
//! Portable kernel code depends on operations exposed here, not on x86 or
//! AArch64 register names. Each target has exactly one selected backend.

#[cfg(target_arch = "aarch64")]
pub mod aarch64;
#[cfg(target_arch = "x86_64")]
pub mod x86_64;

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("fusionOS supports only x86_64 and aarch64 targets");

#[cfg(target_arch = "x86_64")]
pub use x86_64::{
    acknowledge_irq, current_address_space, enable_interrupts, hlt, initial_kernel_context,
    initial_user_context, init_irq_controller, new_user_task_entry_state, prepare_kernel_task,
    prepare_user_task, restore_interrupts, save_and_disable_interrupts, switch_address_space,
    switch_context, unmask_irq, InterruptState,
};

#[cfg(target_arch = "aarch64")]
pub use aarch64::{
    acknowledge_irq, current_address_space, enable_interrupts, hlt, initial_kernel_context,
    initial_user_context, init_irq_controller, new_user_task_entry_state, prepare_kernel_task,
    prepare_user_task, restore_interrupts, save_and_disable_interrupts, switch_address_space,
    switch_context, unmask_irq, InterruptState,
};
