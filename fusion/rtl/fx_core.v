`timescale 1ns/1ps
// ============================================================================
//  fx_core.v — Fusion CPU core v2: RV32IMAC + Zicsr + Zifencei, machine mode
//
//  Front end
//    * 96-bit fetch window (3 words) -> up to 2 instructions per clock,
//      16-bit compressed instructions expanded in fetch (fx_rvc)
//    * branch prediction in fetch: gshare (speculative history, repaired on
//      mispredict) + 8-entry return-address stack, or static BTFN
//    * 6-entry circular fetch queue decouples fetch from issue
//  Back end (WIDTH = 1 or 2 lanes, in order)
//    IQ -> ID/issue -> EX -> MEM -> WB
//    * dual issue (WIDTH=2): an older/younger pair issues together unless the
//      younger needs the older's result, both touch memory, both are
//      branches, or either is "complex" (mul/div, CSR, system, fence, AMO)
//    * forwarding from 4 sources (EX/MEM and MEM/WB of both lanes)
//    * load-use interlock, pipelined (2-cycle) or iterative mul, iterative div
//    * atomics at the memory bank, hardware misaligned loads/stores
//    * precise traps and interrupts (lane A), perf counters mhpmcounter3..9
// ============================================================================
module fx_core #(
    parameter [31:0] HARTID   = 32'd0,
    parameter        BPRED    = 1,
    parameter        FAST_MUL = 1,
    parameter [31:0] RESET_PC = 32'h8000_0000,
    parameter        GHR_BITS = 10,
    parameter        MUL_BITS = 8,
    parameter        DIV_BITS = 2,
    parameter        WIDTH    = 1,
    parameter        XLEN     = 32,
    parameter        DW       = XLEN,
    parameter        FPU      = 0,         // F + D extensions (RV64 only)
    parameter        SMODE    = 0          // supervisor + user modes, 64-bit PC (RV64 only)
)(
    input  wire        clk,
    input  wire        rst,
    output wire [31:0] i_addr,            // word-aligned fetch address
    input  wire [159:0] i_data,           // 5 consecutive words from i_addr (this core uses the first 3)
    input  wire        i_ready,           // fetch window valid this clock (L1 I-cache hit)
    output wire        d_req,
    output wire [2:0]  d_op,              // 0 load, 1 store, 2 amo, 3 lr, 4 sc
    output wire [4:0]  d_amo,
    output wire [31:0] d_addr,
    output wire [DW-1:0]   d_wdata,       // DW = 64 for RV64 cores, 32 for RV32 (fx_a32 adapts)
    output wire [DW/8-1:0] d_wstrb,
    output wire        d_lock,            // hold the crossbar (RV64 doubleword atomics)
    input  wire        d_ready,
    input  wire [DW-1:0]   d_rdata,
    input  wire        irq_timer,
    input  wire        irq_soft,
    input  wire        irq_ext,
    output wire        wfi_o,             // waiting in WFI (the PMU may stop this core's clock)
    input  wire [63:0] mtime
);
    localparam GB = GHR_BITS, QN = 6;
    localparam RV64 = (XLEN == 64);
    localparam HASF = (FPU != 0) && RV64;
    localparam HASS = (SMODE != 0) && RV64;
    localparam PW   = HASS ? 64 : 32;                 // program-counter width
    localparam OP_JAL = 7'b1101111, OP_JALR = 7'b1100111, OP_BR = 7'b1100011;

    wire        stall_mem, stall_ex, redirect;
    wire        wfi_hold;                 // WFI waits until an interrupt is pending in mip & mie
    wire [PW-1:0] redirect_pc;
    wire [GB-1:0] ghr_fix;
    wire [2:0]  ras_fix;

    // =====================================================================
    //  PMP: 8 regions (OFF / TOR / NA4 / NAPOT), 4-byte granularity, lock bits (SMODE builds)
    // =====================================================================
    localparam NPMP = 8;
    reg  [7:0]  pmpcfg  [0:NPMP-1];
    reg  [53:0] pmpaddr [0:NPMP-1];
    reg  [1:0]  priv;                                       // 3 machine, 1 supervisor, 0 user (always 3 without SMODE)
    // access of bytes [lo, hi] (physical) with permission bit pm (0 R, 1 W, 2 X) at privilege pv: allowed?
    // all state comes in as arguments: a function called from a continuous assignment is only re-evaluated
    // when its arguments change (IEEE 1364), so it must not read module registers directly
    wire [8*NPMP-1:0]  pmpc_all;
    wire [54*NPMP-1:0] pmpa_all;
    genvar pg;
    generate for (pg = 0; pg < NPMP; pg = pg + 1) begin : g_pmp
        assign pmpc_all[8*pg +: 8] = pmpcfg[pg]; assign pmpa_all[54*pg +: 54] = pmpaddr[pg];
    end endgenerate
    function pmp_okf(input [31:0] lo, input [31:0] hi, input [1:0] pm, input [1:0] pv,
                     input [8*NPMP-1:0] ca, input [54*NPMP-1:0] aa);
        integer k; reg found, mlo, mhi; reg [53:0] a_lo, a_hi, prev, m, ad; reg [7:0] c;
        begin
            pmp_okf = (pv == 2'd3); found = 1'b0; prev = 54'd0;
            a_lo = {24'd0, lo[31:2]}; a_hi = {24'd0, hi[31:2]};
            for (k = 0; k < NPMP; k = k + 1) begin
                c = ca[8*k +: 8]; ad = aa[54*k +: 54]; m = ad ^ (ad + 54'd1);
                case (c[4:3])
                    2'd1: begin mlo = (a_lo >= prev) && (a_lo < ad); mhi = (a_hi >= prev) && (a_hi < ad); end
                    2'd2: begin mlo = (a_lo == ad); mhi = (a_hi == ad); end
                    2'd3: begin mlo = ((a_lo & ~m) == (ad & ~m)); mhi = ((a_hi & ~m) == (ad & ~m)); end
                    default: begin mlo = 1'b0; mhi = 1'b0; end
                endcase
                if (!found && (mlo || mhi)) begin
                    found = 1'b1;
                    pmp_okf = mlo && mhi && ((pv == 2'd3 && !c[7]) || c[pm]);
                end
                prev = ad;
            end
        end
    endfunction
    `define PMP_OK(lo, hi, pm, pv) pmp_okf(lo, hi, pm, pv, pmpc_all, pmpa_all)

    // =====================================================================
    //  MMU (Sv39): 8-entry ITLB + 8-entry DTLB (4 KB / 2 MB / 1 GB pages), hardware page-table walker on the
    //  data port. Accessed/Dirty bits are kept by software: a clear A (or a clear D on a store) is a page fault.
    // =====================================================================
    reg  [XLEN-1:0] satp;
    reg         st_sum, st_mxr, st_mprv;
    reg  [1:0]  st_mpp;
    localparam NTLB = 8;
    reg         it_v [0:NTLB-1], dt_v [0:NTLB-1];
    reg  [26:0] it_vpn [0:NTLB-1], dt_vpn [0:NTLB-1];
    reg  [1:0]  it_lvl [0:NTLB-1], dt_lvl [0:NTLB-1];
    reg  [43:0] it_ppn [0:NTLB-1], dt_ppn [0:NTLB-1];
    reg  [5:0]  it_pm [0:NTLB-1], dt_pm [0:NTLB-1];            // D A U X W R
    wire [63:0] satp64 = satp;
    wire        sv39 = HASS && (satp64[63:60] == 4'd8);
    // {hit, perm[5:0], physical address[55:0]}
    // TLB contents packed into vectors so the lookup function takes them as arguments (see pmp_okf)
    localparam TE = 1 + 27 + 2 + 44 + 6;                       // valid, vpn, level, ppn, perm
    wire [TE*NTLB-1:0] it_all, dt_all;
    genvar tg;
    generate for (tg = 0; tg < NTLB; tg = tg + 1) begin : g_tlb
        assign it_all[TE*tg +: TE] = {it_v[tg], it_vpn[tg], it_lvl[tg], it_ppn[tg], it_pm[tg]};
        assign dt_all[TE*tg +: TE] = {dt_v[tg], dt_vpn[tg], dt_lvl[tg], dt_ppn[tg], dt_pm[tg]};
    end endgenerate
    function [62:0] tlb_look(input [63:0] va, input [TE*NTLB-1:0] tl);
        integer k; reg [26:0] vpn, tv; reg hit, m, tvv; reg [55:0] pa; reg [5:0] pm, tp; reg [1:0] lv; reg [43:0] pp;
        begin
            vpn = va[38:12]; hit = 1'b0; pa = 56'd0; pm = 6'd0;
            for (k = 0; k < NTLB; k = k + 1) begin
                {tvv, tv, lv, pp, tp} = tl[TE*k +: TE];
                m = tvv && tv[26:18] == vpn[26:18] && (lv == 2'd2 || tv[17:9] == vpn[17:9]) && (lv != 2'd0 || tv[8:0] == vpn[8:0]);
                if (m && !hit) begin
                    hit = 1'b1; pm = tp;
                    pa = (lv == 2'd2) ? {pp[43:18], va[29:0]} : (lv == 2'd1) ? {pp[43:9], va[20:0]} : {pp, va[11:0]};
                end
            end
            tlb_look = {hit, pm, pa};
        end
    endfunction
    // page permission for access acc (0 read, 1 write, 2 execute) at privilege pv
    function perm_okf(input [5:0] pm, input [1:0] acc, input [1:0] pv, input sum, input mxr);
        begin
            perm_okf = pm[4] && (acc != 2'd1 || pm[5]) &&
                       ((acc == 2'd2) ? pm[2] : (acc == 2'd1) ? pm[1] : (pm[0] || (mxr && pm[2]))) &&
                       ((pv == 2'd0) ? pm[3] : (pm[3] ? (acc != 2'd2 && sum) : 1'b1));
        end
    endfunction
    `define PERM_OK(pm, acc, pv) perm_okf(pm, acc, pv, st_sum, st_mxr)
    function canon(input [63:0] va); canon = (va[63:38] == 26'd0) || (va[63:38] == 26'h3FFFFFF); endfunction
    // page-table walker state (logic at the end of the module)
    reg         w_busy, w_isd, w_kill, w_tx;
    reg  [1:0]  w_lvl;
    reg  [55:0] w_a;
    reg  [63:0] w_va;
    reg         dfl_v, dfl_pf, ifl_v, ifl_pf;                // last walk failed: page fault (pf) or access fault
    reg  [63:0] dfl_va, ifl_va;
    wire        ptw_drive, tlb_flush, dmissA;

    // =====================================================================
    //  IF — fetch window, decompress, predict
    // =====================================================================
    reg  [PW-1:0] pc_f;
    reg         sd_pend, fhold;                       // straddle: low half of a page-crossing instruction held
    reg  [15:0] sd_lo;
    wire [63:0] pcf64 = pc_f;
    wire [63:0] fva64 = sd_pend ? pcf64 + 64'd2 : pcf64;
    wire        vm_i  = sv39 && priv != 2'd3;
    wire [62:0] itl   = tlb_look(fva64, it_all);
    wire        f_ifl = vm_i && ifl_v && ifl_va == fva64;
    wire        f_pf  = vm_i && (!canon(fva64) || (itl[62] && !`PERM_OK(itl[61:56], 2'd2, priv)) || (f_ifl && ifl_pf));
    wire        f_af  = vm_i && !f_pf && ((f_ifl && !ifl_pf) || (itl[62] && itl[55:32] != 24'd0));
    wire        f_miss = vm_i && canon(fva64) && !itl[62] && !f_ifl;
    wire        ffault = f_pf || f_af;
    wire [31:0] fpa   = (vm_i && !ffault) ? itl[31:0] : fva64[31:0];
    assign i_addr = {fpa[31:2], 2'b00};
    wire [95:0] win = pc_f[1] ? {16'd0, i_data[95:16]} : i_data[95:0];
    wire [31:0] r0 = sd_pend ? {i_data[15:0], sd_lo} : win[31:0];
    wire        straddle = vm_i && !sd_pend && (pc_f[11:1] == 11'h7FF) && (win[1:0] == 2'b11);
    wire        c0 = (r0[1:0] != 2'b11);
    // slot 1 starts at +2 or +4 bytes: expand both candidates in parallel, pick late
    wire [31:0] r1a = win[47:16], r1b = win[63:32];
    wire        c1a = (r1a[1:0] != 2'b11), c1b = (r1b[1:0] != 2'b11);
    wire [31:0] x0o, x1ao, x1bo;
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc0  (.c(r0[15:0]),  .x(x0o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc1a (.c(r1a[15:0]), .x(x1ao));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc1b (.c(r1b[15:0]), .x(x1bo));
    wire [31:0] e0 = c0 ? x0o : r0;
    wire        c1 = c0 ? c1a : c1b;
    wire [31:0] e1 = c0 ? (c1a ? x1ao : r1a) : (c1b ? x1bo : r1b);
    wire [PW-1:0] pc1 = pc_f + (c0 ? 32'd2 : 32'd4);
    wire        cf0 = (e0[6:0] == OP_JAL) || (e0[6:0] == OP_JALR) || (e0[6:0] == OP_BR);
    wire [12:0] grp_end = {1'b0, pc_f[11:0]} + (c0 ? 13'd2 : 13'd4) + (c1 ? 13'd2 : 13'd4);
    wire        two = (WIDTH == 2) && !cf0 &&            // fetch group of 2 unless slot 0 is a jump/branch
                      !sd_pend && (!vm_i || grp_end <= 13'd4096);   // with paging, never past the page end

    // the last instruction of the group carries the prediction
    wire [31:0] ex_  = two ? e1 : e0;
    wire [PW-1:0] px   = two ? pc1 : pc_f;
    wire [PW-1:0] seqx = px + ((two ? c1 : c0) ? 32'd2 : 32'd4);
    wire [6:0]  opx  = ex_[6:0];
    wire [4:0]  rdx  = ex_[11:7], rs1x = ex_[19:15];
    wire [31:0] immj = {{11{ex_[31]}}, ex_[31], ex_[19:12], ex_[20], ex_[30:21], 1'b0};
    wire [31:0] immb = {{19{ex_[31]}}, ex_[31], ex_[7], ex_[30:25], ex_[11:8], 1'b0};
    wire        jal_x = (opx == OP_JAL), br_x = (opx == OP_BR), jalr_x = (opx == OP_JALR);
    wire        lrd   = (rdx == 5'd1) || (rdx == 5'd5);
    wire        lrs   = (rs1x == 5'd1) || (rs1x == 5'd5);
    wire        call_x = (jal_x || jalr_x) && lrd;
    wire        pop_x  = jalr_x && lrs && (!lrd || rdx != rs1x);

    localparam BHT_N = (1 << GB);
    reg  [1:0]    bht [0:BHT_N-1];
    reg  [BHT_N-1:0] bvalid;
    reg  [GB-1:0] ghr;
    reg  [PW-1:0] ras [0:7];
    reg  [2:0]    ras_top;
    wire [GB-1:0] bidx_f   = pc_f[GB:1] ^ ghr;   // fetch-address indexed: lookup overlaps decode
    wire          ptaken_f = (BPRED && bvalid[bidx_f]) ? bht[bidx_f][1] : ex_[31];
    reg  [PW-1:0] pred_f;
    // branch/jump target = pc_f + slot offset + immediate (one 3-input add)
    wire [PW-1:0] soff = two ? (c0 ? 32'd2 : 32'd4) : 32'd0;
    wire [63:0] immj64 = {{32{immj[31]}}, immj}, immb64 = {{32{immb[31]}}, immb};
    wire [PW-1:0] tgt  = pc_f + soff + (jal_x ? immj64[PW-1:0] : immb64[PW-1:0]);
    always @(*) begin
        pred_f = seqx;
        if (jal_x) pred_f = tgt;
        else if (br_x) begin if (ptaken_f) pred_f = tgt; end
        else if (jalr_x && BPRED && pop_x) pred_f = ras[ras_top];
    end
    wire [2:0] ras_after = (pop_x && call_x) ? ras_top : pop_x ? ras_top - 3'd1 :
                           call_x ? ras_top + 3'd1 : ras_top;

    // =====================================================================
    //  fetch queue: circular buffer (issue only moves the head pointer)
    // =====================================================================
    localparam QA = 3;                                  // 8 slots, at most QN in use
    reg [PW-1:0] qr_pc [0:7], qr_pred [0:7];
    reg [31:0]   qr_ins [0:7];
    reg          qr_cmp [0:7], qr_xf [0:7];     // xf: instruction fetch fault (access, or page fault if xpf)
    reg          qr_xpf [0:7], qr_xhi [0:7];    // xhi: the fault is in the second half (tval = pc + 2)
    reg [GB-1:0] qr_bidx [0:7], qr_ghr [0:7];
    reg [2:0]    qr_rasb [0:7], qr_rasa [0:7];
    reg [QA-1:0] q_head, q_tail;
    reg [3:0]    q_cnt;
    wire         fetch_fire = (q_cnt <= QN - 2) && i_ready && !fhold && !f_miss && !ffault;   // a redirect overrides pc/queue state
    wire         push_f = (q_cnt <= QN - 2) && !fhold && ffault;          // fetch fault: one entry that traps in EX
    wire         push_n = fetch_fire && !straddle;
    wire [1:0]   n_push = push_n ? (two ? 2'd2 : 2'd1) : push_f ? 2'd1 : 2'd0;
    wire [1:0]   n_pop;
    wire [QA-1:0] hA = q_head, hB = q_head + 3'd1, t1 = q_tail + 3'd1;
    // head entries seen by issue (lane A = oldest)
    wire [PW-1:0] q_pcA = qr_pc[hA],  q_pcB = qr_pc[hB];
    wire [31:0] insA  = qr_ins[hA], insB  = qr_ins[hB];

    integer bi;
    initial for (bi = 0; bi < BHT_N; bi = bi + 1) bht[bi] = 2'b01;
    initial for (bi = 0; bi < 8; bi = bi + 1) ras[bi] = RESET_PC;     // defined contents before the first call
    always @(posedge clk) begin
        if (rst) begin
            pc_f <= RESET_PC; ras_top <= 3'd0; ghr <= {GB{1'b0}}; q_cnt <= 4'd0; q_head <= 3'd0; q_tail <= 3'd0;
            sd_pend <= 1'b0; fhold <= 1'b0;
        end else begin
            if (redirect) begin
                pc_f <= redirect_pc; q_cnt <= 4'd0; q_head <= 3'd0; q_tail <= 3'd0; sd_pend <= 1'b0; fhold <= 1'b0;
                if (BPRED) begin ghr <= ghr_fix; ras_top <= ras_fix; end
            end else begin
                q_head <= q_head + n_pop;
                q_tail <= q_tail + n_push;
                q_cnt  <= q_cnt - n_pop + n_push;
                if (fetch_fire && straddle) begin sd_pend <= 1'b1; sd_lo <= win[15:0]; end
                if (push_f) fhold <= 1'b1;
                if (push_n) begin
                    pc_f <= pred_f; sd_pend <= 1'b0;
                    if (BPRED) begin
                        if (br_x) ghr <= {ghr[GB-2:0], ptaken_f};
                        if (pop_x && call_x) ras[ras_top] <= seqx;
                        else if (call_x)     ras[ras_top + 3'd1] <= seqx;
                        ras_top <= ras_after;
                    end
                end
            end
        end
    end

    // fetch permission (PMP execute) for both slots of the group
    wire [31:0] fpa1 = fpa + (c0 ? 32'd2 : 32'd4);
    wire xf0 = HASS && (push_f || !`PMP_OK(fpa, fpa + (c0 ? 32'd1 : 32'd3), 2'd2, priv));
    wire xf1 = HASS && !`PMP_OK(fpa1, fpa1 + (c1 ? 32'd1 : 32'd3), 2'd2, priv);
    always @(posedge clk) begin
        if (n_push != 0) begin
            qr_pc[q_tail] <= pc_f; qr_ins[q_tail] <= e0; qr_cmp[q_tail] <= c0; qr_xf[q_tail] <= xf0;
            qr_xpf[q_tail] <= push_f && f_pf; qr_xhi[q_tail] <= push_f && sd_pend;
            qr_pred[q_tail] <= two ? pc1 : pred_f;
            qr_bidx[q_tail] <= bidx_f; qr_ghr[q_tail] <= ghr;
            qr_rasb[q_tail] <= ras_top; qr_rasa[q_tail] <= two ? ras_top : ras_after;
        end
        if (n_push == 2'd2) begin
            qr_pc[t1] <= pc1; qr_ins[t1] <= e1; qr_cmp[t1] <= c1; qr_pred[t1] <= pred_f; qr_xf[t1] <= xf1;
            qr_bidx[t1] <= bidx_f; qr_ghr[t1] <= ghr; qr_rasb[t1] <= ras_top; qr_rasa[t1] <= ras_after;
        end
    end

    // =====================================================================
    //  ID / issue
    // =====================================================================
    reg  [XLEN-1:0] rf [1:31];
    wire wbA, u1A, u2A, ldA, stA, amoA, brA, jalA, jalrA, luiA, auipcA, aluA, immA, mdA, csrA,
         ecallA, ebreakA, mretA, fenceiA, illA, cplxA, cfA, memA;
    wire wbB, u1B, u2B, ldB, stB, amoB, brB, jalB, jalrB, luiB, auipcB, aluB, immB, mdB, csrB,
         ecallB, ebreakB, mretB, fenceiB, illB, cplxB, cfB, memB;
    wire [XLEN-1:0] immvA, immvB;
    wire        wA, wB, fpA, fpldA, fpstA, frmuA, sretA, sfenceA, wfiA;
    wire [4:0]  rdA, rs1A, rs2A, rdB, rs1B, rs2B;
    wire [2:0]  f3A, f3B;
    fx_dec #(.XLEN(XLEN), .FPU(HASF), .SMODE(HASS)) u_decA (.ins(insA), .fp(fpA), .fpld(fpldA), .fpst(fpstA), .frmu(frmuA),
        .sret(sretA), .sfence(sfenceA), .wfi(wfiA), .wb(wbA), .u1(u1A), .u2(u2A), .ld(ldA), .st(stA), .amo(amoA), .br(brA),
        .jal(jalA), .jalr(jalrA), .lui(luiA), .auipc(auipcA), .alu(aluA), .immsel(immA), .md(mdA),
        .csr(csrA), .ecall(ecallA), .ebreak(ebreakA), .mret(mretA), .fencei(fenceiA), .ill(illA),
        .imm(immvA), .rd(rdA), .rs1(rs1A), .rs2(rs2A), .f3(f3A), .complex(cplxA), .cf(cfA), .memop(memA), .w(wA));
    fx_dec #(.XLEN(XLEN), .FPU(HASF), .SMODE(HASS)) u_decB (.ins(insB), .fp(), .fpld(), .fpst(), .frmu(), .sret(), .sfence(), .wfi(), .wb(wbB), .u1(u1B), .u2(u2B), .ld(ldB), .st(stB), .amo(amoB), .br(brB),
        .jal(jalB), .jalr(jalrB), .lui(luiB), .auipc(auipcB), .alu(aluB), .immsel(immB), .md(mdB),
        .csr(csrB), .ecall(ecallB), .ebreak(ebreakB), .mret(mretB), .fencei(fenceiB), .ill(illB),
        .imm(immvB), .rd(rdB), .rs1(rs1B), .rs2(rs2B), .f3(f3B), .complex(cplxB), .cf(cfB), .memop(memB), .w(wB));

    // write-back registers (needed for the ID bypass)
    reg         mwA_v, mwA_wb, mwB_v, mwB_wb, mwA_fld;
    reg  [4:0]  mwA_frd;
    reg  [4:0]  mwA_rd, mwB_rd;
    reg  [XLEN-1:0] mwA_val, mwB_val;
`define FX_RD(r) (((r) == 5'd0) ? {XLEN{1'b0}} : (mwB_v && mwB_wb && mwB_rd == (r)) ? mwB_val : \
        (mwA_v && mwA_wb && mwA_rd == (r)) ? mwA_val : rf[r])

    // ID/EX state (declared early for hazard checks)
    reg         deA_v, deB_v;
    reg  [4:0]  deA_rd, deB_rd;
    reg         deA_memrd, deB_memrd;
    reg         deA_fp, deA_fpld, deA_fpst, deA_frmu, emA_v, emA_fpld;
    // load-use hazard: a source register is the destination of a load now in EX
    // (written as macros, not functions, so every simulator sees every signal read)
`define FX_HAZ(r, u) ((u) && (r) != 5'd0 && ((deA_v && deA_memrd && (r) == deA_rd) || (deB_v && deB_memrd && (r) == deB_rd)))
    // FP loads write f[rd] in WB: an FP reader waits while one is in EX or MEM
    wire hazF  = HASF && (fpA || fpstA) && ((deA_v && deA_fpld) || (emA_v && emA_fpld));
    wire hazA  = `FX_HAZ(rs1A, u1A) || `FX_HAZ(rs2A, u2A) || hazF;
    wire hazB  = `FX_HAZ(rs1B, u1B) || `FX_HAZ(rs2B, u2B);
    wire rawAB = wbA && rdA != 5'd0 && ((u1B && rs1B == rdA) || (u2B && rs2B == rdA));
    wire issA  = (q_cnt != 0) && !hazA && !stall_mem && !stall_ex;
    reg  replay1;                                   // a lane-B access faulted: re-issue it alone, in lane A
    wire issB  = (WIDTH == 2) && issA && (q_cnt >= 2) && !cplxA && !cplxB && !(memA && memB) &&
                 !(HASS && (replay1 || qr_xf[hA] || qr_xf[hB])) &&
                 !(cfA && cfB) && !rawAB && !hazB;
    assign n_pop = issA ? (issB ? 2'd2 : 2'd1) : 2'd0;

    // =====================================================================
    //  ID/EX registers
    // =====================================================================
    reg  [PW-1:0] deA_pc, deA_pred, deB_pc, deB_pred;
    reg  [31:0] deA_ins, deB_ins;
    reg         deA_sret, deA_sfence, deA_wfi, deA_xf, deA_xpf, deA_xhi;
    reg  [XLEN-1:0] deA_imm, deA_rv1, deA_rv2, deB_imm, deB_rv1, deB_rv2;
    reg         deA_w, deB_w;
    reg  [4:0]  deA_rs1, deA_rs2, deB_rs1, deB_rs2;
    reg  [2:0]  deA_f3, deB_f3;
    reg         deA_cmp, deB_cmp;
    reg         deA_wb, deA_ld, deA_st, deA_amo, deA_br, deA_jal, deA_jalr, deA_lui, deA_auipc,
                deA_imms, deA_md, deA_csr, deA_ecall, deA_ebreak, deA_mret, deA_fencei, deA_ill;
    reg         deB_wb, deB_ld, deB_st, deB_br, deB_jal, deB_jalr, deB_lui, deB_auipc, deB_imms;
    reg  [GB-1:0] deA_bidx, deA_ghr, deB_bidx, deB_ghr;
    reg  [2:0]  deA_rasb, deA_rasa, deB_rasb, deB_rasa;

    // forwarding into EX: younger results first
    reg         emA_wb, emB_v, emB_wb;
    reg  [4:0]  emA_rd, emB_rd;
    reg  [XLEN-1:0] emA_res, emB_res;
`define FX_FWD(r, d) (((r) == 5'd0) ? {XLEN{1'b0}} : \
        (emB_v && emB_wb && emB_rd == (r)) ? emB_res : \
        (emA_v && emA_wb && emA_rd == (r)) ? emA_res : \
        (mwB_v && mwB_wb && mwB_rd == (r)) ? mwB_val : \
        (mwA_v && mwA_wb && mwA_rd == (r)) ? mwA_val : (d))
    wire [XLEN-1:0] fA1 = `FX_FWD(deA_rs1, deA_rv1), fA2 = `FX_FWD(deA_rs2, deA_rv2);
    wire [XLEN-1:0] fB1 = `FX_FWD(deB_rs1, deB_rv1), fB2 = `FX_FWD(deB_rs2, deB_rv2);

    always @(posedge clk) begin
        if (rst || redirect) begin deA_v <= 1'b0; deB_v <= 1'b0; end
        else if (stall_mem || stall_ex) begin
            deA_rv1 <= fA1; deA_rv2 <= fA2; deB_rv1 <= fB1; deB_rv2 <= fB2;
        end else begin
            deA_v <= issA; deB_v <= issB;
            // lane A
            deA_pc <= q_pcA; deA_ins <= insA; deA_pred <= qr_pred[hA]; deA_imm <= immvA;
            deA_cmp <= qr_cmp[hA]; deA_bidx <= qr_bidx[hA]; deA_ghr <= qr_ghr[hA]; deA_xf <= HASS && qr_xf[hA];
            deA_xpf <= qr_xpf[hA]; deA_xhi <= qr_xhi[hA];
            deA_rasb <= qr_rasb[hA]; deA_rasa <= qr_rasa[hA];
            deA_rv1 <= `FX_RD(rs1A); deA_rv2 <= `FX_RD(rs2A);
            deA_rd <= wbA ? rdA : 5'd0; deA_rs1 <= u1A ? rs1A : 5'd0; deA_rs2 <= u2A ? rs2A : 5'd0;
            deA_f3 <= f3A; deA_memrd <= ldA || amoA;
            deA_wb <= wbA; deA_ld <= ldA; deA_st <= stA; deA_amo <= amoA; deA_br <= brA; deA_jal <= jalA;
            deA_jalr <= jalrA; deA_lui <= luiA; deA_auipc <= auipcA; deA_imms <= immA; deA_md <= mdA;
            deA_csr <= csrA; deA_ecall <= ecallA; deA_ebreak <= ebreakA; deA_mret <= mretA;
            deA_fencei <= fenceiA; deA_ill <= illA; deA_w <= wA;
            deA_fp <= fpA; deA_fpld <= fpldA; deA_fpst <= fpstA; deA_frmu <= frmuA;
            deA_sret <= sretA; deA_sfence <= sfenceA; deA_wfi <= wfiA;
            // lane B
            deB_pc <= q_pcB; deB_ins <= insB; deB_pred <= qr_pred[hB]; deB_imm <= immvB;
            deB_cmp <= qr_cmp[hB]; deB_bidx <= qr_bidx[hB]; deB_ghr <= qr_ghr[hB];
            deB_rasb <= qr_rasb[hB]; deB_rasa <= qr_rasa[hB];
            deB_rv1 <= `FX_RD(rs1B); deB_rv2 <= `FX_RD(rs2B);
            deB_rd <= wbB ? rdB : 5'd0; deB_rs1 <= u1B ? rs1B : 5'd0; deB_rs2 <= u2B ? rs2B : 5'd0;
            deB_f3 <= f3B; deB_memrd <= ldB;
            deB_wb <= wbB; deB_ld <= ldB; deB_st <= stB; deB_br <= brB; deB_jal <= jalB;
            deB_jalr <= jalrB; deB_lui <= luiB; deB_auipc <= auipcB; deB_imms <= immB; deB_w <= wB;
        end
    end

    // =====================================================================
    //  EX — two lanes
    // =====================================================================
    wire [XLEN-1:0] resA0, addrA, resB, addrB;
    wire [PW-1:0] nextA, nextB;
    wire        takeA, takeB;
    fx_exu #(.XLEN(XLEN), .PCW(PW)) u_exA (.pc(deA_pc), .imm(deA_imm), .a(fA1), .b(fA2), .f3(deA_f3), .bit30(deA_ins[30]),
        .immsel(deA_imms), .br(deA_br), .jal(deA_jal), .jalr(deA_jalr), .lui(deA_lui), .auipc(deA_auipc),
        .cmp(deA_cmp), .w(deA_w), .res(resA0), .next_pc(nextA), .addr(addrA), .take(takeA));
    fx_exu #(.XLEN(XLEN), .PCW(PW)) u_exB (.pc(deB_pc), .imm(deB_imm), .a(fB1), .b(fB2), .f3(deB_f3), .bit30(deB_ins[30]),
        .immsel(deB_imms), .br(deB_br), .jal(deB_jal), .jalr(deB_jalr), .lui(deB_lui), .auipc(deB_auipc),
        .cmp(deB_cmp), .w(deB_w), .res(resB), .next_pc(nextB), .addr(addrB), .take(takeB));
    wire [PW-1:0] seqA  = deA_pc + (deA_cmp ? 32'd2 : 32'd4);
    wire        mispA = (nextA != deA_pred);
    wire        mispB = deB_v && (nextB != deB_pred);

    // ---------------------------------------------------------- mul / div (lane A)
    wire        is_mul  = deA_md && !deA_f3[2];
    wire        is_div  = deA_md &&  deA_f3[2];
    wire        md_slow = deA_md;                    // every mul/div uses the multi-cycle engine
    wire        a_sgn_m = (deA_f3 == 3'd1 || deA_f3 == 3'd2);
    wire        b_sgn_m = (deA_f3 == 3'd1);
    // RV64 word ops (mulw/divw/...): full-width op on the low 32 bits extended per signedness, result sign-extended
    wire [63:0] wa64 = (is_div && deA_f3[0]) ? {32'd0, fA1[31:0]} : {{32{fA1[31]}}, fA1[31:0]};
    wire [63:0] wb64 = (is_div && deA_f3[0]) ? {32'd0, fA2[31:0]} : {{32{fA2[31]}}, fA2[31:0]};
    wire [XLEN-1:0] oa = deA_w ? wa64[XLEN-1:0] : fA1;
    wire [XLEN-1:0] ob = deA_w ? wb64[XLEN-1:0] : fA2;
    // FAST_MUL cores: operands are registered, the array multiplies in its own pipeline cycle
    reg  signed [XLEN:0] ma_r, mb_r;
    reg  [2*XLEN+1:0] mprod_r;
    reg         mfast;                               // current op uses the array multiplier
    wire signed [2*XLEN+1:0] mp_w = FAST_MUL ? ma_r * mb_r : $signed({(2*XLEN+2){1'b0}});   // keep it signed

    reg         md_busy, md_done;
    reg  [6:0]  md_cnt;
    reg  [XLEN-1:0] md_res, md_raw, md_b, md_q, md_a_orig;
    reg  [XLEN:0]   md_r;
    reg  [2*XLEN-1:0] md_acc, md_mc;
    reg         md_neg_q, md_neg_r, md_isdiv, md_hi, md_div0, md_ovf, md_w;
    reg  [2:0]  md_f3;
    wire        take_irq;
    wire        md_start = deA_v && md_slow && !md_busy && !md_done && !stall_mem && !take_irq;
    assign stall_ex = (deA_v && md_slow && !md_done) || (fp_go && !fpu_done) || dmissA || wfi_hold;
    wire        a_neg = (is_div ? !deA_f3[0] : a_sgn_m) && oa[XLEN-1];
    wire        b_neg = (is_div ? !deA_f3[0] : b_sgn_m) && ob[XLEN-1];
    wire [XLEN-1:0] a_abs = a_neg ? -oa : oa;
    wire [XLEN-1:0] b_abs = b_neg ? -ob : ob;

    // ---------------------------------------------------------------- F/D (lane A, multi-cycle)
    reg  [63:0] frf [0:31];
    integer fi;
    initial for (fi = 0; fi < 32; fi = fi + 1) frf[fi] = 64'd0;
    reg  [1:0]  fs;                                  // mstatus.FS
    reg  [2:0]  frm;
    reg  [4:0]  fflags;
    wire [63:0] frs1 = frf[deA_ins[19:15]], frs2 = frf[deA_ins[24:20]], frs3 = frf[deA_ins[31:27]];
    wire [2:0]  rm_eff = (deA_ins[14:12] == 3'd7) ? frm : deA_ins[14:12];
    wire        fp_any = HASF && (deA_fp || deA_fpld || deA_fpst);
    wire        fp_ill = fp_any && (fs == 2'd0 || (deA_frmu && rm_eff > 3'd4));
    wire        fpu_busy, fpu_done;
    wire [63:0] fpu_res;
    wire [4:0]  fpu_flags;
    wire        fp_go    = HASF && deA_v && deA_fp && !fp_ill;
    wire        ex_fire;
    wire        fpu_start = fp_go && !fpu_busy && !fpu_done && !stall_mem && !take_irq;
    generate if (HASF) begin : g_fpu
        fx_fpu #(.XLEN(XLEN)) u_fpu (.clk(clk), .rst(rst), .start(fpu_start), .ack(ex_fire), .kill(1'b0), .ins(deA_ins),
            .rm(rm_eff), .fa(frs1), .fb(frs2), .fc(frs3), .xa(fA1), .busy(fpu_busy), .done(fpu_done),
            .res(fpu_res), .flags(fpu_flags));
    end else begin : g_nofpu
        assign fpu_busy = 1'b0; assign fpu_done = 1'b0; assign fpu_res = 64'd0; assign fpu_flags = 5'd0;
    end endgenerate

    // ---------------------------------------------------------------- CSRs + privilege
    reg  [63:0] c_cycle, c_instret, c_br, c_miss, c_smem, c_sex, c_sld, c_irq, c_dual;
    reg         st_mie, st_mpie, ie_msie, ie_mtie, ie_meie;
    reg         st_sie, st_spie, st_spp, st_tvm, st_tw, st_tsr;
    reg         ie_ssie, ie_stie, ie_seie, ip_ssip, ip_stip, ip_seip;
    reg  [15:0] medeleg;
    reg  [11:0] mideleg;
    reg  [31:0] mcounteren, scounteren;
    reg  [XLEN-1:0] mtvec, mepc, mcause, mtval, mscratch, stvec, sepc, scause, stval, sscratch;
    wire [11:0] csr_a = deA_ins[31:20];
    reg  [XLEN-1:0] csr_old;
    reg         csr_known;
    localparam [63:0] MISA = HASF ? (HASS ? 64'h8000_0000_0014_112D : 64'h8000_0000_0000_112D) :   // RV64 IMAFDC (+S,U)
                             HASS ? 64'h8000_0000_0014_1105 :
                             RV64 ? 64'h8000_0000_0000_1105 : 64'h4000_1105;                          // RV64/RV32 IMAC
    wire [1:0]  fsv   = HASF ? fs : 2'd0;
    wire [1:0]  mppv  = HASS ? st_mpp : 2'b11;
    wire [63:0] mst64 = HASS ? {(fsv == 2'd3), 27'd0, 2'b10, 2'b10, 9'd0, st_tsr, st_tw, st_tvm, st_mxr, st_sum, st_mprv,
                                2'b00, fsv, mppv, 2'b00, st_spp, st_mpie, 1'b0, st_spie, 1'b0, st_mie, 1'b0, st_sie, 1'b0}
                             : {(fsv == 2'd3), {(63 - 15){1'b0}}, fsv, 2'b11, 3'd0, st_mpie, 3'd0, st_mie, 3'd0};
    wire [63:0] SSTATUS_MASK = 64'h8000_0003_000C_6122;     // SD UXL MXR SUM FS SPP SPIE SIE
    wire [63:0] mst_v = RV64 ? mst64 : {mst64[63], 16'd0, mst64[14:0]};
    wire [11:0] mip_v = {irq_ext, 1'b0, HASS & ip_seip, 1'b0, irq_timer, 1'b0, HASS & ip_stip, 1'b0, irq_soft, 1'b0, HASS & ip_ssip, 1'b0};
    wire [11:0] mie_v = {ie_meie, 1'b0, HASS & ie_seie, 1'b0, ie_mtie, 1'b0, HASS & ie_stie, 1'b0, ie_msie, 1'b0, HASS & ie_ssie, 1'b0};
    wire [11:0] SIRQ  = 12'h222;                            // supervisor interrupt bits (SEI, STI, SSI)
    wire [63:0] medeleg64 = medeleg, mideleg64 = mideleg, mip64 = mip_v, mie64 = mie_v;
    wire [63:0] sip64 = mip_v & mideleg & SIRQ, sie64 = mie_v & mideleg & SIRQ;
    always @(*) begin
        csr_known = 1'b1;
        case (csr_a)
            12'h300: csr_old = mst_v[XLEN-1:0];
            12'h001: csr_old = HASF ? {{(XLEN-5){1'b0}}, fflags} : {XLEN{1'b0}};
            12'h002: csr_old = HASF ? {{(XLEN-3){1'b0}}, frm} : {XLEN{1'b0}};
            12'h003: csr_old = HASF ? {{(XLEN-8){1'b0}}, frm, fflags} : {XLEN{1'b0}};
            12'h301: csr_old = MISA[XLEN-1:0];
            12'h304: csr_old = mie64[XLEN-1:0];
            12'h305: csr_old = mtvec;
            12'h340: csr_old = mscratch;
            12'h341: csr_old = mepc;
            12'h342: csr_old = mcause;
            12'h343: csr_old = mtval;
            12'h344: csr_old = mip64[XLEN-1:0];
            12'hF14: csr_old = HARTID;
            12'hB00, 12'hC00: csr_old = c_cycle[XLEN-1:0];
            12'hB80, 12'hC80: csr_old = RV64 ? {XLEN{1'b0}} : c_cycle[63:32];
            12'hC01: csr_old = mtime[XLEN-1:0];
            12'hC81: csr_old = RV64 ? {XLEN{1'b0}} : mtime[63:32];
            12'hB02, 12'hC02: csr_old = c_instret[XLEN-1:0];
            12'hB82, 12'hC82: csr_old = RV64 ? {XLEN{1'b0}} : c_instret[63:32];
            12'hB03, 12'hC03: csr_old = c_br[31:0];
            12'hB04, 12'hC04: csr_old = c_miss[31:0];
            12'hB05, 12'hC05: csr_old = c_smem[31:0];
            12'hB06, 12'hC06: csr_old = c_sex[31:0];
            12'hB07, 12'hC07: csr_old = c_sld[31:0];
            12'hB08, 12'hC08: csr_old = c_irq[31:0];
            12'hB09, 12'hC09: csr_old = c_dual[31:0];               // cycles that issued 2 instructions
            // supervisor level (SMODE)
            12'h100: begin csr_old = (mst64 & SSTATUS_MASK); csr_known = HASS; end
            12'h104: begin csr_old = sie64[XLEN-1:0]; csr_known = HASS; end
            12'h105: begin csr_old = stvec; csr_known = HASS; end
            12'h106: begin csr_old = {{(XLEN-32){1'b0}}, scounteren}; csr_known = HASS; end
            12'h140: begin csr_old = sscratch; csr_known = HASS; end
            12'h141: begin csr_old = sepc; csr_known = HASS; end
            12'h142: begin csr_old = scause; csr_known = HASS; end
            12'h143: begin csr_old = stval; csr_known = HASS; end
            12'h144: begin csr_old = sip64[XLEN-1:0]; csr_known = HASS; end
            12'h180: begin csr_old = satp; csr_known = HASS; end
            12'h10A: begin csr_old = {XLEN{1'b0}}; csr_known = HASS; end       // senvcfg (nothing optional)
            12'h302: begin csr_old = medeleg64[XLEN-1:0]; csr_known = HASS; end
            12'h303: begin csr_old = mideleg64[XLEN-1:0]; csr_known = HASS; end
            12'h306: begin csr_old = {{(XLEN-32){1'b0}}, mcounteren}; csr_known = HASS; end
            12'h3A0: begin csr_old = {pmpcfg[7], pmpcfg[6], pmpcfg[5], pmpcfg[4], pmpcfg[3], pmpcfg[2], pmpcfg[1], pmpcfg[0]}; csr_known = HASS; end
            12'h3B0, 12'h3B1, 12'h3B2, 12'h3B3, 12'h3B4, 12'h3B5, 12'h3B6, 12'h3B7:
                     begin csr_old = {10'd0, pmpaddr[csr_a[2:0]]}; csr_known = HASS; end
            default: begin
                csr_old = {XLEN{1'b0}};
                // read-as-zero machine registers: ids, envcfg, counter inhibit, events, PMP (0 entries), triggers
                csr_known = !HASS || csr_a == 12'hF11 || csr_a == 12'hF12 || csr_a == 12'hF13 || csr_a == 12'hF15 ||
                            csr_a == 12'h30A || csr_a == 12'h320 || (csr_a >= 12'h323 && csr_a <= 12'h33F) ||
                            (csr_a >= 12'h3A0 && csr_a <= 12'h3EF) || (csr_a >= 12'h7A0 && csr_a <= 12'h7A3) ||
                            (csr_a >= 12'hB0A && csr_a <= 12'hB1F) || (csr_a >= 12'hC0A && csr_a <= 12'hC1F);
            end
        endcase
    end
    wire [XLEN-1:0] csr_src = deA_f3[2] ? {{(XLEN-5){1'b0}}, deA_ins[19:15]} : fA1;
    wire        csr_we  = (deA_f3[1:0] == 2'd1) || (deA_ins[19:15] != 5'd0);
    wire [XLEN-1:0] csr_new = (deA_f3[1:0] == 2'd1) ? csr_src :
                          (deA_f3[1:0] == 2'd2) ? (csr_old | csr_src) : (csr_old & ~csr_src);
    // access rules: privilege level in address bits 9:8, read-only in 11:10, counter enables, TVM for satp
    wire        cnt_csr = (csr_a[11:8] == 4'hC) && (csr_a[7:5] == 3'd0);       // cycle/time/instret/hpmcounterN
    wire        cnt_deny = HASS && cnt_csr && ((priv == 2'd1 && !mcounteren[csr_a[4:0]]) ||
                           (priv == 2'd0 && !(mcounteren[csr_a[4:0]] && scounteren[csr_a[4:0]])));
    wire        csr_ill = deA_csr && ((csr_we && (csr_a[11:10] == 2'b11)) ||
                          (HASF && fs == 2'd0 && (csr_a == 12'h001 || csr_a == 12'h002 || csr_a == 12'h003)) ||
                          (HASS && (!csr_known || priv < csr_a[9:8] || cnt_deny ||
                                    (csr_a == 12'h180 && priv == 2'd1 && st_tvm))));
    // privileged instructions
    wire        priv_ill = HASS && ((deA_mret && priv != 2'd3) || (deA_sret && (priv == 2'd0 || (priv == 2'd1 && st_tsr))) ||
                           (deA_sfence && (priv == 2'd0 || (priv == 2'd1 && st_tvm))) || (deA_wfi && priv != 2'd3 && st_tw));

    // ---------------------------------------------------------------- traps
    // interrupts: machine-level ones unless delegated; delegated ones go to S and never interrupt M mode
    wire [11:0] pend  = mip_v & mie_v;
    wire        m_en  = (priv != 2'd3) || st_mie;
    wire        s_en  = HASS && ((priv == 2'd0) || (priv == 2'd1 && st_sie));
    wire [11:0] m_pend = pend & ~mideleg & {12{m_en}};
    wire [11:0] s_pend = pend &  mideleg & {12{s_en}};
    wire [11:0] t_pend = (m_pend != 0) ? m_pend : s_pend;
    wire        irq_to_s = (m_pend == 0);
    wire [3:0]  irq_code = t_pend[11] ? 4'd11 : t_pend[3] ? 4'd3 : t_pend[7] ? 4'd7 :
                           t_pend[9] ? 4'd9 : t_pend[1] ? 4'd1 : 4'd5;
    // WFI completes first when an interrupt arrives, so the interrupt is taken after it (mepc = the next instruction)
    assign wfi_hold = deA_v && deA_wfi && !priv_ill && (pend == 12'd0);
    assign wfi_o    = wfi_hold && !stall_mem;
    assign take_irq = deA_v && (t_pend != 0) && !stall_mem && !md_busy && !md_done && !fpu_busy && !fpu_done &&
                      !(deA_wfi && !priv_ill);

    assign ex_fire = deA_v && !stall_mem && !stall_ex && !take_irq;
    // data access permission (PMP) in EX; MPRV makes M-mode loads/stores use MPP's privilege
    wire [1:0]  dpriv  = (priv == 2'd3 && st_mprv) ? st_mpp : priv;
    wire [3:0]  szA = (deA_f3[1:0] == 2'd0) ? 4'd1 : (deA_f3[1:0] == 2'd1) ? 4'd2 : (deA_f3[1:0] == 2'd2) ? 4'd4 : 4'd8;
    wire [3:0]  szB = (deB_f3[1:0] == 2'd0) ? 4'd1 : (deB_f3[1:0] == 2'd1) ? 4'd2 : (deB_f3[1:0] == 2'd2) ? 4'd4 : 4'd8;
    wire        a_lr  = deA_amo && deA_ins[31:27] == 5'b00010;
    wire        a_rd  = deA_ld || a_lr;                          // load-type access (cause 5)
    wire        a_wr  = deA_st || (deA_amo && !a_lr);            // store / AMO (cause 7)
    // Sv39 translation of the data address (lane A: full checks; lane B: anything unusual is replayed in lane A)
    wire        vm_d  = sv39 && dpriv != 2'd3;
    wire [63:0] vaA = addrA, vaB = addrB;
    wire [62:0] dlA = tlb_look(vaA, dt_all), dlB = tlb_look(vaB, dt_all);
    wire        memA_x = a_rd || a_wr;
    wire        crossA = vm_d && memA_x && ({1'b0, vaA[11:0]} + szA > 13'd4096);     // crosses a page: misaligned trap
    wire        d_flA  = vm_d && dfl_v && dfl_va == vaA;
    wire        dpfA  = vm_d && memA_x && !crossA && (!canon(vaA) || (dlA[62] && !`PERM_OK(dlA[61:56], a_wr ? 2'd1 : 2'd0, dpriv)) ||
                                                      (d_flA && dfl_pf));
    wire        dafA  = vm_d && memA_x && !crossA && !dpfA && ((d_flA && !dfl_pf) || (dlA[62] && dlA[55:32] != 24'd0));
    assign      dmissA = deA_v && vm_d && memA_x && !crossA && canon(vaA) && !dlA[62] && !d_flA;
    wire [31:0] paA = vm_d ? dlA[31:0] : addrA[31:0];
    wire [31:0] paB = vm_d ? dlB[31:0] : addrB[31:0];
    wire        dfA   = HASS && memA_x && !crossA && !dpfA && !dafA &&
                        !(`PMP_OK(paA, paA + szA - 32'd1, a_wr ? 2'd1 : 2'd0, dpriv) &&
                        (!(deA_amo && !a_lr) || `PMP_OK(paA, paA + szA - 32'd1, 2'd0, dpriv)));
    wire        faultB = HASS && deB_v && (deB_ld || deB_st) &&
                        ((vm_d && (!canon(vaB) || ({1'b0, vaB[11:0]} + szB > 13'd4096) || !dlB[62] || dlB[55:32] != 24'd0 ||
                                   !`PERM_OK(dlB[61:56], deB_st ? 2'd1 : 2'd0, dpriv))) ||
                         !`PMP_OK(paB, paB + szB - 32'd1, deB_st ? 2'd1 : 2'd0, dpriv));
    wire xillA   = !deA_xf && (deA_ill || csr_ill || fp_ill || priv_ill);
    wire dexc    = !deA_xf && !xillA && !deA_ecall && !deA_ebreak && (crossA || dpfA || dafA || dfA);
    wire excA    = deA_xf || xillA || deA_ecall || deA_ebreak || dexc;
    wire [3:0]  exc_code = deA_xf ? (deA_xpf ? 4'd12 : 4'd1) : xillA ? 4'd2 : deA_ebreak ? 4'd3 :
                           (deA_ecall ? (HASS ? {2'b10, priv} : 4'd11) :
                           crossA ? (a_wr ? 4'd6 : 4'd4) : dpfA ? (a_wr ? 4'd15 : 4'd13) : (a_wr ? 4'd7 : 4'd5));
    wire        exc_to_s = HASS && priv != 2'd3 && medeleg[exc_code];
    wire [XLEN-1:0] exc_cause = {{(XLEN-4){1'b0}}, exc_code};
    wire [XLEN-1:0] irq_cause = {1'b1, {(XLEN-5){1'b0}}, irq_code};
    wire [63:0] pc64A = deA_pc;
    wire [63:0] xtv64 = pc64A + (deA_xhi ? 64'd2 : 64'd0);
    wire [XLEN-1:0] exc_tval = deA_xf ? xtv64[XLEN-1:0] : xillA ? (deA_cmp ? {XLEN{1'b0}} : {{(XLEN-32){1'b0}}, deA_ins}) :
                               dexc ? addrA : {XLEN{1'b0}};
    wire [63:0] mtvec64 = mtvec, stvec64 = stvec, mepc64 = mepc, sepc64 = sepc;
    wire [PW-1:0] mtvec_b = {mtvec64[PW-1:2], 2'b00}, stvec_b = {stvec64[PW-1:2], 2'b00};
    wire [PW-1:0] tvec_irq = irq_to_s ? (stvec[0] ? stvec_b + {irq_code, 2'b00} : stvec_b)
                                      : (mtvec[0] ? mtvec_b + {irq_code, 2'b00} : mtvec_b);
    wire        csr_flush = HASS && deA_csr && csr_we && (csr_a == 12'h180);   // satp: refetch with the new translation
    assign      tlb_flush = ex_fire && !excA && (deA_sfence || csr_flush);
    wire redirA = ex_fire && (excA || deA_mret || deA_sret || deA_sfence || deA_fencei || csr_flush || mispA);
    wire redirB = ex_fire && !redirA && (mispB || faultB);
    wire firedB = ex_fire && !redirA && deB_v && !faultB;

    assign redirect    = take_irq || redirA || redirB;
    assign redirect_pc = take_irq ? tvec_irq :
                         redirA ? (excA ? (exc_to_s ? stvec_b : mtvec_b) : deA_mret ? mepc64[PW-1:0] : deA_sret ? sepc64[PW-1:0] :
                                   (deA_fencei || deA_sfence || csr_flush) ? seqA : nextA) :
                         faultB ? deB_pc : nextB;
    assign ghr_fix = (take_irq || excA) ? deA_ghr :
                     redirA ? (deA_br ? {deA_ghr[GB-2:0], takeA} : deA_ghr) :
                              faultB ? deB_ghr : (deB_br ? {deB_ghr[GB-2:0], takeB} : deB_ghr);
    assign ras_fix = (take_irq || excA) ? deA_rasb : redirA ? deA_rasa : faultB ? deB_rasb : deB_rasa;
    always @(posedge clk) if (rst) replay1 <= 1'b0; else if (redirB && faultB) replay1 <= 1'b1; else if (issA && !redirect) replay1 <= 1'b0;

    // counter writes (mcycle / minstret) are applied in the counter block
    wire        cw_fire = ex_fire && !excA && deA_csr && csr_we;
    wire        cw_cyc  = cw_fire && (csr_a == 12'hB00 || csr_a == 12'hB80);
    wire        cw_ins  = cw_fire && (csr_a == 12'hB02 || csr_a == 12'hB82);
    wire        cw_hi   = !RV64 && csr_a[7];
    wire [XLEN-1:0] cw_val = csr_new;
    wire [63:0] cw64 = csr_new;
    // with SMODE, an instruction counts as retired when it leaves EX (nothing after EX can cancel it), so a
    // minstret write is exactly what the next instruction reads
    wire [1:0]  ret_ex = (ex_fire && !excA) ? (2'd1 + firedB) : 2'd0;
    wire [XLEN-1:0] epc_new = {csr_new[XLEN-1:1], 1'b0};
    integer pi;

    always @(posedge clk) begin
        if (rst) begin
            st_mie <= 0; st_mpie <= 0; ie_msie <= 0; ie_mtie <= 0; ie_meie <= 0;
            mtvec <= 0; mepc <= 0; mcause <= 0; mtval <= 0; mscratch <= 0;
            priv <= 2'd3; st_mpp <= 2'd3; st_sie <= 0; st_spie <= 0; st_spp <= 0; st_mprv <= 0; st_sum <= 0; st_mxr <= 0;
            st_tvm <= 0; st_tw <= 0; st_tsr <= 0; ie_ssie <= 0; ie_stie <= 0; ie_seie <= 0; ip_ssip <= 0; ip_stip <= 0; ip_seip <= 0;
            medeleg <= 0; mideleg <= 0; mcounteren <= 0; scounteren <= 0;
            stvec <= 0; sepc <= 0; scause <= 0; stval <= 0; sscratch <= 0; satp <= 0;
            for (pi = 0; pi < NPMP; pi = pi + 1) begin pmpcfg[pi] <= 8'd0; pmpaddr[pi] <= 54'd0; end
        end else if (take_irq) begin
            if (HASS && irq_to_s) begin
                sepc <= deA_pc; scause <= irq_cause; stval <= {XLEN{1'b0}};
                st_spp <= priv[0]; st_spie <= st_sie; st_sie <= 1'b0; priv <= 2'd1;
            end else begin
                mepc <= deA_pc; mcause <= irq_cause; mtval <= {XLEN{1'b0}};
                st_mpie <= st_mie; st_mie <= 1'b0;
                if (HASS) begin st_mpp <= priv; priv <= 2'd3; end
            end
        end else if (ex_fire) begin
            if (excA) begin
                if (exc_to_s) begin
                    sepc <= deA_pc; scause <= exc_cause; stval <= exc_tval;
                    st_spp <= priv[0]; st_spie <= st_sie; st_sie <= 1'b0; priv <= 2'd1;
                end else begin
                    mepc <= deA_pc; mcause <= exc_cause; mtval <= exc_tval;
                    st_mpie <= st_mie; st_mie <= 1'b0;
                    if (HASS) begin st_mpp <= priv; priv <= 2'd3; end
                end
            end else if (deA_mret) begin
                st_mie <= st_mpie; st_mpie <= 1'b1;
                if (HASS) begin priv <= st_mpp; st_mpp <= 2'd0; if (st_mpp != 2'd3) st_mprv <= 1'b0; end
            end else if (deA_sret) begin
                st_sie <= st_spie; st_spie <= 1'b1; priv <= {1'b0, st_spp}; st_spp <= 1'b0; st_mprv <= 1'b0;
            end else if (deA_csr && csr_we) case (csr_a)
                12'h300: begin
                    st_mie <= csr_new[3]; st_mpie <= csr_new[7];
                    if (HASS) begin
                        st_sie <= csr_new[1]; st_spie <= csr_new[5]; st_spp <= csr_new[8];
                        if (csr_new[12:11] != 2'b10) st_mpp <= csr_new[12:11];
                        st_mprv <= csr_new[17]; st_sum <= csr_new[18]; st_mxr <= csr_new[19];
                        st_tvm <= csr_new[20]; st_tw <= csr_new[21]; st_tsr <= csr_new[22];
                    end
                end
                12'h304: begin
                    ie_msie <= csr_new[3]; ie_mtie <= csr_new[7]; ie_meie <= csr_new[11];
                    if (HASS) begin ie_ssie <= csr_new[1]; ie_stie <= csr_new[5]; ie_seie <= csr_new[9]; end
                end
                12'h305: mtvec <= {csr_new[XLEN-1:2], 1'b0, csr_new[0]};
                12'h340: mscratch <= csr_new;
                12'h341: mepc <= epc_new;
                12'h342: mcause <= csr_new;
                12'h343: mtval <= csr_new;
                12'h344: if (HASS) begin ip_ssip <= csr_new[1]; ip_stip <= csr_new[5]; ip_seip <= csr_new[9]; end
                12'h302: if (HASS) medeleg <= csr_new[15:0] & 16'hB3FF;        // not 10, 11 (ecall from M), 14
                12'h303: if (HASS) mideleg <= csr_new[11:0] & SIRQ;
                12'h306: if (HASS) mcounteren <= csr_new[31:0];
                12'h100: if (HASS) begin st_sie <= csr_new[1]; st_spie <= csr_new[5]; st_spp <= csr_new[8];
                                         st_sum <= csr_new[18]; st_mxr <= csr_new[19]; end
                12'h104: if (HASS) begin
                    if (mideleg[1]) ie_ssie <= csr_new[1];
                    if (mideleg[5]) ie_stie <= csr_new[5];
                    if (mideleg[9]) ie_seie <= csr_new[9];
                end
                12'h105: if (HASS) stvec <= {csr_new[XLEN-1:2], 1'b0, csr_new[0]};
                12'h106: if (HASS) scounteren <= csr_new[31:0];
                12'h140: if (HASS) sscratch <= csr_new;
                12'h141: if (HASS) sepc <= epc_new;
                12'h142: if (HASS) scause <= csr_new;
                12'h143: if (HASS) stval <= csr_new;
                12'h144: if (HASS && mideleg[1]) ip_ssip <= csr_new[1];
                12'h180: if (HASS && (cw64[63:60] == 4'd0 || cw64[63:60] == 4'd8)) satp <= {cw64[63:60], 16'd0, cw64[43:0]};  // Bare / Sv39, no ASIDs
                12'h3A0: if (HASS) for (pi = 0; pi < NPMP; pi = pi + 1)
                             if (!pmpcfg[pi][7]) pmpcfg[pi] <= {cw64[8*pi+7], 2'b00, cw64[8*pi+3 +: 2], cw64[8*pi+2],
                                                                cw64[8*pi+1] & cw64[8*pi], cw64[8*pi]};
                12'h3B0, 12'h3B1, 12'h3B2, 12'h3B3, 12'h3B4, 12'h3B5, 12'h3B6, 12'h3B7:
                    if (HASS && !pmpcfg[csr_a[2:0]][7] &&
                        !(csr_a[2:0] != 3'd7 && pmpcfg[csr_a[2:0] + 3'd1][7] && pmpcfg[csr_a[2:0] + 3'd1][4:3] == 2'd1))
                        pmpaddr[csr_a[2:0]] <= cw64[53:0];     // Bare only until the MMU lands
                default: ;
            endcase
        end
    end

    // F/D architectural state: f registers, fcsr, mstatus.FS
    wire fp_fire = ex_fire && !excA;
    always @(posedge clk) begin
        if (rst) begin fs <= 2'd1; frm <= 3'd0; fflags <= 5'd0; end      // FS = Initial: FP usable from reset
        else if (HASF) begin
            if (mwA_v && mwA_fld) frf[mwA_frd] <= mwA_val;                 // older FP load (WB)
            if (fp_fire && deA_fp) begin
                if (!deA_wb) frf[deA_ins[11:7]] <= fpu_res;
                fflags <= fflags | fpu_flags; fs <= 2'd3;
            end else if (fp_fire && deA_fpld) fs <= 2'd3;
            else if (fp_fire && deA_csr && csr_we && !csr_ill) case (csr_a)
                12'h300: fs <= csr_new[14:13];
                12'h100: if (HASS) fs <= csr_new[14:13];
                12'h001: begin fflags <= csr_new[4:0]; fs <= 2'd3; end
                12'h002: begin frm <= csr_new[2:0]; fs <= 2'd3; end
                12'h003: begin frm <= csr_new[7:5]; fflags <= csr_new[4:0]; fs <= 2'd3; end
                default: ;
            endcase
        end
    end

`ifdef FX_PCTRACE
    always @(posedge clk) if (!rst && ex_fire) $display("EX %0t pc=%x ins=%08x", $time, deA_pc, deA_ins);
`endif
`ifdef FX_TRACE
    always @(posedge clk) if (!rst && ex_fire && excA) $display("EXC pc=%08x ins=%08x ill=%0d ecall=%0d", deA_pc, deA_ins, deA_ill, deA_ecall);
`endif
    // ----------------------------------------------------- mul/div engine
    always @(posedge clk) begin
        if (rst) begin md_busy <= 0; md_done <= 0; end
        else begin
            if (md_start) begin
                md_busy <= 1; md_cnt <= 7'd0; md_f3 <= deA_f3; md_isdiv <= is_div; md_a_orig <= oa; md_w <= deA_w;
                md_div0 <= (ob == {XLEN{1'b0}});
                md_ovf  <= !deA_f3[0] && oa == {1'b1, {(XLEN-1){1'b0}}} && ob == {XLEN{1'b1}};
                md_neg_q <= a_neg ^ b_neg; md_neg_r <= a_neg; md_hi <= (deA_f3[1:0] != 2'd0);
                md_q <= a_abs; md_b <= b_abs; md_r <= {(XLEN+1){1'b0}}; md_acc <= {(2*XLEN){1'b0}}; md_mc <= {{XLEN{1'b0}}, a_abs};
                ma_r <= {a_sgn_m & oa[XLEN-1], oa}; mb_r <= {b_sgn_m & ob[XLEN-1], ob};
                mfast <= FAST_MUL && is_mul;
            end else if (md_busy && mfast) begin         // pipelined array multiply
                mprod_r <= mp_w;
                md_busy <= 0; md_done <= 1;
            end else if (md_busy) begin
                if (md_isdiv) begin : div_step
                    reg [XLEN:0] r_sh, rr; reg [XLEN-1:0] qq; integer t;
                    rr = md_r; qq = md_q;
                    for (t = 0; t < DIV_BITS; t = t + 1) begin
                        r_sh = {rr[XLEN-1:0], qq[XLEN-1]};
                        if (r_sh >= {1'b0, md_b}) begin rr = r_sh - {1'b0, md_b}; qq = {qq[XLEN-2:0], 1'b1}; end
                        else                      begin rr = r_sh;                qq = {qq[XLEN-2:0], 1'b0}; end
                    end
                    md_r <= rr; md_q <= qq;
                    if (md_cnt == XLEN / DIV_BITS - 1) begin md_busy <= 0; md_done <= 1; end
                end else begin
                    md_acc <= md_acc + md_mc * md_b[MUL_BITS-1:0];
                    md_mc <= md_mc << MUL_BITS;
                    md_b  <= md_b >> MUL_BITS;
                    if (md_cnt == XLEN / MUL_BITS - 1) begin md_busy <= 0; md_done <= 1; end
                end
                md_cnt <= md_cnt + 7'd1;
            end else if (md_done && ex_fire) md_done <= 0;
        end
    end
    wire [2*XLEN-1:0] mul_signed = md_neg_q ? -md_acc : md_acc;
    reg  [63:0] md_sx;
    always @(*) begin
        if (md_isdiv) begin
            if (md_f3[1]) md_raw = md_div0 ? md_a_orig : md_ovf ? {XLEN{1'b0}} : (md_neg_r ? -md_r[XLEN-1:0] : md_r[XLEN-1:0]);
            else          md_raw = md_div0 ? {XLEN{1'b1}} : md_ovf ? {1'b1, {(XLEN-1){1'b0}}} : (md_neg_q ? -md_q : md_q);
        end else if (mfast) md_raw = md_hi ? mprod_r[2*XLEN-1:XLEN] : mprod_r[XLEN-1:0];
        else md_raw = md_hi ? mul_signed[2*XLEN-1:XLEN] : mul_signed[XLEN-1:0];
        md_sx = {{32{md_raw[31]}}, md_raw[31:0]};
        md_res = md_w ? md_sx[XLEN-1:0] : md_raw;
    end
    wire [XLEN-1:0] resA = deA_csr ? csr_old : deA_md ? md_res : (HASF && deA_fp) ? fpu_res[XLEN-1:0] : resA0;

    // =====================================================================
    //  EX/MEM
    // =====================================================================
    reg  [31:0] emA_addr, emB_addr;
    reg  [XLEN-1:0] emA_sdata, emB_sdata;
    reg  [2:0]  emA_f3, emB_f3;
    reg         emA_ld, emA_st, emA_amo, emB_ld, emB_st;
    reg  [4:0]  emA_frd;
    reg  [4:0]  emA_f5;
    always @(posedge clk) begin
        if (rst) begin emA_v <= 1'b0; emB_v <= 1'b0; end
        else if (stall_mem) ;
        else if (!ex_fire || excA) begin emA_v <= 1'b0; emB_v <= 1'b0; end
        else begin
            emA_v <= 1'b1; emA_wb <= deA_wb; emA_rd <= deA_rd; emA_res <= resA;
            emA_addr <= paA; emA_sdata <= (HASF && deA_fpst) ? frs2[XLEN-1:0] : fA2; emA_f3 <= deA_f3;
            emA_fpld <= HASF && deA_fpld; emA_frd <= deA_ins[11:7];
            emA_ld <= deA_ld; emA_st <= deA_st; emA_amo <= deA_amo; emA_f5 <= deA_ins[31:27];
            emB_v <= deB_v && !redirA && !faultB; emB_wb <= deB_wb; emB_rd <= deB_rd; emB_res <= resB;
            emB_addr <= paB; emB_sdata <= fB2; emB_f3 <= deB_f3; emB_ld <= deB_ld; emB_st <= deB_st;
        end
    end

    // =====================================================================
    //  MEM — one data port shared by the pair (at most one memory op)
    //  The crossbar is 32 bits wide: an access of 1/2/4/8 bytes at any alignment takes 1-3 word
    //  transfers. RV64 doubleword atomics run as locked word sequences:
    //    LR.D = LR lo, load hi;  SC.D = SC lo, store hi (if it succeeded);  AMO.D = load lo, load hi, store lo, store hi
    // =====================================================================
    wire        mA    = emA_v && (emA_ld || emA_st || emA_amo);
    wire        mB    = emB_v && (emB_ld || emB_st);
    wire [31:0] maddr = mA ? emA_addr : emB_addr;
    wire [XLEN-1:0] msd = mA ? emA_sdata : emB_sdata;
    wire [63:0] msd64 = msd;
    wire [2:0]  mf3   = mA ? emA_f3 : emB_f3;
    wire        mst   = mA ? emA_st : emB_st;
    wire        mamo  = mA && emA_amo;
    wire        memop = mA || mB;
    wire        is_lr = mamo && emA_f5 == 5'b00010, is_sc = mamo && emA_f5 == 5'b00011;
    // transfer unit WB bytes (4 on a 32-bit port, 8 on a 64-bit port); an access spans 1-3 units
    localparam WB = DW / 8, LB = (DW == 64) ? 3 : 2;
    reg  [1:0]  m_phase;
    reg  [DW-1:0] m_w0, m_w1;
    wire [LB-1:0] off = maddr[LB-1:0];
    wire [3:0]  sz    = (mf3[1:0] == 2'd0) ? 4'd1 : (mf3[1:0] == 2'd1) ? 4'd2 : (mf3[1:0] == 2'd2) ? 4'd4 : 4'd8;
    wire [4:0]  endb  = {2'b00, off} + sz;
    wire [1:0]  nw    = (endb > 2 * WB) ? 2'd3 : (endb > WB) ? 2'd2 : 2'd1;
    wire [1:0]  last_ph = mamo ? 2'd0 : nw - 2'd1;
    wire        d_ready_m = d_ready && !ptw_drive;      // the walker can hold the port for one transfer
    wire        m_done  = d_ready_m && m_phase == last_ph;
    wire [7:0]  mask8 = (sz == 4'd1) ? 8'h01 : (sz == 4'd2) ? 8'h03 : (sz == 4'd4) ? 8'h0F : 8'hFF;
    wire [3*WB-1:0] wstrb_all = {{(3*WB-8){1'b0}}, mask8} << off;
    wire [3*DW-1:0] wdat_all  = {{(3*DW-64){1'b0}}, msd64} << {off, 3'b000};
    // atomics: one transfer; a word atomic on a 64-bit port uses the half picked by address bit 2
    wire        amo_d  = (DW == 64) && mf3 == 3'd3;
    wire        amo_hi = (DW == 64) && !amo_d && maddr[2];
    wire [63:0] amo_wd = amo_d ? msd64 : {msd64[31:0], msd64[31:0]};
    wire [7:0]  amo_ws = amo_d ? 8'hFF : amo_hi ? 8'hF0 : 8'h0F;
    reg  [2:0]  dop;
    reg  [31:0] dadr;
    reg  [DW-1:0] dwd;
    reg  [WB-1:0] dws;
    always @(*) begin
        // first transfer carries the word address (device registers decode it); later ones are unit-aligned
        dadr = (m_phase == 2'd0) ? {maddr[31:2], 2'b00} : {maddr[31:LB], {LB{1'b0}}} + {27'd0, m_phase, {LB{1'b0}}};
        dop = mst ? 3'd1 : 3'd0; dwd = wdat_all[DW*m_phase +: DW]; dws = mst ? wstrb_all[WB*m_phase +: WB] : {WB{1'b0}};
        if (mamo) begin
            dadr = {maddr[31:2], 2'b00}; dwd = amo_wd[DW-1:0]; dws = amo_ws[WB-1:0];
            dop = is_lr ? 3'd3 : is_sc ? 3'd4 : 3'd2;
        end
    end
    assign d_req   = memop || ptw_drive;
    assign d_op    = ptw_drive ? 3'd0 : dop;
    assign d_amo   = emA_f5;
    assign d_addr  = ptw_drive ? {w_a[31:3], 3'b000} : dadr;
    assign d_wdata = ptw_drive ? {DW{1'b0}} : dwd;
    assign d_wstrb = ptw_drive ? {WB{1'b0}} : dws;
    assign d_lock  = 1'b0;
    assign stall_mem = memop && !m_done;
    always @(posedge clk) begin
        if (rst) m_phase <= 2'd0;
        else if (memop && d_ready_m) begin
            if (m_done) m_phase <= 2'd0;
            else begin
                m_phase <= m_phase + 2'd1;
                if (m_phase == 2'd0) m_w0 <= d_rdata; else if (m_phase == 2'd1) m_w1 <= d_rdata;
            end
        end
    end
    wire [3*DW-1:0] rd_all = (nw == 2'd1) ? {{(2*DW){1'b0}}, d_rdata} : (nw == 2'd2) ? {{DW{1'b0}}, d_rdata, m_w0} : {d_rdata, m_w1, m_w0};
    wire [3*DW-1:0] rsh_all = rd_all >> {off, 3'b000};
    wire [63:0] rsh = rsh_all[63:0];
    wire [63:0] rd64 = d_rdata;                       // zero-extends on a 32-bit port
    wire [31:0] amo_rw = amo_hi ? rd64[63:32] : rd64[31:0];
    reg  [63:0] ldv64;
    always @(*) begin
        if (mamo) ldv64 = amo_d ? rd64 : {{32{amo_rw[31]}}, amo_rw};
        else case (mf3)
            3'd0: ldv64 = {{56{rsh[7]}}, rsh[7:0]};
            3'd1: ldv64 = {{48{rsh[15]}}, rsh[15:0]};
            3'd2: ldv64 = {{32{rsh[31]}}, rsh[31:0]};
            3'd4: ldv64 = {56'd0, rsh[7:0]};
            3'd5: ldv64 = {48'd0, rsh[15:0]};
            3'd6: ldv64 = {32'd0, rsh[31:0]};
            default: ldv64 = rsh;
        endcase
    end
    wire [XLEN-1:0] ld_val = ldv64[XLEN-1:0];
    always @(posedge clk) begin
        if (rst || stall_mem) begin mwA_v <= 1'b0; mwB_v <= 1'b0; end
        else begin
            mwA_v <= emA_v; mwA_wb <= emA_wb; mwA_rd <= emA_rd;
            mwA_val <= (mA && emA_fpld && emA_f3 == 3'd2) ? {32'hFFFF_FFFF, ld_val[31:0]} :     // flw: NaN-box
                       (mA && (emA_ld || emA_amo)) ? ld_val : emA_res;
            mwA_fld <= emA_v && emA_fpld; mwA_frd <= emA_frd;
            mwB_v <= emB_v; mwB_wb <= emB_wb; mwB_rd <= emB_rd;
            mwB_val <= (mB && emB_ld) ? ld_val : emB_res;
        end
    end

    // =====================================================================
    //  WB + counters + predictor training
    // =====================================================================
    always @(posedge clk) begin
        if (mwA_v && mwA_wb && mwA_rd != 5'd0 && !(mwB_v && mwB_wb && mwB_rd == mwA_rd)) rf[mwA_rd] <= mwA_val;
        if (mwB_v && mwB_wb && mwB_rd != 5'd0) rf[mwB_rd] <= mwB_val;
    end

    // events are registered first and applied one cycle later (off the critical path)
    wire firedA_cf = ex_fire && !excA && (deA_br || deA_jal || deA_jalr);
    wire firedB_cf = firedB && (deB_br || deB_jal || deB_jalr);
    wire trainA = BPRED && ex_fire && !excA && deA_br;
    wire trainB = BPRED && firedB && deB_br;
    reg          ev_brA, ev_brB, ev_miss, ev_smem, ev_sex, ev_sld, ev_irq, ev_dual, tr_v, tr_take;
    reg [GB-1:0] tr_idx;
    always @(posedge clk) begin
        if (rst) begin
            {ev_brA, ev_brB, ev_miss, ev_smem, ev_sex, ev_sld, ev_irq, ev_dual, tr_v} <= 9'd0;
        end else begin
            ev_brA  <= firedA_cf;
            ev_brB  <= firedB_cf;
            ev_miss <= (redirA && !excA && !deA_mret && !deA_fencei) || redirB;
            ev_smem <= stall_mem;
            ev_sex  <= !stall_mem && stall_ex;
            ev_sld  <= !stall_mem && !stall_ex && q_cnt != 0 && hazA;
            ev_irq  <= take_irq;
            ev_dual <= !stall_mem && !stall_ex && !redirect && issB;
            tr_v    <= trainA || trainB;
            tr_idx  <= trainA ? deA_bidx : deB_bidx;
            tr_take <= trainA ? takeA : takeB;
        end
    end
    always @(posedge clk) begin
        if (rst) begin
            c_cycle <= 0; c_instret <= 0; c_br <= 0; c_miss <= 0; c_smem <= 0; c_sex <= 0;
            c_sld <= 0; c_irq <= 0; c_dual <= 0; bvalid <= {BHT_N{1'b0}};
        end else begin
            c_cycle   <= c_cycle + 1;
            c_instret <= c_instret + mwA_v + mwB_v;
            if (HASS) begin
                c_instret <= cw_ins ? cw64 : c_instret + ret_ex;
                if (cw_cyc) c_cycle <= cw64;
            end
            c_br   <= c_br + ev_brA + ev_brB;
            c_miss <= c_miss + ev_miss;
            c_smem <= c_smem + ev_smem;
            c_sex  <= c_sex + ev_sex;
            c_sld  <= c_sld + ev_sld;
            c_irq  <= c_irq + ev_irq;
            c_dual <= c_dual + ev_dual;
            if (tr_v) begin
                if (!bvalid[tr_idx]) begin bvalid[tr_idx] <= 1'b1; bht[tr_idx] <= tr_take ? 2'b10 : 2'b01; end
                else begin
                    if (tr_take && bht[tr_idx] != 2'b11) bht[tr_idx] <= bht[tr_idx] + 2'b01;
                    if (!tr_take && bht[tr_idx] != 2'b00) bht[tr_idx] <= bht[tr_idx] - 2'b01;
                end
            end
        end
    end
    // =====================================================================
    //  page-table walker: data misses first, then fetch misses; one 8-byte PTE read per level
    // =====================================================================
    wire        w_abad  = w_busy && (w_a[55:32] != 24'd0 || !`PMP_OK(w_a[31:0], w_a[31:0] + 32'd7, 2'd0, 2'd1));
    assign      ptw_drive = HASS && w_busy && !w_abad && (w_tx || !memop);
    wire        dw_req  = dmissA;
    wire        iw_req  = f_miss && !fhold;
    wire [63:0] pte     = d_rdata;
    wire        pte_bad = !pte[0] || (!pte[1] && pte[2]) || (pte[63:54] != 10'd0);
    wire        pte_leaf = pte[1] || pte[3];
    wire [43:0] pte_ppn = pte[53:10];
    wire        pte_mis = (w_lvl == 2'd2 && pte_ppn[17:0] != 18'd0) || (w_lvl == 2'd1 && pte_ppn[8:0] != 9'd0);
    wire [8:0]  vpn_nx  = (w_lvl == 2'd2) ? w_va[29:21] : w_va[20:12];
    reg  [2:0]  it_rr, dt_rr;
    integer ti;
    always @(posedge clk) begin
        if (rst) begin
            w_busy <= 1'b0; w_tx <= 1'b0; w_kill <= 1'b0; dfl_v <= 1'b0; ifl_v <= 1'b0; it_rr <= 3'd0; dt_rr <= 3'd0;
            for (ti = 0; ti < NTLB; ti = ti + 1) begin it_v[ti] <= 1'b0; dt_v[ti] <= 1'b0; end
        end else if (HASS) begin
            if (!w_busy) begin
                w_kill <= 1'b0;
                if ((dw_req || iw_req) && !tlb_flush) begin
                    w_busy <= 1'b1; w_isd <= dw_req; w_va <= dw_req ? vaA : fva64; w_lvl <= 2'd2;
                    w_a <= {satp64[43:0], 12'd0} + {44'd0, (dw_req ? vaA[38:30] : fva64[38:30]), 3'b000};
                end
            end else if (w_abad && !w_tx) begin                          // PTE outside memory or PMP-protected
                w_busy <= 1'b0;
                if (!w_kill && !tlb_flush) begin
                    if (w_isd) begin dfl_v <= 1'b1; dfl_pf <= 1'b0; dfl_va <= w_va; end
                    else       begin ifl_v <= 1'b1; ifl_pf <= 1'b0; ifl_va <= w_va; end
                end
            end else if (ptw_drive) begin
                if (!d_ready) w_tx <= 1'b1;
                else begin
                    w_tx <= 1'b0;
                    if (pte_bad || (pte_leaf && pte_mis) || (!pte_leaf && w_lvl == 2'd0)) begin     // page fault
                        w_busy <= 1'b0;
                        if (!w_kill && !tlb_flush) begin
                            if (w_isd) begin dfl_v <= 1'b1; dfl_pf <= 1'b1; dfl_va <= w_va; end
                            else       begin ifl_v <= 1'b1; ifl_pf <= 1'b1; ifl_va <= w_va; end
                        end
                    end else if (pte_leaf) begin                                                        // fill a TLB
                        w_busy <= 1'b0;
                        if (!w_kill && !tlb_flush) begin
                            if (w_isd) begin
                                dt_v[dt_rr] <= 1'b1; dt_vpn[dt_rr] <= w_va[38:12]; dt_lvl[dt_rr] <= w_lvl; dt_ppn[dt_rr] <= pte_ppn;
                                dt_pm[dt_rr] <= {pte[7], pte[6], pte[4], pte[3], pte[2], pte[1]}; dt_rr <= dt_rr + 3'd1;
                            end else begin
                                it_v[it_rr] <= 1'b1; it_vpn[it_rr] <= w_va[38:12]; it_lvl[it_rr] <= w_lvl; it_ppn[it_rr] <= pte_ppn;
                                it_pm[it_rr] <= {pte[7], pte[6], pte[4], pte[3], pte[2], pte[1]}; it_rr <= it_rr + 3'd1;
                            end
                        end
                    end else begin                                                                      // next level
                        w_lvl <= w_lvl - 2'd1;
                        w_a <= {pte_ppn, 12'd0} + {44'd0, vpn_nx, 3'b000};
                    end
                end
            end
            if (tlb_flush) begin
                for (ti = 0; ti < NTLB; ti = ti + 1) begin it_v[ti] <= 1'b0; dt_v[ti] <= 1'b0; end
                if (w_busy) w_kill <= 1'b1;
            end
            if (redirect) begin dfl_v <= 1'b0; ifl_v <= 1'b0; end
        end
    end
endmodule
