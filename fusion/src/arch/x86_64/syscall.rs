//! SYSCALL/SYSRET entry path (5.3: MSR setup + entry stub; 5.4: the real
//! syscall table).
//!
//! Why SYSCALL over INT 0x80: `int` walks the IDT, reads a gate descriptor,
//! checks DPL, and switches stacks through microcode on every call; SYSCALL
//! is a single MSR-programmed jump — no memory reads, no gate checks, just
//! "load CS/SS from STAR, RIP from LSTAR, save RIP/RFLAGS into RCX/R11".
//! The price is that the CPU does NOT switch stacks for us: RSP is still the
//! user's on entry, so the entry stub's first job is moving to the current
//! task's kernel stack (TSS.RSP0) before anything can be pushed.
//!
//! MSR setup order matters: EFER.SCE is set LAST. With SCE on, any ring-3
//! `syscall` lands at LSTAR immediately, so STAR/LSTAR/FMASK must be final
//! before that write.
//!
//! Frame discipline: the stub saves the full user register set on the task's
//! kernel stack and calls the Rust dispatcher as an ordinary function — which
//! means handlers may themselves `switch_context` (SYS_EXIT, SYS_YIELD):
//! the task then parks *inside* the handler, and the resume path simply
//! walks back out through the stub and sysretq's. One switch primitive for
//! yield, preemption, exit, and syscall — no special cases.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::memory::frame_allocator::FRAME_SIZE;
use super::paging::{Mapper, PageFlags, PhysAddr, VirtAddr};
use crate::spinlock::IrqSpinLock;
use super::{gdt, io};
use crate::{scheduler, serial};

// ---------------------------------------------------------------------------
// Syscall numbers, errno, and the table (5.4.1)
// ---------------------------------------------------------------------------

/// "hello world" probe used by the 5.3 self-tests.
pub const SYS_HELLO: u64 = 0;
/// Terminate the calling task, recording an exit code.
pub const SYS_EXIT: u64 = 1;
/// Write bytes from a user buffer to a file descriptor (fd 1 = the log).
pub const SYS_WRITE: u64 = 2;
/// Cooperatively yield the CPU; returns 0 on resume.
pub const SYS_YIELD: u64 = 3;
/// Test-only (5.5.6): read the kernel GS scratch ([gs:0]) and verify it is
/// the CURRENT task's kernel stack top. Returns 0 when the swapgs protocol
/// landed us on the right per-task scratch, -EINVAL otherwise.
pub const SYS_GS_CHECK: u64 = 250;

// -- UI substrate ABI (Part 6.1) ---------------------------------------------
/// Alias the caller's app surface into its own address space. arg0 = user
/// pointer to a 24-byte UiSurfaceInfo { va, width, height } OUT struct.
/// Returns 0, -EFAULT (bad pointer), -ESRCH (caller is not a launched app),
/// -ENOMEM (user page-table allocation failed).
pub const SYS_UI_SURFACE: u64 = 60;
/// Present a damaged rect of the app's surface: arg0..3 = x, y, w, h in
/// window (= screen) coordinates. Returns 0 or -ESRCH.
pub const SYS_UI_PRESENT: u64 = 61;
/// Poll the app's next input/lifecycle event into a 24-byte user buffer
/// {kind, a, b} (ui::app::UiEvent::encode: 1 = tap, 2 = key,
/// 3 = long-press, 4 = repaint). Returns 1 = event written, 0 = queue
/// empty, -ESRCH for non-app tasks, -EFAULT for a bad buffer.
pub const SYS_UI_POLL_EVENT: u64 = 62;
/// Resolve a semantic color token (arg0 = theme::Token as u64) through the
/// CURRENT theme/accent settings. Apps never hardcode hex (§2 — the rule
/// binds app code too). Returns the 0x00RRGGBB color or -EINVAL.
pub const SYS_UI_TOKEN: u64 = 63;
/// Draw one text run into the caller app's surface — THE text primitive of
/// the app ABI (6.10). arg0/arg1 = x, y (signed, em-box top); arg2 = size
/// class (font_ui::FontSize 0..=5); arg3 = theme::Token color;
/// arg4/arg5 = user buffer + length (1..=64 printable-ASCII bytes).
/// Returns 0, -ESRCH (not an app / surface gone), -EINVAL (bad class,
/// token, length, or non-printable bytes), -EFAULT (bad buffer).
pub const SYS_UI_DRAW_TEXT: u64 = 64;

// -- The tool channel (Part 7.9) --------------------------------------------
/// The five agent tools behind ONE generic syscall: arg0 = tool id, the
/// rest per tool (see the TOOL_* constants). This is the documented Part
/// 7 deviation: the prompt's "apps use only the five UI syscalls, no new
/// substrate APIs" collides with its own gates (the Settings app must
/// SET theme/accent, the Notes app must READ the agent's shared store,
/// the Clock app must READ time). The resolution keeps every tool's
/// logic in exactly one place (agent::tools) — agent, terminal, and apps
/// all ride it, so there is one implementation to audit, not three.
pub const SYS_TOOL: u64 = 65;

/// open_app: arg1/arg2 = name buffer + length (1..=64, UTF-8).
/// Returns the window id (>= 0), -ENOENT (unknown app), -EIO (launch
/// failed), -EINVAL (bad string), -EFAULT (bad buffer).
pub const TOOL_OPEN_APP: u64 = 1;
/// set_theme: arg1 = 0 (Dark) | 1 (Light). Returns 0 or -EINVAL.
pub const TOOL_SET_THEME: u64 = 2;
/// set_accent: arg1 = 0 (Coral) | 1 (Blue) | 2 (Green). 0 or -EINVAL.
pub const TOOL_SET_ACCENT: u64 = 3;
/// note: arg1/arg2 = text buffer + length (1..=1024, UTF-8).
/// Returns the note id (>= 0) or -ENOSPC (the store's 20-slot bound).
pub const TOOL_NOTE: u64 = 4;
/// search: arg1/arg2 = query buffer + length (1..=64), arg3 = OUT
/// buffer for exactly 8 fixed 64-byte records (the app provides the
/// full 512 bytes; unused records stay zero). Record: u64 kind
/// (1 = app, 2 = note), u64 id (registry index / note id), u64 title
/// length, then 40 title bytes. Returns the record count (0..=8),
/// -EINVAL (bad query), -EFAULT (bad buffer).
pub const TOOL_SEARCH: u64 = 5;

/// Terminal view tools (7.8): the terminal app's ring-3 blob drives the
/// kernel-side model (apps::terminal_model) through these. TERM_KEY:
/// arg1 = the key as a Unicode scalar value; returns 0 or -EINVAL.
pub const TOOL_TERM_KEY: u64 = 10;
/// TERM_LAYOUT: arg1 = OUT 16-byte buffer { scroll_count u64, input_len
/// u64 }. Returns 0 or -EFAULT.
pub const TOOL_TERM_LAYOUT: u64 = 11;
/// TERM_LINE: arg1 = line index (0..scroll_count; index == scroll_count
/// fetches the input line being edited), arg2 = OUT 72-byte buffer
/// { len u64, then 64 bytes }. Returns the line length or -EINVAL /
/// -EFAULT.
pub const TOOL_TERM_LINE: u64 = 12;

/// settings_get (7.4): arg1 = settings::Key raw (0 = Theme, 1 = Accent,
/// 2 = ReducedMotion, 3 = Sound — the same numbering as Key::from_raw).
/// Returns the value raw in rax: Theme 0 Dark / 1 Light; Accent
/// 0 Coral / 1 Blue / 2 Green; bools 0/1 — or -EINVAL for an unknown
/// key. The Settings app reads the store through this at launch and on
/// every redraw, so its toggles always reflect reality.
pub const TOOL_SETTINGS_GET: u64 = 13;
/// set_reduced_motion: arg1 = 0 | 1. Returns 0 or -EINVAL. The native
/// Settings path broadcasts Repaint because motion changes visual state.
pub const TOOL_SET_REDUCED_MOTION: u64 = 14;
/// set_sound: arg1 = 0 | 1. Returns 0 or -EINVAL. No broadcast either —
/// there is no audio hardware to reprogram yet (Part 8+).
pub const TOOL_SET_SOUND: u64 = 15;

