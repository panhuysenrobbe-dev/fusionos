//! Shared mini-assembler for ring-3 app code blobs (Part 6.1+).
//!
//! Why this exists next to the 5.4-local `Emit` in main.rs: the 5.4 one is
//! scoped to its own ktest function (syscall-layer tests); app code blobs
//! are built by the app registry (ui::app) and need a shared home. Fixed
//! encodings only, every line annotated; relative branches are emitted
//! with a placeholder displacement and patched at layout time, so all
//! offset arithmetic lives in exactly one place (patch_to_here).
//!
//! Register discipline for blobs: rbx is callee-saved THROUGH the syscall
//! stub (it pushes/pops the full set) — loop state lives in rbx/rcx, but
//! rcx is an argument register, so keep the persistent pointer in rbx and
//! only counters in rcx. rdi/rsi/rdx/r10 are clobbered by USE as syscall
//! arguments but otherwise preserved across syscalls like every register
//! except rax (the return value).

/// A byte-vector assembler. `Vec` allocation happens at BUILD time
/// (app launch), never at runtime in the app.
pub struct Emit(alloc::vec::Vec<u8>);

impl Emit {
    pub fn new() -> Self {
        Emit(alloc::vec::Vec::new())
    }

    /// Current byte offset — branch targets are recorded with this.
    pub fn pos(&self) -> usize {
        self.0.len()
    }

    /// Raw bytes, ready for spawn_user_task (must fit one 4 KiB page).
    pub fn finish(self) -> alloc::vec::Vec<u8> {
        self.0
    }

    fn imm32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    /// mov eax, imm32 — B8 + LE32 (zero-extends into rax)
    pub fn mov_eax_imm32(&mut self, v: u32) -> &mut Self {
        self.0.push(0xB8);
        self.imm32(v);
        self
    }

    /// mov edi, imm32 — BF + LE32 (arg0)
    pub fn mov_edi_imm32(&mut self, v: u32) -> &mut Self {
        self.0.push(0xBF);
        self.imm32(v);
        self
    }

    /// mov esi, imm32 — BE + LE32 (arg1)
    pub fn mov_esi_imm32(&mut self, v: u32) -> &mut Self {
        self.0.push(0xBE);
        self.imm32(v);
        self
    }

    /// mov edx, imm32 — BA + LE32 (arg2)
    pub fn mov_edx_imm32(&mut self, v: u32) -> &mut Self {
        self.0.push(0xBA);
        self.imm32(v);
        self
    }

