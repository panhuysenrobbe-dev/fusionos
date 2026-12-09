`timescale 1ns/1ps
// ============================================================================
//  fx_soc.v — Fusion F2 system-on-chip, top level (RV32IMAC cores)
//
//    NX super cores        (dual-issue, 4K-entry gshare + RAS, 1-cycle multiplier, 16-cycle divider)
//    NP performance cores  (256-entry gshare + RAS, 1-cycle multiplier, 32-cycle divider)
//    NE efficiency cores   (static predictor, 4-cycle multiplier, 32-cycle divider)
//    crossbar with 4 interleaved RAM banks (RAM_WORDS, up to 512 MB) + I/O port + display memory (32 MB)
//    CLINT (timer + inter-processor interrupts), DMA, NPU, GPU, display controller (scan-out DMA), SYS
//
//  Memory map
//    0x0200_0000  CLINT              0x1000_0000  SYS (console, power, info)
//    0x1000_1000  DMA registers      0x1000_2000  NPU registers
//    0x1000_3000  GPU registers      0x1000_4000  display controller registers
//    0x1000_5000  GEMV engine (DEEPX-style NPU subsystem, F3 and X1)
//    0x6000_0000  NPU memory: the NPU's own LPDDR5X channel (64 MB modelled)
//    0x1100_0000  NPU buffers        0x1200_0000  GPU raster VRAM (160x120 RGB565)
//    0x1000_6000  I2C controller + hinge-angle monitor   0x1000_7000  power management unit (clock gating)
//    0x1F00_0000  board test fixture (simulation only: moves the hinge, removes the magnet)
//    0x4000_0000  display memory     (32 MB: 1080x2340 ARGB8888 frames, 9.64 MB each)
//    0x8000_0000  RAM (boot address, up to 0x9FFF_FFFF = 512 MB)
//    X1 only: 0x1000_8000 USB4 v2 / Thunderbolt 5 router, 0x1000_9000 wireless hub (Wi-Fi 8, 5G-Advanced, Bluetooth 7);
//    0x1000_5000 is the generation-3 NPU (8 LPDDR5X channels, PIM, 2:4 sparse INT4), the PMU has thermal DVFS
// ============================================================================
// X1 upgrade (2026-11-30): DX-M2-class NPU gen 3, zHBM option, thermal DVFS, USB4 v2 / Thunderbolt 5, wireless hub.
// On for every X1 build; -DFX_X1_LEGACY builds the X1 before the upgrade. The two liveness fixes (store-buffer aging in
// fx_ooo, fill-cancel bypass in fx_l1d) are in every core of both chips.
`ifdef FX_X1
 `ifndef FX_X1_LEGACY
  `define FX_X1UP
 `endif
`endif
module fx_soc #(
    parameter NX = 2,
    parameter NP = 4,
    parameter NE = 4,
    parameter RAM_WORDS = 65536,
    parameter FB_DW     = 4194304              // display memory in doublewords (32 MB)
)(
    input  wire clk,
    input  wire rst,
    output reg  poweroff,
    output reg  [31:0] exit_code,
    // panel interface (stands in for the MIPI DSI link)
    output wire        px_valid,
    output wire [63:0] px_data,
    output wire [11:0] px_x, px_y,
    output wire        px_vsync,
    // I2C bus to the hinge sensor (open drain: 1 = pull low)
    output wire        i2c_scl_o, i2c_sda_o,
    input  wire        i2c_scl_i, i2c_sda_i,
    // board test fixture window 0x1F00_0000 (simulation only)
    output wire        fx_sel,
    output wire [7:0]  fx_addr,
    output wire [31:0] fx_wdata,
    output wire [3:0]  fx_wstrb,
    input  wire [31:0] fx_rdata
);
    localparam NH = NX + NP + NE;
`ifdef FX_X1UP
    localparam NU = 7;                         // X1 upgrade: USB4 router DMA ports (3 read, 2 write) + wireless hub (2)
`else
    localparam NU = 0;
`endif
    localparam NM = NH + 2 + NU;               // + DMA + display scan-out (+ USB4 router)
    localparam ND = NH + 1;                    // display master index
`ifndef SYNTHESIS
    reg  po_q = 1'b0;                          // statistics print once, on the clock power-off is requested
    always @(posedge clk) po_q <= poweroff;
    wire po_edge = poweroff && !po_q;
