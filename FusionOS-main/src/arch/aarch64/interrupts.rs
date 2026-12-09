//! AArch64 exception vectors and local interrupt interfaces.
//!
//! The architectural sixteen-entry table is installed through `VBAR_EL1`.
//! Lower-AArch64 synchronous EC 0x15 with ISS zero is the recoverable SVC #0
//! path. Other synchronous exceptions retain full diagnostics and park; IRQ
//! routing and interrupt unmasking remain later GIC work.

// The AArch64 crate uses out-of-line architecture modules, so exported logging
// macros must be imported explicitly rather than relying on module order.
use crate::println;

/// Number of entries in the AArch64 exception vector table.
pub const VECTOR_ENTRY_COUNT: usize = 16;
const EC_SVC_AARCH64: u64 = 0x15;

/// Saved PSTATE interrupt-mask state.
pub type InterruptState = u64;

/// The execution state associated with one group of four exception vectors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VectorOrigin {
    CurrentElSp0,
    CurrentElSpx,
    LowerElAarch64,
    LowerElAarch32,
}

/// The kind of exception associated with one vector entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VectorClass {
    Synchronous,
    Irq,
    Fiq,
    SError,
}

/// Identifies one of the 16 architectural exception-vector entries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VectorEntry {
    pub origin: VectorOrigin,
    pub class: VectorClass,
}

impl VectorEntry {
    fn from_index(index: usize) -> Option<Self> {
        let origin = match index / 4 {
            0 => VectorOrigin::CurrentElSp0,
            1 => VectorOrigin::CurrentElSpx,
            2 => VectorOrigin::LowerElAarch64,
            3 => VectorOrigin::LowerElAarch32,
            _ => return None,
        };
        let class = match index % 4 {
            0 => VectorClass::Synchronous,
            1 => VectorClass::Irq,
            2 => VectorClass::Fiq,
            3 => VectorClass::SError,
            _ => unreachable!(),
        };
        Some(Self { origin, class })
    }
}

/// Operations required from the AArch64 exception-vector backend.
pub trait VectorBackend {
    fn install();
    fn dispatch(entry: VectorEntry);
}

/// Selected AArch64 exception-vector table.
pub struct Aarch64VectorTable;

extern "C" {
    static aarch64_exception_vectors: u8;
    fn aarch64_exception_park() -> !;
}

impl VectorBackend for Aarch64VectorTable {
    fn install() {
        let base = core::ptr::addr_of!(aarch64_exception_vectors) as u64;
        assert_eq!(base & 0x7ff, 0, "AArch64 vector table is not 2 KiB aligned");
        // SAFETY: the assembly exports a 2 KiB-aligned, sixteen-entry table.
        // Writing VBAR_EL1 changes only the boot CPU, and ISB makes subsequent
        // exception entry observe the new address.
        unsafe {
            core::arch::asm!(
                "msr vbar_el1, {base}",
                "isb",
                base = in(reg) base,
                options(nostack),
            );
        }
    }

    fn dispatch(entry: VectorEntry) {
        println!("[fail] ARM64 unsupported exception vector: {:?}", entry);
    }
}

/// Exact 304-byte layout produced by `SAVE_EXCEPTION_FRAME` in `vectors.s`.
#[repr(C)]
struct ExceptionFrame {
    svc: super::syscall::SvcFrame,
    esr: u64,
    far: u64,
    reserved: [u64; 2],
}

const _: () = assert!(core::mem::size_of::<ExceptionFrame>() == 304);

/// Common entry for the assembly vector stubs.
///
/// Only a lower-AArch64 SVC #0 returns to assembly. Its saved frame remains on
/// the current EL1 stack until the assembly restore and `eret` complete.
#[no_mangle]
extern "C" fn aarch64_exception_dispatch(frame: *mut ExceptionFrame, vector: usize) {
    if frame.is_null() {
        println!("[fail] ARM64 exception arrived with a null frame");
        park();
    }

    // SAFETY: every assembly stub builds ExceptionFrame at the current SP and
    // passes that exact address. A recoverable SVC may suspend this stack in a
    // cooperative context switch, but it resumes before this function returns.
    let frame = unsafe { &mut *frame };
    let entry = VectorEntry::from_index(vector);
    if vector == 0xff || !matches!(entry.map(|e| e.class), Some(VectorClass::Synchronous)) {
        println!("[fail] ARM64 unexpected exception vector index={}", vector);
        print_frame(frame);
        park();
    }

    let exception_class = (frame.esr >> 26) & 0x3f;
    let iss = frame.esr & 0x01ff_ffff;
    if vector == 8 && exception_class == EC_SVC_AARCH64 && iss == 0 {
        // SAFETY: vector 8 is lower AArch64, the syndrome identifies SVC #0,
        // and the assembly prefix exactly matches SvcFrame.
        unsafe { super::syscall::svc_entry(&mut frame.svc) };
        return;
    }

    println!("[info] ARM64 synchronous exception vector={} EC={:#x}", vector, exception_class);
    print_frame(frame);

    // Instruction aborts and data aborts, from either a lower EL or the current
    // EL, all prove that VBAR_EL1 routed a real architectural memory exception.
    if matches!(exception_class, 0x20 | 0x21 | 0x24 | 0x25) {
        println!("[ ok ] ARM64 synchronous abort captured");
    } else {
        println!("[fail] ARM64 synchronous exception was not an abort");
    }
    park();
}

