`timescale 1ns/1ps
// ============================================================================
//  fx_npu.v — neural processing unit: INT8 matrix engine (pipelined)
//
//  C[MxN] (int32) = A[MxK] (int8) x B[KxN] (int8), optional >> SHIFT and ReLU.
//
//  Datapath: an 8x8 array of multiply-accumulate units (64 MAC/cycle),
//  output-stationary. Each cycle one column of A (8 values) and one row of
//  B (8 values) are broadcast across the array.
//    stage 1  address generation: incremental pointers (adds only)
//    stage 2  operand registers (A column / B row read from the buffers)
//    stage 3  64 x (int8 * int8) + int32 accumulate
//  After K steps an 8x8 tile is drained, one row of 8 per cycle, into the
//  C buffer (8 banks: a whole row is written in one cycle).
//
//  Registers (+0x1000_2000):
//    00 CTRL   write 1 = start        04 STATUS bit0 busy
//    08 M   0C N   10 K   (1..64)     14 FLAGS bit0 = ReLU
//    18 SHIFT (arithmetic right shift of results)
//    1C CYCLES of last job            20 MACS of last job
//    24 CONFIG = (PE << 8) | PE
//  Buffers (+0x1100_0000):  A 0x0000 (4 KB)  B 0x1000 (4 KB)  C 0x2000 (16 KB)
// ============================================================================
module fx_npu #(parameter PE = 8) (
    input  wire        clk, rst,
    input  wire        sel_reg,
    input  wire        sel_mem,
    input  wire [15:0] addr,
    input  wire [31:0] wdata,
    input  wire [3:0]  wstrb,
    output reg  [31:0] rdata,
    output wire        busy
);
    reg [7:0]  amem [0:4095];
    reg [7:0]  bmem [0:4095];

    reg [6:0]  M, N, K;
    reg        relu;
    reg [4:0]  shift;
    reg [31:0] cycles, macs;
    localparam IDLE = 3'd0, SETUP = 3'd1, ISSUE = 3'd2, WAIT = 3'd3, DRAIN = 3'd4;
    reg [2:0]  st;
    assign busy = (st != IDLE);

    // tile / loop state (all pointers advance by addition only)
    reg [6:0]  row0, col0, kk, wrow;
    reg [11:0] rowK, rowN, kN, dptr;          // row0*K, row0*N, kk*N, (row0+wrow)*N
    reg [12*PE-1:0] iK;                        // i*K for each row i, set once per job
    reg [32*PE*PE-1:0] acc;

    integer i, j;

    // ---------------------------------------- stage 1: address generation
    reg [11:0] a_addr [0:PE-1];
    reg [11:0] b_addr [0:PE-1];
    reg        a_ok   [0:PE-1];
    reg        b_ok   [0:PE-1];
    reg [4:0]  vrows, vcols;
    always @(*) begin
        for (i = 0; i < PE; i = i + 1) begin
            a_addr[i] = rowK + iK[12*i +: 12] + {5'd0, kk};
            a_ok[i]   = (row0 + i < M);
            b_addr[i] = kN + {5'd0, col0} + i;
            b_ok[i]   = (col0 + i < N);
        end
        vrows = (M - row0 >= PE) ? PE : (M - row0);
        vcols = (N - col0 >= PE) ? PE : (N - col0);
    end

    // ---------------------------------------- stage 2: operand registers
    reg [8*PE-1:0]   av, bv;                   // registered A column / B row
    reg              p_v, p_first, p_last;
    always @(posedge clk) begin
        for (i = 0; i < PE; i = i + 1) begin
            av[8*i +: 8] <= a_ok[i] ? amem[a_addr[i]] : 8'd0;
            bv[8*i +: 8] <= b_ok[i] ? bmem[b_addr[i]] : 8'd0;
        end
    end

    // ------------------------------------------------- post-processing
    function [31:0] post(input signed [31:0] v, input [4:0] sh, input rl);   // pure: all inputs are arguments
        reg signed [31:0] t;
        begin
            t = v >>> sh;
            post = (rl && t < 0) ? 32'd0 : t;
        end
    endfunction

    // ------------------------------------------------- banked C buffer
    wire [11:0] bus_cidx = addr[13:2] - 12'h800;
    wire        bus_c    = sel_mem && addr >= 16'h2000 && addr < 16'h6000;
    localparam BB = $clog2(PE);                // C buffer: PE banks, so a whole row of PE results is written per clock
    wire [32*PE-1:0] c_rd;
    reg  [11:0] drain_idx [0:PE-1];
    reg         drain_ok  [0:PE-1];
    always @(*) begin
        for (j = 0; j < PE; j = j + 1) begin
            drain_idx[j] = dptr + {5'd0, col0} + j;
            drain_ok[j]  = (st == DRAIN) && (row0 + wrow < M) && (col0 + j < N);
        end
    end
    genvar gb;
    generate for (gb = 0; gb < PE; gb = gb + 1) begin : cbank
        reg [31:0] mem [0:4096/PE-1];
        reg        we;
        reg [11:0] wa;
        reg [31:0] wd;
        integer    jj;
        always @(*) begin
            we = 1'b0; wa = 12'd0; wd = 32'd0;
            if (bus_c && wstrb != 4'd0 && (bus_cidx & (PE - 1)) == gb) begin we = 1'b1; wa = bus_cidx >> BB; wd = wdata; end
            for (jj = 0; jj < PE; jj = jj + 1)
                if (drain_ok[jj] && (drain_idx[jj] & (PE - 1)) == gb) begin
                    we = 1'b1; wa = drain_idx[jj] >> BB; wd = post(acc[32*((wrow*PE)+jj) +: 32], shift, relu);
                end
        end
        always @(posedge clk) if (we) mem[wa] <= wd;
        assign c_rd[32*gb +: 32] = mem[bus_cidx >> BB];
    end endgenerate

    // ---------------------------------------------------------- bus read
    always @(*) begin
        rdata = 32'd0;
        if (sel_reg) case (addr[7:0])
            8'h04: rdata = {31'd0, busy};
            8'h08: rdata = {25'd0, M};
            8'h0C: rdata = {25'd0, N};
            8'h10: rdata = {25'd0, K};
            8'h14: rdata = {31'd0, relu};
            8'h18: rdata = {27'd0, shift};
            8'h1C: rdata = cycles;
            8'h20: rdata = macs;
            8'h24: rdata = (PE << 8) | PE;
            default: ;
        endcase
        else if (sel_mem) begin
            if (addr < 16'h1000)      rdata = {amem[{addr[11:2],2'd3}], amem[{addr[11:2],2'd2}], amem[{addr[11:2],2'd1}], amem[{addr[11:2],2'd0}]};
            else if (addr < 16'h2000) rdata = {bmem[{addr[11:2],2'd3}], bmem[{addr[11:2],2'd2}], bmem[{addr[11:2],2'd1}], bmem[{addr[11:2],2'd0}]};
            else if (bus_c)           rdata = c_rd[32*(bus_cidx & (PE - 1)) +: 32];
        end
    end

    // ---------------------------------------------- A/B buffer bus writes
    wire wa_a = sel_mem && addr < 16'h1000;
    wire wa_b = sel_mem && addr >= 16'h1000 && addr < 16'h2000;
    always @(posedge clk) begin
        if (wa_a && wstrb[0]) amem[{addr[11:2], 2'd0}] <= wdata[7:0];
        if (wa_a && wstrb[1]) amem[{addr[11:2], 2'd1}] <= wdata[15:8];
        if (wa_a && wstrb[2]) amem[{addr[11:2], 2'd2}] <= wdata[23:16];
        if (wa_a && wstrb[3]) amem[{addr[11:2], 2'd3}] <= wdata[31:24];
        if (wa_b && wstrb[0]) bmem[{addr[11:2], 2'd0}] <= wdata[7:0];
        if (wa_b && wstrb[1]) bmem[{addr[11:2], 2'd1}] <= wdata[15:8];
        if (wa_b && wstrb[2]) bmem[{addr[11:2], 2'd2}] <= wdata[23:16];
        if (wa_b && wstrb[3]) bmem[{addr[11:2], 2'd3}] <= wdata[31:24];
    end

    // ------------------------------------------- stage 3: MAC array
    always @(posedge clk) begin
        if (p_v)
            for (i = 0; i < PE; i = i + 1)
                for (j = 0; j < PE; j = j + 1)
                    acc[32*(i*PE+j) +: 32] <= p_first ? $signed(av[8*i +: 8]) * $signed(bv[8*j +: 8])
                                                      : $signed(acc[32*(i*PE+j) +: 32]) + $signed(av[8*i +: 8]) * $signed(bv[8*j +: 8]);
    end

    // ---------------------------------------------------- control
    always @(posedge clk) begin
        if (rst) begin
            st <= IDLE; M <= 1; N <= 1; K <= 1; relu <= 0; shift <= 0; cycles <= 0; macs <= 0;
            p_v <= 0; p_first <= 0; p_last <= 0;
        end else begin
            if (sel_reg && wstrb != 4'd0 && st == IDLE) case (addr[7:0])
                8'h00: if (wdata[0]) begin st <= SETUP; cycles <= 0; macs <= 0; end
                8'h08: M <= wdata[6:0];
                8'h0C: N <= wdata[6:0];
                8'h10: K <= wdata[6:0];
                8'h14: relu <= wdata[0];
                8'h18: shift <= wdata[4:0];
                default: ;
            endcase
            if (st != IDLE) cycles <= cycles + 1;
            p_v <= 1'b0;
            case (st)
                SETUP: begin
                    for (i = 0; i < PE; i = i + 1) iK[12*i +: 12] <= i * K;
                    row0 <= 0; col0 <= 0; rowK <= 0; rowN <= 0; kk <= 0; kN <= 0;
                    st <= ISSUE;
                end
                ISSUE: begin                       // one A column + B row per cycle
                    p_v <= 1'b1; p_first <= (kk == 0); p_last <= (kk == K - 1);
                    macs <= macs + vrows * vcols;
                    if (kk == K - 1) st <= WAIT;
                    kk <= kk + 1; kN <= kN + N;
                end
                WAIT: begin                        // last MAC step completes this cycle
                    st <= DRAIN; wrow <= 0; dptr <= rowN;
                end
                DRAIN: begin
                    if (wrow == PE - 1 || row0 + wrow + 1 >= M) begin
                        kk <= 0; kN <= 0;
                        if (col0 + PE >= N) begin
                            col0 <= 0;
                            if (row0 + PE >= M) st <= IDLE;
                            else begin row0 <= row0 + PE; rowK <= rowK + K * PE; rowN <= rowN + N * PE; st <= ISSUE; end
                        end else begin col0 <= col0 + PE; st <= ISSUE; end
                    end else begin wrow <= wrow + 1; dptr <= dptr + N; end
                end
                default: ;
            endcase
        end
    end
endmodule
