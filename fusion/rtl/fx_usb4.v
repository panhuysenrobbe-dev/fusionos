`ifdef FX_X1
`ifndef FX_X1_LEGACY   // X1 upgrade only (-DFX_X1_LEGACY builds the X1 before the upgrade)
`timescale 1ns/1ps
// ============================================================================
//  fx_usb4.v — USB4 Version 2.0 / Thunderbolt 5 host router (one USB-C port), X1 only
//
//  Link (behavioural; the PAM3 PHY is analog and not modelled): Gen 4 lanes of 40 Gbps (PAM3)
//    symmetric   2 TX + 2 RX lanes:  80 / 80 Gbps  = 10 / 10 bytes per 1 GHz clock
//    asymmetric  3 TX + 1 RX lanes: 120 / 40 Gbps  = 15 /  5 bytes per clock (Thunderbolt 5 "Bandwidth Boost")
//  Transport layer: tunnelled data in packets of up to 256 payload bytes + a 4-byte header. FEC and ordered sets
//  are not modelled (they would take a few percent more).
//  Tunnels (protocol adapters):
//    PCIe  Gen4 x4: 64 GT/s x 128/130 = 63.0 Gbps of TLP stream; a 256-byte TLP carries 24 bytes of header, framing
//          and LCRC, so data <= 57.6 Gbps (7.2 B/clock) and each 256 data bytes cost 280 link bytes (+ 4 header)
//    DP    DisplayPort 2.1 UHBR20: 4 x 20 Gbps x 128/132 = 77.6 Gbps of video payload (9.70 B/clock), TX only;
//          scheduled first (a display must not underflow)
//    USB3  USB 3.2 Gen 2x2: 20 Gbps x 128/132 = 19.4 Gbps (2.42 B/clock), RX here (e.g. a camera on the dock)
//  Every rate is enforced with a credit counter (milli-bytes per clock); the link credit is shared by the tunnels.
//  DMA: TXP crossbar master ports read RAM for PCIe TX and DP, RXP ports write RAM for PCIe RX and USB3 RX; each port
//  moves 8 bytes per transfer, any number in flight in any order (per-doubleword slots, reassembled in order;
//  1 KB per tunnel; a slot is reused only after every earlier slot has been written).
//  RX data arrives because the host asks for it: a read request (PCIe) or a stream start (USB3) goes out as a
//  control packet; the device then sends that many bytes as fast as the link and its tunnel allow.
//
//  Registers (0x1000_8000):
//    00 CTRL      bit0 link on, bit1 asymmetric (120/40)
//    04 STATUS    bit0 link on, bit1 asymmetric, bit4 PCIe TX busy, bit5 DP busy, bit6 PCIe RX busy, bit7 USB3 RX busy
//    08 PTX_SRC   0C PTX_LEN   10 PTX_GO      (PCIe write to the device: RAM -> link)
//    14 PRX_DST   18 PRX_LEN   1C PRX_GO      (PCIe read from the device: link -> RAM)
//    20 DP_SRC    24 DP_BYTES (one frame) 28 DP_FRAMES 2C DP_GO
//    30 URX_DST   34 URX_LEN   38 URX_GO      (USB3 stream from the device)
//    40 PTX_DONE_BYTES 44 DP_DONE_BYTES 48 PRX_DONE_BYTES 4C URX_DONE_BYTES
//    50 TX_LINK_BYTES  54 RX_LINK_BYTES  58 TX_PACKETS 5C RX_PACKETS
//    60 TX_LL_CYCLES   64 TX_LL_BYTES   (clocks in which the TX link is the bottleneck, and link bytes sent then)
//    68 RX_LL_CYCLES   6C RX_LL_BYTES   70 TX_BUSY_CYCLES 74 RX_BUSY_CYCLES  78 DMA_STALLS (port waited on crossbar)
//    7C CONFIG  [7:0] TX Gbps, [15:8] RX Gbps, [23:16] TX ports, [31:24] RX ports
//  Link low-power states (2026-12-01, USB4 CL states; timings and powers are assumptions, not spec values):
//    an idle link (no job, no packet) drops CL0 -> CL0s after 1 us -> CL1 after 10 us -> CL2 after 100 us; a new
//    job (or a write to CTRL) wakes it, and nothing is sent until the exit time has passed (CL0s 0.2 us, CL1 2 us, CL2 10 us; DMA
//    prefetch into the TX buffers already runs during the exit). Port PHY model power: CL0 900 mW, CL0s 450,
//    CL1 150, CL2 30 (link off: 0).
//    80 CL_EN (bit0 CL0s, bit1 CL1, bit2 CL2; 7 after reset)  84 CL_STATE (0 CL0, 1 CL0s, 2 CL1, 3 CL2, bit4 exiting)
//    88 CL0S_CYC 8C CL1_CYC 90 CL2_CYC (clocks in each state)  94 CL_EXITS  98 EXIT_WAIT_CYC (clocks a job waited)
//    9C CL0_CYC (link on, in CL0)
//  Lengths: multiples of 8 bytes, addresses 8-byte aligned, in RAM (0x8000_0000-).
// ============================================================================
module fx_usb4 #(
    parameter TXP = 3,
    parameter RXP = 2
)(
    input  wire               clk, rst,
    input  wire               sel,
    input  wire [7:0]         addr,
    input  wire [31:0]        wdata,
    input  wire [3:0]         wstrb,
    output reg  [31:0]        rdata,
    // crossbar master ports (TXP read ports, then RXP write ports)
    output reg  [TXP+RXP-1:0]      m_req,
    output reg  [3*(TXP+RXP)-1:0]  m_op,
    output reg  [32*(TXP+RXP)-1:0] m_addr,
    output reg  [64*(TXP+RXP)-1:0] m_wdata,
    output reg  [8*(TXP+RXP)-1:0]  m_wstrb,
    input  wire [TXP+RXP-1:0]      m_ready,
    input  wire [64*(TXP+RXP)-1:0] m_rdata,
    // link to the device (packet level): one transport packet per clock at most, rates by credit
    output reg                tx_v,            // all link outputs are registered (nonblocking): no races with the device
    output reg  [2:0]         tx_tun,          // 1 PCIe data, 2 DP, 5 PCIe read request, 6 USB3 stream request
    output reg  [8:0]         tx_len,          // payload bytes (requests: 0, length in tx_req)
    output reg  [2047:0]      tx_data,
    output reg  [31:0]        tx_req,
    output reg                tx_asym,
    input  wire               rx_v,
    input  wire [2:0]         rx_tun,          // 1 PCIe, 3 USB3
    input  wire [8:0]         rx_len,
    input  wire [2047:0]      rx_data,
    output reg  [1:0]         rx_room          // bit0 PCIe, bit1 USB3: room for a 256-byte packet
);
    reg        tv, tas; reg [2:0] tt; reg [8:0] tl; reg [2047:0] td; reg [31:0] tr;
    localparam NP = TXP + RXP;
    // rates in milli-bytes per clock
    localparam [31:0] R_LINK = 10000, R_LINK_A = 15000, R_RXA = 5000;
    localparam [31:0] R_PCIE = 7877, R_DP = 9697, R_USB3 = 2424;   // PCIe: TLP stream (data x 280/256)
    localparam NS = 128;                         // slots (doublewords) per buffer = 1 KB

    reg        lon, asym;
    reg [31:0] ptx_src, ptx_len, prx_dst, prx_len, dp_src, dp_bytes, dp_frames, urx_dst, urx_len;
    reg [31:0] c_ptx, c_dp, c_prx, c_urx, c_txl, c_rxl, c_txp, c_rxp, c_txll, c_txllb, c_rxll, c_rxllb, c_txb, c_rxb, c_stall;
    // ------------------------------------------------ TX buffers: 0 PCIe, 1 DP
    reg [63:0] tb  [0:2*NS-1];
    reg        tvl [0:2*NS-1];
    reg [31:0] t_fetch [0:1];                    // next byte offset to fetch
    reg [31:0] t_sent  [0:1];                    // bytes sent (head)
    reg [31:0] t_total [0:1];                    // bytes of the whole job
    reg        t_busy  [0:1];
    reg [31:0] t_cred  [0:1];
    reg [31:0] dp_frame_left;                    // DP: offset inside frame is fetch % dp_bytes
    // per TX port: request in flight
    reg        pf   [0:TXP-1];
    reg        pfb  [0:TXP-1];                   // buffer
    reg [31:0] pfo  [0:TXP-1];                   // byte offset in the job
    // ------------------------------------------------ RX buffers: 0 PCIe, 1 USB3
    reg [63:0] rb  [0:2*NS-1];
    reg        rvl [0:2*NS-1];
    reg        rwd [0:2*NS-1];                   // write to RAM finished (slots are freed in order)
    reg [31:0] r_cmp   [0:1];                    // bytes freed in order
    reg [31:0] r_recv  [0:1];                    // bytes received from the link
    reg [31:0] r_wr    [0:1];                    // next byte to hand to a write port (in order)
    reg [31:0] r_done  [0:1];                    // bytes written to RAM
    reg [31:0] r_total [0:1];
    reg        r_busy  [0:1];
    reg        r_reqd  [0:1];                    // request packet sent
    reg        qf   [0:RXP-1];
    reg        qfb  [0:RXP-1];
    reg [31:0] qfo  [0:RXP-1];
    reg [31:0] lcred, rcred;
    reg        rr;                               // RX port round robin start
    // link power states
    reg [2:0]  cl_en;
    reg [1:0]  cl;                               // 0 CL0, 1 CL0s, 2 CL1, 3 CL2
    reg        clx;                              // exiting
    reg [31:0] cl_idle, cl_wait, c_cl0s, c_cl1, c_cl2, c_clx, c_clw, c_cl0;
    localparam [31:0] CL0S_IN = 1000, CL1_IN = 10000, CL2_IN = 100000;
    localparam [31:0] CL0S_X = 200, CL1_X = 2000, CL2_X = 10000;

    // crossbar requests are driven from copies updated with nonblocking assignments (the crossbar samples them at
    // the same clock edge)
    reg        pfq [0:TXP-1]; reg pfbq [0:TXP-1]; reg [31:0] pfoq [0:TXP-1];
    reg        qfq [0:RXP-1]; reg qfbq [0:RXP-1]; reg [31:0] qfoq [0:RXP-1]; reg [63:0] qdq [0:RXP-1];

    always @(*) case (addr)
        8'h00: rdata = {30'd0, asym, lon};
        8'h04: rdata = {24'd0, r_busy[1], r_busy[0], t_busy[1], t_busy[0], 2'd0, asym, lon};
        8'h08: rdata = ptx_src; 8'h0C: rdata = ptx_len; 8'h14: rdata = prx_dst; 8'h18: rdata = prx_len;
        8'h20: rdata = dp_src;  8'h24: rdata = dp_bytes; 8'h28: rdata = dp_frames; 8'h30: rdata = urx_dst; 8'h34: rdata = urx_len;
        8'h40: rdata = c_ptx; 8'h44: rdata = c_dp; 8'h48: rdata = c_prx; 8'h4C: rdata = c_urx;
        8'h50: rdata = c_txl; 8'h54: rdata = c_rxl; 8'h58: rdata = c_txp; 8'h5C: rdata = c_rxp;
        8'h60: rdata = c_txll; 8'h64: rdata = c_txllb; 8'h68: rdata = c_rxll; 8'h6C: rdata = c_rxllb;
        8'h70: rdata = c_txb; 8'h74: rdata = c_rxb; 8'h78: rdata = c_stall;
        8'h7C: rdata = {RXP[7:0], TXP[7:0], asym ? 8'd40 : 8'd80, asym ? 8'd120 : 8'd80};
        8'h80: rdata = cl_en;  8'h84: rdata = {27'd0, clx, 2'd0, cl}; 8'h88: rdata = c_cl0s; 8'h8C: rdata = c_cl1;
        8'h90: rdata = c_cl2;  8'h94: rdata = c_clx; 8'h98: rdata = c_clw; 8'h9C: rdata = c_cl0;
        default: rdata = 32'd0;
    endcase

    // source address of TX job b at byte offset o
    function [31:0] tsrc(input b, input [31:0] o);
        tsrc = b ? dp_src + (o % dp_bytes) : ptx_src + o;
    endfunction

    // ------------------------------------------------ crossbar ports (combinational from the in-flight registers)
    integer p, k, b, n, e;
    always @(*) begin
        m_req = 0; m_op = 0; m_addr = 0; m_wdata = 0; m_wstrb = 0;
        for (p = 0; p < TXP; p = p + 1) if (pfq[p]) begin
            m_req[p] = 1'b1; m_op[3*p +: 3] = 3'd0; m_addr[32*p +: 32] = tsrc(pfbq[p], pfoq[p]);
        end
        for (p = 0; p < RXP; p = p + 1) if (qfq[p]) begin
            m_req[TXP+p] = 1'b1; m_op[3*(TXP+p) +: 3] = 3'd1;
            m_addr[32*(TXP+p) +: 32] = (qfbq[p] ? urx_dst : prx_dst) + qfoq[p];
            m_wdata[64*(TXP+p) +: 64] = qdq[p];
            m_wstrb[8*(TXP+p) +: 8] = 8'hFF;
        end
    end

    reg [31:0] lrate, rrate, cost, len, room, need;
    reg        sent, sel_ok, ll;
    reg [2047:0] pk;
    always @(posedge clk) begin
        if (rst) begin
            lon = 0; asym = 0; tv = 0; tas = 0;
            tx_v <= 0; tx_asym <= 0; rx_room <= 0;
            c_ptx = 0; c_dp = 0; c_prx = 0; c_urx = 0; c_txl = 0; c_rxl = 0; c_txp = 0; c_rxp = 0;
            c_txll = 0; c_txllb = 0; c_rxll = 0; c_rxllb = 0; c_txb = 0; c_rxb = 0; c_stall = 0;
            lcred = 0; rcred = 0; rr = 0; dp_bytes = 32'd8; dp_frames = 0;
            cl_en = 3'd7; cl = 0; clx = 0; cl_idle = 0; cl_wait = 0;
            c_cl0s = 0; c_cl1 = 0; c_cl2 = 0; c_clx = 0; c_clw = 0; c_cl0 = 0;
            for (b = 0; b < 2; b = b + 1) begin
                t_busy[b] = 0; t_fetch[b] = 0; t_sent[b] = 0; t_total[b] = 0; t_cred[b] = 0;
                r_busy[b] = 0; r_recv[b] = 0; r_wr[b] = 0; r_done[b] = 0; r_total[b] = 0; r_reqd[b] = 0; r_cmp[b] = 0;
            end
            for (k = 0; k < 2 * NS; k = k + 1) begin tvl[k] = 0; rvl[k] = 0; rwd[k] = 0; end
            for (p = 0; p < TXP; p = p + 1) begin pf[p] = 0; pfq[p] <= 0; end
            for (p = 0; p < RXP; p = p + 1) begin qf[p] = 0; qfq[p] <= 0; end
        end else begin
            tv = 0;
            // -------------------------------------------- registers
            if (sel && wstrb != 0) case (addr)
                8'h00: begin lon = wdata[0]; asym = wdata[1]; end
                8'h08: ptx_src = wdata; 8'h0C: ptx_len = wdata;
                8'h10: if (wdata[0] && !t_busy[0]) begin t_busy[0] = 1; t_fetch[0] = 0; t_sent[0] = 0; t_total[0] = ptx_len; c_ptx = 0; end
                8'h14: prx_dst = wdata; 8'h18: prx_len = wdata;
                8'h1C: if (wdata[0] && !r_busy[0]) begin r_busy[0] = 1; r_recv[0] = 0; r_wr[0] = 0; r_done[0] = 0; r_cmp[0] = 0; r_total[0] = prx_len; r_reqd[0] = 0; c_prx = 0; end
                8'h20: dp_src = wdata; 8'h24: dp_bytes = wdata; 8'h28: dp_frames = wdata;
                8'h2C: if (wdata[0] && !t_busy[1]) begin t_busy[1] = 1; t_fetch[1] = 0; t_sent[1] = 0; t_total[1] = dp_bytes * dp_frames; c_dp = 0; end
                8'h30: urx_dst = wdata; 8'h34: urx_len = wdata;
                8'h80: cl_en = wdata[2:0];
                8'h38: if (wdata[0] && !r_busy[1]) begin r_busy[1] = 1; r_recv[1] = 0; r_wr[1] = 0; r_done[1] = 0; r_cmp[1] = 0; r_total[1] = urx_len; r_reqd[1] = 0; c_urx = 0; end
                default: ;
            endcase
            tas = asym;
            lrate = asym ? R_LINK_A : R_LINK; rrate = asym ? R_RXA : R_LINK;

            // -------------------------------------------- link power state (CL0 / CL0s / CL1 / CL2)
            if (!lon) begin cl = 0; clx = 0; cl_idle = 0; end
            else if (t_busy[0] || t_busy[1] || r_busy[0] || r_busy[1] || rx_v || (sel && wstrb != 0 && addr == 8'h00)) begin
                // (a write to CTRL also wakes the link: a driver that knows a transfer is coming starts the exit early)
                cl_idle = 0;
                if (cl != 0 && !clx) begin                         // wake: exit time by depth
                    clx = 1; c_clx = c_clx + 1; cl_wait = cl == 1 ? CL0S_X : cl == 2 ? CL1_X : CL2_X;
                end
            end else if (!clx) begin
                if (cl_idle != 32'hFFFF_FFFF) cl_idle = cl_idle + 1;
                if (cl == 0 && cl_en[0] && cl_idle >= CL0S_IN) cl = 1;
                if (cl <= 1 && cl_en[1] && cl_idle >= CL1_IN) cl = 2;
                if (cl <= 2 && cl_en[2] && cl_idle >= CL2_IN) cl = 3;
            end
            if (clx) begin
                c_clw = c_clw + 1;
                if (cl_wait <= 1) begin clx = 0; cl = 0; end else cl_wait = cl_wait - 1;
            end
            if (lon) case (cl) 0: c_cl0 = c_cl0 + 1; 1: c_cl0s = c_cl0s + 1; 2: c_cl1 = c_cl1 + 1; default: c_cl2 = c_cl2 + 1; endcase

            // -------------------------------------------- TX DMA: finished reads land in their slot, then new reads
            for (p = 0; p < TXP; p = p + 1) if (pf[p]) begin
                if (m_ready[p]) begin
                    tb[pfb[p] * NS + (pfo[p] / 8) % NS] = m_rdata[64*p +: 64]; tvl[pfb[p] * NS + (pfo[p] / 8) % NS] = 1'b1;
                    pf[p] = 0;
                end else c_stall = c_stall + 1;
            end
            for (p = 0; p < TXP; p = p + 1) if (!pf[p]) begin
                // DP first (a display stream must not run dry), then PCIe; a slot is free while fetch - sent < 512
                sel_ok = 0;
                for (e = 1; e >= 0; e = e - 1)
                    if (!sel_ok && t_busy[e] && t_fetch[e] < t_total[e] && t_fetch[e] - t_sent[e] < NS * 8) begin
                        pf[p] = 1; pfb[p] = e; pfo[p] = t_fetch[e]; t_fetch[e] = t_fetch[e] + 8; sel_ok = 1;
                    end
            end

            // -------------------------------------------- TX scheduler: one transport packet per clock at most
            if (lcred < 300000 && cl == 0) lcred = lcred + lrate;          // burst allowance: one packet
            if (t_cred[0] < 300000) t_cred[0] = t_cred[0] + R_PCIE;
            if (t_cred[1] < 300000) t_cred[1] = t_cred[1] + R_DP;
            if (lon && cl == 0) begin
                sent = 0;
                // read requests first (tiny), then DP, then PCIe data
                for (e = 0; e < 2; e = e + 1)
                    if (!sent && r_busy[e] && !r_reqd[e] && lcred >= 4000) begin
                        tv = 1; tt = e ? 3'd6 : 3'd5; tl = 0; tr = r_total[e]; lcred = lcred - 4000;
                        r_reqd[e] = 1; sent = 1; c_txp = c_txp + 1; c_txl = c_txl + 4;
                    end
                for (e = 1; e >= 0; e = e - 1) if (!sent && t_busy[e] && t_sent[e] < t_total[e]) begin
                    len = t_total[e] - t_sent[e]; if (len > 256) len = 256;
                    // all bytes of the packet fetched?
                    n = 1;
                    for (k = 0; k < 32; k = k + 1) if (k * 8 < len && !tvl[e * NS + ((t_sent[e] / 8) + k) % NS]) n = 0;
                    cost = (e == 0) ? (len * 280 / 256 + 4) * 1000 : (len + 4) * 1000;
                    need = (e == 0) ? len * 280 / 256 * 1000 : len * 1000;
                    if (n && lcred >= cost && t_cred[e] >= need) begin
                        pk = 0;
                        for (k = 0; k < 32; k = k + 1) if (k * 8 < len) begin
                            pk[64*k +: 64] = tb[e * NS + ((t_sent[e] / 8) + k) % NS]; tvl[e * NS + ((t_sent[e] / 8) + k) % NS] = 0;
                        end
                        tv = 1; tt = e ? 3'd2 : 3'd1; tl = len; td = pk; tr = t_sent[e];
                        lcred = lcred - cost; t_cred[e] = t_cred[e] - need; t_sent[e] = t_sent[e] + len;
                        if (e) c_dp = c_dp + len; else c_ptx = c_ptx + len;
                        c_txl = c_txl + cost / 1000; c_txp = c_txp + 1; sent = 1;
                        if (t_sent[e] == t_total[e]) t_busy[e] = 0;
                    end
                end
                // link-limited clock: the active TX tunnels could together use more than the link
                ll = ((t_busy[0] ? R_PCIE : 0) + (t_busy[1] ? R_DP : 0)) > lrate;
                if (t_busy[0] || t_busy[1]) c_txb = c_txb + 1;
                if (ll) begin c_txll = c_txll + 1; if (tv) c_txllb = c_txllb + (tl == 0 ? 4 : cost / 1000); end
            end

            // -------------------------------------------- RX: packets from the device (rate set by the device)
            if (rx_v) begin
                e = (rx_tun == 3'd3) ? 1 : 0;
                for (k = 0; k < 32; k = k + 1) if (k * 8 < rx_len) begin
                    rb[e * NS + ((r_recv[e] / 8) + k) % NS] = rx_data[64*k +: 64]; rvl[e * NS + ((r_recv[e] / 8) + k) % NS] = 1'b1;
                end
                r_recv[e] = r_recv[e] + rx_len; c_rxp = c_rxp + 1;
                c_rxl = c_rxl + (e == 0 ? rx_len * 280 / 256 + 4 : rx_len + 4);
            end
            if (r_busy[0] || r_busy[1]) begin
                c_rxb = c_rxb + 1;
                if (((r_busy[0] && r_recv[0] < r_total[0]) ? R_PCIE : 0) + ((r_busy[1] && r_recv[1] < r_total[1]) ? R_USB3 : 0) > rrate) begin
                    c_rxll = c_rxll + 1; if (rx_v) c_rxllb = c_rxllb + (rx_tun == 3'd3 ? rx_len + 4 : rx_len * 280 / 256 + 4);
                end
            end
            // RX DMA: completed writes, then new writes (in order of the stream, alternating buffers)
            for (p = 0; p < RXP; p = p + 1) if (qf[p]) begin
                if (m_ready[TXP+p]) begin
                    rvl[qfb[p] * NS + (qfo[p] / 8) % NS] = 0; rwd[qfb[p] * NS + (qfo[p] / 8) % NS] = 1; qf[p] = 0;
                    r_done[qfb[p]] = r_done[qfb[p]] + 8;
                    if (qfb[p]) c_urx = c_urx + 8; else c_prx = c_prx + 8;
                    if (r_done[qfb[p]] == r_total[qfb[p]]) r_busy[qfb[p]] = 0;
                end else c_stall = c_stall + 1;
            end
            // free slots in stream order (a later write can finish before an earlier one)
            for (b = 0; b < 2; b = b + 1)
                for (k = 0; k < RXP; k = k + 1)
                    if (r_cmp[b] < r_wr[b] && rwd[b * NS + (r_cmp[b] / 8) % NS]) begin
                        rwd[b * NS + (r_cmp[b] / 8) % NS] = 0; r_cmp[b] = r_cmp[b] + 8;
                    end
            for (p = 0; p < RXP; p = p + 1) if (!qf[p]) begin
                sel_ok = 0;
                for (k = 0; k < 2; k = k + 1) begin
                    e = (k + rr) % 2;
                    if (!sel_ok && r_busy[e] && r_wr[e] < r_recv[e] && rvl[e * NS + (r_wr[e] / 8) % NS]) begin
                        qf[p] = 1; qfb[p] = e; qfo[p] = r_wr[e]; r_wr[e] = r_wr[e] + 8; sel_ok = 1;
                    end
                end
                rr = !rr;
            end
            // registered outputs
            tx_v <= tv; tx_tun <= tt; tx_len <= tl; tx_data <= td; tx_req <= tr; tx_asym <= tas;
            rx_room <= {(r_recv[1] - r_cmp[1]) + 256 <= NS * 8 && r_busy[1], (r_recv[0] - r_cmp[0]) + 256 <= NS * 8 && r_busy[0]};
            for (p = 0; p < TXP; p = p + 1) begin pfq[p] <= pf[p]; pfbq[p] <= pfb[p]; pfoq[p] <= pfo[p]; end
            for (p = 0; p < RXP; p = p + 1) begin
                qfq[p] <= qf[p]; qfbq[p] <= qfb[p]; qfoq[p] <= qfo[p]; qdq[p] <= rb[qfb[p] * NS + (qfo[p] / 8) % NS];
            end
        end
    end
endmodule
`endif
`endif