fn print_frame(frame: &ExceptionFrame) {
    println!("[info] ESR_EL1: {:#x}", frame.esr);
    println!("[info] FAR_EL1: {:#x}", frame.far);
    println!("[info] ELR_EL1: {:#x}", frame.svc.elr_el1);
    println!("[info] SPSR_EL1: {:#x}", frame.svc.spsr_el1);
    println!("[info] SP_EL0: {:#x}", frame.svc.sp_el0);
    println!("[info] exception x0: {:#x}", frame.svc.x[0]);
}

fn park() -> ! {
    // SAFETY: the assembly park loop uses only WFI and never returns.
    unsafe { aarch64_exception_park() }
}

/// Install exception handling for the boot CPU.
pub fn init() {
    Aarch64VectorTable::install();
}

/// Read back VBAR_EL1 so CI can verify installation, not merely a code path.
pub fn vector_base() -> u64 {
    let base: u64;
    // SAFETY: reading VBAR_EL1 at EL1 has no side effects.
    unsafe { core::arch::asm!("mrs {base}, vbar_el1", base = out(reg) base, options(nomem, nostack)) };
    base
}

/// Trigger a real synchronous data abort after the normal boot gate passes.
/// The test is intentionally non-recovering.
pub fn test_synchronous_abort() {
    const INVALID_PHYSICAL_ADDRESS: usize = 0xffff_0000_0000_0000;
    // SAFETY: this deliberately invalid volatile read is the exception test.
    // VBAR_EL1 and the diagnostic UART have already been initialized.
    unsafe {
        core::ptr::read_volatile(INVALID_PHYSICAL_ADDRESS as *const u64);
    }
    println!("[fail] ARM64 synchronous abort test did not fault");
}

/// Operations required from the AArch64 local-interrupt backend.
pub trait InterruptBackend {
    fn init();
    fn enable();
    fn disable();
    fn wait_for_interrupt();
}

/// Selected AArch64 interrupt backend.
pub struct Aarch64Interrupts;

impl InterruptBackend for Aarch64Interrupts {
    fn init() {
        Aarch64VectorTable::install();
    }

    fn enable() {
        todo!("P4: unmask IRQs after GIC initialization");
    }

    fn disable() {
        todo!("P4: mask IRQs through PSTATE.DAIF");
    }

    fn wait_for_interrupt() {
        // SAFETY: WFI has no memory operands and only suspends this CPU until
        // a wake event. Early boot keeps maskable exceptions masked.
        unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
    }
}

pub fn enable_interrupts() {
    Aarch64Interrupts::enable();
}

pub fn hlt() {
    Aarch64Interrupts::wait_for_interrupt();
}

pub fn save_and_disable_interrupts() -> InterruptState {
    Aarch64Interrupts::disable();
    todo!("P4: return the previous PSTATE.DAIF interrupt-mask state")
}

/// Restore a previously saved local interrupt state.
///
/// # Safety
/// The token must come from the same logical CPU and be restored in nested
/// critical-section order.
pub unsafe fn restore_interrupts(_state: InterruptState) {
    todo!("P4: restore the saved PSTATE.DAIF interrupt-mask state")
}

pub fn init_irq_controller() -> (u8, u8) {
    todo!("P4: initialize GICv3; AArch64 has no legacy PIC vector range")
}

pub fn unmask_irq(_irq: u8) {
    todo!("P4: route and unmask the requested GICv3 interrupt")
}

pub fn acknowledge_irq(_irq: u8) {
    todo!("P4: acknowledge and complete the GICv3 interrupt")
}
