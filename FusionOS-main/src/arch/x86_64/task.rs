//! x86_64 task contexts, entry trampolines, and GS-based entry state.
//!
//! Portable task lifecycle state lives in `crate::task`. This module owns the
//! register-frame layout and every instruction needed to park, resume, and
//! enter an x86_64 task. The scheduler sees only opaque saved-context pointers
//! and per-task entry-state handles.

use super::{gdt, io};

/// Saved context of a suspended task, sitting at the TOP of its kernel
/// stack. The saved stack pointer points at `rflags` (offset 0x00).
///
/// Layout (all offsets from the saved rsp):
#[repr(C)]
pub struct TaskContext {
    /// 0x00 — pushed last (`pushfq`), restored first (`popfq`). Riding the
    /// flags along gives each task its OWN interrupt-enable state: a task
    /// that yielded with IF=1 must not resume with IF=0 just because the
    /// switch happened to come from the timer IRQ path (IF=0 there).
    pub rflags: u64,
    /// 0x08
    pub r15: u64,
    /// 0x10
    pub r14: u64,
    /// 0x18
    pub r13: u64,
    /// 0x20
    pub r12: u64,
    /// 0x28 — for a never-before-run task this smuggles the entry `fn()`
    /// pointer to `kernel_task_entry` (rbx is callee-saved, so the value
    /// survives intact into the Rust body).
    pub rbx: u64,
    /// 0x30
    pub rbp: u64,
    /// 0x38 — popped by `ret` as the resume address.
    pub rip: u64,
}

