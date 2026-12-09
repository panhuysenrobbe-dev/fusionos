`timescale 1ns/1ps
`ifndef FX_ISMEM
// main RAM 0x8000_0000-0x9FFF_FFFF (512 MB) or display memory 0x4000_0000-0x41FF_FFFF (32 MB): plain memory
`define FX_ISMEM(a) ((a[31:29] == 3'b100) || (a[31:25] == 7'h20))
`endif
// ============================================================================
//  fx_ooo.v — Fusion out-of-order core (RV32IMAC + Zicsr + Zifencei, M-mode)
//
//  Back end    4 ALU pipes (ALUS=4, F4 step 3; 3 in step 2, 2 in F3) + mul/div + memory + FP
//  Front end   3-wide fetch, RV32C expansion, TAGE (fx_tage) + indirect-target cache + RAS
//              (BPRED=1; BPRED=0 keeps the F3 4K gshare), 8-entry fetch queue
//  Rename      2 instr/clock, 64 physical registers, RAT + committed RAT,
//              free list as a bit vector (rebuilt from the committed RAT on flush)
//  ROB         32 entries, in-order commit of up to 2 per clock
//  Issue       16-entry queue, oldest-ready first:
//                2 ALU/branch pipes (1-cycle, back-to-back wake-up + bypass)
//                1 mul/div unit (pipelined 2-cycle multiply, iterative divide)
//  Memory      8-entry load/store queue processed in program order;
//              loads run speculatively, stores write at commit
//  Serial      CSR / system / fence / atomics execute alone with the machine
//              empty; interrupts are taken between instructions the same way
//  Recovery    mispredicts flush at commit: RAT <- committed RAT
// ============================================================================
module fx_ooo #(
    parameter [31:0] HARTID   = 32'd0,
    parameter [31:0] RESET_PC = 32'h8000_0000,
    parameter        GHR_BITS = 12,
    parameter        XLEN     = 32,
    parameter        DW       = XLEN,         // data port width: 64 on the 64-bit crossbar, 32 via fx_a32
    parameter        FPU      = 0,            // F + D (RV64 with a 64-bit port)
    parameter        SMODE    = 0,            // supervisor + user modes, PMP, Sv39, 64-bit PC (RV64 only)
    parameter        BPRED    = 1,            // 1: TAGE + indirect-target cache (F4), 0: 4K gshare (F3)
    parameter        ALUS     = 4,            // integer ALU pipes: 4 (F4 step 3), 3 (step 2), 2 (F3)
    parameter        WIDE     = 1,            // 1: fetch/rename/retire 4 per clock (F4 step 3), 0: 3 per clock
    parameter        VEC      = 1,            // vector unit (fx_vec, RVV subset) on the Linux-capable 64-bit builds
    parameter        WIN      = 1,            // window: 1 = 64-entry ROB, 128 physical registers, 32-entry IQ (F4); 0 = 32/64/16 (F3)
    parameter        SBAGE    = 16            // a store that waits this many clocks at the head of the committed-store
                                              // buffer gets the port before new loads (0: off). Without it a load spin
                                              // loop can keep an older store invisible forever (fixed 2026-11-30, both chips)
)(
    input  wire        clk, rst,
    output wire [31:0] i_addr,
    input  wire [159:0] i_data,
    input  wire        i_ready,           // fetch window valid this clock (L1 I-cache hit)
    output reg         d_req,
    output reg  [2:0]  d_op,
    output reg  [4:0]  d_amo,
    output reg  [31:0] d_addr,
    output reg  [DW-1:0] d_wdata,
    output reg  [DW/8-1:0] d_wstrb,
    input  wire        d_ready,
    input  wire [DW-1:0] d_rdata,
    input  wire        irq_timer, irq_soft, irq_ext,
    output wire        wfi_o,             // waiting in WFI with an empty machine (the PMU may stop this core's clock)
    input  wire [63:0] mtime
);
    localparam GB = BPRED ? 8 : GHR_BITS, QN = 6;
    localparam RB = WIN ? 6 : 5, RN = 1 << RB;     // ROB index bits / entries
    localparam PB = WIN ? 7 : 6, NPR = 1 << PB;    // physical register bits / count
    localparam IB = WIN ? 5 : 4, IN = 1 << IB;     // issue-queue index bits / entries
    localparam QB = WIN ? 5 : 4, LN = 1 << QB;     // load/store-queue index bits / entries
`ifdef X_NOSB
    localparam SBN = 0;                            // (experiment: no store buffer)
`else
    localparam SBN = WIN ? 8 : 0;                  // committed-store buffer entries (0: stores write at commit, F3)