/// calc_display (7.6): arg2 = OUT 72-byte buffer { len u64, 64 bytes }
/// receiving the calculator's display text. Returns len or -EFAULT.
pub const TOOL_CALC_DISPLAY: u64 = 16;
/// calc_state: returns bit0 = scientific view active (the flip state
/// the blob needs to pick its grid).
pub const TOOL_CALC_STATE: u64 = 17;
/// calc_tap: arg1 = x, arg2 = y (surface coordinates, two's-complement
/// i32 bit patterns). The model hit-tests through the grid tables —
/// the blob never divides. Returns 0 (off-grid taps are a no-op).
pub const TOOL_CALC_TAP: u64 = 18;

/// clock_state (7.7): no args. Returns the active tab (0 = Alarm,
/// 1 = Timer, 2 = Stopwatch, 3 = World) in rax.
pub const TOOL_CLOCK_STATE: u64 = 19;
/// clock_line: arg1 = OUT 72-byte buffer { len u64, 64 bytes },
/// arg2 = tab, arg3 = line index. The model hands the blob pre-formatted
/// TEXT (the blob has no division and no formatting) — one line per
/// static layout slot; an unused slot (e.g. an empty alarm row) returns
/// -EINVAL and the blob skips the draw. Returns len or -EINVAL / -EFAULT.
pub const TOOL_CLOCK_LINE: u64 = 20;
/// clock_tap: arg1 = x, arg2 = y, arg3 = surface height (i32 bit
/// patterns). The model hit-tests the tab band and the active tab's
/// buttons kernel-side. Returns 0 (misses are a no-op).
pub const TOOL_CLOCK_TAP: u64 = 21;

/// notes_state (7.5): no args. Returns the active view (0 = list,
/// 1 = editor) in rax.
pub const TOOL_NOTES_STATE: u64 = 22;
/// notes_line: arg1 = OUT 72-byte buffer { len u64, 64 bytes },
/// arg2 = view, arg3 = line index. Same text-lines protocol as the
/// clock: the list reads the SHARED store on every fetch, so agent-
/// created notes appear with no cache to go stale (gate 7). Returns
/// len or -EINVAL (unused slot) / -EFAULT.
pub const TOOL_NOTES_LINE: u64 = 23;
/// notes_tap: arg1 = x, arg2 = y, arg3 = packed surface dimensions
/// (width in the low u32, height in the high u32). The model hit-tests the
/// add button, scrolling controls, note rows, and editor save button.
pub const TOOL_NOTES_TAP: u64 = 24;
/// notes_key: arg1 = the key as a Unicode scalar value (UiEvent::Key's
/// payload). Editor-only: printable ASCII appends, Enter breaks the
/// line, Backspace deletes one char (UTF-8-safe). Returns 0.
pub const TOOL_NOTES_KEY: u64 = 25;

/// device_info_line: arg1 = OUT 72-byte buffer { len u64, 64 bytes },
/// arg3 = line index (arg2 is reserved for the shared text-slot emitter).
/// Rows are formatted from live kernel state.
pub const TOOL_DEVICE_INFO_LINE: u64 = 26;
/// notes_render: arg1 = OUT 88-byte render record, arg2 = packed surface
/// dimensions (width low u32, height high u32), arg3 = line index. The record
/// is { x i32, y i32, size u32, token u32, len u64, text[64] }.
/// The model owns responsive layout and scrolling; the app only draws it.
pub const TOOL_NOTES_RENDER: u64 = 27;
/// files_render: the shared 104-byte canvas protocol (apps::canvas). arg1 =
/// OUT record, arg2 = packed width/height, arg3 = dense operation index.
/// Returns 1 (text), 2 (rectangle), or 0 (end-of-frame); -EFAULT on bad OUT.
pub const TOOL_FILES_RENDER: u64 = 28;
/// files_tap: arg1 = x, arg2 = y, arg3 = packed surface width/height.
pub const TOOL_FILES_TAP: u64 = 29;
/// gallery_render: shared canvas protocol, identical arguments to files_render.
pub const TOOL_GALLERY_RENDER: u64 = 30;
/// gallery_tap: arg1 = x, arg2 = y, arg3 = packed surface width/height.
pub const TOOL_GALLERY_TAP: u64 = 31;
/// weather_render: shared canvas protocol, identical arguments to files_render.
pub const TOOL_WEATHER_RENDER: u64 = 32;
/// weather_tap: reload the provider; coordinates and dimensions are reserved.
pub const TOOL_WEATHER_TAP: u64 = 33;

/// navigate_to: arg1/arg2 = destination buffer + length (1..=64, UTF-8).
/// Runs seeded A*, updates the shared map UI, and returns its route generation.
pub const TOOL_NAVIGATE_TO: u64 = 34;

/// browser_render: draw the shared model directly into the caller's app-owned
/// SurfaceMut. No user buffers are accepted; Phase 2 glass remains kernel-side.
pub const TOOL_BROWSER_RENDER: u64 = 35;
/// browser_tap: arg1 = signed x, arg2 = signed y.
pub const TOOL_BROWSER_TAP: u64 = 36;
/// browser_key: arg1 = Unicode scalar, arg2 = Ctrl/Alt/Shift modifier bits.
pub const TOOL_BROWSER_KEY: u64 = 37;
/// browser_swipe: arg1 = packed x/y, arg2 = packed dx/dy (two i32 values each).
pub const TOOL_BROWSER_SWIPE: u64 = 38;

/// ai_chat_render: trusted direct drawing into the caller's app surface.
/// ai_chat_tap/key/swipe forward only scalar UiEvent data, never user pointers.
pub const TOOL_AI_CHAT_RENDER: u64 = 39;
pub const TOOL_AI_CHAT_TAP: u64 = 40;
pub const TOOL_AI_CHAT_KEY: u64 = 41;
pub const TOOL_AI_CHAT_SWIPE: u64 = 42;

/// memory_render/tap/key/swipe: the R4 Memory Browser uses the same scalar-only
/// direct-model protocol as Chat. Canonical records never cross the user ABI.
pub const TOOL_MEMORY_RENDER: u64 = 43;
pub const TOOL_MEMORY_TAP: u64 = 44;
pub const TOOL_MEMORY_KEY: u64 = 45;
pub const TOOL_MEMORY_SWIPE: u64 = 46;

/// Errno values (Linux numbering; returned negated, as is the kernel-side
/// syscall convention: -ENOSYS travels back in rax as-is).
const ENOSYS: isize = 38;
const EFAULT: isize = 14;
const EBADF: isize = 9;
const EINVAL: isize = 22;
const ENOMEM: isize = 12;
const ESRCH: isize = 3;
const ENOENT: isize = 2;
const EIO: isize = 5;
const ENOSPC: isize = 28;

/// Handler shape: six user register arguments (rdi, rsi, rdx, r10, r8, r9)
/// in, one signed return value out (negative = -errno).
type SyscallFn = fn(usize, usize, usize, usize, usize, usize) -> isize;