// The switch itself. Hand-written assembly because the compiler must never
// inline, reorder, or "optimize" the stack-pointer swap, and because the
// register set must match TaskContext EXACTLY — a mismatch here doesn't
// crash at the switch site, it corrupts the *resumed* task minutes later.
//
// Signature (SysV): switch_context(old_rsp_slot: *mut u64 /* rdi */,
//                                  new_rsp: u64            /* rsi */)
core::arch::global_asm!(
    r#"
.global switch_context
switch_context:
    # Park the CURRENT task: save the SysV callee-saved set + rflags on its
    # stack, then record the resulting stack top through the out-pointer.
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    pushfq
    mov [rdi], rsp      # *old_rsp_slot = rsp — old task fully parked
    # Resume the NEW task: adopt its saved stack top and mirror the pops.
    mov rsp, rsi        # rsp = new_rsp
    popfq               # new task's own IF/TFL state first
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret                 # "returns" into the new task's saved rip

# First frame of every kernel task. Lives in asm because the entry pointer
# arrives in rbx (a value WE planted in the initial context): a Rust prologue
# would be free to clobber rbx before any Rust code could read it. Here we
# move it to the first-argument register immediately, fix the ABI stack
# alignment (entry rsp ≡ 8 mod 16; a call needs ≡ 0 before it), and hand over.
.global kernel_task_trampoline
kernel_task_trampoline:
    mov rdi, rbx        # arg0 = the entry fn pointer
    sub rsp, 8          # pre-call alignment: rsp ≡ 0 (mod 16) at the call
    call kernel_task_entry_rust
    # kernel_task_entry_rust is -> !; reaching here is a bug.
    ud2

# First frame of every USER task (Part 5.3). switch_context "returns" here
# with rbx = user entry VA and r12 = user stack top (both planted in the
# initial TaskContext by initial_user_context — callee-saved, so they
# survive the switch). We are still in ring 0 on the task's kernel stack;
# hand the two values to enter_user_mode via the argument registers.
.global user_task_trampoline
user_task_trampoline:
    mov rdi, rbx        # arg0: user entry RIP
    mov rsi, r12        # arg1: user stack top
    jmp enter_user_mode # -> ! — no call: nothing below needs a return address

# enter_user_mode(entry = rdi, user_stack_top = rsi) -> !
# iretq pops RIP, CS, RFLAGS, RSP, SS — so the pushes go in reverse order.
# The selector values MUST match gdt.rs (USER_DATA_SELECTOR = 0x2B,
# USER_CODE_SELECTOR = 0x33): asm cannot see Rust consts, and the coupling
# is covered by the 5.3 GDT self-test in main.rs.
#
# swapgs before the iretq (5.5.6): we arrive with the KERNEL-context GS
# invariant (GS_BASE = this task's scratch, KERNEL_GS_BASE = 0, set by
# prepare_user_task) and must leave with the USER-context invariant
# (GS_BASE = 0, KERNEL_GS_BASE = scratch) so the task's first SYSCALL finds
# its scratch after the entry swapgs. Unconditional: this path only ever
# runs for a FIRST ring-3 entry.
.global enter_user_mode
enter_user_mode:
    push 0x2b           # SS  = user data segment (RPL=3)
    push rsi            # RSP = user stack top
    push 0x202          # RFLAGS: IF=1 (bit 1 is the reserved-always-1 bit)
    push 0x33           # CS  = user code segment (RPL=3)
    push rdi            # RIP = entry
    swapgs              # kernel GS invariant -> user GS invariant
    iretq

# Timer IRQ stub (vector 0x20) — the preemption entry point. Naked asm
# because the Rust x86-interrupt ABI cannot give us the full register frame
# the scheduler needs.
#
# The frame discipline, in full: the CPU already pushed [rip][cs][rflags]
# (plus [rsp][ss] if we came from ring 3 later). We push the 15 GPRs on top
# and hand the resulting stack top to Rust. Rust returns the stack top to
# resume FROM — always the same pointer it got, because the actual task
# switch is delegated to switch_context INSIDE Rust (see scheduler.rs):
# control only flows back here when the ORIGINAL task is resumed again and
# its Rust handler invocation returns its own frame pointer. The interrupt
# frame never moves; it lives on the task's own stack for as long as the
# task is parked. That is the whole trick.
.global timer_tick_stub
timer_tick_stub:
    # swapgs FIRST (5.5.6), but only when arriving from ring 3: the frame's
    # CS is at [rsp+8] ([rip][cs][rflags][rsp][ss]); RPL=3 means the user GS
    # invariant was live (GS=0, KERNEL=scratch) and the kernel side of the
    # protocol starts with a swap. From ring 0 the kernel invariant is
    # already live — swapping THERE would be the double-swapgs bug (kernel
    # running on user GS; the classic #GP(selector 0) one syscall later).
    test byte ptr [rsp + 8], 3
    jz 1f
    swapgs
1:
    push rax
    push rcx
    push rdx
    push rbx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp        # arg0 = full frame pointer
    and rsp, -16        # SysV: rsp ≡ 0 (mod 16) before a call — an IRQ can
                        # land on ANY alignment, so force it
    call timer_tick_rust
    mov rsp, rax        # resume stack top (== rdi we passed, by contract)
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    pop rdx
    pop rcx
    pop rax
    # swapgs LAST, mirroring the entry condition exactly (this task's frame
    # never moves, so the CS test reads the same value as on entry — even
    # after a round trip through the scheduler, which maintained the
    # kernel-context invariant for us while we were parked).
    test byte ptr [rsp + 8], 3
    jz 2f
    swapgs
2:
    iretq               # restores rip/cs/rflags (+rsp/ss from ring 3)
"#
);

extern "C" {
    /// First frame of every spawned kernel task (see the asm comment).
    /// Referenced by address only — never called directly.
    pub fn kernel_task_trampoline();

    /// First frame of every spawned USER task: reads entry/stack-top from
    /// rbx/r12 and drops to ring 3 via iretq. Referenced by address only.
    pub fn user_task_trampoline();

    /// Naked timer IRQ stub (vector 0x20): the preemption entry point.
    /// Referenced by address only — installed into the IDT.
    pub fn timer_tick_stub();

    /// Switch from the running task to another. Saves the callee-saved set
    /// + rflags on the current stack, writes the resulting rsp to
    /// `*old_rsp_slot`, then adopts `new_rsp` and resumes there.
    ///
    /// Callers must guarantee `new_rsp` points at a valid TaskContext built
    /// either by this function (a previous switch-out) or by one of the
    /// initial-context constructors below.
    pub fn switch_context(old_rsp_slot: *mut u64, new_rsp: u64);
}

