`timescale 1ns/1ps
// Testbench for the Fusion SoC.
//   +hex=<file>        program image (32-bit little-endian words from 0x8000_0000, one per line)
//   +tohost=<hex>      riscv-tests completion address (handled in fabric)
//   +max=<cycles>      timeout
//   +fb=<file>         at power-off: dump the frame in display memory (at the display's BASE), one ARGB8888 word per line
//   +panel=<file>      after power-off: keep running until the display has scanned one complete frame, then dump
//                      what the panel received (proves the scan-out DMA path), same format
//   +vram=<file>       at power-off: dump the GPU raster VRAM (RGB565; 160x120 on F3, 320x240 on X1)
//   +i2c               print every I2C transfer seen on the bus ("I2CTX ...") and a bus summary
//   +npxhex=<file>     preload the NPU memory at 0x6000_0000 (64-bit words, one per line)
//   +vcd               waveform dump
//   +frames            print "DISPLAY frame=<n> hash=<h> pixels=<p>" for every scanned frame (FNV-1a over the pixels)
`ifndef FX_RAM_WORDS
 `define FX_RAM_WORDS 65536
`endif
`ifdef __ICARUS__
 // Icarus runs the ISA suites: a small display keeps its start-up fast (same RTL, smaller parameters)
 `ifndef FX_FB_DW
  `define FX_FB_DW 4096
 `endif
 `ifndef FX_NPX_MW
  `define FX_NPX_MW 262144
 `endif
 `ifndef FX_DISP_W
  `define FX_DISP_W 64
  `define FX_DISP_H 48
  `define FX_DISP_VT 50
  `define FX_DISP_LCLK 128
 `endif
`endif
`ifndef FX_FB_DW
 `define FX_FB_DW 4194304
`endif
`ifndef FX_DISP_W
 `define FX_DISP_W 1080
 `define FX_DISP_H 2340
 `define FX_DISP_VT 2400
 `define FX_DISP_LCLK 6944
`endif
`ifndef NX
 `define NX 2
`endif
`ifndef NP
 `define NP 4
