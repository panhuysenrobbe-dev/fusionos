`timescale 1ns/1ps
// ============================================================================
//  fx_tage.v — TAGE conditional-branch predictor for the Fusion out-of-order core
//
//  Base: 8K x 2-bit bimodal (indexed by PC). Six tagged tables of 1K entries
//  (3-bit counter, 11-bit tag, 2-bit useful) indexed by PC hashed with the
//  global history folded to 10 bits, history lengths 4, 8, 17, 37, 77, 160.
//  Prediction: the longest-history table whose tag matches provides; a wk,
//  newly allocated provider defers to the next-longest match (or the base)
//  while the global USE_ALT counter says that is better. 14 KB of state.
//
//  Four lookup ports (one per fetch slot) and one training port. Training
//  happens after commit and re-reads the tables with the branch's own history
//  (sent by the core), so no prediction-time metadata is kept in the pipeline.
//  On a misprediction a new entry is allocated in a longer-history table; if
//  none is free, the useful bits of the candidates decay. All useful bits are
//  halved every 256K updates.
//
//  The folds are computed straight from the history vector (XOR networks);
//  a production design would keep incremental folded registers and pipeline
//  the lookup over two fetch stages. The behaviour is the same.
// ============================================================================
module fx_fold #(parameter LEN = 8, parameter BITS = 10) (input wire [159:0] h, output wire [BITS-1:0] f);
    genvar b, k;
    generate for (b = 0; b < BITS; b = b + 1) begin : g
        wire [159:0] m;                             // constant mask: history bits k < LEN with k mod BITS == b
        for (k = 0; k < 160; k = k + 1) begin : mk
            assign m[k] = (k < LEN) && (k % BITS == b);
        end
        assign f[b] = ^(h & m);
    end endgenerate
endmodule

// index and tag of one table for one (pc, history) pair
module fx_tage_hash #(parameter LEN = 8, parameter T = 0) (
    input wire [63:0] pc, input wire [159:0] h, output wire [9:0] idx, output wire [10:0] tag);
    wire [9:0]  f10;
    wire [10:0] f11;
    fx_fold #(.LEN(LEN), .BITS(10)) u10 (.h(h), .f(f10));
    fx_fold #(.LEN(LEN), .BITS(11)) u11 (.h(h), .f(f11));
    localparam [11:0] SALT = T * 12'h9E5;
    assign idx = pc[10:1] ^ pc[20:11] ^ f10 ^ SALT[9:0];
    assign tag = pc[11:1] ^ f11 ^ {f10, 1'b0};
endmodule

module fx_tage (
    input  wire         clk, rst,
    input  wire [255:0] l_pc,          // 4 lookup ports: pc and history (bit 0 = newest outcome)
    input  wire [639:0] l_h,
    output wire [3:0]   l_tk,
    input  wire         u_v,           // training port
    input  wire [63:0]  u_pc,
    input  wire [159:0] u_h,
    input  wire         u_tk
);
    localparam NT = 6;
    reg  [1:0]  base [0:8191];
    reg  signed [3:0] use_alt;
    reg  [17:0] ucnt;
    reg  [15:0] lfsr;

    // ---------------- hashing: 5 ports (4 lookups + training) x 6 tables
    wire [63:0]  pcs [0:4];
    wire [159:0] hs  [0:4];
    assign pcs[0] = l_pc[63:0];  assign pcs[1] = l_pc[127:64]; assign pcs[2] = l_pc[191:128]; assign pcs[3] = l_pc[255:192]; assign pcs[4] = u_pc;
    assign hs[0]  = l_h[159:0];  assign hs[1]  = l_h[319:160]; assign hs[2]  = l_h[479:320];  assign hs[3]  = l_h[639:480];  assign hs[4]  = u_h;
    wire [9:0]  ix [0:4][0:NT-1];
    wire [10:0] tx [0:4][0:NT-1];
    wire [10:0] rtag [0:4][0:NT-1];
    wire [2:0]  rctr [0:4][0:NT-1];
    wire [1:0]  ru   [0:4][0:NT-1];
    genvar p, t;
    generate for (p = 0; p < 5; p = p + 1) begin : port
        fx_tage_hash #(.LEN(4),   .T(0)) h0 (.pc(pcs[p]), .h(hs[p]), .idx(ix[p][0]), .tag(tx[p][0]));
        fx_tage_hash #(.LEN(8),   .T(1)) h1 (.pc(pcs[p]), .h(hs[p]), .idx(ix[p][1]), .tag(tx[p][1]));
        fx_tage_hash #(.LEN(17),  .T(2)) h2 (.pc(pcs[p]), .h(hs[p]), .idx(ix[p][2]), .tag(tx[p][2]));
        fx_tage_hash #(.LEN(37),  .T(3)) h3 (.pc(pcs[p]), .h(hs[p]), .idx(ix[p][3]), .tag(tx[p][3]));
        fx_tage_hash #(.LEN(77),  .T(4)) h4 (.pc(pcs[p]), .h(hs[p]), .idx(ix[p][4]), .tag(tx[p][4]));
        fx_tage_hash #(.LEN(160), .T(5)) h5 (.pc(pcs[p]), .h(hs[p]), .idx(ix[p][5]), .tag(tx[p][5]));
    end endgenerate

    // ---------------- lookup (same decision logic for all four ports)
    reg  [2:0]  prov [0:4], alt [0:4];          // 7 = none
    reg         provp [0:4], altp [0:4], pred [0:4], wk [0:4], pu0 [0:4];
    reg  [2:0]  pc_ [0:4];
    integer q, k;
    always @(*) begin
        for (q = 0; q < 5; q = q + 1) begin
            prov[q] = 3'd7; alt[q] = 3'd7;
            for (k = 0; k < NT; k = k + 1)                     // ascending: prov = longest hit, alt = second-longest
                if (rtag[q][k] == tx[q][k]) begin alt[q] = prov[q]; prov[q] = k[2:0]; end
            altp[q] = base[pcs[q][13:1]][1];
            for (k = 0; k < NT; k = k + 1) if (alt[q] == k[2:0]) altp[q] = !rctr[q][k][2];
            provp[q] = altp[q]; wk[q] = 1'b0; pred[q] = altp[q]; pu0[q] = 1'b0; pc_[q] = 3'd0;
            for (k = 0; k < NT; k = k + 1) if (prov[q] == k[2:0]) begin
                pc_[q] = rctr[q][k]; provp[q] = !rctr[q][k][2];
                wk[q]  = rctr[q][k] == 3'd0 || rctr[q][k] == 3'b111;
                pu0[q] = ru[q][k] == 2'd0;
                pred[q] = (wk[q] && pu0[q] && !use_alt[3]) ? altp[q] : provp[q];
            end
        end
    end
    assign l_tk = {pred[3], pred[2], pred[1], pred[0]};

    // ---------------- training decisions (port 4)
    wire [2:0] P = prov[4], A = alt[4];
    wire       hit = (P != 3'd7);
    wire       mis = pred[4] != u_tk;
    wire [2:0] lo = hit ? P + 3'd1 : 3'd0;
    wire [2:0] start = lo + ((lfsr[0] && (lo + 3'd1 < NT)) ? 3'd1 : 3'd0);
    reg  [2:0] al; reg al_ok;
    always @(*) begin
        al = 3'd7; al_ok = 1'b0;
        for (k = NT - 1; k >= 0; k = k - 1)
            if (k >= start && ru[4][k] == 2'd0) begin al = k[2:0]; al_ok = 1'b1; end
    end
    wire do_alloc = u_v && mis && (!hit || P < NT - 1);
    wire halve = u_v && ucnt == 18'h3FFFF;
    function [2:0] cupd(input [2:0] c, input tk);   // 3-bit signed saturating counter
        cupd = tk ? ((c == 3'd3) ? c : c + 3'd1) : ((c == 3'd4) ? c : c - 3'd1);
    endfunction
    function [1:0] bupd(input [1:0] c, input tk);
        bupd = tk ? ((c == 2'd3) ? c : c + 2'd1) : ((c == 2'd0) ? c : c - 2'd1);
    endfunction

    // ---------------- the six tagged tables
    generate for (t = 0; t < NT; t = t + 1) begin : tbl
        reg  [2:0]    ctr [0:1023];
        reg  [10:0]   tg  [0:1023];
        reg  [1023:0] uh, ul;                       // useful bits as two bit planes (halving = shift a plane)
        integer y;
        initial begin for (y = 0; y < 1024; y = y + 1) begin ctr[y] = 0; tg[y] = 0; end uh = 0; ul = 0; end
        for (p = 0; p < 5; p = p + 1) begin : rd
            assign rtag[p][t] = tg[ix[p][t]];
            assign rctr[p][t] = ctr[ix[p][t]];
            assign ru[p][t]   = {uh[ix[p][t]], ul[ix[p][t]]};
        end
        wire [9:0] w = ix[4][t];
        wire [1:0] uc = {uh[w], ul[w]};
        wire       is_p = hit && P == t;
        wire [1:0] unew = (provp[4] == u_tk) ? ((uc == 2'd3) ? 2'd3 : uc + 2'd1) : ((uc == 2'd0) ? 2'd0 : uc - 2'd1);
        always @(posedge clk) if (!rst && u_v) begin
            if (is_p) ctr[w] <= cupd(ctr[w], u_tk);
            if (do_alloc && al_ok && al == t) begin tg[w] <= tx[4][t]; ctr[w] <= u_tk ? 3'd0 : 3'b111; end
            if (halve) begin ul <= uh; uh <= 0; end
            else if (is_p && provp[4] != altp[4]) begin uh[w] <= unew[1]; ul[w] <= unew[0]; end
            else if (do_alloc && al_ok && al == t) begin uh[w] <= 1'b0; ul[w] <= 1'b0; end
            else if (do_alloc && !al_ok && t >= lo && uc != 2'd0) begin uh[w] <= (uc - 2'd1) >> 1; ul[w] <= uc[0] ^ 1'b1; end
        end
    end endgenerate

    integer z;
    initial for (z = 0; z < 8192; z = z + 1) base[z] = 2'd2;
    always @(posedge clk) begin
        if (rst) begin
            use_alt <= 0; ucnt <= 0; lfsr <= 16'hACE1;
        end else if (u_v) begin
            lfsr <= {lfsr[14:0], lfsr[15] ^ lfsr[13] ^ lfsr[12] ^ lfsr[10]};
            if (hit && wk[4] && pu0[4] && provp[4] != altp[4])
                use_alt <= (altp[4] == u_tk) ? ((use_alt == 4'sd7) ? use_alt : use_alt + 4'sd1)
                                             : ((use_alt == -4'sd8) ? use_alt : use_alt - 4'sd1);
            if (!hit || A == 3'd7) base[u_pc[13:1]] <= bupd(base[u_pc[13:1]], u_tk);
            ucnt <= ucnt + 1'b1;
        end
    end
endmodule
