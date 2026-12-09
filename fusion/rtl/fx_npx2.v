`ifdef FX_X1
`ifndef FX_X1_LEGACY   // X1 upgrade only (-DFX_X1_LEGACY builds the X1 before the upgrade)
`timescale 1ns/1ps
// ============================================================================
//  fx_npx2.v — DX-M2-class NPU subsystem for the X1 (second generation of fx_npx.v; the F3 keeps fx_npx.v)
//
//  What changes from generation 1 (DX-M1 principles, fx_npx.v):
//   * memory: NCH independent LPDDR5X channels, as the DX-M2: 8 x16 channels at 9600 MT/s = 8 x 19.2 GB/s =
//     153.6 GB/s (generation 1 had one x32 channel, 32 GB/s modelled)
//     - address map interleaves channels every 32-byte burst:  [row | bank (4) | column (6) | channel (CB) | burst (5)]
//       so one 2 KB page per channel = a 16 KB window of linear address (8 channels)
//     - per channel: own command FIFO, open-page bank state, tFAW window, read pipeline and refresh; the channels'
//       all-bank refreshes are aligned (a staggered schedule stalled the in-order dispatcher 61% of the time)
//     - a dispatcher sends up to NCH stream bursts per clock, in order, into the per-channel FIFOs (16 deep)
//   * GEMV engine: 32 MAC lanes per channel (256 INT8 MACs/clock with 8 channels; the channels feed ~154), now with
//     - INT4 weights x INT8 activations (W4A8, FLAGS bit 12): 64 weights per 32-byte burst -> 512 MACs/clock;
//       weights are signed 4-bit, two per byte, low nibble = even column; row bytes = N/2
//     - INT8 x INT8 and FP8 E4M3 (exact accumulation, one rounding) exactly as in generation 1
//     - N up to 16384 (16 KB x SRAM), M up to 16384 (enough for a whole LLM layer: 14336-row FFN matrices)
//   * PIM (-DPIM_SIM): LPDDR5X-PIM in every channel (Samsung's LPDDR5X-PIM puts 16 MAC blocks in the DRAM, giving
//     8x the channel's bandwidth inside the die): every bank has a MAC unit at its column I/O; one channel's 16
//     banks together read 153.6 B/clock internally = 8x its 19.2 B/clock pins (64 columns of 16 pages: 213 clocks).
//     - x is broadcast once into every channel's PIM buffer; then, per channel and independently, groups of up to
//       16 pages (one per bank, tFAW-limited activation) run 64 column operations each in all banks at once, and
//       the per-row partial sums (8 bytes each) come back over that channel
//     - any 32-byte-aligned layout works (no page-alignment rule any more)
//   * -DZHBM: the memory is a DRAM stack bonded on top of the X1 (Samsung zHBM idea) instead of LPDDR5X packages:
//     16 channels of 32 B/clock (512 GB/s; pseudo-channels of a wide TSV/hybrid-bond interface), read latency
//     without the LPDDR PHY, processing elements in the base die at 4x the channel. All zHBM values are assumptions
//     (HBM3-class core timings), not a datasheet: Samsung has not published zHBM figures.
//
//  Registers (0x1000_5000), compatible with generation 1:
//    00 CTRL write: bit0 start, bit1 PIM mode        04 STATUS bit0 busy, bit1 done, bit2 error, bit3 PIM available
//    08 W_ADDR 0C W_STRIDE 10 X_ADDR 14 Y_ADDR 18 B_ADDR 1C M 20 N
//    24 FLAGS  [4:0] shift, bit8 8-bit output, bit9 ReLU, bit10 int32 bias, bit11 FP8 E4M3, bit12 INT4 weights (W4A8),
//              bit13 2:4 sparse INT4 (with bit12)
//    28 CYCLES 2C RD_BYTES 30 WR_BYTES 34 ACTIVATES 38 PAGE_CONFLICTS 3C REFRESHES 40 MACS 44 PIM_COLUMN_OPS
//    48 PIM_BYTES 4C CONFIG [7:0] MAC lanes per channel, [15:8] banks per channel, [31:16] memory MB
//    50 CONFIG2 [7:0] channels, [15:8] generation (2), bit16 zHBM
//  Generation 3 additions (2026-12-01):
//    * batch (prompt) mode: 54 BATCH = B vectors (1..16, B x N <= 256 K, B x M <= 256 K: 256 KB x SRAM and 1 MB of
//      32-bit accumulators, an assumption) share one weight stream: x vectors at X_ADDR + i*N
//      (INT8, contiguous), y vectors at Y_ADDR + i*(output bytes of one vector), one bias; the MAC array (16384
//      per clock) keeps up with any B <= 16 at the full stream rate
//    * PIM groups overlap: the next group's precharge + activates start when the banks finish their column
//      operations, while the previous group's partial sums are still read out (FLAGS bit14 = old timing, one
//      group at a time). All-bank lockstep stays: one column command drives the 16 banks of a channel.
//    * DRAM self-refresh: after SR_IDLE (2000) idle clocks the channels enter self-refresh (their background
//      power falls from ~42 to ~5 mW each); a start command or a CPU write wakes them, the first command waits
//      tXSR (300 clocks). 58 SR_IDLE (0 = off)  5C SR_CYCLES  60 SR_EXITS
//    * clock enable input ce: the NPU engine (dispatcher, PIM sequencer) works only on ce clocks (the PMU's NPU
//      DVFS domain); the memory controllers and DRAM keep their own clock
//    * CONFIG2 bit17: batch mode available
//  Limits: N multiple of 32 (64 with INT4), <= 16384; M <= 16384 and a multiple of 8 (32-bit out) or 32 (8-bit out);
//          all addresses 32-byte aligned; stride a multiple of 32 and >= the row bytes; FP8 excludes bias and INT4.
// ============================================================================
module fx_npx2 #(
    parameter MW   = 8388608,          // memory in 64-bit words (64 MB)
    parameter MAXN = 16384,
    parameter MAXM = 16384
)(
    input  wire        clk, rst,
    input  wire        sel,
    input  wire [7:0]  addr,
    input  wire [31:0] wdata,
    input  wire [3:0]  wstrb,
    output reg  [31:0] rdata,
    input  wire [31:0] xp_addr,
    input  wire        xp_we,
    input  wire [63:0] xp_wdata,
    output wire [63:0] xp_rdata,
    output wire        busy,
    input  wire        ce,                     // NPU-domain clock enable (1 = full speed)
    output wire        sr                      // memory in self-refresh
);
    localparam MAW = $clog2(MW);
    // channel data rate: a credit of CGAIN per clock, CCOST per 32-byte burst (bytes/clock = 32 * CGAIN / CCOST)
    // PIMC: clocks for the 64 column operations of one all-bank PIM group (16 pages x 2 KB) inside a channel
`ifdef ZHBM
    localparam NCH = 16;                          // 16 x 32 B/clock = 512 GB/s (assumed stack interface)
    localparam [63:0] tRCD = 14, tRP = 14, tRAS = 33, tFAW = 12, tWRX = 30, tREFI = 3900, tRFC = 260;
    localparam RL = 16;
    localparam [9:0] CGAIN = 320, CCOST = 320;
    localparam [63:0] PIMC = 256;                 // base-die PE: 4x the channel (128 B/clock), assumption
    localparam [0:0] ZH = 1'b1;
