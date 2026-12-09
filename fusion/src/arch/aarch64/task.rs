//! AAPCS64 task contexts and early cooperative scheduler tests.
//!
//! Kernel context frames preserve x19..x28, x29/frame pointer, x30/link
//! register, and SP. P3 Commit 2 adds an initial EL0 exception frame and a real
//! SVC-yield round trip. There is still no timer, preemption, SMP support, or
//! portable production scheduler.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::memory;
use super::paging::{self, UserPagePermissions};
use super::syscall::SvcFrame;
use crate::frame_allocator::FRAME_SIZE;

/// Bytes reserved by `aarch64_switch_context` for twelve registers and padding.
const KERNEL_CONTEXT_SIZE: u64 = 112;
/// Bytes reserved by `SAVE_EXCEPTION_FRAME` in vectors.s.
const EXCEPTION_FRAME_SIZE: u64 = 304;
const TEST_STACK_SIZE: usize = 16 * 1024;
const TEST_TASK_COUNT: usize = 2;
const TEST_INCREMENTS_PER_TASK: u64 = 8;

const USER_CODE_VIRTUAL: u64 = 0x4000;
const USER_STACK_VIRTUAL: u64 = 0x8000;
const USER_RETURN_MARKER: u64 = 0x5a5a;
/// EL0t with D/A/I/F masked; production interrupt policy remains later work.
const INITIAL_USER_SPSR: u64 = 0x3c0;

static COUNTERS: [AtomicU64; TEST_TASK_COUNT] = [AtomicU64::new(0), AtomicU64::new(0)];
static STACK_POINTERS: [AtomicU64; TEST_TASK_COUNT] = [AtomicU64::new(0), AtomicU64::new(0)];
static FINISHED: AtomicBool = AtomicBool::new(false);

static mut BOOT_CONTEXT: u64 = 0;
static mut TASK_CONTEXTS: [u64; TEST_TASK_COUNT] = [0; TEST_TASK_COUNT];
static mut TASK_STACKS: [[u8; TEST_STACK_SIZE]; TEST_TASK_COUNT] =
    [[0; TEST_STACK_SIZE]; TEST_TASK_COUNT];

static SVC_CALL_COUNT: AtomicU64 = AtomicU64::new(0);
static SVC_NEXT_TASK_RUNS: AtomicU64 = AtomicU64::new(0);
static SVC_NEXT_TASK_SP: AtomicU64 = AtomicU64::new(0);
static SVC_USER_SP: AtomicU64 = AtomicU64::new(0);
static SVC_RETURN_MARKER: AtomicU64 = AtomicU64::new(0);
static SVC_ARGUMENTS_VERIFIED: AtomicBool = AtomicBool::new(false);
static SVC_FINISHED: AtomicBool = AtomicBool::new(false);

static mut SVC_BOOT_CONTEXT: u64 = 0;
static mut SVC_TASK_CONTEXTS: [u64; TEST_TASK_COUNT] = [0; TEST_TASK_COUNT];
static mut SVC_KERNEL_STACKS: [[u8; TEST_STACK_SIZE]; TEST_TASK_COUNT] =
    [[0; TEST_STACK_SIZE]; TEST_TASK_COUNT];

extern "C" {
    fn aarch64_switch_context(old_context_slot: *mut u64, new_context: u64);
    fn aarch64_enter_user();
    static aarch64_user_yield_test_start: u8;
    static aarch64_user_yield_test_end: u8;
}

/// Observable proof returned after the boot context resumes.
pub struct ContextSwitchSummary {
    pub task_zero_count: u64,
    pub task_one_count: u64,
    pub task_zero_sp: u64,
    pub task_one_sp: u64,
}

/// Observable proof of two SVC entries and the intervening task switches.
pub struct SvcYieldSummary {
    pub syscall_count: u64,
    pub next_task_runs: u64,
    pub next_task_sp: u64,
    pub user_sp: u64,
    pub return_marker: u64,
    pub arguments_verified: bool,
    pub user_code_virtual: u64,
    pub user_stack_virtual: u64,
}

