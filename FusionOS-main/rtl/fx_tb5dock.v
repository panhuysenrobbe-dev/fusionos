`ifdef FX_X1
`ifndef FX_X1_LEGACY   // X1 upgrade only (-DFX_X1_LEGACY builds the X1 before the upgrade)
`timescale 1ns/1ps
// ============================================================================
//  fx_tb5dock.v — SIMULATION MODEL of a Thunderbolt 5 dock on the X1's USB-C port (not chip logic)
//  Behind the dock: an NVMe SSD (PCIe tunnel), a DisplayPort 2.1 monitor (DP tunnel), a USB 3.2 camera (USB3 tunnel).
//  * checks every packet the X1 sends against an independent link-rate bucket (80 or 120 Gbps; violations counted)
//    and hashes the payload per tunnel and per job (FNV-1a 64 over 64-bit words); prints a line per finished job
//  * answers read requests: sends the requested bytes (splitmix64 data, per tunnel seed) as fast as its side of the
//    link (80 or 40 Gbps) and the tunnel (PCIe 63.0 Gbps TLP stream, USB3 19.4 Gbps) allow, when the X1 has room
//  Prints: DOCKTX tun=<1 PCIe|2 DP> bytes=<n> hash=<h> viol=<n>   DOCKRX tun=<1|3> bytes=<n> hash=<h>
// ============================================================================
module fx_tb5dock (
    input  wire          clk, rst,
    input  wire          tx_v,
    input  wire [2:0]    tx_tun,
    input  wire [8:0]    tx_len,
    input  wire [2047:0] tx_data,
    input  wire [31:0]   tx_req,
    input  wire          tx_asym,
    output reg           rx_v,
    output reg  [2:0]    rx_tun,
    output reg  [8:0]    rx_len,
    output reg  [2047:0] rx_data,
    input  wire [1:0]    rx_room
);
`ifndef SYNTHESIS
    localparam [63:0] FP = 64'h0000_0100_0000_01B3, FO = 64'hCBF2_9CE4_8422_2325;
    reg [63:0] th [0:2], rh [0:1];
    reg [31:0] tbytes [0:2], rbytes [0:1], rleft [0:1], rword [0:1];
    reg        tact [0:2], ract [0:1];
    integer    viol, k, e, n, cost;
    reg [63:0] lb, rb, pb [0:1];                   // buckets, milli-bytes
    reg [63:0] w, z;
    reg        rsel, ov; reg [2:0] ot; reg [8:0] ol; reg [2047:0] od;
    function [63:0] mix(input [63:0] s);
        reg [63:0] q;
        begin
            q = s + 64'h9E37_79B9_7F4A_7C15;
            q = (q ^ (q >> 30)) * 64'hBF58_476D_1CE4_E5B9;
            q = (q ^ (q >> 27)) * 64'h94D0_49BB_1331_11EB;
            mix = q ^ (q >> 31);
        end
    endfunction
    task tx_flush(input integer t);
        if (tact[t]) begin
            $display("DOCKTX tun=%0d bytes=%0d hash=%016h viol=%0d", t, tbytes[t], th[t], viol);
            tact[t] = 0;
        end
    endtask
    always @(posedge clk) begin
        if (rst) begin
            viol = 0; lb = 0; rb = 0; pb[0] = 0; pb[1] = 0; rsel = 0; ov = 0; rx_v <= 0;
            for (k = 0; k < 3; k = k + 1) begin tact[k] = 0; tbytes[k] = 0; th[k] = FO; end
            for (k = 0; k < 2; k = k + 1) begin ract[k] = 0; rleft[k] = 0; end
        end else begin
            ov = 0;
            // ---- what the X1 sends: independent rate check, hashes
            if (lb < 300000) lb = lb + (tx_asym ? 15000 : 10000);
            if (tx_v) begin
                cost = (tx_tun == 3'd1) ? (tx_len * 280 / 256 + 4) * 1000 : (tx_len + 4) * 1000;
                if (lb < cost) viol = viol + 1; else lb = lb - cost;
                if (tx_tun == 3'd1 || tx_tun == 3'd2) begin
                    e = tx_tun;
                    if (tx_req == 0) begin tx_flush(e); tact[e] = 1; tbytes[e] = 0; th[e] = FO; end
                    for (k = 0; k < 32; k = k + 1) if (k * 8 < tx_len) th[e] = (th[e] ^ tx_data[64*k +: 64]) * FP;
                    tbytes[e] = tbytes[e] + tx_len;
                end else if (tx_tun == 3'd5 || tx_tun == 3'd6) begin          // read request / stream start
                    e = (tx_tun == 3'd6) ? 1 : 0;
                    ract[e] = 1; rleft[e] = tx_req; rbytes[e] = 0; rword[e] = 0; rh[e] = FO;
                end
            end
            // ---- what the dock sends back
            if (rb < 300000) rb = rb + (tx_asym ? 5000 : 10000);
            if (pb[0] < 600000) pb[0] = pb[0] + 7877;           // a tunnel may burst two packets (device buffers)
            if (pb[1] < 600000) pb[1] = pb[1] + 2424;
            for (n = 0; n < 2; n = n + 1) begin
                e = (n + rsel) % 2;
                if (!ov && ract[e] && rleft[e] != 0 && rx_room[e]) begin
                    k = (rleft[e] > 256) ? 256 : rleft[e];
                    cost = e ? (k + 4) * 1000 : (k * 280 / 256 + 4) * 1000;
                    if (rb >= cost && pb[e] >= (e ? k * 1000 : k * 280 / 256 * 1000)) begin
                        rb = rb - cost; pb[e] = pb[e] - (e ? k * 1000 : k * 280 / 256 * 1000);
                        ov = 1; ot = e ? 3'd3 : 3'd1; ol = k; od = 0;
                        for (cost = 0; cost < 32; cost = cost + 1) if (cost * 8 < k) begin
                            w = mix({e[3:0], 28'd0, rword[e]} + 64'h5EED_0000_0000);
                            od[64*cost +: 64] = w; rh[e] = (rh[e] ^ w) * FP; rword[e] = rword[e] + 1;
                        end
                        rleft[e] = rleft[e] - k; rbytes[e] = rbytes[e] + k;
                        if (rleft[e] == 0) begin
                            $display("DOCKRX tun=%0d bytes=%0d hash=%016h", e ? 3 : 1, rbytes[e], rh[e]);
                            ract[e] = 0;
                        end
                    end
                end
            end
            rsel = !rsel;
            rx_v <= ov; rx_tun <= ot; rx_len <= ol; rx_data <= od;
        end
    end
    final begin
        if (tact[1]) $display("DOCKTX tun=1 bytes=%0d hash=%016h viol=%0d", tbytes[1], th[1], viol);
        if (tact[2]) $display("DOCKTX tun=2 bytes=%0d hash=%016h viol=%0d", tbytes[2], th[2], viol);
    end
`else
    always @(*) begin rx_v = 0; rx_tun = 0; rx_len = 0; rx_data = 0; end
`endif
endmodule
`endif
`endif
