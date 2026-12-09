`timescale 1ns/1ps
// ============================================================================
//  fx_clint.v — core-local interruptor (SiFive-compatible register layout)
//    +0x0000 + 4*h   msip[h]        software interrupt (inter-processor IRQ)
//    +0x4000 + 8*h   mtimecmp[h]    64-bit timer compare
//    +0xBFF8         mtime          64-bit timer, +1 per clock
// ============================================================================
module fx_clint #(parameter NH = 2) (
    input  wire          clk, rst,
    input  wire          sel,
    input  wire [15:0]   addr,
    input  wire [31:0]   wdata,
    input  wire [3:0]    wstrb,
    output reg  [31:0]   rdata,
    output wire [NH-1:0] irq_timer,
    output wire [NH-1:0] irq_soft,
    output reg  [63:0]   mtime
);
    reg [64*NH-1:0] cmp;
    reg [NH-1:0]    msip;
    integer h;
    genvar g;
    generate for (g = 0; g < NH; g = g + 1) begin : irq
        assign irq_timer[g] = (mtime >= cmp[64*g +: 64]);
        assign irq_soft[g]  = msip[g];
    end endgenerate

    always @(*) begin
        rdata = 32'd0;
        for (h = 0; h < NH; h = h + 1) begin
            if (addr == 16'h0000 + 4*h) rdata = {31'd0, msip[h]};
            if (addr == 16'h4000 + 8*h) rdata = cmp[64*h +: 32];
            if (addr == 16'h4004 + 8*h) rdata = cmp[64*h+32 +: 32];
        end
        if (addr == 16'hBFF8) rdata = mtime[31:0];
        if (addr == 16'hBFFC) rdata = mtime[63:32];
    end

    always @(posedge clk) begin
        if (rst) begin
            mtime <= 64'd0;
            for (h = 0; h < NH; h = h + 1) begin cmp[64*h +: 64] <= {64{1'b1}}; msip[h] <= 1'b0; end
        end else begin
            mtime <= mtime + 64'd1;
            if (sel && wstrb != 4'd0) begin
                for (h = 0; h < NH; h = h + 1) begin
                    if (addr == 16'h0000 + 4*h) msip[h] <= wdata[0];
                    if (addr == 16'h4000 + 8*h) cmp[64*h +: 32]  <= wdata;
                    if (addr == 16'h4004 + 8*h) cmp[64*h+32 +: 32] <= wdata;
                end
                if (addr == 16'hBFF8) mtime[31:0]  <= wdata;
                if (addr == 16'hBFFC) mtime[63:32] <= wdata;
            end
        end
    end
endmodule
