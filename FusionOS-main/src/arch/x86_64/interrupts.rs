//! Interrupt Descriptor Table (IDT), CPU exception handlers, and IRQ dispatch.
//!
//! Layout:
//!   vectors  0..31   CPU exceptions (#BP, #DF, #PF handled below)
//!   vectors 32..47   IRQ 0..15 from the remapped 8259 PIC (see pic.rs)
//!
//! Handlers use the `x86-interrupt` calling convention, which builds a
//! proper `iretq` frame instead of a normal function return.
//!
//! IRQ CONTEXT RULES — every registered IRQ handler MUST be:
//!   * short and non-blocking,
//!   * free of heap allocation,
//!   * free of println!/print! — the log locks may be held by the code this
//!     IRQ interrupted, and re-taking them here deadlocks the machine,
//!   * done as soon as its state is updated; EOI is sent by the dispatcher
//!     AFTER the handler returns (see the note in irq_dispatch).

use super::{apic, gdt, io, pic, task};
use crate::spinlock::SpinLock;
use crate::{hlt, println};
use core::arch::asm;
use core::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};

/// TSS IST slot used by the double-fault handler (must match gdt.rs).
pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;

/// TSS IST slot used by the page-fault handler (Part 5.3). With user tasks,
/// #PF is a routine control path (log + kill the task), and it can fire
/// while the current kernel stack is exactly the thing that is broken —
/// pushing the frame there would instantly double-fault. Hence its own
/// dedicated stack, same reasoning as #DF.
pub const PAGE_FAULT_IST_INDEX: u16 = 1;

/// State the CPU pushes on the stack when an exception/IRQ fires.
#[repr(C)]
#[derive(Debug)]
pub struct InterruptStackFrame {
    pub instruction_pointer: u64,
    pub code_segment: u64,
    pub cpu_flags: u64,
    pub stack_pointer: u64,
    pub stack_segment: u64,
}

/// One 16-byte IDT gate descriptor (64-bit mode).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const fn missing() -> Self {
        IdtEntry { offset_low: 0, selector: 0, ist: 0, type_attr: 0, offset_mid: 0, offset_high: 0, reserved: 0 }
    }

    /// True while the entry is still all-zero (never given a handler).
    fn is_unset(&self) -> bool {
        self.offset_low == 0 && self.offset_mid == 0 && self.offset_high == 0
            && self.selector == 0 && self.ist == 0 && self.type_attr == 0
    }

    /// Point this entry at a handler.
    /// `ist_field`: 0 = run on current stack, 1..7 = TSS IST slot (ist_field - 1).
    fn set_handler_addr(&mut self, addr: u64, ist_field: u8) {
        self.offset_low = addr as u16;
        self.offset_mid = (addr >> 16) as u16;
        self.offset_high = (addr >> 32) as u32;
        self.selector = gdt::KERNEL_CODE_SELECTOR;
        self.ist = ist_field & 0b111;
        // present=1, DPL=0 (ring 0 only), gate type 0b1110 = 64-bit interrupt gate
        self.type_attr = 0b1000_1110;
        self.reserved = 0;
    }
}

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

const BREAKPOINT_VECTOR: usize = 3;
const DOUBLE_FAULT_VECTOR: usize = 8;
const PAGE_FAULT_VECTOR: usize = 14;

static mut IDT: [IdtEntry; 256] = [IdtEntry::missing(); 256];

