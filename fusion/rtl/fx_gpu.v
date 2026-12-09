`timescale 1ns/1ps
// ============================================================================
//  fx_gpu.v — raster engine with a 160x120 RGB565 framebuffer
//
//  Commands: CLEAR (fill screen), RECT (fill rectangle), TRI (Gouraud-shaded
//  triangle with per-vertex colours).
//
//  Triangle pipeline (how real rasterizers do it):
//    1. setup      signed area + clipped bounding box (BOX), winding fix (START)
//    2. reciprocal inv = floor(2^24 / area)            (25-cycle divider)
//    3. plane eq.  one shared 32x32 multiplier, micro-sequenced over 42
//                  steps (3 pipeline phases each: operands, multiply,
//                  accumulate), computes the edge functions at the box origin and
//                  the colour planes P = s * inv (and their x/y steps) for R,G,B
//    4. raster     1 pixel per clock using ADDITIONS ONLY:
//                  w += dW/dx per pixel, P += dP/dx; next row: += d/dy
//                  inside test = sign bits of the three edge functions
//  The result is bit-identical to evaluating every pixel directly.
//
//  Registers (+0x1000_3000):
//    00 CMD  1 clear, 2 rect, 3 triangle     04 STATUS bit0 busy
//    08 C0  0C C1  10 C2   colours 0x00RRGGBB
//    14 X0 18 Y0 1C X1 20 Y1 24 X2 28 Y2      vertices / rect corners
//    2C PIXELS written (total)                 30 CYCLES busy (total)
//    34 WIDTH  38 HEIGHT
//  VRAM (+0x1200_0000): 2 pixels per 32-bit word, pixel 0 in the low half.
// ============================================================================
module fx_gpu #(parameter W = 160, parameter H = 120) (
    input  wire        clk, rst,
    input  wire        sel_reg,
    input  wire        sel_mem,
    input  wire [19:0] addr,        // VRAM window up to 1 MB (X1: 320x240)
    input  wire [31:0] wdata,
    input  wire [3:0]  wstrb,
    output reg  [31:0] rdata,
    output wire        busy
);
    localparam NPIX = W * H;
    reg [15:0] vram [0:NPIX-1];

    reg [23:0] c0, c1, c2;
    reg signed [15:0] x0, y0, x1, y1, x2, y2;
    reg [31:0] pixels, cycles;

    localparam IDLE = 3'd0, BOX = 3'd1, CLIP = 3'd6, START = 3'd5, DIV = 3'd2, PLANE = 3'd3, RAST = 3'd4;
    reg [2:0]  st;
    reg [1:0]  mode;                  // 1 clear, 2 rect, 3 tri
    assign busy = (st != IDLE);

    // vertices after winding fix, bounding box, raster position
    reg signed [15:0] vx0, vy0, vx1, vy1, vx2, vy2;
    reg signed [15:0] px, py, bx0, bx1, by0, by1;
    reg [19:0] pidx, prow;            // framebuffer index of (px,py) and of the row start
    reg [23:0] k0, k1, k2;
    reg [31:0] area, inv, drem;
    reg [4:0]  dcnt;

    function [15:0] rgb565(input [23:0] c);
        rgb565 = {c[23:19], c[15:10], c[7:3]};
    endfunction

    // ------------------------------------------------------- triangle setup
    wire signed [31:0] area_raw = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
    function signed [15:0] smin(input signed [15:0] a, input signed [15:0] b); smin = (a < b) ? a : b; endfunction
    function signed [15:0] smax(input signed [15:0] a, input signed [15:0] b); smax = (a > b) ? a : b; endfunction
    // BOX: unclipped extent (triangle: min/max of 3 vertices; rect: x0..x1-1)
    reg  signed [15:0] ux0, ux1, uy0, uy1;
    wire signed [15:0] tx0 = smin(smin(x0, x1), x2), tx1 = smax(smax(x0, x1), x2);
    wire signed [15:0] ty0 = smin(smin(y0, y1), y2), ty1 = smax(smax(y0, y1), y2);
    // CLIP: clamp to the screen
    wire signed [15:0] cx0 = smax(ux0, 16'sd0), cx1 = smin(ux1, W - 1);
    wire signed [15:0] cy0 = smax(uy0, 16'sd0), cy1 = smin(uy1, H - 1);

    // ---------------------------------------------- plane-equation state
    // edge functions at the current pixel (c) and row start (r)
    reg signed [31:0] w0c, w1c, w2c, w0r, w1r, w2r;
    wire signed [31:0] dx0 = vy1 - vy2, dx1 = vy2 - vy0, dx2 = vy0 - vy1;   // dW/dx
    wire signed [31:0] dy0 = vx2 - vx1, dy1 = vx0 - vx2, dy2 = vx1 - vx0;   // dW/dy
    // colour planes R,G,B packed (64-bit signed each): P = s * inv
    reg [64*3-1:0] Pc, Pr, dPx, dPy;

    // micro-sequenced setup multiplier
    reg  [5:0]  step;
    reg  signed [63:0] macc;
    reg  signed [31:0] opa, opb;
    reg  [1:0]  mop;                  // 0: macc = p, 1: macc += p, 2: macc -= p
    wire [5:0]  st6 = step - 6'd6;
    wire [1:0]  ch  = (st6 >= 24) ? 2'd2 : (st6 >= 12) ? 2'd1 : 2'd0;
    wire [3:0]  sub = st6 - 12 * ch;
    wire [7:0]  ca = (ch == 0) ? k0[23:16] : (ch == 1) ? k0[15:8] : k0[7:0];
    wire [7:0]  cb = (ch == 0) ? k1[23:16] : (ch == 1) ? k1[15:8] : k1[7:0];
    wire [7:0]  cc = (ch == 0) ? k2[23:16] : (ch == 1) ? k2[15:8] : k2[7:0];
    wire signed [31:0] ex = bx0, ey = by0;
    always @(*) begin
        opa = 0; opb = 0; mop = 2'd0;
        if (step < 6) case (step)
            6'd0: begin opa = vx2 - vx1; opb = ey - vy1; mop = 2'd0; end
            6'd1: begin opa = vy2 - vy1; opb = ex - vx1; mop = 2'd2; end
            6'd2: begin opa = vx0 - vx2; opb = ey - vy2; mop = 2'd0; end
            6'd3: begin opa = vy0 - vy2; opb = ex - vx2; mop = 2'd2; end
            6'd4: begin opa = vx1 - vx0; opb = ey - vy0; mop = 2'd0; end
            default: begin opa = vy1 - vy0; opb = ex - vx0; mop = 2'd2; end
        endcase
        else case (sub)
            4'd0:  begin opa = w0r; opb = {24'd0, ca}; mop = 2'd0; end
            4'd1:  begin opa = w1r; opb = {24'd0, cb}; mop = 2'd1; end
            4'd2:  begin opa = w2r; opb = {24'd0, cc}; mop = 2'd1; end
            4'd4:  begin opa = dx0; opb = {24'd0, ca}; mop = 2'd0; end
            4'd5:  begin opa = dx1; opb = {24'd0, cb}; mop = 2'd1; end
            4'd6:  begin opa = dx2; opb = {24'd0, cc}; mop = 2'd1; end
            4'd8:  begin opa = dy0; opb = {24'd0, ca}; mop = 2'd0; end
            4'd9:  begin opa = dy1; opb = {24'd0, cb}; mop = 2'd1; end
            4'd10: begin opa = dy2; opb = {24'd0, cc}; mop = 2'd1; end
            default: begin opa = macc[31:0]; opb = inv; mop = 2'd0; end    // 3, 7, 11: plane * inv
        endcase
    end
    reg  [1:0]  ph;                   // 0 latch operands, 1 multiply, 2 accumulate
    reg  signed [31:0] opa_r, opb_r;
    reg  [1:0]  mop_r;
    reg  signed [63:0] prod_r;
    wire signed [63:0] mnext = (mop_r == 2'd0) ? prod_r : (mop_r == 2'd1) ? macc + prod_r : macc - prod_r;

    // ------------------------------------------------- per-pixel datapath
    wire hit = (mode != 2'd3) || (!w0c[31] && !w1c[31] && !w2c[31]);
    function [7:0] chan(input [63:0] p);
        chan = (p[63:24] > 40'd255) ? 8'd255 : p[31:24];
    endfunction
    wire [23:0] shaded = {chan(Pc[0 +: 64]), chan(Pc[64 +: 64]), chan(Pc[128 +: 64])};
    wire [15:0] pix = (mode == 2'd3) ? rgb565(shaded) : rgb565(c0);

    // ---------------------------------------------------------- bus read
    always @(*) begin
        rdata = 32'd0;
        if (sel_reg) case (addr[7:0])
            8'h04: rdata = {31'd0, busy};
            8'h08: rdata = c0;  8'h0C: rdata = c1;  8'h10: rdata = c2;
            8'h14: rdata = {{16{x0[15]}}, x0};  8'h18: rdata = {{16{y0[15]}}, y0};
            8'h1C: rdata = {{16{x1[15]}}, x1};  8'h20: rdata = {{16{y1[15]}}, y1};
            8'h24: rdata = {{16{x2[15]}}, x2};  8'h28: rdata = {{16{y2[15]}}, y2};
            8'h2C: rdata = pixels;
            8'h30: rdata = cycles;
            8'h34: rdata = W;
            8'h38: rdata = H;
            default: ;
        endcase
        else if (sel_mem && addr[19:2] < NPIX/2)
            rdata = {vram[{addr[19:2], 1'b1}], vram[{addr[19:2], 1'b0}]};
    end

    // stage registers for command start: BOX computes the clipped box,
    // START checks it, fixes the winding and computes the first pixel index
    reg        box_ok;
    reg signed [31:0] area_r;
    wire [19:0] sidx = by0 * W + bx0;

    always @(posedge clk) begin
        if (rst) begin
            st <= IDLE; pixels <= 0; cycles <= 0; mode <= 0;
        end else begin
            // ---------------------------------------------- register writes
            if (sel_reg && wstrb != 4'd0 && st == IDLE) case (addr[7:0])
                8'h00: if (wdata[1:0] != 2'd0) begin mode <= wdata[1:0]; st <= BOX; end
                8'h08: c0 <= wdata[23:0];
                8'h0C: c1 <= wdata[23:0];
                8'h10: c2 <= wdata[23:0];
                8'h14: x0 <= wdata[15:0];  8'h18: y0 <= wdata[15:0];
                8'h1C: x1 <= wdata[15:0];  8'h20: y1 <= wdata[15:0];
                8'h24: x2 <= wdata[15:0];  8'h28: y2 <= wdata[15:0];
                default: ;
            endcase
            // ---------------------------------------------- VRAM bus writes
            if (sel_mem && wstrb != 4'd0 && addr[19:2] < NPIX/2) begin
                if (wstrb[0]) vram[{addr[19:2], 1'b0}][7:0]  <= wdata[7:0];
                if (wstrb[1]) vram[{addr[19:2], 1'b0}][15:8] <= wdata[15:8];
                if (wstrb[2]) vram[{addr[19:2], 1'b1}][7:0]  <= wdata[23:16];
                if (wstrb[3]) vram[{addr[19:2], 1'b1}][15:8] <= wdata[31:24];
            end

            if (st != IDLE) cycles <= cycles + 1;
            case (st)
                BOX: begin
                    area_r <= area_raw;
                    case (mode)
                        2'd1: begin ux0 <= 0; ux1 <= W - 1; uy0 <= 0; uy1 <= H - 1; end
                        2'd2: begin ux0 <= x0; ux1 <= x1 - 16'sd1; uy0 <= y0; uy1 <= y1 - 16'sd1; end
                        default: begin ux0 <= tx0; ux1 <= tx1; uy0 <= ty0; uy1 <= ty1; end
                    endcase
                    st <= CLIP;
                end
                CLIP: begin
                    bx0 <= cx0; bx1 <= cx1; by0 <= cy0; by1 <= cy1;
                    box_ok <= (cx0 <= cx1) && (cy0 <= cy1) && (mode != 2'd3 || area_r != 0);
                    st <= START;
                end
                START: begin
                    px <= bx0; py <= by0; pidx <= sidx; prow <= sidx;
                    if (!box_ok) st <= IDLE;
                    else if (mode != 2'd3) st <= RAST;
                    else begin
                        vx0 <= x0; vy0 <= y0; k0 <= c0;
                        if (area_r < 0) begin                      // make winding positive
                            vx1 <= x2; vy1 <= y2; k1 <= c2; vx2 <= x1; vy2 <= y1; k2 <= c1;
                            area <= -area_r;
                        end else begin
                            vx1 <= x1; vy1 <= y1; k1 <= c1; vx2 <= x2; vy2 <= y2; k2 <= c2;
                            area <= area_r;
                        end
                        inv <= 0; drem <= 0; dcnt <= 5'd24; st <= DIV;
                    end
                end
                DIV: begin : recip                // inv = floor(2^24 / area)
                    reg [31:0] r;
                    r = {drem[30:0], (dcnt == 5'd24)};
                    if (r >= area) begin drem <= r - area; inv <= {inv[30:0], 1'b1}; end
                    else           begin drem <= r;        inv <= {inv[30:0], 1'b0}; end
                    if (dcnt == 0) begin st <= PLANE; step <= 0; ph <= 0; end
                    dcnt <= dcnt - 5'd1;
                end
                PLANE: if (ph == 2'd0) begin
                    opa_r <= opa; opb_r <= opb; mop_r <= mop; ph <= 2'd1;
                end else if (ph == 2'd1) begin
                    prod_r <= opa_r * opb_r; ph <= 2'd2;
                end else begin
                    ph <= 2'd0;
                    macc <= mnext;
                    case (step)
                        6'd1: w0r <= mnext[31:0];
                        6'd3: w1r <= mnext[31:0];
                        6'd5: w2r <= mnext[31:0];
                        default: ;
                    endcase
                    if (step >= 6) case (sub)
                        4'd3:  Pr [64*ch +: 64] <= mnext;
                        4'd7:  dPx[64*ch +: 64] <= mnext;
                        4'd11: dPy[64*ch +: 64] <= mnext;
                        default: ;
                    endcase
                    if (step == 6'd41) begin
                        st <= RAST;
                        w0c <= w0r; w1c <= w1r; w2c <= w2r;
                        Pc <= Pr;                          // all three planes are ready
                    end
                    step <= step + 6'd1;
                end
                RAST: begin
                    if (hit) begin vram[pidx] <= pix; pixels <= pixels + 1; end
                    if (px == bx1) begin
                        px <= bx0; prow <= prow + W; pidx <= prow + W;
                        w0r <= w0r + dy0; w1r <= w1r + dy1; w2r <= w2r + dy2;
                        w0c <= w0r + dy0; w1c <= w1r + dy1; w2c <= w2r + dy2;
                        Pr[0 +: 64]   <= Pr[0 +: 64]   + dPy[0 +: 64];
                        Pr[64 +: 64]  <= Pr[64 +: 64]  + dPy[64 +: 64];
                        Pr[128 +: 64] <= Pr[128 +: 64] + dPy[128 +: 64];
                        Pc[0 +: 64]   <= Pr[0 +: 64]   + dPy[0 +: 64];
                        Pc[64 +: 64]  <= Pr[64 +: 64]  + dPy[64 +: 64];
                        Pc[128 +: 64] <= Pr[128 +: 64] + dPy[128 +: 64];
                        if (py == by1) st <= IDLE;
                        py <= py + 16'sd1;
                    end else begin
                        px <= px + 16'sd1; pidx <= pidx + 16'd1;
                        w0c <= w0c + dx0; w1c <= w1c + dx1; w2c <= w2c + dx2;
                        Pc[0 +: 64]   <= Pc[0 +: 64]   + dPx[0 +: 64];
                        Pc[64 +: 64]  <= Pc[64 +: 64]  + dPx[64 +: 64];
                        Pc[128 +: 64] <= Pc[128 +: 64] + dPx[128 +: 64];
                    end
                end
                default: ;
            endcase
        end
    end
endmodule