    /// mov r10d, imm32 — 41 BA + LE32 (arg3; 32-bit write zero-extends)
    pub fn mov_r10d_imm32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&[0x41, 0xBA]);
        self.imm32(v);
        self
    }

    /// mov rdi, rax — 48 89 C7
    pub fn mov_rdi_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xC7]);
        self
    }

    /// mov rax, rsp — 48 89 E0
    pub fn mov_rax_rsp(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xE0]);
        self
    }

    /// sub rax, imm32 — 48 2D + LE32
    pub fn sub_rax_imm32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x2D]);
        self.imm32(v);
        self
    }

    /// xor edi, edi — 31 FF (arg0 = 0)
    pub fn xor_edi_edi(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x31, 0xFF]);
        self
    }

    /// syscall — 0F 05
    pub fn syscall(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x0F, 0x05]);
        self
    }

    /// jne rel32 — 0F 85 + disp32 placeholder. Returns the patch position.
    pub fn jne_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x0F, 0x85]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// jmp rel32 — E9 + disp32 placeholder. Returns the patch position.
    pub fn jmp_rel32(&mut self) -> usize {
        self.0.push(0xE9);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// Patch the placeholder at `at` so the branch lands at `target`
    /// (a recorded pos()). Works in both directions (displacement is
    /// signed): forward for error exits, backward for loops.
    pub fn patch_to(&mut self, at: usize, target: usize) {
        let disp = target as i64 - (at as i64 + 4);
        assert!(disp >= i32::MIN as i64 && disp <= i32::MAX as i64, "branch out of range");
        self.0[at..at + 4].copy_from_slice(&(disp as i32).to_le_bytes());
    }

    /// Patch the placeholder at `at` so the branch lands HERE.
    pub fn patch_to_here(&mut self, at: usize) {
        let here = self.0.len();
        self.patch_to(at, here);
    }

    /// SYS_EXIT with rax as the exit code: mov rdi, rax; mov eax, 1; syscall
    pub fn exit_with_rax(&mut self) -> &mut Self {
        self.mov_rdi_rax();
        self.mov_eax_imm32(crate::arch::x86_64::syscall::SYS_EXIT as u32);
        self.syscall()
    }

    // -----------------------------------------------------------------------
    // 6.10 ops (the real hello-window blob: subroutines, rbp frame,
    // strided rect loops). Every encoding is a fixed, annotated form.
    // -----------------------------------------------------------------------

    /// mov rbp, rsp — 48 89 E5
    pub fn mov_rbp_rsp(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xE5]);
        self
    }

    /// sub rsp, imm8 — 48 83 EC ib (allocate the blob's stack frame)
    pub fn sub_rsp_imm8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x83, 0xEC, v as u8]);
        self
    }

    /// lea rdi, [rbp+disp8] — 48 8D 7D ib (arg0 = &frame_slot)
    pub fn lea_rdi_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x7D, disp as u8]);
        self
    }

    /// mov rax, [rbp+disp8] — 48 8B 45 ib
    pub fn mov_rax_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8B, 0x45, disp as u8]);
        self
    }

    /// mov eax, [rbp+disp8] — 8B 45 ib (32-bit load: a pixel color)
    pub fn mov_eax_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x8B, 0x45, disp as u8]);
        self
    }

    /// mov [rbp+disp8], rax — 48 89 45 ib (store a resolved color)
    pub fn mov_at_rbp_rax(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0x45, disp as u8]);
        self
    }

    /// mov rbx, [rbp+disp8] — 48 8B 5D ib
    pub fn mov_rbx_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8B, 0x5D, disp as u8]);
        self
    }

    /// mov r12, [rbp+disp8] — 4C 8B 65 ib
    pub fn mov_r12_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8B, 0x65, disp as u8]);
        self
    }

    /// mov r13, [rbp+disp8] — 4C 8B 6D ib
    pub fn mov_r13_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8B, 0x6D, disp as u8]);
        self
    }

    /// mov r14, rax — 49 89 C6
    pub fn mov_r14_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x89, 0xC6]);
        self
    }

    /// mov r15, rax — 49 89 C7
    pub fn mov_r15_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x89, 0xC7]);
        self
    }

    /// mov rcx, r12 — 4C 89 E1
    pub fn mov_rcx_r12(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xE1]);
        self
    }

    /// mov rdx, r12 — 4C 89 E2 (arg2 = surface width)
    pub fn mov_rdx_r12(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xE2]);
        self
    }

    /// mov r10, r13 — 4D 89 EA (arg3 = surface height)
    pub fn mov_r10_r13(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4D, 0x89, 0xEA]);
        self
    }

    /// imul rcx, r13 — 49 0F AF CD (rcx *= surface height)
    pub fn imul_rcx_r13(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x0F, 0xAF, 0xCD]);
        self
    }

    /// imul rax, r12 — 49 0F AF C4 (rax *= surface width)
    pub fn imul_rax_r12(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x0F, 0xAF, 0xC4]);
        self
    }

    /// lea rax, [rdi+imm8] — 48 8D 47 ib
    pub fn lea_rax_rdi_imm8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x47, v as u8]);
        self
    }

    /// add rax, imm8 — 48 83 C0 ib
    pub fn add_rax_imm8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x83, 0xC0, v as u8]);
        self
    }

    /// lea rdx, [rbx + rax*4] — 48 8D 14 83 (pixel-row base pointer)
    pub fn lea_rdx_rbx_rax4(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x14, 0x83]);
        self
    }

    /// xor edx, edx — 31 D2
    pub fn xor_edx_edx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x31, 0xD2]);
        self
    }

    /// xor esi, esi — 31 F6 (arg1 = 0 / column counter)
    pub fn xor_esi_esi(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x31, 0xF6]);
        self
    }

    /// inc rdx — 48 FF C2
    pub fn inc_rdx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0xFF, 0xC2]);
        self
    }

    /// inc esi — FF C6
    pub fn inc_esi(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0xFF, 0xC6]);
        self
    }

    /// inc edi — FF C7
    pub fn inc_edi(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0xFF, 0xC7]);
        self
    }

    /// mov [rbx + rdx*4], eax — 89 04 93 (store bg pixel in the fill loop)
    pub fn mov_at_rbx_rdx4_eax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x89, 0x04, 0x93]);
        self
    }

    /// mov [rdx + rsi*4], r14d — 44 89 34 B2 (store rect pixel)
    pub fn mov_at_rdx_rsi4_r14d(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x44, 0x89, 0x34, 0xB2]);
        self
    }

    /// cmp rdx, rcx — 48 39 CA (flags = rdx - rcx)
    pub fn cmp_rdx_rcx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x39, 0xCA]);
        self
    }

    /// cmp edi, imm8 — 83 FF ib
    pub fn cmp_edi_imm8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x83, 0xFF, v as u8]);
        self
    }

    /// cmp esi, imm8 — 83 FE ib
    pub fn cmp_esi_imm8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x83, 0xFE, v as u8]);
        self
    }

    /// cmp rax, imm8 — 48 83 F8 ib
    pub fn cmp_rax_imm8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x83, 0xF8, v as u8]);
        self
    }

    /// test rax, rax — 48 85 C0
    pub fn test_rax_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x85, 0xC0]);
        self
    }

    /// jae rel32 — 0F 83 + disp32 placeholder. Returns the patch position.
    pub fn jae_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x0F, 0x83]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// js rel32 — 0F 88 + disp32 placeholder. Returns the patch position.
    pub fn js_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x0F, 0x88]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// call rel32 — E8 + disp32 placeholder. Returns the patch position.
    /// (patch_to's signed-displacement math is the same as jmp's.)
    pub fn call_rel32(&mut self) -> usize {
        self.0.push(0xE8);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// ret — C3
    pub fn ret(&mut self) -> &mut Self {
        self.0.push(0xC3);
        self
    }

    /// xchg r14, r15 — 4D 87 F7 (the color toggle: swap current/alt)
    pub fn xchg_r14_r15(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4D, 0x87, 0xF7]);
        self
    }

    /// lea r8, [rip+disp32] — 4C 8D 05 + disp32 placeholder (arg4 = &data).
    /// Returns the patch position; patch with the embedded data's pos().
    pub fn lea_r8_rip_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x4C, 0x8D, 0x05]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// lea rsi, [rip+disp32] — 48 8D 35 + disp32 placeholder (arg1 = &data).
    /// Returns the patch position; patch with the embedded data's pos().
    pub fn lea_rsi_rip_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x35]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// mov r10, rax — 49 89 C2 (arg3 = a computed pointer, e.g. stack scratch)
    pub fn mov_r10_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x89, 0xC2]);
        self
    }

    /// mov r9d, imm32 — 41 B9 + LE32 (arg5; 32-bit write zero-extends)
    pub fn mov_r9d_imm32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&[0x41, 0xB9]);
        self.imm32(v);
        self
    }

    /// Embed raw bytes (string data for SYS_UI_DRAW_TEXT).
    pub fn bytes(&mut self, data: &[u8]) -> &mut Self {
        self.0.extend_from_slice(data);
        self
    }

    // --- Part 7.8 (terminal view): arithmetic and frame-slot helpers ---

    /// sub rsp, imm32 — 48 81 EC + LE32 (frames deeper than 127 bytes)
    pub fn sub_rsp_imm32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x81, 0xEC]);
        self.imm32(v);
        self
    }

    /// lea rsi, [rbp+disp8] — 48 8D 75 ib (arg1 = frame slot address)
    pub fn lea_rsi_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x75, disp as u8]);
        self
    }

    /// lea rdx, [rbp+disp8] — 48 8D 55 ib (arg2 = frame slot address)
    pub fn lea_rdx_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x55, disp as u8]);
        self
    }

    /// lea r8, [rbp+disp8] — 4C 8D 45 ib (arg4 = frame slot address)
    pub fn lea_r8_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8D, 0x45, disp as u8]);
        self
    }

    /// mov rcx, [rbp+disp8] — 48 8B 4D ib
    pub fn mov_rcx_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8B, 0x4D, disp as u8]);
        self
    }

    /// mov rsi, [rbp+disp8] — 48 8B 75 ib
    pub fn mov_rsi_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8B, 0x75, disp as u8]);
        self
    }

    /// mov r9, [rbp+disp8] — 4C 8B 4D ib (arg5 = a saved length)
    pub fn mov_r9_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8B, 0x4D, disp as u8]);
        self
    }

    /// mov r14, [rbp+disp8] — 4C 8B 75 ib
    pub fn mov_r14_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8B, 0x75, disp as u8]);
        self
    }

    /// mov r15, [rbp+disp8] — 4C 8B 7D ib
    pub fn mov_r15_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8B, 0x7D, disp as u8]);
        self
    }

    /// mov [rbp+disp8], rcx — 48 89 4D ib
    pub fn mov_at_rbp_rcx(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0x4D, disp as u8]);
        self
    }

    /// mov rsi, r14 — 4C 89 F6
    pub fn mov_rsi_r14(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xF6]);
        self
    }

    /// mov rsi, rax — 48 89 C6 (arg1 = a computed value, e.g. a y offset)
    pub fn mov_rsi_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xC6]);
        self
    }

    /// mov rax, r13 — 4C 89 E8
    pub fn mov_rax_r13(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xE8]);
        self
    }

    /// mov rax, r14 — 4C 89 F0
    pub fn mov_rax_r14(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xF0]);
        self
    }

    /// mov rcx, rax — 48 89 C1
    pub fn mov_rcx_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xC1]);
        self
    }

    /// mov rdi, rbx — 48 89 DF (arg0 = a kept pointer)
    pub fn mov_rdi_rbx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xDF]);
        self
    }

    /// sub rax, rcx — 48 29 C8
    pub fn sub_rax_rcx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x29, 0xC8]);
        self
    }

    /// sub rax, [rbp+disp8] — 48 2B 45 ib
    pub fn sub_rax_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x2B, 0x45, disp as u8]);
        self
    }

    /// cmp rcx, rax — 48 39 C1
    pub fn cmp_rcx_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x39, 0xC1]);
        self
    }

    /// cmp r14, r15 — 4D 39 FE
    pub fn cmp_r14_r15(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4D, 0x39, 0xFE]);
        self
    }

    /// add r15, r14 — 4D 01 F7
    pub fn add_r15_r14(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4D, 0x01, 0xF7]);
        self
    }

    /// inc r14 — 49 FF C6
    pub fn inc_r14(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0xFF, 0xC6]);
        self
    }

    /// shl rax, imm8 — 48 C1 E0 ib (×16 row geometry, ×8 halves of a *9)
    pub fn shl_rax_imm8(&mut self, v: u8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0xC1, 0xE0, v]);
        self
    }

    /// shr rax, imm8 — 48 C1 E8 ib (/16 row geometry)
    pub fn shr_rax_imm8(&mut self, v: u8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0xC1, 0xE8, v]);
        self
    }

    /// imul rax, rax, imm8 — 48 6B C0 ib (small fixed scales, e.g. ×9)
    pub fn imul_rax_rax_imm8(&mut self, v: u8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x6B, 0xC0, v]);
        self
    }

    /// imul rax, rax, imm32 — 48 69 C0 id (fixed reciprocal/row geometry).
    pub fn imul_rax_rax_imm32(&mut self, v: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x69, 0xC0]);
        self.imm32(v as u32);
        self
    }

    /// rep stosd — F3 AB (fill rcx dwords at [rdi] with eax; DF=0 is
    /// guaranteed: the ABI requires it and the blob never sets DF, while
    /// the syscall path's FMASK clears it on every kernel re-entry)
    pub fn rep_stosd(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0xF3, 0xAB]);
        self
    }

    /// jbe rel32 — 0F 86 + disp32 placeholder. Returns the patch position.
    pub fn jbe_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x0F, 0x86]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    /// jz rel32 — 0F 84 + disp32 placeholder. Returns the patch position.
    pub fn jz_rel32(&mut self) -> usize {
        self.0.extend_from_slice(&[0x0F, 0x84]);
        let at = self.0.len();
        self.imm32(0);
        at
    }

    // --- disp32 frame slots (the 72-byte line buffer lives past -128) ---

    /// lea rdx, [rbp+disp32] — 48 8D 95 LE32
    pub fn lea_rdx_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x95]);
        self.imm32(disp as u32);
        self
    }

    /// lea r8, [rbp+disp32] — 4C 8D 85 LE32
    pub fn lea_r8_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8D, 0x85]);
        self.imm32(disp as u32);
        self
    }

    /// mov r9, [rbp+disp32] — 4C 8B 8D LE32
    pub fn mov_r9_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x8B, 0x8D]);
        self.imm32(disp as u32);
        self
    }

    /// mov rax, [rbp+disp32] — 48 8B 85 LE32
    pub fn mov_rax_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8B, 0x85]);
        self.imm32(disp as u32);
        self
    }

    // --- Part 7.4 (settings view): bit extraction and toggles ---

    /// and rax, imm8 — 48 83 E0 ib (mask a bit field out of the state)
    pub fn and_rax_imm8(&mut self, v: u8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x83, 0xE0, v]);
        self
    }

    /// xor rax, imm8 — 48 83 F0 ib (flip a toggle bit)
    pub fn xor_rax_imm8(&mut self, v: u8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x83, 0xF0, v]);
        self
    }

    /// or r14, rax — 49 09 C6 (fold a shifted field into the state word)
    pub fn or_r14_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x09, 0xC6]);
        self
    }

    // --- Part 7.6 (calculator view) ---

    /// sub rcx, rax — 48 29 C1 (right-align: x = width - text width)
    pub fn sub_rcx_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x29, 0xC1]);
        self
    }

    /// mov rdi, rcx — 48 89 CF (arg0 = the computed x)
    pub fn mov_rdi_rcx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x89, 0xCF]);
        self
    }

    /// mov rdx, [rbp+disp8] — 48 8B 55 ib (arg2 = a frame slot value)
    pub fn mov_rdx_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8B, 0x55, disp as u8]);
        self
    }

    // --- Part 7.7 (clock view) ---

    /// lea rsi, [rbp+disp32] — 48 8D B5 LE32 (arg1 = the deep line buffer;
    /// the clock's 72-byte line slot lives past the disp8 range)
    pub fn lea_rsi_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0xB5]);
        self.imm32(disp as u32);
        self
    }

    // --- Product Layer (responsive Notes renderer) ---

    /// mov rax, r12 — 4C 89 E0 (low u32 = surface width)
    pub fn mov_rax_r12(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xE0]);
        self
    }

    /// mov rdx, r13 — 4C 89 EA (start packed dimensions with height)
    pub fn mov_rdx_r13(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x4C, 0x89, 0xEA]);
        self
    }

    /// shl r10, 32 — 49 C1 E2 20 (height occupies the high u32)
    pub fn shl_r10_32(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0xC1, 0xE2, 32]);
        self
    }

    /// shl rdx, 32 — 48 C1 E2 20 (height occupies the high u32)
    pub fn shl_rdx_32(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0xC1, 0xE2, 32]);
        self
    }

    /// or r10, rax — 49 09 C2 (fold width into packed dimensions)
    pub fn or_r10_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x49, 0x09, 0xC2]);
        self
    }

    /// or rdx, rax — 48 09 C2 (fold width into packed dimensions)
    pub fn or_rdx_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x09, 0xC2]);
        self
    }

    /// mov edi, [rbp+disp32] — 8B BD LE32 (draw-text x)
    pub fn mov_edi_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x8B, 0xBD]);
        self.imm32(disp as u32);
        self
    }

    /// mov esi, [rbp+disp32] — 8B B5 LE32 (draw-text y)
    pub fn mov_esi_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x8B, 0xB5]);
        self.imm32(disp as u32);
        self
    }

    /// mov edx, [rbp+disp32] — 8B 95 LE32 (font size)
    pub fn mov_edx_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x8B, 0x95]);
        self.imm32(disp as u32);
        self
    }

    /// mov r10d, [rbp+disp32] — 44 8B 95 LE32 (semantic token)
    pub fn mov_r10d_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x44, 0x8B, 0x95]);
        self.imm32(disp as u32);
        self
    }
    // --- Native canvas apps: clipped rectangle fills ---

    /// mov eax, [rbp+disp32] — 8B 85 LE32 (zero-extended u32 coordinate)
    pub fn mov_eax_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x8B, 0x85]);
        self.imm32(disp as u32);
        self
    }

    /// mov ecx, [rbp+disp32] — 8B 8D LE32 (zero-extended u32 x coordinate)
    pub fn mov_ecx_at_rbp32(&mut self, disp: i32) -> &mut Self {
        self.0.extend_from_slice(&[0x8B, 0x8D]);
        self.imm32(disp as u32);
        self
    }

    /// add rax, rcx — 48 01 C8 (fold x into y * surface_width)
    pub fn add_rax_rcx(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x01, 0xC8]);
        self
    }

    /// lea rdi, [rbx + rax*4] — 48 8D 3C 83 (first destination pixel)
    pub fn lea_rdi_rbx_rax4(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x8D, 0x3C, 0x83]);
        self
    }

    /// add rdi, rax — 48 01 C7 (advance from one clipped row to the next)
    pub fn add_rdi_rax(&mut self) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0x01, 0xC7]);
        self
    }

    /// dec qword [rbp+disp8] — 48 FF 4D ib (remaining rectangle rows)
    pub fn dec_qword_at_rbp(&mut self, disp: i8) -> &mut Self {
        self.0.extend_from_slice(&[0x48, 0xFF, 0x4D, disp as u8]);
        self
    }
}