`else
    localparam NCH = 8;                           // 8 x16 LPDDR5X-9600 channels: 8 x 19.2 = 153.6 GB/s (DX-M2)
    localparam [63:0] tRCD = 18, tRP = 18, tRAS = 42, tFAW = 20, tWRX = 42, tREFI = 3906, tRFC = 280;
    localparam RL = 28;
    localparam [9:0] CGAIN = 192, CCOST = 320;    // 19.2 bytes per clock per channel
    localparam [63:0] PIMC = 213;                 // LPDDR5X-PIM: 8x the channel inside the die (Samsung: 614 vs 76.8
                                                  // GB/s): 153.6 B/clock -> 32 KB in 213 clocks
    localparam [0:0] ZH = 1'b0;
`endif
    localparam CB  = $clog2(NCH);
    localparam QD  = 16;
    localparam PGS = CB + 11;                     // log2 of the linear span of one page per channel
`ifdef PIM_SIM
    localparam [0:0] HASPIM = 1'b1;
`else
    localparam [0:0] HASPIM = 1'b0;
`endif
    localparam [15:0] MBS = MW / 131072;
    localparam MAXB = 16, MAXX = 262144, MAXA = 262144;    // batch: vectors, x SRAM bytes (256 KB), accumulators (256 K)
    localparam [63:0] tXSR = 300;
    localparam [31:0] MACCLK = 16384;                      // MACs per clock (the engine's array)

    reg [63:0] mem [0:MW-1];
    assign xp_rdata = mem[xp_addr[3 +: MAW]];

    // ------------------------------------------------------------------ registers
    reg [31:0] r_w, r_ws, r_x, r_y, r_b, r_m, r_n, r_fl;
    reg        run, done, err, pim;
    reg [31:0] r_bt, nbt, sr_idle, c_sr, c_srx, idle;
    reg        srm;
    assign sr = srm;
    reg [31:0] c_cyc, c_rd, c_wr, c_act, c_conf, c_ref, c_mac, c_pops, c_pbytes;
    assign busy = run;
    always @(*) case (addr)
        8'h04: rdata = {28'd0, HASPIM, err, done, run};
        8'h08: rdata = r_w;   8'h0C: rdata = r_ws;  8'h10: rdata = r_x;   8'h14: rdata = r_y;
        8'h18: rdata = r_b;   8'h1C: rdata = r_m;   8'h20: rdata = r_n;   8'h24: rdata = r_fl;
        8'h28: rdata = c_cyc; 8'h2C: rdata = c_rd;  8'h30: rdata = c_wr;  8'h34: rdata = c_act;
        8'h38: rdata = c_conf; 8'h3C: rdata = c_ref; 8'h40: rdata = c_mac; 8'h44: rdata = c_pops;
        8'h48: rdata = c_pbytes;
        8'h4C: rdata = {MBS, 8'd16, 8'd32};
        8'h50: rdata = {14'd0, 1'b1, ZH, 8'd3, NCH[7:0]};   // generation 3: + 2:4 sparse INT4, bit17 batch mode
        8'h54: rdata = r_bt;  8'h58: rdata = sr_idle; 8'h5C: rdata = c_sr;  8'h60: rdata = c_srx;
        default: rdata = 32'd0;
    endcase

    // ------------------------------------------------------------------ engine SRAM
    reg [7:0]         xb  [0:MAXX-1];
    reg signed [31:0] bb  [0:MAXM-1];
    reg signed [63:0] acc [0:MAXA-1];
    reg               anan[0:MAXA-1];

    // ------------------------------------------------------------------ channel state (flattened [channel][...])
    reg               bopen [0:NCH*16-1];
    reg [15:0]        brow  [0:NCH*16-1];
    reg [63:0]        brdy  [0:NCH*16-1];
    reg [63:0]        bpre  [0:NCH*16-1];
    reg [63:0]        fw    [0:NCH*4-1];       // last 4 activates per channel (tFAW)
    reg [2:0]         fawn  [0:NCH-1];
    reg [63:0]        nref  [0:NCH-1];
    reg [63:0]        rend  [0:NCH-1];
    reg               inr   [0:NCH-1];
    reg [9:0]         cred  [0:NCH-1];          // data-rate credit
    // per-channel command FIFO
    reg [25:0]        qa    [0:NCH*QD-1];
    reg [31:0]        qi    [0:NCH*QD-1];       // x/bias/y: burst number; W: row
    reg [31:0]        qj    [0:NCH*QD-1];       // W: burst within the row
    reg [1:0]         qk    [0:NCH*QD-1];       // 0 x, 1 bias, 2 W, 3 write y
    reg [4:0]         qh    [0:NCH-1];
    reg [5:0]         qn    [0:NCH-1];
    // per-channel read pipeline
    reg               pv    [0:NCH*RL-1];
    reg [25:0]        pa    [0:NCH*RL-1];
    reg [31:0]        pi    [0:NCH*RL-1];
    reg [31:0]        pj    [0:NCH*RL-1];
    reg [1:0]         pk    [0:NCH*RL-1];
    // per-channel PIM state
    reg [31:0]        gbc   [0:NCH-1];          // x bursts broadcast into this channel's PIM buffer
    reg [31:0]        gpg   [0:NCH-1];          // next page (relative)
    reg [31:0]        gq    [0:NCH-1];          // pages in the running group
    reg               gw    [0:NCH-1];          // group running
    reg [63:0]        gend  [0:NCH-1];
    reg [63:0]        gnx   [0:NCH-1];          // earliest issue of the next group
    reg [63:0]        gendp [0:NCH-1];          // end of the previous group (read-outs in order)

    reg [63:0] now, t0, mx, cyc, ta, tx;
    reg [3:0]  ph;                              // 0 idle 1 load x/bias 2 W stream 4 PIM 5 write y 6 finish
    reg [31:0] nx, nbias, nbr, nout, rowb, iss, send, fin, wi, wj, pg0, npg;
    reg        w4, w4s;

    integer c, d, k, l, s, bi, bk, hb, z;
    reg [25:0] a, h;
    reg        ok, actd, hit, fok, dok;
    reg [15:0] rw, hr;
    reg [31:0] off, rowi, inr_, cnt, lastrow, nrows, ob, qq;
    reg signed [63:0] dsum;
    reg [64:0] dres;
    reg [63:0] wd;

    // ------------------------------------------------------------------ channel model
    task do_act(input integer ch, input integer b, input [15:0] r);
        begin
            if (bopen[b] && brow[b] != r) c_conf = c_conf + 1;
            brdy[b] = now + (bopen[b] ? tRP : 0) + tRCD;
            bpre[b] = now + (bopen[b] ? tRP : 0) + tRAS;
            bopen[b] = 1'b1; brow[b] = r;
            fw[ch*4+3] = fw[ch*4+2]; fw[ch*4+2] = fw[ch*4+1]; fw[ch*4+1] = fw[ch*4]; fw[ch*4] = now;
            if (fawn[ch] < 4) fawn[ch] = fawn[ch] + 1;
            c_act = c_act + 1;
        end
    endtask
    function [3:0] bank_of(input [25:0] ad); bank_of = ad[PGS +: 4]; endfunction
    function [15:0] row_of(input [25:0] ad); row_of = ad >> (PGS + 4); endfunction
    // one clock of channel ch: the head command (RD/WR) or one activate (head page, else the next page of the channel)
    task chan(input integer ch, input [25:0] ad, input rwe, output acc_ok);
        begin
            acc_ok = 1'b0; actd = 1'b0;
            if (!inr[ch]) begin
                bk = bank_of(ad); rw = row_of(ad); bi = ch * 16 + bk;
                hit = bopen[bi] && brow[bi] == rw;
                fok = (fawn[ch] < 4) || (now >= fw[ch*4+3] + tFAW);
                if (hit && now >= brdy[bi] && cred[ch] >= CCOST) begin
                    cred[ch] = cred[ch] - CCOST;
                    acc_ok = 1'b1;
                    if (rwe && bpre[bi] < now + tWRX) bpre[bi] = now + tWRX;
                end else if (!hit && now >= brdy[bi] && now >= bpre[bi] && fok) begin
                    do_act(ch, bi, rw); actd = 1'b1;
                end
                if (!actd) begin
                    h = (((ad >> PGS) + 26'd1) << PGS) | (ad & (((26'd1 << CB) - 1) << 5));
                    hb = ch * 16 + bank_of(h); hr = row_of(h);
                    fok = (fawn[ch] < 4) || (now >= fw[ch*4+3] + tFAW);
                    if (bank_of(h) != bk && !(bopen[hb] && brow[hb] == hr) && now >= brdy[hb] && now >= bpre[hb] && fok)
                        do_act(ch, hb, hr);
                end
            end
        end
    endtask

    // ------------------------------------------------------------------ arithmetic (generation 1 + INT4)
    function signed [31:0] dec8(input [7:0] v);
        reg [31:0] mag;
        begin
            mag = (v[6:3] == 4'd0) ? {29'd0, v[2:0]} : ({28'd0, 1'b1, v[2:0]} << (v[6:3] - 4'd1));
            dec8 = v[7] ? -$signed(mag) : $signed(mag);
        end
    endfunction
    // one 32-byte weight burst at wa against x starting at xoff: {NaN seen, exact 64-bit sum}
    function [64:0] dotb(input [25:0] wa, input [31:0] xbase, input [31:0] xoff);
        integer e;
        reg [63:0] w;
        reg [7:0]  wb8, xb8;
        reg [3:0]  nib;
        reg signed [63:0] sm, qa8, qb8;
        reg nan;
        reg [255:0] bu; reg [7:0] vb; reg [3:0] pb;
        begin
            sm = 0; nan = 1'b0;
            if (r_fl[13]) begin
                // 2:4 sparse INT4: 10 units of 8 weights (2 value bytes + 1 position byte) = 80 weights per burst
                for (e = 0; e < 20; e = e + 1) begin                       // e = group of 4 weights
                    if (xoff + e * 4 < r_n) begin
                        bu = {mem[(wa >> 3) + 3], mem[(wa >> 3) + 2], mem[(wa >> 3) + 1], mem[wa >> 3]};
                        vb = bu[8 * (3 * (e / 2) + e % 2) +: 8];
                        pb = bu[8 * (3 * (e / 2) + 2) + 4 * (e % 2) +: 4];
                        sm = sm + $signed({{60{vb[3]}}, vb[3:0]}) * $signed({{56{xb[xbase+xoff+e*4+pb[1:0]][7]}}, xb[xbase+xoff+e*4+pb[1:0]]})
                                + $signed({{60{vb[7]}}, vb[7:4]}) * $signed({{56{xb[xbase+xoff+e*4+pb[3:2]][7]}}, xb[xbase+xoff+e*4+pb[3:2]]});
                    end
                end
            end else if (r_fl[12]) begin
                for (e = 0; e < 64; e = e + 1) begin
                    if (e % 16 == 0) w = mem[(wa >> 3) + e / 16];
                    wb8 = w[8*((e/2)%8) +: 8]; nib = e[0] ? wb8[7:4] : wb8[3:0];
                    sm = sm + $signed({{60{nib[3]}}, nib}) * $signed({{56{xb[xbase+xoff+e][7]}}, xb[xbase+xoff+e]});
                end
            end else begin
                for (e = 0; e < 32; e = e + 1) begin
                    if (e % 8 == 0) w = mem[(wa >> 3) + e / 8];
                    wb8 = w[8*(e%8) +: 8]; xb8 = xb[xbase + xoff + e];
                    if (r_fl[11]) begin
                        if (wb8[6:0] == 7'h7F || xb8[6:0] == 7'h7F) nan = 1'b1;
                        qa8 = dec8(wb8); qb8 = dec8(xb8);
                        sm = sm + qa8 * qb8;
                    end else
                        sm = sm + $signed(wb8) * $signed(xb8);
                end
            end
            dotb = {nan, sm};
        end
    endfunction
    function integer msb64(input [63:0] v);
        integer e;
        begin msb64 = -1; for (e = 0; e < 64; e = e + 1) if (v[e]) msb64 = e; end
    endfunction
    function [31:0] f32(input signed [63:0] S, input [4:0] sh);
        reg [63:0] av, m, rem, half;
        integer p, e;
        begin
            if (S == 0) f32 = 32'd0;
            else begin
                av = S[63] ? -S : S; p = msb64(av); e = p - 18 - sh + 127;
                if (p > 23) begin
                    m = av >> (p - 23); rem = av & ((64'd1 << (p - 23)) - 1); half = 64'd1 << (p - 24);
                    if (rem > half || (rem == half && m[0])) m = m + 1;
                    if (m == 64'h100_0000) begin m = m >> 1; e = e + 1; end
                end else m = av << (23 - p);
                f32 = {S[63], e[7:0], m[22:0]};
            end
        end
    endfunction
    function [7:0] f8(input signed [63:0] S, input [4:0] sh);
        reg [63:0] av, m, rem, half;
        integer p, eu, r;
        reg [6:0] mag;
        begin
            if (S == 0) f8 = 8'd0;
            else begin
                av = S[63] ? -S : S; p = msb64(av); eu = p - 18 - sh;
                if (eu >= -6) begin
                    if (p > 3) begin
                        m = av >> (p - 3); rem = av & ((64'd1 << (p - 3)) - 1); half = 64'd1 << (p - 4);
                        if (rem > half || (rem == half && m[0])) m = m + 1;
                        if (m == 64'd16) begin m = 64'd8; eu = eu + 1; end
                    end else m = av << (3 - p);
                    if (eu + 7 > 15 || (eu + 7 == 15 && m[2:0] == 3'd7)) mag = 7'h7E;
                    else mag = {eu[3:0] + 4'd7, m[2:0]};
                end else begin
                    r = 9 + sh;
                    m = av >> r; rem = av & ((64'd1 << r) - 1); half = 64'd1 << (r - 1);
                    if (rem > half || (rem == half && m[0])) m = m + 1;
                    mag = m[6:0];
                end
                f8 = (mag == 7'd0) ? 8'd0 : {S[63], mag};
            end
        end
    endfunction
    function [7:0] sat8(input signed [31:0] v);
        sat8 = (v > 127) ? 8'd127 : (v < -128) ? 8'h80 : v[7:0];
    endfunction
    function signed [31:0] post(input integer row);
        reg signed [31:0] v;
        begin
            v = acc[row][31:0] + (r_fl[10] ? bb[row % r_m] : 32'sd0);
            if (r_fl[4:0] != 0) v = (v + (32'sd1 <<< (r_fl[4:0] - 1))) >>> r_fl[4:0];
            if (r_fl[9] && v < 0) v = 0;
            post = v;
        end
    endfunction
    function [31:0] fp32out(input integer row);
        fp32out = anan[row] ? 32'h7FC0_0000 : f32((r_fl[9] && acc[row] < 0) ? 64'sd0 : acc[row], r_fl[4:0]);
    endfunction
    function [7:0] fp8out(input integer row);
        fp8out = anan[row] ? 8'h7F : f8((r_fl[9] && acc[row] < 0) ? 64'sd0 : acc[row], r_fl[4:0]);
    endfunction
    // output burst number o (8 rows of 32-bit or 32 rows of 8-bit)
    function [255:0] yburst(input [31:0] o);
        integer e;
        reg [255:0] v;
        begin
            v = 0;
            for (e = 0; e < 32; e = e + 1)
                if (r_fl[8]) v[8*e +: 8] = r_fl[11] ? fp8out(o * 32 + e) : sat8(post(o * 32 + e));
            for (e = 0; e < 8; e = e + 1)
                if (!r_fl[8]) v[32*e +: 32] = r_fl[11] ? fp32out(o * 8 + e) : post(o * 8 + e);
            yburst = v;
        end
    endfunction

    reg [1023:0] npxf;
    reg [63:0]   fseed, fz;
    initial begin : init
        integer e;
        for (e = 0; e < MW; e = e + 1) mem[e] = 64'd0;
        if ($value$plusargs("npxhex=%s", npxf)) $readmemh(npxf, mem);
`ifndef SYNTHESIS
        // simulation only: +npxfill=<seed> fills the memory with splitmix64 words (tools/llm_ref.py makes the same)
        if ($value$plusargs("npxfill=%d", fseed)) for (z = 0; z < MW; z = z + 1) begin
            fz = fseed + (z + 1) * 64'h9E37_79B9_7F4A_7C15;
            fz = (fz ^ (fz >> 30)) * 64'hBF58_476D_1CE4_E5B9;
            fz = (fz ^ (fz >> 27)) * 64'h94D0_49BB_1331_11EB;
            mem[z] = fz ^ (fz >> 31);
        end