/// Build the IDT (exceptions + 16 IRQ stubs) and load it with `lidt`.
pub fn init() {
    // SAFETY: single-threaded early boot; IDT is written only here, and the
    // IdtPointer references the static IDT which outlives the lidt.
    unsafe {
        let idt = &mut *core::ptr::addr_of_mut!(IDT);
        idt[BREAKPOINT_VECTOR].set_handler_addr(breakpoint_handler as usize as u64, 0);
        // IST field 1 -> TSS.interrupt_stack_table[0] (dedicated stack).
        idt[DOUBLE_FAULT_VECTOR]
            .set_handler_addr(double_fault_handler as usize as u64, DOUBLE_FAULT_IST_INDEX as u8 + 1);
        // #PF: naked stub on its own IST stack — it can switch tasks, so it
        // needs the full-GPR frame discipline (same contract as the timer).
        idt[PAGE_FAULT_VECTOR]
            .set_handler_addr(page_fault_stub as usize as u64, PAGE_FAULT_IST_INDEX as u8 + 1);

        // Hardware IRQ vectors 0x20..0x2F (after the PIC remap).
        let irq_stubs: [usize; 16] = [
            irq0_stub as usize, irq1_stub as usize, irq2_stub as usize, irq3_stub as usize,
            irq4_stub as usize, irq5_stub as usize, irq6_stub as usize, irq7_stub as usize,
            irq8_stub as usize, irq9_stub as usize, irq10_stub as usize, irq11_stub as usize,
            irq12_stub as usize, irq13_stub as usize, irq14_stub as usize, irq15_stub as usize,
        ];
        for (i, stub) in irq_stubs.iter().enumerate() {
            idt[pic::PIC_OFFSET_MASTER as usize + i].set_handler_addr(*stub as u64, 0);
        }
        // ...except the timer: vector 0x20 gets the naked preemption stub.
        // It saves the full register frame itself and drives the scheduler;
        // it never goes through irq_dispatch. (irq_dispatch(0) stays
        // registered for the self-tests that drive it directly.)
        idt[pic::PIC_OFFSET_MASTER as usize]
            .set_handler_addr(task::timer_tick_stub as usize as u64, 0);

        // LAPIC spurious vector (apic.rs). Only fires in APIC mode, but the
        // entry is installed unconditionally so an unexpected 0xFF can never
        // hit an empty gate and double-fault.
        idt[apic::SPURIOUS_VECTOR as usize]
            .set_handler_addr(apic_spurious_handler as usize as u64, 0);

        // Catch-all for every OTHER CPU exception. An empty gate turns the
        // original exception into a contextless #DF; these stubs print the
        // vector and the faulting RIP instead, which is the difference
        // between "mystery double fault" and a one-line diagnosis.
        idt[0].set_handler_addr(exc0_de as usize as u64, 0);
        idt[1].set_handler_addr(exc1_db as usize as u64, 0);
        idt[2].set_handler_addr(exc2_nmi as usize as u64, 0);
        idt[4].set_handler_addr(exc4_of as usize as u64, 0);
        idt[5].set_handler_addr(exc5_br as usize as u64, 0);
        idt[6].set_handler_addr(exc6_ud as usize as u64, 0);
        idt[7].set_handler_addr(exc7_nm as usize as u64, 0);
        idt[9].set_handler_addr(exc9_cso as usize as u64, 0);
        idt[10].set_handler_addr(exc10_ts as usize as u64, 0);
        idt[11].set_handler_addr(exc11_np as usize as u64, 0);
        idt[12].set_handler_addr(exc12_ss as usize as u64, 0);
        idt[13].set_handler_addr(exc13_gp as usize as u64, 0);
        idt[15].set_handler_addr(exc15_res as usize as u64, 0);
        idt[16].set_handler_addr(exc16_mf as usize as u64, 0);
        idt[17].set_handler_addr(exc17_ac as usize as u64, 0);
        idt[18].set_handler_addr(exc18_mc as usize as u64, 0);
        idt[19].set_handler_addr(exc19_xm as usize as u64, 0);
        idt[20].set_handler_addr(exc20_ve as usize as u64, 0);
        idt[21].set_handler_addr(exc21_cp as usize as u64, 0);
        idt[28].set_handler_addr(exc28_hv as usize as u64, 0);
        idt[29].set_handler_addr(exc29_vc as usize as u64, 0);
        idt[30].set_handler_addr(exc30_sx as usize as u64, 0);
        idt[31].set_handler_addr(exc31_res as usize as u64, 0);

        // Any vector still unset gets a self-identifying catch-all stub.
        // A hardware delivery into a ZERO gate escalates to a #GP whose frame
        // points at the interrupted instruction — context-free and actively
        // misleading. With every gate valid, the delivered vector prints its
        // own number instead, so nothing can fault anonymously.
        let stub_base = &catchall_stubs as *const u8 as u64;
        for (v, entry) in idt.iter_mut().enumerate() {
            if entry.is_unset() {
                entry.set_handler_addr(stub_base + (v as u64) * CATCHALL_STUB_STRIDE, 0);
            }
        }

        let ptr = IdtPointer {
            limit: (core::mem::size_of::<[IdtEntry; 256]>() - 1) as u16,
            base: idt.as_ptr() as u64,
        };
        asm!("lidt [{}]", in(reg) &ptr, options(readonly, nostack, preserves_flags));
    }
}

