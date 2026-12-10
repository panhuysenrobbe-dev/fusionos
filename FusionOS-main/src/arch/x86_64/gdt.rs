//! Global Descriptor Table (GDT) + Task State Segment (TSS).
//!
//! boot.asm used a throwaway GDT just to enter long mode. Here we install the
//! real one: kernel code, a TSS (double-fault and page-fault IST stacks, plus
//! the per-task RSP0 that ring-3 entries land on), and — since Part 5.3 — the
//! user code/data segment pair that ring 3 runs under.
//!
//! GDT layout (selector = index * 8):
//!   [0] 0x00 null
//!   [1] 0x08 kernel code (L=1, DPL=0)
//!   [2] 0x10 kernel data (DPL=0)
//!   [3] 0x18 ┐ 64-bit TSS descriptor — a system descriptor spans TWO slots
//!   [4] 0x20 ┘
//!   [5] 0x28 user data (DPL=3)
//!   [6] 0x30 user code (L=1, DPL=3)
//!
//! Why kernel data HAD to appear (the 5.3 #GP lesson): SYSCALL loads
//! SS = STAR[47:32]+8 as a raw selector value (with a flat descriptor cache,
//! no GDT lookup), and switch_context does not swap SS — so whatever SS the
//! syscall path installs leaks into every kernel context that gets resumed
//! afterwards. With the TSS at 0x10 (the pre-reorder layout) that made
//! SS point at a SYSTEM descriptor: fine for flat 64-bit execution, but a
//! #GP(err=0x10) the moment any event-delivery path validates the selector.
//! Linux solves this by construction: put kernel data at kernel_CS+8 so
//! SYSCALL's SS is a real data segment. We adopt the same layout — the TSS
//! moves to 0x18, and SS=0x10 is now valid everywhere it can leak to.
//!
//! Deviation from the Part-5 prompt letter, and why: the prompt asks for
//! user code at 0x18 and user data at 0x20. Both slots are now inside the
//! TSS descriptor (0x18/0x20), so user segments live at 0x28/0x30 instead,
//! with IA32_STAR[63:48] = 0x20 (the TSS's second half — never dereferenced
//! by SYSRET): SYSRET derives SS = base+8 = 0x28|3 and CS = base+16 =
//! 0x30|3, landing exactly on the pair. Same trick Linux plays with its
//! __USER32_CS slot.

use core::arch::asm;
use core::mem::size_of;

/// Selector of the kernel code segment (GDT index 1).
pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
/// Selector of the kernel data segment (GDT index 2). Must sit at
/// KERNEL_CODE_SELECTOR + 8: SYSCALL derives its SS that way (see above).
pub const KERNEL_DATA_SELECTOR: u16 = 0x10;
/// Selector of the TSS (GDT index 3; a 64-bit TSS descriptor spans two slots).
pub const TSS_SELECTOR: u16 = 0x18;
/// User data segment (GDT index 5), RPL=3 — ring-3 SS after iretq/sysretq.
pub const USER_DATA_SELECTOR: u16 = 0x28 | 3;
/// User code segment (GDT index 6), RPL=3 — ring-3 CS after iretq/sysretq.
pub const USER_CODE_SELECTOR: u16 = 0x30 | 3;
/// Value programmed into IA32_STAR[63:48]: SYSRET loads SS = base+8 and
/// CS = base+16, i.e. 0x28|3 and 0x30|3 with our layout. The base slot
/// itself (0x20, the TSS descriptor's second half) is never referenced.
pub const SYSRET_STAR_BASE: u16 = 0x20;

#[repr(C, packed(4))]
pub struct TaskStateSegment {
    reserved_0: u32,
    /// Stack pointers for privilege transitions INTO ring 0: on any interrupt
    /// or exception from user mode the CPU loads RSP from slot 0 (RSP0)
    /// BEFORE pushing the frame. The scheduler re-points RSP0 at the current
    /// user task's own kernel stack on every switch (scheduler::decide) —
    /// getting this wrong means two user tasks' interrupt frames interleave
    /// on one shared stack. This is THE ring-3 correctness invariant.
    pub privilege_stack_table: [u64; 3],
    reserved_1: u64,
    /// Stacks for handlers with an IST index in their IDT entry.
    pub interrupt_stack_table: [u64; 7],
    reserved_2: u64,
    reserved_3: u16,
    pub iomap_base: u16,
}

