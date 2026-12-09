`timescale 1ns/1ps
// Icarus version of the FPU vector testbench: vvp tb_fpu.vvp +vec=FILE
module tb_fpu;
    reg clk = 0, rst = 1, start = 0, ack = 0; reg [31:0] ins; reg [2:0] rm; reg [63:0] a, b, c, x;
    wire busy, done; wire [63:0] res; wire [4:0] flags;
    fx_fpu #(.XLEN(64)) u (.clk(clk), .rst(rst), .start(start), .ack(ack), .kill(1'b0), .ins(ins), .rm(rm), .fa(a), .fb(b), .fc(c),
        .xa(x), .busy(busy), .done(done), .res(res), .flags(flags));
    always #5 clk = !clk;
    integer fd, r, n, bad; reg [63:0] er; reg [7:0] ef; reg [31:0] rmv; reg [8*256-1:0] fn;
    initial begin
        if (!$value$plusargs("vec=%s", fn)) $finish;
        fd = $fopen(fn, "r"); n = 0; bad = 0;
        @(posedge clk); @(posedge clk); #1 rst = 0;
        while (!$feof(fd)) begin
            r = $fscanf(fd, "%h %d %h %h %h %h %h %h\n", ins, rmv, a, b, c, x, er, ef);
            if (r == 8) begin
                rm = rmv[2:0]; start = 1; @(posedge clk); #1 start = 0;
                while (!done) begin @(posedge clk); #1; end
                if (res !== er || flags !== ef[4:0]) begin
                    bad = bad + 1;
                    if (bad <= 10) $display("MISMATCH ins=%08x rm=%0d a=%016x b=%016x c=%016x x=%016x exp=%016x/%02x got=%016x/%02x",
                        ins, rm, a, b, c, x, er, ef, res, flags);
                end
                ack = 1; @(posedge clk); #1 ack = 0; n = n + 1;
            end
        end
        $display("fx_fpu (Icarus): %0d vectors, %0d mismatches", n, bad);
        $finish;
    end
endmodule