/// The syscall table, fixed-size and filled at compile time: dispatch is an
/// array index plus an Option unwrap — no registration pass to forget, no
/// runtime mutation to race. Unknown numbers return -ENOSYS.
const fn build_table() -> [Option<SyscallFn>; 256] {
    // Explicit element type: bare `[None; 256]` would infer the fn-ITEM
    // type of the first assignment (each fn item has a unique type) instead
    // of the fn-POINTER type — coercion happens only via the annotation.
    let mut table: [Option<SyscallFn>; 256] = [None; 256];
    table[SYS_HELLO as usize] = Some(sys_hello as SyscallFn);
    table[SYS_EXIT as usize] = Some(sys_exit as SyscallFn);
    table[SYS_WRITE as usize] = Some(sys_write as SyscallFn);
    table[SYS_YIELD as usize] = Some(sys_yield as SyscallFn);
    table[SYS_GS_CHECK as usize] = Some(sys_gs_check as SyscallFn);
    table[SYS_UI_SURFACE as usize] = Some(sys_ui_surface as SyscallFn);
    table[SYS_UI_PRESENT as usize] = Some(sys_ui_present as SyscallFn);
    table[SYS_UI_POLL_EVENT as usize] = Some(sys_ui_poll_event as SyscallFn);
    table[SYS_UI_TOKEN as usize] = Some(sys_ui_token as SyscallFn);
    table[SYS_UI_DRAW_TEXT as usize] = Some(sys_ui_draw_text as SyscallFn);
    table[SYS_TOOL as usize] = Some(sys_tool as SyscallFn);
    table
}
static SYSCALL_TABLE: [Option<SyscallFn>; 256] = build_table();

// ---------------------------------------------------------------------------
// Test introspection state
// ---------------------------------------------------------------------------

/// Test introspection: how many SYS_HELLO calls were observed.
static HELLO_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Exit code of the most recent SYS_EXIT (test introspection).
static LAST_EXIT_CODE: AtomicU64 = AtomicU64::new(0);

pub fn hello_count() -> usize {
    HELLO_COUNT.load(Ordering::Relaxed)
}

pub fn last_exit_code() -> u64 {
    LAST_EXIT_CODE.load(Ordering::Relaxed)
}

/// What SYS_WRITE accepted, in arrival order (capped). Capturing HERE —
/// inside the syscall, after validation — is deliberate: it tests exactly
/// what the syscall layer accepted, not the whole log pipeline, and unlike
/// the serial wire it can't be garbled by interleaved prints from other
/// tasks. A serial-loopback capture would prove "the log chain works";
/// this proves "SYS_WRITE validated and accepted these bytes", which is the
/// property under test.
static WRITE_CAPTURE: IrqSpinLock<Vec<u8>> = IrqSpinLock::new(Vec::new());
/// Tests reset the capture before use; the cap keeps a runaway test from
/// growing it without bound.
const CAPTURE_CAP: usize = 4096;

fn capture(bytes: &[u8]) {
    let mut cap = WRITE_CAPTURE.lock();
    if cap.len() + bytes.len() <= CAPTURE_CAP {
        cap.extend_from_slice(bytes);
    }
}

pub fn test_capture_reset() {
    WRITE_CAPTURE.lock().clear();
}

pub fn test_capture_bytes() -> Vec<u8> {
    WRITE_CAPTURE.lock().clone()
}

// ---------------------------------------------------------------------------
// The entry stub (asm — contract documented inline)
// ---------------------------------------------------------------------------

extern "C" {
    /// The SYSCALL entry stub (below). Referenced by address only.
    fn syscall_entry();
}

// The entry stub. Intel syntax, every instruction annotated.
//
// Frame slot map (u64 indices from the frame base = final rsp), also the
// contract syscall_dispatch_rust reads arguments through:
//   +0  r15        +5  r9  (arg5) +10 rbp
//   +1  r14        +6  r8  (arg4) +11 rbx
//   +2  r13        +7  rdx (arg2) +12 r11 (user RFLAGS)
//   +3  r12        +8  rdi (arg0) +13 rcx (user return RIP)
//   +4  r10 (arg3) +9  rsi (arg1) +14 user RSP
//
// GS protocol (5.5.6 — see task::KernelScratch for the full invariant):
// the CPU does NOT switch stacks or GS for us on SYSCALL, so entry is
// swapgs FIRST (before any instruction that could touch GS), then the stack
// switch through the per-task scratch at [gs:0]/[gs:8] — never a global
// static, so two user tasks can never cross-contaminate the park slot.
// Exit mirrors it: swapgs LAST, after every kernel access is done.
//
// 5.6.1 — the "stale GS pointer leak", reconsidered and DOWNGRADED.
// After the exit swapgs, IA32_KERNEL_GS_BASE keeps holding this task's
// kernel scratch address while the CPU is in ring 3. The 5.5 notes flagged
// that as an address leak and proposed a wrmsr(IA32_GS_BASE, 0) on every
// return-to-user path. Re-examined: rdmsr/wrmsr are PRIVILEGED (ring 0
// only), so ring-3 code has no instruction that can read either GS MSR —
// the value is observable only through a speculative-execution side
// channel, and this kernel's threat model does not include those yet (no
// untrusted binaries, single tenant). The scratch address is also just a
// heap pointer, not a KASLR secret: the kernel image base is fixed and
// the heap layout is deterministic in this build. The "fix" would cost
// one serializing wrmsr (~100+ cycles) on EVERY syscall exit and EVERY
// interrupt return to user — real cycles against a non-existent attack.
// Decision: no wrmsr; downgraded to "Part 6+ if a speculative-execution
// threat model emerges". Documented HERE because this stub (and the timer
// stub's exit swapgs) is where the fix would have lived.
core::arch::global_asm!(
    r#"
.global syscall_entry
syscall_entry:
    # SYSCALL entry contract: rcx = user return RIP, r11 = user RFLAGS,
    # rsp = USER rsp (no stack switch by the CPU!), IF/TF/DF cleared by
    # FMASK. CS = STAR[47:32] = 0x08; SS becomes STAR[47:32]+8 = 0x10 — the
    # KERNEL DATA segment: SYSCALL loads it with a flat descriptor cache (no
    # GDT lookup), and because the GDT puts kernel data at kernel_CS+8 (the
    # Linux layout), the selector ALSO stays valid wherever it leaks to —
    # switch_context does not swap SS (see gdt.rs for the full story).
    swapgs                              # FIRST: GS_BASE user(0) <-> kernel
                                        # scratch. Before this, NO gs access.
    mov qword ptr gs:[8], rsp           # park user RSP in the per-task
                                        # KernelScratch (never a global!)
    mov rsp, qword ptr gs:[0]           # the RUNNING task's kernel stack top
    push qword ptr gs:[8]               # frame[+14]: user RSP
    push rcx                            # frame[+13]: user return RIP
    push r11                            # frame[+12]: user RFLAGS
    push rbx                            # callee-saved + argument regs
    push rbp
    push rsi
    push rdi
    push rdx
    push r8
    push r9
    push r10
    push r12
    push r13
    push r14
    push r15                                # frame[+0]
    mov rdi, rax                            # C arg0: syscall number
    mov rsi, rsp                            # C arg1: frame pointer
    mov rbp, rsp                            # keep the frame in a callee-saved
                                            # register: handlers may
                                            # switch_context away and back
    and rsp, -16                            # SysV alignment at the call
    call syscall_dispatch_rust              # rax = return value
    mov rsp, rbp                            # unwind to the frame
    pop r15
    pop r14
    pop r13
    pop r12
    pop r10
    pop r9
    pop r8
    pop rdx
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    pop r11                                 # user RFLAGS for sysretq
    pop rcx                                 # user return RIP for sysretq
    mov rsp, [rsp]                          # back on the user stack — GS no
                                            # longer needed from here
    swapgs                                  # LAST: back to the user-context
                                            # GS invariant (GS=0, KERNEL=
                                            # this task's scratch)
    sysretq                                 # RCX -> RIP, R11 -> RFLAGS,
                                            # CS/SS derived from STAR[63:48]
"#
);

/// Frame slot indices (u64s from the base) — the stub's push order above.
const FR_R10: u64 = 4;
const FR_R8: u64 = 6;
const FR_RDX: u64 = 7;
const FR_RDI: u64 = 8;
const FR_RSI: u64 = 9;
const FR_R9: u64 = 5;
const FR_RCX: u64 = 13;

