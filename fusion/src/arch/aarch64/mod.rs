//! AArch64 architecture backend skeleton.
//!
//! P0 defines interfaces only. P1 supplies reset/boot plumbing, P2 installs
//! exception vectors, P3 implements paging, and P5 enables task contexts and
//! SVC dispatch.

pub mod dtb;
pub mod framebuffer;
pub mod interrupts;
pub mod memory;
pub mod paging;
pub mod serial;
pub mod syscall;
pub mod task;

pub use interrupts::{
    acknowledge_irq, enable_interrupts, hlt, init_irq_controller, restore_interrupts,
    save_and_disable_interrupts, unmask_irq, InterruptState,
};
pub use paging::{current_address_space, switch_address_space};
pub use task::{
    initial_kernel_context, initial_user_context, new_user_task_entry_state,
    prepare_kernel_task, prepare_user_task, switch_context,
};