/// Construct the initial saved frame for a kernel task.
///
/// The returned pointer is the incoming SP expected by the assembly. Restoring
/// the frame pops 112 bytes and returns through x30 to `entry`, leaving SP back
/// at the supplied 16-byte-aligned stack top.
///
/// # Safety
/// The caller must supply a live, writable kernel stack with room below
/// `kernel_stack_top` for the saved frame. `entry` must be a divergent task
/// entry or another address valid as an initial link register.
pub unsafe fn initial_kernel_context(kernel_stack_top: u64, entry: u64) -> u64 {
    assert_eq!(kernel_stack_top & 0xf, 0, "AAPCS64 stack top is not aligned");
    let context = kernel_stack_top - KERNEL_CONTEXT_SIZE;
    // SAFETY: the caller provides the complete, suitably aligned frame extent.
    // Volatile scalar stores keep this early initialization independent of
    // FP/SIMD: the compiler may otherwise lower a byte memset to vector stores,
    // which trap while CPACR_EL1 leaves FP/SIMD disabled. Slots 0..10 clear
    // x19..x29, slots 12..13 clear padding, and slot 11 is x30 at offset 88.
    unsafe {
        let slots = context as *mut u64;
        for index in 0..(KERNEL_CONTEXT_SIZE / 8) as usize {
            core::ptr::write_volatile(slots.add(index), 0);
        }
        core::ptr::write_volatile(slots.add(11), entry);
    }
    context
}

/// Construct an initial cooperative context that enters EL0 through `eret`.
///
/// The kernel stack contains a 304-byte user exception frame immediately below
/// the ordinary 112-byte cooperative context. The initial context restores x19
/// with the exception-frame address and returns to `aarch64_enter_user`, which
/// installs the frame and performs the first privilege drop.
///
/// # Safety
/// The caller must supply a live, writable kernel stack with room for both
/// frames. `entry` and `user_stack_top` must name valid EL0 mappings that remain
/// alive while the task can run.
pub unsafe fn initial_user_context(
    kernel_stack_top: u64,
    entry: u64,
    user_stack_top: u64,
) -> u64 {
    assert_eq!(kernel_stack_top & 0xf, 0);
    assert_eq!(user_stack_top & 0xf, 0);
    let exception = kernel_stack_top - KERNEL_CONTEXT_SIZE - EXCEPTION_FRAME_SIZE;
    // SAFETY: the caller reserves the complete exception frame. Scalar volatile
    // stores avoid implicit FP/SIMD memset instructions during early boot.
    unsafe {
        let slots = exception as *mut u64;
        for index in 0..(EXCEPTION_FRAME_SIZE / 8) as usize {
            core::ptr::write_volatile(slots.add(index), 0);
        }
        // SvcFrame slots: x0..x30 = 0..30, SP_EL0 = 31, ELR = 32, SPSR = 33.
        core::ptr::write_volatile(slots.add(31), user_stack_top);
        core::ptr::write_volatile(slots.add(32), entry);
        core::ptr::write_volatile(slots.add(33), INITIAL_USER_SPSR);
    }

    // SAFETY: the remaining stack top is valid for the cooperative frame.
    let context = unsafe { initial_kernel_context(kernel_stack_top, aarch64_enter_user as *const () as u64) };
    // x19 carries the exception-frame pointer into the initial entry trampoline.
    unsafe { core::ptr::write_volatile(context as *mut u64, exception) };
    context
}

/// Switch saved task contexts using the exact AAPCS64 callee-saved contract.
///
/// # Safety
/// `old_context_slot` must be writable and exclusively owned by the outgoing
/// task. `new_context` must be a live frame produced by this same assembly ABI,
/// and no other CPU may resume that frame concurrently.
pub unsafe fn switch_context(old_context_slot: *mut u64, new_context: u64) {
    unsafe { aarch64_switch_context(old_context_slot, new_context) };
}