// The syscall entry stub reads TSS.privilege_stack_table[0] from asm as
// `[rip + TSS + 4]` — lock the byte offset down at compile time.
const _: () = assert!(core::mem::offset_of!(TaskStateSegment, privilege_stack_table) == 4);

impl TaskStateSegment {
    const fn new() -> Self {
        TaskStateSegment {
            reserved_0: 0,
            privilege_stack_table: [0; 3],
            reserved_1: 0,
            interrupt_stack_table: [0; 7],
            reserved_2: 0,
            reserved_3: 0,
            // No I/O permission bitmap: point it past the TSS end. (Ring 3
            // gets no I/O-port access at all; inb/outb #GPs from user mode.)
            iomap_base: size_of::<TaskStateSegment>() as u16,
        }
    }
}

/// Dedicated 4 KiB stack for the double-fault handler.
static mut DOUBLE_FAULT_STACK: [u8; 4096] = [0; 4096];
/// Dedicated 4 KiB stack for the page-fault handler (Part 5.3). With user
/// tasks, #PF is a routine control path (kill the task), and it can fire
/// while the current kernel stack is exactly the thing that is broken —
/// pushing the frame there would instantly double-fault.
static mut PAGE_FAULT_STACK: [u8; 4096] = [0; 4096];

/// `no_mangle` + a fixed symbol: the CPU reads privilege_stack_table[0] on
/// every user->kernel interrupt/exception, and the scheduler re-points it at
/// the running user task's kernel stack on every pick (scheduler::decide).
/// (The syscall path switched to the per-task GS scratch in 5.5.6; the
/// compile-time offset assert below stays as documentation of the ABI the
/// CPU itself uses.)
#[no_mangle]
pub static mut TSS: TaskStateSegment = TaskStateSegment::new();

/// GDT layout: [0] null, [1] kernel code, [2] kernel data, [3..4] TSS,
/// [5] user data, [6] user code.
static mut GDT: [u64; 7] = [0; 7];

/// Kernel code segment descriptor flags:
/// bit 41 = readable, 43 = executable, 44 = non-system (code/data),
/// bit 47 = present, 53 = long mode (L=1). DPL = 0 (ring 0).
const KERNEL_CODE_FLAGS: u64 = (1 << 41) | (1 << 43) | (1 << 44) | (1 << 47) | (1 << 53);

/// User code: same shape as kernel code, but DPL=3 (bits 45..46) so ring 3
/// may execute it. L=1 stays — ring 3 runs 64-bit code only.
const USER_CODE_FLAGS: u64 = KERNEL_CODE_FLAGS | (3 << 45);

/// Kernel data: bit 41 = writable, 44 = non-system, present; DPL=0.
/// Base/limit are ignored for data segments in 64-bit mode.
const KERNEL_DATA_FLAGS: u64 = (1 << 41) | (1 << 44) | (1 << 47);

/// User data: bit 41 = writable, 44 = non-system, DPL=3, present. Base/limit
/// are ignored for data segments in 64-bit mode; only DPL matters (iretq and
/// SYSRET require SS DPL == 3 when returning to ring 3).
const USER_DATA_FLAGS: u64 = KERNEL_DATA_FLAGS | (3 << 45);

/// Build a 16-byte 64-bit TSS system descriptor (type 0b1001 = available TSS).
fn tss_descriptor(base: u64, limit: u64) -> (u64, u64) {
    let mut low = 0u64;
    low |= limit & 0xFFFF;              // limit[15:0]
    low |= (base & 0xFF_FFFF) << 16;    // base[23:0]
    low |= 0b1001 << 40;                // type: 64-bit available TSS
    low |= 1 << 47;                     // present
    low |= ((limit >> 16) & 0xF) << 48; // limit[19:16]
    low |= ((base >> 24) & 0xFF) << 56; // base[31:24]
    let high = base >> 32;              // base[63:32]
    (low, high)
}