`endif

    wire [32*NH-1:0] i_addr;
    wire [160*NH-1:0] i_data;
    wire [NM-1:0]    m_req, m_ready;
    wire [3*NM-1:0]  m_op;
    wire [5*NM-1:0]  m_amo;
    wire [32*NM-1:0] m_addr;
    wire [64*NM-1:0] m_wdata, m_rdata;        // 64-bit crossbar data path
    wire [8*NM-1:0]  m_wstrb;
    // core-side ports (the L1 caches sit between these and the crossbar)
    wire [32*NH-1:0] ci_addr;
    wire [160*NH-1:0] ci_data;
    wire [NH-1:0]    ci_rdy, cm_req, cm_ready;
    wire [3*NH-1:0]  cm_op;
    wire [5*NH-1:0]  cm_amo;
    wire [32*NH-1:0] cm_addr;
    wire [64*NH-1:0] cm_wdata, cm_rdata;
    wire [8*NH-1:0]  cm_wstrb;
    wire [NH-1:0]    cm_lock;
    wire [NM-1:0]    m_lock;
    assign m_lock[NH] = 1'b0;                  // DMA never locks
    assign m_lock[ND] = 1'b0;
    wire [31:0] dma_w32, dma_r32; wire [3:0] dma_s4;
    // writes completed on the crossbar this clock (coherence snoop)
    wire [NM-1:0]    wev;
    // write-back data caches (2026-12-01): each L1D says which masters' requests / which instruction-cache fills touch a
    // line it holds dirty; those wait at the crossbar until it has written the line back
    wire [NM*NH-1:0] dq_all;
    wire [NH*NH-1:0] di_all;
    wire [NH-1:0]    iq_v;
    wire [27*NH-1:0] iq_line;
    reg  [NM-1:0]    blk;
    reg  [NH-1:0]    iblk;
    integer bq, bc;
    always @(*) begin
        blk = {NM{1'b0}}; iblk = {NH{1'b0}};
        for (bq = 0; bq < NH; bq = bq + 1) begin
            blk = blk | dq_all[NM*bq +: NM];
            iblk = iblk | di_all[NH*bq +: NH];
        end
    end
    wire [NM-1:0]    m_req_f = m_req & ~blk;   // to the crossbar
`ifdef FX_WT
    localparam L1WB = 0;                       // -DFX_WT: write-through data caches (the design before 2026-12-01)
`else
    localparam L1WB = 1;
`endif
`ifdef FX_NOPF
    localparam L1PF = 0;
`else
    localparam L1PF = 1;
`endif
    genvar q;
    generate for (q = 0; q < NM; q = q + 1) begin : snoop
        assign wev[q] = m_req[q] && m_ready[q] && (m_op[3*q +: 3] == 3'd1 || m_op[3*q +: 3] == 3'd2 || m_op[3*q +: 3] == 3'd4);
    end endgenerate
`ifndef FX_L2LAT
`define FX_L2LAT 12
`endif
    generate for (q = 0; q < NH; q = q + 1) begin : l1
`ifdef FX_CACHE
        localparam CL = (q < NX) ? 0 : (q < NX + NP) ? 1 : 2;
`ifdef FX_X1
        localparam LN = CL == 0 ? 1024 : CL == 1 ? 512 : 256;     // X1: 32 / 16 / 8 KB each for I and D
`else
        localparam LN = CL == 0 ? 512 : CL == 1 ? 256 : 128;      // 16 / 8 / 4 KB each for I and D
`endif
        wire [31:0] ih, im, dh, dm;
        // the out-of-order cores fetch up to 4 instructions: a 5-word window (in-order cores: 3 words)
`ifdef FX_OOO
`ifdef FX_W3
        localparam WW = 3;