`endif
    end

    reg [255:0] yb;
    always @(posedge clk) begin
        if (rst) begin
            run = 0; done = 0; err = 0; pim = 0; now = 0; ph = 0;
            r_bt = 1; nbt = 1; sr_idle = 2000; c_sr = 0; c_srx = 0; idle = 0; srm = 0;
            r_w = 32'h6000_0000; r_ws = 0; r_x = 0; r_y = 0; r_b = 0; r_m = 0; r_n = 0; r_fl = 0;
            c_cyc = 0; c_rd = 0; c_wr = 0; c_act = 0; c_conf = 0; c_ref = 0; c_mac = 0; c_pops = 0; c_pbytes = 0;
            for (k = 0; k < NCH * 16; k = k + 1) begin bopen[k] = 0; brow[k] = 0; brdy[k] = 0; bpre[k] = 0; end
            for (k = 0; k < NCH * RL; k = k + 1) pv[k] = 0;
            for (c = 0; c < NCH; c = c + 1) begin
                fawn[c] = 0; inr[c] = 0; qh[c] = 0; qn[c] = 0; gw[c] = 0; cred[c] = CCOST;
                // all channels refresh together: the dispatcher sends bursts in order, so one channel in refresh
                // would stall all of them (staggered refresh measured: 61% of the time one channel was refreshing)
                nref[c] = tREFI;
                for (k = 0; k < 4; k = k + 1) fw[c*4+k] = 0;
            end
        end else begin
            now = now + 1;
            // ---------------------------------------------- CPU side
            if (xp_we) mem[xp_addr[3 +: MAW]] = xp_wdata;
            // ---------------------------------------------- self-refresh: enter after sr_idle idle clocks
            if (run || xp_we || (sel && wstrb != 0)) idle = 0; else if (idle != 32'hFFFF_FFFF) idle = idle + 1;
            if (srm && xp_we) begin                                   // a CPU write wakes the memory
                srm = 0; c_srx = c_srx + 1;
                for (c = 0; c < NCH; c = c + 1) begin inr[c] = 1; rend[c] = now + tXSR; nref[c] = now + tXSR + tREFI; end
            end
            if (!srm && !run && sr_idle != 0 && idle >= sr_idle) begin
                ok = 1'b1;
                for (c = 0; c < NCH; c = c + 1) if (inr[c] || gw[c] || qn[c] != 0) ok = 1'b0;
                if (ok) begin srm = 1; for (k = 0; k < NCH * 16; k = k + 1) bopen[k] = 0; end
            end
            if (srm) c_sr = c_sr + 1;
            if (sel && wstrb != 0) case (addr)
                8'h54: r_bt = wdata;
                8'h58: sr_idle = wdata;
                8'h08: r_w = wdata;  8'h0C: r_ws = wdata; 8'h10: r_x = wdata; 8'h14: r_y = wdata;
                8'h18: r_b = wdata;  8'h1C: r_m = wdata;  8'h20: r_n = wdata; 8'h24: r_fl = wdata;
                8'h00: if (wdata[0] && !run) begin
                    pim = wdata[1]; done = 0; err = 0;
                    w4 = r_fl[12];
                    w4s = r_fl[13];
                    rowb = w4s ? (r_n + 79) / 80 * 32 : w4 ? r_n / 2 : r_n;
                    if (r_n == 0 || r_n > MAXN || ((w4 && !r_fl[13]) ? r_n[5:0] != 0 : r_n[4:0] != 0) || r_m == 0 || r_m > MAXM ||
                        (r_fl[8] ? r_m[4:0] != 0 : r_m[2:0] != 0) || r_ws < rowb || r_ws[4:0] != 0 ||
                        r_x[4:0] != 0 || r_y[4:0] != 0 || (r_fl[10] && r_b[4:0] != 0) || r_w[4:0] != 0 ||
                        r_w[31:26] != 6'h18 || r_x[31:26] != 6'h18 || r_y[31:26] != 6'h18 ||
                        (r_fl[10] && r_b[31:26] != 6'h18) ||
                        (r_fl[11] && (r_fl[10] || r_fl[12])) || (r_fl[13] && !r_fl[12]) ||
                        (pim && !HASPIM) || r_bt == 0 || r_bt > MAXB || r_bt * r_n > MAXX || r_bt * r_m > MAXA ||
                        (r_bt > 1 && (pim || r_fl[13]))) begin
                        err = 1; done = 1;
                    end else begin
                        run = 1; t0 = now;
                        c_rd = 0; c_wr = 0; c_act = 0; c_conf = 0; c_pops = 0; c_pbytes = 0; c_ref = 0;
                        for (c = 0; c < NCH; c = c + 1) if (inr[c]) c_ref = c_ref + 1;
                        if (srm) begin                                // leave self-refresh: tXSR before the first command
                            srm = 0; c_srx = c_srx + 1;
                            for (c = 0; c < NCH; c = c + 1) begin inr[c] = 1; rend[c] = now + tXSR; nref[c] = now + tXSR + tREFI; end
                        end
                        nbt = r_bt;
                        c_mac = nbt * (r_fl[13] ? r_m * r_n / 2 : r_m * r_n);   // 2:4 sparse: half the multiplies
                        nx = nbt * r_n / 32; nbias = r_fl[10] ? r_m / 8 : 0; nbr = rowb / 32;
                        nout = nbt * (r_fl[8] ? r_m / 32 : r_m / 8);
                        for (k = 0; k < nbt * r_m; k = k + 1) begin acc[k] = 0; anan[k] = 1'b0; end
                        iss = 0; fin = 0; send = nx + nbias; wi = 0; wj = 0;
                        pg0 = r_w[25:0] >> PGS;
                        npg = ((r_w[25:0] + (r_m - 1) * r_ws + rowb - 1) >> PGS) - pg0 + 1;
                        for (c = 0; c < NCH; c = c + 1) begin gbc[c] = 0; gpg[c] = 0; gw[c] = 0; gnx[c] = 0; end
                        ph = 1;
                    end
                end
                default: ;
            endcase

            // ---------------------------------------------- refresh (per channel; postponed while a PIM group runs)
            for (c = 0; c < NCH; c = c + 1) begin
                if (srm) nref[c] = now + tREFI;                            // the DRAM refreshes itself
                else if (!inr[c] && now >= nref[c] && !gw[c]) begin
                    inr[c] = 1; rend[c] = now + tRP + tRFC; nref[c] = nref[c] + tREFI;
                    for (k = 0; k < 16; k = k + 1) bopen[c*16+k] = 0;
                    if (run) c_ref = c_ref + 1;
                end
                if (inr[c] && now >= rend[c]) inr[c] = 0;
            end

            // ---------------------------------------------- read responses (any order between channels)
            for (c = 0; c < NCH; c = c + 1) begin
                s = c * RL + RL - 1;
                if (pv[s]) begin
                    if (pk[s] == 0) begin
                        for (k = 0; k < 4; k = k + 1) begin
                            wd = mem[(pa[s] >> 3) + k];
                            for (l = 0; l < 8; l = l + 1) xb[pi[s] * 32 + k * 8 + l] = wd[8*l +: 8];
                        end
                    end else if (pk[s] == 1) begin
                        for (k = 0; k < 4; k = k + 1) begin
                            wd = mem[(pa[s] >> 3) + k];
                            bb[pi[s] * 8 + 2 * k] = wd[31:0]; bb[pi[s] * 8 + 2 * k + 1] = wd[63:32];
                        end
                    end else begin
                        for (z = 0; z < nbt; z = z + 1) begin             // every batch vector uses this burst
                            dres = dotb(pa[s], z * r_n, pj[s] * (w4s ? 80 : w4 ? 64 : 32));
                            acc[z * r_m + pi[s]] = acc[z * r_m + pi[s]] + $signed(dres[63:0]);
                            if (dres[64]) anan[z * r_m + pi[s]] = 1'b1;
                        end
                    end
                    fin = fin + 1;
                end
                for (k = RL - 1; k > 0; k = k - 1) begin
                    pv[c*RL+k] = pv[c*RL+k-1]; pa[c*RL+k] = pa[c*RL+k-1]; pi[c*RL+k] = pi[c*RL+k-1];
                    pj[c*RL+k] = pj[c*RL+k-1]; pk[c*RL+k] = pk[c*RL+k-1];
                end
                pv[c*RL] = 0;
            end

            // ---------------------------------------------- channels: one command each per clock (rate-limited)
            for (c = 0; c < NCH; c = c + 1) if (cred[c] < CCOST) cred[c] = cred[c] + CGAIN;
            for (c = 0; c < NCH; c = c + 1) if (qn[c] != 0) begin
                s = c * QD + qh[c];
                chan(c, qa[s], qk[s] == 3, ok);
                if (ok) begin
                    if (qk[s] == 3) begin
                        yb = yburst(qi[s]);
                        for (k = 0; k < 4; k = k + 1) mem[(qa[s] >> 3) + k] = yb[64*k +: 64];
                        c_wr = c_wr + 32; fin = fin + 1;
                    end else begin
                        pv[c*RL] = 1; pa[c*RL] = qa[s]; pi[c*RL] = qi[s]; pj[c*RL] = qj[s]; pk[c*RL] = qk[s];
                        c_rd = c_rd + 32;
                    end
                    qh[c] = (qh[c] + 1) % QD; qn[c] = qn[c] - 1;
                end
            end

            // ---------------------------------------------- engine
            if (run && ce) case (ph)
                1, 2, 5: begin
                    // dispatcher: up to NCH bursts per clock, in order, into the per-channel FIFOs
                    // (the MAC array, MACCLK per clock, is never the limit: B x weights per burst x NCH <= 16 x 64 x 16)
                    dok = 1'b1;
                    for (d = 0; d < NCH; d = d + 1) if (dok && iss < send) begin
                        if (ph == 1) begin
                            if (iss < nx) begin a = r_x[25:0] + iss * 32; qq = iss; end
                            else begin a = r_b[25:0] + (iss - nx) * 32; qq = iss - nx; end
                        end else if (ph == 2) a = r_w[25:0] + wi * r_ws + wj * 32;
                        else begin a = r_y[25:0] + iss * 32; qq = iss; end
                        c = (a >> 5) & (NCH - 1);
                        if (qn[c] < QD) begin
                            s = c * QD + (qh[c] + qn[c]) % QD;
                            qa[s] = a;
                            if (ph == 2) begin
                                qi[s] = wi; qj[s] = wj; qk[s] = 2;
                                if (wj == nbr - 1) begin wj = 0; wi = wi + 1; end else wj = wj + 1;
                            end else begin
                                qi[s] = qq; qj[s] = 0; qk[s] = (ph == 5) ? 3 : (iss < nx) ? 0 : 1;
                            end
                            qn[c] = qn[c] + 1; iss = iss + 1;
                        end else dok = 1'b0;
                    end
                    if (fin == send) begin
                        // every burst of the stage done: load -> W stream (or PIM) -> write y -> finish
                        iss = 0; fin = 0;
                        if (ph == 1) begin
                            if (pim) ph = 4;
                            else begin ph = 2; send = r_m * nbr; end
                        end else if (ph == 2) begin ph = 5; send = nout; end
                        else ph = 6;
                    end
                end
                4: begin                                                  // PIM, every channel independently
                    cnt = 0;
                    for (c = 0; c < NCH; c = c + 1) begin
                        if (gbc[c] < nx) begin                            // x into the channel's PIM buffer
                            if (!inr[c]) begin gbc[c] = gbc[c] + 1; c_wr = c_wr + 32; end
                        end else begin
                            fok = 1'b0;
                            if (gw[c] && now >= gend[c]) begin gw[c] = 0; fok = 1'b1; end   // last issued group finished
                            if (gpg[c] < npg && !inr[c] && (r_fl[14] ? (!gw[c] && !fok) : now >= gnx[c])) begin
                                qq = (npg - gpg[c] > 16) ? 16 : npg - gpg[c];
                                // rows that get a partial sum (8 bytes each, sent back over the channel)
                                nrows = 0;
                                for (k = 0; k < qq; k = k + 1) begin
                                    lastrow = 32'hFFFF_FFFF;
                                    for (l = 0; l < 64; l = l + 1) begin
                                        a = ((pg0 + gpg[c] + k) << PGS) | (l << (CB + 5)) | (c << 5);
                                        off = a - r_w[25:0];
                                        if (a >= r_w[25:0] && off < r_m * r_ws && off % r_ws < rowb) begin
                                            rowi = off / r_ws;
                                            if (rowi != lastrow) begin nrows = nrows + 1; lastrow = rowi; end
                                        end
                                    end
                                end
                                ob = (nrows * 8 + 31) / 32;
                                mx = now;
                                for (k = 0; k < 16; k = k + 1) if (bpre[c*16+k] > mx) mx = bpre[c*16+k];
                                // upper bound of this group's end (refresh must not cut it)
                                cyc = mx + tRP + ((qq - 1) / 4) * tFAW + tRCD + PIMC + RL + 2 + ob;
                                if (gw[c] && gend[c] + ob > cyc) cyc = gend[c] + ob;
                                if (cyc + 2 < nref[c]) begin                  // else: refresh first, then retry
                                    if (r_fl[14]) begin
                                        // generation-3 timing: one group at a time, after the previous one's read-out
                                        for (k = 0; k < qq; k = k + 1) begin
                                            bi = c * 16 + ((pg0 + gpg[c] + k) & 15);
                                            bopen[bi] = 1; brow[bi] = (pg0 + gpg[c] + k) >> 4;
                                            bpre[bi] = mx + tRP + (k / 4) * tFAW + tRAS;
                                            if (bpre[bi] < cyc - RL - 2 - ob) bpre[bi] = cyc - RL - 2 - ob;
                                            brdy[bi] = mx + tRP + (k / 4) * tFAW + tRCD;
                                        end
                                        gend[c] = cyc; gnx[c] = cyc;
                                    end else begin
                                        // overlapped: precharge + activate (tFAW window) as soon as the banks finish
                                        // their column operations; the column operations start, in lockstep, when the
                                        // last bank of the group is open; read-outs stay in order on the channel
                                        tx = 0;
                                        for (k = 0; k < qq; k = k + 1) begin
                                            bi = c * 16 + ((pg0 + gpg[c] + k) & 15);
                                            ta = ((bpre[bi] > now) ? bpre[bi] : now) + (bopen[bi] ? tRP : 0);
                                            if (fawn[c] >= 4 && ta < fw[c*4+3] + tFAW) ta = fw[c*4+3] + tFAW;
                                            if (fawn[c] != 0 && ta < fw[c*4]) ta = fw[c*4];
                                            fw[c*4+3] = fw[c*4+2]; fw[c*4+2] = fw[c*4+1]; fw[c*4+1] = fw[c*4]; fw[c*4] = ta;
                                            if (fawn[c] < 4) fawn[c] = fawn[c] + 1;
                                            if (ta + tRCD > tx) tx = ta + tRCD;
                                        end
                                        for (k = 0; k < qq; k = k + 1) begin
                                            bi = c * 16 + ((pg0 + gpg[c] + k) & 15);
                                            bopen[bi] = 1; brow[bi] = (pg0 + gpg[c] + k) >> 4;
                                            brdy[bi] = tx; bpre[bi] = tx + PIMC;
                                        end
                                        gend[c] = tx + PIMC + RL + 2 + ob;
                                        if (gw[c] && gend[c] < gendp[c] + ob) gend[c] = gendp[c] + ob;
                                        gnx[c] = now + 1;
                                    end
                                    gendp[c] = gend[c];
                                    for (k = 0; k < qq; k = k + 1) begin
                                        // the banks' MAC units: 64 column operations on this page
                                        for (l = 0; l < 64; l = l + 1) begin
                                            a = ((pg0 + gpg[c] + k) << PGS) | (l << (CB + 5)) | (c << 5);
                                            off = a - r_w[25:0];
                                            if (a >= r_w[25:0] && off < r_m * r_ws) begin
                                                rowi = off / r_ws; inr_ = off % r_ws;
                                                if (inr_ < rowb) begin
                                                    dres = dotb(a, 0, w4s ? inr_ / 32 * 80 : w4 ? inr_ * 2 : inr_);
                                                    acc[rowi] = acc[rowi] + $signed(dres[63:0]);
                                                    if (dres[64]) anan[rowi] = 1'b1;
                                                    c_pbytes = c_pbytes + 32;
                                                end
                                            end
                                        end
                                    end
                                    c_act = c_act + qq; c_pops = c_pops + qq * 64; c_rd = c_rd + ob * 32;
                                    gpg[c] = gpg[c] + qq; gw[c] = 1;
                                end
                            end
                        end
                        if (gbc[c] == nx && gpg[c] >= npg && !gw[c]) cnt = cnt + 1;
                    end
                    if (cnt == NCH) begin ph = 5; iss = 0; fin = 0; send = nout; end
                end
                6: begin c_cyc = now - t0 + 10; run = 0; done = 1; ph = 0; end
                default: ;
            endcase
        end
    end
endmodule
`endif
`endif
