//! The scheduler: a FIFO run queue of tasks, round-robin.
//!
//! 5.1 wires cooperative switching (`yield_now`). 5.2 bolts preemption onto
//! the SAME mechanism: the timer IRQ stub saves the full register frame on
//! the interrupted task's stack, calls the Rust tick handler, and the tick
//! handler calls the very same `switch_context` from an ordinary function
//! boundary. The interrupted task's "resume point" is then *inside the tick
//! handler* — its saved context returns just after the context-switch call,
//! with the full architecture interrupt frame underneath on its own stack.
//! Resuming that task walks back out of the tick handler and restores the
//! interrupt frame exactly where it was interrupted. Both frames live on the
//! task's own stack, so nothing needs to be copied or reconstructed.
//!
//! Locking: one `IrqSpinLock` guards the whole scheduler state. The lock is
//! always released BEFORE `switch_context` runs — never switch stacks while
//! holding a lock another CPU/IRQ context might need. (Single-CPU today,
//! but the discipline is free and SMP-shaped.)

use crate::arch;
use crate::memory::frame_allocator::FRAME_SIZE;
use crate::arch::x86_64::paging::{Mapper, PageFlags, PhysAddr, VirtAddr};
use crate::println;
use crate::spinlock::IrqSpinLock;
use crate::task::{Task, TaskKind, TaskState};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Kernel stack size for both kernel and user tasks. Native ring-3 apps enter
/// the same syscall/rendering stack as the kernel, with an interrupt frame and
/// bounded text records below their Rust call chain. 32 KiB keeps that complete
/// chain inside its owned allocation; 16 KiB could overwrite the heap block
/// immediately below the stack during the desktop Notes render workload. Every
/// stack page remains NX by heap construction.
const KERNEL_STACK_SIZE: usize = 32 * 1024;

/// Time slice in timer ticks: 5 × 10 ms = 50 ms at 100 Hz. Long enough that
/// a task does visible work per slice (a slice is ~10^8 cycles; a switch is
/// ~10^2), short enough that two hogs interleave many times inside the
/// 200 ms preemption test. The exact value is a latency/throughput knob,
/// not a correctness condition.
const TIME_SLICE_TICKS: u64 = 5;

struct Scheduler {
    /// Every task ever spawned, in spawn order. Tasks are heap-allocated and
    /// deliberately leaked ('static): a Dead task's stack must stay mapped as
    /// long as any switch could still reference it.
    tasks: Vec<&'static mut Task>,
    /// FIFO of task ids eligible to run. The running task is NOT in the
    /// queue; it re-enters at the back when it yields or is preempted.
    run_queue: VecDeque<u64>,
    /// Id of the currently Running task.
    current: u64,
    next_id: u64,
    /// Ticks left in the running task's time slice. Only the RUNNING task
    /// consumes ticks, so one counter suffices — no per-task bookkeeping.
    slice_remaining: u64,
}

impl Scheduler {
    const fn new() -> Self {
        Scheduler {
            tasks: Vec::new(),
            run_queue: VecDeque::new(),
            current: 0,
            next_id: 1,
            slice_remaining: TIME_SLICE_TICKS,
        }
    }

    fn index_of(&self, id: u64) -> usize {
        self.tasks
            .iter()
            .position(|t| t.id == id)
            .expect("task id not in registry")
    }
}

static SCHEDULER: IrqSpinLock<Scheduler> = IrqSpinLock::new(Scheduler::new());

/// Register the boot thread as task 0. Called once, right after the heap
/// exists. From here on the boot thread is schedulable like any other task
/// (it just keeps its boot.asm stack).
pub fn init() {
    let mut sched = SCHEDULER.lock();
    assert!(sched.tasks.is_empty(), "scheduler::init called twice");
    let boot_address_space = arch::current_address_space();
    BOOT_ADDRESS_SPACE.store(boot_address_space, Ordering::Relaxed);
    let task = Box::leak(Box::new(Task::boot()));
    task.address_space = boot_address_space;
    sched.tasks.push(task);
}

/// The boot address space — every kernel task shares it; every user task's
/// handle must differ from it (decide() debug_asserts both halves).
static BOOT_ADDRESS_SPACE: AtomicU64 = AtomicU64::new(0);

pub fn boot_address_space() -> u64 {
    BOOT_ADDRESS_SPACE.load(Ordering::Relaxed)
}

/// How many address-space switches the scheduler has performed. This proves
/// switching happens across task-space boundaries and is skipped when two
/// tasks share one address space, without exposing a register implementation.
static ADDRESS_SPACE_SWITCHES: AtomicU64 = AtomicU64::new(0);

pub fn address_space_switch_count() -> u64 {
    ADDRESS_SPACE_SWITCHES.load(Ordering::Relaxed)
}

/// Result of a scheduling decision: where to park the old context, which
/// saved context to adopt, and which address space to run on. Returned with
/// the lock already released.
struct Switch {
    old_slot: *mut u64,
    new_context: u64,
    /// Opaque address-space handle of the incoming task. perform_switch calls
    /// the architecture backend only when it differs from the active handle.
    new_address_space: u64,
}

