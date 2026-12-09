`timescale 1ns/1ps
// ============================================================================
//  fx_rvc.v — RV32C / RV64C decompressor: 16-bit instruction -> equivalent 32-bit one
//  Invalid / reserved / floating-point encodings expand to 32'h0, which the
//  decoder treats as an illegal instruction.
// ============================================================================
module fx_rvc #(parameter XLEN = 32, parameter FPU = 0) (
    input  wire [15:0] c,
    output reg  [31:0] x
);
    localparam LOAD = 7'b0000011, STORE = 7'b0100011, IMM = 7'b0010011, REG = 7'b0110011,
               LUI = 7'b0110111, JAL = 7'b1101111, JALR = 7'b1100111, BR = 7'b1100011,
               SYS = 7'b1110011, IMMW = 7'b0011011, REGW = 7'b0111011;
    localparam RV64 = (XLEN == 64);
    wire [4:0] rd   = c[11:7];
    wire [4:0] rs2  = c[6:2];
    wire [4:0] rdp  = {2'b01, c[4:2]};     // rd'/rs2' (x8-x15)
    wire [4:0] rs1p = {2'b01, c[9:7]};     // rs1'/rd'
    wire [11:0] imm6 = {{6{c[12]}}, c[12], c[6:2]};
    wire [20:0] jimm = {{9{c[12]}}, c[12], c[8], c[10:9], c[6], c[7], c[2], c[11], c[5:3], 1'b0};
    wire [12:0] bimm = {{4{c[12]}}, c[12], c[6:5], c[2], c[11:10], c[4:3], 1'b0};

    function [31:0] itype(input [11:0] i, input [4:0] s1, input [2:0] f3, input [4:0] d, input [6:0] op);
        itype = {i, s1, f3, d, op};
    endfunction
    function [31:0] stype(input [11:0] i, input [4:0] s2, input [4:0] s1, input [2:0] f3);
        stype = {i[11:5], s2, s1, f3, i[4:0], STORE};
    endfunction
    function [31:0] rtype(input [6:0] f7, input [4:0] s2, input [4:0] s1, input [2:0] f3, input [4:0] d);
        rtype = {f7, s2, s1, f3, d, REG};
    endfunction
    function [31:0] jtype(input [20:0] i, input [4:0] d);
        jtype = {i[20], i[10:1], i[11], i[19:12], d, JAL};
    endfunction
    function [31:0] btype(input [12:0] i, input [4:0] s1, input [2:0] f3);
        btype = {i[12], i[10:5], 5'd0, s1, f3, i[4:1], i[11], BR};
    endfunction

    always @(*) begin
        x = 32'h0;
        case ({c[1:0], c[15:13]})
            // ---------------- quadrant 0
            5'b00_000: if (c[12:5] != 0)       // c.addi4spn
                x = itype({2'b0, c[10:7], c[12:11], c[5], c[6], 2'b00}, 5'd2, 3'd0, rdp, IMM);
            5'b00_010: x = itype({5'b0, c[5], c[12:10], c[6], 2'b00}, rs1p, 3'd2, rdp, LOAD);          // c.lw
            5'b00_110: x = stype({5'b0, c[5], c[12:10], c[6], 2'b00}, rdp, rs1p, 3'd2);                // c.sw
            5'b00_011: if (RV64) x = itype({4'b0, c[6:5], c[12:10], 3'b000}, rs1p, 3'd3, rdp, LOAD);   // c.ld
            5'b00_111: if (RV64) x = stype({4'b0, c[6:5], c[12:10], 3'b000}, rdp, rs1p, 3'd3);         // c.sd
            5'b00_001: if (RV64 && FPU) x = itype({4'b0, c[6:5], c[12:10], 3'b000}, rs1p, 3'd3, rdp, 7'b0000111);   // c.fld
            5'b00_101: if (RV64 && FPU) x = {4'b0, c[6:5], c[12], rdp, rs1p, 3'd3, c[11:10], 3'b000, 7'b0100111};   // c.fsd
            // ---------------- quadrant 1
            5'b01_000: x = itype(imm6, rd, 3'd0, rd, IMM);                                              // c.addi / c.nop
            5'b01_001: if (!RV64) x = jtype(jimm, 5'd1);                                                // c.jal (RV32)
                       else if (rd != 0) x = itype(imm6, rd, 3'd0, rd, IMMW);                          // c.addiw (RV64)
            5'b01_010: x = itype(imm6, 5'd0, 3'd0, rd, IMM);                                            // c.li
            5'b01_011: if (rd == 5'd2) begin                                                            // c.addi16sp
                    if ({c[12], c[6:2]} != 0)
                        x = itype({{3{c[12]}}, c[4:3], c[5], c[2], c[6], 4'b0}, 5'd2, 3'd0, 5'd2, IMM);
                end else if ({c[12], c[6:2]} != 0)                                                      // c.lui
                    x = {{15{c[12]}}, c[6:2], rd, LUI};
            5'b01_100: case (c[11:10])
                2'b00: if (RV64 || !c[12]) x = itype({6'b000000, c[12], c[6:2]}, rs1p, 3'd5, rs1p, IMM);  // c.srli
                2'b01: if (RV64 || !c[12]) x = itype({6'b010000, c[12], c[6:2]}, rs1p, 3'd5, rs1p, IMM);  // c.srai
                2'b10: x = itype(imm6, rs1p, 3'd7, rs1p, IMM);                                          // c.andi
                default: if (!c[12]) case (c[6:5])
                    2'b00: x = rtype(7'b0100000, rdp, rs1p, 3'd0, rs1p);                                // c.sub
                    2'b01: x = rtype(7'b0000000, rdp, rs1p, 3'd4, rs1p);                                // c.xor
                    2'b10: x = rtype(7'b0000000, rdp, rs1p, 3'd6, rs1p);                                // c.or
                    default: x = rtype(7'b0000000, rdp, rs1p, 3'd7, rs1p);                              // c.and
                endcase
                else if (RV64) case (c[6:5])
                    2'b00: x = {7'b0100000, rdp, rs1p, 3'd0, rs1p, REGW};                               // c.subw
                    2'b01: x = {7'b0000000, rdp, rs1p, 3'd0, rs1p, REGW};                               // c.addw
                    default: x = 32'h0;
                endcase
            endcase
            5'b01_101: x = jtype(jimm, 5'd0);                                                           // c.j
            5'b01_110: x = btype(bimm, rs1p, 3'd0);                                                     // c.beqz
            5'b01_111: x = btype(bimm, rs1p, 3'd1);                                                     // c.bnez
            // ---------------- quadrant 2
            5'b10_000: if (RV64 || !c[12]) x = itype({6'b0, c[12], c[6:2]}, rd, 3'd1, rd, IMM);          // c.slli
            5'b10_011: if (RV64 && rd != 0) x = itype({3'b0, c[4:2], c[12], c[6:5], 3'b000}, 5'd2, 3'd3, rd, LOAD); // c.ldsp
            5'b10_111: if (RV64) x = stype({3'b0, c[9:7], c[12:10], 3'b000}, rs2, 5'd2, 3'd3);         // c.sdsp
            5'b10_001: if (RV64 && FPU) x = itype({3'b0, c[4:2], c[12], c[6:5], 3'b000}, 5'd2, 3'd3, rd, 7'b0000111);  // c.fldsp
            5'b10_101: if (RV64 && FPU) x = {3'b0, c[9:7], c[12], rs2, 5'd2, 3'd3, c[11:10], 3'b000, 7'b0100111};      // c.fsdsp
            5'b10_010: if (rd != 0) x = itype({4'b0, c[3:2], c[12], c[6:4], 2'b00}, 5'd2, 3'd2, rd, LOAD); // c.lwsp
            5'b10_110: x = stype({4'b0, c[8:7], c[12:9], 2'b00}, rs2, 5'd2, 3'd2);                      // c.swsp
            5'b10_100: begin
                if (!c[12]) begin
                    if (rs2 == 0) begin if (rd != 0) x = itype(12'd0, rd, 3'd0, 5'd0, JALR); end      // c.jr
                    else x = rtype(7'd0, rs2, 5'd0, 3'd0, rd);                                          // c.mv
                end else begin
                    if (rd == 0 && rs2 == 0) x = 32'h0010_0073;                                         // c.ebreak
                    else if (rs2 == 0) x = itype(12'd0, rd, 3'd0, 5'd1, JALR);                          // c.jalr
                    else x = rtype(7'd0, rs2, rd, 3'd0, rd);                                            // c.add
                end
            end
            default: x = 32'h0;
        endcase
    end
endmodule