/// Run two cooperative tasks on separate stacks and return to the boot context.
/// Each task has an infinite increment/yield loop; task zero leaves that loop
/// only by switching back to boot after both counters reach the test target.
pub fn test_context_switching() -> ContextSwitchSummary {
    for counter in &COUNTERS {
        counter.store(0, Ordering::SeqCst);
    }
    for stack_pointer in &STACK_POINTERS {
        stack_pointer.store(0, Ordering::SeqCst);
    }
    FINISHED.store(false, Ordering::SeqCst);

    let stacks = core::ptr::addr_of_mut!(TASK_STACKS) as *mut u8;
    let mut stack_bases = [0u64; TEST_TASK_COUNT];
    let mut stack_tops = [0u64; TEST_TASK_COUNT];
    for index in 0..TEST_TASK_COUNT {
        // SAFETY: each task receives a disjoint half of TASK_STACKS. The boot
        // CPU initializes these frames before either task can execute.
        let base = unsafe { stacks.add(index * TEST_STACK_SIZE) } as u64;
        let top = (base + TEST_STACK_SIZE as u64) & !0xf;
        let entry = if index == 0 {
            task_zero_entry as *const () as u64
        } else {
            task_one_entry as *const () as u64
        };
        // SAFETY: the stack remains statically allocated and the entry is a
        // divergent extern-C task function with no argument requirements.
        let context = unsafe { initial_kernel_context(top, entry) };
        unsafe {
            let slot = (core::ptr::addr_of_mut!(TASK_CONTEXTS) as *mut u64).add(index);
            core::ptr::write_volatile(slot, context);
        }
        stack_bases[index] = base;
        stack_tops[index] = top;
    }

    // This returns only when task zero switches back to the saved boot context.
    unsafe {
        switch_context(
            core::ptr::addr_of_mut!(BOOT_CONTEXT),
            core::ptr::read_volatile(core::ptr::addr_of!(TASK_CONTEXTS) as *const u64),
        );
    }

    assert!(FINISHED.load(Ordering::SeqCst), "context test did not return to boot");
    let summary = ContextSwitchSummary {
        task_zero_count: COUNTERS[0].load(Ordering::SeqCst),
        task_one_count: COUNTERS[1].load(Ordering::SeqCst),
        task_zero_sp: STACK_POINTERS[0].load(Ordering::SeqCst),
        task_one_sp: STACK_POINTERS[1].load(Ordering::SeqCst),
    };
    assert_eq!(summary.task_zero_count, TEST_INCREMENTS_PER_TASK);
    assert_eq!(summary.task_one_count, TEST_INCREMENTS_PER_TASK);
    assert_ne!(summary.task_zero_sp, summary.task_one_sp);
    for (index, sp) in [summary.task_zero_sp, summary.task_one_sp].into_iter().enumerate() {
        assert!(
            sp >= stack_bases[index] && sp < stack_tops[index],
            "task {} executed outside its assigned stack: {:#x}",
            index,
            sp
        );
    }
    summary
}