/// Pick the next Ready task after `current`. Reaps Dead entries from the
/// queue instead of requeueing them. Returns None if nobody else can run
/// (caller keeps the CPU).
fn decide(sched: &mut Scheduler, requeue_current: bool) -> Option<Switch> {
    let cur_idx = sched.index_of(sched.current);
    let cur_id = sched.tasks[cur_idx].id;

    // Only a RUNNING task may re-enter the queue. A Dead task can still be
    // "current" — killed from IRQ/exception context (user #PF, SYS_EXIT) it
    // idles in task_exit's hlt loop, and the next timer tick calls decide()
    // with `current` pointing at it. Requeueing it would resurrect a zombie
    // with a stale saved_context. Guard on the state, not on the caller.
    if requeue_current && sched.tasks[cur_idx].state == TaskState::Running {
        sched.tasks[cur_idx].state = TaskState::Ready;
        sched.run_queue.push_back(cur_id);
    }

    // FIFO scan. When requeue_current pushed us, our own id sits at the BACK
    // of the queue — so popping it means everything runnable ahead of it was
    // already scanned and nobody else qualifies. (Switching to ourselves is
    // never an option: a running task is not parked, its saved_context is stale.)
    let mut picked: Option<usize> = None;
    while let Some(id) = sched.run_queue.pop_front() {
        if id == cur_id {
            break; // exhausted the queue back to ourselves
        }
        let idx = sched.index_of(id);
        if sched.tasks[idx].state == TaskState::Ready {
            picked = Some(idx);
            break;
        }
        // Blocked/Dead ids are dropped. A Blocked id cannot legitimately
        // sit in the queue at all (5.6.4: only the RUNNING task can block
        // itself, and the running task is never queued; wake() sets Ready
        // BEFORE pushing) — so any non-Ready id here is stale and dropping
        // it is correct. Dead is reaped.
    }

    match picked {
        Some(idx) => {
            sched.tasks[idx].state = TaskState::Running;
            sched.current = sched.tasks[idx].id;
            sched.slice_remaining = TIME_SLICE_TICKS; // fresh slice per pick
            // Install the selected task's architecture-specific stack-switch
            // and entry state while the scheduler lock keeps interrupts off.
            match sched.tasks[idx].kind {
                TaskKind::User => arch::prepare_user_task(
                    sched.tasks[idx].kernel_stack_top,
                    sched.tasks[idx].user_stack_top,
                    USER_STACK_PAGES,
                    sched.tasks[idx].entry_state,
                ),
                TaskKind::Kernel => arch::prepare_kernel_task(),
            }
            // Address-space invariants: user tasks run on their OWN space,
            // kernel tasks always share the boot space.
            let new_address_space = sched.tasks[idx].address_space;
            match sched.tasks[idx].kind {
                TaskKind::User => debug_assert_ne!(
                    new_address_space,
                    boot_address_space(),
                    "user task on the boot address space"
                ),
                TaskKind::Kernel => debug_assert_eq!(
                    new_address_space,
                    boot_address_space(),
                    "kernel task on a user address space"
                ),
            }
            let old_slot = &mut sched.tasks[cur_idx].saved_context as *mut u64;
            let new_context = sched.tasks[idx].saved_context;
            Some(Switch { old_slot, new_context, new_address_space })
        }
        None => {
            // Nobody else: the current task keeps the CPU. Flip it back to
            // Running ONLY if we actually requeued it above — a Dead idler
            // (task_exit) must stay Dead (and current), never Running.
            if sched.tasks[cur_idx].state == TaskState::Ready {
                sched.tasks[cur_idx].state = TaskState::Running;
            }
            // task_exit: cur stays Dead; the caller hlt-idles until an IRQ
            // makes work possible again.
            None
        }
    }
}

/// Carry out a scheduling decision: switch address space (only on change),
/// then switch contexts — as ONE uninterruptible pair.
///
/// An IRQ landing between those operations would run the scheduler against a
/// half-switched CPU (new address space, old task/stack). Masking interrupts
/// across the pair also closes the restore-sequence race on the yield path.
/// The incoming context restores its own saved interrupt state; when THIS
/// task eventually resumes inside the context switch, it restores the token
/// saved here and continues.
///
/// The conditional address-space operation avoids translation invalidation
/// for same-space switches (kernel<->kernel, or tasks sharing one space).
fn perform_switch(switch: Switch) {
    let interrupt_state = arch::save_and_disable_interrupts();
    if switch.new_address_space != arch::current_address_space() {
        // SAFETY: every target space keeps the kernel code, stack, task
        // registry, and kernel data mapped; interrupts are masked until the
        // task context has also changed.
        unsafe { arch::switch_address_space(switch.new_address_space) };
        ADDRESS_SPACE_SWITCHES.fetch_add(1, Ordering::Relaxed);
    }
    // SAFETY: old_slot is the outgoing task's own slot; new_context is a valid
    // saved context of the task decide() just marked Running.
    unsafe { arch::switch_context(switch.old_slot, switch.new_context) };
    // SAFETY: the token came from save_and_disable_interrupts on this CPU.
    unsafe { arch::restore_interrupts(interrupt_state) };
}