`endif
    // history checkpoint (GB above): TAGE history-buffer position, or the gshare GHR
    localparam RV64 = (XLEN == 64), WB = DW / 8, LB = (DW == 64) ? 3 : 2;
    localparam HASF = (FPU != 0) && RV64 && (DW == 64);
    localparam HASS = (SMODE != 0) && RV64 && (DW == 64);
    localparam HASV = (VEC != 0) && HASS;
    localparam PW   = HASS ? 64 : 32;                  // program-counter width
    localparam OP_JAL = 7'b1101111, OP_JALR = 7'b1100111, OP_BR = 7'b1100011;
    integer i, j;

    // =====================================================================
    //  privilege, PMP and Sv39 MMU state (SMODE builds; same architecture rules as fx_core)
    //  functions take all state as arguments (a function in a continuous assignment only re-evaluates
    //  when its arguments change)
    // =====================================================================
    reg  [1:0]  priv;                                   // 3 machine, 1 supervisor, 0 user
    reg  [XLEN-1:0] satp;
    reg         st_sum, st_mxr, st_mprv;
    reg  [1:0]  st_mpp;
    localparam NPMP = 8, NTLB = 8, TE = 80;
    reg  [7:0]  pmpcfg  [0:NPMP-1];
    reg  [53:0] pmpaddr [0:NPMP-1];
    wire [8*NPMP-1:0]  pmpc_all;
    wire [54*NPMP-1:0] pmpa_all;
    reg         it_v [0:NTLB-1], dt_v [0:NTLB-1];
    reg  [26:0] it_vpn [0:NTLB-1], dt_vpn [0:NTLB-1];
    reg  [1:0]  it_lvl [0:NTLB-1], dt_lvl [0:NTLB-1];
    reg  [43:0] it_ppn [0:NTLB-1], dt_ppn [0:NTLB-1];
    reg  [5:0]  it_pm [0:NTLB-1], dt_pm [0:NTLB-1];
    wire [TE*NTLB-1:0] it_all, dt_all;
    genvar pg;
    generate for (pg = 0; pg < NPMP; pg = pg + 1) begin : g_pmp
        assign pmpc_all[8*pg +: 8] = pmpcfg[pg]; assign pmpa_all[54*pg +: 54] = pmpaddr[pg];
        assign it_all[TE*pg +: TE] = {it_v[pg], it_vpn[pg], it_lvl[pg], it_ppn[pg], it_pm[pg]};
        assign dt_all[TE*pg +: TE] = {dt_v[pg], dt_vpn[pg], dt_lvl[pg], dt_ppn[pg], dt_pm[pg]};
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
                if (!found && (mlo || mhi)) begin found = 1'b1; pmp_okf = mlo && mhi && ((pv == 2'd3 && !c[7]) || c[pm]); end
                prev = ad;
            end
        end
    endfunction
    `define OPMP(lo, hi, pm, pv) pmp_okf(lo, hi, pm, pv, pmpc_all, pmpa_all)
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
    function perm_okf(input [5:0] pm, input [1:0] acc, input [1:0] pv, input sum, input mxr);
        perm_okf = pm[4] && (acc != 2'd1 || pm[5]) &&
                   ((acc == 2'd2) ? pm[2] : (acc == 2'd1) ? pm[1] : (pm[0] || (mxr && pm[2]))) &&
                   ((pv == 2'd0) ? pm[3] : (pm[3] ? (acc != 2'd2 && sum) : 1'b1));
    endfunction
    `define OPERM(pm, acc, pv) perm_okf(pm, acc, pv, st_sum, st_mxr)
    function canon(input [63:0] va); canon = (va[63:38] == 26'd0) || (va[63:38] == 26'h3FFFFFF); endfunction
    wire [63:0] satp64 = satp;
    wire        sv39  = HASS && (satp64[63:60] == 4'd8);
    wire [1:0]  dpriv = (priv == 2'd3 && st_mprv) ? st_mpp : priv;
    wire        vm_d  = sv39 && dpriv != 2'd3;
    reg         w_busy, w_isd, w_kill, w_tx;
    reg  [1:0]  w_lvl;
    reg  [55:0] w_a;
    reg  [63:0] w_va;
    reg         dfl_v, dfl_pf, ifl_v, ifl_pf;
    reg  [63:0] dfl_va, ifl_va;
    wire        ptw_drive, tlb_flush;

    wire        flush;                 // back-end flush (commit-time recovery, serial redirect, irq)
    wire        fe_flush;              // front-end flush (serial redirect, irq)
    wire [PW-1:0] flush_pc;
    wire        eredir;                // early redirect from execute (oldest mispredict)
    reg         er_v; reg [RB-1:0] er_rob;
    wire [PW-1:0] er_pc; wire [GB-1:0] er_ghr; wire [2:0] er_ras;

    // =====================================================================
    //  FRONT END (same structure as fx_core)
    // =====================================================================
    reg  [PW-1:0] pc_f;
    reg         sd_pend, fhold;                         // page-straddling instruction / fetch stopped after a fault
    reg  [15:0] sd_lo;
    wire [63:0] pcf64 = pc_f;
    wire [63:0] fva64 = sd_pend ? pcf64 + 64'd2 : pcf64;
    wire        vm_i  = sv39 && priv != 2'd3;
    wire [62:0] itl   = tlb_look(fva64, it_all);
    wire        f_ifl = vm_i && ifl_v && ifl_va == fva64;
    wire        f_pf  = vm_i && (!canon(fva64) || (itl[62] && !`OPERM(itl[61:56], 2'd2, priv)) || (f_ifl && ifl_pf));
    wire        f_af  = vm_i && !f_pf && ((f_ifl && !ifl_pf) || (itl[62] && itl[55:32] != 24'd0));
    wire        f_miss = vm_i && canon(fva64) && !itl[62] && !f_ifl;
    wire        ffault = f_pf || f_af;
    wire [31:0] fpa   = (vm_i && !ffault) ? itl[31:0] : fva64[31:0];
    assign i_addr = {fpa[31:2], 2'b00};
    wire [159:0] win = pc_f[1] ? {16'd0, i_data[159:16]} : i_data;
    wire        straddle = vm_i && !sd_pend && (pc_f[11:1] == 11'h7FF) && (win[1:0] == 2'b11);
    // candidate instructions at byte offsets 0, 2, 4, 6, 8 of the window
    wire [31:0] r0 = sd_pend ? {i_data[15:0], sd_lo} : win[31:0], r2 = win[47:16], r4 = win[63:32], r6 = win[79:48], r8 = win[95:64];
    wire [31:0] r10 = win[111:80], r12 = win[127:96];
    wire [31:0] x0o, x2o, x4o, x6o, x8o, x10o, x12o;
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc0 (.c(r0[15:0]), .x(x0o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc2 (.c(r2[15:0]), .x(x2o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc4 (.c(r4[15:0]), .x(x4o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc6 (.c(r6[15:0]), .x(x6o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc8 (.c(r8[15:0]), .x(x8o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc10 (.c(r10[15:0]), .x(x10o));
    fx_rvc #(.XLEN(XLEN), .FPU(HASF)) u_rvc12 (.c(r12[15:0]), .x(x12o));
    wire c10_ = (r10[1:0] != 2'b11), c12_ = (r12[1:0] != 2'b11);
    wire [31:0] f10 = c10_ ? x10o : r10, f12 = c12_ ? x12o : r12;
    wire c0_ = (r0[1:0] != 2'b11), c2_ = (r2[1:0] != 2'b11), c4_ = (r4[1:0] != 2'b11), c6_ = (r6[1:0] != 2'b11), c8_ = (r8[1:0] != 2'b11);
    wire [31:0] f0 = c0_ ? x0o : r0, f2 = c2_ ? x2o : r2, f4 = c4_ ? x4o : r4, f6 = c6_ ? x6o : r6, f8 = c8_ ? x8o : r8;
    // slot 0 at 0; slot 1 at 2 or 4; slot 2 at 4, 6 or 8
    wire        c0 = c0_;
    wire [31:0] e0 = f0;
    wire        c1 = c0 ? c2_ : c4_;
    wire [31:0] e1 = c0 ? f2 : f4;
    wire [1:0]  o2 = {1'b0, c0} + {1'b0, c1};                       // 2 -> offset 4, 1 -> 6, 0 -> 8
    wire        c2 = (o2 == 2'd2) ? c4_ : (o2 == 2'd1) ? c6_ : c8_;
    wire [31:0] e2 = (o2 == 2'd2) ? f4 : (o2 == 2'd1) ? f6 : f8;
    wire        v2 = WIDE || !(o2 == 2'd0 && !c2 && pc_f[1]);      // (3-word window: a 32-bit slot 2 at offset 8 needs more bytes)
    // slot 3 at 6, 8, 10 or 12 (5-word window: always complete)
    wire [2:0]  h3 = 3'd6 - ({2'b0, c0} + {2'b0, c1} + {2'b0, c2});   // halfword offset of slot 3: 3..6
    wire        c3 = (h3 == 3'd3) ? c6_ : (h3 == 3'd4) ? c8_ : (h3 == 3'd5) ? c10_ : c12_;
    wire [31:0] e3 = (h3 == 3'd3) ? f6 : (h3 == 3'd4) ? f8 : (h3 == 3'd5) ? f10 : f12;
    wire [PW-1:0] pc1 = pc_f + (c0 ? 32'd2 : 32'd4);
    wire [PW-1:0] pc2 = pc_f + {28'd0, 3'd4 - {1'b0, o2}, 1'b0};
    wire        cf0 = (e0[6:0] == OP_JAL) || (e0[6:0] == OP_JALR) || (e0[6:0] == OP_BR);
    wire        cf1 = (e1[6:0] == OP_JAL) || (e1[6:0] == OP_JALR) || (e1[6:0] == OP_BR);
    wire        cf2 = (e2[6:0] == OP_JAL) || (e2[6:0] == OP_JALR) || (e2[6:0] == OP_BR);
    wire        br0 = (e0[6:0] == OP_BR), br1 = (e1[6:0] == OP_BR), br2 = (e2[6:0] == OP_BR);
    wire [PW-1:0] pc3 = pc_f + {28'd0, h3, 1'b0};
    // per-slot predictions, all indexed from the fetch address
    localparam BHT_N = (1 << GB);
    reg  [1:0]       bht [0:BHT_N-1];
    reg  [BHT_N-1:0] bvalid;
    reg  [GB-1:0]    ghr, ghr_c;           // speculative / committed history
    reg  [PW-1:0]    ras [0:7];
    reg  [2:0]       ras_top, ras_top_c;
    wire [GB-1:0] gidx0 = pc_f[GB:1] ^ ghr, gidx1 = gidx0 ^ 1, gidx2 = gidx0 ^ 2, gidx3 = gidx0 ^ 3;
    // TAGE: speculative global history in a 256-entry circular buffer; a checkpoint is a buffer position
    reg  [255:0]  hbuf;
    localparam TQB = WIDE ? 4 : 2, TQN = 1 << TQB;        // training queue: 4 entries (16 when 4-wide)
    reg [PW-1:0] tq_pc [0:TQN-1];
    reg [7:0]    tq_pos [0:TQN-1];
    reg          tq_tk [0:TQN-1];
    reg [TQB-1:0] tq_head, tq_tail;
    reg [TQB:0]  tq_cnt;
    function [159:0] hist_at(input [255:0] hb, input [7:0] pos);    // bit i = outcome i+1 branches before pos
        reg [255:0] rv; reg [511:0] d; integer n;
        begin for (n = 0; n < 256; n = n + 1) rv[n] = hb[255 - n]; d = {rv, rv} >> (9'd256 - {1'b0, pos}); hist_at = d[159:0]; end
    endfunction
    function [GB-1:0] hpush(input [GB-1:0] h, input b);
        hpush = BPRED ? h + 1'b1 : {h[GB-2:0], b};
    endfunction
    wire [159:0] hv0 = hist_at(hbuf, ghr[7:0]);
    wire [159:0] hv1 = br0 ? {hv0[158:0], 1'b0} : hv0;              // slot 1 is fetched only if slot 0 falls through
    wire [159:0] hv2 = br1 ? {hv1[158:0], 1'b0} : hv1;
    wire [159:0] hv3 = br2 ? {hv2[158:0], 1'b0} : hv2;
    wire [3:0]   tp;
    wire [63:0]  tpc0 = pc_f, tpc1 = pc1, tpc2 = pc2, tpc3 = pc3;
    generate if (BPRED) begin : tage
        fx_tage u_tage (.clk(clk), .rst(rst), .l_pc({tpc3, tpc2, tpc1, tpc0}), .l_h({hv3, hv2, hv1, hv0}), .l_tk(tp),
                        .u_v(tq_cnt != 0), .u_pc(tq_pc[tq_head]), .u_h(hist_at(hbuf, tq_pos[tq_head])), .u_tk(tq_tk[tq_head]));
    end else begin : notage
        assign tp = 4'd0;
    end endgenerate
    wire p0 = BPRED ? tp[0] : bvalid[gidx0] ? bht[gidx0][1] : e0[31];
    wire p1 = BPRED ? tp[1] : bvalid[gidx1] ? bht[gidx1][1] : e1[31];
    wire p2 = BPRED ? tp[2] : bvalid[gidx2] ? bht[gidx2][1] : e2[31];
    wire p3 = BPRED ? tp[3] : bvalid[gidx3] ? bht[gidx3][1] : e3[31];
    // indirect-target cache (jalr that is not a return): 64 entries, last target, indexed by pc
    reg  [PW-1:0] itc [0:63];
    reg  [63:0]   itc_v;
    // with paging a fetch group never runs past the end of the page
    wire [12:0] pe1 = {1'b0, pc_f[11:0]} + (c0 ? 13'd2 : 13'd4) + (c1 ? 13'd2 : 13'd4);
    wire [12:0] pe2 = pe1 + (c2 ? 13'd2 : 13'd4);
    wire [12:0] pe3 = pe2 + (c3 ? 13'd2 : 13'd4);
    wire go1 = (!cf0 || (br0 && !p0)) && !sd_pend && (!vm_i || pe1 <= 13'd4096);   // continue past slot 0
    wire go2 = go1 && v2 && (!cf1 || (br1 && !p1)) && (!vm_i || pe2 <= 13'd4096);   // continue past slot 1
    wire go3 = WIDE && go2 && (!cf2 || (br2 && !p2)) && (!vm_i || pe3 <= 13'd4096);  // continue past slot 2
    wire [2:0]  nf  = go3 ? 3'd4 : go2 ? 3'd3 : go1 ? 3'd2 : 3'd1;
    wire [31:0] ex_ = go3 ? e3 : go2 ? e2 : go1 ? e1 : e0;      // last fetched slot decides the next PC
    wire [PW-1:0] px  = go3 ? pc3 : go2 ? pc2 : go1 ? pc1 : pc_f;
    wire        cx  = go3 ? c3 : go2 ? c2 : go1 ? c1 : c0;
    wire [PW-1:0] seqx = px + (cx ? 32'd2 : 32'd4);
    wire [6:0]  opx  = ex_[6:0];
    wire [4:0]  rdx  = ex_[11:7], rs1x = ex_[19:15];
    wire [31:0] immj = {{11{ex_[31]}}, ex_[31], ex_[19:12], ex_[20], ex_[30:21], 1'b0};
    wire [31:0] immb = {{19{ex_[31]}}, ex_[31], ex_[7], ex_[30:25], ex_[11:8], 1'b0};
    wire        jal_x = (opx == OP_JAL), br_x = (opx == OP_BR), jalr_x = (opx == OP_JALR);
    wire        lrd = (rdx == 5'd1) || (rdx == 5'd5), lrs = (rs1x == 5'd1) || (rs1x == 5'd5);
    wire        call_x = (jal_x || jalr_x) && lrd;
    wire        pop_x  = jalr_x && lrs && (!lrd || rdx != rs1x);
    wire        ptaken_f = go3 ? p3 : go2 ? p2 : go1 ? p1 : p0;
    wire [PW-1:0] soff = px - pc_f;
    wire [63:0] immj64 = {{32{immj[31]}}, immj}, immb64 = {{32{immb[31]}}, immb};
    wire [PW-1:0] tgt  = pc_f + soff + (jal_x ? immj64[PW-1:0] : immb64[PW-1:0]);
    reg  [PW-1:0] pred_f;
    always @(*) begin
        pred_f = seqx;
        if (jal_x) pred_f = tgt;
        else if (br_x) begin if (ptaken_f) pred_f = tgt; end
        else if (jalr_x && pop_x) pred_f = ras[ras_top];
        else if (BPRED && jalr_x && itc_v[px[6:1]]) pred_f = itc[px[6:1]];
    end
    wire [2:0] ras_after = (pop_x && call_x) ? ras_top : pop_x ? ras_top - 3'd1 :
                           call_x ? ras_top + 3'd1 : ras_top;
    // history: not-taken bits for branches passed over, then the last slot's prediction
    wire [GB-1:0] ghr1 = (go1 && br0) ? hpush(ghr, 1'b0) : ghr;      // before slot 1
    wire [GB-1:0] ghr2 = (go2 && br1) ? hpush(ghr1, 1'b0) : ghr1;    // before slot 2
    wire [GB-1:0] ghr3 = (go3 && br2) ? hpush(ghr2, 1'b0) : ghr2;    // before slot 3
    wire [GB-1:0] ghrL = go3 ? ghr3 : go2 ? ghr2 : go1 ? ghr1 : ghr;
    wire [GB-1:0] ghr_n = br_x ? hpush(ghrL, ptaken_f) : ghrL;
    wire [GB-1:0] bidx0 = BPRED ? ghr : gidx0, bidx1 = BPRED ? ghr1 : gidx1, bidx2 = BPRED ? ghr2 : gidx2, bidx3 = BPRED ? ghr3 : gidx3;

    // fetch queue (circular: 8 slots, 16 when 4-wide)
    localparam QW = WIDE ? 4 : 3, QD = 1 << QW, QROOM = WIDE ? 12 : 5;
    reg [PW-1:0] qr_pc [0:QD-1], qr_pred [0:QD-1];
    reg [31:0]   qr_ins [0:QD-1];
    reg          qr_cmp [0:QD-1], qr_xf [0:QD-1], qr_xpf [0:QD-1], qr_xhi [0:QD-1];    // fetch fault (access / page), in 2nd half
    reg [GB-1:0] qr_bidx [0:QD-1], qr_ghr [0:QD-1];
    reg [2:0]    qr_ras [0:QD-1];
    reg [QW-1:0] q_head, q_tail;
    reg [4:0]    q_cnt;
    wire         fetch_fire = (q_cnt <= QROOM) && i_ready && !fhold && !f_miss && !ffault;
    wire         push_f = (q_cnt <= QROOM) && !fhold && ffault;
    wire         push_n = fetch_fire && !straddle;
    wire [2:0]   n_push = push_n ? nf : push_f ? 3'd1 : 3'd0;
    wire [2:0]   n_pop;
    wire [QW-1:0] hA = q_head, hB = q_head + 1'b1, hC = q_head + 2'd2, hD = q_head + 2'd3,
                  t1 = q_tail + 1'b1, t2 = q_tail + 2'd2, t3 = q_tail + 2'd3;

    integer bi;
    initial for (bi = 0; bi < BHT_N; bi = bi + 1) bht[bi] = 2'b01;
    initial for (bi = 0; bi < 8; bi = bi + 1) ras[bi] = RESET_PC;
    always @(posedge clk) begin
        if (rst) begin
            pc_f <= RESET_PC; ras_top <= 0; ghr <= 0; q_cnt <= 0; q_head <= 0; q_tail <= 0; sd_pend <= 0; fhold <= 0;
        end else if (fe_flush) begin
            pc_f <= flush_pc; q_cnt <= 0; q_head <= 0; q_tail <= 0; sd_pend <= 0; fhold <= 0;
            ghr <= ghr_c_next; ras_top <= ras_top_c_next;
        end else if (eredir) begin
            pc_f <= er_pc; q_cnt <= 0; q_head <= 0; q_tail <= 0; ghr <= er_ghr; ras_top <= er_ras; sd_pend <= 0; fhold <= 0;
        end else begin
            q_head <= q_head + n_pop; q_tail <= q_tail + n_push; q_cnt <= q_cnt - n_pop + n_push;
            if (fetch_fire && straddle) begin sd_pend <= 1'b1; sd_lo <= win[15:0]; end
            if (push_f) fhold <= 1'b1;
            if (push_n) begin
                pc_f <= pred_f; ghr <= ghr_n; sd_pend <= 1'b0;
                if (pop_x && call_x)  ras[ras_top] <= seqx;
                else if (call_x)      ras[ras_top + 3'd1] <= seqx;
                ras_top <= ras_after;
            end
        end
    end
    // execute permission (PMP) per slot, on the physical address
    wire [31:0] fpa1 = fpa + (c0 ? 32'd2 : 32'd4), fpa2 = fpa + (pc2[31:0] - pc_f[31:0]);
    wire xf0 = HASS && (push_f || !`OPMP(fpa, fpa + (c0 ? 32'd1 : 32'd3), 2'd2, priv));
    wire xf1 = HASS && !`OPMP(fpa1, fpa1 + (c1 ? 32'd1 : 32'd3), 2'd2, priv);
    wire xf2 = HASS && !`OPMP(fpa2, fpa2 + (c2 ? 32'd1 : 32'd3), 2'd2, priv);
    wire [31:0] fpa3 = fpa + (pc3[31:0] - pc_f[31:0]);
    wire xf3 = HASS && !`OPMP(fpa3, fpa3 + (c3 ? 32'd1 : 32'd3), 2'd2, priv);
    always @(posedge clk) begin
        if (n_push != 0) begin
            qr_xf[q_tail] <= xf0; qr_xpf[q_tail] <= push_f && f_pf; qr_xhi[q_tail] <= push_f && sd_pend;
        end
        if (n_push >= 3'd2) begin qr_xf[t1] <= xf1; qr_xpf[t1] <= 1'b0; qr_xhi[t1] <= 1'b0; end
        if (n_push >= 3'd3) begin qr_xf[t2] <= xf2; qr_xpf[t2] <= 1'b0; qr_xhi[t2] <= 1'b0; end
        if (n_push == 3'd4) begin qr_xf[t3] <= xf3; qr_xpf[t3] <= 1'b0; qr_xhi[t3] <= 1'b0; end
    end
    always @(posedge clk) begin
        if (n_push != 0) begin
            qr_pc[q_tail] <= pc_f; qr_ins[q_tail] <= e0; qr_cmp[q_tail] <= c0; qr_bidx[q_tail] <= bidx0;
            qr_pred[q_tail] <= go1 ? pc1 : pred_f; qr_ghr[q_tail] <= ghr; qr_ras[q_tail] <= go1 ? ras_top : ras_after;
        end
        if (n_push >= 3'd2) begin
            qr_pc[t1] <= pc1; qr_ins[t1] <= e1; qr_cmp[t1] <= c1; qr_bidx[t1] <= bidx1;
            qr_pred[t1] <= go2 ? pc2 : pred_f; qr_ghr[t1] <= ghr1; qr_ras[t1] <= go2 ? ras_top : ras_after;
        end
        if (n_push >= 3'd3) begin
            qr_pc[t2] <= pc2; qr_ins[t2] <= e2; qr_cmp[t2] <= c2; qr_bidx[t2] <= bidx2;
            qr_pred[t2] <= go3 ? pc3 : pred_f; qr_ghr[t2] <= ghr2; qr_ras[t2] <= go3 ? ras_top : ras_after;
        end
        if (n_push == 3'd4) begin
            qr_pc[t3] <= pc3; qr_ins[t3] <= e3; qr_cmp[t3] <= c3; qr_bidx[t3] <= bidx3;
            qr_pred[t3] <= pred_f; qr_ghr[t3] <= ghr3; qr_ras[t3] <= ras_after;
        end
    end

    // =====================================================================
    //  DECODE (queue head, 2 slots)
    // =====================================================================
    wire        wbA_d, ldA_d, stA_d, memA_d;
    wire [31:0] insA = qr_ins[hA], insB = qr_ins[hB], insC = qr_ins[hC], insD = qr_ins[hD];
    wire wbA, u1A, u2A, ldA, stA, amoA, brA, jalA, jalrA, luiA, auipcA, aluA, immA, mdA, csrA, ecallA, ebreakA, mretA, fenceiA, illA, cplxA, cfA, memA;
    wire wbB, u1B, u2B, ldB, stB, amoB, brB, jalB, jalrB, luiB, auipcB, aluB, immB, mdB, csrB, ecallB, ebreakB, mretB, fenceiB, illB, cplxB, cfB, memB;
    wire wbC, u1C, u2C, ldC, stC, amoC, brC, jalC, jalrC, luiC, auipcC, aluC, immC, mdC, csrC, ecallC, ebreakC, mretC, fenceiC, illC, cplxC, cfC, memC;
    wire wbD, u1D, u2D, ldD, stD, amoD, brD, jalD, jalrD, luiD, auipcD, aluD, immD, mdD, csrD, ecallD, ebreakD, mretD, fenceiD, illD, cplxD, cfD, memD;
    wire [XLEN-1:0] immvA, immvB, immvC, immvD;
    wire        wA, wB, wC, wD;
    wire [4:0]  rdA, rs1A, rs2A, rdB, rs1B, rs2B, rdC, rs1C, rs2C, rdD, rs1D, rs2D;
    wire [2:0]  f3A, f3B, f3C, f3D;
    wire        fpA, fpldA, fpstA, frmuA;
    wire        sretA, sfenceA, wfiA;
    fx_dec #(.XLEN(XLEN), .FPU(HASF), .SMODE(HASS)) u_decA (.ins(insA), .fp(fpA), .fpld(fpldA), .fpst(fpstA), .frmu(frmuA),
        .sret(sretA), .sfence(sfenceA), .wfi(wfiA), .wb(wbA_d), .u1(u1A), .u2(u2A), .ld(ldA_d), .st(stA_d), .amo(amoA), .br(brA),
        .jal(jalA), .jalr(jalrA), .lui(luiA), .auipc(auipcA), .alu(aluA), .immsel(immA), .md(mdA),
        .csr(csrA), .ecall(ecallA), .ebreak(ebreakA), .mret(mretA), .fencei(fenceiA), .ill(illA),
        .imm(immvA), .rd(rdA), .rs1(rs1A), .rs2(rs2A), .f3(f3A), .complex(cplxA), .cf(cfA), .memop(memA_d), .w(wA));
    fx_dec #(.XLEN(XLEN), .FPU(HASF), .SMODE(HASS)) u_decB (.ins(insB), .fp(), .fpld(), .fpst(), .frmu(), .sret(), .sfence(), .wfi(), .wb(wbB), .u1(u1B), .u2(u2B), .ld(ldB), .st(stB), .amo(amoB), .br(brB),
        .jal(jalB), .jalr(jalrB), .lui(luiB), .auipc(auipcB), .alu(aluB), .immsel(immB), .md(mdB),
   .csr(csrB), .ecall(ecallB), .ebreak(ebreakB), .mret(mretB), .fencei(fenceiB), .ill(illB),
        .imm(immvB), .rd(rdB), .rs1(rs1B), .rs2(rs2B), .f3(f3B), .complex(cplxB), .cf(cfB), .memop(memB), .w(wB));
    fx_dec #(.XLEN(XLEN), .FPU(HASF), .SMODE(HASS)) u_decC (.ins(insC), .fp(), .fpld(), .fpst(), .frmu(), .sret(), .sfence(), .wfi(), .wb(wbC), .u1(u1C), .u2(u2C), .ld(ldC), .st(stC), .amo(amoC), .br(brC),
        .jal(jalC), .jalr(jalrC), .lui(luiC), .auipc(auipcC), .alu(aluC), .immsel(immC), .md(mdC),
        .csr(csrC), .ecall(ecallC), .ebreak(ebreakC), .mret(mretC), .fencei(fenceiC), .ill(illC),
        .imm(immvC), .rd(rdC), .rs1(rs1C), .rs2(rs2C), .f3(f3C), .complex(cplxC), .cf(cfC), .memop(memC), .w(wC));
    fx_dec #(.XLEN(XLEN), .FPU(HASF), .SMODE(HASS)) u_decD (.ins(insD), .fp(), .fpld(), .fpst(), .frmu(), .sret(), .sfence(), .wfi(), .wb(wbD), .u1(u1D), .u2(u2D), .ld(ldD), .st(stD), .amo(amoD), .br(brD),
        .jal(jalD), .jalr(jalrD), .lui(luiD), .auipc(auipcD), .alu(aluD), .immsel(immD), .md(mdD),
        .csr(csrD), .ecall(ecallD), .ebreak(ebreakD), .mret(mretD), .fencei(fenceiD), .ill(illD),
        .imm(immvD), .rd(rdD), .rs1(rs1D), .rs2(rs2D), .f3(f3D), .complex(cplxD), .cf(cfD), .memop(memD), .w(wD));
    // "serial" = must run alone on an empty machine (mul/div are NOT serial here)
    // FP instructions (legal ones) are renamed and run in the FP queue; only lane A takes them
    wire fpcA;
    wire xfA = HASS && qr_xf[hA];                       // fetch fault: trapped by the serial unit
    // vector instructions (lane A only): renamed like any instruction, run by fx_vec when they reach the ROB head
    wire [6:0]  opA7 = insA[6:0];
    wire        vecA = HASV && !xfA && ((opA7 == 7'b1010111) ||
                       ((opA7 == 7'b0000111 || opA7 == 7'b0100111) && (insA[14:12] == 3'd0 || insA[14:12] >= 3'd5)));
    wire        vstA = vecA && opA7 == 7'b0100111;                    // vector store: a barrier entry in the load/store queue
    wire        vwbA = vecA && insA[11:7] != 5'd0 && opA7 == 7'b1010111 &&
                       (insA[14:12] == 3'd7 || (insA[14:12] == 3'd2 && insA[31:26] == 6'b010000));   // vset*, vmv.x.s, vcpop, vfirst
    assign wbA = vecA ? vwbA : wbA_d;
    assign ldA = ldA_d && !vecA, stA = stA_d && !vecA, memA = memA_d && !vecA;
    wire serA = !vecA && (csrA | ecallA | ebreakA | mretA | fenceiA | amoA | illA | (cplxA & !mdA & !fpcA) | xfA);
    wire serB = csrB | ecallB | ebreakB | mretB | fenceiB | amoB | illB | (cplxB & !mdB) | (HASS && qr_xf[hB]);
    wire serC = csrC | ecallC | ebreakC | mretC | fenceiC | amoC | illC | (cplxC & !mdC) | (HASS && qr_xf[hC]);
    wire serD = csrD | ecallD | ebreakD | mretD | fenceiD | amoD | illD | (cplxD & !mdD) | (HASS && qr_xf[hD]);

    // =====================================================================
    //  RENAME STATE
    // =====================================================================
    reg  [PB-1:0] rat [0:31], crat [0:31];
    reg  [NPR-1:0] free;                   // 1 = physical register free
    reg  [NPR-1:0] rdy;                    // 1 = value available in the PRF
    reg  [XLEN-1:0] prf [0:NPR-1];
    // one-hot -> binary as OR trees (no priority chains)
    function [PB-1:0] encP(input [NPR-1:0] v);
        integer q, b;
        begin encP = 0; for (b = 0; b < PB; b = b + 1) for (q = 0; q < NPR; q = q + 1) encP[b] = encP[b] | (v[q] & q[b]); end
    endfunction
    function [IB-1:0] encI(input [IN-1:0] v);
        integer q, b;
        begin encI = 0; for (b = 0; b < IB; b = b + 1) for (q = 0; q < IN; q = q + 1) encI[b] = encI[b] | (v[q] & q[b]); end
    endfunction
    function [QB-1:0] encL(input [LN-1:0] v);
        integer q, b;
        begin encL = 0; for (b = 0; b < QB; b = b + 1) for (q = 0; q < LN; q = q + 1) encL[b] = encL[b] | (v[q] & q[b]); end
    endfunction
    // first two free physical registers via find-first-set (x & -x); p0 is never free
    wire [NPR-1:0] fr1 = free & (~free + 1'b1);
    wire [NPR-1:0] frx = free & ~fr1;
    wire [NPR-1:0] fr2 = frx & (~frx + 1'b1);
    wire [NPR-1:0] fry = frx & ~fr2;
    wire [NPR-1:0] fr3 = fry & (~fry + 1'b1);
    wire [NPR-1:0] frz = fry & ~fr3;
    wire [NPR-1:0] fr4 = frz & (~frz + 1'b1);
    wire [PB-1:0]  fa = encP(fr1), fb = encP(fr2), fc = encP(fr3), fd = encP(fr4);
    wire        fa_ok = |free, fb_ok = |frx, fc_ok = |fry, fd_ok = |frz;

    // =====================================================================
    //  ROB
    // =====================================================================
    reg [RB-1:0] rob_head, rob_tail;
    reg [RB:0]   rob_cnt;
    reg        rb_jr [0:RN-1];
    reg        rb_vec [0:RN-1];                 // vector instruction: executed by fx_vec at the head
    reg [31:0] rb_vins [0:RN-1];
    reg [PB-1:0] rb_vps1 [0:RN-1], rb_vps2 [0:RN-1];                  // jalr (trains the indirect-target cache unless it is a return)
    reg        rb_done [0:RN-1], rb_wb [0:RN-1], rb_st [0:RN-1], rb_cf [0:RN-1], rb_br [0:RN-1],
               rb_mis [0:RN-1], rb_tk [0:RN-1], rb_call [0:RN-1], rb_pop [0:RN-1];
    reg [4:0]  rb_rd [0:RN-1];
    reg [PB-1:0] rb_pd [0:RN-1], rb_pold [0:RN-1];
    reg [PW-1:0] rb_pc [0:RN-1], rb_next [0:RN-1], rb_seq [0:RN-1];
    reg [GB-1:0] rb_bidx [0:RN-1];
    // FP results wait in the ROB until commit (written to the f registers in program order)
    reg        rb_fp [0:RN-1], rb_fwr [0:RN-1];
    reg        rb_exc [0:RN-1];                           // memory exception, taken when it reaches commit
    reg [3:0]  rb_ecause [0:RN-1];
    reg [XLEN-1:0] rb_tval [0:RN-1];
    reg [4:0]  rb_frd [0:RN-1], rb_ff [0:RN-1];
    reg [63:0] rb_fv [0:RN-1];
    // FP rename: newest in-flight producer (ROB index) of each f register, or "committed" (read the f register file)
    reg        fr_v [0:31];
    reg [RB-1:0] fr_rob [0:31];
    // FP queue: FP compute ops issue from it in program order, as soon as their sources are ready
    localparam FQN = 8;
    reg [31:0] fq_ins [0:FQN-1];
    reg [RB-1:0] fq_rob [0:FQN-1], fq_t1 [0:FQN-1], fq_t2 [0:FQN-1], fq_t3 [0:FQN-1];
    reg        fq_t1v [0:FQN-1], fq_t2v [0:FQN-1], fq_t3v [0:FQN-1], fq_u1 [0:FQN-1], fq_wb [0:FQN-1];
    reg [PB-1:0] fq_ps1 [0:FQN-1], fq_pd [0:FQN-1];
    reg [2:0]  fq_head, fq_tail;
    reg [3:0]  fq_cnt;

    // =====================================================================
    //  ISSUE QUEUE
    // =====================================================================
    reg        iq_v [0:IN-1], iq_u1 [0:IN-1], iq_u2 [0:IN-1], iq_wb [0:IN-1], iq_md [0:IN-1];
    reg [PB-1:0] iq_ps1 [0:IN-1], iq_ps2 [0:IN-1], iq_pd [0:IN-1];
    reg [RB-1:0] iq_rob [0:IN-1];
    reg [PW-1:0] iq_pc [0:IN-1], iq_pred [0:IN-1];
    reg [XLEN-1:0] iq_imm [0:IN-1];
    reg        iq_w [0:IN-1];
    reg [2:0]  iq_f3 [0:IN-1], iq_ras [0:IN-1];
    reg [GB-1:0] iq_ghr [0:IN-1];
    reg        iq_b30 [0:IN-1], iq_imms [0:IN-1], iq_br [0:IN-1], iq_jal [0:IN-1], iq_jalr [0:IN-1],
               iq_lui [0:IN-1], iq_auipc [0:IN-1], iq_cmp [0:IN-1];
    // free IQ slots (find-first-set)
    reg  [IN-1:0] iq_vv;
    always @(*) for (i = 0; i < IN; i = i + 1) iq_vv[i] = iq_v[i];
    wire [IN-1:0] ie  = ~iq_vv;
    wire [IN-1:0] ie1 = ie & (~ie + 1'b1);
    wire [IN-1:0] iex = ie & ~ie1;
    wire [IN-1:0] ie2 = iex & (~iex + 1'b1);
    wire [IN-1:0] iey = iex & ~ie2;
    wire [IN-1:0] ie3 = iey & (~iey + 1'b1);
    wire [IN-1:0] iez = iey & ~ie3;
    wire [IN-1:0] ie4 = iez & (~iez + 1'b1);
    wire [IB-1:0] ia = encI(ie1), ib = encI(ie2), ic = encI(ie3), id = encI(ie4);
    wire          id_ok = |iez;
    wire        ia_ok = |ie, ib_ok = |iex, ic_ok = |iey;

    // =====================================================================
    //  LOAD/STORE QUEUE (program order)
    // =====================================================================
    reg [QB-1:0] lq_head, lq_tail;
    reg [QB:0]   lq_cnt;
    reg        lq_st [0:LN-1], lq_wb [0:LN-1], lq_u2 [0:LN-1];
    reg [PB-1:0] lq_ps1 [0:LN-1], lq_ps2 [0:LN-1], lq_pd [0:LN-1];
    reg [RB-1:0] lq_rob [0:LN-1];
    reg [XLEN-1:0] lq_imm [0:LN-1];
    reg [2:0]  lq_f3 [0:LN-1];
    reg        lq_done [0:LN-1], lq_av [0:LN-1];      // load already executed early / address known
    reg        lq_fp [0:LN-1], lq_fps [0:LN-1];       // FP load (result to the ROB) / FP store (data from f[lq_fr] at commit)
    reg [4:0]  lq_fr [0:LN-1];
    reg        lq_exc [0:LN-1];
    reg        lq_vec [0:LN-1];                           // vector store barrier (no address, blocks younger loads)                           // address faulted: never accesses memory
    reg [31:0] lq_addr [0:LN-1];

    // =====================================================================
    //  DISPATCH
    // =====================================================================
    reg  serial_busy;
    wire irq_pend;
    wire sb_empty;
    wire machine_empty = (rob_cnt == 0) && (lq_cnt == 0) && sb_empty;
    wire needA = wbA && rdA != 0, needB = wbB && rdB != 0, needC = wbC && rdC != 0, needD = wbD && rdD != 0;
    wire fcompA;
    wire okA = (q_cnt != 0) && !serA && !serial_busy && !irq_pend && !er_v && rob_cnt <= RN - 1 && (!fcompA || fq_cnt != FQN) &&
               (memA ? lq_cnt <= LN - 1 : vecA ? (!vstA || lq_cnt <= LN - 1) : ia_ok) && (!needA || fa_ok);
    wire okB = okA && (q_cnt >= 2) && !serB && !vecA && rob_cnt <= RN - 2 &&
               !(memA && memB && lq_cnt > LN - 2) &&
               (memB ? (memA ? 1'b1 : lq_cnt <= LN - 1) : (memA ? ia_ok : ib_ok)) &&
               (!needB || (needA ? fb_ok : fa_ok)) && !(memA && memB && 1'b0);
    wire dispA = okA && !flush && !eredir;
    wire dispB = okB && !flush && !eredir;
    // lane C: resources counted over A, B and C
    wire [1:0] nmC = !memA + !memB + !memC;               // issue-queue entries needed
    wire [1:0] nrC = needA + needB + needC;                // physical registers needed
    wire [1:0] nlC = memA + memB + memC;                   // load/store queue entries needed
    wire okC = okB && (q_cnt >= 3) && !serC && rob_cnt <= RN - 3 && lq_cnt + nlC <= LN &&
               (nmC == 0 || (nmC == 1 && ia_ok) || (nmC == 2 && ib_ok) || (nmC == 3 && ic_ok)) &&
               (nrC == 0 || (nrC == 1 && fa_ok) || (nrC == 2 && fb_ok) || (nrC == 3 && fc_ok));
`ifdef X_NOC
    wire dispC = 1'b0;
`else
    wire dispC = okC && !flush && !eredir;
`endif
    // lane D (4-wide): resources counted over A..D
    wire [2:0] nmD = !memA + !memB + !memC + !memD;
    wire [2:0] nrD = needA + needB + needC + needD;
    wire [2:0] nlD = memA + memB + memC + memD;
    wire okD = WIDE && okC && (q_cnt >= 4) && !serD && rob_cnt <= RN - 4 && lq_cnt + nlD <= LN &&
               (nmD == 0 || (nmD == 1 && ia_ok) || (nmD == 2 && ib_ok) || (nmD == 3 && ic_ok) || (nmD == 4 && id_ok)) &&
               (nrD == 0 || (nrD == 1 && fa_ok) || (nrD == 2 && fb_ok) || (nrD == 3 && fc_ok) || (nrD == 4 && fd_ok));
    wire dispD = okD && dispC;
    assign n_pop = eredir ? 3'd0 : dispA ? (dispB ? (dispC ? (dispD ? 3'd4 : 3'd3) : 3'd2) : 3'd1) : (ser_take ? 3'd1 : 3'd0);
    wire [1:0] nrABC = needA + needB + needC, nmABC = !memA + !memB + !memC, nlABC = memA + memB + memC;
    wire [PB-1:0] pdD = nrABC == 2'd0 ? fa : nrABC == 2'd1 ? fb : nrABC == 2'd2 ? fc : fd;
    wire [IB-1:0] iqD = nmABC == 2'd0 ? ia : nmABC == 2'd1 ? ib : nmABC == 2'd2 ? ic : id;
    wire [QB-1:0] lqD = lq_tail + nlABC;
    wire [RB-1:0] robD = rob_tail + 2'd3;
    wire [1:0] nrAB = needA + needB, nmAB = !memA + !memB, nlAB = memA + memB;
    wire [PB-1:0] pdC = nrAB == 2'd0 ? fa : nrAB == 2'd1 ? fb : fc;
    wire [IB-1:0] iqC = nmAB == 2'd0 ? ia : nmAB == 2'd1 ? ib : ic;
    wire [QB-1:0] lqC = lq_tail + nlAB;
    wire [RB-1:0] robC = rob_tail + 2'd2;
    wire [PB-1:0] pdA = fa;
    wire [PB-1:0] pdB = needA ? fb : fa;
    wire [PB-1:0] ps1A = rat[rs1A], ps2A = rat[rs2A];
    wire [PB-1:0] ps1B = (needA && rs1B == rdA) ? pdA : rat[rs1B];
    wire [PB-1:0] ps2B = (needA && rs2B == rdA) ? pdA : rat[rs2B];
    wire [PB-1:0] poldA = rat[rdA];
    wire [PB-1:0] poldB = (needA && rdB == rdA) ? pdA : rat[rdB];
    wire [PB-1:0] ps1C = (needB && rs1C == rdB) ? pdB : (needA && rs1C == rdA) ? pdA : rat[rs1C];
    wire [PB-1:0] ps2C = (needB && rs2C == rdB) ? pdB : (needA && rs2C == rdA) ? pdA : rat[rs2C];
    wire [PB-1:0] poldC = (needB && rdC == rdB) ? pdB : (needA && rdC == rdA) ? pdA : rat[rdC];
    wire [PB-1:0] ps1D = (needC && rs1D == rdC) ? pdC : (needB && rs1D == rdB) ? pdB : (needA && rs1D == rdA) ? pdA : rat[rs1D];
    wire [PB-1:0] ps2D = (needC && rs2D == rdC) ? pdC : (needB && rs2D == rdB) ? pdB : (needA && rs2D == rdA) ? pdA : rat[rs2D];
    wire [PB-1:0] poldD = (needC && rdD == rdC) ? pdC : (needB && rdD == rdB) ? pdB : (needA && rdD == rdA) ? pdA : rat[rdD];
    wire [RB-1:0] robA = rob_tail, robB = rob_tail + 1'b1;
    // IQ slot for B: if A used ia, B uses ib; if A went to the LSQ, B uses ia
    wire [IB-1:0] iqB = memA ? ia : ib;
    wire [QB-1:0] lqB = memA ? lq_tail + 1'b1 : lq_tail;

    // =====================================================================
    //  ISSUE SELECT: oldest ready, 2 ALU pipes + mul/div
    // =====================================================================
    reg        md_busy, md_done_w;
    // the head is an argument: a function in a continuous assignment re-evaluates only when its arguments change
    function [RB-1:0] age_f(input [RB-1:0] r, input [RB-1:0] h); age_f = r - h; endfunction
    `define AGE(r) age_f(r, rob_head)

    // oldest-first select with an all-pairs age matrix (parallel, no running-min chain)
    reg [IN-1:0] rv_alu, rv_md, g0v, g1v, g2v, g3v, gmv, rv1, rv2, rv3;
    reg [RB-1:0] agev [0:IN-1];
    reg [IN-1:0] older [0:IN-1];               // older[i][j]: entry j is older than entry i
    always @(*) begin
        for (i = 0; i < IN; i = i + 1) begin
            agev[i]   = iq_rob[i] - rob_head;
            rv_alu[i] = iq_v[i] && !iq_md[i] && (!iq_u1[i] || rdy[iq_ps1[i]]) && (!iq_u2[i] || rdy[iq_ps2[i]]);
            rv_md[i]  = iq_v[i] &&  iq_md[i] && !md_busy && (!iq_u1[i] || rdy[iq_ps1[i]]) && (!iq_u2[i] || rdy[iq_ps2[i]]);
        end
        for (i = 0; i < IN; i = i + 1) for (j = 0; j < IN; j = j + 1) older[i][j] = (agev[j] < agev[i]);
        for (i = 0; i < IN; i = i + 1) begin
            g0v[i] = rv_alu[i] && !(|(rv_alu & older[i]));
            gmv[i] = rv_md[i]  && !(|(rv_md  & older[i]));
        end
        rv1 = rv_alu & ~g0v;
        for (i = 0; i < IN; i = i + 1) g1v[i] = rv1[i] && !(|(rv1 & older[i]));
        rv2 = rv1 & ~g1v;
        for (i = 0; i < IN; i = i + 1) g2v[i] = (ALUS > 2) && rv2[i] && !(|(rv2 & older[i]));
        rv3 = rv2 & ~g2v;
        for (i = 0; i < IN; i = i + 1) g3v[i] = (ALUS > 3) && rv3[i] && !(|(rv3 & older[i]));
    end
    wire [IB-1:0] s0 = encI(g0v), s1 = encI(g1v), s2 = encI(g2v), s3 = encI(g3v), sm = encI(gmv);
    wire       s0_ok = |g0v, s1_ok = |g1v, s2_ok = |g2v, s3_ok = |g3v, sm_ok = |gmv;

    // execute-stage latches (ALU pipes 0..3)
    reg        x_v [0:3];
    reg [PB-1:0] x_pd [0:3];
    reg        x_wb [0:3];
    reg [RB-1:0] x_rob [0:3];
    reg [XLEN-1:0] x_a [0:3], x_b [0:3], x_imm [0:3];
    reg [PW-1:0] x_pc [0:3], x_pred [0:3];
    reg        x_w [0:3];
    reg [2:0]  x_f3 [0:3], x_ras [0:3];
    reg [GB-1:0] x_ghr [0:3];
    reg        x_b30 [0:3], x_imms [0:3], x_br [0:3], x_jal [0:3], x_jalr [0:3], x_lui [0:3], x_auipc [0:3], x_cmp [0:3];
    wire [XLEN-1:0] xres0, xres1, xres2, xres3, xaddr0, xaddr1, xaddr2, xaddr3;
    wire [PW-1:0] xnext0, xnext1, xnext2, xnext3;
    wire        xtake0, xtake1, xtake2, xtake3;
    fx_exu #(.XLEN(XLEN), .PCW(PW)) u_ex0 (.pc(x_pc[0]), .imm(x_imm[0]), .a(x_a[0]), .b(x_b[0]), .f3(x_f3[0]), .bit30(x_b30[0]),
        .immsel(x_imms[0]), .br(x_br[0]), .jal(x_jal[0]), .jalr(x_jalr[0]), .lui(x_lui[0]), .auipc(x_auipc[0]),
        .cmp(x_cmp[0]), .w(x_w[0]), .res(xres0), .next_pc(xnext0), .addr(xaddr0), .take(xtake0));
    fx_exu #(.XLEN(XLEN), .PCW(PW)) u_ex1 (.pc(x_pc[1]), .imm(x_imm[1]), .a(x_a[1]), .b(x_b[1]), .f3(x_f3[1]), .bit30(x_b30[1]),
        .immsel(x_imms[1]), .br(x_br[1]), .jal(x_jal[1]), .jalr(x_jalr[1]), .lui(x_lui[1]), .auipc(x_auipc[1]),
        .cmp(x_cmp[1]), .w(x_w[1]), .res(xres1), .next_pc(xnext1), .addr(xaddr1), .take(xtake1));
    fx_exu #(.XLEN(XLEN), .PCW(PW)) u_ex2 (.pc(x_pc[2]), .imm(x_imm[2]), .a(x_a[2]), .b(x_b[2]), .f3(x_f3[2]), .bit30(x_b30[2]),
        .immsel(x_imms[2]), .br(x_br[2]), .jal(x_jal[2]), .jalr(x_jalr[2]), .lui(x_lui[2]), .auipc(x_auipc[2]),
        .cmp(x_cmp[2]), .w(x_w[2]), .res(xres2), .next_pc(xnext2), .addr(xaddr2), .take(xtake2));
    fx_exu #(.XLEN(XLEN), .PCW(PW)) u_ex3 (.pc(x_pc[3]), .imm(x_imm[3]), .a(x_a[3]), .b(x_b[3]), .f3(x_f3[3]), .bit30(x_b30[3]),
        .immsel(x_imms[3]), .br(x_br[3]), .jal(x_jal[3]), .jalr(x_jalr[3]), .lui(x_lui[3]), .auipc(x_auipc[3]),
        .cmp(x_cmp[3]), .w(x_w[3]), .res(xres3), .next_pc(xnext3), .addr(xaddr3), .take(xtake3));

    wire xcf0 = x_br[0] | x_jal[0] | x_jalr[0], xcf1 = x_br[1] | x_jal[1] | x_jalr[1], xcf2 = x_br[2] | x_jal[2] | x_jalr[2], xcf3 = x_br[3] | x_jal[3] | x_jalr[3];
    wire m0 = x_v[0] && xcf0 && xnext0 != x_pred[0] && (!er_v || `AGE(x_rob[0]) < `AGE(er_rob));
    wire m1 = x_v[1] && xcf1 && xnext1 != x_pred[1] && (!er_v || `AGE(x_rob[1]) < `AGE(er_rob));
    wire m2 = x_v[2] && xcf2 && xnext2 != x_pred[2] && (!er_v || `AGE(x_rob[2]) < `AGE(er_rob));
    wire m3 = x_v[3] && xcf3 && xnext3 != x_pred[3] && (!er_v || `AGE(x_rob[3]) < `AGE(er_rob));
    // oldest mispredicted branch among the pipes
    wire sel3 = m3 && (!m0 || `AGE(x_rob[3]) < `AGE(x_rob[0])) && (!m1 || `AGE(x_rob[3]) < `AGE(x_rob[1])) && (!m2 || `AGE(x_rob[3]) < `AGE(x_rob[2]));
    wire sel2 = !sel3 && m2 && (!m0 || `AGE(x_rob[2]) < `AGE(x_rob[0])) && (!m1 || `AGE(x_rob[2]) < `AGE(x_rob[1]));
    wire sel1 = !sel3 && !sel2 && m1 && (!m0 || `AGE(x_rob[1]) < `AGE(x_rob[0]));
    wire [1:0] esel = sel3 ? 2'd3 : sel2 ? 2'd2 : sel1 ? 2'd1 : 2'd0;
    wire [PW-1:0] xnx [0:3]; wire xtk [0:3];
    assign xnx[0] = xnext0; assign xnx[1] = xnext1; assign xnx[2] = xnext2; assign xnx[3] = xnext3;
    assign xtk[0] = xtake0; assign xtk[1] = xtake1; assign xtk[2] = xtake2; assign xtk[3] = xtake3;
    assign eredir = (m0 || m1 || m2 || m3) && !flush;
    assign er_pc  = xnx[esel];
    assign er_ghr = x_br[esel] ? hpush(x_ghr[esel], xtk[esel]) : x_ghr[esel];
    assign er_ras = x_ras[esel];
    wire [RB-1:0] er_rob_n = x_rob[esel];

    // operand read with bypass from the two ALU pipes currently executing
`define OOO_RD(p) ((p) == 0 ? {XLEN{1'b0}} : \
        (x_v[0] && x_wb[0] && x_pd[0] == (p)) ? xres0 : \
        (x_v[1] && x_wb[1] && x_pd[1] == (p)) ? xres1 : \
        (x_v[2] && x_wb[2] && x_pd[2] == (p)) ? xres2 : \
        (x_v[3] && x_wb[3] && x_pd[3] == (p)) ? xres3 : prf[p])

    // =====================================================================
    //  MUL / DIV unit
    // =====================================================================
    reg  [PB-1:0] md_pd; reg [RB-1:0] md_rob; reg md_wbf;
    reg  [2:0]  md_f3;
    reg  [XLEN-1:0] md_a, md_bv;
    reg         md_w;
    reg  [63:0] md_sx;
    reg  [5:0]  md_cnt;
    reg  [XLEN:0] md_r; reg [XLEN-1:0] md_q, md_b, md_aorig;
    reg         md_isdiv, md_neg_q, md_neg_r, md_div0, md_ovf, md_hi, md_ph;
    reg  signed [XLEN:0] ma_r, mb_r;
    wire signed [2*XLEN+1:0] mp_w = ma_r * mb_r;
    reg  [2*XLEN+1:0] mprod_r;
    reg  [XLEN-1:0] md_res, md_raw;
    always @(*) begin
        if (md_isdiv) begin
            if (md_f3[1]) md_raw = md_div0 ? md_aorig : md_ovf ? {XLEN{1'b0}} : (md_neg_r ? -md_r[XLEN-1:0] : md_r[XLEN-1:0]);
            else          md_raw = md_div0 ? {XLEN{1'b1}} : md_ovf ? {1'b1, {(XLEN-1){1'b0}}} : (md_neg_q ? -md_q : md_q);
        end else md_raw = md_hi ? mprod_r[2*XLEN-1:XLEN] : mprod_r[XLEN-1:0];
        md_sx = {{32{md_raw[31]}}, md_raw[31:0]};
        md_res = md_w ? md_sx[XLEN-1:0] : md_raw;
    end

    // =====================================================================
    //  COMMITTED-STORE BUFFER (F4): a store leaves the pipeline when it commits and is written to memory
    //  later, in program order, when the port is free. Only aligned RAM stores use it; anything else
    //  (device registers, stores spanning two transfers) waits for it to drain and writes at commit.
    //  Loads that touch a buffered address wait for the buffer; serial instructions wait for it to empty.
    // =====================================================================
    localparam SBW = (SBN > 1) ? $clog2(SBN) : 1;
    reg  [31:0]   sb_a  [0:(SBN > 0 ? SBN : 1) - 1];
    reg  [DW-1:0] sb_d  [0:(SBN > 0 ? SBN : 1) - 1];
    reg  [WB-1:0] sb_s  [0:(SBN > 0 ? SBN : 1) - 1];
    reg  [SBW-1:0] sb_head, sb_tail;
    reg  [SBW:0]  sb_cnt;
    assign sb_empty = (SBN == 0) || sb_cnt == 0;
    reg  [(SBN > 0 ? SBN : 1) - 1:0] sb_vm;                // valid entries as a mask
    always @(*) begin : sbvm
        integer k;
        for (k = 0; k < (SBN > 0 ? SBN : 1); k = k + 1) sb_vm[k] = (SBN > 0) && ((k - sb_head) & ((1 << SBW) - 1)) < sb_cnt;
    end
    // does any buffered store write the transfer unit holding byte address a?
    function sb_hitf(input [31:0] a, input [(SBN > 0 ? SBN : 1) - 1:0] vm, input [32*(SBN > 0 ? SBN : 1)-1:0] aa);
        integer k;
        begin sb_hitf = 1'b0; for (k = 0; k < (SBN > 0 ? SBN : 1); k = k + 1) if (vm[k] && aa[32*k + LB +: 32 - LB] == a[31:LB]) sb_hitf = 1'b1; end
    endfunction
    reg [32*(SBN > 0 ? SBN : 1)-1:0] sb_aall;
    always @(*) begin : sbaa
        integer k;
        for (k = 0; k < (SBN > 0 ? SBN : 1); k = k + 1) sb_aall[32*k +: 32] = sb_a[k];
    end


    // =====================================================================
    //  VECTOR UNIT (F4 step 4): runs the vector instruction at the ROB head
    // =====================================================================
    wire        v_busy, v_done, v_exc, v_xwr, v_dirty, v_mwe, v_ack, v_csr_is;
    wire [3:0]  v_ecause;
    wire [63:0] v_tval, v_xval, v_va, v_mwd, v_csr_rd;
    wire [7:0]  v_mws;
    wire [8:0]  v_vl;
    wire [31:0] v_ins  = rb_vins[cA_v];
    wire [RB-1:0] cA_v = rob_head;
    wire        v_isst = v_ins[6:0] == 7'b0100111;
    // a vector store also waits until its barrier entry is the oldest in the load/store queue
    wire        v_start = HASV && rob_cnt != 0 && rb_vec[cA_v] && !rb_done[cA_v] && !v_busy && sb_empty && !flush &&
                          (!v_isst || (lq_cnt != 0 && lq_vec[lq_head] && lq_rob[lq_head] == cA_v));
    reg         v_st_r;                                // the running instruction is a store (pop its barrier when done)
    wire        v_lqpop = v_done && v_st_r;
    // translation and checks for the unit the vector unit asks for
    wire [63:0] vva   = v_va;
    wire [62:0] vdl   = tlb_look(vva, dt_all);
    wire        v_fl  = vm_d && dfl_v && dfl_va == vva;
    wire        v_pf  = vm_d && (!canon(vva) || (vdl[62] && !`OPERM(vdl[61:56], v_mwe ? 2'd1 : 2'd0, dpriv)) || (v_fl && dfl_pf));
    wire        v_af  = vm_d ? (!v_pf && ((v_fl && !dfl_pf) || (vdl[62] && vdl[55:32] != 24'd0))) : (vva[63:32] != 32'd0);
    wire        v_miss = HASV && v_mreq && vm_d && canon(vva) && !vdl[62] && !v_fl;
    wire [31:0] vpa   = vm_d ? vdl[31:0] : vva[31:0];
    wire        v_pmp = !`OPMP(vpa, vpa + 32'd7, v_mwe ? 2'd1 : 2'd0, dpriv);
    wire        v_fault = HASV && v_mreq && !v_miss && (v_pf || v_af || v_pmp || !`FX_ISMEM(vpa));
    wire [3:0]  v_fcause = v_pf ? (v_mwe ? 4'd15 : 4'd13) : (v_mwe ? 4'd7 : 4'd5);
    wire        v_port = HASV && v_mreq && !v_miss && !v_fault && !ptw_drive;
    always @(posedge clk) if (rst) v_st_r <= 1'b0; else if (v_start) v_st_r <= v_isst;

    // =====================================================================
    //  LSU (head of the load/store queue)
    // =====================================================================
    wire        lq_v    = (lq_cnt != 0);
    wire [PB-1:0] l_ps1 = lq_ps1[lq_head], l_ps2 = lq_ps2[lq_head];
    wire        l_st  = lq_st[lq_head];
    wire        l_ready = lq_v && rdy[l_ps1] && (!lq_u2[lq_head] || rdy[l_ps2]);
    wire [XLEN-1:0] l_addr_x = `OOO_RD(l_ps1) + lq_imm[lq_head];
    // SMODE: the head translates its own address (second DTLB port) so it need not wait for the AGU;
    // anything unusual (TLB miss, possible fault) waits for the AGU, which records exceptions
    wire [63:0] hva  = l_addr_x;
    wire [62:0] dlh  = tlb_look(hva, dt_all);
    wire [3:0]  hsz  = szb(lq_f3[lq_head]);
    wire [31:0] hpa  = vm_d ? dlh[31:0] : hva[31:0];
    wire        h_ok = HASS && (!vm_d || (dlh[62] && canon(hva) && dlh[55:32] == 24'd0 && ({1'b0, hva[11:0]} + hsz <= 13'd4096) &&
                                          `OPERM(dlh[61:56], lq_st[lq_head] ? 2'd1 : 2'd0, dpriv))) &&
                       `OPMP(hpa, hpa + hsz - 32'd1, lq_st[lq_head] ? 2'd1 : 2'd0, dpriv);
    wire [31:0] l_addr  = !HASS ? l_addr_x[31:0] : lq_av[lq_head] ? lq_addr[lq_head] : hpa;
    wire [XLEN-1:0] l_sdi = `OOO_RD(l_ps2);
    wire [63:0] l_sdf;                                 // FP store data, read from the f registers at commit
    wire [XLEN-1:0] l_sd = (HASF && lq_fps[lq_head]) ? l_sdf[XLEN-1:0] : l_sdi;
    wire [63:0] l_sd64  = l_sd;
    wire [2:0]  l_f3    = lq_f3[lq_head];
    wire [RB-1:0] l_rob = lq_rob[lq_head];
    wire        st_at_head = l_st && !lq_vec[lq_head] && rob_cnt != 0 && rob_head == l_rob && rb_done[l_rob];
    reg         m_phase; reg [DW-1:0] m_lo;
    // an access of 1/2/4/8 bytes spans 1 or 2 transfer units (WB = 4 or 8 bytes)
    function [3:0] szb(input [2:0] f); szb = (f[1:0] == 2'd0) ? 4'd1 : (f[1:0] == 2'd1) ? 4'd2 : (f[1:0] == 2'd2) ? 4'd4 : 4'd8; endfunction
    wire [LB-1:0] off = l_addr[LB-1:0];
    wire        split = ({1'b0, off} + szb(l_f3)) > WB;
    wire [7:0]  mask8 = (l_f3[1:0] == 2'd0) ? 8'h01 : (l_f3[1:0] == 2'd1) ? 8'h03 : (l_f3[1:0] == 2'd2) ? 8'h0F : 8'hFF;
    wire [2*WB-1:0] wstrb_all = {{(2*WB-8){1'b0}}, mask8} << off;
    wire [2*DW-1:0] wdat_all  = {{(2*DW-64){1'b0}}, l_sd64} << {off, 3'b000};
    wire        l_xok     = !HASS || (!lq_exc[lq_head] && (lq_av[lq_head] || h_ok));
    wire        sb_full, sb_pri;
    wire        l_ram = `FX_ISMEM(l_addr);
    wire        l_sbblk = (SBN > 0) && !sb_empty && (!l_ram || sb_hitf(l_addr, sb_vm, sb_aall) ||
                          sb_hitf(l_addr + szb(l_f3) - 32'd1, sb_vm, sb_aall));
    wire        st_sb = (SBN > 0) && l_ram && !split;                     // this store can go to the buffer
    // the store at the head of the load/store queue can enter the buffer when it commits, in any commit slot (4-wide)
    wire        sb_can  = l_ready && l_st && !lq_vec[lq_head] && rob_cnt != 0 && rb_done[l_rob] && l_xok && st_sb && !sb_full;
    wire        sb_canA = sb_can && rob_head == l_rob;                      // = store at commit slot A (F3/step 2 rule)
    // later commit slots: not an FP store (its data is read from the f registers, which slot A may be writing this clock)
    wire        sb_canL = WIDE && sb_can && !(HASF && lq_fps[lq_head]);
    wire        sb_push;
    wire        v_mreq;                                  // the vector unit owns the port (it is the oldest instruction)
    wire        lsu_ld_go = l_ready && !l_st && !lq_done[lq_head] && l_xok && !l_sbblk && !sb_pri && !v_mreq;   // speculative load
    wire        lsu_st_go = l_ready && st_at_head && l_xok && (SBN == 0 || (!st_sb && sb_empty));   // store at commit
    // serial memory op (AMO / LR / SC) takes the port when the machine is empty
    reg         ser_mem; reg [31:0] ser_addr; reg [XLEN-1:0] ser_wd; reg [4:0] ser_f5;
    // atomics: one transfer; a word atomic on a 64-bit port uses the half picked by address bit 2
    wire        ser_d  = (DW == 64) && f3A == 3'd3;
    wire        ser_hi = (DW == 64) && !ser_d && ser_addr[2];
    wire [63:0] ser_wd64 = ser_wd;
    wire [63:0] ser_w2 = ser_d ? ser_wd64 : {ser_wd64[31:0], ser_wd64[31:0]};
    wire [7:0]  ser_s8 = ser_d ? 8'hFF : ser_hi ? 8'hF0 : 8'h0F;
    always @(*) begin
        d_req = 1'b0; d_op = 3'd0; d_amo = 5'd0; d_addr = 32'd0; d_wdata = {DW{1'b0}}; d_wstrb = {WB{1'b0}};
        if (ptw_drive) begin
            d_req = 1'b1; d_op = 3'd0; d_addr = {w_a[31:3], 3'b000};
        end else if (v_port) begin
            d_req = 1'b1; d_op = v_mwe ? 3'd1 : 3'd0; d_addr = {vpa[31:3], 3'b000};
            d_wdata = v_mwd[DW-1:0]; d_wstrb = v_mws[WB-1:0];
        end else if (ser_mem) begin
            d_req = 1'b1; d_amo = ser_f5;
            d_op = (ser_f5 == 5'b00010) ? 3'd3 : (ser_f5 == 5'b00011) ? 3'd4 : 3'd2;
            d_addr = {ser_addr[31:2], 2'b00}; d_wdata = ser_w2[DW-1:0]; d_wstrb = ser_s8[WB-1:0];
        end else if (lsu_ld_go || lsu_st_go) begin
            d_req = 1'b1; d_op = l_st ? 3'd1 : 3'd0;
            // first transfer carries the word address (device registers decode it); the second is unit-aligned
            d_addr = m_phase ? {l_addr[31:LB], {LB{1'b0}}} + WB : {l_addr[31:2], 2'b00};
            d_wdata = wdat_all[DW*m_phase +: DW];
            d_wstrb = l_st ? wstrb_all[WB*m_phase +: WB] : {WB{1'b0}};
        end else if (bp_go) begin
            d_req = 1'b1; d_op = 3'd0; d_addr = {bp_a[31:2], 2'b00};
        end else if (sb_go) begin
            d_req = 1'b1; d_op = 3'd1; d_addr = sb_a[sb_head]; d_wdata = sb_d[sb_head]; d_wstrb = sb_s[sb_head];
        end
    end
    wire        d_ready_m = d_ready && !ptw_drive;             // the page walker may own the port for a transfer
    // the buffer drains when nothing else wants the port, or first when it is full
    assign      sb_full = (SBN > 0) && sb_cnt == SBN;
    reg  [7:0]  sb_age;                                         // clocks the head entry has waited
    assign      sb_pri  = sb_full || (SBAGE != 0 && sb_age >= SBAGE);
    wire        sb_go   = (SBN > 0) && !sb_empty && !ptw_drive && !ser_mem && !lsu_ld_go && !lsu_st_go && !bp_go && !v_mreq;
    wire        sb_fin  = sb_go && d_ready_m;
    wire        lsu_fin = (lsu_ld_go || lsu_st_go) && !ser_mem && d_ready_m && (!split || m_phase);
    wire [2*DW-1:0] rd_all = split ? {d_rdata, m_lo} : {{DW{1'b0}}, d_rdata};
    wire [2*DW-1:0] rsh_all = rd_all >> {off, 3'b000};
    wire [63:0] rsh = rsh_all[63:0];
    function [63:0] ldfmt(input [2:0] f, input [63:0] v);
        case (f)
            3'd0: ldfmt = {{56{v[7]}}, v[7:0]};
            3'd1: ldfmt = {{48{v[15]}}, v[15:0]};
            3'd2: ldfmt = {{32{v[31]}}, v[31:0]};
            3'd4: ldfmt = {56'd0, v[7:0]};
            3'd5: ldfmt = {48'd0, v[15:0]};
            3'd6: ldfmt = {32'd0, v[31:0]};
            default: ldfmt = v;
        endcase
    endfunction
    wire [63:0] ldv64 = ldfmt(l_f3, rsh);
    wire [XLEN-1:0] ld_val = ldv64[XLEN-1:0];

    // ---- early address generation (one entry per clock) and loads passing older stores
    reg [LN-1:0] lv, agu_rq, blk, ldc, bp_ok, bp_g;
    reg [QB-1:0] rel [0:LN-1];
    always @(*) begin
        for (i = 0; i < LN; i = i + 1) begin
            rel[i]    = i - lq_head;
            lv[i]     = ({1'b0, rel[i]} < lq_cnt);
            agu_rq[i] = lv[i] && !lq_av[i] && !(HASS && lq_exc[i]) && !lq_vec[i] && rdy[lq_ps1[i]];
            // an older entry blocks a younger load unless it is a store with a known RAM address, or a finished load
            blk[i]    = lv[i] && (lq_st[i] ? !(lq_av[i] && `FX_ISMEM(lq_addr[i]) &&
                                           !(({1'b0, lq_addr[i][LB-1:0]} + szb(lq_f3[i])) > WB))
                                        : !lq_done[i]);
            ldc[i]    = lv[i] && !lq_st[i] && !lq_done[i] && lq_av[i] && `FX_ISMEM(lq_addr[i]) &&
                        !(({1'b0, lq_addr[i][LB-1:0]} + szb(lq_f3[i])) > WB) && !sb_pri &&
                        !((SBN > 0) && sb_hitf(lq_addr[i], sb_vm, sb_aall));
        end
        for (i = 0; i < LN; i = i + 1) begin
`ifdef X_NOBP
            bp_ok[i] = 1'b0;
`else
            bp_ok[i] = ldc[i] && rel[i] != 0;
`endif
            for (j = 0; j < LN; j = j + 1)
                if (lv[j] && rel[j] < rel[i] && (blk[j] || (lq_st[j] && lq_addr[j][31:LB] == lq_addr[i][31:LB]))) bp_ok[i] = 1'b0;
        end
        for (i = 0; i < LN; i = i + 1) begin
            bp_g[i] = bp_ok[i];
            for (j = 0; j < LN; j = j + 1) if (bp_ok[j] && rel[j] < rel[i]) bp_g[i] = 1'b0;
        end
    end
    // F4: oldest address first: rotate so the LSQ head is bit 0, find the first request, rotate back
    wire [2*LN-1:0] agu_rr = {agu_rq, agu_rq} >> lq_head;
    wire [LN-1:0] agu_r  = agu_rr[LN-1:0];
    wire [LN-1:0] agu_r1 = agu_r & (~agu_r + 1'b1);
    wire [2*LN-1:0] agu_bk = {agu_r1, agu_r1} << lq_head;
    wire [LN-1:0] agu1 = WIN ? agu_bk[2*LN-1:LN] : agu_rq & (~agu_rq + 1'b1);   // F3: lowest slot first
    wire [QB-1:0] agu_i = encL(agu1);
    wire [XLEN-1:0] agu_sum = `OOO_RD(lq_ps1[agu_i]) + lq_imm[agu_i];
    wire        agu_v = |agu_rq;
    // translation + permission at address generation; a fault is recorded in the ROB and taken at commit
    wire [63:0] ava = agu_sum;
    wire        ast = lq_st[agu_i];
    wire [3:0]  asz = szb(lq_f3[agu_i]);
    wire [62:0] dlg = tlb_look(ava, dt_all);
    wire        a_cross = vm_d && ({1'b0, ava[11:0]} + asz > 13'd4096);
    wire        a_fl  = vm_d && dfl_v && dfl_va == ava;
    wire        a_pf  = vm_d && !a_cross && (!canon(ava) || (dlg[62] && !`OPERM(dlg[61:56], ast ? 2'd1 : 2'd0, dpriv)) || (a_fl && dfl_pf));
    wire        a_af  = vm_d && !a_cross && !a_pf && ((a_fl && !dfl_pf) || (dlg[62] && dlg[55:32] != 24'd0));
    wire        a_miss = HASS && agu_v && vm_d && !a_cross && canon(ava) && !dlg[62] && !a_fl;
    wire [31:0] apa   = vm_d ? dlg[31:0] : ava[31:0];
    wire        a_pmp = HASS && !a_cross && !a_pf && !a_af && !`OPMP(apa, apa + asz - 32'd1, ast ? 2'd1 : 2'd0, dpriv);
    wire        a_exc = HASS && (a_cross || a_pf || a_af || a_pmp);
    wire [3:0]  a_cause = a_cross ? (ast ? 4'd6 : 4'd4) : a_pf ? (ast ? 4'd15 : 4'd13) : (ast ? 4'd7 : 4'd5);
    wire [QB-1:0] bp_i  = encL(bp_g);
    wire        bp_v  = |bp_g;
    wire        head_busy = lsu_ld_go || lsu_st_go || ser_mem || v_mreq;
    wire        bp_go  = bp_v && !head_busy;
    wire        bp_fin = bp_go && d_ready_m;
    wire [31:0] bp_a   = lq_addr[bp_i];
    wire [DW-1:0] bsh_w = d_rdata >> {bp_a[LB-1:0], 3'b000};
    wire [63:0] bsh    = bsh_w;
    wire [63:0] bpv64  = ldfmt(lq_f3[bp_i], bsh);
    wire [XLEN-1:0] bp_val = bpv64[XLEN-1:0];
    wire        head_done_ld = lq_v && !l_st && lq_done[lq_head];

    // =====================================================================
    //  CSRs + serial unit
    // =====================================================================
    reg  [63:0] c_cycle, c_instret, c_br, c_miss, c_irq;
    wire [63:0] c_smem = 64'd0, c_sex = 64'd0, c_sld = 64'd0;   // stall counters (n/a out of order)
    reg         st_mie, st_mpie, ie_msie, ie_mtie, ie_meie;
    reg         st_sie, st_spie, st_spp, st_tvm, st_tw, st_tsr;
    reg         ie_ssie, ie_stie, ie_seie, ip_ssip, ip_stip, ip_seip;
    reg  [15:0] medeleg;
    reg  [11:0] mideleg;
    reg  [31:0] mcounteren, scounteren;
    reg  [XLEN-1:0] mtvec, mepc, mcause, mtval, mscratch, stvec, sepc, scause, stval, sscratch;
    // interrupts: machine-level unless delegated; delegated ones go to S and never interrupt M mode
    wire [11:0] mip_v = {irq_ext, 1'b0, HASS & ip_seip, 1'b0, irq_timer, 1'b0, HASS & ip_stip, 1'b0, irq_soft, 1'b0, HASS & ip_ssip, 1'b0};
    wire [11:0] mie_v = {ie_meie, 1'b0, HASS & ie_seie, 1'b0, ie_mtie, 1'b0, HASS & ie_stie, 1'b0, ie_msie, 1'b0, HASS & ie_ssie, 1'b0};
    wire [11:0] SIRQ  = 12'h222;
    wire [11:0] pend  = mip_v & mie_v;
    wire        m_en  = (priv != 2'd3) || st_mie;
    wire        s_en  = HASS && ((priv == 2'd0) || (priv == 2'd1 && st_sie));
    wire [11:0] m_pend = pend & ~mideleg & {12{m_en}};
    wire [11:0] s_pend = pend &  mideleg & {12{s_en}};
    wire [11:0] t_pend = (m_pend != 0) ? m_pend : s_pend;
    wire        irq_to_s = (m_pend == 0);
    assign irq_pend = (t_pend != 0);
    wire [3:0] irq_code = t_pend[11] ? 4'd11 : t_pend[3] ? 4'd3 : t_pend[7] ? 4'd7 : t_pend[9] ? 4'd9 : t_pend[1] ? 4'd1 : 4'd5;
    wire [63:0] mtvec64 = mtvec, stvec64 = stvec;
    wire [PW-1:0] tvec_base = {mtvec64[PW-1:2], 2'b00}, stvec_b = {stvec64[PW-1:2], 2'b00};
    wire [PW-1:0] tvec_irq = irq_to_s ? (stvec[0] ? stvec_b + {irq_code, 2'b00} : stvec_b)
                                      : (mtvec[0] ? tvec_base + {irq_code, 2'b00} : tvec_base);

    // serial op = queue head A when serA, machine empty, nothing else in flight
    wire        ser_take;                                  // serial op completes this cycle
    wire        fp_hold;                                   // an FP op is part-way: finish it before an interrupt
    // WFI waits at the head of an empty machine until an interrupt is pending in mip & mie (whether or not interrupts
    // are globally enabled); it then completes first, so an interrupt is taken after it (mepc = the next instruction)
    wire        wfi_head;
    wire        ser_cand = (q_cnt != 0) && serA && machine_empty && !serial_busy && (!irq_pend || fp_hold || wfi_head);
    wire [XLEN-1:0] s_rs1 = prf[rat[rs1A]];
    wire [XLEN-1:0] s_rs2 = prf[rat[rs2A]];
    wire [11:0] csr_a = insA[31:20];
    reg  [XLEN-1:0] csr_old;
    reg         csr_known;
    localparam [63:0] MISA = HASF ? (HASS ? 64'h8000_0000_0014_112D : 64'h8000_0000_0000_112D) :
                             HASS ? 64'h8000_0000_0014_1105 : RV64 ? 64'h8000_0000_0000_1105 : 64'h4000_1105;
    // ---- F/D state + serial FP execution (same fx_fpu as the in-order cores)
    reg  [63:0] frf [0:31];
    integer fi;
    initial for (fi = 0; fi < 32; fi = fi + 1) frf[fi] = 64'd0;
    reg  [1:0]  fs; reg [2:0] frm; reg [4:0] fflags;
    wire [1:0]  fsv = HASF ? fs : 2'd0;
    wire [1:0]  mppv  = HASS ? st_mpp : 2'b11;
    reg  [1:0]  vs;
    wire [1:0]  vsv = HASV ? vs : 2'd0;
    wire [63:0] mst64 = HASS ? {(fsv == 2'd3) || (vsv == 2'd3), 27'd0, 2'b10, 2'b10, 9'd0, st_tsr, st_tw, st_tvm, st_mxr, st_sum, st_mprv,
                                2'b00, fsv, mppv, vsv, st_spp, st_mpie, 1'b0, st_spie, 1'b0, st_mie, 1'b0, st_sie, 1'b0}
                             : {(fsv == 2'd3), {(63 - 15){1'b0}}, fsv, 2'b11, 3'd0, st_mpie, 3'd0, st_mie, 3'd0};
    wire [63:0] SSTATUS_MASK = 64'h8000_0003_000C_6722;
    wire [63:0] medeleg64 = medeleg, mideleg64 = mideleg, mip64 = mip_v, mie64 = mie_v;
    wire [63:0] sip64 = mip_v & mideleg & SIRQ, sie64 = mie_v & mideleg & SIRQ;
    wire [63:0] mst_v = RV64 ? mst64 : {mst64[63], 16'd0, mst64[14:0]};
    wire [2:0]  rm_eff = (f3A == 3'd7) ? frm : f3A;
    wire        fp_illS = HASF && (fpA || fpldA || fpstA) && (fs == 2'd0 || (frmuA && rm_eff > 3'd4));
    assign fpcA = HASF && (fpA || fpldA || fpstA) && !illA && !fp_illS;
    assign fcompA = fpcA && fpA;
    wire [4:0] f5A = insA[31:27];
    wire       opfA = (insA[6:0] == 7'b1010011);
    wire       uf1A = fcompA && !(opfA && (f5A == 5'b11010 || f5A == 5'b11110));                   // reads f[rs1]
    wire       uf2A = fcompA && (!opfA || f5A <= 5'b00101 || f5A == 5'b10100);                     // reads f[rs2]
    wire       uf3A = fcompA && !opfA;                                                               // FMA: f[rs3]
    wire       fwrA = (fcompA && !wbA) || (fpcA && fpldA);                                           // writes f[rd]
    // commit of an f-register write this cycle (only commit slot A takes FP)
    wire       cmA_w, cmF;
    wire [RB-1:0] cA_w;
    wire       t1vA = uf1A && fr_v[rs1A] && !(cmF && fr_rob[rs1A] == cA_w);
    wire       t2vA = uf2A && fr_v[rs2A] && !(cmF && fr_rob[rs2A] == cA_w);
    wire       t3vA = uf3A && fr_v[insA[31:27]] && !(cmF && fr_rob[insA[31:27]] == cA_w);
    // ---- FP queue head: issue in order when sources are ready
    wire [2:0]  fh  = fq_head;
    wire [31:0] fhi = fq_ins[fh];
    wire        fh_ds = (fhi[6:0] == 7'b1010011) && (fhi[31:27] == 5'b00011 || fhi[31:27] == 5'b01011);
    wire        fh_rdy = (fq_cnt != 0) && (!fq_t1v[fh] || rb_done[fq_t1[fh]]) && (!fq_t2v[fh] || rb_done[fq_t2[fh]]) &&
                         (!fq_t3v[fh] || rb_done[fq_t3[fh]]) && (!fq_u1[fh] || rdy[fq_ps1[fh]]);
    wire        dv_busy;
    wire        fiss   = HASF && fh_rdy && !flush && (!fh_ds || !dv_busy);
    wire        fiss_p = fiss && !fh_ds, fiss_d = fiss && fh_ds;
    wire [63:0] fo1 = fq_t1v[fh] ? rb_fv[fq_t1[fh]] : frf[fhi[19:15]];
    wire [63:0] fo2 = fq_t2v[fh] ? rb_fv[fq_t2[fh]] : frf[fhi[24:20]];
    wire [63:0] fo3 = fq_t3v[fh] ? rb_fv[fq_t3[fh]] : frf[fhi[31:27]];
    wire [XLEN-1:0] fox = `OOO_RD(fq_ps1[fh]);
    wire [2:0]  frm_i = (fhi[14:12] == 3'd7) ? frm : fhi[14:12];
    // pipelined unit (add/sub/mul/FMA/convert/compare/move): one op per clock, result 4 clocks after issue
    wire [63:0] pp_res, fpd_res; wire [4:0] pp_fl, fpd_fl; wire fpd_busy, fpd_done;
    reg         p1_v, p1_wb, d1_v, d1_wb, d2_v, d2_wb;
    reg  [RB-1:0] p1_rob, d1_rob, d2_rob;
    reg  [4:0]  d1_fl, d2_fl;
    reg  [PB-1:0] p1_pd, d1_pd, d2_pd;
    reg  [63:0] d1_res, d2_res;
    // divide / square root: one at a time, overlaps with everything else
    reg  [RB-1:0] dv_rob;
    wire        dv_wr = fpd_done && !flush;
    assign      dv_busy = fpd_busy || fpd_done;
    generate if (HASF) begin : g_fpu
        fx_fpu #(.XLEN(XLEN)) u_fpp (.clk(clk), .rst(rst), .start(fiss_p), .ack(1'b0), .kill(1'b0), .ins(fhi), .rm(frm_i),
            .fa(fo1), .fb(fo2), .fc(fo3), .xa(fox), .busy(), .done(), .res(pp_res), .flags(pp_fl));
        fx_fpu #(.XLEN(XLEN)) u_fpd (.clk(clk), .rst(rst), .start(fiss_d), .ack(dv_wr), .kill(flush), .ins(fhi), .rm(frm_i),
            .fa(fo1), .fb(fo2), .fc(fo3), .xa(fox), .busy(fpd_busy), .done(fpd_done), .res(fpd_res), .flags(fpd_fl));
    end else begin : g_nofpu
        assign pp_res = 64'd0; assign pp_fl = 5'd0; assign fpd_res = 64'd0; assign fpd_fl = 5'd0;
        assign fpd_busy = 1'b0; assign fpd_done = 1'b0;
    end endgenerate
    assign l_sdf = frf[lq_fr[lq_head]];
    function [63:0] fbox(input [2:0] f, input [63:0] v); fbox = (f == 3'd2) ? {32'hFFFF_FFFF, v[31:0]} : v; endfunction
    assign      fp_hold = 1'b0;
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
            12'hB08, 12'hC08: csr_old = c_irq[31:0];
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
            12'h10A: begin csr_old = {XLEN{1'b0}}; csr_known = HASS; end
            12'h302: begin csr_old = medeleg64[XLEN-1:0]; csr_known = HASS; end
            12'h303: begin csr_old = mideleg64[XLEN-1:0]; csr_known = HASS; end
            12'h306: begin csr_old = {{(XLEN-32){1'b0}}, mcounteren}; csr_known = HASS; end
            12'h3A0: begin csr_old = pmpc_all; csr_known = HASS; end
            12'h008, 12'h009, 12'h00A, 12'h00F, 12'hC20, 12'hC21, 12'hC22: begin csr_old = v_csr_rd[XLEN-1:0]; csr_known = HASV; end
            12'h3B0, 12'h3B1, 12'h3B2, 12'h3B3, 12'h3B4, 12'h3B5, 12'h3B6, 12'h3B7:
                     begin csr_old = {10'd0, pmpaddr[csr_a[2:0]]}; csr_known = HASS; end
            default: begin
                csr_old = {XLEN{1'b0}};
                csr_known = !HASS || csr_a == 12'hF11 || csr_a == 12'hF12 || csr_a == 12'hF13 || csr_a == 12'hF15 ||
                            csr_a == 12'h30A || csr_a == 12'h320 || (csr_a >= 12'h323 && csr_a <= 12'h33F) ||
                            (csr_a >= 12'h3A0 && csr_a <= 12'h3EF) || (csr_a >= 12'h7A0 && csr_a <= 12'h7A3) ||
                            (csr_a >= 12'hB03 && csr_a <= 12'hB1F) || (csr_a >= 12'hC03 && csr_a <= 12'hC1F);
            end
        endcase
    end
    wire [XLEN-1:0] csr_src = f3A[2] ? {{(XLEN-5){1'b0}}, insA[19:15]} : s_rs1;
    wire        csr_we  = (f3A[1:0] == 2'd1) || (insA[19:15] != 5'd0);
    wire [XLEN-1:0] csr_new = (f3A[1:0] == 2'd1) ? csr_src : (f3A[1:0] == 2'd2) ? (csr_old | csr_src) : (csr_old & ~csr_src);
    wire        cnt_csr = (csr_a[11:8] == 4'hC) && (csr_a[7:5] == 3'd0);
    wire        cnt_deny = HASS && cnt_csr && ((priv == 2'd1 && !mcounteren[csr_a[4:0]]) ||
                           (priv == 2'd0 && !(mcounteren[csr_a[4:0]] && scounteren[csr_a[4:0]])));
    wire        csr_ill = csrA && ((csr_we && (csr_a[11:10] == 2'b11)) ||
                          (HASF && fs == 2'd0 && (csr_a == 12'h001 || csr_a == 12'h002 || csr_a == 12'h003)) ||
                          (HASV && vs == 2'd0 && v_csr_is) ||
                          (HASS && (!csr_known || priv < csr_a[9:8] || cnt_deny || (csr_a == 12'h180 && priv == 2'd1 && st_tvm))));
    wire        priv_ill = HASS && ((mretA && priv != 2'd3) || (sretA && (priv == 2'd0 || (priv == 2'd1 && st_tsr))) ||
                           (sfenceA && (priv == 2'd0 || (priv == 2'd1 && st_tvm))) || (wfiA && priv != 2'd3 && st_tw));
    assign      wfi_head = (q_cnt != 0) && serA && wfiA && !illA && !xfA && !priv_ill;
    // atomics are translated in the serial unit (natural alignment required)
    wire [63:0] sva   = s_rs1;
    wire        s_amo = HASS && amoA && !illA && !xfA;
    wire        s_lr  = (insA[31:27] == 5'b00010);
    wire [31:0] ssz   = f3A[0] ? 32'd8 : 32'd4;
    wire        s_mis = s_amo && (f3A[0] ? sva[2:0] != 3'd0 : sva[1:0] != 2'd0);
    wire [62:0] dls   = tlb_look(sva, dt_all);
    wire        s_fl  = vm_d && dfl_v && dfl_va == sva;
    wire        s_pf  = s_amo && !s_mis && vm_d && (!canon(sva) || (dls[62] && !`OPERM(dls[61:56], s_lr ? 2'd0 : 2'd1, dpriv)) || (s_fl && dfl_pf));
    wire        s_af  = s_amo && !s_mis && !s_pf && vm_d && ((s_fl && !dfl_pf) || (dls[62] && dls[55:32] != 24'd0));
    wire        s_miss = s_amo && !s_mis && vm_d && canon(sva) && !dls[62] && !s_fl;
    wire [31:0] spa   = vm_d ? dls[31:0] : sva[31:0];
    wire        s_pmp = s_amo && !s_mis && !s_pf && !s_af && !(`OPMP(spa, spa + ssz - 32'd1, s_lr ? 2'd0 : 2'd1, dpriv) &&
                                                             (s_lr || `OPMP(spa, spa + ssz - 32'd1, 2'd0, dpriv)));
    wire        s_mexc = s_mis || s_pf || s_af || s_pmp;
    wire        s_xill = !xfA && (illA || csr_ill || fp_illS || priv_ill);
    wire        s_exc   = xfA || s_xill || ecallA || ebreakA || s_mexc;
    wire [3:0]  s_code  = xfA ? (qr_xpf[hA] ? 4'd12 : 4'd1) : s_xill ? 4'd2 : ebreakA ? 4'd3 :
                          ecallA ? (HASS ? {2'b10, priv} : 4'd11) :
                          s_mis ? (s_lr ? 4'd4 : 4'd6) : s_pf ? (s_lr ? 4'd13 : 4'd15) : (s_lr ? 4'd5 : 4'd7);
    wire [63:0] spc64   = qr_pc[hA];
    wire [63:0] sxtv64  = spc64 + (qr_xhi[hA] ? 64'd2 : 64'd0);
    wire [XLEN-1:0] s_tval = xfA ? sxtv64[XLEN-1:0] : s_xill ? (qr_cmp[hA] ? {XLEN{1'b0}} : {{(XLEN-32){1'b0}}, insA}) :
                             s_mexc ? s_rs1 : {XLEN{1'b0}};
    wire        s_to_s  = HASS && priv != 2'd3 && medeleg[s_code];
    wire        csr_flush = HASS && csrA && csr_we && (csr_a == 12'h180);
    wire [PW-1:0] s_pc  = qr_pc[hA];
    wire [PW-1:0] s_seq = s_pc + (qr_cmp[hA] ? 32'd2 : 32'd4);
    // AMO needs the memory port: first cycle issues it (ser_mem), completes on d_ready
    wire        amo_go  = ser_cand && amoA && !illA && !xfA && !s_mexc && !s_miss;
    assign ser_take = ser_cand && (!amoA || illA || xfA || s_mexc || (ser_mem && d_ready_m)) && !(wfi_head && pend == 12'd0);
    assign wfi_o    = ser_cand && wfi_head && pend == 12'd0;
    wire        ser_wb  = ser_take && !s_exc && (csrA || amoA) && rdA != 0;
    wire [63:0] ser_rd64 = d_rdata;
    wire [31:0] ser_rw   = ser_hi ? ser_rd64[63:32] : ser_rd64[31:0];
    wire [63:0] ser_rv   = ser_d ? ser_rd64 : {{32{ser_rw[31]}}, ser_rw};
    wire [XLEN-1:0] ser_val = amoA ? ser_rv[XLEN-1:0] : csr_old;
    wire        ser_redir = ser_take && (s_exc || mretA || fenceiA || (HASS && (sretA || sfenceA || csr_flush)));
    wire [63:0] mepc64 = mepc, sepc64 = sepc;
    wire [PW-1:0] ser_pc  = s_exc ? (s_to_s ? stvec_b : tvec_base) : mretA ? mepc64[PW-1:0] :
                            (HASS && sretA) ? sepc64[PW-1:0] : s_seq;
    assign      tlb_flush = ser_take && !s_exc && (sfenceA || csr_flush);
    always @(*) begin ser_mem = amo_go; ser_addr = HASS ? spa : s_rs1[31:0]; ser_wd = s_rs2; ser_f5 = insA[31:27]; end
    // interrupts: taken when the machine is empty (between instructions)
    wire        take_irq = irq_pend && machine_empty && !serial_busy && !fp_hold && !wfi_head;
    wire [PW-1:0] irq_epc  = (q_cnt != 0) ? qr_pc[hA] : pc_f;

    // =====================================================================
    //  COMMIT
    // =====================================================================
    wire [RB-1:0] cA = rob_head, cB = rob_head + 1'b1;
    wire cmA = rob_cnt != 0 && rb_done[cA] && (!rb_st[cA] || lsu_fin || sb_canA) && !(HASS && rb_exc[cA]);
    wire xcA = HASS && rob_cnt != 0 && rb_done[cA] && rb_exc[cA];           // precise memory exception
    wire xc_to_s = HASS && priv != 2'd3 && medeleg[rb_ecause[cA]];
    wire misA = cmA && rb_cf[cA] && rb_mis[cA];
    wire cmB = cmA && !misA && (!rb_st[cA] || sb_canA) && rob_cnt >= 2 && rb_done[cB] && (!rb_st[cB] || (sb_canL && l_rob == cB)) && !(HASF && rb_fp[cB]) && !(HASS && rb_exc[cB]);
    assign cmA_w = cmA; assign cA_w = cA; assign cmF = HASF && cmA && rb_fwr[cA];
    wire misB = cmB && rb_cf[cB] && rb_mis[cB];
    wire [RB-1:0] cC = rob_head + 2'd2;
    wire cmC = cmB && !misB && rob_cnt >= 3 && rb_done[cC] && (!rb_st[cC] || (sb_canL && l_rob == cC)) && !(HASF && rb_fp[cC]) && !(HASS && rb_exc[cC]);
    wire misC = cmC && rb_cf[cC] && rb_mis[cC];
    wire mis_flush = misA || misB || misC || misD;
    wire [RB-1:0] cD = rob_head + 2'd3;
    wire cmD = WIDE && cmC && !misC && rob_cnt >= 4 && rb_done[cD] && (!rb_st[cD] || (sb_canL && l_rob == cD)) && !(HASF && rb_fp[cD]) && !(HASS && rb_exc[cD]);
    assign sb_push = sb_canA || (sb_canL && ((l_rob == cB && cmB) || (l_rob == cC && cmC) || (l_rob == cD && cmD)));
    wire misD = cmD && rb_cf[cD] && rb_mis[cD];
    wire [PW-1:0] mis_pc = misA ? rb_next[cA] : misB ? rb_next[cB] : misC ? rb_next[cC] : rb_next[cD];
    assign fe_flush = ser_redir || take_irq || xcA;
    assign flush    = mis_flush || fe_flush;
    assign flush_pc = take_irq ? tvec_irq : ser_redir ? ser_pc : xcA ? (xc_to_s ? stvec_b : tvec_base) : mis_pc;
    // committed history / return stack after this cycle's commits
    reg [GB-1:0] ghr_c_next; reg [2:0] ras_top_c_next;
    always @(*) begin
        ghr_c_next = ghr_c; ras_top_c_next = ras_top_c;
        if (cmA) begin
            if (rb_br[cA]) ghr_c_next = hpush(ghr_c_next, rb_tk[cA]);
            ras_top_c_next = (rb_pop[cA] && rb_call[cA]) ? ras_top_c_next : rb_pop[cA] ? ras_top_c_next - 3'd1 :
                             rb_call[cA] ? ras_top_c_next + 3'd1 : ras_top_c_next;
        end
        if (cmB) begin
            if (rb_br[cB]) ghr_c_next = hpush(ghr_c_next, rb_tk[cB]);
            ras_top_c_next = (rb_pop[cB] && rb_call[cB]) ? ras_top_c_next : rb_pop[cB] ? ras_top_c_next - 3'd1 :
                             rb_call[cB] ? ras_top_c_next + 3'd1 : ras_top_c_next;
        end
        if (cmC) begin
            if (rb_br[cC]) ghr_c_next = hpush(ghr_c_next, rb_tk[cC]);
            ras_top_c_next = (rb_pop[cC] && rb_call[cC]) ? ras_top_c_next : rb_pop[cC] ? ras_top_c_next - 3'd1 :
                             rb_call[cC] ? ras_top_c_next + 3'd1 : ras_top_c_next;
        end
        if (cmD) begin
            if (rb_br[cD]) ghr_c_next = hpush(ghr_c_next, rb_tk[cD]);
            ras_top_c_next = (rb_pop[cD] && rb_call[cD]) ? ras_top_c_next : rb_pop[cD] ? ras_top_c_next - 3'd1 :
                             rb_call[cD] ? ras_top_c_next + 3'd1 : ras_top_c_next;
        end
    end
    // committed RAT after this cycle (used to rebuild state on flush)
    reg [PB-1:0] crat_n [0:31];
    reg [NPR-1:0] live_n;
    always @(*) begin
        for (i = 0; i < 32; i = i + 1) crat_n[i] = crat[i];
        if (cmA && rb_wb[cA]) crat_n[rb_rd[cA]] = rb_pd[cA];
        if (cmB && rb_wb[cB]) crat_n[rb_rd[cB]] = rb_pd[cB];
        if (cmC && rb_wb[cC]) crat_n[rb_rd[cC]] = rb_pd[cC];
        if (cmD && rb_wb[cD]) crat_n[rb_rd[cD]] = rb_pd[cD];
        if (ser_wb) crat_n[rdA] = fa;
        live_n = 1;
        for (i = 1; i < 32; i = i + 1) live_n = live_n | ({{(NPR-1){1'b0}}, 1'b1} << crat_n[i]);
    end

    function [1:0] ctr_upd(input v, input [1:0] c, input tk);
        ctr_upd = !v ? (tk ? 2'b10 : 2'b01) : tk ? (c == 2'b11 ? c : c + 2'd1) : (c == 2'b00 ? c : c - 2'd1);
    endfunction
    wire       trA = cmA && rb_br[cA], trB = cmB && rb_br[cB];
    wire       clashAB = trA && rb_bidx[cA] == rb_bidx[cB];
    wire [1:0] ctrA = ctr_upd(bvalid[rb_bidx[cA]], bht[rb_bidx[cA]], rb_tk[cA]);
    wire [1:0] ctrB = ctr_upd(clashAB | bvalid[rb_bidx[cB]], clashAB ? ctrA : bht[rb_bidx[cB]], rb_tk[cB]);
    wire       trC = cmC && rb_br[cC];
    wire       clBC = trB && rb_bidx[cB] == rb_bidx[cC], clAC = trA && rb_bidx[cA] == rb_bidx[cC];
    wire [1:0] ctrC = ctr_upd(clBC | clAC | bvalid[rb_bidx[cC]], clBC ? ctrB : clAC ? ctrA : bht[rb_bidx[cC]], rb_tk[cC]);
    wire       trD = cmD && rb_br[cD];
    wire       clCD = trC && rb_bidx[cC] == rb_bidx[cD], clBD = trB && rb_bidx[cB] == rb_bidx[cD], clAD = trA && rb_bidx[cA] == rb_bidx[cD];
    wire [1:0] ctrD = ctr_upd(clCD | clBD | clAD | bvalid[rb_bidx[cD]], clCD ? ctrC : clBD ? ctrB : clAD ? ctrA : bht[rb_bidx[cD]], rb_tk[cD]);
    // =====================================================================
    //  STATE UPDATE
    // =====================================================================
    reg [3:0] t_s;
    always @(posedge clk) begin
        if (rst) begin
            for (i = 0; i < 32; i = i + 1) begin rat[i] <= i; crat[i] <= i; end
            free <= {{(NPR-32){1'b1}}, 32'h0}; rdy <= {NPR{1'b1}};
            rob_head <= 0; rob_tail <= 0; rob_cnt <= 0;
            lq_head <= 0; lq_tail <= 0; lq_cnt <= 0;
            for (i = 0; i < IN; i = i + 1) iq_v[i] <= 0;
            x_v[0] <= 0; x_v[1] <= 0; x_v[2] <= 0; x_v[3] <= 0; md_busy <= 0; serial_busy <= 0; m_phase <= 0; er_v <= 0;
            fq_head <= 0; fq_tail <= 0; fq_cnt <= 0; p1_v <= 0; d1_v <= 0; d2_v <= 0;
            for (i = 0; i < 32; i = i + 1) fr_v[i] <= 0;
            ghr_c <= 0; ras_top_c <= 0; bvalid <= 0;
            c_cycle <= 0; c_instret <= 0; c_br <= 0; c_miss <= 0; c_irq <= 0;
            for (i = 0; i < 32; i = i + 1) prf[i] <= 0;
        end else begin
            c_cycle <= c_cycle + 1;
            // ------------------------------------------------ execute: ALU pipes write back
            if (x_v[0] && x_wb[0]) prf[x_pd[0]] <= xres0;
            if (x_v[1] && x_wb[1]) prf[x_pd[1]] <= xres1;
            if (x_v[2] && x_wb[2]) prf[x_pd[2]] <= xres2;
            if (x_v[3] && x_wb[3]) prf[x_pd[3]] <= xres3;
            if (x_v[0]) begin rb_done[x_rob[0]] <= 1; rb_mis[x_rob[0]] <= (xnext0 != x_pred[0]); rb_next[x_rob[0]] <= xnext0; rb_tk[x_rob[0]] <= xtake0; end
            if (x_v[1]) begin rb_done[x_rob[1]] <= 1; rb_mis[x_rob[1]] <= (xnext1 != x_pred[1]); rb_next[x_rob[1]] <= xnext1; rb_tk[x_rob[1]] <= xtake1; end
            if (x_v[2]) begin rb_done[x_rob[2]] <= 1; rb_mis[x_rob[2]] <= (xnext2 != x_pred[2]); rb_next[x_rob[2]] <= xnext2; rb_tk[x_rob[2]] <= xtake2; end
            if (x_v[3]) begin rb_done[x_rob[3]] <= 1; rb_mis[x_rob[3]] <= (xnext3 != x_pred[3]); rb_next[x_rob[3]] <= xnext3; rb_tk[x_rob[3]] <= xtake3; end
            // ------------------------------------------------ mul/div
            if (md_busy) begin
                if (!md_isdiv) begin
                    if (!md_ph) begin mprod_r <= mp_w; md_ph <= 1; end
                    else begin md_busy <= 0; if (md_wbf) begin prf[md_pd] <= md_res; rdy[md_pd] <= 1; end rb_done[md_rob] <= 1; end
                end else if (md_cnt == XLEN / 2) begin
                    md_busy <= 0; if (md_wbf) begin prf[md_pd] <= md_res; rdy[md_pd] <= 1; end rb_done[md_rob] <= 1;
                end else begin : dstep
                    reg [XLEN:0] r_sh, rr; reg [XLEN-1:0] qq; integer t;
                    rr = md_r; qq = md_q;
                    for (t = 0; t < 2; t = t + 1) begin
                        r_sh = {rr[XLEN-1:0], qq[XLEN-1]};
                        if (r_sh >= {1'b0, md_b}) begin rr = r_sh - {1'b0, md_b}; qq = {qq[XLEN-2:0], 1'b1}; end
                        else begin rr = r_sh; qq = {qq[XLEN-2:0], 1'b0}; end
                    end
                    md_r <= rr; md_q <= qq; md_cnt <= md_cnt + 1;
                end
            end
            // ------------------------------------------------ LSU
            if ((lsu_ld_go || lsu_st_go) && !ser_mem && split && d_ready_m) begin
                if (!m_phase) begin m_phase <= 1; m_lo <= d_rdata; end else m_phase <= 0;
            end
            if (agu_v && !a_miss) begin
                if (a_exc) begin
                    lq_exc[agu_i] <= 1; rb_exc[lq_rob[agu_i]] <= 1; rb_ecause[lq_rob[agu_i]] <= a_cause;
                    rb_tval[lq_rob[agu_i]] <= agu_sum; rb_done[lq_rob[agu_i]] <= 1;
                end else begin lq_addr[agu_i] <= HASS ? apa : agu_sum[31:0]; lq_av[agu_i] <= 1; end
            end
            if (bp_fin) begin
                if (lq_wb[bp_i]) begin prf[lq_pd[bp_i]] <= bp_val; rdy[lq_pd[bp_i]] <= 1; end
                if (HASF && lq_fp[bp_i]) begin rb_fv[lq_rob[bp_i]] <= fbox(lq_f3[bp_i], bsh); rb_ff[lq_rob[bp_i]] <= 5'd0; end
                rb_done[lq_rob[bp_i]] <= 1; lq_done[bp_i] <= 1;
            end
            if (head_done_ld) lq_head <= lq_head + 1;
            if (sb_push) lq_head <= lq_head + 1;
            if (v_lqpop) lq_head <= lq_head + 1;
            if (lsu_fin) begin
                if (!l_st) begin
                    if (lq_wb[lq_head]) begin prf[lq_pd[lq_head]] <= ld_val; rdy[lq_pd[lq_head]] <= 1; end
                    if (HASF && lq_fp[lq_head]) begin rb_fv[l_rob] <= fbox(l_f3, rsh); rb_ff[l_rob] <= 5'd0; end
                    rb_done[l_rob] <= 1;
                end
                lq_head <= lq_head + 1;
            end
            // vector instruction finished at the ROB head
            if (v_done) begin
                rb_done[cA_v] <= 1'b1;
                if (v_exc) begin rb_exc[cA_v] <= 1'b1; rb_ecause[cA_v] <= v_ecause; rb_tval[cA_v] <= v_tval[XLEN-1:0]; end
                if (v_xwr && rb_wb[cA_v]) begin prf[rb_pd[cA_v]] <= v_xval[XLEN-1:0]; rdy[rb_pd[cA_v]] <= 1'b1; end
            end
            // stores become "done" (committable) once address+data are ready
            if (lq_v && l_st && !lq_vec[lq_head] && l_ready && !rb_done[l_rob]) rb_done[l_rob] <= 1;
            // F4 step 3: a store anywhere in the queue is committable once its address is known and its data ready
            if (WIDE) for (i = 0; i < LN; i = i + 1)
                if (lv[i] && lq_st[i] && lq_av[i] && !lq_exc[i] && (!lq_u2[i] || rdy[lq_ps2[i]])) rb_done[lq_rob[i]] <= 1;

            // ------------------------------------------------ issue to ALU pipes
            x_v[0] <= s0_ok; x_v[1] <= s1_ok; x_v[2] <= s2_ok; x_v[3] <= s3_ok;
            if (s0_ok) begin
                iq_v[s0] <= 0; x_pd[0] <= iq_pd[s0]; x_wb[0] <= iq_wb[s0]; x_rob[0] <= iq_rob[s0];
                x_a[0] <= `OOO_RD(iq_ps1[s0]); x_b[0] <= `OOO_RD(iq_ps2[s0]);
                x_pc[0] <= iq_pc[s0]; x_imm[0] <= iq_imm[s0]; x_pred[0] <= iq_pred[s0]; x_f3[0] <= iq_f3[s0];
                x_b30[0] <= iq_b30[s0]; x_imms[0] <= iq_imms[s0]; x_br[0] <= iq_br[s0]; x_jal[0] <= iq_jal[s0];
                x_jalr[0] <= iq_jalr[s0]; x_lui[0] <= iq_lui[s0]; x_auipc[0] <= iq_auipc[s0]; x_cmp[0] <= iq_cmp[s0];
                x_ghr[0] <= iq_ghr[s0]; x_ras[0] <= iq_ras[s0]; x_w[0] <= iq_w[s0];
                if (iq_wb[s0]) rdy[iq_pd[s0]] <= 1;                  // wake up dependents next cycle
            end
            if (s1_ok) begin
                iq_v[s1] <= 0; x_pd[1] <= iq_pd[s1]; x_wb[1] <= iq_wb[s1]; x_rob[1] <= iq_rob[s1];
                x_a[1] <= `OOO_RD(iq_ps1[s1]); x_b[1] <= `OOO_RD(iq_ps2[s1]);
                x_pc[1] <= iq_pc[s1]; x_imm[1] <= iq_imm[s1]; x_pred[1] <= iq_pred[s1]; x_f3[1] <= iq_f3[s1];
                x_b30[1] <= iq_b30[s1]; x_imms[1] <= iq_imms[s1]; x_br[1] <= iq_br[s1]; x_jal[1] <= iq_jal[s1];
                x_jalr[1] <= iq_jalr[s1]; x_lui[1] <= iq_lui[s1]; x_auipc[1] <= iq_auipc[s1]; x_cmp[1] <= iq_cmp[s1];
                x_ghr[1] <= iq_ghr[s1]; x_ras[1] <= iq_ras[s1]; x_w[1] <= iq_w[s1];
                if (iq_wb[s1]) rdy[iq_pd[s1]] <= 1;
            end
            if (s2_ok) begin
                iq_v[s2] <= 0; x_pd[2] <= iq_pd[s2]; x_wb[2] <= iq_wb[s2]; x_rob[2] <= iq_rob[s2];
                x_a[2] <= `OOO_RD(iq_ps1[s2]); x_b[2] <= `OOO_RD(iq_ps2[s2]);
                x_pc[2] <= iq_pc[s2]; x_imm[2] <= iq_imm[s2]; x_pred[2] <= iq_pred[s2]; x_f3[2] <= iq_f3[s2];
                x_b30[2] <= iq_b30[s2]; x_imms[2] <= iq_imms[s2]; x_br[2] <= iq_br[s2]; x_jal[2] <= iq_jal[s2];
                x_jalr[2] <= iq_jalr[s2]; x_lui[2] <= iq_lui[s2]; x_auipc[2] <= iq_auipc[s2]; x_cmp[2] <= iq_cmp[s2];
                x_ghr[2] <= iq_ghr[s2]; x_ras[2] <= iq_ras[s2]; x_w[2] <= iq_w[s2];
                if (iq_wb[s2]) rdy[iq_pd[s2]] <= 1;
            end
            if (s3_ok) begin
                iq_v[s3] <= 0; x_pd[3] <= iq_pd[s3]; x_wb[3] <= iq_wb[s3]; x_rob[3] <= iq_rob[s3];
                x_a[3] <= `OOO_RD(iq_ps1[s3]); x_b[3] <= `OOO_RD(iq_ps2[s3]);
                x_pc[3] <= iq_pc[s3]; x_imm[3] <= iq_imm[s3]; x_pred[3] <= iq_pred[s3]; x_f3[3] <= iq_f3[s3];
                x_b30[3] <= iq_b30[s3]; x_imms[3] <= iq_imms[s3]; x_br[3] <= iq_br[s3]; x_jal[3] <= iq_jal[s3];
                x_jalr[3] <= iq_jalr[s3]; x_lui[3] <= iq_lui[s3]; x_auipc[3] <= iq_auipc[s3]; x_cmp[3] <= iq_cmp[s3];
                x_ghr[3] <= iq_ghr[s3]; x_ras[3] <= iq_ras[s3]; x_w[3] <= iq_w[s3];
                if (iq_wb[s3]) rdy[iq_pd[s3]] <= 1;
            end
            if (sm_ok) begin : md_issue
                reg [XLEN-1:0] a, b, a0, b0; reg [63:0] ea, eb; reg an, bn, sgn_a, sgn_b; reg [2:0] f;
                f = iq_f3[sm]; a0 = `OOO_RD(iq_ps1[sm]); b0 = `OOO_RD(iq_ps2[sm]);
                // RV64 word ops: run full width on the low 32 bits extended per signedness, sign-extend the result
                ea = (f[2] && f[0]) ? {32'd0, a0[31:0]} : {{32{a0[31]}}, a0[31:0]};
                eb = (f[2] && f[0]) ? {32'd0, b0[31:0]} : {{32{b0[31]}}, b0[31:0]};
                a = iq_w[sm] ? ea[XLEN-1:0] : a0; b = iq_w[sm] ? eb[XLEN-1:0] : b0; md_w <= iq_w[sm];
                iq_v[sm] <= 0; md_busy <= 1; md_pd <= iq_pd[sm]; md_rob <= iq_rob[sm]; md_wbf <= iq_wb[sm];
                md_f3 <= f; md_isdiv <= f[2]; md_ph <= 0; md_cnt <= 0; md_aorig <= a;
                sgn_a = (f == 3'd1 || f == 3'd2); sgn_b = (f == 3'd1);
                ma_r <= {sgn_a & a[XLEN-1], a}; mb_r <= {sgn_b & b[XLEN-1], b}; md_hi <= (f[1:0] != 2'd0);
                an = !f[0] && a[XLEN-1]; bn = !f[0] && b[XLEN-1];
                md_div0 <= (b == 0); md_ovf <= !f[0] && a == {1'b1, {(XLEN-1){1'b0}}} && b == {XLEN{1'b1}};
                md_neg_q <= an ^ bn; md_neg_r <= an;
                md_q <= an ? -a : a; md_b <= bn ? -b : b; md_r <= 0;
            end

            // ------------------------------------------------ FP: issue, pipeline, write-back, commit bookkeeping
            if (HASF) begin
                if (fiss) fq_head <= fq_head + 3'd1;
                fq_cnt <= fq_cnt + (dispA && fcompA) - fiss;
                if (fiss_d) dv_rob <= fq_rob[fh];
                p1_v <= fiss_p; p1_rob <= fq_rob[fh]; p1_pd <= fq_pd[fh]; p1_wb <= fq_wb[fh];
                d1_v <= p1_v; d1_rob <= p1_rob; d1_pd <= p1_pd; d1_wb <= p1_wb; d1_res <= pp_res; d1_fl <= pp_fl;
                d2_v <= d1_v; d2_rob <= d1_rob; d2_pd <= d1_pd; d2_wb <= d1_wb; d2_res <= d1_res; d2_fl <= d1_fl;
                if (d2_v) begin
                    if (d2_wb) begin prf[d2_pd] <= d2_res[XLEN-1:0]; rdy[d2_pd] <= 1; end
                    rb_fv[d2_rob] <= d2_res; rb_ff[d2_rob] <= d2_fl; rb_done[d2_rob] <= 1;
                end
                if (dv_wr) begin rb_fv[dv_rob] <= fpd_res; rb_ff[dv_rob] <= fpd_fl; rb_done[dv_rob] <= 1; end
                if (cmF) begin
                    if (fr_v[rb_frd[cA]] && fr_rob[rb_frd[cA]] == cA) fr_v[rb_frd[cA]] <= 0;
                    for (i = 0; i < FQN; i = i + 1) begin
                        if (fq_t1v[i] && fq_t1[i] == cA) fq_t1v[i] <= 0;
                        if (fq_t2v[i] && fq_t2[i] == cA) fq_t2v[i] <= 0;
                        if (fq_t3v[i] && fq_t3[i] == cA) fq_t3v[i] <= 0;
                    end
                end
            end
            // ------------------------------------------------ dispatch / rename
            if (dispA) begin
                rb_fp[robA] <= fpcA && !fpstA; rb_fwr[robA] <= fwrA; rb_frd[robA] <= rdA; rb_ff[robA] <= 5'd0;
                if (fwrA) begin fr_v[rdA] <= 1; fr_rob[rdA] <= robA; end
                if (fcompA) begin
                    fq_ins[fq_tail] <= insA; fq_rob[fq_tail] <= robA; fq_ps1[fq_tail] <= ps1A; fq_u1[fq_tail] <= u1A;
                    fq_pd[fq_tail] <= pdA; fq_wb[fq_tail] <= needA;
                    fq_t1v[fq_tail] <= t1vA; fq_t1[fq_tail] <= fr_rob[rs1A];
                    fq_t2v[fq_tail] <= t2vA; fq_t2[fq_tail] <= fr_rob[rs2A];
                    fq_t3v[fq_tail] <= t3vA; fq_t3[fq_tail] <= fr_rob[insA[31:27]];
                    fq_tail <= fq_tail + 3'd1;
                end
                if (needA) begin rat[rdA] <= pdA; free[pdA] <= 0; rdy[pdA] <= 0; end
                rb_done[robA] <= 0; rb_exc[robA] <= 0; rb_wb[robA] <= needA; rb_rd[robA] <= rdA; rb_pd[robA] <= pdA; rb_pold[robA] <= poldA;
                rb_st[robA] <= stA; rb_cf[robA] <= cfA; rb_br[robA] <= brA; rb_mis[robA] <= 0; rb_pc[robA] <= qr_pc[hA];
                rb_bidx[robA] <= qr_bidx[hA];
                rb_vec[robA] <= vecA; rb_vins[robA] <= insA; rb_vps1[robA] <= ps1A; rb_vps2[robA] <= ps2A;
                rb_call[robA] <= (jalA || jalrA) && (rdA == 1 || rdA == 5); rb_jr[robA] <= jalrA;
                rb_pop[robA]  <= jalrA && (rs1A == 1 || rs1A == 5) && (!(rdA == 1 || rdA == 5) || rdA != rs1A);
                if (memA) begin
                    lq_st[lq_tail] <= stA; lq_wb[lq_tail] <= needA; lq_u2[lq_tail] <= stA;
                    lq_ps1[lq_tail] <= ps1A; lq_ps2[lq_tail] <= ps2A; lq_pd[lq_tail] <= pdA;
                    lq_rob[lq_tail] <= robA; lq_exc[lq_tail] <= 0; lq_done[lq_tail] <= 0; lq_av[lq_tail] <= 0; lq_imm[lq_tail] <= immvA; lq_f3[lq_tail] <= f3A;
                    lq_fp[lq_tail] <= fpcA && fpldA; lq_fps[lq_tail] <= fpcA && fpstA; lq_fr[lq_tail] <= rs2A; lq_vec[lq_tail] <= 1'b0;
                    if (fpcA && fpstA) lq_u2[lq_tail] <= 1'b0;
                end else if (vstA) begin
                    lq_st[lq_tail] <= 1'b1; lq_vec[lq_tail] <= 1'b1; lq_wb[lq_tail] <= 1'b0; lq_u2[lq_tail] <= 1'b0;
                    lq_ps1[lq_tail] <= 0; lq_ps2[lq_tail] <= 0; lq_rob[lq_tail] <= robA; lq_exc[lq_tail] <= 1'b0;
                    lq_done[lq_tail] <= 1'b0; lq_av[lq_tail] <= 1'b0; lq_fp[lq_tail] <= 1'b0; lq_fps[lq_tail] <= 1'b0;
                end else if (!fcompA && !vecA) begin
                    iq_v[ia] <= 1; iq_u1[ia] <= u1A; iq_u2[ia] <= u2A; iq_wb[ia] <= needA; iq_md[ia] <= mdA;
                    iq_ps1[ia] <= ps1A; iq_ps2[ia] <= ps2A; iq_pd[ia] <= pdA; iq_rob[ia] <= robA;
                    iq_pc[ia] <= qr_pc[hA]; iq_imm[ia] <= immvA; iq_pred[ia] <= qr_pred[hA]; iq_f3[ia] <= f3A;
                    iq_b30[ia] <= insA[30]; iq_imms[ia] <= immA; iq_br[ia] <= brA; iq_jal[ia] <= jalA;
                    iq_jalr[ia] <= jalrA; iq_lui[ia] <= luiA; iq_auipc[ia] <= auipcA; iq_cmp[ia] <= qr_cmp[hA];
                    iq_ghr[ia] <= qr_ghr[hA]; iq_ras[ia] <= qr_ras[hA]; iq_w[ia] <= wA;
                end
            end
            if (dispB) begin
                if (needB) begin rat[rdB] <= pdB; free[pdB] <= 0; rdy[pdB] <= 0; end
                rb_done[robB] <= 0; rb_exc[robB] <= 0; rb_wb[robB] <= needB; rb_fp[robB] <= 0; rb_fwr[robB] <= 0; rb_rd[robB] <= rdB; rb_pd[robB] <= pdB; rb_pold[robB] <= poldB;
                rb_st[robB] <= stB; rb_cf[robB] <= cfB; rb_br[robB] <= brB; rb_mis[robB] <= 0; rb_pc[robB] <= qr_pc[hB];
                rb_bidx[robB] <= qr_bidx[hB]; rb_vec[robB] <= 1'b0;
                rb_call[robB] <= (jalB || jalrB) && (rdB == 1 || rdB == 5); rb_jr[robB] <= jalrB;
                rb_pop[robB]  <= jalrB && (rs1B == 1 || rs1B == 5) && (!(rdB == 1 || rdB == 5) || rdB != rs1B);
                if (memB) begin
                    lq_st[lqB] <= stB; lq_wb[lqB] <= needB; lq_u2[lqB] <= stB;
                    lq_ps1[lqB] <= ps1B; lq_ps2[lqB] <= ps2B; lq_pd[lqB] <= pdB;
                    lq_rob[lqB] <= robB; lq_exc[lqB] <= 0; lq_done[lqB] <= 0; lq_av[lqB] <= 0; lq_imm[lqB] <= immvB; lq_f3[lqB] <= f3B;
                    lq_fp[lqB] <= 1'b0; lq_fps[lqB] <= 1'b0; lq_vec[lqB] <= 1'b0;
                end else begin
                    iq_v[iqB] <= 1; iq_u1[iqB] <= u1B; iq_u2[iqB] <= u2B; iq_wb[iqB] <= needB; iq_md[iqB] <= mdB;
                    iq_ps1[iqB] <= ps1B; iq_ps2[iqB] <= ps2B; iq_pd[iqB] <= pdB; iq_rob[iqB] <= robB;
                    iq_pc[iqB] <= qr_pc[hB]; iq_imm[iqB] <= immvB; iq_pred[iqB] <= qr_pred[hB]; iq_f3[iqB] <= f3B;
                    iq_b30[iqB] <= insB[30]; iq_imms[iqB] <= immB; iq_br[iqB] <= brB; iq_jal[iqB] <= jalB;
                    iq_jalr[iqB] <= jalrB; iq_lui[iqB] <= luiB; iq_auipc[iqB] <= auipcB; iq_cmp[iqB] <= qr_cmp[hB];
                    iq_ghr[iqB] <= qr_ghr[hB]; iq_ras[iqB] <= qr_ras[hB]; iq_w[iqB] <= wB;
                end
            end
            if (dispC) begin
                if (needC) begin rat[rdC] <= pdC; free[pdC] <= 0; rdy[pdC] <= 0; end
                rb_done[robC] <= 0; rb_exc[robC] <= 0; rb_wb[robC] <= needC; rb_fp[robC] <= 0; rb_fwr[robC] <= 0; rb_rd[robC] <= rdC; rb_pd[robC] <= pdC; rb_pold[robC] <= poldC;
                rb_st[robC] <= stC; rb_cf[robC] <= cfC; rb_br[robC] <= brC; rb_mis[robC] <= 0; rb_pc[robC] <= qr_pc[hC];
                rb_bidx[robC] <= qr_bidx[hC]; rb_vec[robC] <= 1'b0;
                rb_call[robC] <= (jalC || jalrC) && (rdC == 1 || rdC == 5); rb_jr[robC] <= jalrC;
                rb_pop[robC]  <= jalrC && (rs1C == 1 || rs1C == 5) && (!(rdC == 1 || rdC == 5) || rdC != rs1C);
                if (memC) begin
                    lq_st[lqC] <= stC; lq_wb[lqC] <= needC; lq_u2[lqC] <= stC;
                    lq_ps1[lqC] <= ps1C; lq_ps2[lqC] <= ps2C; lq_pd[lqC] <= pdC;
                    lq_rob[lqC] <= robC; lq_exc[lqC] <= 0; lq_done[lqC] <= 0; lq_av[lqC] <= 0; lq_imm[lqC] <= immvC; lq_f3[lqC] <= f3C;
                    lq_fp[lqC] <= 1'b0; lq_fps[lqC] <= 1'b0; lq_vec[lqC] <= 1'b0;
                end else begin
                    iq_v[iqC] <= 1; iq_u1[iqC] <= u1C; iq_u2[iqC] <= u2C; iq_wb[iqC] <= needC; iq_md[iqC] <= mdC;
                    iq_ps1[iqC] <= ps1C; iq_ps2[iqC] <= ps2C; iq_pd[iqC] <= pdC; iq_rob[iqC] <= robC;
                    iq_pc[iqC] <= qr_pc[hC]; iq_imm[iqC] <= immvC; iq_pred[iqC] <= qr_pred[hC]; iq_f3[iqC] <= f3C;
                    iq_b30[iqC] <= insC[30]; iq_imms[iqC] <= immC; iq_br[iqC] <= brC; iq_jal[iqC] <= jalC;
                    iq_jalr[iqC] <= jalrC; iq_lui[iqC] <= luiC; iq_auipc[iqC] <= auipcC; iq_cmp[iqC] <= qr_cmp[hC];
                    iq_ghr[iqC] <= qr_ghr[hC]; iq_ras[iqC] <= qr_ras[hC]; iq_w[iqC] <= wC;
                end
            end
            if (dispD) begin
                if (needD) begin rat[rdD] <= pdD; free[pdD] <= 0; rdy[pdD] <= 0; end
                rb_done[robD] <= 0; rb_exc[robD] <= 0; rb_wb[robD] <= needD; rb_fp[robD] <= 0; rb_fwr[robD] <= 0; rb_rd[robD] <= rdD; rb_pd[robD] <= pdD; rb_pold[robD] <= poldD;
                rb_st[robD] <= stD; rb_cf[robD] <= cfD; rb_br[robD] <= brD; rb_mis[robD] <= 0; rb_pc[robD] <= qr_pc[hD];
                rb_bidx[robD] <= qr_bidx[hD]; rb_vec[robD] <= 1'b0;
                rb_call[robD] <= (jalD || jalrD) && (rdD == 1 || rdD == 5); rb_jr[robD] <= jalrD;
                rb_pop[robD]  <= jalrD && (rs1D == 1 || rs1D == 5) && (!(rdD == 1 || rdD == 5) || rdD != rs1D);
                if (memD) begin
                    lq_st[lqD] <= stD; lq_wb[lqD] <= needD; lq_u2[lqD] <= stD;
                    lq_ps1[lqD] <= ps1D; lq_ps2[lqD] <= ps2D; lq_pd[lqD] <= pdD;
                    lq_rob[lqD] <= robD; lq_exc[lqD] <= 0; lq_done[lqD] <= 0; lq_av[lqD] <= 0; lq_imm[lqD] <= immvD; lq_f3[lqD] <= f3D;
                    lq_fp[lqD] <= 1'b0; lq_fps[lqD] <= 1'b0; lq_vec[lqD] <= 1'b0;
                end else begin
                    iq_v[iqD] <= 1; iq_u1[iqD] <= u1D; iq_u2[iqD] <= u2D; iq_wb[iqD] <= needD; iq_md[iqD] <= mdD;
                    iq_ps1[iqD] <= ps1D; iq_ps2[iqD] <= ps2D; iq_pd[iqD] <= pdD; iq_rob[iqD] <= robD;
                    iq_pc[iqD] <= qr_pc[hD]; iq_imm[iqD] <= immvD; iq_pred[iqD] <= qr_pred[hD]; iq_f3[iqD] <= f3D;
                    iq_b30[iqD] <= insD[30]; iq_imms[iqD] <= immD; iq_br[iqD] <= brD; iq_jal[iqD] <= jalD;
                    iq_jalr[iqD] <= jalrD; iq_lui[iqD] <= luiD; iq_auipc[iqD] <= auipcD; iq_cmp[iqD] <= qr_cmp[hD];
                    iq_ghr[iqD] <= qr_ghr[hD]; iq_ras[iqD] <= qr_ras[hD]; iq_w[iqD] <= wD;
                end
            end
            rob_tail <= rob_tail + dispA + dispB + dispC + dispD;
            lq_tail  <= lq_tail + (dispA && (memA || vstA)) + (dispB && memB) + (dispC && memC) + (dispD && memD);

            // ------------------------------------------------ commit
            if (cmA) begin
                if (rb_wb[cA]) begin crat[rb_rd[cA]] <= rb_pd[cA]; free[rb_pold[cA]] <= 1; end
            end
            if (cmB) begin
                if (rb_wb[cB]) begin crat[rb_rd[cB]] <= rb_pd[cB]; free[rb_pold[cB]] <= 1; end
            end
            if (cmC) begin
                if (rb_wb[cC]) begin crat[rb_rd[cC]] <= rb_pd[cC]; free[rb_pold[cC]] <= 1; end
            end
            if (cmD) begin
                if (rb_wb[cD]) begin crat[rb_rd[cD]] <= rb_pd[cD]; free[rb_pold[cD]] <= 1; end
            end
            // predictor training (both commit slots; B sees A's update on an index clash)
            if (!BPRED && trA) begin bvalid[rb_bidx[cA]] <= 1; bht[rb_bidx[cA]] <= ctrA; end
            if (!BPRED && trB) begin bvalid[rb_bidx[cB]] <= 1; bht[rb_bidx[cB]] <= ctrB; end
            if (!BPRED && trC) begin bvalid[rb_bidx[cC]] <= 1; bht[rb_bidx[cC]] <= ctrC; end
            if (!BPRED && trD) begin bvalid[rb_bidx[cD]] <= 1; bht[rb_bidx[cD]] <= ctrD; end
            rob_head <= rob_head + cmA + cmB + cmC + cmD;
            c_instret <= c_instret + cmA + cmB + cmC + cmD + ser_take;
            if (HASS) begin                          // exact minstret / mcycle writes (the write itself does not count)
                c_instret <= (ser_take && !s_exc && csrA && csr_we && csr_a == 12'hB02) ? csr_new64 :
                             c_instret + cmA + cmB + cmC + cmD + (ser_take && !s_exc);
                if (ser_take && !s_exc && csrA && csr_we && csr_a == 12'hB00) c_cycle <= csr_new64;
            end
            c_br <= c_br + (cmA && rb_cf[cA]) + (cmB && rb_cf[cB]) + (cmC && rb_cf[cC]) + (cmD && rb_cf[cD]);
            if (mis_flush) c_miss <= c_miss + 1;
            ghr_c <= ghr_c_next; ras_top_c <= ras_top_c_next;
            rob_cnt <= rob_cnt + dispA + dispB + dispC + dispD - cmA - cmB - cmC - cmD;
            lq_cnt  <= lq_cnt + ((dispA && (memA || vstA)) + (dispB && memB) + (dispC && memC) + (dispD && memD)) - lsu_fin - head_done_ld - sb_push - v_lqpop;

            // ------------------------------------------------ serial unit
            if (ser_take) begin
                if (ser_wb) begin
                    prf[fa] <= ser_val; rat[rdA] <= fa; crat[rdA] <= fa;
                    free[fa] <= 0; free[rat[rdA]] <= 1; rdy[fa] <= 1;
                end
            end
            if (take_irq) begin
                c_irq <= c_irq + 1;
            end

            if (eredir) begin er_v <= 1; er_rob <= er_rob_n; end
            // ------------------------------------------------ flush (overrides speculative state)
            if (flush) begin
                er_v <= 0;
                for (i = 0; i < 32; i = i + 1) rat[i] <= crat_n[i];
                free <= ~live_n; rdy <= {NPR{1'b1}};
                rob_head <= 0; rob_tail <= 0; rob_cnt <= 0;
                lq_head <= 0; lq_tail <= 0; lq_cnt <= 0; m_phase <= 0;
                for (i = 0; i < IN; i = i + 1) iq_v[i] <= 0;
                x_v[0] <= 0; x_v[1] <= 0; x_v[2] <= 0; x_v[3] <= 0; md_busy <= 0;
                if (ser_wb) crat[rdA] <= fa;
                fq_head <= 0; fq_tail <= 0; fq_cnt <= 0; p1_v <= 0; d1_v <= 0; d2_v <= 0;
                for (i = 0; i < 32; i = i + 1) fr_v[i] <= 0;
            end
        end
    end
    // ---- committed-store buffer
    always @(posedge clk) begin
        if (rst) begin sb_head <= 0; sb_tail <= 0; sb_cnt <= 0; sb_age <= 0; end
        else if (SBN > 0) begin
            if (sb_push) begin
                sb_a[sb_tail] <= {l_addr[31:2], 2'b00}; sb_d[sb_tail] <= wdat_all[DW-1:0]; sb_s[sb_tail] <= wstrb_all[WB-1:0];
                sb_tail <= sb_tail + 1'b1;
            end
            if (sb_fin) sb_head <= sb_head + 1'b1;
            sb_cnt <= sb_cnt + sb_push - sb_fin;
            sb_age <= (sb_fin || sb_empty) ? 8'd0 : (sb_age == 8'hFF ? sb_age : sb_age + 1'b1);
        end
    end
    // ---- TAGE training queue (committed branches; trained one per clock with their own history)
    //      history buffer writes: fetch predictions, execute-time corrections, committed outcomes
    reg [63:0]   c_bpdrop;
    wire         tqA = cmA && rb_br[cA], tqB = cmB && rb_br[cB], tqC = cmC && rb_br[cC], tqD = cmD && rb_br[cD];
    wire [TQB:0] tq_room = TQN - tq_cnt + (tq_cnt != 0);           // the head leaves this clock
    wire         tqokA = tqA && tq_room >= 1;
    wire         tqokB = tqB && tq_room >= 1 + tqokA;
    wire         tqokC = tqC && tq_room >= 1 + tqokA + tqokB;
    wire         tqokD = tqD && tq_room >= 1 + tqokA + tqokB + tqokC;
    wire [TQB-1:0] tq_tB = tq_tail + tqokA, tq_tC = tq_tail + tqokA + tqokB, tq_tD = tq_tail + tqokA + tqokB + tqokC;
    wire         er_isbr = x_br[esel];
    always @(posedge clk) begin
        if (rst) begin
            hbuf <= 0; tq_head <= 0; tq_tail <= 0; tq_cnt <= 0; itc_v <= 0; c_bpdrop <= 0;
        end else if (BPRED) begin
            if (tqA) hbuf[rb_bidx[cA][7:0]] <= rb_tk[cA];
            if (tqB) hbuf[rb_bidx[cB][7:0]] <= rb_tk[cB];
            if (tqC) hbuf[rb_bidx[cC][7:0]] <= rb_tk[cC];
            if (tqD) hbuf[rb_bidx[cD][7:0]] <= rb_tk[cD];
            if (!fe_flush && eredir) begin
                if (er_isbr) hbuf[x_ghr[esel][7:0]] <= xtk[esel];
            end else if (!fe_flush && push_n) begin
                if (go1 && br0) hbuf[ghr[7:0]]  <= 1'b0;
                if (go2 && br1) hbuf[ghr1[7:0]] <= 1'b0;
                if (go3 && br2) hbuf[ghr2[7:0]] <= 1'b0;
                if (br_x)       hbuf[ghrL[7:0]] <= ptaken_f;
            end
            if (tqokA) begin tq_pc[tq_tail] <= rb_pc[cA]; tq_pos[tq_tail] <= rb_bidx[cA][7:0]; tq_tk[tq_tail] <= rb_tk[cA]; end
            if (tqokB) begin tq_pc[tq_tB] <= rb_pc[cB]; tq_pos[tq_tB] <= rb_bidx[cB][7:0]; tq_tk[tq_tB] <= rb_tk[cB]; end
            if (tqokC) begin tq_pc[tq_tC] <= rb_pc[cC]; tq_pos[tq_tC] <= rb_bidx[cC][7:0]; tq_tk[tq_tC] <= rb_tk[cC]; end
            if (tqokD) begin tq_pc[tq_tD] <= rb_pc[cD]; tq_pos[tq_tD] <= rb_bidx[cD][7:0]; tq_tk[tq_tD] <= rb_tk[cD]; end
            tq_tail <= tq_tail + tqokA + tqokB + tqokC + tqokD;
            tq_head <= tq_head + (tq_cnt != 0);
            tq_cnt  <= tq_cnt + tqokA + tqokB + tqokC + tqokD - (tq_cnt != 0);
            c_bpdrop <= c_bpdrop + (tqA && !tqokA) + (tqB && !tqokB) + (tqC && !tqokC) + (tqD && !tqokD);
            if (cmA && rb_jr[cA] && !rb_pop[cA]) begin itc[rb_pc[cA][6:1]] <= rb_next[cA]; itc_v[rb_pc[cA][6:1]] <= 1'b1; end
            if (cmB && rb_jr[cB] && !rb_pop[cB]) begin itc[rb_pc[cB][6:1]] <= rb_next[cB]; itc_v[rb_pc[cB][6:1]] <= 1'b1; end
            if (cmC && rb_jr[cC] && !rb_pop[cC]) begin itc[rb_pc[cC][6:1]] <= rb_next[cC]; itc_v[rb_pc[cC][6:1]] <= 1'b1; end
            if (cmD && rb_jr[cD] && !rb_pop[cD]) begin itc[rb_pc[cD][6:1]] <= rb_next[cD]; itc_v[rb_pc[cD][6:1]] <= 1'b1; end
        end
    end
`ifdef FX_BRTRACE
    // committed control-flow trace for predictor studies: pc kind(0 branch, 1 jump) taken call ret next mispredicted
    integer brf;
    initial brf = $fopen("brtrace.txt", "w");
    always @(posedge clk) if (!rst) begin
        if (cmA && rb_cf[cA]) $fwrite(brf, "%x %0d%0d%0d%0d %x %0d\n", rb_pc[cA], !rb_br[cA], rb_tk[cA], rb_call[cA], rb_pop[cA], rb_next[cA], rb_mis[cA]);
        if (cmB && rb_cf[cB]) $fwrite(brf, "%x %0d%0d%0d%0d %x %0d\n", rb_pc[cB], !rb_br[cB], rb_tk[cB], rb_call[cB], rb_pop[cB], rb_next[cB], rb_mis[cB]);
        if (cmC && rb_cf[cC]) $fwrite(brf, "%x %0d%0d%0d%0d %x %0d\n", rb_pc[cC], !rb_br[cC], rb_tk[cC], rb_call[cC], rb_pop[cC], rb_next[cC], rb_mis[cC]);
        if (cmD && rb_cf[cD]) $fwrite(brf, "%x %0d%0d%0d%0d %x %0d\n", rb_pc[cD], !rb_br[cD], rb_tk[cD], rb_call[cD], rb_pop[cD], rb_next[cD], rb_mis[cD]);
    end
`endif
`ifdef FX_PCTRACE
    always @(posedge clk) if (!rst) begin
        if (cmA) $display("CM %0t pc=%x", $time, rb_pc[cA]);
        if (ser_take) $display("SER %0t pc=%x exc=%b code=%0d", $time, s_pc, s_exc, s_code);
        if (xcA) $display("XC %0t pc=%x cause=%0d", $time, rb_pc[cA], rb_ecause[cA]);
    end
`endif
    // ---- privilege CSRs: serial-unit traps / CSR writes, commit-time memory exceptions, interrupts
    wire [63:0] csr_new64 = csr_new;
    // ---- vector unit instance (needs the CSR datapath above)
    wire        v_csr_we = HASV && ser_take && !s_exc && csrA && csr_we &&
                           (csr_a == 12'h008 || csr_a == 12'h009 || csr_a == 12'h00A || csr_a == 12'h00F);
    generate if (HASV) begin : g_vec
        fx_vec u_vec (.clk(clk), .rst(rst), .start(v_start), .ins(v_ins), .xs1(prf[rb_vps1[cA_v]]), .xs2(prf[rb_vps2[cA_v]]),
            .vs_on(vs != 2'd0), .busy(v_busy), .done(v_done), .exc(v_exc), .ecause(v_ecause), .tval(v_tval),
            .xwr(v_xwr), .xval(v_xval), .dirty(v_dirty), .m_req(v_mreq), .m_va(v_va), .m_we(v_mwe), .m_wdata(v_mwd),
            .m_wstrb(v_mws), .m_ack(v_ack), .m_rdata(d_rdata), .m_fault(v_fault), .m_fcause(v_fcause),
            .csr_a(csr_a), .csr_rd(v_csr_rd), .csr_is(v_csr_is), .csr_we(v_csr_we), .csr_wd({{(64-XLEN){1'b0}}, csr_new}), .vl_o(v_vl));
    end else begin : g_novec
        assign v_busy = 1'b0; assign v_done = 1'b0; assign v_exc = 1'b0; assign v_ecause = 4'd0; assign v_tval = 64'd0;
        assign v_xwr = 1'b0; assign v_xval = 64'd0; assign v_dirty = 1'b0; assign v_mreq = 1'b0; assign v_va = 64'd0;
        assign v_mwe = 1'b0; assign v_mwd = 64'd0; assign v_mws = 8'd0; assign v_csr_rd = 64'd0; assign v_csr_is = 1'b0; assign v_vl = 9'd0;
    end endgenerate
    assign v_ack = v_port && d_ready_m;
    wire        cw = ser_take && !s_exc && csrA && csr_we;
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
                sepc <= irq_epc; scause <= {1'b1, {(XLEN-5){1'b0}}, irq_code}; stval <= 0;
                st_spp <= priv[0]; st_spie <= st_sie; st_sie <= 1'b0; priv <= 2'd1;
            end else begin
                mepc <= irq_epc; mcause <= {1'b1, {(XLEN-5){1'b0}}, irq_code}; mtval <= 0;
                st_mpie <= st_mie; st_mie <= 1'b0;
                if (HASS) begin st_mpp <= priv; priv <= 2'd3; end
            end
        end else if (xcA) begin
            if (xc_to_s) begin
                sepc <= rb_pc[cA]; scause <= {{(XLEN-4){1'b0}}, rb_ecause[cA]}; stval <= rb_tval[cA];
                st_spp <= priv[0]; st_spie <= st_sie; st_sie <= 1'b0; priv <= 2'd1;
            end else begin
                mepc <= rb_pc[cA]; mcause <= {{(XLEN-4){1'b0}}, rb_ecause[cA]}; mtval <= rb_tval[cA];
                st_mpie <= st_mie; st_mie <= 1'b0; st_mpp <= priv; priv <= 2'd3;
            end
        end else if (ser_take) begin
            if (s_exc) begin
                if (s_to_s) begin
                    sepc <= s_pc; scause <= {{(XLEN-4){1'b0}}, s_code}; stval <= s_tval;
                    st_spp <= priv[0]; st_spie <= st_sie; st_sie <= 1'b0; priv <= 2'd1;
                end else begin
                    mepc <= s_pc; mcause <= {{(XLEN-4){1'b0}}, s_code}; mtval <= HASS ? s_tval : ((illA || csr_ill || fp_illS) ? insA : 32'd0);
                    st_mpie <= st_mie; st_mie <= 1'b0;
                    if (HASS) begin st_mpp <= priv; priv <= 2'd3; end
                end
            end else if (mretA) begin
                st_mie <= st_mpie; st_mpie <= 1'b1;
                if (HASS) begin priv <= st_mpp; st_mpp <= 2'd0; if (st_mpp != 2'd3) st_mprv <= 1'b0; end
            end else if (HASS && sretA) begin
                st_sie <= st_spie; st_spie <= 1'b1; priv <= {1'b0, st_spp}; st_spp <= 1'b0; st_mprv <= 1'b0;
            end else if (csrA && csr_we) case (csr_a)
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
                12'h341: mepc <= {csr_new[XLEN-1:1], 1'b0};
                12'h342: mcause <= csr_new;
                12'h343: mtval <= csr_new;
                12'h344: if (HASS) begin ip_ssip <= csr_new[1]; ip_stip <= csr_new[5]; ip_seip <= csr_new[9]; end
                12'h302: if (HASS) medeleg <= csr_new[15:0] & 16'hB3FF;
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
                12'h141: if (HASS) sepc <= {csr_new[XLEN-1:1], 1'b0};
                12'h142: if (HASS) scause <= csr_new;
                12'h143: if (HASS) stval <= csr_new;
                12'h144: if (HASS && mideleg[1]) ip_ssip <= csr_new[1];
                12'h180: if (HASS && (csr_new64[63:60] == 4'd0 || csr_new64[63:60] == 4'd8)) satp <= {csr_new64[63:60], 16'd0, csr_new64[43:0]};
                12'h3A0: if (HASS) for (pi = 0; pi < NPMP; pi = pi + 1)
                             if (!pmpcfg[pi][7]) pmpcfg[pi] <= {csr_new64[8*pi+7], 2'b00, csr_new64[8*pi+3 +: 2], csr_new64[8*pi+2],
                                                                csr_new64[8*pi+1] & csr_new64[8*pi], csr_new64[8*pi]};
                12'h3B0, 12'h3B1, 12'h3B2, 12'h3B3, 12'h3B4, 12'h3B5, 12'h3B6, 12'h3B7:
                    if (HASS && !pmpcfg[csr_a[2:0]][7] &&
                        !(csr_a[2:0] != 3'd7 && pmpcfg[csr_a[2:0] + 3'd1][7] && pmpcfg[csr_a[2:0] + 3'd1][4:3] == 2'd1))
                        pmpaddr[csr_a[2:0]] <= csr_new64[53:0];
                default: ;
            endcase
        end
    end

    // F/D architectural state: f registers and fflags are written at commit (program order); fcsr/FS by CSR ops
    always @(posedge clk) begin
        if (rst) begin fs <= 2'd1; frm <= 3'd0; fflags <= 5'd0; vs <= 2'd0; end
        else if (HASF) begin
            if (cmA && rb_fwr[cA]) frf[rb_frd[cA]] <= rb_fv[cA];
            if (cmA && rb_fp[cA]) begin fflags <= fflags | rb_ff[cA]; fs <= 2'd3; end
            if (HASV && v_dirty && vs != 2'd0) vs <= 2'd3;
            if (ser_take && !s_exc && csrA && csr_we) case (csr_a)
                12'h300: begin fs <= csr_new[14:13]; if (HASV) vs <= csr_new[10:9]; end
                12'h100: if (HASS) begin fs <= csr_new[14:13]; if (HASV) vs <= csr_new[10:9]; end
                12'h008, 12'h009, 12'h00A, 12'h00F: if (HASV) vs <= 2'd3;
                12'h001: begin fflags <= csr_new[4:0]; fs <= 2'd3; end
                12'h002: begin frm <= csr_new[2:0]; fs <= 2'd3; end
                12'h003: begin frm <= csr_new[7:5]; fflags <= csr_new[4:0]; fs <= 2'd3; end
                default: ;
            endcase
        end
    end
`ifdef OOO_PROF
    reg [63:0] p_d3, p_c2, p_c1, p_c0, p_hst, p_hld, p_hmd, p_halu, p_qe, p_er, p_rob, p_iq, p_lq, p_free, p_ser, p_d0, p_d1, p_d2, p_ldwait, p_stblk, p_lsu;
    initial begin p_d3=0; p_c2=0; p_c1=0; p_c0=0; p_hst=0; p_hld=0; p_hmd=0; p_halu=0; p_qe=0; p_er=0; p_rob=0; p_iq=0; p_lq=0; p_free=0; p_ser=0; p_d0=0; p_d1=0; p_d2=0; p_ldwait=0; p_stblk=0; p_lsu=0; end
    always @(posedge clk) if (!rst) begin
        if (!dispA) begin p_d0 = p_d0 + 1;
            if (q_cnt == 0) p_qe = p_qe + 1; else if (er_v || eredir) p_er = p_er + 1;
            else if (serA) p_ser = p_ser + 1; else if (rob_cnt > RN - 1) p_rob = p_rob + 1;
            else if (memA ? lq_cnt > LN - 1 : !ia_ok) begin if (memA) p_lq = p_lq + 1; else p_iq = p_iq + 1; end
            else p_free = p_free + 1;
        end else if (!dispB) p_d1 = p_d1 + 1; else if (!dispC) p_d2 = p_d2 + 1; else p_d3 = p_d3 + 1;
        if (cmB) p_c2 = p_c2 + 1; else if (cmA) p_c1 = p_c1 + 1; else begin p_c0 = p_c0 + 1;
            if (rob_cnt != 0) begin if (rb_st[cA]) p_hst = p_hst + 1; else if (lq_v && lq_rob[lq_head] == cA) p_hld = p_hld + 1;
                else if (md_busy && md_rob == cA) p_hmd = p_hmd + 1; else p_halu = p_halu + 1; end end
        if (lq_v && !l_st && !l_ready) p_ldwait = p_ldwait + 1;
        if (lq_v && l_st && !st_at_head) p_stblk = p_stblk + 1;
        if (lsu_fin) p_lsu = p_lsu + 1;
    end
    reg [63:0] p_qlB, p_qlC, p_alu3, p_push0, p_push1, p_push2, p_push3, p_fstall, p_mdq, p_ld2;
    initial begin p_qlB=0; p_qlC=0; p_alu3=0; p_push0=0; p_push1=0; p_push2=0; p_push3=0; p_fstall=0; p_mdq=0; p_ld2=0; end
    always @(posedge clk) if (!rst) begin
        if (dispA && !dispB && q_cnt < 2) p_qlB = p_qlB + 1;
        if (dispB && !dispC && q_cnt < 3) p_qlC = p_qlC + 1;
        if ((ALUS > 3 && |(rv3 & ~g3v)) || (ALUS == 3 && |rv3) || (ALUS < 3 && |rv2)) p_alu3 = p_alu3 + 1;
        if (!fe_flush && !eredir) begin
            if (n_push == 0) begin p_push0 = p_push0 + 1; if (q_cnt <= 4'd5) p_fstall = p_fstall + 1; end
            else if (n_push == 1) p_push1 = p_push1 + 1; else if (n_push == 2) p_push2 = p_push2 + 1; else p_push3 = p_push3 + 1;
        end
    end
    reg [63:0] pb_q, pb_ser, pb_rob, pb_lq, pb_iq, pb_reg, pc_q, pc_ser, pc_rob, pc_lq, pc_iq, pc_reg, p_iqocc, p_robocc, p_freeocc;
    initial begin pb_q=0; pb_ser=0; pb_rob=0; pb_lq=0; pb_iq=0; pb_reg=0; pc_q=0; pc_ser=0; pc_rob=0; pc_lq=0; pc_iq=0; pc_reg=0; p_iqocc=0; p_robocc=0; p_freeocc=0; end
    always @(posedge clk) if (!rst) begin
        p_iqocc = p_iqocc + IN - $countones(ie); p_robocc = p_robocc + rob_cnt; p_freeocc = p_freeocc + $countones(free);
        if (dispA && !dispB) begin
            if (q_cnt < 2) pb_q = pb_q + 1; else if (serB) pb_ser = pb_ser + 1; else if (rob_cnt > RN - 2) pb_rob = pb_rob + 1;
            else if (memB && lq_cnt > LN - 1 - memA) pb_lq = pb_lq + 1; else if (!memB && !(memA ? ia_ok : ib_ok)) pb_iq = pb_iq + 1; else pb_reg = pb_reg + 1;
        end
        if (dispB && !dispC) begin
            if (q_cnt < 3) pc_q = pc_q + 1; else if (serC) pc_ser = pc_ser + 1; else if (rob_cnt > RN - 3) pc_rob = pc_rob + 1;
            else if (lq_cnt + nlC > LN) pc_lq = pc_lq + 1; else if (!(nmC == 0 || (nmC == 1 && ia_ok) || (nmC == 2 && ib_ok) || (nmC == 3 && ic_ok))) pc_iq = pc_iq + 1; else pc_reg = pc_reg + 1;
        end
    end
    final $display("PROF5 B-stop: q=%0d ser=%0d rob=%0d lsq=%0d iq=%0d reg=%0d | C-stop: q=%0d ser=%0d rob=%0d lsq=%0d iq=%0d reg=%0d | avg IQ %0d/16*100, ROB %0d/32*100, free regs %0d*100",
        pb_q, pb_ser, pb_rob, pb_lq, pb_iq, pb_reg, pc_q, pc_ser, pc_rob, pc_lq, pc_iq, pc_reg, p_iqocc * 100 / c_cycle, p_robocc * 100 / c_cycle, p_freeocc * 100 / c_cycle);
    reg [63:0] p_port, p_portwant, p_bpwait, p_ldready;
    initial begin p_port=0; p_portwant=0; p_bpwait=0; p_ldready=0; end
    always @(posedge clk) if (!rst) begin
        if (d_req && d_ready) p_port = p_port + 1;
        if (d_req && !d_ready) p_portwant = p_portwant + 1;
        if (|bp_ok && !bp_go) p_bpwait = p_bpwait + 1;
        if ($countones(agu_rq) > 1) p_ldready = p_ldready + 1;
    end
    final $display("PROF6 port_busy=%0d port_wait=%0d bp_blocked=%0d agu_contention=%0d bp_train_dropped=%0d", p_port, p_portwant, p_bpwait, p_ldready, c_bpdrop);
    reg [63:0] p_cst, p_cfp, p_cnd;
    initial begin p_cst=0; p_cfp=0; p_cnd=0; end
    always @(posedge clk) if (!rst) begin
        // commit stopped after A (or B, C) because the next entry is a store / FP / not done
        if (cmA && !cmB && rob_cnt >= 2) begin if (rb_st[cB] || (rb_st[cA] && !sb_push)) p_cst = p_cst + 1; else if (rb_fp[cB]) p_cfp = p_cfp + 1; else if (!rb_done[cB]) p_cnd = p_cnd + 1; end
        if (cmB && !cmC && rob_cnt >= 3) begin if (rb_st[cC]) p_cst = p_cst + 1; else if (rb_fp[cC]) p_cfp = p_cfp + 1; else if (!rb_done[cC]) p_cnd = p_cnd + 1; end
        if (cmC && !cmD && rob_cnt >= 4) begin if (rb_st[cD]) p_cst = p_cst + 1; else if (rb_fp[cD]) p_cfp = p_cfp + 1; else if (!rb_done[cD]) p_cnd = p_cnd + 1; end
    end
    final $display("PROF7 commit_stop_store=%0d commit_stop_fp=%0d commit_stop_notdone=%0d", p_cst, p_cfp, p_cnd);
    final $display("PROF4 qlimB=%0d qlimC=%0d alu_ready_beyond_pipes=%0d push0=%0d (fetch_stall=%0d) push1=%0d push2=%0d push3=%0d",
        p_qlB, p_qlC, p_alu3, p_push0, p_fstall, p_push1, p_push2, p_push3);
    final $display("PROF3 disp3=%0d commit2=%0d commit1=%0d commit0=%0d (head: store=%0d load=%0d muldiv=%0d other=%0d)", p_d3, p_c2, p_c1, p_c0, p_hst, p_hld, p_hmd, p_halu);
    final $display("PROF disp0=%0d (qempty=%0d redirect=%0d serial=%0d rob=%0d iq=%0d lsq=%0d other=%0d) disp1=%0d disp2=%0d | lsq: load_wait=%0d store_block=%0d lsu_ops=%0d",
        p_d0, p_qe, p_er, p_ser, p_rob, p_iq, p_lq, p_free, p_d1, p_d2, p_ldwait, p_stblk, p_lsu);
`endif
    // =====================================================================
    //  page-table walker: data misses (AGU or serial atomic) first, then fetch misses
    // =====================================================================
    wire        port_idle = !(ser_mem || lsu_ld_go || lsu_st_go || bp_go || v_port);
    wire        w_abad  = w_busy && (w_a[55:32] != 24'd0 || !`OPMP(w_a[31:0], w_a[31:0] + 32'd7, 2'd0, 2'd1));
    assign      ptw_drive = HASS && w_busy && !w_abad && (w_tx || port_idle);
    wire        dw_req  = a_miss || (ser_cand && s_miss) || v_miss;
    wire [63:0] dw_va   = v_miss ? vva : (ser_cand && s_miss) ? sva : ava;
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
                    w_busy <= 1'b1; w_isd <= dw_req; w_va <= dw_req ? dw_va : fva64; w_lvl <= 2'd2;
                    w_a <= {satp64[43:0], 12'd0} + {44'd0, (dw_req ? dw_va[38:30] : fva64[38:30]), 3'b000};
                end
            end else if (w_abad && !w_tx) begin
                w_busy <= 1'b0;
                if (!w_kill && !tlb_flush) begin
                    if (w_isd) begin dfl_v <= 1'b1; dfl_pf <= 1'b0; dfl_va <= w_va; end
                    else       begin ifl_v <= 1'b1; ifl_pf <= 1'b0; ifl_va <= w_va; end
                end
            end else if (ptw_drive) begin
                if (!d_ready) w_tx <= 1'b1;
                else begin
                    w_tx <= 1'b0;
                    if (pte_bad || (pte_leaf && pte_mis) || (!pte_leaf && w_lvl == 2'd0)) begin
                        w_busy <= 1'b0;
                        if (!w_kill && !tlb_flush) begin
                            if (w_isd) begin dfl_v <= 1'b1; dfl_pf <= 1'b1; dfl_va <= w_va; end
                            else       begin ifl_v <= 1'b1; ifl_pf <= 1'b1; ifl_va <= w_va; end
                        end
                    end else if (pte_leaf) begin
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
                    end else begin
                        w_lvl <= w_lvl - 2'd1;
                        w_a <= {pte_ppn, 12'd0} + {44'd0, vpn_nx, 3'b000};
                    end
                end
            end
            if (tlb_flush) begin
                for (ti = 0; ti < NTLB; ti = ti + 1) begin it_v[ti] <= 1'b0; dt_v[ti] <= 1'b0; end
                if (w_busy) w_kill <= 1'b1;
            end
            if (flush) dfl_v <= 1'b0;
            if (flush || eredir) ifl_v <= 1'b0;
        end
    end
endmodule