/// Low canonical half only: user RIPs must be < 2^47. (Anything in
/// [2^47, 2^64 - 2^47] is non-canonical; the high half is kernel territory.)
fn is_canonical_user(addr: u64) -> bool {
    addr < 0x0000_8000_0000_0000
}

/// Rust half of the syscall path. Called by the stub with the syscall number
/// and the saved frame; returns the value placed in the user's rax.
///
/// The canonical-RIP check happens HERE, in the dispatcher and not in the
/// stub, because a non-canonical RCX makes sysretq #GP with the kernel
/// stack half-torn down — a silent double-fault machine. Killing the task
/// from Rust keeps the failure explainable.
#[no_mangle]
extern "C" fn syscall_dispatch_rust(number: u64, frame: *const u64) -> u64 {
    // SAFETY: `frame` points at the stub's save block on the current task's
    // kernel stack; slot indices are the stub's documented layout. Reads
    // only — user register state is restored by the stub, not written here.
    let f = |slot: u64| unsafe { *frame.add(slot as usize) };

    let user_rip = f(FR_RCX);
    if !is_canonical_user(user_rip) {
        serial::_print(format_args!(
            "syscall: non-canonical return RIP {:#x} — killing task\n",
            user_rip
        ));
        scheduler::task_exit(); // -> !
    }

    let args = (
        f(FR_RDI) as usize,
        f(FR_RSI) as usize,
        f(FR_RDX) as usize,
        f(FR_R10) as usize,
        f(FR_R8) as usize,
        f(FR_R9) as usize,
    );

    // Numbers above 255 are not in the table at all; numbers inside it that
    // have no handler are None. Both are -ENOSYS.
    match SYSCALL_TABLE.get(number as usize).copied().flatten() {
        Some(handler) => {
            let ret = handler(args.0, args.1, args.2, args.3, args.4, args.5);
            // Negative return values (-errno) pass through unchanged; the
            // sysret path sets rax to the bit pattern as-is.
            ret as u64
        }
        None => (-ENOSYS) as u64,
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

fn sys_hello(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    HELLO_COUNT.fetch_add(1, Ordering::Relaxed);
    // Raw serial: the hello probe predates the log-lock audit and must stay
    // dependency-free for the 5.3 tests.
    serial::_print(format_args!("[user] hello from ring 3\n"));
    0
}

fn sys_exit(code: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    LAST_EXIT_CODE.store(code as u64, Ordering::Relaxed);
    // Records the code in the Task struct, marks it Dead, and switches
    // away; never returns here. The syscall frame parks on the task's own
    // kernel stack and is simply never resumed — same discipline as the
    // tick preemption.
    scheduler::task_exit_with_code(code as i64)
}

fn sys_yield(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    // Cooperative yield straight into the scheduler. The current task parks
    // inside this handler (its syscall frame waits underneath on its kernel
    // stack) and resumes here when picked again; the 0 then travels back
    // through the stub into the user's rax.
    scheduler::yield_now();
    0
}

/// 5.5.6 test hook: prove the swapgs protocol end-to-end. After the entry
/// swapgs, GS_BASE must be the CURRENT task's KernelScratch, so [gs:0] must
/// equal that task's kernel stack top. Two different tasks must each see
/// their OWN value — cross-contamination returns -EINVAL.
fn sys_gs_check(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    let gs0: u64;
    // SAFETY: read-only gs-relative load. In syscall context GS_BASE is the
    // running task's KernelScratch (entry swapgs + scheduler invariant), so
    // [gs:0] is a valid, mapped qword.
    unsafe {
        core::arch::asm!("mov {}, qword ptr gs:[0]", out(reg) gs0, options(nomem, nostack, preserves_flags))
    };
    if gs0 == scheduler::current_task_kernel_stack_top() {
        0
    } else {
        -EINVAL
    }
}

/// fd 1 = the kernel log chain. Any other descriptor is -EBADF: there is no
/// file table yet, so this is a capability check, not a filesystem lookup.
const FD_LOG: usize = 1;

/// Upper bound on one SYS_WRITE: a syscall must never allocate unbounded
/// kernel memory (the copy below is a heap Vec). Bigger writes are a
/// userspace loop's job — chunk them. 64 KiB is far beyond anything the
/// console tests need and small enough to be OOM-harmless.
const MAX_WRITE_LEN: usize = 64 * 1024;

/// Upper end of the low canonical half: user pointers must live below it.
/// (High-half addresses are kernel territory; non-canonical ones fault.)
const USER_ADDR_LIMIT: u64 = 0x0000_8000_0000_0000;

fn sys_write(fd: usize, buf: usize, len: usize, _: usize, _: usize, _: usize) -> isize {
    if fd != FD_LOG {
        return -EBADF;
    }
    // len == 0 returns BEFORE any pointer arithmetic: a zero-length write
    // touches no memory, whatever buf says (POSIX agrees).
    if len == 0 {
        return 0;
    }
    if len > MAX_WRITE_LEN {
        return -EINVAL;
    }
    // Overflow check first: buf + len must not wrap.
    let Some(end) = buf.checked_add(len) else {
        return -EFAULT;
    };
    // User-half gate. `end` bounds `buf`, so this rejects both.
    if end as u64 > USER_ADDR_LIMIT {
        return -EFAULT;
    }

    // Pre-validate EVERY page of [buf, end) before copying a single byte.
    // The check is PRESENT **and** USER_ACCESSIBLE — the U/S bit is the
    // whole point: kernel-half addresses are PRESENT in the shared 5.3 page
    // table but supervisor-only, so a PRESENT-only check would "validate"
    // kernel memory for a ring-3 reader. (Pre-validate rather than
    // copy-as-you-validate: a mid-copy fault would leave a PARTIAL write on
    // the wire — see the design-decisions section.)
    {
        let mut alloc = crate::memory::FRAME_ALLOCATOR.lock();
        let mapper = Mapper::for_current(&mut alloc);
        let mask = !(FRAME_SIZE as u64 - 1);
        let first = buf as u64 & mask;
        let last = (end - 1) as u64 & mask;
        let mut page = first;
        loop {
            match mapper.translate(VirtAddr::new(page)) {
                Some((_, flags))
                    if flags.contains(PageFlags::PRESENT)
                        && flags.contains(PageFlags::USER_ACCESSIBLE) => {}
                _ => return -EFAULT,
            }
            if page == last {
                break;
            }
            page += FRAME_SIZE as u64;
        }
        // Lock (and the mapper borrowing it) drop HERE, before the heap
        // allocation below: heap growth takes the frame-allocator lock, and
        // it is a plain SpinLock — holding it across the Vec alloc could
        // self-deadlock.
    }

    let mut kbuf = alloc::vec![0u8; len];
    // SAFETY: every page of [buf, end) was just validated PRESENT + USER on
    // the CURRENT address space, and the syscall path runs with IF=0 on a
    // single CPU — no other task can run (let alone unmap anything) between
    // the validation and this copy, so there is no TOCTOU window.
    unsafe {
        core::ptr::copy_nonoverlapping(buf as *const u8, kbuf.as_mut_ptr(), len);
    }

    // Accepted: mirror to the test capture first (that's the audited
    // channel), then write to the log chain. The log locks are IrqSpinLocks
    // (5.4): a print holder runs with IF=0 and can never be preempted
    // mid-print, so a SYS_WRITE from another task cannot deadlock on a lock
    // whose holder was switched out.
    capture(&kbuf);
    crate::print!("{}", alloc::string::String::from_utf8_lossy(&kbuf));
    len as isize
}

// ---------------------------------------------------------------------------
// UI substrate handlers (6.1) — the app-side ABI
// ---------------------------------------------------------------------------

/// Validate that [buf, buf+len) lies in the user half and is PRESENT +
/// USER_ACCESSIBLE on the CURRENT address space. Shared by the UI
/// handlers that touch user memory (same discipline as SYS_WRITE).
fn validate_user_range(buf: usize, len: usize) -> bool {
    let Some(end) = buf.checked_add(len) else {
        return false;
    };
    if end as u64 > USER_ADDR_LIMIT {
        return false;
    }
    if len == 0 {
        return true;
    }
    let mut alloc = crate::memory::FRAME_ALLOCATOR.lock();
    let mapper = Mapper::for_current(&mut alloc);
    let mask = !(FRAME_SIZE as u64 - 1);
    let first = buf as u64 & mask;
    let last = (end - 1) as u64 & mask;
    let mut page = first;
    loop {
        match mapper.translate(VirtAddr::new(page)) {
            Some((_, flags))
                if flags.contains(PageFlags::PRESENT)
                    && flags.contains(PageFlags::USER_ACCESSIBLE) => {}
            _ => return false,
        }
        if page == last {
            break;
        }
        page += FRAME_SIZE as u64;
    }
    true
}

/// SYS_UI_SURFACE: alias the app's surface frames into its own P4 at
/// scheduler::USER_SURFACE_BASE and hand back { va, w, h }. The frames
/// are owned by the app record (the reaper's exclusion range covers the
/// alias leaves); mapping is idempotent — a re-request after a relayout
/// just fills any missing pages.
fn sys_ui_surface(buf: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    if !validate_user_range(buf, 24) {
        return -EFAULT;
    }
    let Some(alias) = crate::ui::app::surface_alias_request(scheduler::current_id()) else {
        return -ESRCH;
    };
    crate::ui::app::note_progress(scheduler::current_id()); // 6.7 watchdog liveness
    {
        let mut alloc = crate::memory::FRAME_ALLOCATOR.lock();
        let mut mapper = Mapper::for_current(&mut alloc);
        for (i, phys) in alias.frames.iter().enumerate() {
            let va = scheduler::USER_SURFACE_BASE + (i as u64) * FRAME_SIZE as u64;
            if mapper.translate(VirtAddr::new(va)).is_some() {
                continue; // already aliased (idempotent re-request)
            }
            if mapper
                .map_to(
                    VirtAddr::new(va),
                    PhysAddr::new(*phys),
                    PageFlags::PRESENT
                        | PageFlags::WRITABLE
                        | PageFlags::USER_ACCESSIBLE
                        | PageFlags::NO_EXECUTE,
                )
                .is_err()
            {
                return -ENOMEM;
            }
        }
    }
    let info: [u64; 3] = [
        scheduler::USER_SURFACE_BASE,
        alias.w as u64,
        alias.h as u64,
    ];
    // SAFETY: [buf, buf+24) was validated PRESENT+USER on this address
    // space; single-CPU syscall context, no TOCTOU window (SYS_WRITE
    // argues the same). info is a 24-byte stack value.
    unsafe {
        core::ptr::copy_nonoverlapping(info.as_ptr() as *const u8, buf as *mut u8, 24);
    }
    0
}

/// SYS_UI_PRESENT: the app finished drawing `rect` — damage it. The
/// compositor clips to the visible frame, so an out-of-bounds rect
/// degrades to a (smaller) valid one instead of an error (§9: user input
/// — even from our own apps — never gets to panic the kernel).
fn sys_ui_present(x: usize, y: usize, w: usize, h: usize, _: usize, _: usize) -> isize {
    let Some(window) = crate::ui::app::window_of_task(scheduler::current_id()) else {
        return -ESRCH;
    };
    crate::ui::app::note_progress(scheduler::current_id()); // 6.7 watchdog liveness
    crate::ui::compositor::damage_window(
        window,
        crate::ui::compositor::Rect::new(x as i32, y as i32, w as u32, h as u32),
    );
    0
}

/// SYS_UI_POLL_EVENT: pop the caller-app's oldest pending UiEvent into
/// the user buffer. The app check comes FIRST so a non-app caller gets
/// -ESRCH regardless of what garbage it passed as a pointer.
fn sys_ui_poll_event(buf: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    if crate::ui::app::window_of_task(scheduler::current_id()).is_none() {
        return -ESRCH;
    }
    if !validate_user_range(buf, 24) {
        return -EFAULT;
    }
    // Even an EMPTY poll is proof of life: the 6.7 watchdog only kills
    // apps that go completely silent.
    crate::ui::app::note_progress(scheduler::current_id());
    let Some(ev) = crate::ui::app::poll_event_for_task(scheduler::current_id()) else {
        return 0; // app, but queue empty
    };
    let encoded = ev.encode();
    // SAFETY: [buf, buf+24) was validated PRESENT+USER on this address
    // space; single-CPU syscall context, no TOCTOU window (sys_ui_surface
    // argues the same). encoded is a 24-byte stack value.
    unsafe {
        core::ptr::copy_nonoverlapping(encoded.as_ptr() as *const u8, buf as *mut u8, 24);
    }
    1
}

/// SYS_UI_TOKEN: resolve a semantic token through the live settings.
fn sys_ui_token(raw: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> isize {
    crate::ui::app::note_progress(scheduler::current_id()); // 6.7 watchdog liveness
    match crate::ui::theme::token_from_raw(raw as u64) {
        Some(token) => crate::ui::settings::token_color(token) as isize,
        None => -EINVAL,
    }
}

/// Longest single text run an app may draw per call. Strings are copied
/// onto the STACK (no heap on the syscall path), so the cap is the honest
/// bound; longer text is the app's loop — same answer as MAX_WRITE_LEN.
const MAX_DRAW_TEXT_LEN: usize = 64;

/// SYS_UI_DRAW_TEXT: validate everything (caller is an app, buffer mapped
/// user-writable, size class + token known, bytes printable ASCII), then
/// render into the app-owned surface through the compositor's locked
/// view. Drawing does NOT damage: the app presents when its frame is
/// ready (damage discipline stays with SYS_UI_PRESENT).
fn sys_ui_draw_text(
    x: usize,
    y: usize,
    size: usize,
    token: usize,
    buf: usize,
    len: usize,
) -> isize {
    let Some(window) = crate::ui::app::window_of_task(scheduler::current_id()) else {
        return -ESRCH;
    };
    crate::ui::app::note_progress(scheduler::current_id()); // 6.7 watchdog liveness
    if len == 0 || len > MAX_DRAW_TEXT_LEN {
        return -EINVAL;
    }
    if !validate_user_range(buf, len) {
        return -EFAULT;
    }
    let Some(size) = crate::ui::font_ui::FontSize::from_raw(size as u64) else {
        return -EINVAL;
    };
    let Some(token) = crate::ui::theme::token_from_raw(token as u64) else {
        return -EINVAL;
    };
    let mut tmp = [0u8; MAX_DRAW_TEXT_LEN];
    // SAFETY: [buf, buf+len) was just validated PRESENT+USER on the CURRENT
    // address space; single-CPU syscall context, no TOCTOU window (the
    // sys_write handler argues the same). len <= tmp.len() by the check above.
    unsafe {
        core::ptr::copy_nonoverlapping(buf as *const u8, tmp.as_mut_ptr(), len);
    }
    // The renderer would substitute '?' for non-printables — but an app
    // sending control bytes is a BUG in the app, and the ABI says so
    // (-EINVAL) instead of silently rendering garbage (§9).
    if tmp[..len].iter().any(|b| !(0x20..=0x7e).contains(b)) {
        return -EINVAL;
    }
    // Verified ASCII above is always valid UTF-8; let-else, never unwrap.
    let Ok(text) = core::str::from_utf8(&tmp[..len]) else {
        return -EINVAL;
    };
    let color = crate::ui::settings::token_color(token);
    // Coordinates are signed (text may hang off any edge — the renderer
    // clips); they travel as two's-complement bit patterns in the ABI.
    match crate::ui::compositor::with_window_surface(window, |s| {
        crate::ui::text::draw_text(
            s,
            x as i32,
            y as i32,
            size,
            crate::ui::font_ui::Weight::Medium,
            color,
            text,
        )
    }) {
        Some(_) => 0,
        None => -ESRCH, // window died between the check and the draw
    }
}

// ---------------------------------------------------------------------------
// The tool channel handler (Part 7.9)
// ---------------------------------------------------------------------------

/// Text bounds: app names and search queries are short; note text is the
/// notes store's own cap. Stack buffers, no heap — the same discipline
/// as MAX_DRAW_TEXT_LEN.
const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_TOOL_TEXT_LEN: usize = 1024; // == apps::notes_store::NOTE_CAP

/// The search OUT protocol is fixed: 8 records of 64 bytes (8 u64s:
/// kind, id, title_len, then 40 title bytes), matching
/// agent::tools::MAX_SEARCH_RESULTS.
const SEARCH_RECORDS: usize = 8;
const SEARCH_RECORD_SIZE: usize = 64;
const SEARCH_TITLE_CAP: usize = 40;

/// Copy and UTF-8-ready a user string onto the stack. The cap is const
/// per call site; validation is the shared PRESENT+USER walk.
fn copy_tool_string<const CAP: usize>(buf: usize, len: usize) -> Result<([u8; CAP], usize), isize> {
    if len == 0 || len > CAP {
        return Err(-EINVAL);
    }
    if !validate_user_range(buf, len) {
        return Err(-EFAULT);
    }
    let mut tmp = [0u8; CAP];
    // SAFETY: [buf, buf+len) was just validated PRESENT+USER on the
    // CURRENT address space; single-CPU syscall context, no TOCTOU
    // window (the sys_write handler argues the same). len <= CAP above.
    unsafe {
        core::ptr::copy_nonoverlapping(buf as *const u8, tmp.as_mut_ptr(), len);
    }
    Ok((tmp, len))
}

/// Shared canvas-output path for the thin native apps. The kernel model owns
/// layout; this helper owns user-range validation, rectangle clipping, and the
/// stable byte encoding. Returning zero is a normal end-of-frame, not an error.
fn sys_canvas_render(
    out: usize,
    dimensions: usize,
    index: usize,
    render: fn(i32, i32, u64) -> Option<crate::apps::canvas::CanvasOp>,
) -> isize {
    use crate::apps::canvas;
    if !validate_user_range(out, canvas::RECORD_SIZE) {
        return -EFAULT;
    }
    let width = dimensions as u32 as i32;
    let height = (dimensions >> 32) as u32 as i32;
    let Some(op) = render(width, height, index as u64) else {
        return 0;
    };
    let mut record = [0u8; canvas::RECORD_SIZE];
    let kind = canvas::encode(canvas::clipped(op, width, height), &mut record);
    // SAFETY: validation above covers the complete userspace output record;
    // single-CPU syscall context leaves no user-memory TOCTOU window.
    unsafe {
        core::ptr::copy_nonoverlapping(record.as_ptr(), out as *mut u8, record.len());
    }
    kind as isize
}

/// SYS_TOOL (7.9): route to the shared tool layer. The app gate comes
/// FIRST — the agent and the terminal are kernel-side and call
/// agent::tools directly, so a non-app caller is always -ESRCH,
/// regardless of what else it passed.
fn sys_tool(tool: usize, arg1: usize, arg2: usize, arg3: usize, _: usize, _: usize) -> isize {
    use crate::agent::tools::{self, ToolError};
    let Some(window) = crate::ui::app::window_of_task(scheduler::current_id()) else {
        return -ESRCH;
    };
    crate::ui::app::note_progress(scheduler::current_id()); // 6.7 watchdog liveness
    match tool as u64 {
        TOOL_OPEN_APP => {
            let (tmp, len) = match copy_tool_string::<MAX_TOOL_NAME_LEN>(arg1, arg2) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let Ok(name) = core::str::from_utf8(&tmp[..len]) else {
                return -EINVAL;
            };
            match tools::open_app(name) {
                Ok(window) => window as isize,
                Err(ToolError::NoSuchApp) => -ENOENT,
                Err(_) => -EIO,
            }
        }
        TOOL_SET_THEME => {
            let theme = match arg1 {
                0 => crate::ui::theme::Theme::Dark,
                1 => crate::ui::theme::Theme::Light,
                _ => return -EINVAL,
            };
            let _ = tools::set_theme(theme);
            0
        }
        TOOL_SET_ACCENT => {
            let accent = match arg1 {
                0 => crate::ui::theme::Accent::Coral,
                1 => crate::ui::theme::Accent::Blue,
                2 => crate::ui::theme::Accent::Green,
                _ => return -EINVAL,
            };
            let _ = tools::set_accent(accent);
            0
        }
        TOOL_NOTE => {
            let (tmp, len) = match copy_tool_string::<MAX_TOOL_TEXT_LEN>(arg1, arg2) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let Ok(text) = core::str::from_utf8(&tmp[..len]) else {
                return -EINVAL;
            };
            match tools::note(text) {
                Ok(id) => id as isize,
                Err(_) => -ENOSPC,
            }
        }
        TOOL_SEARCH => {
            let (tmp, len) = match copy_tool_string::<MAX_TOOL_NAME_LEN>(arg1, arg2) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let Ok(query) = core::str::from_utf8(&tmp[..len]) else {
                return -EINVAL;
            };
            // Fixed OUT protocol: room for all 8 records, or nothing.
            if !validate_user_range(arg3, SEARCH_RECORDS * SEARCH_RECORD_SIZE) {
                return -EFAULT;
            }
            let results = tools::search(query);
            let mut out = [0u8; SEARCH_RECORDS * SEARCH_RECORD_SIZE];
            for (i, r) in results.iter().enumerate() {
                let rec = &mut out[i * SEARCH_RECORD_SIZE..(i + 1) * SEARCH_RECORD_SIZE];
                let (kind, id, title) = match r {
                    crate::agent::SearchResult::App { index, name } => {
                        (1u64, *index as u64, *name)
                    }
                    crate::agent::SearchResult::Note { id, title } => {
                        (2u64, *id as u64, title.as_str())
                    }
                };
                // Truncate at the cap on a CHAR BOUNDARY — never split a
                // multi-byte sequence (the notes store argues the same).
                let mut tlen = title.len().min(SEARCH_TITLE_CAP);
                while !title.is_char_boundary(tlen) {
                    tlen -= 1;
                }
                rec[0..8].copy_from_slice(&kind.to_le_bytes());
                rec[8..16].copy_from_slice(&id.to_le_bytes());
                rec[16..24].copy_from_slice(&(tlen as u64).to_le_bytes());
                rec[24..24 + tlen].copy_from_slice(&title.as_bytes()[..tlen]);
            }
            // SAFETY: the full 512-byte range was validated PRESENT+USER
            // above; single-CPU syscall context, no TOCTOU window.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg3 as *mut u8, out.len());
            }
            results.len() as isize
        }
        TOOL_NAVIGATE_TO => {
            let (tmp, len) = match copy_tool_string::<MAX_TOOL_NAME_LEN>(arg1, arg2) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let Ok(destination) = core::str::from_utf8(&tmp[..len]) else {
                return -EINVAL;
            };
            match tools::navigate_to(destination) {
                Ok(update) => update.generation as isize,
                Err(ToolError::NavigationFailed) => -ENOENT,
                Err(_) => -EIO,
            }
        }
        TOOL_BROWSER_RENDER => {
            match crate::ui::compositor::with_window_surface(window, |surface| {
                crate::apps::browser::runtime::render(surface);
            }) {
                Some(()) => 0,
                None => -EIO,
            }
        }
        TOOL_BROWSER_TAP => {
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::browser::runtime::handle_event(
                crate::ui::app::UiEvent::Tap {
                    x: arg1 as i32,
                    y: arg2 as i32,
                },
                width,
                height,
            );
            crate::apps::browser::runtime::take_close_request() as isize
        }
        TOOL_BROWSER_KEY => {
            let Ok(raw) = u32::try_from(arg1) else {
                return -EINVAL;
            };
            let Some(key) = char::from_u32(raw) else {
                return -EINVAL;
            };
            if arg2 & !7 != 0 {
                return -EINVAL;
            }
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::browser::runtime::handle_event(
                crate::ui::app::UiEvent::KeyMod {
                    key,
                    ctrl: arg2 & 1 != 0,
                    alt: arg2 & 2 != 0,
                    shift: arg2 & 4 != 0,
                },
                width,
                height,
            );
            crate::apps::browser::runtime::take_close_request() as isize
        }
        TOOL_BROWSER_SWIPE => {
            let unpack = |packed: usize| {
                (packed as u32 as i32, (packed >> 32) as u32 as i32)
            };
            let (x, y) = unpack(arg1);
            let (dx, dy) = unpack(arg2);
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::browser::runtime::handle_event(
                crate::ui::app::UiEvent::Swipe { x, y, dx, dy },
                width,
                height,
            );
            crate::apps::browser::runtime::take_close_request() as isize
        }
        TOOL_AI_CHAT_RENDER => {
            match crate::ui::compositor::with_window_surface(window, |surface| {
                crate::apps::ai_chat::render(surface);
            }) {
                Some(()) => 0,
                None => -EIO,
            }
        }
        TOOL_AI_CHAT_TAP => {
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::ai_chat::handle_event(
                crate::ui::app::UiEvent::Tap {
                    x: arg1 as i32,
                    y: arg2 as i32,
                },
                width,
                height,
            );
            0
        }
        TOOL_AI_CHAT_KEY => {
            let Ok(raw) = u32::try_from(arg1) else {
                return -EINVAL;
            };
            let Some(key) = char::from_u32(raw) else {
                return -EINVAL;
            };
            if arg2 & !7 != 0 {
                return -EINVAL;
            }
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::ai_chat::handle_event(
                crate::ui::app::UiEvent::KeyMod {
                    key,
                    ctrl: arg2 & 1 != 0,
                    alt: arg2 & 2 != 0,
                    shift: arg2 & 4 != 0,
                },
                width,
                height,
            );
            0
        }
        TOOL_AI_CHAT_SWIPE => {
            let unpack = |packed: usize| {
                (packed as u32 as i32, (packed >> 32) as u32 as i32)
            };
            let (x, y) = unpack(arg1);
            let (dx, dy) = unpack(arg2);
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::ai_chat::handle_event(
                crate::ui::app::UiEvent::Swipe { x, y, dx, dy },
                width,
                height,
            );
            0
        }
        TOOL_MEMORY_RENDER => {
            match crate::ui::compositor::with_window_surface(window, |surface| {
                crate::apps::memory::render(surface);
            }) {
                Some(()) => 0,
                None => -EIO,
            }
        }
        TOOL_MEMORY_TAP => {
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::memory::handle_event(
                crate::ui::app::UiEvent::Tap {
                    x: arg1 as i32,
                    y: arg2 as i32,
                },
                width,
                height,
            );
            0
        }
        TOOL_MEMORY_KEY => {
            let Ok(raw) = u32::try_from(arg1) else {
                return -EINVAL;
            };
            let Some(key) = char::from_u32(raw) else {
                return -EINVAL;
            };
            if arg2 & !7 != 0 {
                return -EINVAL;
            }
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::memory::handle_event(
                crate::ui::app::UiEvent::KeyMod {
                    key,
                    ctrl: arg2 & 1 != 0,
                    alt: arg2 & 2 != 0,
                    shift: arg2 & 4 != 0,
                },
                width,
                height,
            );
            0
        }
        TOOL_MEMORY_SWIPE => {
            let unpack = |packed: usize| {
                (packed as u32 as i32, (packed >> 32) as u32 as i32)
            };
            let (x, y) = unpack(arg1);
            let (dx, dy) = unpack(arg2);
            let Some((width, height)) = crate::ui::compositor::with_window_surface(
                window,
                |surface| (surface.width as i32, surface.height as i32),
            ) else {
                return -EIO;
            };
            crate::apps::memory::handle_event(
                crate::ui::app::UiEvent::Swipe { x, y, dx, dy },
                width,
                height,
            );
            0
        }
        TOOL_TERM_KEY => {
            let Ok(v) = u32::try_from(arg1) else {
                return -EINVAL;
            };
            let Some(c) = char::from_u32(v) else {
                return -EINVAL;
            };
            crate::apps::terminal_model::key(c);
            0
        }
        TOOL_TERM_LAYOUT => {
            if !validate_user_range(arg1, 16) {
                return -EFAULT;
            }
            let count = crate::apps::terminal_model::scroll_count() as u64;
            let (_, input_len) = crate::apps::terminal_model::input_line();
            let out: [u64; 2] = [count, input_len as u64];
            // SAFETY: the full 16-byte range was validated PRESENT+USER
            // above; single-CPU syscall context, no TOCTOU window.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, arg1 as *mut u8, 16);
            }
            0
        }
        TOOL_TERM_LINE => {
            if !validate_user_range(arg2, 72) {
                return -EFAULT;
            }
            let count = crate::apps::terminal_model::scroll_count();
            // Index == scroll_count addresses the input line being edited.
            let fetched = if arg1 == count {
                Some(crate::apps::terminal_model::input_line())
            } else {
                crate::apps::terminal_model::line(arg1)
            };
            let Some((bytes, len)) = fetched else {
                return -EINVAL;
            };
            let mut out = [0u8; 72];
            out[0..8].copy_from_slice(&(len as u64).to_le_bytes());
            out[8..8 + len].copy_from_slice(&bytes[..len]);
            // SAFETY: the full 72-byte range was validated PRESENT+USER
            // above; single-CPU syscall context, no TOCTOU window.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg2 as *mut u8, 72);
            }
            len as isize
        }
        TOOL_SETTINGS_GET => {
            let Ok(key) = crate::ui::settings::Key::from_raw(arg1 as u64) else {
                return -EINVAL;
            };
            match crate::ui::settings::get(key) {
                // The enum discriminants ARE the raw protocol (Dark=0,
                // Light=1; Coral/Blue/Green=0/1/2) — theme.rs pins both.
                crate::ui::settings::Value::Theme(t) => t as isize,
                crate::ui::settings::Value::Accent(a) => a as isize,
                crate::ui::settings::Value::Bool(b) => b as isize,
            }
        }
        TOOL_SET_REDUCED_MOTION => {
            let v = match arg1 {
                0 => false,
                1 => true,
                _ => return -EINVAL,
            };
            let _ = crate::ui::settings::set_reduced_motion_with_repaint(v);
            0
        }
        TOOL_SET_SOUND => {
            let v = match arg1 {
                0 => false,
                1 => true,
                _ => return -EINVAL,
            };
            let _ = crate::ui::settings::set(
                crate::ui::settings::Key::Sound,
                crate::ui::settings::Value::Bool(v),
            );
            0
        }
        TOOL_CALC_DISPLAY => {
            if !validate_user_range(arg2, 72) {
                return -EFAULT;
            }
            let (bytes, len) = crate::apps::calc_model::display();
            let mut out = [0u8; 72];
            out[0..8].copy_from_slice(&(len as u64).to_le_bytes());
            out[8..8 + len].copy_from_slice(&bytes[..len]);
            // SAFETY: the full 72-byte range was validated PRESENT+USER
            // above; single-CPU syscall context, no TOCTOU window.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg2 as *mut u8, 72);
            }
            len as isize
        }
        TOOL_CALC_STATE => crate::apps::calc_model::scientific() as isize,
        TOOL_CALC_TAP => {
            // Coordinates are signed; they travel as two's-complement bit
            // patterns (same convention as SYS_UI_DRAW_TEXT / UiEvent).
            crate::apps::calc_model::tap(arg1 as i32, arg2 as i32);
            0
        }
        TOOL_CLOCK_STATE => crate::apps::clock_model::tab() as isize,
        TOOL_CLOCK_LINE => {
            if !validate_user_range(arg1, 72) {
                return -EFAULT;
            }
            let Some((bytes, len)) =
                crate::apps::clock_model::line(arg2 as u8, arg3 as u64)
            else {
                return -EINVAL;
            };
            let mut out = [0u8; 72];
            out[0..8].copy_from_slice(&(len as u64).to_le_bytes());
            out[8..8 + len].copy_from_slice(&bytes[..len]);
            // SAFETY: the full 72-byte range was validated PRESENT+USER
            // above; single-CPU syscall context, no TOCTOU window.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg1 as *mut u8, 72);
            }
            len as isize
        }
        TOOL_CLOCK_TAP => {
            // x, y, and the surface height as i32 bit patterns (the tab
            // band is bottom-anchored, so the model needs the height).
            crate::apps::clock_model::tap(arg1 as i32, arg2 as i32, arg3 as i32);
            0
        }
        TOOL_NOTES_STATE => crate::apps::notes_model::view() as isize,
        TOOL_NOTES_LINE => {
            if !validate_user_range(arg1, 72) {
                return -EFAULT;
            }
            let Some((bytes, len)) =
                crate::apps::notes_model::line(arg2 as u8, arg3 as u64)
            else {
                return -EINVAL;
            };
            let mut out = [0u8; 72];
            out[0..8].copy_from_slice(&(len as u64).to_le_bytes());
            out[8..8 + len].copy_from_slice(&bytes[..len]);
            // SAFETY: the full 72-byte range was validated PRESENT+USER
            // above; single-CPU syscall context, no TOCTOU window.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg1 as *mut u8, 72);
            }
            len as isize
        }
        TOOL_NOTES_TAP => {
            crate::apps::notes_model::tap_layout(
                arg1 as i32,
                arg2 as i32,
                arg3 as u32 as i32,
                (arg3 >> 32) as u32 as i32,
            );
            0
        }
        TOOL_NOTES_KEY => {
            // Same scalar-value convention as TOOL_TERM_KEY.
            if let Some(c) = u32::try_from(arg1).ok().and_then(char::from_u32) {
                crate::apps::notes_model::key(c);
            }
            0
        }
        TOOL_DEVICE_INFO_LINE => {
            if !validate_user_range(arg1, 72) {
                return -EFAULT;
            }
            let Some((bytes, len)) = crate::ui::device_info::line(arg3 as u64) else {
                return -EINVAL;
            };
            let mut out = [0u8; 72];
            out[0..8].copy_from_slice(&(len as u64).to_le_bytes());
            out[8..8 + len].copy_from_slice(&bytes[..len]);
            // SAFETY: validation above covers the complete userspace output.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg1 as *mut u8, 72);
            }
            len as isize
        }
        TOOL_NOTES_RENDER => {
            if !validate_user_range(arg1, 88) {
                return -EFAULT;
            }
            let Some(line) = crate::apps::notes_model::render_line(
                arg2 as u32 as i32,
                (arg2 >> 32) as u32 as i32,
                arg3 as u64,
            ) else {
                return -EINVAL;
            };
            let mut out = [0u8; 88];
            out[0..4].copy_from_slice(&line.x.to_le_bytes());
            out[4..8].copy_from_slice(&line.y.to_le_bytes());
            out[8..12].copy_from_slice(&(line.size as u32).to_le_bytes());
            out[12..16].copy_from_slice(&(line.token as u32).to_le_bytes());
            out[16..24].copy_from_slice(&(line.len as u64).to_le_bytes());
            out[24..24 + line.len].copy_from_slice(&line.bytes[..line.len]);
            // SAFETY: validation above covers all 88 userspace output bytes.
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg1 as *mut u8, 88);
            }
            line.len as isize
        }
        TOOL_FILES_RENDER => {
            sys_canvas_render(arg1, arg2, arg3, crate::apps::files::render_op)
        }
        TOOL_FILES_TAP => {
            crate::apps::files::tap_layout(
                arg1 as i32,
                arg2 as i32,
                arg3 as u32 as i32,
                (arg3 >> 32) as u32 as i32,
            );
            0
        }
        TOOL_GALLERY_RENDER => {
            sys_canvas_render(arg1, arg2, arg3, crate::apps::gallery::render_op)
        }
        TOOL_GALLERY_TAP => {
            crate::apps::gallery::tap_layout(
                arg1 as i32,
                arg2 as i32,
                arg3 as u32 as i32,
                (arg3 >> 32) as u32 as i32,
            );
            0
        }
        TOOL_WEATHER_RENDER => {
            sys_canvas_render(arg1, arg2, arg3, crate::apps::weather::render_op)
        }
        TOOL_WEATHER_TAP => {
            crate::apps::weather::tap();
            0
        }
        _ => -EINVAL,
    }
}