/// Cooperative yield: offer the CPU to the next Ready task. Returns
/// immediately if nobody else is runnable.
pub fn yield_now() {
    let switch = {
        let mut sched = SCHEDULER.lock();
        decide(&mut sched, true)
    };
    // Lock released BEFORE the switch: never hold a scheduler lock while
    // running on another task's stack.
    if let Some(switch) = switch {
        perform_switch(switch);
    }
}

// ---------------------------------------------------------------------------
// Blocked state (5.6.4 — Part 6 IPC scaffolding)
// ---------------------------------------------------------------------------

/// Park the current task in Blocked state and switch to the next Ready
/// task. Returns only after some other execution context calls `wake()` on
/// this task AND the scheduler picks it again.
///
/// The mark-and-switch is atomic under the scheduler lock: a `wake()` (from
/// another task or IRQ context) cannot slip between "Blocked" and the
/// switch, so the wakeup can never be lost against the park itself. A wake
/// that arrives BEFORE block_current is called is still lost — the classic
/// lost-wakeup window. That is deliberate: these are primitives, not a
/// condition variable. Part 6 sleep queues will pair them with a predicate
/// checked under the same lock (the standard "sleepers check the predicate
/// atomically with blocking" pattern).
///
/// Resume points: the task can be parked in three places — inside
/// perform_switch below (cooperative), inside timer_tick_rust (preempted
/// while blocked — its full IRQ frame waits on its own stack), or after the
/// idle hlt. All three unwind back HERE, where the loop re-checks the
/// state: decide() flips a woken current from Ready back to Running when it
/// keeps the CPU (the None arm), or another task's decide() marks it
/// Running when picking it — either way, Running means "the wake was
/// consumed, go home".
pub fn block_current() {
    let mut parked_once = false;
    loop {
        let switch = {
            let mut sched = SCHEDULER.lock();
            let idx = sched.index_of(sched.current);
            if parked_once && sched.tasks[idx].state == TaskState::Running {
                // Woken (Ready) and picked (Running) while parked.
                return;
            }
            sched.tasks[idx].state = TaskState::Blocked;
            parked_once = true;
            // requeue_current = false: a Blocked task must NOT re-enter the
            // queue — only wake() may requeue it.
            decide(&mut sched, false)
        };
        match switch {
            Some(switch) => perform_switch(switch),
            None => {
                // Nobody runnable at all: idle until any IRQ. Same sti+hlt
                // discipline as task_exit — a wake from IRQ context flips us
                // to Ready, and the next timer tick's decide() flips us to
                // Running (None arm) so the loop above returns.
                // Enabling interrupts at idle is safe; every handler and
                // acknowledgment path has been installed since boot init.
                arch::enable_interrupts();
                crate::hlt();
            }
        }
    }
}

/// Wake a Blocked task: mark it Ready and enqueue it. A parked task resumes
/// inside `block_current` (or unwinds from its IRQ park site); a freshly
/// spawned blocked user task enters its initial context. Either runs only
/// when decide() picks it.
///
/// Panics on any other state: waking a Ready/Running task would queue its
/// id twice (corrupting the FIFO's one-entry-per-task accounting), and
/// waking a Dead task would resurrect a zombie. Both are caller bugs, not
/// runtime conditions.
pub fn wake(id: u64) {
    let mut sched = SCHEDULER.lock();
    let idx = sched.index_of(id);
    assert_eq!(
        sched.tasks[idx].state,
        TaskState::Blocked,
        "wake() on a non-Blocked task"
    );
    sched.tasks[idx].state = TaskState::Ready;
    sched.run_queue.push_back(id);
}

/// Wake `id` only if it is currently Blocked; returns whether it woke.
/// The non-asserting variant for event sources (the frame clock's tick
/// hook): a deadline that fires before the target has parked is a
/// retryable miss, not a caller bug — the source keeps the event armed
/// and the next tick retries.
pub fn wake_if_blocked(id: u64) -> bool {
    let mut sched = SCHEDULER.lock();
    let Some(idx) = sched.tasks.iter().position(|t| t.id == id) else {
        return false;
    };
    if sched.tasks[idx].state != TaskState::Blocked {
        return false;
    }
    sched.tasks[idx].state = TaskState::Ready;
    sched.run_queue.push_back(id);
    true
}

/// Spawn a kernel task in state Ready. Returns its id.
pub fn spawn_kernel_task(name: &'static str, entry: fn()) -> u64 {
    spawn_kernel_task_impl(name, entry, false)
}

