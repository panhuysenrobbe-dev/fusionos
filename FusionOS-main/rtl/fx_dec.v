`timescale 1ns/1ps
// ============================================================================
//  fx_dec.v — instruction decoder (RV32IMA + Zicsr + Zifencei, 32-bit form;
//  compressed instructions arrive already expanded by fx_rvc)
// ============================================================================
module fx_dec #(parameter XLEN = 32, parameter FPU = 0, parameter SMODE = 0) (
    input  wire [31:0] ins,
    output reg         wb, u1, u2, ld, st, amo, br, jal, jalr, lui, auipc,
                       alu, immsel, md, csr, ecall, ebreak, mret, fencei, ill,
    output reg         w,           // RV64 word op (result = sign-extended low 32 bits)
    output reg         fp,          // F/D compute op (fx_fpu); wb=1 means the result goes to x[rd], else f[rd]
    output reg         fpld, fpst,  // flw/fld, fsw/fsd (ld/st also set; data is in the f registers)
    output reg         frmu,        // uses the rounding mode (rm field / frm)
    output reg         sret, sfence, wfi,   // supervisor return, sfence.vma, wfi (sret/sfence only with SMODE)
    output reg  [XLEN-1:0] imm,
    output wire [4:0]  rd, rs1, rs2,
    output wire [2:0]  f3,
    output wire        complex,     // must issue alone, in lane A
    output wire        cf,          // control flow (branch / jump)
    output wire        memop
);
    localparam OP_LUI = 7'b0110111, OP_AUIPC = 7'b0010111, OP_JAL = 7'b1101111,
               OP_JALR = 7'b1100111, OP_BR = 7'b1100011, OP_LOAD = 7'b0000011,
               OP_STORE = 7'b0100011, OP_IMM = 7'b0010011, OP_REG = 7'b0110011,
               OP_FENCE = 7'b0001111, OP_SYS = 7'b1110011, OP_AMO = 7'b0101111,
               OP_IMM32 = 7'b0011011, OP_REG32 = 7'b0111011,
               OP_LDF = 7'b0000111, OP_STF = 7'b0100111, OP_FP = 7'b1010011;
    localparam RV64 = (XLEN == 64);
    wire [6:0] op = ins[6:0];
    wire [6:0] f7 = ins[31:25];
    wire [4:0] f5 = ins[31:27];
    assign rd = ins[11:7]; assign rs1 = ins[19:15]; assign rs2 = ins[24:20]; assign f3 = ins[14:12];

    wire [31:0] imm_i32 = {{20{ins[31]}}, ins[31:20]};
    wire [63:0] imm_i64 = {{32{imm_i32[31]}}, imm_i32};
    wire [XLEN-1:0] imm_i = imm_i64[XLEN-1:0];
    wire [31:0] imm_s32 = {{20{ins[31]}}, ins[31:25], ins[11:7]};
    wire [63:0] imm_s64 = {{32{imm_s32[31]}}, imm_s32};
    wire [XLEN-1:0] imm_s = imm_s64[XLEN-1:0];
    wire [31:0] imm_b32 = {{19{ins[31]}}, ins[31], ins[7], ins[30:25], ins[11:8], 1'b0};
    wire [63:0] imm_b64 = {{32{imm_b32[31]}}, imm_b32};
    wire [XLEN-1:0] imm_b = imm_b64[XLEN-1:0];
    wire [31:0] imm_u32 = {ins[31:12], 12'b0};
    wire [63:0] imm_u64 = {{32{imm_u32[31]}}, imm_u32};
    wire [XLEN-1:0] imm_u = imm_u64[XLEN-1:0];
    wire [31:0] imm_j32 = {{11{ins[31]}}, ins[31], ins[19:12], ins[20], ins[30:21], 1'b0};
    wire [63:0] imm_j64 = {{32{imm_j32[31]}}, imm_j32};
    wire [XLEN-1:0] imm_j = imm_j64[XLEN-1:0];

    reg fence;
    always @(*) begin
        {wb, u1, u2, ld, st, amo, br, jal, jalr, lui, auipc, alu, immsel, md, csr,
         ecall, ebreak, mret, fencei, ill, fence, w, fp, fpld, fpst, frmu, sret, sfence, wfi} = 29'd0;
        imm = imm_i;
        if (ins[1:0] != 2'b11) ill = 1'b1;
        else case (op)
            OP_LUI:   begin wb = 1; lui = 1; imm = imm_u; end
            OP_AUIPC: begin wb = 1; auipc = 1; imm = imm_u; end
            OP_JAL:   begin wb = 1; jal = 1; imm = imm_j; end
            OP_JALR:  begin wb = 1; jalr = 1; u1 = 1; ill = (f3 != 3'd0); end
            OP_BR:    begin br = 1; u1 = 1; u2 = 1; imm = imm_b; ill = (f3 == 3'd2 || f3 == 3'd3); end
            OP_LOAD:  begin wb = 1; ld = 1; u1 = 1; ill = RV64 ? (f3 == 3'd7) : (f3 == 3'd3 || f3 >= 3'd6); end
            OP_STORE: begin st = 1; u1 = 1; u2 = 1; imm = imm_s; ill = (f3 >= (RV64 ? 3'd4 : 3'd3)); end
            OP_IMM:   begin
                wb = 1; alu = 1; immsel = 1; u1 = 1;
                if (f3 == 3'd1) ill = RV64 ? (ins[31:26] != 6'd0) : (f7 != 7'd0);
                if (f3 == 3'd5) ill = RV64 ? (ins[31:26] != 6'd0 && ins[31:26] != 6'h10) : (f7 != 7'd0 && f7 != 7'h20);
            end
            OP_IMM32: if (RV64) begin
                wb = 1; alu = 1; immsel = 1; u1 = 1; w = 1;
                ill = !(f3 == 3'd0 || (f3 == 3'd1 && f7 == 7'd0) || (f3 == 3'd5 && (f7 == 7'd0 || f7 == 7'h20)));
            end else ill = 1;
            OP_REG32: if (RV64) begin
                wb = 1; u1 = 1; u2 = 1; w = 1;
                if (f7 == 7'd1) begin md = 1; ill = (f3 == 3'd1 || f3 == 3'd2 || f3 == 3'd3); end
                else begin alu = 1; ill = !((f7 == 7'd0 && (f3 == 3'd0 || f3 == 3'd1 || f3 == 3'd5)) || (f7 == 7'h20 && (f3 == 3'd0 || f3 == 3'd5))); end
            end else ill = 1;
            OP_REG:   begin
                wb = 1; u1 = 1; u2 = 1;
                if (f7 == 7'd1) md = 1;
                else begin
                    alu = 1;
                    ill = !(f7 == 7'd0 || (f7 == 7'h20 && (f3 == 3'd0 || f3 == 3'd5)));
                end
            end
            OP_AMO:   begin
                wb = 1; amo = 1; u1 = 1; u2 = (f5 != 5'b00010); imm = {XLEN{1'b0}};
                ill = !(f3 == 3'd2 || (RV64 && f3 == 3'd3)) || !(f5 == 5'b00000 || f5 == 5'b00001 || f5 == 5'b00010 ||
                      f5 == 5'b00011 || f5 == 5'b00100 || f5 == 5'b01000 || f5 == 5'b01100 ||
                      f5 == 5'b10000 || f5 == 5'b10100 || f5 == 5'b11000 || f5 == 5'b11100);
            end
            OP_FENCE: begin fence = 1; fencei = (f3 == 3'd1); ill = (f3 > 3'd1); end
            OP_SYS:   begin
                if (f3 == 3'd0) begin
                    if      (ins == 32'h0000_0073) ecall  = 1;
                    else if (ins == 32'h0010_0073) ebreak = 1;
                    else if (ins == 32'h3020_0073) mret   = 1;
                    else if (ins == 32'h1050_0073) begin fence = 1; wfi = 1; end   // wfi: a serializing nop
                    else if (SMODE && ins == 32'h1020_0073) sret = 1;
                    else if (SMODE && f7 == 7'b0001001 && rd == 5'd0) sfence = 1;    // sfence.vma rs1, rs2
                    else ill = 1;
                end else if (f3 == 3'd4) ill = 1;
                else begin csr = 1; wb = 1; u1 = !f3[2]; end
            end
            OP_LDF:   if (FPU) begin ld = 1; fpld = 1; u1 = 1; ill = !(f3 == 3'd2 || f3 == 3'd3); end else ill = 1;
            OP_STF:   if (FPU) begin st = 1; fpst = 1; u1 = 1; imm = imm_s; ill = !(f3 == 3'd2 || f3 == 3'd3); end else ill = 1;
            7'b1000011, 7'b1000111, 7'b1001011, 7'b1001111:        // fmadd fmsub fnmsub fnmadd
                if (FPU) begin fp = 1; frmu = 1; ill = ins[26] || f3 == 3'd5 || f3 == 3'd6; end else ill = 1;
            OP_FP:    if (FPU) begin
                fp = 1;
                case (f5)
                    5'b00000, 5'b00001, 5'b00010, 5'b00011: frmu = 1;              // add sub mul div
                    5'b01011: begin frmu = 1; ill = (rs2 != 5'd0); end              // sqrt
                    5'b00100: ill = (f3 > 3'd2);                                    // sgnj
                    5'b00101: ill = (f3 > 3'd1);                                    // min max
                    5'b01000: begin frmu = 1; ill = ins[25] ? (rs2 != 5'd0) : (rs2 != 5'd1); end   // fcvt.d.s / fcvt.s.d
                    5'b10100: begin wb = 1; ill = (f3 > 3'd2); end                  // fle flt feq
                    5'b11000: begin wb = 1; frmu = 1; ill = (rs2 > (RV64 ? 5'd3 : 5'd1)); end      // fcvt.int.fp
                    5'b11010: begin u1 = 1; frmu = 1; ill = (rs2 > (RV64 ? 5'd3 : 5'd1)); end      // fcvt.fp.int
                    5'b11100: begin wb = 1; ill = (rs2 != 5'd0) || (f3 > 3'd1) || (f3 == 3'd0 && ins[25] && !RV64); end // fmv.x / fclass
                    5'b11110: begin u1 = 1; ill = (rs2 != 5'd0) || (f3 != 3'd0) || (ins[25] && !RV64); end           // fmv.f.x
                    default: ill = 1;
                endcase
                if (ins[26]) ill = 1;                                              // only S and D
                if (frmu && (f3 == 3'd5 || f3 == 3'd6)) ill = 1;                   // reserved rounding modes
            end else ill = 1;
            default: ill = 1;
        endcase
        if (ill) {fp, fpld, fpst} = 3'd0;
    end
    assign complex = md | csr | ecall | ebreak | mret | fence | amo | ill | fp | fpld | fpst | sret | sfence;
    assign cf      = br | jal | jalr;
    assign memop   = ld | st | amo;
endmodule