pub fn init() {
    // SAFETY: single-threaded early boot; GDT/TSS and both IST stacks are
    // only touched here, lgdt/ltr use a valid in-memory descriptor we just
    // built.
    unsafe {
        // IST slot 0 -> double fault, slot 1 -> page fault (both dedicated).
        let tss = &mut *core::ptr::addr_of_mut!(TSS);
        let df_stack_top = core::ptr::addr_of_mut!(DOUBLE_FAULT_STACK) as u64 + 4096;
        tss.interrupt_stack_table[super::interrupts::DOUBLE_FAULT_IST_INDEX as usize] = df_stack_top;
        let pf_stack_top = core::ptr::addr_of_mut!(PAGE_FAULT_STACK) as u64 + 4096;
        tss.interrupt_stack_table[super::interrupts::PAGE_FAULT_IST_INDEX as usize] = pf_stack_top;

        let gdt = &mut *core::ptr::addr_of_mut!(GDT);
        gdt[0] = 0;
        gdt[1] = KERNEL_CODE_FLAGS;
        gdt[2] = KERNEL_DATA_FLAGS;
        let (low, high) = tss_descriptor(
            tss as *const _ as u64,
            (size_of::<TaskStateSegment>() - 1) as u64,
        );
        gdt[3] = low;
        gdt[4] = high;
        gdt[5] = USER_DATA_FLAGS;
        gdt[6] = USER_CODE_FLAGS;

        #[repr(C, packed)]
        struct GdtPointer {
            limit: u16,
            base: u64,
        }
        let ptr = GdtPointer {
            limit: (size_of::<[u64; 7]>() - 1) as u16,
            base: gdt.as_ptr() as u64,
        };
        asm!("lgdt [{}]", in(reg) &ptr, options(readonly, nostack, preserves_flags));

        // Reload CS with the new code segment via a far return.
        asm!(
            "push {sel}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            sel = in(reg) KERNEL_CODE_SELECTOR as u64,
            tmp = lateout(reg) _,
            options(preserves_flags),
        );

        // Put the data segment registers on the new kernel data segment.
        // boot.asm left them null (SS=0): legal for flat 64-bit execution,
        // but SYSCALL is about to install SS=0x10 on every ring-3 entry, and
        // that selector must resolve to a REAL data segment wherever it ends
        // up (it leaks across context switches — see the module docs).
        asm!(
            "mov ss, {0:x}",
            "mov ds, {0:x}",
            "mov es, {0:x}",
            in(reg) KERNEL_DATA_SELECTOR,
            options(nostack, preserves_flags),
        );

        // Tell the CPU where the TSS lives.
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nomem, nostack, preserves_flags));
    }
}

/// Re-point the ring-3 landing stack (TSS.RSP0). The scheduler calls this on
/// every switch to a user task; the CPU reads it on the next user->kernel
/// interrupt/exception, and the syscall stub mirrors the read from asm.
pub fn set_rsp0(rsp0: u64) {
    // SAFETY: single CPU; the only callers hold the scheduler IrqSpinLock or
    // run boot init. A CPU read of RSP0 belongs to an interrupt from the
    // task that is RUNNING in ring 3 — always the task RSP0 was last set
    // for, so write/read can never target different tasks.
    unsafe {
        (*core::ptr::addr_of_mut!(TSS)).privilege_stack_table[0] = rsp0;
    }
}

/// Current TSS.RSP0 (scheduler debug_asserts).
pub fn rsp0() -> u64 {
    // SAFETY: read-only; 8-byte aligned reads are atomic on a single CPU.
    unsafe { (*core::ptr::addr_of!(TSS)).privilege_stack_table[0] }
}
