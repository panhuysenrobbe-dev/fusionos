`ifdef FX_X1
`ifndef FX_X1_LEGACY   // X1 upgrade only (-DFX_X1_LEGACY builds the X1 before the upgrade)
`timescale 1ns/1ps
// ============================================================================
//  fx_airdev.v — SIMULATION MODEL of the radios behind the X1's wireless hub (not chip logic): a Wi-Fi 8 access
//  point, a 5G-Advanced base station and Bluetooth 7 earbuds, each moving data at its peak rate.
//  Rates (micro-bytes per 1 GHz clock): Wi-Fi 11.6 Gbps = 1,450,000; 5G DL 14.8 Gbps = 1,850,000; 5G UL 4.2 Gbps =
//  525,000; Bluetooth HDT 7.5 Mbps = 938. A radio that has a word due but finds no room (RX) or no data (TX) counts an
//  underrun: the chip did not keep up. Prints per finished job: AIR s=<stream> bytes=<n> hash=<FNV-1a 64> under=<n>
// ============================================================================
module fx_airdev (
    input  wire          clk, rst,
    output reg  [5:0]    d_rxv,
    output reg  [383:0]  d_rxd,
    input  wire [5:0]    d_rxroom,
    output reg  [5:0]    d_txpull,
    input  wire [5:0]    d_txv,
    input  wire [383:0]  d_txd,
    input  wire [5:0]    d_busy,
    input  wire [5:0]    d_want
);
`ifndef SYNTHESIS
    localparam [63:0] FP = 64'h0000_0100_0000_01B3, FO = 64'hCBF2_9CE4_8422_2325;
    reg [63:0] cr [0:5], h [0:5], wn [0:5], by [0:5], un [0:5];
    reg [1:0]  gap [0:5];
    reg        bq [0:5];
    integer    s;
    reg [63:0] q, w;
    function [63:0] rate(input integer st);
        rate = (st < 2) ? 64'd1450000 : (st == 2) ? 64'd1850000 : (st == 3) ? 64'd525000 : 64'd938;
    endfunction
    function [63:0] mix(input [63:0] x);
        begin q = x + 64'h9E37_79B9_7F4A_7C15; q = (q ^ (q >> 30)) * 64'hBF58_476D_1CE4_E5B9;
              q = (q ^ (q >> 27)) * 64'h94D0_49BB_1331_11EB; mix = q ^ (q >> 31); end
    endfunction
    always @(posedge clk) begin
        if (rst) begin
            d_rxv <= 0; d_txpull <= 0;
            for (s = 0; s < 6; s = s + 1) begin cr[s] = 0; h[s] = FO; wn[s] = 0; by[s] = 0; un[s] = 0; gap[s] = 0; bq[s] = 0; end
        end else begin
            for (s = 0; s < 6; s = s + 1) begin
                if (d_busy[s] && !bq[s]) begin h[s] = FO; by[s] = 0; un[s] = 0; cr[s] = 0; end      // job starts
                if (!d_busy[s] && bq[s]) $display("AIR s=%0d bytes=%0d hash=%016h under=%0d", s, by[s], h[s], un[s]);
                bq[s] = d_busy[s];
                d_rxv[s] <= 1'b0; d_txpull[s] <= 1'b0;
                if (gap[s] != 0) gap[s] = gap[s] - 1;
                if (d_busy[s]) begin
                    if (cr[s] < 16000000) cr[s] = cr[s] + rate(s);
                    if (cr[s] >= 8000000 && gap[s] == 0) begin
                        if (s % 2 == 0) begin                                  // radio -> chip
                            if (d_rxroom[s]) begin
                                w = mix({s[7:0], 56'd0} + wn[s]); wn[s] = wn[s] + 1;
                                d_rxv[s] <= 1'b1; d_rxd[64*s +: 64] <= w; h[s] = (h[s] ^ w) * FP; by[s] = by[s] + 8;
                                cr[s] = cr[s] - 8000000; gap[s] = 2;
                            end else if (d_want[s] && cr[s] >= 16000000 - rate(s)) un[s] = un[s] + 1;  // the chip is late
                        end else begin                                        // chip -> radio
                            if (d_txv[s]) begin
                                d_txpull[s] <= 1'b1; h[s] = (h[s] ^ d_txd[64*s +: 64]) * FP; by[s] = by[s] + 8;
                                cr[s] = cr[s] - 8000000; gap[s] = 2;
                            end else if (d_want[s] && cr[s] >= 16000000 - rate(s)) un[s] = un[s] + 1;
                        end
                    end
                end
            end
        end
    end
`else
    always @(*) begin d_rxv = 0; d_rxd = 0; d_txpull = 0; end
`endif
endmodule
`endif
`endif