/// 6.7 fault containment: a kernel task whose panic is RECOVERABLE —
/// the panic handler kills the task and the kernel continues instead of
/// halting. Opt-in because a task that panics while holding a lock
/// leaves that lock poisoned forever; only tasks whose panic points
/// hold no substrate locks may use this.
pub fn spawn_kernel_task_recoverable(name: &'static str, entry: fn()) -> u64 {
    spawn_kernel_task_impl(name, entry, true)
}

fn spawn_kernel_task_impl(name: &'static str, entry: fn(), recoverable: bool) -> u64 {
    // +16 slack so the frame top can be aligned to 16 regardless of where
    // the heap put the buffer.
    let stack_buf = alloc::vec![0u8; KERNEL_STACK_SIZE + 16];
    let buf_end = stack_buf.as_ptr() as u64 + stack_buf.len() as u64;
    let kernel_stack_top = buf_end & !0xf;

    // The architecture backend owns frame layout, entry trampoline, and the
    // initial interrupt state. The scheduler retains only the opaque pointer.
    // SAFETY: stack_buf remains owned by the Task and includes 16 bytes of
    // alignment slack beyond the requested kernel stack size.
    let saved_context = unsafe { arch::initial_kernel_context(kernel_stack_top, entry as u64) };

    let mut sched = SCHEDULER.lock();
    let id = sched.next_id;
    sched.next_id += 1;
    let task = Box::leak(Box::new(Task {
        id,
        name,
        state: TaskState::Ready,
        kind: TaskKind::Kernel,
        saved_context,
        kernel_stack_top,
        user_stack_top: 0,
        address_space: boot_address_space(), // kernel tasks share the boot address space
        entry_state: 0, // kernel tasks use shared architecture entry state
        exit_code: None,
        recoverable,
        kernel_stack: Some(stack_buf),
    }));
    sched.tasks.push(task);
    sched.run_queue.push_back(id);
    id
}

/// Rust half of the task trampoline: receives the entry pointer as a normal
/// argument from the architecture entry stub, runs the task, and guarantees
/// every task ends in task_exit rather than falling off its initial frame.
#[no_mangle]
extern "C" fn kernel_task_entry_rust(entry: usize) -> ! {
    // SAFETY: `entry` is a `fn()` pointer planted by spawn_kernel_task and
    // passed unchanged through the architecture's initial context/trampoline.
    let f: fn() = unsafe { core::mem::transmute(entry) };
    f();
    task_exit();
}

/// Mark the current task Dead and switch away forever, without recording an
/// exit code (kernel tasks returning, #PF kills). If nothing else can run,
/// idle in hlt until an IRQ makes work possible again.
pub fn task_exit() -> ! {
    task_exit_inner(None)
}

/// SYS_EXIT path (5.4): same as task_exit, but records the exit code in the
/// Task struct first. A future wait-style syscall will read it; for now the
/// code is observable through exit_code_of (and the task is never reaped,
/// so the record outlives the task).
pub fn task_exit_with_code(code: i64) -> ! {
    task_exit_inner(Some(code))
}

fn task_exit_inner(code: Option<i64>) -> ! {
    loop {
        let switch = {
            let mut sched = SCHEDULER.lock();
            let idx = sched.index_of(sched.current);
            // Write-once per death: task_exit is terminal.
            sched.tasks[idx].exit_code = code;
            sched.tasks[idx].state = TaskState::Dead;
            decide(&mut sched, false)
        };
        match switch {
            // A Dead task is never requeued, so this switch never returns here.
            Some(switch) => perform_switch(switch),
            None => {
                // Nothing runnable anywhere. Sleep until any IRQ; the IRQ
                // path (Part 5.2+) is what can make a task Ready again.
                // A kill reached from IRQ/exception context (user #PF,
                // SYS_EXIT) arrives here with IF=0, and hlt with IF=0 never
                // wakes — force interrupts on first. (sti with IF=1 already
                // set is a harmless no-op for the normal path.)
                // Enabling interrupts at idle is safe; every handler and
                // acknowledgment path has been installed since boot init.
                arch::enable_interrupts();
                crate::hlt();
            }
        }
    }
}

/// 6.7 panic-recovery query: is the CURRENT task an opted-in recoverable
/// kernel task? False for the boot task (a boot panic IS kernel
/// corruption), for daemons, and for user tasks (those are contained by
/// the #PF/SYS_EXIT paths, not by the panic handler).
pub fn current_is_recoverable() -> bool {
    let sched = SCHEDULER.lock();
    // find(), not index_of(): this runs INSIDE the panic handler, where
    // one more panic (unknown id, pre-init registry) must be impossible.
    sched
        .tasks
        .iter()
        .find(|t| t.id == sched.current)
        .is_some_and(|t| t.kind == TaskKind::Kernel && t.recoverable)
}

/// 6.7: the panic handler's recovery path — the current task dies, the
/// kernel continues. Same machinery as task_exit (mark Dead, decide,
/// switch away forever); a separate name because the caller is the
/// panic handler and the contract differs: no exit code, the panic was
/// already logged, and the task's locks stay poisoned by design (see
/// spawn_kernel_task_recoverable).
pub fn kill_current_after_panic() -> ! {
    task_exit_inner(None)
}