`else
        localparam WW = (q < NX) ? 5 : 3;
`endif
`else
        localparam WW = 3;
`endif
        fx_l1i #(.LINES(LN), .LAT(`FX_L2LAT), .NM(NM), .WW(WW)) ic (.clk(clk), .rst(rst),
            .c_addr(ci_addr[32*q +: 32]), .c_data(ci_data[160*q +: 160]), .c_ready(ci_rdy[q]),
            .m_addr(i_addr[32*q +: 32]), .m_data(i_data[160*q +: 160]), .s_ev(wev), .s_addr(m_addr),
            .q_v(iq_v[q]), .q_line(iq_line[27*q +: 27]), .blk(iblk[q]),
            .st_hit(ih), .st_miss(im));
        wire [31:0] dwb, dpf, dpfh, dloc;
        fx_l1d #(.LINES(LN), .LAT(`FX_L2LAT), .ID(q), .NM(NM), .NI(NH), .WB(L1WB), .PF(L1PF)) dc (.clk(clk), .rst(rst),
            .c_req(cm_req[q]), .c_op(cm_op[3*q +: 3]), .c_amo(cm_amo[5*q +: 5]), .c_addr(cm_addr[32*q +: 32]),
            .c_wdata(cm_wdata[64*q +: 64]), .c_wstrb(cm_wstrb[8*q +: 8]), .c_ready(cm_ready[q]), .c_rdata(cm_rdata[64*q +: 64]),
            .m_req(m_req[q]), .m_op(m_op[3*q +: 3]), .m_amo(m_amo[5*q +: 5]), .m_addr(m_addr[32*q +: 32]),
            .m_wdata(m_wdata[64*q +: 64]), .m_wstrb(m_wstrb[8*q +: 8]), .m_ready(m_ready[q]), .m_rdata(m_rdata[64*q +: 64]),
            .s_ev(wev), .s_addr(m_addr), .q_req(m_req), .q_addr(m_addr), .qi_v(iq_v), .qi_line(iq_line),
            .dq(dq_all[NM*q +: NM]), .di(di_all[NH*q +: NH]),
            .st_hit(dh), .st_miss(dm), .st_wb(dwb), .st_pf(dpf), .st_pfhit(dpfh), .st_local(dloc));
        assign m_lock[q] = cm_lock[q];
`ifndef SYNTHESIS
        always @(posedge clk) if (po_edge && !rst)
            $display("CACHE hart=%0d ihit=%0d imiss=%0d dhit=%0d dmiss=%0d dwb=%0d dpf=%0d dpfhit=%0d dlocal=%0d", q, ih, im, dh, dm,
                     dwb, dpf, dpfh, dloc);
`endif
`else
        assign i_addr[32*q +: 32] = ci_addr[32*q +: 32]; assign ci_data[160*q +: 160] = i_data[160*q +: 160]; assign ci_rdy[q] = 1'b1;
        assign m_req[q] = cm_req[q]; assign m_op[3*q +: 3] = cm_op[3*q +: 3]; assign m_amo[5*q +: 5] = cm_amo[5*q +: 5];
        assign m_addr[32*q +: 32] = cm_addr[32*q +: 32]; assign m_wdata[64*q +: 64] = cm_wdata[64*q +: 64];
        assign m_wstrb[8*q +: 8] = cm_wstrb[8*q +: 8]; assign m_lock[q] = cm_lock[q]; assign cm_ready[q] = m_ready[q]; assign cm_rdata[64*q +: 64] = m_rdata[64*q +: 64];
        assign dq_all[NM*q +: NM] = {NM{1'b0}}; assign di_all[NH*q +: NH] = {NH{1'b0}}; assign iq_v[q] = 1'b0; assign iq_line[27*q +: 27] = 27'd0;
`endif
    end endgenerate
    wire [NH-1:0]    irq_t, irq_s;
    // ---- clock gating: each core's clock passes a glitch-free gate (latch while the clock is low + AND)
    wire [NH-1:0]    cen, gclk, wfi_w;
    genvar cgi;
    generate for (cgi = 0; cgi < NH; cgi = cgi + 1) begin : cg
        reg en_l = 1'b1;
        always @(*) if (!clk) en_l = cen[cgi];
        assign gclk[cgi] = clk & en_l;
    end endgenerate
    wire [63:0]      mtime;

    genvar g;
`ifdef FX_RV64
`define INO_WD cm_wdata[64*g +: 64]
`define INO_WS cm_wstrb[8*g +: 8]
`define INO_RD cm_rdata[64*g +: 64]
`define INO_WDO cm_wdata[64*g +: 64]
`define INO_WSO cm_wstrb[8*g +: 8]
`define INO_RDO cm_rdata[64*g +: 64]
`else
`define INO_WD iw32
`define INO_WS is32
`define INO_RD ir32
`define INO_WDO ow32
`define INO_WSO os32
`define INO_RDO or32
`endif
    generate for (g = 0; g < NH; g = g + 1) begin : hart
        wire [31:0] ow32, or32, iw32, ir32;    // 32-bit cores: data to/from fx_a32
        wire [3:0]  os32, is32;
        localparam CLS = (g < NX) ? 0 : (g < NX + NP) ? 1 : 2;     // 0 super, 1 perf, 2 eff
`ifdef FX_OOO
        if (CLS == 0) begin : ooo
        fx_ooo #(.HARTID(g), .GHR_BITS(12)