/// Per-task kernel scratch, reached GS-relative after swapgs (5.5.6).
///
/// The GS protocol, in one place:
///   * Kernel context running on behalf of task T:  IA32_GS_BASE = T's
///     scratch, IA32_KERNEL_GS_BASE = 0.
///   * User context (T executing in ring 3):        IA32_GS_BASE = 0,
///     IA32_KERNEL_GS_BASE = T's scratch.
/// swapgs exchanges the two MSRs, so EVERY ring-3 -> ring-0 entry path that
/// consumes GS (the syscall stub unconditionally; the timer stub when the
/// frame's CS says ring 3) executes swapgs FIRST, and every ring-0 -> ring-3
/// exit path executes swapgs LAST. The scheduler re-establishes the
/// kernel-context invariant on every pick through `prepare_*_task`, which
/// makes the protocol robust across tasks parked inside syscalls, tasks
/// parked by timer IRQs, and first entries.
///
/// The "wrong side of swapgs" bug class this prevents: a gs-relative access
/// with the user GS still loaded reads/writes address ~0 (instant #PF or,
/// worse, silent corruption of whatever is mapped there), and a double
/// swapgs leaves the kernel running on the user GS — the classic symptom is
/// a later #GP with selector 0 on the NEXT syscall, far from the cause.
#[repr(C)]
pub struct KernelScratch {
    /// [gs:0] — this task's kernel stack top, for the syscall stub's stack
    /// switch. Fixed at spawn; mirrors TSS.RSP0 (which the CPU uses for the
    /// interrupt path) but readable through GS.
    pub kernel_stack_top: u64,
    /// [gs:8] — the syscall stub's park slot for the user RSP during the
    /// stack switch. Replaces 5.3's single-CPU SYSCALL_SCRATCH static.
    pub user_rsp: u64,
}

/// GS scratch for kernel contexts (boot thread, kernel tasks). Its slots are
/// never read — kernel code outside the syscall stub is GS-agnostic — but
/// IA32_GS_BASE always holds its address so the kernel-side invariant
/// "GS_BASE is a valid kernel pointer" has no exceptions.
static mut KERNEL_SCRATCH: KernelScratch = KernelScratch { kernel_stack_top: 0, user_rsp: 0 };

/// Linear address of the kernel-context GS scratch (syscall initialization).
pub fn kernel_scratch_base() -> u64 {
    core::ptr::addr_of!(KERNEL_SCRATCH) as u64
}

/// Construct the initial saved frame for a kernel task.
///
/// # Safety
/// `kernel_stack_top` must be the 16-aligned top of a live, writable kernel
/// stack allocation with room for the saved frame and its alignment slack.
pub unsafe fn initial_kernel_context(kernel_stack_top: u64, entry: u64) -> u64 {
    // Frame top ≡ 8 (mod 16): after switch_context's 7 pops + ret the rsp
    // lands here, and the SysV ABI wants rsp % 16 == 8 at function entry.
    let frame_top = kernel_stack_top - 8;
    let ctx = (frame_top - core::mem::size_of::<TaskContext>() as u64) as *mut TaskContext;
    // SAFETY: the caller guarantees a live stack with sufficient space; ctx
    // is aligned to 8 because frame_top is.
    unsafe {
        ctx.write(TaskContext {
            rflags: 0x202, // IF=1: kernel tasks run with interrupts on
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            rbx: entry, // smuggled entry pointer — see the trampoline
            rbp: 0,
            rip: kernel_task_trampoline as u64,
        });
    }
    ctx as u64
}

