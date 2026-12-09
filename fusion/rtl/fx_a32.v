`timescale 1ns/1ps
// fx_a32.v — puts a 32-bit master on the 64-bit crossbar: the word goes on the half selected by
// address bit 2 (same data on both halves, byte enables pick the half), reads return that half.
module fx_a32 (
    input  wire [31:0] addr,
    input  wire [31:0] wdata32,
    input  wire [3:0]  wstrb4,
    output wire [63:0] wdata64,
    output wire [7:0]  wstrb8,
    input  wire [63:0] rdata64,
    output wire [31:0] rdata32
);
    assign wdata64 = {wdata32, wdata32};
    assign wstrb8  = addr[2] ? {wstrb4, 4'd0} : {4'd0, wstrb4};
    assign rdata32 = addr[2] ? rdata64[63:32] : rdata64[31:0];
endmodule
