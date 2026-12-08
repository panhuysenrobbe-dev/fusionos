`timescale 1ns/1ps
// ============================================================================
//  fx_l1i.v — L1 instruction cache (direct-mapped, 32-byte lines)
//
//  * delivers the 3-word (or 5-word, WW=5) fetch window the cores expect; a window may span two lines, and both
//    must be present (two tag checks per clock)
//  * miss: waits LAT clocks, then fills the line through the crossbar's 96-bit fetch port
//    (3 words per clock)
//  * coherent with stores: every write on the crossbar (including this core's own) invalidates a
//    matching line, so self-modifying code + fence.i keeps working
//  * with write-back data caches (2026-12-01): a fill waits while any data cache holds the line dirty (q_v /
//    q_line ask, blk answers); that cache writes it back first, so new code is always seen
// ============================================================================
module fx_l1i #(
    parameter LINES = 256,
    parameter LAT   = 12,
    parameter NM    = 11,
    parameter WW    = 3            // fetch window in words: 3 (in-order cores) or 5 (4-wide out-of-order)
)(
    input  wire              clk, rst,
    input  wire [31:0]       c_addr,       // word-aligned
    output reg  [159:0]      c_data,
    output wire              c_ready,
    output wire [31:0]       m_addr,
    input  wire [159:0]      m_data,
    input  wire [NM-1:0]     s_ev,
    input  wire [32*NM-1:0]  s_addr,
    output wire              q_v,          // fill waiting to start: is its line dirty in a data cache?
    output wire [26:0]       q_line,
    input  wire              blk,
    output reg  [31:0]       st_hit, st_miss
);
    localparam IB = $clog2(LINES);
    localparam TB = 27 - IB;
    reg  [31:0]   dat [0:LINES*8-1];
    reg  [TB-1:0] tg  [0:LINES-1];
    reg  [LINES-1:0] vld;

    wire [29:0] w0 = c_addr[31:2], w1 = w0 + 30'd1, w2 = w0 + 30'd2, w3 = w0 + 30'd3, w4 = w0 + 30'd4;
    wire [29:0] wl = (WW == 5) ? w4 : w2;                     // last word of the window
    wire [26:0] la = w0[29:3], lb = wl[29:3];
    wire        hitA = vld[la[IB-1:0]] && tg[la[IB-1:0]] == la[26 -: TB];
    wire        hitB = vld[lb[IB-1:0]] && tg[lb[IB-1:0]] == lb[26 -: TB];
    always @(*) c_data = {(WW == 5) ? {dat[w4[IB+2:0]], dat[w3[IB+2:0]]} : 64'd0, dat[w2[IB+2:0]], dat[w1[IB+2:0]], dat[w0[IB+2:0]]};

    localparam S_IDLE = 2'd0, S_WAIT = 2'd1, S_FILL = 2'd2;
    reg [1:0]  st;
    reg [7:0]  cnt;
    reg [1:0]  fk;
    reg [26:0] mline;
    reg        kill;
    wire [IB-1:0] midx = mline[IB-1:0];
    assign c_ready = (st == S_IDLE) && hitA && hitB;
    assign q_v = (st == S_WAIT); assign q_line = mline;
    assign m_addr  = {mline, fk == 2'd0 ? 3'd0 : fk == 2'd1 ? 3'd3 : 3'd6, 2'b00};

    reg [LINES-1:0] inv; reg kill_now;
    integer j;
    always @(*) begin
        inv = {LINES{1'b0}}; kill_now = 1'b0;
        for (j = 0; j < NM; j = j + 1)
            if (s_ev[j]) begin
                if (tg[s_addr[32*j+5 +: IB]] == s_addr[32*j+31 -: TB]) inv[s_addr[32*j+5 +: IB]] = 1'b1;
                if (s_addr[32*j+5 +: 27] == mline) kill_now = 1'b1;
            end
    end

    always @(posedge clk) begin
        if (rst) begin
            vld <= {LINES{1'b0}}; st <= S_IDLE; kill <= 1'b0; st_hit <= 0; st_miss <= 0;
        end else begin
            vld <= vld & ~inv;
            case (st)
            S_IDLE: if (!(hitA && hitB)) begin
                st <= S_WAIT; cnt <= LAT; kill <= 1'b0; st_miss <= st_miss + 1;
                mline <= hitA ? lb : la;
            end else st_hit <= st_hit + 1;
            S_WAIT: begin
                if (kill_now) kill <= 1'b1;
                if (cnt <= 1) begin if (!blk) begin st <= S_FILL; fk <= 2'd0; end end else cnt <= cnt - 1;
            end
            S_FILL: begin
                if (kill_now) kill <= 1'b1;
                dat[{midx, 3'd0} + {fk, 1'b0} + fk]     <= m_data[31:0];
                dat[{midx, 3'd0} + {fk, 1'b0} + fk + 1] <= m_data[63:32];
                if (fk != 2'd2) dat[{midx, 3'd0} + {fk, 1'b0} + fk + 2] <= m_data[95:64];
                if (fk == 2'd2) begin
                    st <= S_IDLE; tg[midx] <= mline[26 -: TB]; vld[midx] <= !(kill || kill_now);
                end
                fk <= fk + 2'd1;
            end
            default: st <= S_IDLE;
            endcase
        end
    end
endmodule