// ---------------------------------------------------------------------------
// Catch-all stubs for every otherwise-uninitialized vector
//
// Each stub is exactly CATCHALL_STUB_STRIDE bytes: a `call rel32` into the
// trampoline plus padding. The call pushes the address INSIDE the stub, and
// the trampoline recovers the vector number arithmetically from it — so one
// block of 256 tiny stubs lets any delivered vector identify itself.
// ---------------------------------------------------------------------------

/// Bytes per catch-all stub: 5 (call rel32) + 3 (nop pad).
const CATCHALL_STUB_STRIDE: u64 = 8;

extern "C" {
    static catchall_stubs: u8;
}

core::arch::global_asm!(
    r#"
.global catchall_stubs
.global catchall_tramp
.align 16
catchall_stubs:
.rept 256
    call catchall_tramp
    .byte 0x90, 0x90, 0x90
.endr
catchall_tramp:
    mov rdi, [rsp]          # return address inside the stub block -> encodes the vector
    lea rsi, [rsp + 8]      # hardware interrupt frame: [rip][cs][rflags]
    and rsp, -16
    call catchall_report
"#
);

/// Rust side of the catch-all: decode the vector from the stub return address,
/// dump the frame, halt. `extern "C"` because the trampoline sets up the ABI.
/// `no_mangle` so the global_asm trampoline can link against the name.
#[no_mangle]
extern "C" fn catchall_report(retaddr: u64, frame: *const u64) -> ! {
    let base = unsafe { &catchall_stubs as *const u8 as u64 };
    let vec = (retaddr - base - 5) / CATCHALL_STUB_STRIDE; // 5 = size of call rel32
    let (rip, cs, rflags) = unsafe { (*frame, *frame.add(1), *frame.add(2)) };
    crate::serial::_print(format_args!(
        "UNEXPECTED VECTOR {:#x} delivered at rip={:#x} cs={:#x} rflags={:#x}\n",
        vec, rip, cs, rflags
    ));
    println!("System halted.");
    loop {
        hlt();
    }
}

// ---------------------------------------------------------------------------
// IRQ dispatch
// ---------------------------------------------------------------------------

pub type IrqHandler = fn();

/// One handler slot per IRQ line. Registration happens before `sti`, so the
/// dispatcher never contends this lock in practice; the SpinLock is for
/// correctness, not for a hot path.
static IRQ_HANDLERS: SpinLock<[Option<IrqHandler>; 16]> = SpinLock::new([None; 16]);

static SPURIOUS_IRQ7: AtomicUsize = AtomicUsize::new(0);
static SPURIOUS_IRQ15: AtomicUsize = AtomicUsize::new(0);
static SPURIOUS_APIC: AtomicUsize = AtomicUsize::new(0);

/// Which interrupt controller owns IRQ delivery right now. The dispatch
/// layer abstracts this so drivers (timer, keyboard) never learn whether
/// their IRQ came from an 8259 or an I/O APIC — Part 4's migration swaps
/// this value and nothing else in driver code changes.
const CTRL_PIC: u8 = 0;
const CTRL_APIC: u8 = 1;
static CONTROLLER: AtomicU8 = AtomicU8::new(CTRL_PIC);