/// Number of tasks not yet Dead (test harness: wait for spawn-off work).
pub fn alive_count() -> usize {
    SCHEDULER
        .lock()
        .tasks
        .iter()
        .filter(|t| t.state != TaskState::Dead)
        .count()
}

/// Permanent kernel services spawned via spawn_kernel_daemon (e.g. the UI
/// frame clock). Daemons never exit BY CONTRACT — their entry points must
/// loop forever — so this count only ever increments and needs no
/// decrement path in task_exit.
static DAEMONS: AtomicUsize = AtomicUsize::new(0);

/// Spawn a kernel DAEMON: a permanent system service. Identical to
/// spawn_kernel_task, but excluded from foreground_count so the test
/// harness's "wait until only the boot task remains" drain loops are not
/// fooled by a service that is supposed to be alive forever.
/// CONTRACT: `entry` must never return.
pub fn spawn_kernel_daemon(name: &'static str, entry: fn()) -> u64 {
    let id = spawn_kernel_task(name, entry);
    DAEMONS.fetch_add(1, Ordering::Relaxed);
    id
}

/// alive_count() minus permanent daemons — what the test drain loops mean
/// by "all spawned work has finished": 1 == only the boot task is left
/// (daemons stay invisible by design).
pub fn foreground_count() -> usize {
    alive_count().saturating_sub(DAEMONS.load(Ordering::Relaxed))
}

/// Total tasks ever registered (test introspection).
pub fn task_count() -> usize {
    SCHEDULER.lock().tasks.len()
}

/// Current task id (test introspection).
pub fn current_id() -> u64 {
    SCHEDULER.lock().current
}

