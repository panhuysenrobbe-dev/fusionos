`ifdef FX_X1
`ifndef FX_X1_LEGACY   // X1 upgrade only (-DFX_X1_LEGACY builds the X1 before the upgrade)
`timescale 1ns/1ps
// ============================================================================
//  fx_radio.v — wireless data hub of the X1: the host side of Wi-Fi 8 / Wi-Fi 7, 5G-Advanced and Bluetooth 7.0
//
//  The radios (RF, PHY, MAC basebands) are separate chips or blocks with their own processors in every phone; what
//  the application processor must provide is the data path: rings in RAM, DMA and the memory bandwidth to keep every
//  radio fed at its peak rate at the same time. That is what this block is, and what the test proves.
//  Six streams, each a byte stream between RAM and a radio (one 8-byte word per clock at most per stream):
//    0 Wi-Fi RX (download)   1 Wi-Fi TX (upload)       Wi-Fi 8 / 802.11bn, 4x4, 320 MHz: 11.6 Gbps peak PHY rate
//    2 5G DL                 3 5G UL                   5G-Advanced (Rel-18), X105 class: 14.8 / 4.2 Gbps peak
//    4 BT RX                 5 BT TX                   Bluetooth 7.0 HDT: 7.5 Mbps
//  One read port (TX streams) and one write port (RX streams) on the crossbar, 8 bytes per clock each; per stream a
//  64-word buffer. The radios set the pace (rtl/fx_airdev.v models them at their peak rates). The radio side is a
//  registered word handshake (a radio moves at most one word every 2 clocks per stream: 4 B/clock, above any peak).
//  Registers (0x1000_9000): per stream s at 0x10*s: +0 ADDR, +4 LEN (bytes, multiple of 8), +8 GO (write 1),
//    +C DONE_BYTES; 0x60 STATUS (bit s = stream s busy); 0x64 STALLS; 0x68 CYCLES_BUSY
// ============================================================================
module fx_radio (
    input  wire          clk, rst,
    input  wire          sel,
    input  wire [7:0]    addr,
    input  wire [31:0]   wdata,
    input  wire [3:0]    wstrb,
    output reg  [31:0]   rdata,
    output reg  [1:0]    m_req,          // 0 read (TX streams), 1 write (RX streams)
    output reg  [5:0]    m_op,
    output reg  [63:0]   m_addr,
    output reg  [127:0]  m_wdata,
    output reg  [15:0]   m_wstrb,
    input  wire [1:0]    m_ready,
    input  wire [127:0]  m_rdata,
    // radio side (registered): RX words in, TX words out
    input  wire [5:0]    d_rxv,          // stream s delivers a word (RX streams 0, 2, 4)
    input  wire [383:0]  d_rxd,
    output reg  [5:0]    d_rxroom,       // room for a word
    input  wire [5:0]    d_txpull,       // the radio takes a word (TX streams 1, 3, 5)
    output reg  [5:0]    d_txv,          // a word is ready
    output reg  [383:0]  d_txd,
    output reg  [5:0]    d_busy,         // stream busy (registered): the radio prints its job hash when it falls
    output reg  [5:0]    d_want          // the stream still has words to move (RX: to receive, TX: to send)
);
    localparam NB = 64;
    reg [31:0] ad [0:5], ln [0:5], dn [0:5], ff [0:5], hd [0:5], tl [0:5];   // fetched / head / tail (words)
    reg        bz [0:5];
    reg [63:0] buf_ [0:6*NB-1];
    reg [31:0] stalls, cbusy;
    reg        rq, wq; reg [2:0] rs, ws; reg [31:0] ro, wo; reg [63:0] wd;     // in-flight read / write
    reg [2:0]  rrr, wrr;
    integer s, k;
    always @(*) begin
        rdata = 0;
        if (addr < 8'h60) case (addr[3:0])
            4'h0: rdata = ad[addr[6:4]]; 4'h4: rdata = ln[addr[6:4]]; 4'hC: rdata = dn[addr[6:4]];
            default: ;
        endcase
        else if (addr == 8'h60) rdata = {26'd0, bz[5], bz[4], bz[3], bz[2], bz[1], bz[0]};
        else if (addr == 8'h64) rdata = stalls;
        else if (addr == 8'h68) rdata = cbusy;
    end
    always @(*) begin
        m_req = {wq, rq}; m_op = {3'd1, 3'd0};
        m_addr = {ad[ws] + wo, ad[rs] + ro}; m_wdata = {wd, 64'd0}; m_wstrb = {8'hFF, 8'h00};
    end
    always @(posedge clk) begin
        if (rst) begin
            for (s = 0; s < 6; s = s + 1) begin bz[s] = 0; dn[s] = 0; ff[s] = 0; hd[s] = 0; tl[s] = 0; ln[s] = 0; ad[s] = 0; end
            rq <= 0; wq <= 0; rrr = 0; wrr = 0; stalls = 0; cbusy = 0; d_txv <= 0; d_rxroom <= 0; d_busy <= 0; d_want <= 0;
        end else begin
            if (sel && wstrb != 0 && addr < 8'h60) case (addr[3:0])
                4'h0: ad[addr[6:4]] = wdata; 4'h4: ln[addr[6:4]] = wdata;
                4'h8: if (wdata[0] && !bz[addr[6:4]]) begin s = addr[6:4]; bz[s] = 1; dn[s] = 0; ff[s] = 0; hd[s] = 0; tl[s] = 0; end
                default: ;
            endcase
            if (bz[0] || bz[1] || bz[2] || bz[3] || bz[4] || bz[5]) cbusy = cbusy + 1;
            // ---- radio side: RX words arrive at the tail, TX words leave from the head
            for (s = 0; s < 6; s = s + 1) begin
                if (d_rxv[s] && !s[0]) begin buf_[s * NB + tl[s] % NB] = d_rxd[64*s +: 64]; tl[s] = tl[s] + 1; end
                if (d_txpull[s] && s[0]) begin hd[s] = hd[s] + 1; dn[s] = dn[s] + 8; if (dn[s] == ln[s]) bz[s] = 0; end
            end
            // ---- read port: finished read -> buffer tail; next read for the TX stream with the emptiest buffer
            if (rq && m_ready[0]) begin buf_[rs * NB + (ro / 8) % NB] = m_rdata[63:0]; tl[rs] = tl[rs] + 1; rq <= 0; end
            else if (rq) stalls = stalls + 1;
            if (!rq || m_ready[0]) begin
                k = -1;
                for (s = 1; s < 6; s = s + 2)
                    if (bz[s] && ff[s] < ln[s] && ff[s] / 8 - hd[s] < NB && (k < 0 || tl[s] - hd[s] < tl[k] - hd[k])) k = s;
                if (k >= 0) begin rq <= 1; rs <= k; ro <= ff[k]; ff[k] = ff[k] + 8; end
            end
            // ---- write port: RX stream words from the head to RAM, round robin
            if (wq && m_ready[1]) begin
                hd[ws] = hd[ws] + 1; dn[ws] = dn[ws] + 8; if (dn[ws] == ln[ws]) bz[ws] = 0; wq <= 0;
            end else if (wq) stalls = stalls + 1;
            if (!wq || m_ready[1]) begin
                k = -1;
                for (s = 0; s < 3; s = s + 1) if (k < 0 && bz[(wrr + 2 * s) % 6] && ff[(wrr + 2 * s) % 6] / 8 < tl[(wrr + 2 * s) % 6]) k = (wrr + 2 * s) % 6;
                if (k >= 0) begin wq <= 1; ws <= k; wo <= ff[k]; wd <= buf_[k * NB + (ff[k] / 8) % NB]; ff[k] = ff[k] + 8; end
                wrr = (wrr + 2) % 6;
            end
            // ---- registered radio-side outputs
            for (s = 0; s < 6; s = s + 1) begin
                d_rxroom[s] <= !s[0] && bz[s] && (tl[s] - hd[s] + 2 < NB) && (tl[s] * 8 < ln[s]);
                d_txv[s] <= s[0] && bz[s] && tl[s] > hd[s];
                d_busy[s] <= bz[s];
                d_want[s] <= bz[s] && (s[0] ? dn[s] < ln[s] : tl[s] * 8 < ln[s]);
                d_txd[64*s +: 64] <= buf_[s * NB + hd[s] % NB];
            end
        end
    end
endmodule
`endif
`endif