/// Switch the dispatch layer to APIC mode. Called exactly once by
/// apic::migrate, after the IOAPIC entries are programmed (masked) and
/// before the PIC lines are masked.
pub fn set_controller_apic() {
    CONTROLLER.store(CTRL_APIC, Ordering::Release);
}

pub fn is_apic() -> bool {
    CONTROLLER.load(Ordering::Acquire) == CTRL_APIC
}

/// End-of-interrupt through whatever controller is in charge. This is the
/// entire payoff of the dispatch layer: the EOI target flips at migration
/// time and not one driver line changes. `pub(crate)` for the scheduler's
/// tick stub, which must EOI *before* switching tasks (it may not return on
/// the same stack for many slices).
pub(crate) fn irq_ack(irq: u8) {
    if is_apic() {
        apic::eoi();
    } else {
        pic::notify_eoi(irq);
    }
}

pub fn register_irq_handler(irq: u8, handler: IrqHandler) {
    assert!(irq < 16, "IRQ {} out of range", irq);
    IRQ_HANDLERS.lock()[irq as usize] = Some(handler);
}

pub fn spurious_irq7_count() -> usize {
    SPURIOUS_IRQ7.load(Ordering::Relaxed)
}

pub fn spurious_apic_count() -> usize {
    SPURIOUS_APIC.load(Ordering::Relaxed)
}

