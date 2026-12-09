//! Minimal fusionOS AArch64 P3 crate root.
//!
//! This remains separate from the full x86_64 kernel. P1 established physical
//! boot, DTB handoff, and PL011 output. P2 Commit 1 installs VBAR_EL1 and proves
//! synchronous-abort diagnostics in real QEMU. Commit 2 validates DTB memory
//! ranges and initializes the portable bitmap frame allocator. Commit 3 builds
//! four-level TTBR0/TTBR1 hierarchies, enables the MMU, and verifies a higher-
//! half mapping. P3 Commit 1 proves cooperative AAPCS64 context switching on
//! two independent kernel stacks. Commit 2 enters EL0, services SVC #0 as
//! SYS_YIELD, switches tasks, and proves the privilege round trip. Commit 3
//! executes Rust from higher-half VMAs, removes the kernel identity aliases, and
//! retains only explicit lower user mappings. The final framebuffer commit
//! parses simple-framebuffer geometry, maps it into the higher half, configures
//! QEMU ramfb, and verifies real dark-gray pixels. Preemption, the production
//! scheduler, and physical-board display support remain later work.

#![no_std]
#![no_main]

// Keep the ARM crate minimal while reusing the architecture-neutral allocator.
#[path = "../../memory/frame_allocator.rs"]
mod frame_allocator;
#[path = "../../log.rs"]
mod log;
#[path = "../../arch/mod.rs"]
mod arch;
#[path = "../../platform/mod.rs"]
mod platform;

use core::panic::PanicInfo;