`ifdef FX_RV64
                 , .XLEN(64), .DW(64)
`endif
`ifdef FX_FPU
                 , .FPU(1)
`endif
`ifdef FX_SMODE
                 , .SMODE(1)
`endif
`ifdef FX_GSHARE
                 , .BPRED(0)
`endif
`ifdef FX_ALU2
                 , .ALUS(2)
`endif
`ifdef FX_ALU3
                 , .ALUS(3)
`endif
`ifdef FX_WIN0
                 , .WIN(0)
`endif
`ifdef FX_W3
                 , .WIDE(0)
`endif
                 ) cpu (
            .clk(gclk[g]), .rst(rst),
            .i_addr(ci_addr[32*g +: 32]), .i_data(ci_data[160*g +: 160]), .i_ready(ci_rdy[g]),
            .d_req(cm_req[g]), .d_op(cm_op[3*g +: 3]), .d_amo(cm_amo[5*g +: 5]),
            .d_addr(cm_addr[32*g +: 32]), .d_wdata(`INO_WDO),
            .d_wstrb(`INO_WSO), .d_ready(cm_ready[g]), .d_rdata(`INO_RDO),
            .irq_timer(irq_t[g]), .irq_soft(irq_s[g]), .irq_ext(1'b0), .wfi_o(wfi_w[g]), .mtime(mtime));
            assign cm_lock[g] = 1'b0;
`ifndef FX_RV64
            fx_a32 ad (.addr(cm_addr[32*g +: 32]), .wdata32(ow32), .wstrb4(os32), .wdata64(cm_wdata[64*g +: 64]),
                       .wstrb8(cm_wstrb[8*g +: 8]), .rdata64(cm_rdata[64*g +: 64]), .rdata32(or32));
`endif
        end else begin : ino
`else
        begin : ino
`endif
`ifdef FX_X1
        localparam BIG = (CLS < 2);                 // X1: Performance cores get the dual-issue configuration
`else
        localparam BIG = (CLS == 0);
`endif
        fx_core #(.HARTID(g), .BPRED(CLS < 2 ? 1 : 0), .FAST_MUL(CLS < 2 ? 1 : 0),
`ifdef FX_FPU
                  .FPU(1),
`endif
`ifdef FX_SMODE
                  .SMODE(1),
`endif
                  .GHR_BITS(BIG ? 12 : 8), .DIV_BITS(BIG ? 2 : 1), .MUL_BITS(8),
                  .WIDTH(BIG ? 2 : 1)
`ifdef FX_RV64
                  , .XLEN(64), .DW(64)
`endif
                  ) cpu (
            .clk(gclk[g]), .rst(rst),
            .i_addr(ci_addr[32*g +: 32]), .i_data(ci_data[160*g +: 160]), .i_ready(ci_rdy[g]),
            .d_req(cm_req[g]), .d_op(cm_op[3*g +: 3]), .d_amo(cm_amo[5*g +: 5]),
            .d_addr(cm_addr[32*g +: 32]), .d_wdata(`INO_WD),
            .d_wstrb(`INO_WS), .d_ready(cm_ready[g]), .d_rdata(`INO_RD), .d_lock(cm_lock[g]),
            .irq_timer(irq_t[g]), .irq_soft(irq_s[g]), .irq_ext(1'b0), .wfi_o(wfi_w[g]), .mtime(mtime));
`ifndef FX_RV64
        fx_a32 ad (.addr(cm_addr[32*g +: 32]), .wdata32(iw32), .wstrb4(is32), .wdata64(cm_wdata[64*g +: 64]),
                   .wstrb8(cm_wstrb[8*g +: 8]), .rdata64(cm_rdata[64*g +: 64]), .rdata32(ir32));
`endif
        end
    end endgenerate

`ifndef SYNTHESIS
    generate for (g = 0; g < NH; g = g + 1) begin : stats
`ifdef FX_OOO
        if (g < NX) begin : so
        always @(posedge clk) if (po_edge && !rst)
            $display("STAT hart=%0d cycles=%0d instret=%0d branches=%0d mispredicts=%0d mem_stall=%0d muldiv_stall=%0d loaduse=%0d irqs=%0d",
                g, hart[g].ooo.cpu.c_cycle, hart[g].ooo.cpu.c_instret, hart[g].ooo.cpu.c_br, hart[g].ooo.cpu.c_miss,
                hart[g].ooo.cpu.c_smem, hart[g].ooo.cpu.c_sex, hart[g].ooo.cpu.c_sld, hart[g].ooo.cpu.c_irq);
        end else begin : si
        always @(posedge clk) if (po_edge && !rst)
            $display("STAT hart=%0d cycles=%0d instret=%0d branches=%0d mispredicts=%0d mem_stall=%0d muldiv_stall=%0d loaduse=%0d irqs=%0d",
                g, hart[g].ino.cpu.c_cycle, hart[g].ino.cpu.c_instret, hart[g].ino.cpu.c_br, hart[g].ino.cpu.c_miss,
                hart[g].ino.cpu.c_smem, hart[g].ino.cpu.c_sex, hart[g].ino.cpu.c_sld, hart[g].ino.cpu.c_irq);
        end
`else
        always @(posedge clk) if (po_edge && !rst)
            $display("STAT hart=%0d cycles=%0d instret=%0d branches=%0d mispredicts=%0d mem_stall=%0d muldiv_stall=%0d loaduse=%0d irqs=%0d",
                g, hart[g].ino.cpu.c_cycle, hart[g].ino.cpu.c_instret, hart[g].ino.cpu.c_br, hart[g].ino.cpu.c_miss,
                hart[g].ino.cpu.c_smem, hart[g].ino.cpu.c_sex, hart[g].ino.cpu.c_sld, hart[g].ino.cpu.c_irq);
`endif
    end endgenerate
`endif

    wire        io_req;
    wire [31:0] io_addr, io_wdata;
    wire [3:0]  io_wstrb;
    reg  [31:0] io_rdata;
    wire [31:0] stat_conflicts;

    wire [31:0] xp_addr;
    wire        xp_we;
    wire [63:0] xp_wdata, xp_rdata;
    fx_fabric #(.NM(NM), .NC(NH), .RAM_WORDS(RAM_WORDS), .FB_DW(FB_DW)) fabric (
        .clk(clk), .rst(rst), .i_addr(i_addr), .i_data(i_data),
        .m_req(m_req_f), .m_op(m_op), .m_amo(m_amo), .m_addr(m_addr),
        .m_wdata(m_wdata), .m_wstrb(m_wstrb), .m_lock(m_lock), .m_ready(m_ready), .m_rdata(m_rdata),
        .io_req(io_req), .io_addr(io_addr), .io_wdata(io_wdata), .io_wstrb(io_wstrb),
        .io_rdata(io_rdata), .xp_addr(xp_addr), .xp_we(xp_we), .xp_wdata(xp_wdata), .xp_rdata(xp_rdata),
        .stat_conflicts(stat_conflicts));

    // ------------------------------------------------------- I/O decode
    wire s_clint = io_req && io_addr[31:16] == 16'h0200;
    wire s_sys   = io_req && io_addr[31:12] == 20'h10000;
    wire s_dma   = io_req && io_addr[31:12] == 20'h10001;
    wire s_npur  = io_req && io_addr[31:12] == 20'h10002;
    wire s_gpur  = io_req && io_addr[31:12] == 20'h10003;
    wire s_disp  = io_req && io_addr[31:12] == 20'h10004;
    wire s_npum  = io_req && io_addr[31:16] == 16'h1100;
    wire s_npx   = io_req && io_addr[31:12] == 20'h10005;
    wire s_i2c   = io_req && io_addr[31:12] == 20'h10006;
    wire s_pmu   = io_req && io_addr[31:12] == 20'h10007;
    wire s_fx    = io_req && io_addr[31:24] == 8'h1F;
    wire s_usb4  = io_req && io_addr[31:12] == 20'h10008;
    wire s_radio = io_req && io_addr[31:12] == 20'h10009;
    wire s_gpum  = io_req && io_addr[31:20] == 12'h120;

    wire [31:0] r_clint, r_dma, r_npu, r_gpu, r_disp, r_npx, r_i2c, r_pmu, r_usb4, r_radio;
    // ---- X1 upgrade: USB4 Version 2.0 / Thunderbolt 5 router (0x1000_8000), crossbar masters NH+2 .. NH+6
`ifdef FX_X1UP
    localparam MU = NH + 2;
    wire          u_txv, u_rxv, u_asym;
    wire [2:0]    u_txt, u_rxt;
    wire [8:0]    u_txl, u_rxl;
    wire [2047:0] u_txd, u_rxd;
    wire [31:0]   u_txr;
    wire [1:0]    u_room;
    fx_usb4 #(.TXP(3), .RXP(2)) usb4 (.clk(clk), .rst(rst), .sel(s_usb4), .addr(io_addr[7:0]), .wdata(io_wdata),
        .wstrb(io_wstrb), .rdata(r_usb4),
        .m_req(m_req[MU +: 5]), .m_op(m_op[3*MU +: 15]), .m_addr(m_addr[32*MU +: 160]),
        .m_wdata(m_wdata[64*MU +: 320]), .m_wstrb(m_wstrb[8*MU +: 40]), .m_ready(m_ready[MU +: 5]),
        .m_rdata(m_rdata[64*MU +: 320]),
        .tx_v(u_txv), .tx_tun(u_txt), .tx_len(u_txl), .tx_data(u_txd), .tx_req(u_txr), .tx_asym(u_asym),
        .rx_v(u_rxv), .rx_tun(u_rxt), .rx_len(u_rxl), .rx_data(u_rxd), .rx_room(u_room));
    assign m_amo[5*MU +: 5*NU] = 0;
    assign m_lock[MU +: NU] = 0;
    // the USB-C port's far end: a Thunderbolt 5 dock (simulation model)
    fx_tb5dock dock (.clk(clk), .rst(rst), .tx_v(u_txv), .tx_tun(u_txt), .tx_len(u_txl), .tx_data(u_txd), .tx_req(u_txr),
        .tx_asym(u_asym), .rx_v(u_rxv), .rx_tun(u_rxt), .rx_len(u_rxl), .rx_data(u_rxd), .rx_room(u_room));
    // ---- X1 upgrade: wireless data hub (0x1000_9000): Wi-Fi 8, 5G-Advanced, Bluetooth 7; masters NH+7, NH+8
    localparam MR = NH + 7;
    wire [5:0]   a_rxv, a_rxroom, a_txpull, a_txv, a_busy, a_want;
    wire [383:0] a_rxd, a_txd;
    fx_radio radio (.clk(clk), .rst(rst), .sel(s_radio), .addr(io_addr[7:0]), .wdata(io_wdata), .wstrb(io_wstrb),
        .rdata(r_radio), .m_req(m_req[MR +: 2]), .m_op(m_op[3*MR +: 6]), .m_addr(m_addr[32*MR +: 64]),
        .m_wdata(m_wdata[64*MR +: 128]), .m_wstrb(m_wstrb[8*MR +: 16]), .m_ready(m_ready[MR +: 2]), .m_rdata(m_rdata[64*MR +: 128]),
        .d_rxv(a_rxv), .d_rxd(a_rxd), .d_rxroom(a_rxroom), .d_txpull(a_txpull), .d_txv(a_txv), .d_txd(a_txd),
        .d_busy(a_busy), .d_want(a_want));
    // the radios (simulation model)
    fx_airdev air (.clk(clk), .rst(rst), .d_rxv(a_rxv), .d_rxd(a_rxd), .d_rxroom(a_rxroom), .d_txpull(a_txpull),
        .d_txv(a_txv), .d_txd(a_txd), .d_busy(a_busy), .d_want(a_want));
`else
    assign r_usb4 = 32'd0; assign r_radio = 32'd0;
`endif
    wire        npu_busy, gpu_busy;

    fx_clint #(.NH(NH)) clint (.clk(clk), .rst(rst), .sel(s_clint), .addr(io_addr[15:0]),
        .wdata(io_wdata), .wstrb(io_wstrb), .rdata(r_clint),
        .irq_timer(irq_t), .irq_soft(irq_s), .mtime(mtime));

    fx_dma dma (.clk(clk), .rst(rst), .sel(s_dma), .addr(io_addr[7:0]), .wdata(io_wdata),
        .wstrb(io_wstrb), .rdata(r_dma),
        .m_req(m_req[NH]), .m_op(m_op[3*NH +: 3]), .m_addr(m_addr[32*NH +: 32]),
        .m_wdata(dma_w32), .m_wstrb(dma_s4),
        .m_ready(m_ready[NH]), .m_rdata(dma_r32));
    fx_a32 dma_ad (.addr(m_addr[32*NH +: 32]), .wdata32(dma_w32), .wstrb4(dma_s4), .wdata64(m_wdata[64*NH +: 64]),
                   .wstrb8(m_wstrb[8*NH +: 8]), .rdata64(m_rdata[64*NH +: 64]), .rdata32(dma_r32));
    assign m_amo[5*NH +: 5] = 5'd0;

`ifndef FX_DISP_W
`define FX_DISP_W 1080
`define FX_DISP_H 2340
`define FX_DISP_VT 2400
`define FX_DISP_LCLK 6944
`endif
    // ---- DEEPX-style NPU subsystem: dedicated LPDDR5X channel + hardwired INT8 GEMV (+ PIM with -DPIM_SIM)
    // On for both chips: F3 from phase 1, X1 from phase 2. -DFX_NO_DEEPX builds the chip without it.
`ifndef FX_NO_DEEPX
 `define FX_DEEPX_ON
`endif
`ifndef FX_NPX_MW
 `define FX_NPX_MW 8388608
`endif
    wire npx_busy, npx_sr, npu_ce;
`ifdef FX_DEEPX_ON
    // X1: second generation (DX-M2 class: 8 LPDDR5X channels or zHBM, W4A8, LPDDR5X-PIM); -DFX_DXM1 keeps generation 1
 `ifdef FX_X1UP
    fx_npx2 #(.MW(`FX_NPX_MW)) npx (.clk(clk), .rst(rst), .sel(s_npx), .addr(io_addr[7:0]), .wdata(io_wdata),
 `else
    fx_npx #(.MW(`FX_NPX_MW)) npx (.clk(clk), .rst(rst), .sel(s_npx), .addr(io_addr[7:0]), .wdata(io_wdata),
 `endif
        .wstrb(io_wstrb), .rdata(r_npx), .xp_addr(xp_addr), .xp_we(xp_we), .xp_wdata(xp_wdata), .xp_rdata(xp_rdata),
 `ifdef FX_X1UP
        .ce(npu_ce), .sr(npx_sr),
 `endif
        .busy(npx_busy));
 `ifndef FX_X1UP
    assign npx_sr = 1'b0;
 `endif
`else
    assign r_npx = 32'd0; assign xp_rdata = 64'd0; assign npx_busy = 1'b0; assign npx_sr = 1'b0;
`endif
    // ---- I2C controller + hinge monitor
    fx_i2c i2c (.clk(clk), .rst(rst), .sel(s_i2c), .addr(io_addr[7:0]), .wdata(io_wdata), .wstrb(io_wstrb),
        .rdata(r_i2c), .scl_o(i2c_scl_o), .sda_o(i2c_sda_o), .scl_i(i2c_scl_i), .sda_i(i2c_sda_i));
    assign fx_sel = s_fx; assign fx_addr = io_addr[7:0]; assign fx_wdata = io_wdata; assign fx_wstrb = io_wstrb;

    // ---- power management unit: per-core class for its energy model
    function [3*NH-1:0] clsv(input integer dummy);
        integer q;
        begin
            clsv = 0;
            for (q = 0; q < NH; q = q + 1) clsv[3*q +: 3] = (q < NX) ? 3'd0 : (q < NX + NP) ? 3'd1 : 3'd2;
        end
    endfunction
`ifdef FX_X1
    localparam PMU_X1 = 1;
`else
    localparam PMU_X1 = 0;
`endif
    // X1 upgrade: thermal throttling + DVFS in the PMU; the heat path is the simulation model fx_therm_model
`ifdef FX_X1UP
    localparam PMU_TH = 1;
`else
    localparam PMU_TH = 0;
`endif
    wire [19:0] t_die, t_skin;
    wire [2:0]  dvfs_lvl;
    wire [31:0] pw_mw, pn_mw;
    fx_pmu #(.NH(NH), .CLS(clsv(0)), .X1(PMU_X1), .THERM(PMU_TH), .NPU_MW(16'd4870)) pmu (.clk(clk), .rst(rst),
        .sel(s_pmu), .addr(io_addr[7:0]),
        .wdata(io_wdata), .wstrb(io_wstrb), .rdata(r_pmu), .wfi(wfi_w), .busy(m_req[NH-1:0]), .wake(irq_t | irq_s),
        .cen(cen), .npu_busy(npx_busy), .npu_sr(npx_sr), .t_die(t_die), .t_skin(t_skin), .level(dvfs_lvl), .npu_ce(npu_ce),
        .pw_mw(pw_mw), .pn_mw(pn_mw));
`ifdef FX_X1UP
    fx_therm_model therm (.clk(clk), .rst(rst), .pw_mw(pw_mw), .pn_mw(pn_mw), .level(dvfs_lvl), .t_die(t_die), .t_skin(t_skin));
`else
    assign t_die = 20'd25000; assign t_skin = 20'd25000;
`endif
`ifndef SYNTHESIS
    // proof that gating really stops the clock: count the edges each core receives
    generate for (cgi = 0; cgi < NH; cgi = cgi + 1) begin : cge
        reg [63:0] edges = 0, wbusy = 0;
        always @(posedge gclk[cgi]) if (!rst) edges <= edges + 1;
        // a core reaches WFI with an empty pipeline and store buffer, so no write of its own can be pending; its L1 may
        // still finish a refill for a cancelled speculative load (reads only: the L1 keeps its own clock). The PMU's
        // "busy" condition is a second guard; this counts WFI clocks with a write from that core (expected: 0)
        // writes from the core itself while it waits in WFI (the core side of its L1: write-backs the L1 does for
        // other masters are not the core's)
        always @(posedge clk) if (!rst && wfi_w[cgi] && cm_req[cgi] && cm_op[3*cgi +: 3] != 3'd0) wbusy <= wbusy + 1;
        always @(posedge clk) if (po_edge && !rst)
            $display("PMUSTAT hart=%0d clock_edges=%0d run=%0d wfi=%0d gated=%0d wfi_busy=%0d", cgi, edges,
                     pmu.c_run[cgi], pmu.c_wfi[cgi], pmu.c_gat[cgi], wbusy);
    end endgenerate
`endif

    wire disp_irq;                             // vblank: goes to the PLIC once there is one
    fx_disp #(.W(`FX_DISP_W), .H(`FX_DISP_H), .VT(`FX_DISP_VT), .LCLK(`FX_DISP_LCLK)) disp (
        .clk(clk), .rst(rst), .sel(s_disp), .addr(io_addr[7:0]), .wdata(io_wdata), .wstrb(io_wstrb), .rdata(r_disp),
        .m_req(m_req[ND]), .m_op(m_op[3*ND +: 3]), .m_addr(m_addr[32*ND +: 32]), .m_wdata(m_wdata[64*ND +: 64]),
        .m_wstrb(m_wstrb[8*ND +: 8]), .m_ready(m_ready[ND]), .m_rdata(m_rdata[64*ND +: 64]),
        .px_valid(px_valid), .px_data(px_data), .px_x(px_x), .px_y(px_y), .px_vsync(px_vsync), .irq(disp_irq));
    assign m_amo[5*ND +: 5] = 5'd0;