/// Kernel stack top of the RUNNING task (5.5.6 test hook: SYS_GS_CHECK
/// compares the gs:[0] it reads against this value — equal means the
/// swapgs protocol landed the handler on the right per-task scratch).
pub fn current_task_kernel_stack_top() -> u64 {
    let sched = SCHEDULER.lock();
    sched
        .tasks
        .iter()
        .find(|t| t.id == sched.current)
        .map(|t| t.kernel_stack_top)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Preemption (Part 5.2)
// ---------------------------------------------------------------------------

/// Rust half of the timer IRQ, called by `timer_tick_stub` with the
/// interrupted context's full-frame stack pointer. Returns the stack
/// pointer the stub should resume from.
///
/// The return-value contract looks odd until you see the whole dance:
/// when we DO switch, the old task is parked *inside this function* (its
/// saved context resumes just after the context-switch call), and we start
/// running the NEW task's context — either a fresh trampoline, a yield site,
/// or another invocation of this very handler. Control only returns HERE when
/// the original task is picked again; this invocation then returns its own
/// frame pointer and the architecture stub restores the interrupted task.
/// The interrupt frame never moves and is never copied — it just waits on
/// the task's own stack. (This is THE subtle part of preemptive switching.)
#[no_mangle]
extern "C" fn timer_tick_rust(frame_pointer: u64) -> u64 {
    // EOI FIRST, before any scheduling decision: after a switch we may not
    // come back for many slices, and an un-EOI'd level would mask the very
    // timer that drives the scheduler.
    arch::acknowledge_irq(0);
    crate::timer::on_timer_tick();

    let switch = {
        let mut sched = SCHEDULER.lock();
        if sched.slice_remaining > 0 {
            sched.slice_remaining -= 1;
        }
        // Only preempt when the slice expired AND somebody else can run.
        // decide() on a one-task system costs a few cycles and returns None.
        if sched.slice_remaining == 0 {
            decide(&mut sched, true)
        } else {
            None
        }
    };
    if let Some(switch) = switch {
        // Same discipline as yield_now — the lock was released above: never
        // switch stacks while holding it.
        perform_switch(switch);
    }
    frame_pointer
}


// ---------------------------------------------------------------------------
// User tasks (Part 5.3)
// ---------------------------------------------------------------------------

/// User virtual area base: 256 GiB (PML4 slot 0, PDPT slot 256). Canonical
/// low half — far above the legacy first-GiB addresses, far below
/// PHYS_OFFSET. In 5.3 all user tasks lived in the KERNEL page table at
/// distinct VAs; since 5.5 each task gets its own P4, where these VAs can
/// repeat per address space.
pub const USER_AREA_BASE: u64 = 0x0000_0040_0000_0000;

/// Pages per user stack.
pub const USER_STACK_PAGES: u64 = 4;

/// Per-task virtual slot: [code page][guard hole][stack pages]. The guard
/// page under the stack is left unmapped already (its formal #PF self-test
/// arrives with 5.5's per-task address spaces).
const USER_SLOT_BYTES: u64 = (2 + USER_STACK_PAGES) * FRAME_SIZE as u64;

/// Bump allocator for user VA slots. Never freed — a Dead task's pages must
/// stay mapped as long as the page table can be walked for diagnostics;
/// reclamation needs refcounting (Part 6).
static USER_SLOT_CURSOR: AtomicU64 = AtomicU64::new(USER_AREA_BASE);

/// User VA where an app's UI surface is aliased into ITS address space by
/// SYS_UI_SURFACE (Part 6.1). 4 GiB above USER_AREA_BASE: the slot cursor
/// would need ~174k spawned tasks to collide. Every app uses the same VA
/// in its OWN P4, so this single range is also the reaper's exclusion
/// range: the frames behind it belong to the app record (they back the
/// compositor's view of the window) and must NOT be freed with the rest
/// of a dead app's user half (see reap_dead_user_tasks).
pub const USER_SURFACE_BASE: u64 = 0x0000_0041_0000_0000;
/// Reservation span: any surface up to 16 MiB (over 4x the 1080p-class
/// framebuffer's 3 MiB).
pub const USER_SURFACE_SPAN: u64 = 16 * 1024 * 1024;

/// Flips to false on the first user-mode setup failure (degraded mode: the
/// ring-3 self-tests then report [skip] instead of FAIL).
static USER_MODE_OK: AtomicBool = AtomicBool::new(true);

/// Whether user-mode task setup is still healthy (test harness gate).
pub fn user_mode_available() -> bool {
    USER_MODE_OK.load(Ordering::Relaxed)
}

/// Spawn a ring-3 task running `code` (≤ 4 KiB of raw x86-64 machine code,
/// copied into a freshly mapped user page in its OWN address space (5.5).
/// Returns the task id, or None in degraded mode (mapping failed — logged,
/// ring-3 tests will [skip]).
pub fn spawn_user_task(name: &'static str, code: &[u8]) -> Option<u64> {
    spawn_user_task_inner(name, code, None, true).map(|(id, _)| id)
}

/// Spawn a user task in Blocked state and do not enqueue it. The app launcher
/// uses this to publish the task's window/surface record before `wake` makes
/// its first instruction reachable; otherwise timer preemption can let the
/// app issue SYS_UI_SURFACE while its launch is only half committed.
pub fn spawn_user_task_blocked(name: &'static str, code: &[u8]) -> Option<u64> {
    spawn_user_task_inner(name, code, None, false).map(|(id, _)| id)
}

/// 5.5.3 test hook: like `spawn_user_task`, plus one extra USER data page at
/// `page_va`, every qword pre-filled with `fill`. Returns the task id and the
/// backing frame's physical address — the two-P4 isolation test proves that
/// the SAME virtual address resolves to DIFFERENT frames in two tasks.
pub fn spawn_user_task_with_page(
    name: &'static str,
    code: &[u8],
    page_va: u64,
    fill: u64,
) -> Option<(u64, u64)> {
    spawn_user_task_inner(name, code, Some((page_va, fill)), true)
        .map(|(id, phys)| (id, phys.expect("extra page requested but not mapped")))
}

fn spawn_user_task_inner(
    name: &'static str,
    code: &[u8],
    extra: Option<(u64, u64)>,
    start_ready: bool,
) -> Option<(u64, Option<u64>)> {
    assert!(code.len() <= FRAME_SIZE, "user stub larger than one page");

    // Lazy reaping (5.6.5): reclaim the previous generation of dead user
    // tasks BEFORE allocating the new one's frames. Placement here (rather
    // than in task_exit) is what keeps post-mortem diagnostics working —
    // see reap_dead_user_tasks.
    reap_dead_user_tasks();

    let slot = USER_SLOT_CURSOR.fetch_add(USER_SLOT_BYTES, Ordering::Relaxed);
    let code_va = slot;
    let stack_va = slot + 2 * FRAME_SIZE as u64; // after code page + guard hole
    let stack_top = stack_va + USER_STACK_PAGES * FRAME_SIZE as u64;

    let mapped = (|| {
        let mut alloc = crate::memory::FRAME_ALLOCATOR.lock();

        // Per-task address space (5.5): clone the kernel half of the CURRENT
        // (boot) P4, supervisor-only; the user half starts empty and is
        // filled below. All mappings for this task go into ITS hierarchy.
        let p4 = crate::arch::x86_64::paging::clone_active_p4_for_user(&mut alloc).ok()?;
        // SAFETY: p4 is a fresh, valid PML4 frame from the clone above,
        // reachable through the direct map for the allocator's lifetime.
        let mut mapper = unsafe { Mapper::new(PhysAddr::new(p4), &mut alloc) };

        // Code page: PRESENT|USER — executable, NOT writable (W^X also for
        // ring 3). The bytes are staged through the supervisor direct map,
        // so the user page itself never needs a writable window.
        // (Allocations go through mapper.allocator(): the mapper holds the
        // only &mut borrow of the frame allocator.)
        let code_frame = mapper.allocator().alloc_frame()?;
        let code_phys = code_frame.start_address() as u64;
        // SAFETY: fresh 4 KiB frame covered by the direct map; `code` fits
        // in one page (asserted above); no aliasing references exist.
        unsafe {
            let kva = crate::memory::phys_to_virt(code_phys) as *mut u8;
            core::ptr::write_bytes(kva, 0, FRAME_SIZE);
            core::ptr::copy_nonoverlapping(code.as_ptr(), kva, code.len());
        }
        mapper
            .map_to(
                VirtAddr::new(code_va),
                PhysAddr::new(code_phys),
                PageFlags::PRESENT | PageFlags::USER_ACCESSIBLE,
            )
            .ok()?;

        // Stack pages: PRESENT|WRITABLE|USER|NX.
        for i in 0..USER_STACK_PAGES {
            let frame = mapper.allocator().alloc_frame()?;
            let phys = frame.start_address() as u64;
            // SAFETY: fresh frame, direct-mapped; zeroing one page in bounds.
            unsafe {
                core::ptr::write_bytes(crate::memory::phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE)
            };
            mapper
                .map_to(
                    VirtAddr::new(stack_va + i * FRAME_SIZE as u64),
                    PhysAddr::new(phys),
                    PageFlags::PRESENT
                        | PageFlags::WRITABLE
                        | PageFlags::USER_ACCESSIBLE
                        | PageFlags::NO_EXECUTE,
                )
                .ok()?;
        }

        // Optional extra data page (the two-P4 isolation test's probe).
        let extra_phys = if let Some((page_va, fill)) = extra {
            let frame = mapper.allocator().alloc_frame()?;
            let phys = frame.start_address() as u64;
            // SAFETY: fresh frame, direct-mapped; filling one page of qwords.
            unsafe {
                let kva = crate::memory::phys_to_virt(phys) as *mut u64;
                for i in 0..(FRAME_SIZE / 8) {
                    kva.add(i).write_volatile(fill);
                }
            }
            mapper
                .map_to(
                    VirtAddr::new(page_va),
                    PhysAddr::new(phys),
                    PageFlags::PRESENT
                        | PageFlags::WRITABLE
                        | PageFlags::USER_ACCESSIBLE
                        | PageFlags::NO_EXECUTE,
                )
                .ok()?;
            Some(phys)
        } else {
            None
        };

        Some((p4, extra_phys))
    })();

    let (p4, extra_phys) = match mapped {
        Some(v) => v,
        None => {
            USER_MODE_OK.store(false, Ordering::Relaxed);
            println!("[warn] user-mode task setup failed — ring-3 tests will be [skip]ped");
            return None;
        }
    };

    // Kernel side of the task: an owned kernel stack, backend entry state,
    // and an opaque initial context. The backend plants the user entry and
    // stack arguments in whichever saved registers its trampoline expects.
    let stack_buf = alloc::vec![0u8; KERNEL_STACK_SIZE + 16];
    let buf_end = stack_buf.as_ptr() as u64 + stack_buf.len() as u64;
    let kernel_stack_top = buf_end & !0xf;
    let entry_state = arch::new_user_task_entry_state(kernel_stack_top);
    // SAFETY: stack_buf remains owned by the Task and includes alignment
    // slack; the user entry/stack mappings above stay live for the task.
    let saved_context = unsafe {
        arch::initial_user_context(kernel_stack_top, code_va, stack_top)
    };

    let mut sched = SCHEDULER.lock();
    let id = sched.next_id;
    sched.next_id += 1;
    let task = Box::leak(Box::new(Task {
        id,
        name,
        state: if start_ready {
            TaskState::Ready
        } else {
            TaskState::Blocked
        },
        kind: TaskKind::User,
        saved_context,
        kernel_stack_top,
        user_stack_top: stack_top,
        address_space: p4,
        entry_state,
        exit_code: None,
        // User tasks never take the panic-recovery path: they die via
        // the #PF/SYS_EXIT control paths, which are already contained.
        recoverable: false,
        kernel_stack: Some(stack_buf),
    }));
    sched.tasks.push(task);
    if start_ready {
        sched.run_queue.push_back(id);
    }
    Some((id, extra_phys))
}

/// User stack top of task `id` (0 for kernel tasks / unknown ids — test
/// introspection for the ring-3 tests).
pub fn task_user_stack_top(id: u64) -> u64 {
    SCHEDULER
        .lock()
        .tasks
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.user_stack_top)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Dead-task reaping (5.6.5)
// ---------------------------------------------------------------------------

/// Reclaim the user-half frames of every Dead user task whose address space
/// has not been reclaimed yet (`address_space != 0`), and zero the handle so
/// a second call is a no-op. Returns how many frames were freed.
///
/// LAZY by design: the only caller is spawn_user_task_inner (and tests), so
/// a dead task's pages stay readable for diagnostics (task_user_read_u64,
/// the two-P4 isolation test) until the NEXT spawn — at most one generation
/// of dead user tasks leaks at a time, which is the right trade for a
/// kernel whose Part 6 workloads spawn/kill many short-lived apps.
///
/// Why NOT in task_exit: a user task can die from IRQ/exception context
/// (the user-#PF kill path), where taking the FRAME_ALLOCATOR lock could
/// deadlock against an interrupted holder (it is a plain SpinLock, not
/// IRQ-safe), and freeing an address space must never happen while the
/// dying path could still be standing on it (the address-space switch away
/// must have completed first). Reaping at spawn runs in ordinary kernel
/// context in the boot address space, with neither problem.
pub fn reap_dead_user_tasks() -> usize {
    // Collect under the scheduler lock; free AFTER releasing it — the walk
    // frees many frames and there is no reason to block scheduling for the
    // duration. Dead tasks never change state, so the victim list cannot
    // go stale; single-CPU means no concurrent spawn can interleave.
    let victims: Vec<(usize, u64)> = {
        let sched = SCHEDULER.lock();
        sched
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.kind == TaskKind::User && t.state == TaskState::Dead && t.address_space != 0
            })
            .map(|(i, t)| (i, t.address_space))
            .collect()
    };
    if victims.is_empty() {
        return 0;
    }
    let freed = {
        let mut alloc = crate::memory::FRAME_ALLOCATOR.lock();
        let before = alloc.free_frames();
        for &(_, p4) in &victims {
            // Exclusion (6.1): app-surface alias pages point at frames the
            // APP RECORD owns — freeing them here would double-free them
            // into the allocator while the compositor still reads them.
            crate::arch::x86_64::paging::free_user_half_except(
                p4,
                &mut alloc,
                (USER_SURFACE_BASE, USER_SURFACE_BASE + USER_SURFACE_SPAN),
            );
        }
        alloc.free_frames() - before
    };
    // Mark reclaimed: idempotent; task_address_space() and
    // task_user_read_u64() now report "gone" (0 / None), not a dangling space.
    let mut sched = SCHEDULER.lock();
    for (idx, _) in victims {
        sched.tasks[idx].address_space = 0;
    }
    freed
}