/// Map and run the two-task EL0 SVC-yield proof, then resume the boot context.
pub fn test_svc_yield() -> SvcYieldSummary {
    SVC_CALL_COUNT.store(0, Ordering::SeqCst);
    SVC_NEXT_TASK_RUNS.store(0, Ordering::SeqCst);
    SVC_NEXT_TASK_SP.store(0, Ordering::SeqCst);
    SVC_USER_SP.store(0, Ordering::SeqCst);
    SVC_RETURN_MARKER.store(0, Ordering::SeqCst);
    SVC_ARGUMENTS_VERIFIED.store(false, Ordering::SeqCst);
    SVC_FINISHED.store(false, Ordering::SeqCst);

    let code_start = paging::virt_to_phys(core::ptr::addr_of!(aarch64_user_yield_test_start) as u64);
    let code_end = paging::virt_to_phys(core::ptr::addr_of!(aarch64_user_yield_test_end) as u64);
    assert_eq!(code_start & 0xfff, 0, "ARM64 user test code is not page aligned");
    assert!(code_end > code_start && code_end - code_start <= 4096);
    paging::map_user_page(
        USER_CODE_VIRTUAL,
        code_start,
        UserPagePermissions::ReadOnlyExecutable,
    );

    // The proof owns this frame permanently; no deallocation can invalidate the
    // user stack while the suspended task contexts still refer to it.
    let user_stack = memory::allocate_frame().expect("no frame for ARM64 EL0 stack");
    let user_stack_physical = user_stack.start_address() as u64;
    paging::map_user_page(
        USER_STACK_VIRTUAL,
        user_stack_physical,
        UserPagePermissions::ReadWrite,
    );

    let stacks = core::ptr::addr_of_mut!(SVC_KERNEL_STACKS) as *mut u8;
    let mut next_stack_base = 0u64;
    let mut next_stack_top = 0u64;
    for index in 0..TEST_TASK_COUNT {
        // SAFETY: each cooperative task owns a disjoint static kernel stack.
        let base = unsafe { stacks.add(index * TEST_STACK_SIZE) } as u64;
        let top = (base + TEST_STACK_SIZE as u64) & !0xf;
        let context = if index == 0 {
            // SAFETY: the code and stack aliases were mapped above and the
            // static kernel stack has room for both initial frame types.
            unsafe {
                initial_user_context(
                    top,
                    USER_CODE_VIRTUAL,
                    USER_STACK_VIRTUAL + FRAME_SIZE as u64,
                )
            }
        } else {
            next_stack_base = base;
            next_stack_top = top;
            // SAFETY: task one begins as an ordinary divergent kernel context.
            unsafe { initial_kernel_context(top, svc_next_task_entry as *const () as u64) }
        };
        unsafe {
            let slot = (core::ptr::addr_of_mut!(SVC_TASK_CONTEXTS) as *mut u64).add(index);
            core::ptr::write_volatile(slot, context);
        }
    }

    super::syscall::init();
    // Boot resumes here only after the second SVC has yielded through task one.
    unsafe {
        switch_context(
            core::ptr::addr_of_mut!(SVC_BOOT_CONTEXT),
            core::ptr::read_volatile(core::ptr::addr_of!(SVC_TASK_CONTEXTS) as *const u64),
        );
    }

    assert!(SVC_FINISHED.load(Ordering::SeqCst), "SVC test did not return to boot");
    let summary = SvcYieldSummary {
        syscall_count: SVC_CALL_COUNT.load(Ordering::SeqCst),
        next_task_runs: SVC_NEXT_TASK_RUNS.load(Ordering::SeqCst),
        next_task_sp: SVC_NEXT_TASK_SP.load(Ordering::SeqCst),
        user_sp: SVC_USER_SP.load(Ordering::SeqCst),
        return_marker: SVC_RETURN_MARKER.load(Ordering::SeqCst),
        arguments_verified: SVC_ARGUMENTS_VERIFIED.load(Ordering::SeqCst),
        user_code_virtual: USER_CODE_VIRTUAL,
        user_stack_virtual: USER_STACK_VIRTUAL,
    };
    assert_eq!(summary.syscall_count, 2);
    assert_eq!(summary.next_task_runs, 2);
    assert!(summary.arguments_verified);
    assert_eq!(summary.return_marker, USER_RETURN_MARKER);
    assert_eq!(summary.user_sp, USER_STACK_VIRTUAL + FRAME_SIZE as u64);
    assert!(summary.next_task_sp >= next_stack_base && summary.next_task_sp < next_stack_top);
    summary
}

/// Handle the yield half of syscall zero from the saved lower-EL frame.
pub(crate) fn yield_from_svc(frame: &mut SvcFrame) {
    assert_eq!(frame.spsr_el1 & 0xf, 0, "SVC did not originate at EL0t");
    assert!((USER_CODE_VIRTUAL..USER_CODE_VIRTUAL + 4096).contains(&frame.elr_el1));
    SVC_USER_SP.store(frame.sp_el0, Ordering::SeqCst);

    let call = SVC_CALL_COUNT.fetch_add(1, Ordering::SeqCst);
    match call {
        0 => {
            let expected = [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17];
            assert_eq!(&frame.x[..8], &expected, "SVC x0..x7 were not preserved");
            assert_eq!(frame.x[9], 0, "unexpected first-SVC return marker");
            SVC_ARGUMENTS_VERIFIED.store(true, Ordering::SeqCst);
        }
        1 => {
            assert_eq!(frame.x[9], USER_RETURN_MARKER, "EL0 did not resume after SVC");
            SVC_RETURN_MARKER.store(frame.x[9], Ordering::SeqCst);
        }
        _ => panic!("unexpected extra ARM64 SVC in yield test"),
    }

    let contexts = core::ptr::addr_of_mut!(SVC_TASK_CONTEXTS) as *mut u64;
    // SAFETY: SVCs arrive only from suspended task zero; task one is the next
    // cooperative context and cannot be running concurrently on this one CPU.
    unsafe {
        let next = core::ptr::read_volatile(contexts.add(1));
        switch_context(contexts.add(0), next);
    }
}

