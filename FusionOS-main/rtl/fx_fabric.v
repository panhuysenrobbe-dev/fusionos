`timescale 1ns/1ps
// ============================================================================
//  fx_fabric.v — crossbar + banked on-chip SRAM (64-bit data path)
//
//  * NM masters (cores, DMA, display) x 6 slave ports: 4 RAM banks + I/O port + display memory
//  * RAM at 0x8000_0000-0x9FFF_FFFF (up to 512 MB): 4 banks of 64-bit doublewords, interleaved on address bits [4:3]
//  * display memory at 0x4000_0000-0x41FF_FFFF (32 MB): one 64-bit port, plain memory (any access size,
//    AMOs; LR/SC always fail there), read by the display controller's scan-out DMA
//  * every master moves up to 8 bytes per transfer (byte enables m_wstrb[7:0]);
//    32-bit masters use fx_a32, which places a word on the right half
//  * AMO / LR / SC run at the bank as one read-modify-write; the byte enables give the size:
//    8'hFF = doubleword, otherwise the word in the enabled half
//  * LR/SC reservations per core, doubleword granular; any write to the doubleword clears them
//  * instruction port per core: 3 consecutive words from a word address, every clock
//  * m_lock: a master can hold the crossbar for a multi-transfer sequence (kept for
//    future use; doubleword atomics are now single transfers)
// ============================================================================
module fx_fabric #(
    parameter NM        = 3,          // masters
    parameter NC        = 2,          // cores (masters 0..NC-1)
    parameter RAM_WORDS = 65536,      // 256 KB
    parameter FB_DW     = 4194304     // display memory, doublewords (32 MB)
)(
    input  wire              clk,
    input  wire              rst,
    input  wire [32*NC-1:0]  i_addr,
    output reg  [160*NC-1:0] i_data,
    input  wire [NM-1:0]     m_req,
    input  wire [3*NM-1:0]   m_op,         // 0 load, 1 store, 2 amo, 3 lr, 4 sc
    input  wire [5*NM-1:0]   m_amo,
    input  wire [32*NM-1:0]  m_addr,
    input  wire [64*NM-1:0]  m_wdata,
    input  wire [8*NM-1:0]   m_wstrb,
    input  wire [NM-1:0]     m_lock,
    output reg  [NM-1:0]     m_ready,
    output reg  [64*NM-1:0]  m_rdata,
    output reg               io_req,
    output reg  [31:0]       io_addr,
    output reg  [31:0]       io_wdata,
    output reg  [3:0]        io_wstrb,
    input  wire [31:0]       io_rdata,
    // NPU memory port (0x6000_0000-0x63FF_FFFF, 64 MB): the dedicated NPU channel's memory, seen from the crossbar
    output reg  [31:0]       xp_addr,
    output reg               xp_we,
    output reg  [63:0]       xp_wdata,
    input  wire [63:0]       xp_rdata,
    output reg  [31:0]       stat_conflicts
);
    localparam NS  = 7;
    localparam FAW = $clog2(FB_DW);
    localparam ND  = RAM_WORDS / 2;           // doublewords
    localparam DAW = $clog2(ND);
    localparam BD  = ND / 4;                  // doublewords per bank
    localparam BAW = DAW - 2;

    integer m, s, h, k;

    // ------------------------------------------------------------ decode
    reg [2:0]     tgt  [0:NM-1];
    reg [DAW-1:0] didx [0:NM-1];
    always @(*) for (m = 0; m < NM; m = m + 1) begin
        didx[m] = m_addr[32*m+3 +: DAW];
        tgt[m]  = (m_addr[32*m+29 +: 3] == 3'b100) ? {1'b0, m_addr[32*m+3 +: 2]} :
                  (m_addr[32*m+25 +: 7] == 7'h20)  ? 3'd5 :
                  (m_addr[32*m+26 +: 6] == 6'h18)  ? 3'd6 : 3'd4;
    end

    // ------------------------------------------------- round-robin arbiters
    reg [8*NS-1:0] rr;
    reg [NM-1:0]   gnt [0:NS-1];
    reg [NM-1:0]   rq, thermo, masked;
    reg            lk_v;
    reg [7:0]      lk_id;
    reg [NM-1:0]   ok_m;
    always @(*) for (m = 0; m < NM; m = m + 1) ok_m[m] = lk_v ? (lk_id == m) : !m_lock[m];
    always @(*) begin
        for (s = 0; s < NS; s = s + 1) begin
            for (m = 0; m < NM; m = m + 1) rq[m] = m_req[m] && (tgt[m] == s) && ok_m[m];
            thermo = ~(({{(NM-1){1'b0}}, 1'b1} << rr[8*s +: 8]) - 1'b1);
            masked = rq & thermo;
            gnt[s] = (masked != 0) ? (masked & (~masked + 1'b1)) : (rq & (~rq + 1'b1));
        end
        for (m = 0; m < NM; m = m + 1) begin
            m_ready[m] = 1'b0;
            for (s = 0; s < NS; s = s + 1) if (gnt[s][m]) m_ready[m] = 1'b1;
        end
    end

    // -------------------------------------------------------- SRAM banks
    wire [64*4*NM-1:0] bank_rd;     // read data: bank b, master m
    wire [64*4*NC-1:0] bank_id;     // instruction read data: bank b, core c
    reg  [63:0] old_d [0:NM-1];
    reg  [63:0] new_d [0:NM-1];
    reg         do_wr [0:NM-1];

    genvar gb, gm;
    generate for (gb = 0; gb < 4; gb = gb + 1) begin : bank
        reg [63:0] mem [0:BD-1];
        reg            we;
        reg [BAW-1:0]  wa;
        reg [63:0]     wd;
        integer mm;
        always @(*) begin
            we = 1'b0; wa = {BAW{1'b0}}; wd = 64'd0;
            for (mm = 0; mm < NM; mm = mm + 1)
                if (gnt[gb][mm] && do_wr[mm]) begin we = 1'b1; wa = didx[mm][DAW-1:2]; wd = new_d[mm]; end
        end
        always @(posedge clk) if (we) mem[wa] <= wd;
        for (gm = 0; gm < NM; gm = gm + 1) begin : rp
            assign bank_rd[64*(gb*NM+gm) +: 64] = mem[m_addr[32*gm+5 +: BAW]];
        end
        for (gm = 0; gm < NC; gm = gm + 1) begin : ip
            // the fetch window (5 words) lies in doublewords d0..d0+2; this bank serves d0 + kk
            wire [DAW-1:0] d0 = i_addr[32*gm+3 +: DAW];
            wire [1:0]     kk = gb - d0[1:0];
            wire [DAW-1:0] dd = d0 + kk;
            assign bank_id[64*(gb*NC+gm) +: 64] = mem[dd[DAW-1:2]];
        end
    end endgenerate

    // ---------------------------------------------------- display memory
    reg  [63:0] fbm [0:FB_DW-1];
    wire [64*NM-1:0] fb_rd;
    generate for (gm = 0; gm < NM; gm = gm + 1) begin : fbp
        assign fb_rd[64*gm +: 64] = fbm[m_addr[32*gm+3 +: FAW]];
    end endgenerate
    reg            fwe;
    reg [FAW-1:0]  fwa;
    reg [63:0]     fwd;
    always @(*) begin : fbw
        integer mm;
        fwe = 1'b0; fwa = {FAW{1'b0}}; fwd = 64'd0;
        for (mm = 0; mm < NM; mm = mm + 1)
            if (gnt[5][mm] && do_wr[mm]) begin fwe = 1'b1; fwa = m_addr[32*mm+3 +: FAW]; fwd = new_d[mm]; end
    end
    always @(posedge clk) if (fwe) fbm[fwa] <= fwd;

    // ---------------------------------------------------- NPU memory port (one master per clock)
    always @(*) begin : xpa                  // address first: the read data feeds old_d/new_d
        integer mm;
        xp_addr = 32'd0;
        for (mm = 0; mm < NM; mm = mm + 1) if (gnt[6][mm]) xp_addr = m_addr[32*mm +: 32];
    end
    always @(*) begin : xpw
        integer mm;
        xp_we = 1'b0; xp_wdata = 64'd0;
        for (mm = 0; mm < NM; mm = mm + 1) if (gnt[6][mm]) begin xp_we = do_wr[mm]; xp_wdata = new_d[mm]; end
    end

    // ---------------------------------------------- LR/SC reservations, bus lock
    reg [NC-1:0]     res_v;
    reg [DAW*NC-1:0] res_a;
    reg [NC-1:0]     res_set, res_clr;
    integer lq;
    always @(posedge clk) begin
        if (rst) lk_v <= 1'b0;
        else if (lk_v) begin if (!m_lock[lk_id]) lk_v <= 1'b0; end
        else begin : acq
            reg found; found = 1'b0;
            for (lq = 0; lq < NM; lq = lq + 1)
                if (!found && m_lock[lq] && m_req[lq]) begin found = 1'b1; lk_v <= 1'b1; lk_id <= lq; end
        end
    end

    // ------------------------------------------------ RAM read / AMO compute
    reg        sc_ok [0:NM-1];
    reg [63:0] a, b, r64;
    reg [31:0] a32, b32, r32;
    reg [7:0]  ws;
    reg        dw, hi;
    integer    by;
    always @(*) begin
        for (m = 0; m < NM; m = m + 1) begin
            old_d[m] = (tgt[m] == 3'd5) ? fb_rd[64*m +: 64] : (tgt[m] == 3'd6) ? xp_rdata :
                       bank_rd[64*(didx[m][1:0]*NM + m) +: 64];
            a  = old_d[m];
            b  = m_wdata[64*m +: 64];
            ws = m_wstrb[8*m +: 8];
            dw = (ws == 8'hFF);
            hi = (ws[7:4] != 4'd0) && !dw;
            sc_ok[m] = (m < NC) ? (res_v[m] && res_a[DAW*m +: DAW] == didx[m] && tgt[m] < 3'd4) : 1'b0;
            new_d[m] = a;
            do_wr[m] = 1'b0;
            a32 = hi ? a[63:32] : a[31:0];
            b32 = hi ? b[63:32] : b[31:0];
            case (m_amo[5*m +: 5])
                5'b00000: begin r64 = a + b; r32 = a32 + b32; end
                5'b00001: begin r64 = b; r32 = b32; end
                5'b00100: begin r64 = a ^ b; r32 = a32 ^ b32; end
                5'b01100: begin r64 = a & b; r32 = a32 & b32; end
                5'b01000: begin r64 = a | b; r32 = a32 | b32; end
                5'b10000: begin r64 = ($signed(a) < $signed(b)) ? a : b; r32 = ($signed(a32) < $signed(b32)) ? a32 : b32; end
                5'b10100: begin r64 = ($signed(a) < $signed(b)) ? b : a; r32 = ($signed(a32) < $signed(b32)) ? b32 : a32; end
                5'b11000: begin r64 = (a < b) ? a : b; r32 = (a32 < b32) ? a32 : b32; end
                default:  begin r64 = (a < b) ? b : a; r32 = (a32 < b32) ? b32 : a32; end
            endcase
            case (m_op[3*m +: 3])
                3'd1: begin                                   // store
                    do_wr[m] = 1'b1;
                    for (by = 0; by < 8; by = by + 1) if (ws[by]) new_d[m][8*by +: 8] = b[8*by +: 8];
                end
                3'd2: begin                                   // AMO
                    do_wr[m] = 1'b1;
                    if (dw) new_d[m] = r64;
                    else if (hi) new_d[m][63:32] = r32;
                    else new_d[m][31:0] = r32;
                end
                3'd4: begin                                   // SC
                    do_wr[m] = sc_ok[m];
                    for (by = 0; by < 8; by = by + 1) if (ws[by]) new_d[m][8*by +: 8] = b[8*by +: 8];
                end
                default: ;
            endcase
        end
    end

    // ------------------------------------------------------ response mux
    reg [31:0] scr;
    // I/O request mux in its own block: it must not read io_rdata. When it shared a block with the response mux,
    // its default-then-override writes of io_addr re-triggered the device read mux and Icarus looped forever on
    // reads of devices whose read data depends on the address (display controller, GEMV engine).
    always @(*) begin : iomux
        integer mi;
        io_req = 1'b0; io_addr = 32'd0; io_wdata = 32'd0; io_wstrb = 4'd0;
        for (mi = 0; mi < NM; mi = mi + 1)
            if (gnt[4][mi]) begin
                io_req   = 1'b1;
                io_addr  = m_addr[32*mi +: 32];
                io_wdata = m_addr[32*mi+2] ? m_wdata[64*mi+32 +: 32] : m_wdata[64*mi +: 32];
                io_wstrb = (m_op[3*mi +: 3] == 3'd1) ? (m_addr[32*mi+2] ? m_wstrb[8*mi+4 +: 4] : m_wstrb[8*mi +: 4]) : 4'd0;
            end
    end
    always @(*) begin
        for (m = 0; m < NM; m = m + 1) begin
            scr = sc_ok[m] ? 32'd0 : 32'd1;
            if (tgt[m] == 3'd4) m_rdata[64*m +: 64] = {io_rdata, io_rdata};
            else if (m_op[3*m +: 3] == 3'd4) m_rdata[64*m +: 64] = (m_wstrb[8*m +: 8] == 8'hFF) ? {32'd0, scr} : {scr, scr};
            else m_rdata[64*m +: 64] = old_d[m];
        end
        for (m = 0; m < NC; m = m + 1) begin : ifetch
            reg [DAW-1:0] d0; reg [191:0] three;
            d0  = i_addr[32*m+3 +: DAW];
            three = {bank_id[64*(((d0[1:0] + 2'd2) & 2'd3)*NC + m) +: 64], bank_id[64*(((d0[1:0] + 2'd1) & 2'd3)*NC + m) +: 64],
                     bank_id[64*(d0[1:0]*NC + m) +: 64]};
            i_data[160*m +: 160] = i_addr[32*m+2] ? three[191:32] : three[159:0];
        end
    end

    // ------------------------------------------------------ state update
    reg [7:0] nreq;
    reg [NM-1:0] wait_r;
    always @(posedge clk) begin
        if (rst) begin
            rr <= {8*NS{1'b0}};
            res_v <= {NC{1'b0}};
            wait_r <= {NM{1'b0}};
            stat_conflicts <= 32'd0;
        end else begin
            for (s = 0; s < NS; s = s + 1)
                for (m = 0; m < NM; m = m + 1)
                    if (gnt[s][m]) rr[8*s +: 8] <= (m + 1 >= NM) ? 8'd0 : m + 1;
            wait_r <= m_req & ~m_ready;
            nreq = 0;
            for (m = 0; m < NM; m = m + 1) nreq = nreq + wait_r[m];
            stat_conflicts <= stat_conflicts + nreq;
            for (h = 0; h < NC; h = h + 1) begin
                if (res_set[h])      begin res_v[h] <= 1'b1; res_a[DAW*h +: DAW] <= didx[h]; end
                else if (res_clr[h]) res_v[h] <= 1'b0;
            end
        end
    end

    always @(*) begin
        for (h = 0; h < NC; h = h + 1) begin
            res_set[h] = m_ready[h] && tgt[h] < 3'd4 && m_op[3*h +: 3] == 3'd3;       // LR (RAM only)
            res_clr[h] = m_ready[h] && tgt[h] != 3'd4 && m_op[3*h +: 3] == 3'd4;      // own SC
            for (m = 0; m < NM; m = m + 1)
                if (m_ready[m] && tgt[m] < 3'd4 && do_wr[m] && res_a[DAW*h +: DAW] == didx[m])
                    res_clr[h] = 1'b1;                                                  // any write
        end
    end

`ifndef SYNTHESIS
    // ------------------------------------- simulation: program load, tohost
    // load window: the first 128 MB of RAM (images are far smaller; this keeps host memory down for 512 MB builds)
    localparam IMGW = (RAM_WORDS > 33554432) ? 33554432 : RAM_WORDS;
    reg [31:0]   img [0:IMGW-1];
    reg [1023:0] hexfile;
    reg [31:0]   tohost;
    reg          have_tohost;
    integer      w;
    initial begin
        for (w = 0; w < FB_DW; w = w + 1) fbm[w] = 64'd0;
        have_tohost = $value$plusargs("tohost=%h", tohost);
        if ($value$plusargs("hex=%s", hexfile)) begin
            for (w = 0; w < IMGW; w = w + 1) img[w] = 32'd0;
            $readmemh(hexfile, img);
            for (w = 0; w < IMGW / 8; w = w + 1) begin
                bank[0].mem[w] = {img[8*w+1], img[8*w+0]};
                bank[1].mem[w] = {img[8*w+3], img[8*w+2]};
                bank[2].mem[w] = {img[8*w+5], img[8*w+4]};
                bank[3].mem[w] = {img[8*w+7], img[8*w+6]};
            end
        end
    end
    always @(posedge clk) if (!rst && have_tohost)
        for (m = 0; m < NM; m = m + 1)
            if (m_ready[m] && m_op[3*m +: 3] == 3'd1 && m_addr[32*m +: 32] == tohost) begin
                if (m_wdata[64*m +: 32] == 32'd1) $display("RESULT PASS");
                else $display("RESULT FAIL test=%0d", m_wdata[64*m +: 32] >> 1);
                $finish;
            end
`endif
endmodule