// ---------------------------------------------------------------------------
// MSR programming
// ---------------------------------------------------------------------------

const IA32_EFER: u32 = 0xC000_0080;
const IA32_STAR: u32 = 0xC000_0081;
const IA32_LSTAR: u32 = 0xC000_0082;
const IA32_FMASK: u32 = 0xC000_0084;

/// EFER.SCE (bit 0): SYSCALL/SYSRET enable.
const EFER_SCE: u64 = 1;

/// RFLAGS bits CLEARED on syscall entry (FMASK): TF (no single-stepping into
/// the kernel), IF (no IRQ while RSP is still the user's or half-switched),
/// DF (kernel string ops rely on DF=0).
const FMASK_BITS: u64 = (1 << 8) | (1 << 9) | (1 << 10);

/// Program the SYSCALL MSRs and arm the path (EFER.SCE last — see module
/// docs). Boot placement (5.4.5): after gdt::init (STAR encodes GDT
/// selectors), after the heap (handlers allocate the write buffer) and
/// after scheduler::init (handlers call into the scheduler) — and before
/// any user task can run.
pub fn init() {
    // STAR layout: [47:32] = kernel CS base for SYSCALL (CS = base & ~3,
    // SS = base+8 = kernel data — valid by GDT construction);
    // [63:48] = SYSRET base: SS = base+8 = user data, CS = base+16 = user
    // code. With base = 0x20 that yields 0x2B / 0x33 (see gdt.rs for why the
    // base points into the TSS descriptor's second half — the slot itself is
    // never dereferenced).
    let star = ((gdt::SYSRET_STAR_BASE as u64) << 48) | ((gdt::KERNEL_CODE_SELECTOR as u64) << 32);
    // SAFETY: boot-time, single CPU; the values describe the GDT we just
    // installed and the entry stub above. SCE is written after everything
    // else is final, so no syscall can arrive at a half-configured path.
    unsafe {
        io::wrmsr(IA32_STAR, star);
        io::wrmsr(IA32_LSTAR, syscall_entry as usize as u64);
        io::wrmsr(IA32_FMASK, FMASK_BITS);
        // GS protocol (5.5.6), kernel-context invariant for the boot thread:
        // GS_BASE = the shared kernel scratch (never read, always valid),
        // KERNEL_GS_BASE = 0. Per-task values are (re)programmed by
        // scheduler::decide on every pick.
        io::wrmsr(io::IA32_GS_BASE, super::task::kernel_scratch_base());
        io::wrmsr(io::IA32_KERNEL_GS_BASE, 0);
        io::wrmsr(IA32_EFER, io::rdmsr(IA32_EFER) | EFER_SCE);
    }
}