extern "C" fn svc_next_task_entry() -> ! {
    SVC_NEXT_TASK_SP.store(current_sp(), Ordering::SeqCst);
    loop {
        let run = SVC_NEXT_TASK_RUNS.fetch_add(1, Ordering::SeqCst) + 1;
        let calls = SVC_CALL_COUNT.load(Ordering::SeqCst);
        assert_eq!(calls, run, "SVC/yield rotation lost a task switch");

        let contexts = core::ptr::addr_of_mut!(SVC_TASK_CONTEXTS) as *mut u64;
        if run == 2 {
            SVC_FINISHED.store(true, Ordering::SeqCst);
            // SAFETY: the second yield has proven the EL0 round trip; return to
            // the boot context saved by test_svc_yield.
            unsafe {
                switch_context(
                    contexts.add(1),
                    core::ptr::read_volatile(core::ptr::addr_of!(SVC_BOOT_CONTEXT)),
                );
            }
        }

        // SAFETY: task zero is suspended in its SVC frame and owns a live kernel
        // stack. Switching back lets the first SVC return through ERET.
        unsafe {
            let user = core::ptr::read_volatile(contexts.add(0));
            switch_context(contexts.add(1), user);
        }
    }
}

extern "C" fn task_zero_entry() -> ! {
    task_main(0)
}

extern "C" fn task_one_entry() -> ! {
    task_main(1)
}

fn task_main(index: usize) -> ! {
    STACK_POINTERS[index].store(current_sp(), Ordering::SeqCst);
    loop {
        if index == 0
            && COUNTERS[0].load(Ordering::SeqCst) >= TEST_INCREMENTS_PER_TASK
            && COUNTERS[1].load(Ordering::SeqCst) >= TEST_INCREMENTS_PER_TASK
        {
            FINISHED.store(true, Ordering::SeqCst);
            switch_from_task_to_boot(index);
        }
        COUNTERS[index].fetch_add(1, Ordering::SeqCst);
        switch_between_tasks(index);
    }
}

fn switch_between_tasks(current: usize) {
    let next = current ^ 1;
    let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS) as *mut u64;
    // SAFETY: this cooperative test has one CPU and exactly two valid contexts.
    // The current task owns its outgoing slot; the incoming task is suspended.
    unsafe {
        let incoming = core::ptr::read_volatile(contexts.add(next));
        switch_context(contexts.add(current), incoming);
    }
}

fn switch_from_task_to_boot(current: usize) {
    let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS) as *mut u64;
    // SAFETY: BOOT_CONTEXT was saved by the initial boot-to-task switch and is
    // not resumed anywhere else. Returning here completes the stack round trip.
    unsafe {
        switch_context(
            contexts.add(current),
            core::ptr::read_volatile(core::ptr::addr_of!(BOOT_CONTEXT)),
        );
    }
}

fn current_sp() -> u64 {
    let sp: u64;
    // SAFETY: reading SP has no side effects and records the active task stack.
    unsafe { core::arch::asm!("mov {sp}, sp", sp = out(reg) sp, options(nomem, nostack)) };
    sp
}

/// Allocate opaque per-task user-entry state for the production scheduler.
pub fn new_user_task_entry_state(_kernel_stack_top: u64) -> u64 {
    todo!("production scheduler: allocate AArch64 per-task EL0/EL1 entry state")
}

/// Establish execution state before selecting a production user task.
pub fn prepare_user_task(
    _kernel_stack_top: u64,
    _user_stack_top: u64,
    _user_stack_pages: u64,
    _entry_state: u64,
) {
    todo!("production scheduler: install AArch64 per-task kernel-stack and entry state")
}

/// Establish execution state before selecting a production kernel task.
pub fn prepare_kernel_task() {
    todo!("production scheduler: install the shared AArch64 kernel-entry state")
}