/// Kill another USER task (Part 6.1/6.7: the launcher and the hang
/// watchdog). Marks it Dead; queued run-queue entries are dropped by
/// decide() as stale, and the lazy reaper frees its address space at the
/// next spawn — same end state as a #PF kill. Returns false when no such
/// (live) user task exists. Cannot target the running task (that path is
/// task_exit) or kernel tasks (they own no address space to reap).
pub fn terminate_user_task(id: u64) -> bool {
    let mut sched = SCHEDULER.lock();
    assert_ne!(
        id, sched.current,
        "terminate_user_task on the RUNNING task — use task_exit"
    );
    let Some(task) = sched
        .tasks
        .iter_mut()
        .find(|t| t.id == id && t.kind == TaskKind::User)
    else {
        return false;
    };
    if task.state == TaskState::Dead {
        return false;
    }
    task.state = TaskState::Dead;
    true
}

/// Is task `id` currently Dead? (The launcher's sweep matches app records
/// against this to close windows whose task died on its own.)
pub fn task_is_dead(id: u64) -> bool {
    SCHEDULER
        .lock()
        .tasks
        .iter()
        .any(|t| t.id == id && t.state == TaskState::Dead)
}

/// Exit code recorded by task `id`'s SYS_EXIT — None while it is alive or
/// when it died without a code (5.4 test hook; reaping frees a dead task's
/// FRAMES, never its Task struct, so the record stays readable after death).
pub fn exit_code_of(id: u64) -> Option<i64> {
    SCHEDULER
        .lock()
        .tasks
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.exit_code)
}

