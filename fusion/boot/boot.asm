; ============================================================================
; boot.asm — fusionOS 64-bit bootstrap (Multiboot2, higher-half kernel)
;
; GRUB loads the image at physical 1 MiB and jumps to `boot` in 32-bit
; protected mode. The Rust kernel is LINKED at PHYS_OFFSET + physical, so:
;
;   1. Build bootstrap page tables: identity-map the first 1 GiB (PML4[0],
;      so this stub keeps executing) AND map the same 1 GiB at PHYS_OFFSET
;      (PML4[256]) — the two slots share one P2 table, i.e. two aliases of
;      the same physical memory.
;   2. Enable PAE + long mode + paging, far-jump to 64-bit (still running
;      on the low identity alias).
;   3. Jump to the higher-half alias of this very code, switch rsp to the
;      higher-half stack, and call Rust _start.
;
; The identity map is torn down by memory::init once nothing needs it.
;
; Why the higher-half transition must happen HERE and not in Rust: a Rust
; "call" compiles to a relative branch inside the linked address space; it
; cannot express "continue this same instruction stream at the other alias".
; RIP itself must cross from the low alias to the high alias via an absolute
; transfer — and after the identity map is dropped, any RIP in the low half
; is an instant page fault. So the kernel's first Rust instruction already
; executes in the higher half.
; ============================================================================

global boot                   ; linker entry symbol (see linker.ld)
extern _start                 ; Rust entry point (src/main.rs)

MULTIBOOT2_MAGIC      equ 0xe85250d6
ARCHITECTURE_I386     equ 0
GRUB_BOOTLOADER_MAGIC equ 0x36d76289
PHYS_OFFSET           equ 0xFFFF800000000000

; ---------------------------------------------------------------------------
; Multiboot2 header (must be within the first 32 KiB of the kernel image)
; ---------------------------------------------------------------------------
section .multiboot_header
align 8
header_start:
    dd MULTIBOOT2_MAGIC
    dd ARCHITECTURE_I386
    dd header_end - header_start
    dd 0x100000000 - (MULTIBOOT2_MAGIC + ARCHITECTURE_I386 + (header_end - header_start))
%ifndef FB_WIDTH
    %define FB_WIDTH 1024
%endif
%ifndef FB_HEIGHT
    %define FB_HEIGHT 768
%endif
%ifdef FRAMEBUFFER
    ; Optional framebuffer request (run-fb / run-phone): asks GRUB for a
    ; linear framebuffer instead of text mode. Absent in the default build,
    ; so the VGA text path stays exercised. Phone builds override only the
    ; requested dimensions; the kernel reads back GRUB's actual mode.
    align 8
    dw 5            ; type = framebuffer
    dw 0            ; flags (0 = preference, not requirement)
    dd 20           ; size
    dd FB_WIDTH     ; width
    dd FB_HEIGHT    ; height
    dd 32           ; depth (bpp)
%endif
    ; required end tag
    align 8
    dw 0
    dw 0
    dd 8
header_end:

; ---------------------------------------------------------------------------
; Bootstrap page tables + stack (linked LOW, zeroed by the loader)
; ---------------------------------------------------------------------------
section .boot.bss nobits
align 16
stack_bottom:
    resb 131072             ; 128 KiB bootstrap/kernel stack. Declared FIRST so
                            ; it sits BELOW the page tables: a stack overflow
                            ; then grows into dead .boot.text, not into the
                            ; live paging structures. Debug ktest groups have
                            ; deep call chains and large formatting temporaries;
                            ; 64 KiB became marginal as Part 7.5 grew.
stack_top:
align 4096
p4_table:   resb 4096       ; PML4
p3_low:     resb 4096       ; PDPT for slot 0   (identity alias)
p3_high:    resb 4096       ; PDPT for slot 256 (higher-half alias)
p2_table:   resb 4096       ; PD shared by both aliases (512 x 2 MiB = 1 GiB)

; ---------------------------------------------------------------------------
; Minimal 64-bit GDT (only for the far jump; Rust installs the real one)
; ---------------------------------------------------------------------------
section .boot.rodata
gdt64:
    dq 0                                                ; null descriptor
.code: equ $ - gdt64
    dq (1<<41) | (1<<43) | (1<<44) | (1<<47) | (1<<53)  ; 64-bit code segment
.pointer:
    dw $ - gdt64 - 1
    dq gdt64

; ---------------------------------------------------------------------------
; 32-bit entry (executes at LOW addresses, linked low)
; ---------------------------------------------------------------------------
section .boot.text
bits 32
boot:
    mov esp, stack_top              ; low stack: paging is off, VMA == LMA here

    cmp eax, GRUB_BOOTLOADER_MAGIC
    jne .error

    mov edi, ebx                    ; Multiboot2 info PHYSICAL pointer -> rdi

    call set_up_page_tables
    call enable_paging

    lgdt [gdt64.pointer]
    jmp gdt64.code:long_mode_start

.error:
    mov dword [0xb8000], 0x4f524f45 ; "ER"
    mov dword [0xb8004], 0x4f3a4f52 ; "R:"
    hlt

; Identity-map the first 1 GiB AND alias it at PHYS_OFFSET, sharing one P2.
set_up_page_tables:
    mov eax, p3_low                 ; P4[0] -> p3_low -> p2 (identity)
    or eax, 0b11
    mov [p4_table], eax
    mov eax, p2_table
    or eax, 0b11
    mov [p3_low], eax

    mov eax, p3_high                ; P4[256] -> p3_high -> SAME p2 (alias)
    or eax, 0b11
    mov [p4_table + 256*8], eax
    mov eax, p2_table
    or eax, 0b11
    mov [p3_high], eax

    mov ecx, 0                      ; P2[i] -> 2 MiB page at (i * 2 MiB)
.map_p2_table:
    mov eax, 0x200000
    mul ecx
    or eax, 0b10000011              ; present | writable | huge
    mov [p2_table + ecx * 8], eax
    inc ecx
    cmp ecx, 512
    jne .map_p2_table
    ret

enable_paging:
    mov eax, p4_table
    mov cr3, eax

    mov eax, cr4                    ; PAE (required for long mode)
    or eax, 1 << 5
    mov cr4, eax

    mov ecx, 0xC0000080             ; EFER MSR: LME (long mode enable)
    rdmsr
    or eax, 1 << 8
    wrmsr

    mov eax, cr0                    ; paging on
    or eax, 1 << 31
    or eax, 1 << 0
    mov cr0, eax
    ret

; ---------------------------------------------------------------------------
; 64-bit entry: cross to the higher half, then call Rust
; ---------------------------------------------------------------------------
bits 64
long_mode_start:
    mov ax, 0
    mov ss, ax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax

    ; Absolute jump to the higher-half alias of the next instruction.
    ; `higher_half` is linked low (this section), so PHYS_OFFSET + <link
    ; address> is exactly the alias of the same physical bytes.
    mov rax, PHYS_OFFSET + higher_half
    jmp rax
higher_half:
    ; From here on EVERYTHING is higher-half: stack, code, data.
    mov rsp, PHYS_OFFSET + stack_top

    ; rdi already holds the multiboot2 physical pointer (SysV arg0)
    mov rax, _start                 ; absolute: _start's link address IS its
    call rax                        ; runtime address (linked high)

.halt:                              ; safety net if _start ever returns
    hlt
    jmp .halt