/// Rust entry called by `boot.s` with firmware's physical DTB address in x0.
#[no_mangle]
pub extern "C" fn kernel_main(dtb_address: usize) -> ! {
    if dtb_address == 0 {
        // QEMU can still report a missing handoff through its known PL011.
        arch::aarch64::serial::init(None);
        println!("[fail] ARM64 DTB handoff missing");
        park();
    }

    // Parse before the first UART access. Physical SDM845 hardware must not
    // receive speculative PL011 writes merely because QEMU uses that backend.
    // SAFETY: boot.s preserves firmware's physical DTB pointer. The parser
    // validates the header and every declared extent before using it.
    let boot_memory = match unsafe { arch::aarch64::dtb::parse(dtb_address) } {
        Ok(memory) => memory,
        Err(error) => {
            arch::aarch64::serial::init(None);
            println!("[fail] ARM64 DTB parse failed: {:?}", error);
            park();
        }
    };
    arch::aarch64::serial::init(boot_memory.serial);
    println!("[info] ARM64 serial backend: {}", arch::aarch64::serial::backend_name());
    if arch::aarch64::serial::is_sdm845_mock() {
        println!("[info] SDM845 mock: no enabled qcom,msm-uartdm DTB node; using QEMU PL011");
    }
    println!("[info] DTB address: {:#x}", dtb_address);

    let display = platform::sdm845::display::Display::probe(
        &boot_memory.display,
        boot_memory.framebuffer,
    );
    match display.backend() {
        platform::sdm845::display::Backend::DpuDsi => {
            println!("[info] SDM845 display: DT DPU/DSI topology found; panel bring-up deferred");
        }
        platform::sdm845::display::Backend::SimpleFramebuffer => {
            println!("[info] SDM845 display: DPU/DSI DT topology absent or incomplete; using simple-framebuffer fallback");
        }
        platform::sdm845::display::Backend::Unavailable => {
            println!("[info] SDM845 display: no DPU/DSI topology or simple-framebuffer; UART only");
        }
    }
    platform::sdm845::display::test_mock();
    println!("[ ok ] SDM845 display DT selection and bounded MMIO mock verified");

    arch::aarch64::interrupts::init();
    println!(
        "[ ok ] ARM64 VBAR_EL1 installed at {:#x}",
        arch::aarch64::interrupts::vector_base()
    );

    println!("[info] SDM845 touch: RMI4 I2C12 transport pending; running QEMU protocol mock");
    platform::sdm845::touch::test_mock();
    println!("[ ok ] SDM845 touch RMI4 F12 events and I2C paging mock verified");

    println!("[info] SDM845 PMIC: SPMI/RPMh transport pending; running QEMU register mocks");
    platform::sdm845::pmic::test_mock();
    println!("[ ok ] SDM845 PMIC charger, WLED4, and BQ27441 mocks verified");

    println!("[info] ARM64 DTB size: {:#x}", boot_memory.total_size);
    for (index, range) in boot_memory.memory.as_slice().iter().enumerate() {
        println!(
            "[info] ARM64 DTB RAM[{}]: {:#x}..{:#x} ({} MiB)",
            index,
            range.start,
            range.end,
            range.size() / (1024 * 1024)
        );
    }
    println!(
        "[info] ARM64 DTB firmware reservations: {}",
        boot_memory.reserved.len()
    );
    println!("[ ok ] ARM64 DTB memory map parsed");

    let memory = arch::aarch64::memory::init(&boot_memory);
    println!(
        "[info] ARM64 frame allocator: free={} total={} reservations={}",
        memory.free_frames, memory.frame_count, memory.reserved_count
    );
    println!("[info] ARM64 frame allocation probe: {:#x}", memory.probe_frame);
    println!("[ ok ] ARM64 frame allocator verified");

    let paging = arch::aarch64::paging::init(&boot_memory);
    let kernel_pc = kernel_main as *const () as u64;
    let execution_sp: u64;
    // SAFETY: reading SP proves which alias backs the active high Rust stack.
    unsafe { core::arch::asm!("mov {sp}, sp", sp = out(reg) execution_sp, options(nomem, nostack)) };
    assert!(kernel_pc >= arch::aarch64::paging::PHYS_OFFSET);
    assert!(execution_sp >= arch::aarch64::paging::PHYS_OFFSET);
    println!(
        "[info] ARM64 execution addresses: kernel_main={:#x} sp={:#x}",
        kernel_pc, execution_sp
    );
    println!("[ ok ] ARM64 higher-half kernel execution verified");
    assert!(paging.identity_map_removed);
    println!("[ ok ] ARM64 kernel identity map removed");
    println!("[info] TTBR0_EL1: {:#x}", paging.lower_root);
    println!("[info] TTBR1_EL1: {:#x}", paging.higher_root);
    println!("[info] MAIR_EL1: {:#x}", paging.mair);
    println!("[info] TCR_EL1: {:#x}", paging.tcr);
    println!("[ ok ] ARM64 MMU enabled: SCTLR_EL1={:#x}", paging.sctlr);
    println!(
        "[info] ARM64 higher-half proof: physical={:#x} virtual={:#x}",
        paging.test_frame, paging.test_alias
    );
    println!("[ ok ] ARM64 higher-half direct map read/write verified");

    if let Some(info) = boot_memory.framebuffer {
        println!(
            "[info] ARM64 simple-framebuffer: {}x{} stride={} size={:#x}",
            info.width, info.height, info.stride, info.size
        );
        let framebuffer = arch::aarch64::framebuffer::init(&info);
        println!(
            "[info] ARM64 framebuffer mapping: physical={:#x} virtual={:#x}",
            framebuffer.physical, framebuffer.virtual_address
        );
        assert!(framebuffer.virtual_address >= arch::aarch64::paging::PHYS_OFFSET);
        println!("[ ok ] ARM64 framebuffer higher-half device mapping verified");
        println!("[ ok ] ARM64 QEMU ramfb fw_cfg XRGB8888 scanout configured");
        println!("[ ok ] ARM64 framebuffer pixel write/readback verified");
        println!("[ ok ] ARM64 solid dark-gray screen verified");
    } else {
        println!("[info] ARM64 simple-framebuffer not present; UART-only boot");
    }

    let context = arch::aarch64::task::test_context_switching();
    println!(
        "[info] ARM64 context counters: task0={} task1={}",
        context.task_zero_count, context.task_one_count
    );
    println!(
        "[info] ARM64 context stacks: task0={:#x} task1={:#x}",
        context.task_zero_sp, context.task_one_sp
    );
    println!("[ ok ] ARM64 AAPCS64 context switch verified");

    let svc = arch::aarch64::task::test_svc_yield();
    println!(
        "[info] ARM64 SVC tasks: syscalls={} next-runs={} next-sp={:#x}",
        svc.syscall_count, svc.next_task_runs, svc.next_task_sp
    );
    println!(
        "[info] ARM64 SVC user mappings: code={:#x} stack={:#x}",
        svc.user_code_virtual, svc.user_stack_virtual
    );
    println!(
        "[info] ARM64 SVC privilege round trip: marker={:#x} user_sp={:#x}",
        svc.return_marker, svc.user_sp
    );
    assert!(svc.arguments_verified);
    println!("[info] ARM64 SVC arguments: x0..x7 and x8 verified");
    println!("[ ok ] ARM64 SYS_YIELD EL0 round trip verified");
    println!("[ ok ] ARM64 boot successful");

    // This does not return when the vector table works: the synchronous abort
    // handler prints ESR_EL1/FAR_EL1 with the MMU enabled and parks the CPU.
    arch::aarch64::interrupts::test_synchronous_abort();
    park();
}

fn park() -> ! {
    loop {
        arch::hlt();
    }
}

/// Report an early panic over the UART when possible, then park the boot CPU.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("[fail] ARM64 kernel panic: {}", info);
    park();
}
