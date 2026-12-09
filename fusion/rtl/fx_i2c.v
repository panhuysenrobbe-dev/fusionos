`timescale 1ns/1ps
// ============================================================================
//  fx_i2c.v — I2C controller with a hinge-angle monitor for the foldable phone
//
//  * I2C master, open drain (scl_o / sda_o = 1 pulls the line low), Fast-mode Plus 1 MHz by default,
//    clock stretching honoured (an SCL high phase only counts while the line is really high)
//  * manual register transactions for software: write register pointer + up to 2 data bytes, or read 1-2 bytes
//  * hinge monitor: polls a Hall-effect angle sensor (AS5600-style: 12-bit angle, I2C address 0x36) on its own,
//    reading STATUS (0x0B), RAW ANGLE (0x0C-0x0D) and ANGLE (0x0E-0x0F) in one 5-byte burst, and turns the angle
//    into the hinge angle 0-180 degrees in a memory-mapped register (zero offset and direction programmable)
//
//  Registers (0x1000_6000, 32-bit):
//    00 CTRL        bit0 enable, bit1 hinge monitor on, [31:16] SCL half period in clocks (500 = 1 MHz at 1 GHz)
//    04 STATUS      bit0 busy, bit1 transfer done, bit2 NACK on the last transfer, bit3 sensor did not answer,
//                   bit4 hinge sample valid, bit5 magnet detected, bit6 hinge moved (sticky, write 1 to clear)
//    08 XFER        write starts a transfer: [6:0] device, [15:8] register, [17:16] bytes (1-2), bit24 write
//    0C WDATA       bytes to write ([15:8] first)      10 RDATA   bytes read ([15:8] first when 2)
//    14 POLL        hinge poll interval in clocks (default 100000 = 100 us)
//    18 HINGE_ZERO  sensor angle (0-4095) when the hinge is closed     1C HINGE_DIR  bit0 reverse direction
//    20 HINGE_RAW   last sensor angle 0-4095
//    24 HINGE_X100  hinge angle in 0.01 degree, 0 - 18000
//    28 HINGE_DEG   hinge angle in whole degrees, 0 - 180
//    2C SAMPLES     hinge samples taken            30 SENSOR_STATUS  last STATUS byte of the sensor
//    34 THRESH      "moved" threshold in 0.01 degree (default 100 = 1 degree)
// ============================================================================
module fx_i2c #(
    parameter HALF0 = 500,
    parameter POLL0 = 100000,
    parameter [6:0] SENSOR = 7'h36
)(
    input  wire        clk, rst,
    input  wire        sel,
    input  wire [7:0]  addr,
    input  wire [31:0] wdata,
    input  wire [3:0]  wstrb,
    output reg  [31:0] rdata,
    output reg         scl_o, sda_o,          // 1 = pull the line low
    input  wire        scl_i, sda_i
);
    localparam OS = 0, ORS = 1, OW = 2, ORA = 3, ORN = 4, OP = 5;

    reg        en, mon, dir, busy, done, nack, perr, valid, moved, mreq, who;
    reg [15:0] half, thresh;
    reg [31:0] poll, ptmr, samples, tmr;
    reg [11:0] zero, raw;
    reg [15:0] x100, last;
    reg [7:0]  deg, sstat;
    reg [31:0] xfer;
    reg [15:0] wdat, rdat;
    // op program
    reg [2:0]  ot [0:15];
    reg [7:0]  od [0:15];
    reg [4:0]  nops, oi;
    reg [3:0]  bi;
    reg [1:0]  st;
    reg        run, abort;
    reg [7:0]  sh;
    reg [39:0] rb;

    always @(*) case (addr)
        8'h00: rdata = {half, 14'd0, mon, en};
        8'h04: rdata = {25'd0, moved, sstat[5], valid, perr, nack, done, busy};
        8'h08: rdata = xfer;      8'h0C: rdata = {16'd0, wdat};  8'h10: rdata = {16'd0, rdat};
        8'h14: rdata = poll;      8'h18: rdata = {20'd0, zero};  8'h1C: rdata = {31'd0, dir};
        8'h20: rdata = {20'd0, raw}; 8'h24: rdata = {16'd0, x100}; 8'h28: rdata = {24'd0, deg};
        8'h2C: rdata = samples;   8'h30: rdata = {24'd0, sstat}; 8'h34: rdata = {16'd0, thresh};
        default: rdata = 32'd0;
    endcase

    // build an op program: register pointer write, then optional data writes or a read burst
    task prog(input [6:0] dv, input [7:0] rg, input integer nrd, input integer nwr, input [15:0] wd);
        integer k;
        begin
            k = 0;
            ot[k] <= OS; k = k + 1;
            ot[k] <= OW; od[k] <= {dv, 1'b0}; k = k + 1;
            ot[k] <= OW; od[k] <= rg; k = k + 1;
            if (nwr >= 1) begin ot[k] <= OW; od[k] <= (nwr == 2) ? wd[15:8] : wd[7:0]; k = k + 1; end
            if (nwr == 2) begin ot[k] <= OW; od[k] <= wd[7:0]; k = k + 1; end
            if (nrd > 0) begin
                ot[k] <= ORS; k = k + 1;
                ot[k] <= OW; od[k] <= {dv, 1'b1}; k = k + 1;
                if (nrd > 1) begin ot[k] <= ORA; k = k + 1; end      // up to 5 bytes (no loop: Verilator)
                if (nrd > 2) begin ot[k] <= ORA; k = k + 1; end
                if (nrd > 3) begin ot[k] <= ORA; k = k + 1; end
                if (nrd > 4) begin ot[k] <= ORA; k = k + 1; end
                ot[k] <= ORN; k = k + 1;
            end
            ot[k] <= OP; k = k + 1;
            nops <= k; oi <= 0; bi <= 0; st <= 0; tmr <= 0; run <= 1; abort <= 0; rb <= 0;
        end
    endtask

    // line drive for the current step (open drain: 1 = low)
    always @(*) begin
        scl_o = 1'b0; sda_o = 1'b0;
        if (run) case (ot[oi])
            OS:  begin scl_o = (st == 1); sda_o = 1'b1; end
            ORS: begin scl_o = (st == 0 || st == 3); sda_o = (st >= 2); end
            OW:  begin scl_o = (st == 0); sda_o = (bi < 8) ? !od[oi][7 - bi] : 1'b0; end
            ORA, ORN: begin scl_o = (st == 0); sda_o = (bi < 8) ? 1'b0 : (ot[oi] == ORA); end
            OP:  begin scl_o = (st == 0); sda_o = (st < 2); end
            default: ;
        endcase
    end

    // hinge angle from the 12-bit sensor angle
    reg [11:0] d;
    reg [31:0] t32;
    always @(posedge clk) begin
        if (rst) begin
            en <= 1; mon <= 1; dir <= 0; half <= HALF0; poll <= POLL0; ptmr <= 0; thresh <= 100;
            busy <= 0; done <= 0; nack <= 0; perr <= 0; valid <= 0; moved <= 0; mreq <= 0; who <= 0;
            zero <= 0; raw <= 0; x100 <= 0; last <= 0; deg <= 0; sstat <= 0; samples <= 0;
            xfer <= 0; wdat <= 0; rdat <= 0; run <= 0;
        end else begin
            if (sel && wstrb != 0) case (addr)
                8'h00: begin en <= wdata[0]; mon <= wdata[1]; if (wdata[31:16] != 0) half <= wdata[31:16]; end
                8'h04: if (wdata[6]) moved <= 0;
                8'h08: begin xfer <= wdata; mreq <= 1; busy <= 1; done <= 0; nack <= 0; end
                8'h0C: wdat <= wdata[15:0];
                8'h14: poll <= wdata;
                8'h18: zero <= wdata[11:0];
                8'h1C: dir <= wdata[0];
                8'h34: thresh <= wdata[15:0];
                default: ;
            endcase
            if (ptmr != 0) ptmr <= ptmr - 1;
            if (!run && en) begin                                  // start the next program
                if (mreq) begin
                    mreq <= 0; who <= 0;
                    prog(xfer[6:0], xfer[15:8], xfer[24] ? 0 : (xfer[17:16] == 2 ? 2 : 1),
                         xfer[24] ? (xfer[17:16] == 2 ? 2 : 1) : 0, wdat);
                end else if (mon && ptmr == 0) begin
                    who <= 1; ptmr <= poll;
                    prog(SENSOR, 8'h0B, 5, 0, 16'd0);
                end
            end else if (run) begin
                // ---- bit engine: each step lasts one half period; while SCL is released, time only counts once the
                //      line is really high (clock stretching)
                if (tmr < half) begin
                    if (!(scl_o == 1'b0 && !scl_i)) tmr <= tmr + 1;
                end else begin
                    tmr <= 0;
                    case (ot[oi])
                        OS:  if (st == 0) st <= 1; else begin oi <= oi + 1; st <= 0; bi <= 0; end
                        ORS: if (st < 3) st <= st + 1; else begin oi <= oi + 1; st <= 0; bi <= 0; end
                        OW, ORA, ORN:
                            if (st == 0) st <= 1;
                            else begin                                 // end of the SCL-high half: sample SDA
                                st <= 0;
                                if (ot[oi] == OW && bi == 8 && sda_i) begin abort <= 1; oi <= nops - 1; bi <= 0; end
                                else begin
                                    if (ot[oi] != OW && bi < 8) rb <= {rb[38:0], sda_i};
                                    if (bi == 8) begin oi <= oi + 1; bi <= 0; end else bi <= bi + 1;
                                end
                            end
                        OP: if (st < 2) st <= st + 1;
                            else begin
                                st <= 0; run <= 0;
                                if (who == 0) begin
                                    busy <= 0; done <= 1; nack <= abort;
                                    rdat <= (xfer[17:16] == 2) ? rb[15:0] : {8'd0, rb[7:0]};
                                end else if (abort) perr <= 1;
                                else begin
                                    perr <= 0; valid <= 1; samples <= samples + 1;
                                    sstat <= rb[39:32]; raw <= {rb[11:8], rb[7:0]};
                                    d = dir ? zero - {rb[11:8], rb[7:0]} : {rb[11:8], rb[7:0]} - zero;
                                    t32 = ({20'd0, d} * 32'd36000 + 32'd2048) >> 12;          // 0.01 degree
                                    if (t32 > 18000) t32 = (d >= 12'd3072) ? 32'd0 : 32'd18000;   // past closed / open
                                    x100 <= t32[15:0]; deg <= (t32 + 50) / 100;
                                    if ((t32 > {16'd0, last} ? t32 - {16'd0, last} : {16'd0, last} - t32) >= {16'd0, thresh}) begin
                                        moved <= 1; last <= t32[15:0];
                                    end
                                end
                            end
                        default: ;
                    endcase
                end
            end
        end
    end
endmodule
