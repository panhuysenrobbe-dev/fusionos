//! Architecture-neutral task lifecycle state.
//!
//! A task owns its metadata, kernel stack, address-space handle, and an opaque
//! saved-context pointer. The selected architecture backend constructs and
//! switches saved contexts and supplies any per-task state required by its
//! user-entry and exception paths. No register-frame layout lives here.

/// Lifecycle states. Blocked covers sleep queues, I/O wait, and tasks whose
/// launch records are still being published before their first schedule.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskState {
    Ready,
    Running,
    Blocked,
    Dead,
}

/// Kernel tasks share the kernel address space and never enter user mode.
/// User tasks own a separate address space and use the architecture's syscall
/// and user-entry path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskKind {
    Kernel,
    User,
}

pub struct Task {
    pub id: u64,
    pub name: &'static str,
    pub state: TaskState,
    pub kind: TaskKind,
    /// Opaque saved-context pointer at the last switch-out. The boot task
    /// starts with 0: its slot is write-only until its first switch-out,
    /// because it is already running. Only the architecture backend
    /// interprets the pointed-to frame.
    pub saved_context: u64,
    /// Top of this task's kernel stack (16-aligned). The architecture backend
    /// installs any user-to-kernel stack-switch state before the task runs.
    pub kernel_stack_top: u64,
    /// Top of the USER stack (0 for kernel tasks). Exposed so tests can
    /// inspect a user task's memory through its own address space.
    pub user_stack_top: u64,
    /// Opaque handle for this task's address space. On x86_64 this is the
    /// physical root-table address. Kernel tasks share the boot handle; each
    /// user task receives a distinct handle. The scheduler switches only when
    /// the incoming handle differs from the active one.
    pub address_space: u64,
    /// Opaque per-task state consumed by the architecture's user-entry and
    /// exception paths. Zero for kernel tasks; user tasks receive a live
    /// backend allocation at spawn and retain it for their entire lifetime.
    pub entry_state: u64,
    /// Exit code recorded by SYS_EXIT (5.4); None while alive or when the
    /// task died without one (kernel task return, #PF kill). Write-once per
    /// death; a future wait-style syscall will read it — 5.4 only records.
    pub exit_code: Option<i64>,
    /// 6.7 fault containment: opted-in panic recovery. When this task
    /// panics, the panic handler kills the TASK and the kernel continues
    /// instead of halting. Opt-in (never for the boot task, daemons, or
    /// user tasks — those die via #PF/SYS_EXIT) because a task that
    /// panics while holding a lock leaves that lock poisoned forever;
    /// only tasks whose panic points hold no locks may set this.
    pub recoverable: bool,
    /// The owned kernel stack. None for the boot task (it keeps the boot.asm
    /// stack). Kept alive by the scheduler's task registry even after Death —
    /// reclamation needs refcounting and is a Part 6 candidate.
    #[allow(dead_code)]
    pub kernel_stack: Option<alloc::vec::Vec<u8>>,
}

impl Task {
    pub const fn boot() -> Self {
        Task {
            id: 0,
            name: "boot",
            state: TaskState::Running,
            kind: TaskKind::Kernel,
            saved_context: 0,
            kernel_stack_top: 0, // boot task keeps its initial architecture stack
            user_stack_top: 0,
            address_space: 0, // filled by scheduler::init from the architecture backend
            entry_state: 0, // kernel tasks use the architecture's shared entry state
            exit_code: None,
            recoverable: false, // a boot-task panic IS kernel corruption
            kernel_stack: None,
        }
    }
}
