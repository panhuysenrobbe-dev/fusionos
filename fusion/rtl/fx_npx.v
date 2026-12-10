`timescale 1ns/1ps
// ============================================================================
//  fx_npx.v — DEEPX-style NPU subsystem: dedicated LPDDR5X memory channel + hardwired INT8 GEMV engine
//             (+ processing-in-memory GEMV with -DPIM_SIM)
//
//  Principles taken from DEEPX (DX-M1): the NPU has its own DRAM channel next to it and a small SRAM, instead
//  of sharing the application processor's memory or relying on a large on-chip SRAM. Processing in memory
//  (PIM) follows SK hynix AiM / Samsung HBM-PIM (DEEPX itself does not use PIM): a MAC unit per DRAM bank.
//
//  y[M] = requant( W[M x N] (int8) . x[N] (int8) + bias[M] (int32) )
//
//  Memory: the NPU channel's DRAM, 0x6000_0000 - 0x63FF_FFFF (64 MB modelled; a phone would fit 2-8 GB).
//  CPUs and the DMA engine reach it through the crossbar (uncached, for loading weights and reading results);
//  the GEMV engine reaches it through its own channel and controller, never through the crossbar.
//
//  LPDDR5X channel model (behavioural timing model of controller + DRAM; no PHY):
//    x32 channel at 8533 MT/s = 34.1 GB/s, modelled as one 32-byte burst per 1 GHz clock (32 GB/s)
//    16 banks, 2 KB pages; address map [row | bank (4) | column (6) | 32-byte burst (5)]
//    tRCD 18, tRP 18, tRAS 42, tFAW 20 (4 activates), read latency 28 (RL + PHY + controller), write
//    recovery 42 (WL + tWR), all-bank refresh every 3906 clocks taking tRP + tRFC (280) — clocks = ns
//    open-page policy, in-order requests, next-page activation ahead of the stream (one ACT + one RD/WR per clock)
//  GEMV engine (hardwired, normal mode): 32 INT8 MAC lanes, one burst of weights per clock = matches the channel
//    (GEMV uses each weight once, so it is memory bound: more lanes would only wait)
//    x (up to 4096 bytes) and bias (up to 4096 int32) sit in engine SRAM; y is accumulated in int32
//  PIM mode (-DPIM_SIM, CTRL bit 1): every bank has 32 INT8 MAC lanes at its column I/O; x is broadcast once into a
//    global buffer; per step all 16 banks open one page each (tFAW-limited), then 64 column operations (tCCD = 2)
//    run in all banks at once, and 16 partial sums (64 bytes) come back over the channel. Weight layout for PIM:
//    W 2 KB aligned and the row stride a multiple of 2 KB (each matrix row starts on its own page).
//
//  Registers (0x1000_5000):
//    00 CTRL     write: bit0 start, bit1 PIM mode
//    04 STATUS   bit0 busy, bit1 done, bit2 error (bad parameters), bit3 PIM available (built with PIM_SIM)
//    08 W_ADDR   0C W_STRIDE (bytes)   10 X_ADDR   14 Y_ADDR   18 B_ADDR   1C M   20 N
//    24 FLAGS    [4:0] right shift (rounded; FP8: scale by 2^-shift), bit8 8-bit output (int8 saturating / FP8 E4M3
//                saturating to +-448), bit9 ReLU, bit10 add int32 bias (int8 only), bit11 FP8 E4M3 inputs (FP32 or FP8 out)
//    28 CYCLES   2C RD_BYTES (over the channel)   30 WR_BYTES   34 ACTIVATES   38 PAGE_CONFLICTS
//    3C REFRESHES   40 MACS (M*N)   44 PIM_COLUMN_OPS (bank x column)   48 PIM_BYTES (read inside the banks)
//    4C CONFIG   [7:0] MAC lanes, [15:8] banks, [31:16] memory MB
//  Limits: N multiple of 32, <= 4096; M <= 4096 and a multiple of 8 (int32 out) or 32 (int8 out).
// ============================================================================
module fx_npx #(
    parameter MW   = 8388608,          // memory in 64-bit words (64 MB)
    parameter MAXN = 4096,
    parameter MAXM = 4096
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
    output wire        busy
);
    localparam MAW = $clog2(MW);
    localparam [63:0] tRCD = 18, tRP = 18, tRAS = 42, tFAW = 20, tWRX = 42, tREFI = 3906, tRFC = 280, tCCD = 2;
    localparam RL = 28;
`ifdef PIM_SIM
    localparam [0:0] HASPIM = 1'b1;
