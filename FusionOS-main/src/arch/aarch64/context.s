// AAPCS64 cooperative kernel-context switching for fusionOS AArch64.
//
// Rust calls aarch64_switch_context(old_slot, new_context). The saved frame is
// 112 bytes: x19..x28, x29, x30, and 16 bytes of alignment padding. The outgoing
// SP points at that frame and is stored in old_slot. A new context is the frame
// address returned by task.rs::initial_kernel_context.

.section .text.context, "ax", %progbits
.balign 16
.global aarch64_switch_context
.type aarch64_switch_context, %function
aarch64_switch_context:
    // Reserve the complete callee-saved frame without exceeding AAPCS64's
    // 16-byte stack-alignment rule. x0/x1 remain usable as argument registers.
    sub sp, sp, #112
    stp x19, x20, [sp, #0]
    stp x21, x22, [sp, #16]
    stp x23, x24, [sp, #32]
    stp x25, x26, [sp, #48]
    stp x27, x28, [sp, #64]
    stp x29, x30, [sp, #80]

    // Publish the outgoing frame before loading the incoming stack. Once SP
    // changes, no address in the previous stack is needed by this assembly.
    mov x2, sp
    str x2, [x0]
    mov sp, x1

    ldp x19, x20, [sp, #0]
    ldp x21, x22, [sp, #16]
    ldp x23, x24, [sp, #32]
    ldp x25, x26, [sp, #48]
    ldp x27, x28, [sp, #64]
    ldp x29, x30, [sp, #80]
    add sp, sp, #112

    // Return to the incoming task's saved LR. Initial task frames place their
    // entry address in x30; resumed frames return to their switch call site.
    ret
.size aarch64_switch_context, .-aarch64_switch_context


// Position-independent EL0 test code. It has no literal-pool, global-data, or
// stack references, so the kernel can execute it through a dedicated low user
// alias while keeping the original kernel text supervisor-only. The linker keeps
// this section in the executable text range.
.section .text.user, "ax", %progbits
.balign 4096
.global aarch64_user_yield_test_start
.global aarch64_user_yield_test_end
.type aarch64_user_yield_test_start, %function
aarch64_user_yield_test_start:
    // First SVC: exercise the complete argument save area and syscall number.
    mov x9, xzr
    mov x0, #0x10
    mov x1, #0x11
    mov x2, #0x12
    mov x3, #0x13
    mov x4, #0x14
    mov x5, #0x15
    mov x6, #0x16
    mov x7, #0x17
    mov x8, xzr
    svc #0

    // Reaching this instruction proves ELR/SP/SPSR restoration returned to EL0.
    // Preserve a marker in x9 for the second SVC; a nonzero return takes the
    // failure path and is rejected by the Rust-side frame checks.
    cbnz x0, .Lsvc_return_error
    mov x9, #0x5a5a
    b .Lsecond_svc
.Lsvc_return_error:
    mov x9, #0x0bad
.Lsecond_svc:
    mov x8, xzr
    svc #0

    // The test scheduler returns to boot during the second yield. If the user
    // task is resumed unexpectedly, remain in EL0 without touching kernel data.
.Luser_park:
    b .Luser_park
aarch64_user_yield_test_end:
.size aarch64_user_yield_test_start, .-aarch64_user_yield_test_start
