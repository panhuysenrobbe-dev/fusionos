`timescale 1ns/1ps
// ============================================================================
//  fx_exu.v — one integer execution lane: ALU, branch compare, next-PC,
//  link / LUI / AUIPC result and load/store address
// ============================================================================
module fx_exu #(parameter XLEN = 32, parameter PCW = 32) (
    input  wire [PCW-1:0] pc,
    input  wire [XLEN-1:0] imm, a, b,     // a = rs1 value, b = rs2 value (forwarded)
    input  wire [2:0]  f3,
    input  wire        bit30, immsel, br, jal, jalr, lui, auipc, cmp,
    input  wire        w,                 // RV64 word op
    output reg  [XLEN-1:0] res,
    output wire [PCW-1:0] next_pc,
    output wire [XLEN-1:0] addr,
    output reg         take
);
    localparam SB = (XLEN == 64) ? 6 : 5;
    wire [XLEN-1:0] bb = immsel ? imm : b;
    wire        alt    = immsel ? (f3 == 3'd5 && bit30) : bit30;
    wire [SB-1:0] shamt = bb[SB-1:0];
    wire signed [XLEN-1:0] sra_r = $signed(a) >>> shamt;
    wire        slt_r  = $signed(a) < $signed(bb);
    wire        sltu_r = a < bb;
    // word ops (RV64): 32-bit result, sign-extended
    wire [31:0] aw = a[31:0], bw = bb[31:0];
    wire signed [31:0] sraw_r = $signed(aw) >>> bw[4:0];     // separate wire: keeps the shift arithmetic
    reg  [31:0] wr;
    always @(*) case (f3)
        3'd1: wr = aw << bw[4:0];
        3'd5: wr = alt ? sraw_r : aw >> bw[4:0];
        default: wr = alt ? aw - bw : aw + bw;
    endcase
    reg  [XLEN-1:0] alu_r;
    wire [63:0] wsx = {{32{wr[31]}}, wr};
    always @(*) if (w) alu_r = wsx[XLEN-1:0];
    else case (f3)
        3'd0: alu_r = alt ? a - bb : a + bb;
        3'd1: alu_r = a << shamt;
        3'd2: alu_r = {{(XLEN-1){1'b0}}, slt_r};
        3'd3: alu_r = {{(XLEN-1){1'b0}}, sltu_r};
        3'd4: alu_r = a ^ bb;
        3'd5: alu_r = alt ? sra_r : a >> shamt;
        3'd6: alu_r = a | bb;
        default: alu_r = a & bb;
    endcase
    always @(*) case (f3)
        3'd0: take = (a == b);
        3'd1: take = (a != b);
        3'd4: take = ($signed(a) <  $signed(b));
        3'd5: take = ($signed(a) >= $signed(b));
        3'd6: take = (a <  b);
        3'd7: take = (a >= b);
        default: take = 1'b0;
    endcase
    wire [PCW-1:0] seq = pc + (cmp ? 2 : 4);
    wire [63:0] imm64 = imm;
    wire [PCW-1:0] im32 = imm64[PCW-1:0];               // the immediate is already sign-extended to XLEN
    assign addr = a + imm;
    wire [63:0] addr64 = addr;
    assign next_pc = jal  ? pc + im32 :
                     jalr ? (addr64[PCW-1:0] & ~1) :
                     (br && take) ? pc + im32 : seq;
    wire [63:0] pc64 = pc, seq64 = seq;                 // a 32-bit PC is a value below 4 GB
    wire [XLEN-1:0] pcx = pc64[XLEN-1:0], seqx = seq64[XLEN-1:0];
    always @(*) res = (jal || jalr) ? seqx : lui ? imm : auipc ? pcx + imm : alu_r;
endmodule