/// Common path for all 16 IRQ stubs. `pub` so the self-tests can drive it
/// directly without real hardware interrupts.
pub fn irq_dispatch(irq: u8) {
    // The spurious IRQ7/IRQ15 checks below read the 8259's ISR, which is
    // only meaningful while the PIC owns delivery. In APIC mode there is no
    // phantom IRQ7 at all — the LAPIC reports spurious interrupts on vector
    // 0xFF instead (see apic_spurious_handler), so these checks are gated.
    if !is_apic() {
        // --- spurious IRQ7 (the classic bug) ---
        // The 8259 delivers IRQ7 when an IRQ line glitches low before the CPU
        // acknowledges. The giveaway: the In-Service Register's bit 7 is CLEAR —
        // the PIC never really dispatched it. We must NOT send EOI: a genuine
        // IRQ could be in service, and EOI would acknowledge the wrong line.
        if irq == 7 && pic::irq7_is_spurious() {
            SPURIOUS_IRQ7.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // --- spurious IRQ15 ---
        // Same phantom on the slave, with a twist: the master DID see the
        // cascade line assert, so it still gets its EOI; the slave gets none.
        if irq == 15 && pic::irq15_is_spurious() {
            SPURIOUS_IRQ15.fetch_add(1, Ordering::Relaxed);
            pic::notify_eoi_master_only();
            return;
        }
    }

    let handler = IRQ_HANDLERS.lock()[irq as usize];
    if let Some(handler) = handler {
        handler();
    }
    // EOI comes AFTER the handler: an earlier EOI would unmask this line at
    // the controller while its state is mid-update, and level-triggered
    // devices would immediately re-enter the same handler.
    irq_ack(irq);
}

/// LAPIC spurious interrupt (vector 0xFF). Unlike the 8259 phantom IRQ7,
/// the LAPIC spurious vector needs NO EOI — the in-service register was
/// never engaged. Count it and return.
extern "x86-interrupt" fn apic_spurious_handler(_frame: InterruptStackFrame) {
    SPURIOUS_APIC.fetch_add(1, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Exception handlers
// ---------------------------------------------------------------------------

extern "x86-interrupt" fn breakpoint_handler(stack_frame: InterruptStackFrame) {
    println!("EXCEPTION: BREAKPOINT (#BP)\n{:#?}", stack_frame);
}

extern "x86-interrupt" fn double_fault_handler(stack_frame: InterruptStackFrame, _error_code: u64) -> ! {
    println!("!!! DOUBLE FAULT (#DF) — unrecoverable !!!\n{:#?}", stack_frame);
    loop {
        hlt();
    }
}

// ---------------------------------------------------------------------------
// Page fault (#PF, vector 14) — naked stub + Rust half (Part 5.3)
//
// Same frame discipline as the timer tick stub: on entry [rsp] is the error
// code, with [rip][cs][rflags]([rsp][ss] when from ring 3) above it; we push
// the 15 GPRs on top (lower addresses) and hand the resulting stack top to
// Rust. The kill path never returns to the
// stub (the dead task's frame just stays parked on this IST stack — the next
// #PF starts fresh from the IST top, so nothing accumulates). The restore
// path exists for a future demand-paging handler that WILL return.
// ---------------------------------------------------------------------------

/// User-mode faults that ended in a task kill (test introspection).
static USER_PF_KILLED: AtomicUsize = AtomicUsize::new(0);
/// Fault address (CR2) and error code of the most recent user-mode kill —
/// lets tests assert WHERE a fault landed (guard page vs kernel half) and
/// WHY (not-present vs supervisor-protection), not just that it happened.
static LAST_USER_FAULT_CR2: AtomicU64 = AtomicU64::new(0);
static LAST_USER_FAULT_ERR: AtomicU64 = AtomicU64::new(0);

/// How many user-mode page faults have been handled by killing the task.
pub fn user_pf_killed() -> usize {
    USER_PF_KILLED.load(Ordering::Relaxed)
}

/// CR2 of the most recent user-mode kill (5.5 test hook).
pub fn last_user_fault_cr2() -> u64 {
    LAST_USER_FAULT_CR2.load(Ordering::Relaxed)
}

/// Page-fault error code of the most recent user-mode kill (5.5 test hook).
pub fn last_user_fault_err() -> u64 {
    LAST_USER_FAULT_ERR.load(Ordering::Relaxed)
}

extern "C" {
    /// Naked #PF stub (vector 14, IST stack). Referenced by address only.
    fn page_fault_stub();
}

core::arch::global_asm!(
    r#"
.global page_fault_stub
page_fault_stub:
    # [rsp] = error code on entry; above it the CPU frame.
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
    mov rdi, rsp        # arg0 = saved-GPR block; err code at +15*8, frame above
    and rsp, -16        # IRQ/exception entry lands on ANY alignment
    call page_fault_rust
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
    add rsp, 8          # drop the error code
    iretq
"#
);

/// Rust half of the page-fault path. `frame_rsp` points at the stub's
/// 15-GPR block; the error code sits at frame+15*8, the CPU frame above it.
///
/// Two disjoint fates:
///  * USER-mode fault (error code U/S bit set): the running user task touched
///    memory it must not touch. Log it RAW (serial only, no locks — see the
///    IRQ-context printing rule), count it, and KILL the task through the
///    scheduler. The kernel keeps running: this is the ring-3 isolation proof.
///  * SUPERVISOR fault: a kernel bug. Dump everything and halt, as before.
#[no_mangle]
extern "C" fn page_fault_rust(frame_rsp: u64) -> u64 {
    // SAFETY: frame_rsp points at the stub's save block on the IST stack;
    // slots are the stub's documented layout. All reads stay on that stack.
    let f = frame_rsp as *const u64;
    let (error_code, rip, cs, rflags) = unsafe { (*f.add(15), *f.add(16), *f.add(17), *f.add(18)) };

    // CR2 holds the linear address whose access caused the fault.
    let accessed_address: u64;
    // SAFETY: reading CR2 has no side effects.
    unsafe {
        asm!("mov {}, cr2", out(reg) accessed_address, options(nomem, nostack, preserves_flags));
    }

    // Decode the page-fault error code pushed by the CPU:
    //   bit 0 (P)    0 = page not present, 1 = protection violation
    //   bit 1 (W/R)  0 = read access,      1 = write access
    //   bit 2 (U/S)  0 = supervisor mode,  1 = user mode
    //   bit 3 (RSVD) 1 = reserved bit set in a page table entry
    //   bit 4 (I/D)  1 = instruction fetch (NX violation)
    if error_code & 0b100 != 0 {
        // From ring 3 — so by definition NO kernel lock can be held (a
        // syscall in flight would run at CPL=0 and set U/S=0), and the raw
        // serial line cannot deadlock. println! would ALSO be safe here, but
        // raw keeps the exception path free of log-lock reasoning forever.
        USER_PF_KILLED.fetch_add(1, Ordering::Relaxed);
        LAST_USER_FAULT_CR2.store(accessed_address, Ordering::Relaxed);
        LAST_USER_FAULT_ERR.store(error_code, Ordering::Relaxed);
        crate::serial::_print(format_args!(
            "#PF in user mode: cr2={:#x} rip={:#x} err={:#x} — killing task\n",
            accessed_address, rip, error_code
        ));
        // Marks the current task Dead and switches away forever; the parked
        // frame on this IST stack is never resumed (IST entries restart at
        // the top anyway). Never returns.
        crate::scheduler::task_exit();
    }

    println!("EXCEPTION: PAGE FAULT (#PF) — kernel mode");
    println!("  accessed address : {:#x}", accessed_address);
    if error_code & 0b1 != 0 {
        println!("  reason           : protection violation");
    } else {
        println!("  reason           : page not present");
    }
    println!(
        "  caused by        : {} in {} mode",
        if error_code & 0b10 != 0 { "a write" } else { "a read" },
        if error_code & 0b100 != 0 { "user" } else { "supervisor" },
    );
    if error_code & 0b1000 != 0 {
        println!("  note             : reserved bit set in page table entry");
    }
    if error_code & 0b10000 != 0 {
        println!("  note             : caused by an instruction fetch (NX)");
    }
    println!("  rip={:#x} cs={:#x} rflags={:#x}", rip, cs, rflags);
    println!("System halted.");
    loop {
        hlt();
    }
}

// ---------------------------------------------------------------------------
// Catch-all exception stubs (vectors without a dedicated handler)
//
// Serial first: the exception may have interrupted a println!, in which case
// the VGA/serial log locks are already held and println! would deadlock —
// the raw serial write still gets the diagnosis out.
// ---------------------------------------------------------------------------

macro_rules! exc_stub {
    ($name:ident, $vec:expr, $label:expr) => {
        extern "x86-interrupt" fn $name(frame: InterruptStackFrame) {
            crate::serial::_print(format_args!(
                "EXCEPTION: {} (vector {}) at rip={:#x}\n",
                $label, $vec, frame.instruction_pointer
            ));
            println!("System halted.");
            loop {
                hlt();
            }
        }
    };
}

/// Same, for exceptions that push an error code (printed too).
macro_rules! exc_stub_err {
    ($name:ident, $vec:expr, $label:expr) => {
        extern "x86-interrupt" fn $name(frame: InterruptStackFrame, error_code: u64) {
            crate::serial::_print(format_args!(
                "EXCEPTION: {} (vector {}) at rip={:#x} err={:#x}\n",
                $label, $vec, frame.instruction_pointer, error_code
            ));
            println!("System halted.");
            loop {
                hlt();
            }
        }
    };
}

/// #GP gets a dedicated handler (not the macro): it is THE diagnostic for
/// ring-3 transitions gone wrong, so dump the whole frame plus the current
/// task / RSP0 / STAR — a selector error (err != 0) otherwise leaves you
/// guessing which side of a sysret/iret blew up.
extern "x86-interrupt" fn exc13_gp(frame: InterruptStackFrame, error_code: u64) {
    crate::serial::_print(format_args!(
        "EXCEPTION: #GP (vector 13) rip={:#x} err={:#x} cs={:#x} rflags={:#x} rsp={:#x} ss={:#x}\n",
        frame.instruction_pointer,
        error_code,
        frame.code_segment,
        frame.cpu_flags,
        frame.stack_pointer,
        frame.stack_segment,
    ));
    // SAFETY: read-only MSR access, no side effects.
    let star = unsafe { io::rdmsr(0xC000_0081) };
    crate::serial::_print(format_args!(
        "  current_task={} tss.rsp0={:#x} IA32_STAR={:#x}\n",
        crate::scheduler::current_id(),
        gdt::rsp0(),
        star,
    ));
    println!("System halted.");
    loop {
        hlt();
    }
}

exc_stub!(exc0_de, 0, "DIVIDE ERROR (#DE)");
exc_stub!(exc1_db, 1, "DEBUG (#DB)");
exc_stub!(exc2_nmi, 2, "NMI");
exc_stub!(exc4_of, 4, "OVERFLOW (#OF)");
exc_stub!(exc5_br, 5, "BOUND RANGE (#BR)");
exc_stub!(exc6_ud, 6, "INVALID OPCODE (#UD)");
exc_stub!(exc7_nm, 7, "DEVICE NOT AVAILABLE (#NM)");
exc_stub!(exc9_cso, 9, "COPROCESSOR SEGMENT OVERRUN");
exc_stub_err!(exc10_ts, 10, "INVALID TSS (#TS)");
exc_stub_err!(exc11_np, 11, "SEGMENT NOT PRESENT (#NP)");
exc_stub_err!(exc12_ss, 12, "STACK-SEGMENT FAULT (#SS)");
// #GP has a dedicated diagnostic handler (above), not the macro.
exc_stub!(exc15_res, 15, "RESERVED(15)");
exc_stub!(exc16_mf, 16, "x87 FPU ERROR (#MF)");
exc_stub_err!(exc17_ac, 17, "ALIGNMENT CHECK (#AC)");
exc_stub!(exc18_mc, 18, "MACHINE CHECK (#MC)");
exc_stub!(exc19_xm, 19, "SIMD FP EXCEPTION (#XM)");
exc_stub!(exc20_ve, 20, "VIRTUALIZATION (#VE)");
exc_stub_err!(exc21_cp, 21, "CONTROL PROTECTION (#CP)");
exc_stub!(exc28_hv, 28, "HYPERVISOR INJECTION (#HV)");
exc_stub_err!(exc29_vc, 29, "VMM COMMUNICATION (#VC)");
exc_stub_err!(exc30_sx, 30, "SECURITY (#SX)");
exc_stub!(exc31_res, 31, "RESERVED(31)");

// ---------------------------------------------------------------------------
// IRQ vector stubs
//
// The x86-interrupt ABI gives no way to learn WHICH vector fired, so each of
// the 16 vectors gets its own one-line stub that passes the number along.
// ---------------------------------------------------------------------------

macro_rules! irq_stub {
    ($name:ident, $irq:expr) => {
        extern "x86-interrupt" fn $name(_frame: InterruptStackFrame) {
            irq_dispatch($irq);
        }
    };
}

irq_stub!(irq0_stub, 0); // PIT timer
irq_stub!(irq1_stub, 1); // PS/2 keyboard
irq_stub!(irq2_stub, 2); // cascade (never fires)
irq_stub!(irq3_stub, 3);
irq_stub!(irq4_stub, 4);
irq_stub!(irq5_stub, 5);
irq_stub!(irq6_stub, 6);
irq_stub!(irq7_stub, 7); // spurious-prone, handled in irq_dispatch
irq_stub!(irq8_stub, 8);
irq_stub!(irq9_stub, 9);
irq_stub!(irq10_stub, 10);
irq_stub!(irq11_stub, 11);
irq_stub!(irq12_stub, 12);
irq_stub!(irq13_stub, 13);
irq_stub!(irq14_stub, 14);
irq_stub!(irq15_stub, 15); // spurious-prone, handled in irq_dispatch