/// Opaque address-space handle of task `id` (0 for unknown or reaped ids).
pub fn task_address_space(id: u64) -> u64 {
    SCHEDULER
        .lock()
        .tasks
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.address_space)
        .unwrap_or(0)
}

/// Read one qword at `va` in task `id`'s address space, from kernel context
/// (5.5 test hook). The VA is resolved through the TASK's own page tables to
/// a physical address and then read through the kernel's direct map — a
/// plain dereference of `va` would fault, because user pages are not (and
/// must never be) mapped in the boot address space anymore.
pub fn task_user_read_u64(id: u64, va: u64) -> Option<u64> {
    let p4 = {
        let sched = SCHEDULER.lock();
        sched.tasks.iter().find(|t| t.id == id).map(|t| t.address_space)
    }?;
    let mut alloc = crate::memory::FRAME_ALLOCATOR.lock();
    // SAFETY: p4 is the task's live PML4 frame, reachable via the direct map.
    let mapper = unsafe { Mapper::new(PhysAddr::new(p4), &mut alloc) };
    let (pa, _) = mapper.translate(VirtAddr::new(va))?;
    // SAFETY: pa is a mapped physical frame in the task's address space;
    // the direct map covers all RAM, and the frame outlives its (never
    // reaped) task.
    Some(unsafe { core::ptr::read_volatile(crate::memory::phys_to_virt(pa.as_u64()) as *const u64) })
}