`ifndef FX_NPU_PE
`define FX_NPU_PE 8
`endif
`ifndef FX_GPU_W
`define FX_GPU_W 160
`define FX_GPU_H 120
`endif
    fx_npu #(.PE(`FX_NPU_PE)) npu (.clk(clk), .rst(rst), .sel_reg(s_npur), .sel_mem(s_npum),
        .addr(io_addr[15:0]), .wdata(io_wdata), .wstrb(io_wstrb), .rdata(r_npu), .busy(npu_busy));

    fx_gpu #(.W(`FX_GPU_W), .H(`FX_GPU_H)) gpu (.clk(clk), .rst(rst), .sel_reg(s_gpur), .sel_mem(s_gpum),
        .addr(io_addr[19:0]), .wdata(io_wdata), .wstrb(io_wstrb), .rdata(r_gpu), .busy(gpu_busy));

    // ------------------------------------------------------------- SYS
    reg [31:0] sys_scratch;
    always @(*) begin
        io_rdata = 32'd0;
        if (s_clint) io_rdata = r_clint;
        if (s_dma)   io_rdata = r_dma;
        if (s_disp)  io_rdata = r_disp;
        if (s_npx)   io_rdata = r_npx;
        if (s_i2c)   io_rdata = r_i2c;
        if (s_pmu)   io_rdata = r_pmu;
        if (s_fx)    io_rdata = fx_rdata;
        if (s_usb4)  io_rdata = r_usb4;
        if (s_radio) io_rdata = r_radio;
        if (s_npur || s_npum) io_rdata = r_npu;
        if (s_gpur || s_gpum) io_rdata = r_gpu;
        // word-decoded, so byte loads work; word 0x04 reads 0x6000 so a 16550-style driver that polls LSR
        // (byte 0x05) for "transmitter empty" (0x20/0x40) before writing THR (byte 0x00) works unchanged
        if (s_sys) case ({io_addr[7:2], 2'b00})
            8'h04: io_rdata = 32'h0000_6000;
            8'h08: io_rdata = NH;
            8'h0C: io_rdata = NX;
            8'h18: io_rdata = NP;
            8'h10: io_rdata = sys_scratch;
            8'h14: io_rdata = stat_conflicts;
            8'h1C: io_rdata = RAM_WORDS * 4;          // RAM size in bytes
            default: io_rdata = 32'd0;
        endcase
    end
    always @(posedge clk) begin
        if (rst) begin poweroff <= 0; exit_code <= 0; sys_scratch <= 0; end
        else if (s_sys && io_wstrb != 4'd0) case (io_addr[7:0])
`ifndef SYNTHESIS
            8'h00: $write("%c", io_wdata[7:0]);
`endif
            // power-off needs a full 32-bit store, so a 16550 driver's byte write to MCR (0x04) is harmless
            8'h04: if (io_wstrb == 4'hF) begin poweroff <= 1; exit_code <= io_wdata; end
            8'h10: sys_scratch <= io_wdata;
            default: ;
        endcase
    end
endmodule
