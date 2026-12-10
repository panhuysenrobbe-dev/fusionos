`timescale 1ns/1ps
// ============================================================================
//  fx_pmu.v — power management unit: clock-gates and power-gates idle cores, thermal DVFS, energy account
//
//  * clock gating: a core that waits in WFI with no memory traffic for 16 clocks has its clock stopped (glitch-free
//    gate in fx_soc); its L1 caches keep running so they stay coherent (they still see other cores' writes)
//  * power gating (both chips, 2026-12-01): a core that stays clock-gated for PG_IDLE clocks (4096) is switched off
//    (state kept in retention flops, the L1 caches stay powered): it then leaks about a tenth of the clock-gated
//    power. Waking it takes PG_WAKE clocks (2000 = 2 us: power ramp + retention restore) before its clock returns.
//  * the clock comes back when an interrupt line of that core rises (software IPI, timer, external) or gating is
//    switched off for it; the core then sees the interrupt and leaves WFI
//  * energy model (estimates, per core and clock, by core class): running, waiting in WFI with the clock on,
//    clock-gated, power-gated; plus a fixed uncore. Units are pJ per clock = mW at 1 GHz.
//
//  Registers (0x1000_7000, 32-bit):
//    00 GATE_EN  cores allowed to be clock-gated when idle (bit per hart, all 1 after reset)
//    04 GATED    cores whose clock is stopped now          08 WFI   cores waiting in WFI
//    0C HARTS    number of cores
//    10 ENERGY_LO / 14 ENERGY_HI   energy since reset, pJ (64-bit; read LO first, HI is latched)
//    18 POWER    power right now, mW (cores + uncore [+ NPU on X1])
//    1C SEL      core for the per-core registers below
//    20 RUN_CYC  24 WFI_CYC  28 GATED_CYC   clocks the selected core spent in each state (GATED includes OFF)
//    2C MW_RUN   30 MW_WFI   34 MW_GATED    the selected core's model power in each state
//    38 MW_UNCORE                            3C GATE_EVENTS  times a core was clock-gated
//    7C PG_EN    cores allowed to be power-gated (all 1 after reset)   80 OFF   cores switched off now
//    84 OFF_CYC  clocks the selected core spent switched off            88 MW_OFF  its model power when off
//    8C PG_EVENTS times a core was switched off                         90 PG_IDLE 94 PG_WAKE (clocks)
//  X1 (parameter THERM = 1): thermal control with two DVFS domains (2026-12-01: 8 levels, per domain, dwell)
//    * CPU domain: the whole chip's clock (every clock lasts 1/f ns, TIME_NS counts real time); NPU domain: the
//      NPU runs only on NPU_CE clocks, f_npu / f_cpu of them (the NPU never runs faster than the CPU clock here)
//    * levels 0..7: f = 1.0 0.9 0.8 0.7 0.6 0.5 0.4 0.3, V = 1.0 0.95 0.9 0.85 0.8 0.75 0.7 0.65
//    * one control value L is turned into the two domain levels by POLICY: 0 balanced (L 0..7, both domains = L),
//      1 CPU first (L 0..14: the NPU is slowed first, NPU = min(L, 7), then the CPU, CPU = max(L - 7, 0); steps of 2)
//      (the NPU never runs above the CPU clock here, so an "NPU first" policy would equal balanced)
//    * every 4096 clocks (a sample), with the trend of each sensor since the last sample:
//        die > TRIP_DIE + 10 C                                   -> L + 4 at once (emergency)
//        over its trip and not falling, or within PRE of its trip and rising -> L + 1 (>= DWELL_UP samples apart)
//        over its trip but falling                               -> hold (the heat already in the phone body is on
//                                                                   its way out; stepping on would overshoot down)
//        both below trip - HYST and the skin not rising          -> L - 1 (>= DWELL_DN samples apart)
//      (the old 4-level bang-bang controller overshot the skin limit and then held the lowest level for minutes)
//    * energy per clock: running / WFI cores x V^2, clock-gated cores x V/f, off cores x V/f, uncore x 1/f (own
//      supply, leakage over the longer clock); NPU: its model power while busy, LPDDR5X background when idle
//      (active standby 335 mW, self-refresh 39 mW) — per NPU clock, power x f_npu
//    40 TEMP_DIE  44 TEMP_SKIN (milli-C)  48 TRIP_DIE (95000)  4C TRIP_SKIN (45000)  50 HYST (1500)
//    54 LEVEL (CPU [2:0], NPU [6:4], L [11:8])  58 THROTTLE_EN (1)  5C TIME_NS_LO  60 TIME_NS_HI (latched)
//    64 68 6C 70 clocks at CPU level 0-1, 2-3, 4-5, 6-7   74 LEVEL_CHANGES   78 NPU_MW (busy)
//    98 POLICY  9C DWELL_UP (2)  A0 DWELL_DN (16)  BC PRE (1000 milli-C)   A4 A8 AC B0 clocks at NPU level 0-1, 2-3, 4-5, 6-7
//    B4 NPU_POWER (mW now: busy, active standby or self-refresh)  B8 NPU memory in self-refresh
//    C0 FORCE  bit7 = hold the control value L at bits [3:0] (tests and benchmarks; POLICY still maps it)
// ============================================================================
module fx_pmu #(
    parameter NH = 10,
    parameter [3*NH-1:0] CLS = 0,                // per hart: 0 big OoO, 1 performance, 2 efficiency
    parameter X1 = 0,
    parameter THERM = 0,                         // X1: thermal throttling + DVFS
    parameter [15:0] NPU_MW = 0                  // NPU model power while busy (mW at full clock)
)(
    input  wire          clk, rst,
    input  wire          sel,
    input  wire [7:0]    addr,
    input  wire [31:0]   wdata,
    input  wire [3:0]    wstrb,
    output reg  [31:0]   rdata,
    input  wire [NH-1:0] wfi,                    // core waits in WFI
    input  wire [NH-1:0] busy,                   // core's L1 caches have crossbar traffic
    input  wire [NH-1:0] wake,                   // interrupt lines of the core (any)
    output wire [NH-1:0] cen,                    // clock enable per core
    input  wire          npu_busy,
    input  wire          npu_sr,                 // NPU memory in self-refresh
    input  wire [19:0]   t_die, t_skin,          // milli-C
    output wire [2:0]    level,                  // CPU-domain DVFS level
    output wire          npu_ce,                 // NPU-domain clock enable
    output wire [31:0]   pw_mw,                  // power now, mW (for the thermal model)
    output wire [31:0]   pn_mw                   // of which the NPU (mostly its DRAM channels)
);
    // model power, mW at 1 GHz (assumptions, see README): run / WFI with clock on / clock-gated / off
    function [15:0] mw(input integer cls, input integer st);
        reg [63:0] t;
        begin
            if (X1) t = cls == 0 ? {16'd520, 16'd185, 16'd60, 16'd6} : cls == 1 ? {16'd190, 16'd65, 16'd20, 16'd2} : {16'd45, 16'd16, 16'd5, 16'd1};
            else    t = cls == 0 ? {16'd450, 16'd160, 16'd50, 16'd5} : cls == 1 ? {16'd140, 16'd50, 16'd15, 16'd2} : {16'd45, 16'd16, 16'd5, 16'd1};
            mw = t[16 * (3 - st) +: 16];
        end
    endfunction
    localparam [15:0] UNCORE = 120;
    localparam [15:0] NPU_IDLE = 335, NPU_SR = 39;   // LPDDR5X background, 8 channels (X1 only)

    reg  [NH-1:0] gen, gated, pgen, off;
    reg  [4:0]    quiet [0:NH-1];
    reg  [15:0]   gcnt  [0:NH-1];                // clocks clock-gated (toward power-off) / wake countdown
    reg  [NH-1:0] waking;
    reg  [15:0]   pg_idle, pg_wake;
    reg  [63:0]   energy;
    reg  [31:0]   ehi, events, pgev;
    reg  [31:0]   c_run [0:NH-1];
    reg  [31:0]   c_wfi [0:NH-1];
    reg  [31:0]   c_gat [0:NH-1];
    reg  [31:0]   c_off [0:NH-1];
    reg  [7:0]    hs;
    assign cen = ~gated;

    integer h;
    // state per core: 0 run, 1 WFI clock on, 2 clock-gated, 3 off
    function integer cst(input integer k);
        cst = off[k] ? 3 : gated[k] ? 2 : wfi[k] ? 1 : 0;
    endfunction
    reg [31:0] pnow;
    always @(*) begin
        pnow = UNCORE;
        for (h = 0; h < NH; h = h + 1) pnow = pnow + mw(CLS[3*h +: 3], cst(h));
    end

    // ---------------------------------------------------------------- thermal control + two DVFS domains
    reg  [3:0]  lctl;                             // control value L 0..14
    reg  [2:0]  lc, ln;                           // CPU / NPU level
    reg  [19:0] trip_d, trip_s, hyst;
    reg         ten;
    reg  [1:0]  pol;
    reg  [7:0]  dw_up, dw_dn, dwell;
    reg  [19:0] pre_m, td_p, ts_p;
    reg  [7:0]  force_l;
    reg  [63:0] tns;                              // real time, 1/256 ns
    reg  [31:0] thi, lchg, tick;
    reg  [31:0] c_lvl [0:3];
    reg  [31:0] c_nlv [0:3];
    reg  [9:0]  nacc;                             // NPU clock-enable accumulator (fraction f_npu / f_cpu)
    assign level = THERM ? lc : 3'd0;
    function [9:0] k_f  (input [2:0] l);                                                                   // f x 256
        k_f = l == 0 ? 256 : l == 1 ? 230 : l == 2 ? 205 : l == 3 ? 179 : l == 4 ? 154 : l == 5 ? 128 : l == 6 ? 102 : 77;
    endfunction
    function [9:0] k_v2 (input [2:0] l);                                                                   // V^2 x 256
        k_v2 = l == 0 ? 256 : l == 1 ? 231 : l == 2 ? 207 : l == 3 ? 185 : l == 4 ? 164 : l == 5 ? 144 : l == 6 ? 125 : 108;
    endfunction
    function [10:0] k_inv(input [2:0] l);                                                                  // 256 / f
        k_inv = l == 0 ? 256 : l == 1 ? 284 : l == 2 ? 320 : l == 3 ? 366 : l == 4 ? 427 : l == 5 ? 512 : l == 6 ? 640 : 853;
    endfunction
    function [10:0] k_vf (input [2:0] l);                                                                  // V/f x 256
        k_vf = l == 0 ? 256 : l == 1 ? 270 : l == 2 ? 288 : l == 3 ? 311 : l == 4 ? 341 : l == 5 ? 384 : l == 6 ? 448 : 555;
    endfunction
    // NPU clock enable: f_npu / f_cpu of the clocks (Bresenham accumulator)
    wire [9:0]  nfrac = (k_f(ln) * 256) / k_f(lc);                   // x 256, <= 256 (ln >= lc by construction)
    wire [10:0] nsum  = nacc + nfrac;
    assign npu_ce = THERM ? (nsum >= 256) : 1'b1;
    // energy per clock (pJ x 256) and power (mW x 256)
    //   NPU busy: NPU_MW pJ per NPU clock (its work + DRAM traffic); idle: DRAM background power over real time
    wire [15:0] nbg = npu_sr ? NPU_SR : NPU_IDLE;
    wire [15:0] npw = npu_busy ? NPU_MW : nbg;
    reg [47:0] e256, p256;
    always @(*) begin
        e256 = UNCORE * k_inv(lc) + (X1 ? (npu_busy ? (npu_ce ? NPU_MW * 256 : nbg * k_inv(lc)) : nbg * k_inv(lc)) : 0);
        p256 = UNCORE * 256 + (X1 ? (npu_busy ? NPU_MW * k_f(ln) : nbg * 256) : 0);
        for (h = 0; h < NH; h = h + 1)
            if (cst(h) >= 2) begin
                e256 = e256 + mw(CLS[3*h +: 3], cst(h)) * k_vf(lc);
                p256 = p256 + mw(CLS[3*h +: 3], cst(h)) * k_vf(lc) * k_f(lc) / 256;
            end else begin
                e256 = e256 + mw(CLS[3*h +: 3], cst(h)) * k_v2(lc);
                p256 = p256 + mw(CLS[3*h +: 3], cst(h)) * k_v2(lc) * k_f(lc) / 256;
            end
    end
    assign pw_mw = THERM ? p256[39:8] : pnow;
    wire [31:0] pn256 = npu_busy ? NPU_MW * k_f(ln) : nbg * 256;
    assign pn_mw = THERM ? {8'd0, pn256[31:8]} : 32'd0;
    wire [63:0] ev = THERM ? energy >> 8 : energy;       // pJ

    always @(*) case (addr)
        8'h00: rdata = gen;     8'h04: rdata = gated;   8'h08: rdata = wfi;    8'h0C: rdata = NH;
        8'h10: rdata = ev[31:0];  8'h14: rdata = ehi; 8'h18: rdata = pw_mw;  8'h1C: rdata = hs;
        8'h20: rdata = c_run[hs]; 8'h24: rdata = c_wfi[hs]; 8'h28: rdata = c_gat[hs];
        8'h2C: rdata = mw(CLS[3*hs +: 3], 0); 8'h30: rdata = mw(CLS[3*hs +: 3], 1); 8'h34: rdata = mw(CLS[3*hs +: 3], 2);
        8'h38: rdata = UNCORE;  8'h3C: rdata = events;
        8'h40: rdata = THERM ? t_die : 32'd0;  8'h44: rdata = THERM ? t_skin : 32'd0;
        8'h48: rdata = trip_d;  8'h4C: rdata = trip_s;  8'h50: rdata = hyst;
        8'h54: rdata = THERM ? {20'd0, lctl, 1'b0, ln, 1'b0, lc} : 32'd0;
        8'h58: rdata = ten;     8'h5C: rdata = tns[39:8]; 8'h60: rdata = thi;
        8'h64: rdata = c_lvl[0]; 8'h68: rdata = c_lvl[1]; 8'h6C: rdata = c_lvl[2]; 8'h70: rdata = c_lvl[3];
        8'h74: rdata = lchg;    8'h78: rdata = THERM ? NPU_MW : 32'd0;
        8'h7C: rdata = pgen;    8'h80: rdata = off;     8'h84: rdata = c_off[hs]; 8'h88: rdata = mw(CLS[3*hs +: 3], 3);
        8'h8C: rdata = pgev;    8'h90: rdata = pg_idle; 8'h94: rdata = pg_wake;
        8'h98: rdata = pol;     8'h9C: rdata = dw_up;   8'hA0: rdata = dw_dn;
        8'hA4: rdata = c_nlv[0]; 8'hA8: rdata = c_nlv[1]; 8'hAC: rdata = c_nlv[2]; 8'hB0: rdata = c_nlv[3];
        8'hB4: rdata = pn_mw;   8'hB8: rdata = npu_sr;  8'hBC: rdata = pre_m;   8'hC0: rdata = force_l;
        default: rdata = 32'd0;
    endcase

    reg [3:0] lnew;
    // balanced: L 0..7 (both domains); NPU first: L 0..14 (NPU 0..7, then the CPU), stepping up 2 at a time so the
    // power falls as fast as in balanced mode
    wire [3:0] lmax  = (pol == 2'd1) ? 4'd14 : 4'd7;
    wire [3:0] lstep = (pol == 2'd1) ? 4'd2 : 4'd1;
    reg [7:0] npg, nge;
    always @(posedge clk) begin
        if (rst) begin
            gen <= {NH{1'b1}}; pgen <= {NH{1'b1}}; gated <= 0; off <= 0; waking <= 0;
            energy <= 0; ehi <= 0; events <= 0; pgev <= 0; hs <= 0;
            pg_idle <= 16'd4096; pg_wake <= 16'd2000;
            lctl <= 0; lc <= 0; ln <= 0; trip_d <= 20'd95000; trip_s <= 20'd45000; hyst <= 20'd1500; ten <= 1'b1;
            pol <= 2'd0; dw_up <= 8'd2; dw_dn <= 8'd16; dwell <= 0; nacc <= 0; pre_m <= 20'd1000;
            td_p <= 20'd25000; ts_p <= 20'd25000; force_l <= 8'd0;
            tns <= 0; thi <= 0; lchg <= 0; tick <= 0;
            for (h = 0; h < 4; h = h + 1) begin c_lvl[h] <= 0; c_nlv[h] <= 0; end
            for (h = 0; h < NH; h = h + 1) begin
                quiet[h] <= 0; gcnt[h] <= 0; c_run[h] <= 0; c_wfi[h] <= 0; c_gat[h] <= 0; c_off[h] <= 0;
            end
        end else begin
            if (sel && wstrb != 0) case (addr)
                8'h00: gen <= wdata[NH-1:0];
                8'h1C: hs <= wdata[7:0];
                8'h7C: pgen <= wdata[NH-1:0];
                8'h90: pg_idle <= wdata[15:0];
                8'h94: pg_wake <= wdata[15:0];
                default: ;
            endcase
            if (sel && addr == 8'h10) ehi <= ev[63:32];           // reading LO latches HI
            if (!THERM) energy <= energy + pnow;
            else begin
                if (sel && wstrb != 0) case (addr)
                    8'h48: trip_d <= wdata[19:0];  8'h4C: trip_s <= wdata[19:0];  8'h50: hyst <= wdata[19:0];
                    8'h58: ten <= wdata[0];        8'h98: pol <= wdata[1:0];
                    8'h9C: dw_up <= wdata[7:0];    8'hA0: dw_dn <= wdata[7:0];   8'hBC: pre_m <= wdata[19:0];
                    8'hC0: force_l <= wdata[7:0];
                    default: ;
                endcase
                if (sel && addr == 8'h5C) thi <= {8'd0, tns[63:40]};  // reading TIME_NS_LO latches HI
                energy <= energy + e256;                            // 1/256 pJ
                tns <= tns + k_inv(lc);
                nacc <= (nsum >= 256) ? nsum - 256 : nsum;
                c_lvl[lc[2:1]] <= c_lvl[lc[2:1]] + 1;
                c_nlv[ln[2:1]] <= c_nlv[ln[2:1]] + 1;
                tick <= tick + 1;
                if (tick[11:0] == 12'hFFF) begin                    // controller, every 4096 clocks
                    lnew = lctl;
                    if (dwell != 8'hFF) dwell <= dwell + 1;
                    if (force_l[7]) lnew = (force_l[3:0] > lmax) ? lmax : force_l[3:0];
                    else if (!ten) lnew = 0;
                    else if (t_die > trip_d + 20'd10000) lnew = ({1'b0, lctl} + 5'd4 > {1'b0, lmax}) ? lmax : lctl + 4;
                    else if ((t_die > trip_d && t_die >= td_p) || (t_skin > trip_s && t_skin >= ts_p) ||
                             (t_die + pre_m > trip_d && t_die > td_p) || (t_skin + pre_m > trip_s && t_skin > ts_p)) begin
                        if (dwell >= dw_up && lctl < lmax) lnew = ({1'b0, lctl} + {1'b0, lstep} > {1'b0, lmax}) ? lmax : lctl + lstep;
                    end else if (t_die + hyst < trip_d && t_skin + hyst < trip_s && t_skin <= ts_p) begin
                        if (dwell >= dw_dn && lctl != 0) lnew = lctl - 1;
                    end
                    td_p <= t_die; ts_p <= t_skin;
                    if (lnew != lctl) begin
                        lchg <= lchg + 1; dwell <= 0; lctl <= lnew;
                        if (pol == 2'd1) begin ln <= (lnew > 7) ? 3'd7 : lnew[2:0]; lc <= (lnew > 7) ? lnew - 7 : 3'd0; end
                        else begin ln <= (lnew > 7) ? 3'd7 : lnew[2:0]; lc <= (lnew > 7) ? 3'd7 : lnew[2:0]; end
                    end
                end
            end
            npg = 0; nge = 0;                                        // several cores can change state in one clock
            for (h = 0; h < NH; h = h + 1) begin
                if (gated[h]) begin
                    c_gat[h] <= c_gat[h] + 1;
                    if (off[h]) c_off[h] <= c_off[h] + 1;
                end else if (wfi[h]) c_wfi[h] <= c_wfi[h] + 1; else c_run[h] <= c_run[h] + 1;
                quiet[h] <= (busy[h] || !wfi[h]) ? 5'd0 : (quiet[h] == 5'd31 ? 5'd31 : quiet[h] + 1);
                if (gated[h]) begin
                    if (waking[h]) begin                                  // powering up again
                        if (gcnt[h] <= 1) begin waking[h] <= 1'b0; off[h] <= 1'b0; gated[h] <= 1'b0; gcnt[h] <= 0; end
                        else gcnt[h] <= gcnt[h] - 1;
                    end else if (wake[h] || !gen[h] || (off[h] && !pgen[h])) begin
                        if (off[h]) begin waking[h] <= 1'b1; gcnt[h] <= pg_wake; end
                        else begin gated[h] <= 1'b0; gcnt[h] <= 0; end
                    end else if (!off[h]) begin
                        if (pgen[h] && gcnt[h] + 1 >= pg_idle) begin off[h] <= 1'b1; npg = npg + 1; end
                        else gcnt[h] <= gcnt[h] + 1;
                    end
                end else if (gen[h] && wfi[h] && quiet[h] >= 16 && !wake[h]) begin
                    gated[h] <= 1'b1; nge = nge + 1; gcnt[h] <= 0;
                end
            end
            pgev <= pgev + npg; events <= events + nge;
        end
    end
endmodule
