// fusionOS AArch64 exception vectors for QEMU `virt`.
//
// VBAR_EL1 requires a 2 KiB-aligned table with sixteen 128-byte entries. P3
// keeps unexpected exceptions diagnostic/divergent, while lower-AArch64 SVC #0
// returns through a complete register restore and ERET.

// Save x0..x30, SP_EL0, ELR_EL1, SPSR_EL1, ESR_EL1, and FAR_EL1. The 304-byte
// frame is 16-byte aligned. Its first 272 bytes exactly match syscall::SvcFrame;
// ESR/FAR follow for the common diagnostic handler.
.macro SAVE_EXCEPTION_FRAME
    sub sp, sp, #304
    stp x0, x1,   [sp, #0]
    stp x2, x3,   [sp, #16]
    stp x4, x5,   [sp, #32]
    stp x6, x7,   [sp, #48]
    stp x8, x9,   [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    str x30,      [sp, #240]

    mrs x2, sp_el0
    str x2, [sp, #248]
    mrs x2, elr_el1
    str x2, [sp, #256]
    mrs x2, spsr_el1
    str x2, [sp, #264]
    mrs x2, esr_el1
    str x2, [sp, #272]
    mrs x2, far_el1
    str x2, [sp, #280]
    stp xzr, xzr, [sp, #288]
.endm

// Restore the architectural return state before reloading the general registers.
// SVC already places the instruction after SVC in ELR_EL1, so no PC adjustment is
// needed. ESR_EL1 and FAR_EL1 are diagnostic inputs and need not be restored.
.macro RESTORE_EXCEPTION_FRAME
    ldr x2, [sp, #248]
    msr sp_el0, x2
    ldr x2, [sp, #256]
    msr elr_el1, x2
    ldr x2, [sp, #264]
    msr spsr_el1, x2

    ldp x0, x1,   [sp, #0]
    ldp x2, x3,   [sp, #16]
    ldp x4, x5,   [sp, #32]
    ldp x6, x7,   [sp, #48]
    ldp x8, x9,   [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    ldr x30,      [sp, #240]
    add sp, sp, #304
.endm

.macro VECTOR target
    .balign 0x80
    b \target
.endm

.section .text.vectors, "ax", %progbits
.balign 0x800
.global aarch64_exception_vectors
.type aarch64_exception_vectors, %object
aarch64_exception_vectors:
    // Current EL, SP_EL0: synchronous, IRQ, FIQ, SError.
    VECTOR aarch64_sync_sp0
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector

    // Current EL, SP_ELx: the boot kernel uses this synchronous entry.
    VECTOR aarch64_sync_spx
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector

    // Lower EL, AArch64.
    VECTOR aarch64_sync_lower64
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector

    // Lower EL, AArch32.
    VECTOR aarch64_sync_lower32
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector
    VECTOR aarch64_unexpected_vector
    .balign 0x80
.size aarch64_exception_vectors, .-aarch64_exception_vectors

.section .text.exception_stubs, "ax", %progbits
.type aarch64_sync_sp0, %function
aarch64_sync_sp0:
    SAVE_EXCEPTION_FRAME
    mov x0, sp
    mov x1, #0
    bl aarch64_exception_dispatch
    b aarch64_exception_park

.type aarch64_sync_spx, %function
aarch64_sync_spx:
    SAVE_EXCEPTION_FRAME
    mov x0, sp
    mov x1, #4
    bl aarch64_exception_dispatch
    b aarch64_exception_park

.type aarch64_sync_lower64, %function
aarch64_sync_lower64:
    SAVE_EXCEPTION_FRAME
    mov x0, sp
    mov x1, #8
    bl aarch64_exception_dispatch
    // Rust returns only for a validated lower-AArch64 SVC #0. Every unexpected
    // exception remains inside the diagnostic park path.
    RESTORE_EXCEPTION_FRAME
    eret

.type aarch64_sync_lower32, %function
aarch64_sync_lower32:
    SAVE_EXCEPTION_FRAME
    mov x0, sp
    mov x1, #12
    bl aarch64_exception_dispatch
    b aarch64_exception_park

.type aarch64_unexpected_vector, %function
aarch64_unexpected_vector:
    SAVE_EXCEPTION_FRAME
    mov x0, sp
    mov x1, #0xff
    bl aarch64_exception_dispatch
    b aarch64_exception_park

// Enter the first user context prepared by task.rs. The cooperative context
// supplies the exception-frame address in callee-saved x19. Making that frame
// the active EL1 stack also gives the first SVC exactly the same stack layout as
// subsequent returns to this task.
.global aarch64_enter_user
.type aarch64_enter_user, %function
aarch64_enter_user:
    mov sp, x19
    RESTORE_EXCEPTION_FRAME
    eret
.size aarch64_enter_user, .-aarch64_enter_user

// All unexpected handlers are divergent. Keep exceptions masked and never
// return through a partially restored frame.
.global aarch64_exception_park
.type aarch64_exception_park, %function
aarch64_exception_park:
    wfi
    b aarch64_exception_park
