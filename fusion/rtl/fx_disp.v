`timescale 1ns/1ps
// ============================================================================
//  fx_disp.v — display controller with its own scan-out DMA (phone panel, 60 Hz)
//
//  * reads the frame from display memory (default 0x4000_0000) one line at a time, 8 bytes (2 pixels)
//    per crossbar transfer, and streams the pixels to the panel interface (px_*)
//  * pixel format ARGB8888: one 32-bit little-endian word per pixel, 0xAARRGGBB (byte 0 = blue);
//    the lower-addressed pixel of each pair is px_data[31:0]
//  * timing: VTOTAL lines of LINE_CLKS clocks; lines 0..H-1 are active, the rest is vertical blanking.
//    Defaults: 2400 x 6944 clocks = 16,665,600 clocks = 60.0 Hz at 1 GHz
//  * a line that is not fetched before its slot ends counts as an underrun (the rest of it is dropped)
//  * BASE is latched at the start of each frame, so writing it during a frame flips pages tear-free
//
//  Registers (0x1000_4000, 32-bit access):
//    00 CTRL      bit0 enable (1 after reset), bit1 vblank interrupt enable
//    04 STATUS    bit0 in vblank, bit1 vblank pending (sticky; write 1 to bit1 to clear), bit2 enabled
//    08 BASE      frame address (8-byte aligned); used from the next frame start
//    0C WIDTH     pixels (read only)          10 HEIGHT  lines (read only)
//    14 STRIDE    bytes per line (default WIDTH*4, multiple of 8)
//    18 FORMAT    0x3432_5241 = 'AR24' (DRM fourcc of ARGB8888, read only)
//    1C FRAME     frames completed             20 LINE    line being scanned
//    24 LINE_CLKS clocks per line (default 6944)
//    28 VTOTAL    lines per frame incl. blanking (read only)
//    2C UNDERRUN  lines not fetched in time    30 CUR_BASE frame address being scanned now
//  irq (vblank pending && enabled) is an output for the interrupt controller that comes with the PLIC step;
//  until then software polls FRAME or STATUS.
// ============================================================================
module fx_disp #(
    parameter W     = 1080,
    parameter H     = 2340,
    parameter VT    = 2400,
    parameter LCLK  = 6944,
    parameter BASE0 = 32'h4000_0000
)(
    input  wire        clk, rst,
    // registers
    input  wire        sel,
    input  wire [7:0]  addr,
    input  wire [31:0] wdata,
    input  wire [3:0]  wstrb,
    output reg  [31:0] rdata,
    // scan-out DMA (crossbar master, read only)
    output wire        m_req,
    output wire [2:0]  m_op,
    output wire [31:0] m_addr,
    output wire [63:0] m_wdata,
    output wire [7:0]  m_wstrb,
    input  wire        m_ready,
    input  wire [63:0] m_rdata,
    // panel interface: two pixels per beat
    output reg         px_valid,
    output reg  [63:0] px_data,
    output reg  [11:0] px_x,           // first pixel of the pair
    output reg  [11:0] px_y,
    output reg         px_vsync,       // one clock at the start of every frame
    output wire        irq
);
    reg        en, ie, pend, fetch;
    reg [31:0] base, cbase, stride, lclk, row, frames, under, tick;
    reg [11:0] line, fx;

    assign m_req   = fetch;
    assign m_op    = 3'd0;
    assign m_addr  = row + {17'd0, fx, 3'b000};
    assign m_wdata = 64'd0;
    assign m_wstrb = 8'd0;
    assign irq     = pend && ie;

    wire vbl = (line >= H);
    always @(*) case (addr)
        8'h00: rdata = {30'd0, ie, en};
        8'h04: rdata = {29'd0, en, pend, vbl};
        8'h08: rdata = base;
        8'h0C: rdata = W;
        8'h10: rdata = H;
        8'h14: rdata = stride;
        8'h18: rdata = 32'h3432_5241;
        8'h1C: rdata = frames;
        8'h20: rdata = {20'd0, line};
        8'h24: rdata = lclk;
        8'h28: rdata = VT;
        8'h2C: rdata = under;
        8'h30: rdata = cbase;
        default: rdata = 32'd0;
    endcase

    wire [11:0] nline = (line == VT - 1) ? 12'd0 : line + 12'd1;
    always @(posedge clk) begin
        px_valid <= 1'b0;
        px_vsync <= 1'b0;
        if (rst) begin
            en <= 1'b1; ie <= 1'b0; pend <= 1'b0; fetch <= 1'b0;
            base <= BASE0; cbase <= BASE0; stride <= W * 4; lclk <= LCLK;
            frames <= 0; under <= 0; row <= BASE0;
            line <= VT - 1; tick <= LCLK - 1; fx <= 0;           // the first frame starts on the next clock
        end else begin
            if (sel && wstrb != 4'd0) case (addr)
                8'h00: begin en <= wdata[0]; ie <= wdata[1]; end
                8'h04: if (wdata[1]) pend <= 1'b0;
                8'h08: base <= {wdata[31:3], 3'b000};
                8'h14: stride <= {wdata[31:3], 3'b000};
                8'h24: lclk <= (wdata < W / 2 + 4) ? W / 2 + 4 : wdata;
                default: ;
            endcase
            if (!en) begin
                fetch <= 1'b0; line <= VT - 1; tick <= lclk - 1;
            end else begin
                if (fetch && m_ready) begin
                    px_valid <= 1'b1; px_data <= m_rdata; px_x <= {fx[10:0], 1'b0}; px_y <= line;
                    fx <= fx + 12'd1;
                    if (fx == W / 2 - 1) fetch <= 1'b0;
                end
                if (tick >= lclk - 1) begin                       // end of a line slot
                    tick <= 0;
                    if (fetch && !(m_ready && fx == W / 2 - 1)) begin under <= under + 1; fetch <= 1'b0; end
                    if (line == H - 1) begin frames <= frames + 1; pend <= 1'b1; end
                    line <= nline;
                    if (nline == 0) begin cbase <= base; row <= base; px_vsync <= 1'b1; end
                    else row <= row + stride;
                    if (nline < H) begin fetch <= 1'b1; fx <= 0; end
                end else tick <= tick + 1;
            end
        end
    end
endmodule
