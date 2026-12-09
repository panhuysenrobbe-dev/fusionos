`timescale 1ns/1ps
// ============================================================================
//  fx_fpu.v — Fusion floating-point unit: RISC-V F + D (IEEE 754-2008)
//
//  * single and double precision, all five rounding modes, all five flags,
//    subnormals in and out, tininess detected after rounding (RISC-V rule),
//    canonical NaNs, NaN-boxing of single values in the 64-bit registers
//  * one exact datapath per op class, then ONE shared rounding routine:
//      fused multiply-add  (fmadd/fmsub/fnmsub/fnmadd, and fadd/fsub/fmul as
//                           special cases: a*1+b, a*b with no addend)
//      divide / square root (digit recurrence, DIVB bits per clock)
//      conversions, compares, min/max, sign injection, classify, moves
//  * single operands are widened exactly to the internal format, computed
//    exactly, and rounded once to the target, so there is no double rounding
//
//  Timing model: operands are latched at start and held; the combinational
//  result is sampled LAT clocks later (a multicycle path: FMA 3, convert 2,
//  misc 1). Divide / sqrt iterate in registers: 1 + 56/DIVB + 1 clocks (DIVB = 4: 16).
// ============================================================================
module fx_fpu #(
    parameter XLEN = 64,
    parameter DIVB = 4
)(
    input  wire        clk,
    input  wire        rst,
    input  wire        start,          // latch operands, begin
    input  wire        ack,            // core consumed the result
    input  wire        kill,           // abandon the operation in flight (pipeline flush)
    input  wire [31:0] ins,
    input  wire [2:0]  rm,             // resolved rounding mode (never 5..7)
    input  wire [63:0] fa, fb, fc,     // f[rs1], f[rs2], f[rs3]
    input  wire [XLEN-1:0] xa,         // x[rs1]
    output reg         busy,
    output reg         done,
    output reg  [63:0] res,            // f-register value, or integer result (sign-extended)
    output reg  [4:0]  flags           // NV DZ OF UF NX
);
    localparam NDS = 56;               // quotient / root bits

    // ------------------------------------------------------------- latched operands
    reg [31:0] r_ins; reg [2:0] r_rm; reg [63:0] r_a, r_b, r_c; reg [XLEN-1:0] r_x;
    wire [6:0] op = r_ins[6:0];
    wire [4:0] f5 = r_ins[31:27];
    wire [2:0] f3 = r_ins[14:12];
    wire [4:0] r2 = r_ins[24:20];
    wire       d  = r_ins[25];         // 0 = single, 1 = double (OP-FP and FMA)
    wire is_fma = (op == 7'b1000011) || (op == 7'b1000111) || (op == 7'b1001011) || (op == 7'b1001111);
    wire is_opf = (op == 7'b1010011);
    wire is_add = is_opf && (f5 == 5'b00000 || f5 == 5'b00001);
    wire is_mul = is_opf && (f5 == 5'b00010);
    wire is_div = is_opf && (f5 == 5'b00011);
    wire is_sqrt= is_opf && (f5 == 5'b01011);

    // ------------------------------------------------------------- helpers
    // unpacked value: {sign, nan, snan, inf, zero, exp[15:0] (unbiased, of the leading 1), sig[52:0] (bit 52 = 1)}
    function [73:0] unpack(input [63:0] v, input dd);
        reg s, n, sn, i, z; reg [52:0] m; integer e, k, lz; reg fnd;
        begin
            if (dd) begin
                s = v[63]; m = {(v[62:52] != 0), v[51:0]};
                n = (v[62:52] == 11'h7FF) && (v[51:0] != 0); sn = n && !v[51];
                i = (v[62:52] == 11'h7FF) && (v[51:0] == 0); z = (v[62:0] == 0);
                e = ((v[62:52] == 0) ? 1 : v[62:52]) - 1023;
            end else if (v[63:32] != 32'hFFFF_FFFF) begin          // not NaN-boxed: canonical NaN
                s = 0; m = 53'd0; n = 1; sn = 0; i = 0; z = 0; e = 0;
            end else begin
                s = v[31]; m = {(v[30:23] != 0), v[22:0], 29'd0};
                n = (v[30:23] == 8'hFF) && (v[22:0] != 0); sn = n && !v[22];
                i = (v[30:23] == 8'hFF) && (v[22:0] == 0); z = (v[30:0] == 0);
                e = ((v[30:23] == 0) ? 1 : v[30:23]) - 127;
            end
            lz = 0; fnd = 0;                                        // normalise subnormals
            for (k = 52; k >= 0; k = k - 1) if (!fnd) begin if (m[k]) fnd = 1; else lz = lz + 1; end
            if (fnd) begin m = m << lz; e = e - lz; end
            unpack = {s, n, sn, i, z, e[15:0], m};
        end
    endfunction

    // round  value = S[127:0] * 2^(E-127)  (S[127] = 1), plus sticky st, to single/double.
    // returns {NV DZ OF UF NX, bits[63:0]} (singles NaN-boxed)
    function [68:0] fround(input s, input integer E, input [127:0] S, input st, input dd, input [2:0] rmode);
        integer p, emin, bias, sh, eb;
        reg [127:0] q, qu; reg [63:0] q2, qq, out; reg g, stk, inc, inx, carry, gu, su, incu, cu, tiny, ovf, toinf;
        begin
            p = dd ? 53 : 24; emin = dd ? -1022 : -126; bias = dd ? 1023 : 127;
            sh = (E >= emin) ? 128 - p : 128 - p + (emin - E);
            if (sh > 255) sh = 255;
            q   = S >> sh;
            g   = (S >> (sh - 1)) & 128'd1;
            stk = |(S & ~({128{1'b1}} << (sh - 1))) || st;
            inx = g || stk;
            case (rmode)
                3'd0: inc = g && (stk || q[0]);       // RNE
                3'd2: inc = inx && s;                 // RDN
                3'd3: inc = inx && !s;                // RUP
                3'd4: inc = g;                        // RMM
                default: inc = 1'b0;                  // RTZ
            endcase
            q2 = q[63:0] + {63'd0, inc};
            carry = q2[p];
            if (carry) q2 = q2 >> 1;
            eb = ((E >= emin) ? E : emin) + bias + (carry ? 1 : 0);
            if (!q2[p-1]) eb = 0;                     // subnormal or zero
            // tininess after rounding: round to p bits with an unbounded exponent
            qu = S >> (128 - p); gu = S[127 - p];
            su = |(S & ~({128{1'b1}} << (127 - p))) || st;
            case (rmode)
                3'd0: incu = gu && (su || qu[0]);
                3'd2: incu = (gu || su) && s;
                3'd3: incu = (gu || su) && !s;
                3'd4: incu = gu;
                default: incu = 1'b0;
            endcase
            qq = qu[63:0] + {63'd0, incu};
            cu = qq[p];
            tiny = (E < emin) && !(E == emin - 1 && cu);
            ovf  = (eb >= (dd ? 2047 : 255));
            toinf = (rmode == 3'd0) || (rmode == 3'd4) || (rmode == 3'd2 && s) || (rmode == 3'd3 && !s);
            if (dd) begin
                if (ovf) out = toinf ? {s, 11'h7FF, 52'd0} : {s, 11'h7FE, {52{1'b1}}};
                else     out = {s, eb[10:0], q2[51:0]};
            end else begin
                if (ovf) out = toinf ? {32'hFFFF_FFFF, s, 8'hFF, 23'd0} : {32'hFFFF_FFFF, s, 8'hFE, {23{1'b1}}};
                else     out = {32'hFFFF_FFFF, s, eb[7:0], q2[22:0]};
            end
            fround = {1'b0, 1'b0, ovf, !ovf && tiny && inx, inx || ovf, out};
        end
    endfunction

    function [63:0] qnan(input dd);
        qnan = dd ? 64'h7FF8_0000_0000_0000 : 64'hFFFF_FFFF_7FC0_0000;
    endfunction
    function [63:0] infv(input s, input dd);
        infv = dd ? {s, 11'h7FF, 52'd0} : {32'hFFFF_FFFF, s, 8'hFF, 23'd0};
    endfunction
    function [63:0] zerov(input s, input dd);
        zerov = dd ? {s, 63'd0} : {32'hFFFF_FFFF, s, 31'd0};
    endfunction
    // raw value of a register as seen by an op of this precision (single: unboxed or canonical NaN)
    function [63:0] rawv(input [63:0] v, input dd);
        rawv = dd ? v : (v[63:32] == 32'hFFFF_FFFF) ? {32'd0, v[31:0]} : 64'h7FC0_0000;
    endfunction

    // ------------------------------------------------------------- unpack operands
    wire [73:0] UA = unpack(r_a, d), UB = unpack(r_b, d), UC = unpack(r_c, d);
    `define U_S(u)  u[73]
    `define U_N(u)  u[72]
    `define U_SN(u) u[71]
    `define U_I(u)  u[70]
    `define U_Z(u)  u[69]
    `define U_E(u)  $signed(u[68:53])
    `define U_M(u)  u[52:0]

    // ------------------------------------------------------------- fused multiply-add
    reg [68:0] fma_o;
    always @(*) begin : fma_blk
        reg [73:0] A, B, C; reg negp, negc, noc, sp, sc, nan_in, snan_in, invm, pinf, pzero, bigp, sb, stk;
        reg [105:0] P, Pn; reg [111:0] Xp, Xc, big, sml, sm, sum; integer Ep, Ec, Eb, dd_, lz, k; reg fnd;
        A = UA; B = is_add ? {1'b0, 4'b0, 16'd0, 1'b1, 52'd0} : UB; C = is_add ? UB : UC;
        noc  = is_mul;
        negp = is_fma && (op == 7'b1001011 || op == 7'b1001111);
        negc = (is_add && f5 == 5'b00001) || (is_fma && (op == 7'b1000111 || op == 7'b1001111));
        sp = `U_S(A) ^ `U_S(B) ^ negp;  sc = `U_S(C) ^ negc;
        nan_in  = `U_N(A) || `U_N(B) || (!noc && `U_N(C));
        snan_in = `U_SN(A) || `U_SN(B) || (!noc && `U_SN(C));
        invm  = (`U_I(A) && `U_Z(B)) || (`U_Z(A) && `U_I(B));
        pinf  = `U_I(A) || `U_I(B);
        pzero = `U_Z(A) || `U_Z(B);
        P  = `U_M(A) * `U_M(B);
        Ep = `U_E(A) + `U_E(B) + (P[105] ? 1 : 0);
        Pn = P[105] ? P : P << 1;
        if (nan_in || invm)                       fma_o = {snan_in || invm, 4'd0, qnan(d)};
        else if (pinf && !noc && `U_I(C) && sp != sc) fma_o = {1'b1, 4'd0, qnan(d)};
        else if (pinf)                            fma_o = {5'd0, infv(sp, d)};
        else if (!noc && `U_I(C))                 fma_o = {5'd0, infv(sc, d)};
        else if (pzero) begin
            if (noc || `U_Z(C)) fma_o = {5'd0, zerov(noc ? sp : (sp == sc) ? sp : (r_rm == 3'd2), d)};
            else                fma_o = fround(sc, `U_E(C), {`U_M(C), 75'd0}, 1'b0, d, r_rm);
        end
        else if (noc || `U_Z(C))                  fma_o = fround(sp, Ep, {Pn, 22'd0}, 1'b0, d, r_rm);
        else begin
            Ec = `U_E(C);
            Xp = {1'b0, Pn, 5'd0}; Xc = {1'b0, `U_M(C), 58'd0};
            bigp = (Ep > Ec) || (Ep == Ec && Xp >= Xc);
            big = bigp ? Xp : Xc; sml = bigp ? Xc : Xp; Eb = bigp ? Ep : Ec; sb = bigp ? sp : sc;
            dd_ = bigp ? Ep - Ec : Ec - Ep; if (dd_ > 127) dd_ = 127;
            sm  = sml >> dd_;
            stk = |(sml & ~({112{1'b1}} << dd_));
            sm[0] = sm[0] | stk;                                   // jam the sticky bit
            sum = (sp == sc) ? big + sm : big - sm;
            if (sum == 0) fma_o = {5'd0, zerov(r_rm == 3'd2, d)};  // exact cancellation
            else begin
                lz = 0; fnd = 0;
                for (k = 111; k >= 0; k = k - 1) if (!fnd) begin if (sum[k]) fnd = 1; else lz = lz + 1; end
                fma_o = fround(sb, Eb + 1 - lz, {sum << lz, 16'd0}, 1'b0, d, r_rm);
            end
        end
    end

    // ------------------------------------------------------------- divide / square root engine
    reg [57:0] ds_rem;  reg [55:0] ds_q;  reg [111:0] ds_x;  reg [52:0] ds_b;
    reg [6:0]  ds_it;   reg ds_init;
    reg signed [15:0] ds_e;
    always @(posedge clk) begin : ds_eng
        reg [59:0] rr, tr; reg [55:0] qq; reg [111:0] xx; integer t;
        if (busy && (is_div || is_sqrt)) begin
            if (ds_init) begin
                ds_it <= 7'd0; ds_q <= 56'd0; ds_b <= `U_M(UB);
                if (is_div) begin ds_rem <= {5'd0, `U_M(UA)}; ds_e <= `U_E(UA) - `U_E(UB); end
                else begin
                    ds_rem <= 58'd0;
                    ds_x   <= (`U_E(UA) & 1) ? {1'b0, `U_M(UA), 58'd0} << 1 : {1'b0, `U_M(UA), 58'd0};
                    ds_e   <= (`U_E(UA) - (`U_E(UA) & 1)) >>> 1;
                end
            end else if (ds_it < NDS / DIVB) begin
                rr = {2'b00, ds_rem}; qq = ds_q; xx = ds_x;
                for (t = 0; t < DIVB; t = t + 1) begin
                    if (is_div) begin
                        if (rr >= {7'd0, ds_b}) begin rr = rr - {7'd0, ds_b}; qq = {qq[54:0], 1'b1}; end
                        else qq = {qq[54:0], 1'b0};
                        rr = rr << 1;
                    end else begin
                        rr = {rr[57:0], xx[111:110]}; xx = xx << 2;
                        tr = {2'b00, qq, 2'b01};
                        if (rr >= tr) begin rr = rr - tr; qq = {qq[54:0], 1'b1}; end
                        else qq = {qq[54:0], 1'b0};
                    end
                end
                ds_rem <= rr[57:0]; ds_q <= qq; ds_x <= xx; ds_it <= ds_it + 7'd1;
            end
        end
    end
    reg [68:0] ds_o;
    always @(*) begin : ds_out
        reg s; reg stk;
        stk = (ds_rem != 0);
        if (is_div) begin
            s = `U_S(UA) ^ `U_S(UB);
            if (`U_N(UA) || `U_N(UB))                   ds_o = {`U_SN(UA) || `U_SN(UB), 4'd0, qnan(d)};
            else if ((`U_I(UA) && `U_I(UB)) || (`U_Z(UA) && `U_Z(UB))) ds_o = {1'b1, 4'd0, qnan(d)};
            else if (`U_I(UA))                          ds_o = {5'd0, infv(s, d)};
            else if (`U_Z(UB))                          ds_o = {1'b0, 1'b1, 3'd0, infv(s, d)};      // DZ
            else if (`U_Z(UA) || `U_I(UB))              ds_o = {5'd0, zerov(s, d)};
            else ds_o = fround(s, ds_e - (ds_q[55] ? 16'sd0 : 16'sd1), ds_q[55] ? {ds_q, 72'd0} : {ds_q[54:0], 73'd0}, stk, d, r_rm);
        end else begin
            if (`U_N(UA))                               ds_o = {`U_SN(UA), 4'd0, qnan(d)};
            else if (`U_Z(UA))                          ds_o = {5'd0, zerov(`U_S(UA), d)};
            else if (`U_S(UA))                          ds_o = {1'b1, 4'd0, qnan(d)};
            else if (`U_I(UA))                          ds_o = {5'd0, infv(1'b0, d)};
            else ds_o = fround(1'b0, ds_e, {ds_q, 72'd0}, stk, d, r_rm);
        end
    end

    // ------------------------------------------------------------- everything else
    reg [68:0] misc_o;
    wire [63:0] x64 = r_x;
    always @(*) begin : misc_blk
        reg [63:0] ra, rb, iv, mag; reg sa, sbb, lt, eq, bothz, anan, bnan; reg [62:0] ma, mb;
        reg [119:0] X; reg [65:0] I, Ir; reg g, st, inc, neg, nv, sgn; integer e, k, lz; reg fnd;
        reg [9:0] cls; reg sub;
        ra = rawv(r_a, d); rb = rawv(r_b, d);
        sa  = d ? ra[63] : ra[31];  sbb = d ? rb[63] : rb[31];
        ma  = d ? ra[62:0] : {32'd0, ra[30:0]};  mb = d ? rb[62:0] : {32'd0, rb[30:0]};
        anan = `U_N(UA); bnan = `U_N(UB);
        bothz = `U_Z(UA) && `U_Z(UB);
        lt = (sa != sbb) ? sa : (!sa ? (ma < mb) : (ma > mb));     // -0 < +0 (min/max order)
        eq = (ra == rb) || bothz;
        misc_o = 69'd0;
        case (f5)
            5'b00100: begin                                        // fsgnj / fsgnjn / fsgnjx
                sgn = (f3 == 3'd0) ? sbb : (f3 == 3'd1) ? !sbb : (sa ^ sbb);
                misc_o[63:0] = d ? {sgn, ra[62:0]} : {32'hFFFF_FFFF, sgn, ra[30:0]};
            end
            5'b00101: begin                                        // fmin / fmax
                misc_o[68] = `U_SN(UA) || `U_SN(UB);
                if (anan && bnan) misc_o[63:0] = qnan(d);
                else if (anan)    misc_o[63:0] = d ? rb : {32'hFFFF_FFFF, rb[31:0]};
                else if (bnan)    misc_o[63:0] = d ? ra : {32'hFFFF_FFFF, ra[31:0]};
                else begin
                    iv = ((f3 == 3'd0) ? lt : !lt) ? ra : rb;
                    misc_o[63:0] = d ? iv : {32'hFFFF_FFFF, iv[31:0]};
                end
            end
            5'b10100: begin                                        // fle / flt / feq
                if (f3 == 3'd2) misc_o[68] = `U_SN(UA) || `U_SN(UB);
                else            misc_o[68] = anan || bnan;
                if (!anan && !bnan)
                    misc_o[0] = (f3 == 3'd2) ? eq : (f3 == 3'd1) ? (lt && !bothz && !eq) : ((lt && !bothz) || eq);
            end
            5'b11100: begin
                if (f3 == 3'd0) misc_o[63:0] = d ? r_a : {{32{r_a[31]}}, r_a[31:0]};   // fmv.x.w / fmv.x.d (raw bits)
                else begin                                                          // fclass
                    sub = d ? (ra[62:52] == 0 && ra[51:0] != 0) : (ra[30:23] == 0 && ra[22:0] != 0);
                    cls = 10'd0;
                    if (anan) cls[`U_SN(UA) ? 8 : 9] = 1'b1;
                    else if (`U_I(UA)) cls[sa ? 0 : 7] = 1'b1;
                    else if (`U_Z(UA)) cls[sa ? 3 : 4] = 1'b1;
                    else if (sub)      cls[sa ? 2 : 5] = 1'b1;
                    else               cls[sa ? 1 : 6] = 1'b1;
                    misc_o[9:0] = cls;
                end
            end
            5'b11110: misc_o[63:0] = d ? x64 : {32'hFFFF_FFFF, r_x[31:0]};   // fmv.w.x / fmv.d.x
            5'b01000: begin                                        // fcvt.s.d (d=0) / fcvt.d.s (d=1)
                // source is the other precision
                begin : cvt_ff
                    reg [73:0] U; U = unpack(r_a, !d);
                    if (`U_N(U))      misc_o = {`U_SN(U), 4'd0, qnan(d)};
                    else if (`U_I(U)) misc_o = {5'd0, infv(`U_S(U), d)};
                    else if (`U_Z(U)) misc_o = {5'd0, zerov(`U_S(U), d)};
                    else misc_o = fround(`U_S(U), `U_E(U), {`U_M(U), 75'd0}, 1'b0, d, r_rm);
                end
            end
            5'b11000: begin                                        // fcvt.{w,wu,l,lu}.{s,d}
                e = `U_E(UA); neg = `U_S(UA);
                if (e >= -2 && e <= 64) begin
                    X = {67'd0, `U_M(UA)} << (e + 2);
                    I = X[119:54]; g = X[53]; st = |X[52:0];
                end else begin I = 66'd0; g = 1'b0; st = !(`U_Z(UA)); end
                case (r_rm)
                    3'd0: inc = g && (st || I[0]);
                    3'd2: inc = (g || st) && neg;
                    3'd3: inc = (g || st) && !neg;
                    3'd4: inc = g;
                    default: inc = 1'b0;
                endcase
                Ir = I + {65'd0, inc};
                if (e > 64) Ir = {66{1'b1}};
                case (r2[1:0])
                    2'd0: nv = neg ? (Ir > 66'h8000_0000) : (Ir > 66'h7FFF_FFFF);
                    2'd1: nv = neg ? (Ir != 0) : (Ir > 66'hFFFF_FFFF);
                    2'd2: nv = neg ? (Ir > {2'b00, 64'h8000_0000_0000_0000}) : (Ir > {2'b00, 64'h7FFF_FFFF_FFFF_FFFF});
                    default: nv = neg ? (Ir != 0) : (Ir > {2'b00, 64'hFFFF_FFFF_FFFF_FFFF});
                endcase
                if (anan || `U_I(UA) || nv) begin
                    sgn = neg && !anan;
                    case (r2[1:0])
                        2'd0: iv = sgn ? 64'hFFFF_FFFF_8000_0000 : 64'h0000_0000_7FFF_FFFF;
                        2'd1: iv = sgn ? 64'd0 : 64'hFFFF_FFFF_FFFF_FFFF;
                        2'd2: iv = sgn ? 64'h8000_0000_0000_0000 : 64'h7FFF_FFFF_FFFF_FFFF;
                        default: iv = sgn ? 64'd0 : 64'hFFFF_FFFF_FFFF_FFFF;
                    endcase
                    misc_o = {1'b1, 4'd0, iv};
                end else begin
                    iv = neg ? -Ir[63:0] : Ir[63:0];
                    if (!r2[1]) iv = {{32{iv[31]}}, iv[31:0]};
                    misc_o = {4'd0, g || st, iv};
                end
            end
            5'b11010: begin                                        // fcvt.{s,d}.{w,wu,l,lu}
                case (r2[1:0])
                    2'd0: iv = {{32{r_x[31]}}, r_x[31:0]};
                    2'd1: iv = {32'd0, r_x[31:0]};
                    default: iv = r_x;
                endcase
                neg = !r2[0] && iv[63];
                mag = neg ? -iv : iv;
                if (mag == 0) misc_o = {5'd0, zerov(1'b0, d)};
                else begin
                    lz = 0; fnd = 0;
                    for (k = 63; k >= 0; k = k - 1) if (!fnd) begin if (mag[k]) fnd = 1; else lz = lz + 1; end
                    misc_o = fround(neg, 63 - lz, {mag << lz, 64'd0}, 1'b0, d, r_rm);
                end
            end
            default: ;
        endcase
    end

    // ------------------------------------------------------------- result select
    always @(*) begin
        if (is_fma || is_add || is_mul) {flags, res} = fma_o;
        else if (is_div || is_sqrt)     {flags, res} = ds_o;
        else                            {flags, res} = misc_o;
    end

    // ------------------------------------------------------------- control
    wire [31:0] si = ins;
    wire s_opf = (si[6:0] == 7'b1010011);
    wire s_fma = (si[6:4] == 3'b100) && (si[1:0] == 2'b11);
    wire s_ds  = s_opf && (si[31:27] == 5'b00011 || si[31:27] == 5'b01011);
    wire s_ar  = s_fma || (s_opf && (si[31:27] == 5'b00000 || si[31:27] == 5'b00001 || si[31:27] == 5'b00010));
    wire s_cv  = s_opf && (si[31:27] == 5'b01000 || si[31:27] == 5'b11000 || si[31:27] == 5'b11010);
    reg [6:0] cnt;
    always @(posedge clk) begin
        if (rst || kill) begin busy <= 1'b0; done <= 1'b0; end
        else if (start) begin
            r_ins <= ins; r_rm <= rm; r_a <= fa; r_b <= fb; r_c <= fc; r_x <= xa;
            busy <= 1'b1; done <= 1'b0; ds_init <= 1'b1;
            cnt  <= s_ds ? (NDS / DIVB + 1) : s_ar ? 7'd2 : s_cv ? 7'd1 : 7'd0;
        end else if (busy) begin
            ds_init <= 1'b0;
            if (cnt == 0) begin busy <= 1'b0; done <= 1'b1; end
            else cnt <= cnt - 7'd1;
        end else if (done && ack) done <= 1'b0;
    end
endmodule