`endif
`ifndef NE
 `define NE 4
`endif
module tb;
    reg [63:0] maxc, cyc;
    reg clk = 0, rst = 1;
    always #0.5 clk = ~clk;               // 1 GHz

    wire poweroff;
    wire [31:0] exit_code;
    wire px_valid, px_vsync;
    wire [63:0] px_data;
    wire [11:0] px_x, px_y;
    // ---- board: I2C bus with pull-ups, hinge sensor, test fixture
    wire scl_o, sda_o, s_sda_o, fx_sel;
    wire scl = !scl_o;                      // open drain + pull-up (the sensor never stretches the clock)
    wire sda = !(sda_o || s_sda_o);
    wire [7:0] fx_addr;
    wire [31:0] fx_wdata;
    wire [3:0] fx_wstrb;
    reg  [15:0] hinge_x100 = 0;              // the physical hinge, moved by the test through the fixture
    reg         magnet = 1;
    reg  [11:0] mount = 12'd1234;            // sensor angle at the closed hinge (mounting tolerance)
    wire [31:0] fx_rdata = fx_addr == 8'h00 ? {16'd0, hinge_x100} : fx_addr == 8'h04 ? {31'd0, magnet} :
                           fx_addr == 8'h08 ? {20'd0, mount} : 32'd0;
    always @(posedge clk) if (fx_sel && fx_wstrb != 0) case (fx_addr)
        8'h00: hinge_x100 <= fx_wdata[15:0];
        8'h04: magnet <= fx_wdata[0];
        8'h08: mount <= fx_wdata[11:0];
        default: ;
    endcase
    // ---- passive I2C bus monitor: decodes every transfer, checks framing and Fm+ timing (independent of both ends)
    reg mscl = 1, msda = 1, mtx = 0;
    reg [3:0] mbit = 0;
    reg [8:0] mbyte = 0;
    reg [63:0] t_fall = 0, t_rise = 0, t_sda = 0;
    integer m_low = 1 << 30, m_high = 1 << 30, m_setup = 1 << 30, m_viol = 0, m_tx = 0, m_bytes = 0;
    reg [1023:0] mline;
    reg showi2c;
    initial showi2c = $test$plusargs("i2c");
    always @(posedge clk) begin
        mscl <= scl; msda <= sda;
        if (sda != msda && !scl) t_sda <= cyc;
        // a START/STOP follows at most the one SCL rise that begins it; one inside a byte is a framing error
        if (scl && mscl && msda && !sda) begin                         // START or repeated START
            if (mbit > 1) m_viol = m_viol + 1;
            if (mtx) $sformat(mline, "%0s Sr", mline); else begin mline = "S"; mtx <= 1; m_tx = m_tx + 1; end
            mbit <= 0;
        end else if (scl && mscl && !msda && sda) begin                // STOP
            if (mbit > 1) m_viol = m_viol + 1;
            if (mtx && showi2c) $display("I2CTX %0s P", mline); mtx <= 0; mbit <= 0;
        end else if (scl && !mscl) begin                               // SCL rising: data bit
            if (cyc - t_fall < m_low && t_fall != 0) m_low = cyc - t_fall;
            if (cyc - t_sda < m_setup && t_sda > t_fall) m_setup = cyc - t_sda;
            t_rise <= cyc;
            mbyte = {mbyte[7:0], sda};
            if (mbit == 8) begin
                $sformat(mline, "%0s %02h%s", mline, mbyte[8:1], mbyte[0] ? "-" : "+"); m_bytes = m_bytes + 1; mbit <= 0;
            end else mbit <= mbit + 1;
        end else if (!scl && mscl) begin                               // SCL falling
            if (cyc - t_rise < m_high) m_high = cyc - t_rise;
            t_fall <= cyc;
        end
    end

    as5600 hinge_sensor (.clk(clk), .scl(scl), .sda(sda), .sda_o(s_sda_o), .hinge_x100(hinge_x100), .mount(mount),
        .magnet(magnet));

    fx_soc #(.NX(`NX), .NP(`NP), .NE(`NE), .RAM_WORDS(`FX_RAM_WORDS), .FB_DW(`FX_FB_DW)) soc (.clk(clk), .rst(rst),
        .poweroff(poweroff), .exit_code(exit_code),
        .px_valid(px_valid), .px_data(px_data), .px_x(px_x), .px_y(px_y), .px_vsync(px_vsync),
        .i2c_scl_o(scl_o), .i2c_sda_o(sda_o), .i2c_scl_i(scl), .i2c_sda_i(sda),
        .fx_sel(fx_sel), .fx_addr(fx_addr), .fx_wdata(fx_wdata), .fx_wstrb(fx_wstrb), .fx_rdata(fx_rdata));

    // ------------------------------------------------------------- panel model
    localparam PW = `FX_DISP_W, PH = `FX_DISP_H;
    reg [31:0] panel [0:PW*PH-1];
    reg [31:0] hsh, npx, nfr;
    reg        fr_ok;
    reg        showfr;
    initial begin hsh = 32'h811C_9DC5; npx = 0; nfr = 0; fr_ok = 0; showfr = $test$plusargs("frames"); end
    always @(posedge clk) begin
        if (px_vsync) begin hsh = 32'h811C_9DC5; npx = 0; fr_ok = 1; end
        if (px_valid) begin
            panel[px_y * PW + px_x]     = px_data[31:0];
            panel[px_y * PW + px_x + 1] = px_data[63:32];
            hsh = (hsh ^ px_data[31:0]) * 32'h0100_0193;          // FNV-1a over 32-bit pixels, scan order
            hsh = (hsh ^ px_data[63:32]) * 32'h0100_0193;
            npx = npx + 2;
            if (px_x == PW - 2 && px_y == PH - 1 && fr_ok) begin
                nfr = nfr + 1;
                if (showfr) $display("DISPLAY frame=%0d hash=%08h pixels=%0d cycle=%0d", nfr, hsh, npx, cyc);
            end
        end
    end

    reg [1023:0] hexfile, fbfile, pfile;
    integer h, f;
    initial begin
        if (!$value$plusargs("hex=%s", hexfile)) begin $display("need +hex="); $finish; end
        if (!$value$plusargs("max=%d", maxc)) maxc = 64'd20_000_000;
        if ($test$plusargs("vcd")) begin $dumpfile("wave.vcd"); $dumpvars(0, tb); end
        cyc = 0;
        #3 rst = 0;
    end

    // display memory frame at the display's BASE, one ARGB8888 word per line
    task dump_fb(input [1023:0] fn);
        reg [63:0] d;
        begin
            f = $fopen(fn, "w");
            for (h = 0; h < PW*PH; h = h + 2) begin
                d = soc.fabric.fbm[(((soc.disp.base - 32'h4000_0000) >> 3) + (h / PW) * (soc.disp.stride >> 3) + (h % PW) / 2)
                                   % `FX_FB_DW];
                $fdisplay(f, "%08h", d[31:0]); $fdisplay(f, "%08h", d[63:32]);
            end
            $fclose(f);
        end
    endtask
    task dump_panel(input [1023:0] fn);
        begin
            f = $fopen(fn, "w");
            for (h = 0; h < PW*PH; h = h + 1) $fdisplay(f, "%08h", panel[h]);
            $fclose(f);
        end
    endtask

    // a timeout still saves the frame: an OS that idles instead of powering off can be checked the same way
    always @(posedge clk) if (!rst) begin
        cyc <= cyc + 1;
        if (cyc >= maxc) begin
            $display("RESULT TIMEOUT after %0d cycles", cyc);
            $display("STAT display_frames=%0d display_underruns=%0d", soc.disp.frames, soc.disp.under);
            if ($value$plusargs("fb=%s", fbfile)) dump_fb(fbfile);
            if ($value$plusargs("panel=%s", pfile)) begin $display("PANEL frame=%0d (last scanned, dumped)", nfr); dump_panel(pfile); end
            $finish;
        end
    end

    reg done = 0, pwait = 0;
    reg [31:0] pfr;
    always @(posedge clk) if (poweroff && !done) begin
        done <= 1;
        $display("");
        $display("POWEROFF code=%0d cycles=%0d", exit_code, cyc);
        if (m_tx && showi2c) $display("I2CMON transfers=%0d bytes=%0d framing_errors=%0d min_scl_low=%0d min_scl_high=%0d min_data_setup=%0d (clocks)",
                           m_tx, m_bytes, m_viol, m_low, m_high, m_setup);
        $display("STAT fabric_conflict_cycles=%0d gpu_pixels=%0d gpu_cycles=%0d display_frames=%0d display_underruns=%0d",
                 soc.stat_conflicts, soc.gpu.pixels, soc.gpu.cycles, soc.disp.frames, soc.disp.under);
        if ($value$plusargs("vram=%s", fbfile)) begin
            f = $fopen(fbfile, "w");
            for (h = 0; h < soc.gpu.W * soc.gpu.H; h = h + 1) $fdisplay(f, "%04h", soc.gpu.vram[h]);
            $fclose(f);
        end
        if ($value$plusargs("fb=%s", fbfile)) dump_fb(fbfile);
        pwait <= $value$plusargs("panel=%s", pfile);
        pfr <= nfr;
    end
    // finish at power-off, or (with +panel) once a frame that started after power-off has been scanned
    reg pend2 = 0;
    always @(posedge clk) if (done) begin
        if (!pwait) $finish;
        else if (px_vsync && !pend2) begin pend2 <= 1; pfr <= nfr; end
        else if (pend2 && nfr != pfr && !px_valid) begin
            $display("PANEL frame=%0d hash=%08h (dumped)", nfr, hsh);
            dump_panel(pfile);
            $finish;
        end
    end
endmodule

// ============================================================================

// Board model: Hall-effect magnetic angle sensor on the foldable hinge, AS5600-style (12-bit angle, I2C 0x36).
// The magnet turns with the hinge; the sensor angle is (mounting offset + hinge angle) mod 360 degrees.
// Registers: 0x0B STATUS (bit5 MD magnet detected), 0x0C-0x0D RAW ANGLE, 0x0E-0x0F ANGLE (12 bits, high byte
// first), 0x1A AGC, 0x1B-0x1C MAGNITUDE; reads auto-increment. The angle is sampled at each START so a burst is
// consistent. I2C slave behaviour: samples SDA on SCL rising, changes SDA after SCL falls, open drain.
module as5600 #(parameter [6:0] ADDR = 7'h36) (
    input  wire        clk,
    input  wire        scl, sda,             // bus lines (after the pull-ups)
    output reg         sda_o,                // 1 = pull SDA low
    input  wire [15:0] hinge_x100,           // hinge angle, 0.01 degree
    input  wire [11:0] mount,                // sensor angle when the hinge is closed
    input  wire        magnet
);
    reg scl_d = 1, sda_d = 1;
    reg [2:0] st = 0;                        // 0 idle 1 receive 2 ack 3 send 4 master ack
    reg [3:0] cnt = 0;
    reg [7:0] sh = 0, ptr = 0, ob = 0;
    reg       role_addr = 0, sel = 0, rw = 0, first = 0, mack = 0;
    reg [11:0] snap = 0;
    initial sda_o = 0;
    function [7:0] rv(input [7:0] a, input [11:0] sn, input mg);
        case (a)
            8'h0B: rv = {2'b00, mg, 5'b0};
            8'h0C, 8'h0E: rv = {4'd0, sn[11:8]};
            8'h0D, 8'h0F: rv = sn[7:0];
            8'h1A: rv = 8'h80;
            8'h1B: rv = mg ? 8'h0A : 8'h00;
            default: rv = 8'h00;
        endcase
    endfunction
    wire [31:0] add = ({16'd0, hinge_x100} * 32'd4096 + 32'd18000) / 32'd36000;
    wire [7:0]  cur = rv(ptr, snap, magnet), nxt = rv(ptr + 8'd1, snap, magnet);
    always @(posedge clk) begin
        scl_d <= scl; sda_d <= sda;
        if (scl && scl_d && sda_d && !sda) begin                 // START / repeated START
            st <= 1; cnt <= 0; role_addr <= 1; sda_o <= 0;
            snap <= magnet ? (mount + add[11:0]) : 12'd0;
        end else if (scl && scl_d && !sda_d && sda) begin        // STOP
            st <= 0; sda_o <= 0; sel <= 0;
        end else if (scl && !scl_d) begin                        // SCL rising: sample
            if (st == 1) begin sh <= {sh[6:0], sda}; cnt <= cnt + 1; end
            if (st == 4) mack <= !sda;                           // master acknowledged: it wants another byte
        end else if (!scl && scl_d) begin                        // SCL falling: drive
            case (st)
                1: if (cnt == 8) begin
                       if (role_addr) begin
                           if (sh[7:1] == ADDR) begin sel <= 1; rw <= sh[0]; sda_o <= 1; st <= 2; end
                           else begin sel <= 0; st <= 0; end
                       end else begin                            // register pointer, then data bytes (ignored)
                           if (first) begin ptr <= sh; first <= 0; end else ptr <= ptr + 1;
                           sda_o <= 1; st <= 2;
                       end
                   end
                2: begin                                         // end of our ACK clock
                       if (role_addr && rw) begin ob <= cur; sda_o <= !cur[7]; cnt <= 1; st <= 3; end
                       else begin
                           sda_o <= 0; st <= 1; cnt <= 0;
                           if (role_addr) first <= 1;            // next byte (write mode) is the register pointer
                       end
                       role_addr <= 0;
                   end
                3: if (cnt < 8) begin sda_o <= !ob[7 - cnt]; cnt <= cnt + 1; end
                   else begin sda_o <= 0; st <= 4; end
                4: if (mack) begin                               // master ACK: next byte
                       ptr <= ptr + 1; ob <= nxt; sda_o <= !nxt[7]; cnt <= 1; st <= 3;
                   end else st <= 0;
                default: ;
            endcase
        end
    end
endmodule