/// Construct the initial saved frame for a user task.
///
/// # Safety
/// `kernel_stack_top` must satisfy the same stack contract as
/// `initial_kernel_context`; `entry` and `user_stack_top` must be valid in
/// the new task's address space before that task is made runnable.
pub unsafe fn initial_user_context(
    kernel_stack_top: u64,
    entry: u64,
    user_stack_top: u64,
) -> u64 {
    let frame_top = kernel_stack_top - 8; // ≡ 8 (mod 16) at trampoline entry
    let ctx = (frame_top - core::mem::size_of::<TaskContext>() as u64) as *mut TaskContext;
    // SAFETY: the caller guarantees a live stack with sufficient space; ctx
    // is aligned to 8 because frame_top is.
    unsafe {
        ctx.write(TaskContext {
            rflags: 0x202, // IF=1 (kernel half of the task runs interruptible)
            r15: 0,
            r14: 0,
            r13: 0,
            r12: user_stack_top, // trampoline arg1
            rbx: entry,          // trampoline arg0
            rbp: 0,
            rip: user_task_trampoline as u64,
        });
    }
    ctx as u64
}

/// Allocate the opaque per-task entry state used by the x86 syscall and
/// interrupt paths. The state is leaked for the same lifetime as its task.
pub fn new_user_task_entry_state(kernel_stack_top: u64) -> u64 {
    let scratch = alloc::boxed::Box::leak(alloc::boxed::Box::new(KernelScratch {
        kernel_stack_top,
        user_rsp: 0,
    }));
    scratch as *const KernelScratch as u64
}

/// Establish all x86-specific execution state before a user task runs.
/// Called with local interrupts disabled under the scheduler lock.
pub fn prepare_user_task(
    kernel_stack_top: u64,
    user_stack_top: u64,
    user_stack_pages: u64,
    entry_state: u64,
) {
    // Before a user task runs in ring 3, TSS.RSP0 MUST point at that task's
    // own kernel stack — the CPU loads RSP0 on every user->kernel entry.
    debug_assert!(kernel_stack_top != 0, "user task without a kernel stack");
    gdt::set_rsp0(kernel_stack_top);
    debug_assert_eq!(gdt::rsp0(), kernel_stack_top);

    // Kernel-context GS invariant for the picked task: GS_BASE = its scratch,
    // KERNEL_GS_BASE = 0. No entry path can observe the pair half-updated
    // because the scheduler calls here with interrupts disabled.
    let gs = entry_state;
    debug_assert!(gs != 0, "user task without a GS scratch");
    // SAFETY: both MSRs exist on x86_64; the value is the task's live, leaked
    // KernelScratch allocated by new_user_task_entry_state.
    unsafe {
        io::wrmsr(io::IA32_GS_BASE, gs);
        io::wrmsr(io::IA32_KERNEL_GS_BASE, 0);
    }

    // The interrupt path consults TSS.RSP0; the syscall stub consults
    // scratch.kernel_stack_top. Both must mirror the portable task's stack
    // top. user_rsp, when non-zero, must lie inside this task's user stack.
    // SAFETY: gs is the task's live, leaked KernelScratch; access is read-only.
    let scratch = unsafe { &*(gs as *const KernelScratch) };
    debug_assert_eq!(
        scratch.kernel_stack_top, kernel_stack_top,
        "scratch.kernel_stack_top / TSS.RSP0 divergence"
    );
    debug_assert!(
        scratch.user_rsp == 0
            || (scratch.user_rsp <= user_stack_top
                && scratch.user_rsp
                    > user_stack_top - user_stack_pages * crate::memory::frame_allocator::FRAME_SIZE as u64),
        "park slot outside the user stack"
    );
}

/// Establish the shared x86 kernel-entry state before a kernel task runs.
pub fn prepare_kernel_task() {
    // Kernel contexts share the boot scratch: never read, but "GS_BASE is a
    // valid kernel pointer" stays exceptionless.
    // SAFETY: the MSR exists and the static scratch lives forever.
    unsafe { io::wrmsr(io::IA32_GS_BASE, kernel_scratch_base()) };
}
