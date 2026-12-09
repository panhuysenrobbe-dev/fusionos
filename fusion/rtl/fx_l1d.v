`timescale 1ns/1ps
`ifndef FX_ISMEM
// main RAM 0x8000_0000-0x9FFF_FFFF (512 MB) or display memory 0x4000_0000-0x41FF_FFFF (32 MB): plain memory
`define FX_ISMEM(a) ((a[31:29] == 3'b100) || (a[31:25] == 7'h20))
`endif
// ============================================================================
//  fx_l1d.v — L1 data cache (direct-mapped, 32-byte lines = 4 doublewords, 64-bit data)
//
//  * sits between a core's data port and the crossbar; both sides use the same req/ready protocol
//  * load hit to RAM: answered in the same clock, like the old 1-cycle memory
//  * load miss: waits LAT clocks (L2 / system-memory latency), then fills the line word by word
//  * device (I/O) accesses pass through; stores that miss pass through (no allocation)
//  * coherence: snoops every write on the crossbar by other masters and invalidates matching lines;
//    a write to the line being filled cancels that fill (KBYP = 1: the waiting load still gets its word)
//
//  Write-back (WB = 1, 2026-12-01, both chips; main RAM 0x8000_0000- only, display memory stays write-through):
//  * the first store to a clean resident line is written through (so every other copy is invalidated by the
//    snoop) and marks the line dirty; later stores to a dirty line stay in the cache (no crossbar transfer)
//  * a dirty line is exclusive: nobody else holds a copy. Any other master's access to it (core, L1 fill, DMA,
//    USB4, radio, display, the instruction caches' fills) is held back by the crossbar until this cache has
//    written the line back (dq / di outputs = "I hold your line dirty"); the write-back has priority over
//    everything this cache does, so two caches waiting on each other cannot deadlock
//  * a dirty victim is written back before its line is refilled; atomics / LR / SC on an own dirty line write it
//    back first (they run at the RAM bank)
//  Prefetch (PF = 1): next-line prefetcher. Two demand misses to consecutive lines, or a load hit on the last
//  prefetched line, start a fill of the next line when the port is idle; load hits and own dirty-line stores to
//  other lines are served while it runs. It never evicts a dirty line.
// ============================================================================
module fx_l1d #(
    parameter LINES = 256,            // 256 x 32 B = 8 KB
    parameter LAT   = 12,             // miss latency before the first word arrives
    parameter ID    = 0,              // this master's index on the crossbar
    parameter NM    = 11,
    parameter NI    = 1,              // instruction caches that query dirty lines
    parameter KBYP  = 1,              // a load whose fill was cancelled by another core's write still gets the word
                                      // read for it (once, not cached), so a frequent writer cannot starve it
                                      // (fixed 2026-11-30, both chips; 0 = the old behaviour)
    parameter WB    = 1,              // write-back for main RAM (0 = write-through, the design before 2026-12-01)
    parameter PF    = 1               // next-line prefetcher
)(
    input  wire              clk, rst,
    // core side
    input  wire              c_req,
    input  wire [2:0]        c_op,         // 0 load, 1 store, 2 amo, 3 lr, 4 sc
    input  wire [4:0]        c_amo,
    input  wire [31:0]       c_addr,
    input  wire [63:0]       c_wdata,
    input  wire [7:0]        c_wstrb,
    output reg               c_ready,
    output reg  [63:0]       c_rdata,
    // crossbar side
    output reg               m_req,
    output reg  [2:0]        m_op,
    output reg  [4:0]        m_amo,
    output reg  [31:0]       m_addr,
    output reg  [63:0]       m_wdata,
    output reg  [7:0]        m_wstrb,
    input  wire              m_ready,
    input  wire [63:0]       m_rdata,
    // snoop: writes completed on the crossbar this clock
    input  wire [NM-1:0]     s_ev,
    input  wire [32*NM-1:0]  s_addr,
    // dirty-line queries: every master's request (before the crossbar) and every instruction cache's fill line
    input  wire [NM-1:0]     q_req,
    input  wire [32*NM-1:0]  q_addr,
    input  wire [NI-1:0]     qi_v,
    input  wire [27*NI-1:0]  qi_line,
    output reg  [NM-1:0]     dq,           // master j's request touches a line dirty here: hold it
    output reg  [NI-1:0]     di,           // instruction cache i's fill line is dirty here: hold it
    // statistics
    output reg  [31:0]       st_hit, st_miss,
    output reg  [31:0]       st_wb, st_pf, st_pfhit, st_local
);
    localparam IB = $clog2(LINES);
    localparam TB = 27 - IB;                      // tag covers addr[31:5+IB]
    reg  [63:0]   dat [0:LINES*4-1];
    reg  [TB-1:0] tg  [0:LINES-1];
    reg  [LINES-1:0] vld, dty;

    wire [IB-1:0] idx = c_addr[5 +: IB];
    wire [TB-1:0] tag = c_addr[31 -: TB];
    wire [1:0]    wo  = c_addr[4:3];
    wire          ram = `FX_ISMEM(c_addr);
    wire          mram = WB != 0 && c_addr[31:29] == 3'b100;        // write-back region
    wire          hit = vld[idx] && tg[idx] == tag;
    wire          dhit = hit && dty[idx];

    localparam S_IDLE = 2'd0, S_WAIT = 2'd1, S_FILL = 2'd2;
    reg [1:0]  st;
    reg [7:0]  cnt;
    reg [1:0]  fk;
    reg [26:0] mline;                             // line address being filled
    reg        kill, byp, pfm;                    // pfm: the running fill is a prefetch
    wire [IB-1:0] midx = mline[IB-1:0];
    // write-back engine
    reg        fe_v;
    reg [IB-1:0] fe_idx;
    reg [1:0]  fe_k;
    // prefetcher
    reg [26:0] lm, pfl, pfn;
    reg        pf_arm, pf_want;

    // snoop: does another master's write hit a resident line / the line being filled?
    reg [LINES-1:0] inv;
    reg             kill_now;
    integer j;
    always @(*) begin
        inv = {LINES{1'b0}}; kill_now = 1'b0;
        for (j = 0; j < NM; j = j + 1)
            if (j != ID && s_ev[j]) begin
                if (tg[s_addr[32*j+5 +: IB]] == s_addr[32*j+31 -: TB]) inv[s_addr[32*j+5 +: IB]] = 1'b1;
                if (s_addr[32*j+5 +: 27] == mline) kill_now = 1'b1;
            end
    end
    // dirty-line queries
    reg [IB-1:0] qx;
    always @(*) begin
        dq = {NM{1'b0}}; di = {NI{1'b0}};
        if (WB != 0) begin
            for (j = 0; j < NM; j = j + 1)
                if (j != ID && q_req[j] && q_addr[32*j+29 +: 3] == 3'b100) begin
                    qx = q_addr[32*j+5 +: IB];
                    dq[j] = vld[qx] && dty[qx] && tg[qx] == q_addr[32*j+31 -: TB];
                end
            for (j = 0; j < NI; j = j + 1)
                if (qi_v[j]) begin
                    qx = qi_line[27*j +: IB];
                    di[j] = vld[qx] && dty[qx] && tg[qx] == qi_line[27*j+26 -: TB];
                end
        end
    end
    // next line to write back: dirty victim of the running fill, own dirty line under an atomic, then the requests
    reg          fs_v;
    reg [IB-1:0] fs_i;
    always @(*) begin
        fs_v = 1'b0; fs_i = {IB{1'b0}};
        if (WB != 0) begin
            if (st != S_IDLE && vld[midx] && dty[midx]) begin fs_v = 1'b1; fs_i = midx; end
            else if (st == S_IDLE && c_req && ram && c_op >= 3'd2 && c_op <= 3'd4 && dhit) begin fs_v = 1'b1; fs_i = idx; end
            else begin
                for (j = NM - 1; j >= 0; j = j - 1) if (dq[j]) begin fs_v = 1'b1; fs_i = q_addr[32*j+5 +: IB]; end
                for (j = NI - 1; j >= 0; j = j - 1) if (!fs_v && di[j]) begin fs_v = 1'b1; fs_i = qi_line[27*j +: IB]; end
            end
        end
    end
    // core requests served without the port: load hits, stores to own dirty lines (not the line being filled /
    // written back, and outside S_IDLE only while a prefetch runs)
    wire lhit  = c_req && c_op == 3'd0 && ram && hit;
    wire lst   = c_req && c_op == 3'd1 && mram && dhit && !(fe_v && idx == fe_idx);
    wire side  = (st == S_IDLE) || (pfm && idx != midx);
    wire bmatch = KBYP != 0 && byp && c_addr[31:5] == mline;

    always @(*) begin
        c_ready = 1'b0; c_rdata = dat[{idx, wo}];
        m_req = 1'b0; m_op = 3'd0; m_amo = 5'd0; m_addr = 32'd0; m_wdata = 64'd0; m_wstrb = 8'd0;
        if (fe_v) begin                                        // write-back
            m_req = 1'b1; m_op = 3'd1; m_addr = {tg[fe_idx], fe_idx, fe_k, 3'b000}; m_wdata = dat[{fe_idx, fe_k}];
            m_wstrb = 8'hFF;
        end else if (st == S_FILL && !(vld[midx] && dty[midx])) begin
            m_req = 1'b1; m_op = 3'd0; m_addr = {mline, fk, 3'b000};
        end else if (st == S_IDLE && c_req && !(c_op == 3'd0 && ram) && !lst && !(c_op >= 3'd2 && c_op <= 3'd4 && ram && dhit)) begin
            m_req = 1'b1; m_op = c_op; m_amo = c_amo; m_addr = c_addr; m_wdata = c_wdata; m_wstrb = c_wstrb;   // pass-through
            c_ready = m_ready; c_rdata = m_rdata;
        end
        if (side && (lhit || lst)) c_ready = 1'b1;
        if (st == S_IDLE && !fe_v && c_req && c_op == 3'd0 && ram && bmatch) c_ready = 1'b1;
    end

    integer b;
    reg [26:0] cl;
    always @(posedge clk) begin
        if (rst) begin
            vld <= {LINES{1'b0}}; dty <= {LINES{1'b0}}; st <= S_IDLE; kill <= 1'b0; byp <= 1'b0; pfm <= 1'b0;
            fe_v <= 1'b0; pf_arm <= 1'b0; pf_want <= 1'b0; lm <= 27'h7FFFFFF; pfl <= 27'h7FFFFFF;
            st_hit <= 0; st_miss <= 0; st_wb <= 0; st_pf <= 0; st_pfhit <= 0; st_local <= 0;
        end else begin
            vld <= vld & ~inv;
`ifndef SYNTHESIS
            for (b = 0; b < LINES; b = b + 1)
                if (inv[b] && vld[b] && dty[b]) $display("L1D ERROR hart=%0d dirty line %0d invalidated by a snoop", ID, b);