`else
    localparam [0:0] HASPIM = 1'b0;
`endif
    localparam [15:0] MBS = MW / 131072;          // memory size in MB

    reg [63:0] mem [0:MW-1];
    assign xp_rdata = mem[xp_addr[3 +: MAW]];

    // ------------------------------------------------------------------ registers
    reg [31:0] r_w, r_ws, r_x, r_y, r_b, r_m, r_n, r_fl;
    reg        run, done, err, pim;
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
        default: rdata = 32'd0;
    endcase

    // ------------------------------------------------------------------ engine + channel model state
    reg [7:0]         xb [0:MAXN-1];          // x vector (engine SRAM)
    reg signed [31:0] bb [0:MAXM-1];          // bias
    reg signed [63:0] acc [0:MAXM-1];         // accumulators (int8: exact int32 sums; fp8: exact sums in 2^-18 units)
    reg               anan [0:MAXM-1];        // fp8: a NaN reached this row
    reg               bopen [0:15];
    reg [10:0]        brow  [0:15];
    reg [63:0]        brdy  [0:15];           // earliest column command
    reg [63:0]        bpre  [0:15];           // earliest precharge (tRAS, write recovery)
    reg [63:0]        faw0, faw1, faw2, faw3;
    reg [2:0]         fawn;
    reg [63:0]        now, next_ref, ref_end, t0, gend;
    reg               in_ref;
    reg               pv [0:RL-1];
    reg [31:0]        pa [0:RL-1];
    reg [1:0]         pk [0:RL-1];

    // stream position
    reg [3:0]  ph;                            // 0 idle 1 read stream 2 wait reads 3 pim gb 4 pim groups 5 write y 6 finish
    reg [31:0] nx, nbias, nw, nout;           // bursts per part
    reg [31:0] iss, rsp, gbk, grp, ngrp, ppr, nch, oi;
    reg [31:0] wi, wj, ri, rj;                // W issue / response position (row, burst)
    reg        gwait;

    integer k, b, l, q;
    reg [25:0] a, h;
    reg        v, we, ok, actd, hit, fok;
    reg [31:0] off, xo, rowi, seg, ch;
    reg signed [63:0] dsum;
    reg [64:0]        dres;
    reg               dnan;
    reg [63:0] wd0, wd1, wd2, wd3, mx;


    task do_act(input integer bk, input [10:0] rw);
        begin
            if (bopen[bk] && brow[bk] != rw) c_conf = c_conf + 1;
            brdy[bk] = now + (bopen[bk] ? tRP : 0) + tRCD;
            bpre[bk] = now + (bopen[bk] ? tRP : 0) + tRAS;
            bopen[bk] = 1'b1; brow[bk] = rw;
            faw3 = faw2; faw2 = faw1; faw1 = faw0; faw0 = now; if (fawn < 4) fawn = fawn + 1;
            c_act = c_act + 1;
        end
    endtask

    // one clock of the channel: try the head request (RD/WR) and one activate (head page or the next page)
    task chan(input rv, input [25:0] ad, input rwe, input [25:0] hint, output acc_ok);
        integer bk, hb;
        reg [10:0] rw, hr;
        begin
            acc_ok = 1'b0; actd = 1'b0;
            if (!in_ref) begin
                bk = ad[14:11]; rw = ad[25:15];
                hit = bopen[bk] && brow[bk] == rw;
                fok = (fawn < 4) || (now >= faw3 + tFAW);
                if (rv && hit && now >= brdy[bk]) begin
                    acc_ok = 1'b1;
                    if (rwe && bpre[bk] < now + tWRX) bpre[bk] = now + tWRX;
                end else if (rv && !hit && now >= brdy[bk] && now >= bpre[bk] && fok) begin
                    do_act(bk, rw); actd = 1'b1;
                end
                fok = (fawn < 4) || (now >= faw3 + tFAW);
                if (!actd && rv) begin
                    hb = hint[14:11]; hr = hint[25:15];
                    if (hb != bk && !(bopen[hb] && brow[hb] == hr) && now >= brdy[hb] && now >= bpre[hb] && fok)
                        do_act(hb, hr);
                end
            end
        end
    endtask

    // FP8 E4M3 (OCP): bias 7, no infinities, S.1111.111 = NaN, max 448, subnormals m/8 * 2^-6.
    // Every E4M3 value is an integer number of 2^-9 units (|q| <= 229376), so a product is an integer number of
    // 2^-18 units and the whole dot product is accumulated exactly in 64 bits; it is rounded once, at the output.
    function signed [31:0] dec8(input [7:0] v);
        reg [31:0] mag;
        begin
            mag = (v[6:3] == 4'd0) ? {29'd0, v[2:0]} : ({28'd0, 1'b1, v[2:0]} << (v[6:3] - 4'd1));
            dec8 = v[7] ? -$signed(mag) : $signed(mag);
        end
    endfunction
    // one burst: 32 lanes; returns {NaN seen, 64-bit exact sum}
    function [64:0] dot32(input [25:0] wa, input [31:0] xoff);
        integer z;
        reg [63:0] w;
        reg [7:0]  wb8, xb8;
        reg signed [63:0] s, qa, qb;
        reg nan;
        begin
            s = 0; nan = 1'b0;
            for (z = 0; z < 32; z = z + 1) begin
                if (z % 8 == 0) w = mem[(wa >> 3) + z / 8];
                wb8 = w[8*(z%8) +: 8]; xb8 = xb[xoff + z];
                if (r_fl[11]) begin
                    if (wb8[6:0] == 7'h7F || xb8[6:0] == 7'h7F) nan = 1'b1;
                    qa = dec8(wb8); qb = dec8(xb8);
                    s = s + qa * qb;
                end else
                    s = s + $signed(wb8) * $signed(xb8);
            end
            dot32 = {nan, s};
        end
    endfunction
    function integer msb64(input [63:0] a);
        integer z;
        begin msb64 = -1; for (z = 0; z < 64; z = z + 1) if (a[z]) msb64 = z; end
    endfunction
    // exact sum (2^-18 units) * 2^-shift -> FP32, round to nearest even (always in the normal range here)
    function [31:0] f32(input signed [63:0] S, input [4:0] sh);
        reg [63:0] a, m, rem, half;
        integer p, e;
        begin
            if (S == 0) f32 = 32'd0;
            else begin
                a = S[63] ? -S : S; p = msb64(a); e = p - 18 - sh + 127;
                if (p > 23) begin
                    m = a >> (p - 23); rem = a & ((64'd1 << (p - 23)) - 1); half = 64'd1 << (p - 24);
                    if (rem > half || (rem == half && m[0])) m = m + 1;
                    if (m == 64'h100_0000) begin m = m >> 1; e = e + 1; end
                end else m = a << (23 - p);
                f32 = {S[63], e[7:0], m[22:0]};
            end
        end
    endfunction
    // exact sum (2^-18 units) * 2^-shift -> FP8 E4M3, round to nearest even, saturating to +-448
    function [7:0] f8(input signed [63:0] S, input [4:0] sh);
        reg [63:0] a, m, rem, half;
        integer p, eu, r;
        reg [6:0] mag;
        begin
            if (S == 0) f8 = 8'd0;
            else begin
                a = S[63] ? -S : S; p = msb64(a); eu = p - 18 - sh;
                if (eu >= -6) begin                                    // normal: 1 + 3 mantissa bits
                    if (p > 3) begin
                        m = a >> (p - 3); rem = a & ((64'd1 << (p - 3)) - 1); half = 64'd1 << (p - 4);
                        if (rem > half || (rem == half && m[0])) m = m + 1;
                        if (m == 64'd16) begin m = 64'd8; eu = eu + 1; end
                    end else m = a << (3 - p);
                    if (eu + 7 > 15 || (eu + 7 == 15 && m[2:0] == 3'd7)) mag = 7'h7E;
                    else mag = {eu[3:0] + 4'd7, m[2:0]};
                end else begin                                         // subnormal: units of 2^-9
                    r = 9 + sh;
                    m = a >> r; rem = a & ((64'd1 << r) - 1); half = 64'd1 << (r - 1);
                    if (rem > half || (rem == half && m[0])) m = m + 1;
                    mag = m[6:0];                                      // 8 rounds up to the smallest normal (0x08)
                end
                f8 = (mag == 7'd0) ? 8'd0 : {S[63], mag};
            end
        end
    endfunction

    function [7:0] sat8(input signed [31:0] x);
        sat8 = (x > 127) ? 8'd127 : (x < -128) ? 8'h80 : x[7:0];
    endfunction
    function signed [31:0] post(input integer row);
        reg signed [31:0] x;
        begin
            x = acc[row][31:0] + (r_fl[10] ? bb[row] : 32'sd0);
            if (r_fl[4:0] != 0) x = (x + (32'sd1 <<< (r_fl[4:0] - 1))) >>> r_fl[4:0];
            if (r_fl[9] && x < 0) x = 0;
            post = x;
        end
    endfunction

    // FP8 outputs: ReLU clamps negative sums to +0; a NaN input makes the row NaN
    function [31:0] fp32out(input integer row);
        fp32out = anan[row] ? 32'h7FC0_0000 : f32((r_fl[9] && acc[row] < 0) ? 64'sd0 : acc[row], r_fl[4:0]);
    endfunction
    function [7:0] fp8out(input integer row);
        fp8out = anan[row] ? 8'h7F : f8((r_fl[9] && acc[row] < 0) ? 64'sd0 : acc[row], r_fl[4:0]);
    endfunction

    // address of stream burst number n (x, then bias, then W)
    task saddr(input [31:0] n, output [25:0] ad, output [25:0] hn);
        reg [31:0] full;
        begin
            if (n < nx) full = r_x + n * 32;
            else if (n < nx + nbias) full = r_b + (n - nx) * 32;
            else full = r_w + wi * r_ws + wj * 32;
            ad = full[25:0];
            hn = (full[25:0] & ~26'h7FF) + 26'h800;
        end
    endtask

    // simulation: +npxhex=<file> preloads the NPU memory (64-bit words from 0x6000_0000), like weights from flash
    reg [1023:0] npxf;
    reg [63:0]   fseed, fz;
    initial begin : init
        integer z;
        for (z = 0; z < MW; z = z + 1) mem[z] = 64'd0;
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

    always @(posedge clk) begin
        if (rst) begin
            run = 0; done = 0; err = 0; pim = 0; now = 0; next_ref = tREFI; in_ref = 0; fawn = 0; ph = 0;
            r_w = 32'h6000_0000; r_ws = 0; r_x = 0; r_y = 0; r_b = 0; r_m = 0; r_n = 0; r_fl = 0;
            c_cyc = 0; c_rd = 0; c_wr = 0; c_act = 0; c_conf = 0; c_ref = 0; c_mac = 0; c_pops = 0; c_pbytes = 0;
            for (k = 0; k < 16; k = k + 1) begin bopen[k] = 0; brow[k] = 0; brdy[k] = 0; bpre[k] = 0; end
            for (k = 0; k < RL; k = k + 1) pv[k] = 0;
        end else begin
            now = now + 1;
            // ---------------------------------------------- CPU side (crossbar port)
            if (xp_we) mem[xp_addr[3 +: MAW]] = xp_wdata;
            if (sel && wstrb != 0) case (addr)
                8'h08: r_w = wdata;  8'h0C: r_ws = wdata; 8'h10: r_x = wdata; 8'h14: r_y = wdata;
                8'h18: r_b = wdata;  8'h1C: r_m = wdata;  8'h20: r_n = wdata; 8'h24: r_fl = wdata;
                8'h00: if (wdata[0] && !run) begin
                    pim = wdata[1]; done = 0; err = 0;
                    if (r_n == 0 || r_n > MAXN || r_n[4:0] != 0 || r_m == 0 || r_m > MAXM ||
                        (r_fl[8] ? r_m[4:0] != 0 : r_m[2:0] != 0) || r_ws < r_n || r_ws[4:0] != 0 ||
                        r_x[4:0] != 0 || r_y[4:0] != 0 || (r_fl[10] && r_b[4:0] != 0) || r_w[4:0] != 0 ||
                        r_w[31:26] != 6'h18 || r_x[31:26] != 6'h18 || r_y[31:26] != 6'h18 ||
                        (r_fl[10] && r_b[31:26] != 6'h18) ||
                        (r_fl[11] && r_fl[10]) ||                     // no bias in FP8 mode
                        (pim && (!HASPIM || r_ws[10:0] != 0 || r_w[10:0] != 0))) begin
                        err = 1; done = 1;
                    end else begin
                        run = 1; t0 = now;
                        c_rd = 0; c_wr = 0; c_act = 0; c_conf = 0; c_pops = 0; c_pbytes = 0;
                        c_ref = in_ref ? 1 : 0;                         // a refresh already in progress counts
                        c_mac = r_m * r_n;
                        nx = r_n / 32; nbias = r_fl[10] ? r_m / 8 : 0;
                        nw = pim ? 0 : r_m * (r_n / 32);
                        nout = r_fl[8] ? r_m / 32 : r_m / 8;
                        iss = 0; rsp = 0; wi = 0; wj = 0; ri = 0; rj = 0; oi = 0; gbk = 0; grp = 0;
                        ppr = r_ws / 2048; nch = r_m * ppr; ngrp = (nch + 15) / 16; gwait = 0;
                        for (k = 0; k < r_m; k = k + 1) begin acc[k] = 0; anan[k] = 1'b0; end
                        ph = 1;
                    end
                end
                default: ;
            endcase

            // ---------------------------------------------- refresh
            if (!in_ref && now >= next_ref && !(ph == 4 && gwait)) begin
                in_ref = 1; ref_end = now + tRP + tRFC; next_ref = next_ref + tREFI;
                for (k = 0; k < 16; k = k + 1) bopen[k] = 0;
                if (run) c_ref = c_ref + 1;
            end
            if (in_ref && now >= ref_end) in_ref = 0;

            // ---------------------------------------------- read responses (in order)
            if (pv[RL-1]) begin
                if (pk[RL-1] == 0) begin
                    for (k = 0; k < 4; k = k + 1) begin
                        mx = mem[(pa[RL-1] >> 3) + k];
                        for (l = 0; l < 8; l = l + 1) xb[rsp * 32 + k * 8 + l] = mx[8*l +: 8];
                    end
                end else if (pk[RL-1] == 1) begin
                    for (k = 0; k < 4; k = k + 1) begin
                        mx = mem[(pa[RL-1] >> 3) + k];
                        bb[(rsp - nx) * 8 + 2 * k] = mx[31:0]; bb[(rsp - nx) * 8 + 2 * k + 1] = mx[63:32];
                    end
                end else begin
                    dres = dot32(pa[RL-1], rj * 32);
                    acc[ri] = acc[ri] + $signed(dres[63:0]); if (dres[64]) anan[ri] = 1'b1;
                    if (rj == r_n / 32 - 1) begin rj = 0; ri = ri + 1; end else rj = rj + 1;
                end
                rsp = rsp + 1;
            end
            for (k = RL - 1; k > 0; k = k - 1) begin pv[k] = pv[k-1]; pa[k] = pa[k-1]; pk[k] = pk[k-1]; end
            pv[0] = 0;

            // ---------------------------------------------- engine
            if (run) case (ph)
                1: begin                                                  // stream reads: x, bias, W
                    if (iss < nx + nbias + nw) begin
                        saddr(iss, a, h);
                        chan(1'b1, a, 1'b0, h, ok);
                        if (ok) begin
                            pv[0] = 1; pa[0] = {6'd0, a}; pk[0] = (iss < nx) ? 0 : (iss < nx + nbias) ? 1 : 2;
                            c_rd = c_rd + 32;
                            if (iss >= nx + nbias) begin if (wj == r_n / 32 - 1) begin wj = 0; wi = wi + 1; end else wj = wj + 1; end
                            iss = iss + 1;
                        end
                    end else ph = 2;
                end
                2: if (rsp == nx + nbias + nw) begin ph = pim ? 3 : 5; gbk = 0; end
                3: begin                                                  // PIM: x into the global buffer
                    if (!in_ref) begin c_wr = c_wr + 32; gbk = gbk + 1; end
                    if (gbk == nx) begin ph = 4; grp = 0; gwait = 0; end
                end
                4: begin                                                  // PIM: all-bank groups
                    if (!gwait) begin
                        // start a group when no refresh is due before it ends (~300 clocks)
                        if (!in_ref && now + 300 < next_ref) begin
                            mx = now;
                            for (k = 0; k < 16; k = k + 1) if (bpre[k] > mx) mx = bpre[k];
                            q = (nch - grp * 16 > 16) ? 16 : nch - grp * 16;
                            gend = mx + tRP + ((q - 1) / 4) * tFAW + tRCD + 64 * tCCD + RL + 2;
                            for (k = 0; k < q; k = k + 1) begin
                                off = (r_w[25:0] + (grp * 16 + k) * 2048);
                                b = off[14:11];
                                bopen[b] = 1; brow[b] = off[25:15];
                                bpre[b] = mx + tRP + (k / 4) * tFAW + tRAS;
                                if (bpre[b] < gend - RL - 2) bpre[b] = gend - RL - 2;
                                brdy[b] = mx + tRP + (k / 4) * tFAW + tRCD;
                            end
                            c_act = c_act + q;
                            gwait = 1;
`ifndef SYNTHESIS
                            if ($test$plusargs("npxdbg")) $display("NPXDBG group %0d now=%0d mx=%0d gend=%0d next_ref=%0d", grp, now, mx, gend, next_ref);
`endif
                        end
                    end else if (now >= gend) begin                       // the group's results: functional MACs
                        q = (nch - grp * 16 > 16) ? 16 : nch - grp * 16;
                        for (k = 0; k < q; k = k + 1) begin
                            ch = grp * 16 + k; rowi = ch / ppr; seg = ch % ppr;
                            dsum = 0; dnan = 1'b0;
                            for (l = 0; l < 64; l = l + 1) begin
                                xo = seg * 2048 + l * 32;
                                if (xo < r_n) begin
                                    dres = dot32(r_w[25:0] + ch * 2048 + l * 32, xo);
                                    dsum = dsum + $signed(dres[63:0]); if (dres[64]) dnan = 1'b1;
                                end
                            end
                            acc[rowi] = acc[rowi] + dsum; if (dnan) anan[rowi] = 1'b1;
                        end
                        c_pops = c_pops + q * 64; c_pbytes = c_pbytes + q * 2048; c_rd = c_rd + 64;
                        grp = grp + 1; gwait = 0;
                        if (grp == ngrp) begin ph = 5; oi = 0; end
                    end
                end
                5: begin                                                  // write y
                    if (oi < nout) begin
                        a = r_y[25:0] + oi * 32;
                        h = (a & ~26'h7FF) + 26'h800;
                        chan(1'b1, a, 1'b1, h, ok);
                        if (ok) begin
                            for (k = 0; k < 4; k = k + 1) begin
                                if (r_fl[8]) begin
                                    for (l = 0; l < 8; l = l + 1) mx[8*l +: 8] = r_fl[11] ? fp8out(oi * 32 + k * 8 + l)
                                                                                          : sat8(post(oi * 32 + k * 8 + l));
                                end else if (r_fl[11]) begin
                                    mx[31:0] = fp32out(oi * 8 + 2 * k); mx[63:32] = fp32out(oi * 8 + 2 * k + 1);
                                end else begin
                                    mx[31:0] = post(oi * 8 + 2 * k); mx[63:32] = post(oi * 8 + 2 * k + 1);
                                end
                                mem[(a >> 3) + k] = mx;
                            end
                            c_wr = c_wr + 32; oi = oi + 1;
                        end
                    end else begin ph = 6; end
                end
                6: begin c_cyc = now - t0 + 10; run = 0; done = 1; ph = 0;      // + write latency of the last burst
`ifndef SYNTHESIS
                    if ($test$plusargs("npxdbg")) $display("NPXDBG done t0=%0d now=%0d pim=%0d", t0, now, pim);
`endif
                end
                default: ;
            endcase
        end
    end
endmodule
