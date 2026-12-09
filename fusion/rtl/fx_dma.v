`timescale 1ns/1ps
// ============================================================================
//  fx_dma.v — DMA copy engine (bus master + control registers)
//    +0x00 SRC   +0x04 DST   +0x08 LEN (bytes, multiple of 4)
//    +0x0C CTRL  write 1 = start
//    +0x10 STATUS bit0 = busy
//    +0x14 DONE  number of completed transfers
//    +0x18 CYCLES cycles taken by the last transfer
//  Copies one word per read+write pair; can move data between SRAM, NPU
//  buffers and GPU VRAM while the CPUs keep running.
// ============================================================================
module fx_dma (
    input  wire        clk, rst,
    // registers
    input  wire        sel,
    input  wire [7:0]  addr,
    input  wire [31:0] wdata,
    input  wire [3:0]  wstrb,
    output reg  [31:0] rdata,
    // bus master
    output wire        m_req,
    output wire [2:0]  m_op,
    output wire [31:0] m_addr,
    output wire [31:0] m_wdata,
    output wire [3:0]  m_wstrb,
    input  wire        m_ready,
    input  wire [31:0] m_rdata
);
    reg [31:0] src, dst, len, done_cnt, cyc, cur_s, cur_d, left, buf_w;
    reg [1:0]  st;                 // 0 idle, 1 read, 2 write
    localparam IDLE = 2'd0, RD = 2'd1, WR = 2'd2;

    assign m_req   = (st != IDLE);
    assign m_op    = (st == WR) ? 3'd1 : 3'd0;
    assign m_addr  = (st == WR) ? cur_d : cur_s;
    assign m_wdata = buf_w;
    assign m_wstrb = (st == WR) ? 4'b1111 : 4'b0000;

    always @(*) case (addr)
        8'h00: rdata = src;
        8'h04: rdata = dst;
        8'h08: rdata = len;
        8'h10: rdata = {31'd0, st != IDLE};
        8'h14: rdata = done_cnt;
        8'h18: rdata = cyc;
        default: rdata = 32'd0;
    endcase

    always @(posedge clk) begin
        if (rst) begin
            st <= IDLE; src <= 0; dst <= 0; len <= 0; done_cnt <= 0; cyc <= 0;
        end else begin
            if (sel && wstrb != 4'd0 && st == IDLE) case (addr)
                8'h00: src <= wdata;
                8'h04: dst <= wdata;
                8'h08: len <= wdata;
                8'h0C: if (wdata[0] && len != 0) begin
                           st <= RD; cur_s <= src; cur_d <= dst; left <= len; cyc <= 0;
                       end
                default: ;
            endcase
            if (st != IDLE) cyc <= cyc + 1;
            case (st)
                RD: if (m_ready) begin buf_w <= m_rdata; st <= WR; end
                WR: if (m_ready) begin
                        cur_s <= cur_s + 4; cur_d <= cur_d + 4; left <= left - 4;
                        if (left <= 4) begin st <= IDLE; done_cnt <= done_cnt + 1; end
                        else st <= RD;
                    end
                default: ;
            endcase
        end
    end
endmodule