`endif
            cl = c_addr[31:5];
            // ------------------------------------------------ write-back engine
            if (fe_v) begin
                if (m_ready) begin
                    fe_k <= fe_k + 2'd1;
                    if (fe_k == 2'd3) begin fe_v <= 1'b0; dty[fe_idx] <= 1'b0; st_wb <= st_wb + 1; end
                end
            end else if (fs_v) begin fe_v <= 1'b1; fe_idx <= fs_i; fe_k <= 2'd0; end
            // ------------------------------------------------ requests served from the cache (any state, see side)
            if (side && lhit) begin
                st_hit <= st_hit + 1;
                if (PF != 0 && cl == pfl && !pfm) begin pf_want <= 1'b1; pfn <= pfl + 27'd1; st_pfhit <= st_pfhit + 1; pfl <= 27'h7FFFFFF; end
            end
            if (side && lst) begin
                for (b = 0; b < 8; b = b + 1) if (c_wstrb[b]) dat[{idx, wo}][8*b +: 8] <= c_wdata[8*b +: 8];
                st_local <= st_local + 1;
            end
            case (st)
            S_IDLE: begin
              byp <= 1'b0;                                   // the bypass word is offered for one clock only
              if (c_req && ram && !fe_v && c_op == 3'd0 && !hit) begin
                    if (bmatch) st_hit <= st_hit + 1;
                    else begin                                   // demand miss
                        st <= S_WAIT; cnt <= LAT; mline <= cl; kill <= 1'b0; pfm <= 1'b0; st_miss <= st_miss + 1;
                        pf_arm <= PF != 0 && c_addr[31:29] == 3'b100 && cl == lm + 27'd1; lm <= cl; pf_want <= 1'b0;
                    end
              end else if (c_req && ram && !fe_v && c_op != 3'd0 && !lst && m_ready && hit &&
                           !(c_op >= 3'd2 && c_op <= 3'd4 && dhit)) begin
                    if (c_op == 3'd1) begin                      // store written through
                        for (b = 0; b < 8; b = b + 1)
                            if (c_wstrb[b]) dat[{idx, wo}][8*b +: 8] <= c_wdata[8*b +: 8];
                        if (mram) dty[idx] <= 1'b1;            // now dirty (and the only copy)
                    end else begin vld[idx] <= 1'b0; dty[idx] <= 1'b0; end   // atomics: drop the line
              end else if (PF != 0 && pf_want && !fe_v && !fs_v && (!c_req || lhit)) begin
                // prefetch the next line if it is absent and its slot holds no dirty line
                pf_want <= 1'b0;
                if (!(vld[pfn[IB-1:0]] && tg[pfn[IB-1:0]] == pfn[26 -: TB]) && !(vld[pfn[IB-1:0]] && dty[pfn[IB-1:0]])) begin
                    st <= S_WAIT; cnt <= LAT; mline <= pfn; kill <= 1'b0; pfm <= 1'b1; pfl <= pfn; st_pf <= st_pf + 1;
                end
              end
            end
            S_WAIT: begin
                if (kill_now) kill <= 1'b1;
                if (cnt <= 1) begin st <= S_FILL; fk <= 2'd0; end else cnt <= cnt - 1;
            end
            S_FILL: begin
                if (kill_now) kill <= 1'b1;
                if (m_ready && !fe_v && !(vld[midx] && dty[midx])) begin
                    dat[{midx, fk}] <= m_rdata;
                    if (fk == 2'd3) begin
                        st <= S_IDLE; tg[midx] <= mline[26 -: TB];
                        vld[midx] <= !(kill || kill_now); dty[midx] <= 1'b0;
                        byp <= (kill || kill_now) && !pfm;
                        pfm <= 1'b0;
                        if (!pfm && pf_arm) begin pf_want <= 1'b1; pfn <= mline + 27'd1; pf_arm <= 1'b0; end
                    end
                    fk <= fk + 1;
                end
            end
            default: st <= S_IDLE;
            endcase
        end
    end
endmodule
