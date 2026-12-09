`timescale 1ns/1ps
// ============================================================================
//  fx_vec.v — RISC-V vector unit for the Fusion out-of-order cores (F4 step 4)
//
//  VLEN = 256 bits, ELEN = 64. 32 architectural vector registers, vl, vtype,
//  vstart, vxrm, vxsat. SEW 8/16/32/64, LMUL 1/2/4/8 (fractional LMUL sets
//  vill). Implemented subset (step 1 of the vector work):
//    configuration   vsetvli, vsetivli, vsetvl
//    memory          unit-stride vle8/16/32/64.v, vse8/16/32/64.v (masked or not)
//    integer         vadd vsub vrsub vand vor vxor vsll vsrl vsra
//                    vminu vmin vmaxu vmax, vmerge / vmv.v.{v,x,i}
//                    vmseq vmsne vmsltu vmslt vmsleu vmsle vmsgtu vmsgt
//                    vmul vmulh vmulhu vmulhsu vmacc vnmsac vmadd vnmsub
//    reductions      vredsum vredand vredor vredxor vredminu vredmin vredmaxu vredmax
//    moves / masks   vmv.x.s vmv.s.x vid.v vcpop.m vfirst.m
//                    vmand vmnand vmandn vmor vmnor vmorn vmxor vmxnor
//  Anything else raises an illegal-instruction exception. Tail and masked-off
//  elements are left undisturbed (allowed for both agnostic and undisturbed).
//
//  The core starts an instruction when it reaches the head of the reorder buffer
//  (so all vector state is updated in program order and exceptions are precise)
//  and gives it its scalar operands. One vector register is processed per clock;
//  memory goes through the core's data port one aligned 8-byte unit per clock,
//  translated and checked by the core. A faulting element sets vstart, so the
//  instruction can be restarted where it stopped.
// ============================================================================
module fx_vec (
    input  wire        clk, rst,
    input  wire        start,            // instruction at the ROB head, operands valid
    input  wire [31:0] ins,
    input  wire [63:0] xs1, xs2,
    input  wire        vs_on,            // mstatus.VS != Off
    output reg         busy,
    output reg         done,             // last busy clock: results below are valid
    output reg         exc,
    output reg  [3:0]  ecause,
    output reg  [63:0] tval,
    output reg         xwr,              // writes x[rd]
    output reg  [63:0] xval,
    output reg         dirty,            // vector state changed (mstatus.VS -> Dirty)
    // memory: one aligned 8-byte unit per request
    output reg         m_req,
    output reg  [63:0] m_va,
    output reg         m_we,
    output reg  [63:0] m_wdata,
    output reg  [7:0]  m_wstrb,
    input  wire        m_ack,
    input  wire [63:0] m_rdata,
    input  wire        m_fault,
    input  wire [3:0]  m_fcause,
    // CSRs
    input  wire [11:0] csr_a,
    output reg  [63:0] csr_rd,
    output wire        csr_is,           // csr_a is a vector CSR
    input  wire        csr_we,
    input  wire [63:0] csr_wd,
    output wire [8:0]  vl_o
);
    localparam VLEN = 256, VB = VLEN / 8;
    reg  [VLEN-1:0] vr [0:31];
    reg  [8:0]  vl;
    reg  [7:0]  vtype;
    reg         vill;
    reg  [7:0]  vstart;
    reg  [1:0]  vxrm;
    reg         vxsat;
    assign vl_o = vl;
    integer ii;
    initial for (ii = 0; ii < 32; ii = ii + 1) vr[ii] = {VLEN{1'b0}};

    // ---------------- CSRs
    assign csr_is = (csr_a == 12'h008 || csr_a == 12'h009 || csr_a == 12'h00A || csr_a == 12'h00F ||
                     csr_a == 12'hC20 || csr_a == 12'hC21 || csr_a == 12'hC22);
    always @(*) case (csr_a)
        12'h008: csr_rd = {56'd0, vstart};
        12'h009: csr_rd = {63'd0, vxsat};
        12'h00A: csr_rd = {62'd0, vxrm};
        12'h00F: csr_rd = {61'd0, vxrm, vxsat};
        12'hC20: csr_rd = {55'd0, vl};
        12'hC21: csr_rd = {vill, 55'd0, vill ? 8'd0 : vtype};
        12'hC22: csr_rd = VB;
        default: csr_rd = 64'd0;
    endcase

    // ---------------- latched instruction
    reg  [31:0] I;
    reg  [63:0] X1, X2;
    wire [6:0]  op  = I[6:0];
    wire [2:0]  f3  = I[14:12];
    wire [5:0]  f6  = I[31:26];
    wire        vm  = I[25];
    wire [4:0]  vs2 = I[24:20], vs1 = I[19:15], vd = I[11:7];
    wire [1:0]  vsew = vtype[4:3];
    wire [1:0]  vlmul = vtype[1:0];
    wire [8:0]  vlmax_now = (9'd32 >> vsew) << vlmul;          // VLEN/SEW*LMUL
    wire [5:0]  epr = 6'd32 >> vsew;                           // elements per register

    // decode classes (on the latched instruction)
    localparam OPV = 7'b1010111, LDF = 7'b0000111, STF = 7'b0100111;
    wire is_cfg  = op == OPV && f3 == 3'd7;
    wire is_mem  = (op == LDF || op == STF);
    wire is_st   = op == STF;
    wire opivv = op == OPV && f3 == 3'd0, opivi = op == OPV && f3 == 3'd3, opivx = op == OPV && f3 == 3'd4;
    wire opmvv = op == OPV && f3 == 3'd2, opmvx = op == OPV && f3 == 3'd6;
    wire opi = opivv || opivi || opivx;

    // ---------------- element helpers
    function [63:0] getel(input [VLEN-1:0] v, input [5:0] k, input [1:0] s);
        case (s)
            2'd0: getel = {56'd0, v[k*8 +: 8]};
            2'd1: getel = {48'd0, v[k*16 +: 16]};
            2'd2: getel = {32'd0, v[k*32 +: 32]};
            default: getel = v[k*64 +: 64];
        endcase
    endfunction
    function [VLEN-1:0] setel(input [VLEN-1:0] v, input [5:0] k, input [1:0] s, input [63:0] x);
        begin
            setel = v;
            case (s)
                2'd0: setel[k*8 +: 8] = x[7:0];
                2'd1: setel[k*16 +: 16] = x[15:0];
                2'd2: setel[k*32 +: 32] = x[31:0];
                default: setel[k*64 +: 64] = x;
            endcase
        end
    endfunction
    function [63:0] sx(input [63:0] x, input [1:0] s);   // sign-extend an SEW-wide value
        case (s)
            2'd0: sx = {{56{x[7]}}, x[7:0]};
            2'd1: sx = {{48{x[15]}}, x[15:0]};
            2'd2: sx = {{32{x[31]}}, x[31:0]};
            default: sx = x;
        endcase
    endfunction
    function [63:0] zx(input [63:0] x, input [1:0] s);
        case (s)
            2'd0: zx = {56'd0, x[7:0]};
            2'd1: zx = {48'd0, x[15:0]};
            2'd2: zx = {32'd0, x[31:0]};
            default: zx = x;
        endcase
    endfunction

    // one element of an OPI / OPM operation: a = vs2 element, b = vs1 element or scalar/immediate, d = old vd element
    // returns the new value; cmp = compare result for mask-producing ops
    reg  [63:0] r_e; reg c_e;
    function [64:0] elop(input [5:0] fn, input mop, input [63:0] a, input [63:0] b, input [63:0] d, input [1:0] s);
        reg [63:0] as, bs, au, bu, res; reg c; reg [6:0] sh; reg signed [127:0] ps; reg [127:0] pu, psu;
        begin
            as = sx(a, s); bs = sx(b, s); au = zx(a, s); bu = zx(b, s); res = 64'd0; c = 1'b0;
            sh = (s == 2'd0) ? {4'd0, b[2:0]} : (s == 2'd1) ? {3'd0, b[3:0]} : (s == 2'd2) ? {2'd0, b[4:0]} : {1'b0, b[5:0]};
            ps  = $signed({{64{as[63]}}, as}) * $signed({{64{bs[63]}}, bs});
            pu  = {64'd0, au} * {64'd0, bu};
            psu = $signed({{64{as[63]}}, as}) * $signed({64'd0, bu});     // vmulhsu: vs2 signed, vs1 unsigned
            if (!mop) case (fn)
                6'b000000: res = a + b;
                6'b000010: res = a - b;
                6'b000011: res = b - a;
                6'b000100: res = (au < bu) ? a : b;
                6'b000101: res = ($signed(as) < $signed(bs)) ? a : b;
                6'b000110: res = (au > bu) ? a : b;
                6'b000111: res = ($signed(as) > $signed(bs)) ? a : b;
                6'b001001: res = a & b;
                6'b001010: res = a | b;
                6'b001011: res = a ^ b;
                6'b011000: c = (au == bu);
                6'b011001: c = (au != bu);
                6'b011010: c = (au < bu);
                6'b011011: c = ($signed(as) < $signed(bs));
                6'b011100: c = (au <= bu);
                6'b011101: c = ($signed(as) <= $signed(bs));
                6'b011110: c = (au > bu);
                6'b011111: c = ($signed(as) > $signed(bs));
                6'b100101: res = au << sh;
                6'b101000: res = au >> sh;
                6'b101001: res = $signed(as) >>> sh;
                default: res = d;
            endcase else case (fn)
                6'b100101: res = ps[63:0];                                           // vmul
                6'b100111: res = ps >>> ((s == 2'd0) ? 8 : (s == 2'd1) ? 16 : (s == 2'd2) ? 32 : 64);   // vmulh
                6'b100100: res = pu >> ((s == 2'd0) ? 8 : (s == 2'd1) ? 16 : (s == 2'd2) ? 32 : 64);    // vmulhu
                6'b100110: res = psu >> ((s == 2'd0) ? 8 : (s == 2'd1) ? 16 : (s == 2'd2) ? 32 : 64);   // vmulhsu
                6'b101101: res = a * b + d;                                          // vmacc   vd = vs1*vs2 + vd
                6'b101111: res = d - a * b;                                          // vnmsac  vd = -(vs1*vs2) + vd
                6'b101001: res = b * d + a;                                          // vmadd   vd = vs1*vd + vs2
                6'b101011: res = a - b * d;                                          // vnmsub  vd = -(vs1*vd) + vs2
                default: res = d;
            endcase
            elop = {c, res};
        end
    endfunction

    // ---------------- state machine
    localparam S_IDLE = 3'd0, S_ARITH = 3'd1, S_RED = 3'd2, S_MEM = 3'd3, S_MWB = 3'd4, S_FIN = 3'd5, S_MLOG = 3'd6, S_POP = 3'd7;
    reg  [2:0]  st;
    reg  [3:0]  r;                 // register index within the group
    reg  [3:0]  ng;                // registers in the group
    reg  [1:0]  esew;              // element width for memory (EEW) or SEW
    reg  [63:0] acc;               // reduction accumulator
    reg  [VLEN*8-1:0] gbuf;        // memory: the whole register group as bytes
    reg  [63:0] ua, mend, mfirst;  // memory: current unit, end (exclusive), first byte
    reg  [8:0]  nvl;
    reg         kind_mask, kind_red, kind_mv;

    // operands for the current register of an elementwise op
    wire [VLEN-1:0] A = vr[vs2 + r], B = vr[vs1 + r], Dold = vr[vd + r], M = vr[0];
    wire [63:0] sclr = opivi ? {{59{vs1[4]}}, vs1} : X1;
    wire [63:0] shimm = {59'd0, vs1};                                 // vsll/vsrl/vsra .vi take an unsigned immediate
    reg  [VLEN-1:0] Rn; reg [VLEN-1:0] Mn; reg [63:0] accn;
    integer k;
    always @(*) begin : alu
        reg [63:0] a, b, d; reg [64:0] o; reg [8:0] e; reg act;
        Rn = Dold; Mn = vr[vd]; accn = acc;
        for (k = 0; k < 32; k = k + 1) if (k < epr) begin
            e = r * epr + k;
            act = (e < vl) && (e >= vstart) && (vm || M[e]);
            a = getel(A, k[5:0], vsew);
            b = (opivv || opmvv) ? getel(B, k[5:0], vsew) :
                (opivi && (f6 == 6'b100101 || f6 == 6'b101000 || f6 == 6'b101001)) ? shimm : sclr;
            d = getel(Dold, k[5:0], vsew);
            o = elop(f6, opmvv || opmvx, a, b, d, vsew);
            if (kind_red) begin
                if (act) case (f6[2:0])
                    3'd0: accn = accn + a;
                    3'd1: accn = accn & a;
                    3'd2: accn = accn | a;
                    3'd3: accn = accn ^ a;
                    3'd4: accn = (zx(a, vsew) < zx(accn, vsew)) ? a : accn;
                    3'd5: accn = ($signed(sx(a, vsew)) < $signed(sx(accn, vsew))) ? a : accn;
                    3'd6: accn = (zx(a, vsew) > zx(accn, vsew)) ? a : accn;
                    default: accn = ($signed(sx(a, vsew)) > $signed(sx(accn, vsew))) ? a : accn;
                endcase
            end else if (kind_mask) begin
                if (act) Mn[e] = o[64];
            end else if (kind_mv) begin                                   // vmerge / vmv.v / vid
                if ((e < vl) && (e >= vstart)) begin
                    if (opmvv) Rn = setel(Rn, k[5:0], vsew, {55'd0, e});  // vid.v (masked: only active)
                    else Rn = setel(Rn, k[5:0], vsew, (vm || M[e]) ? b : a);
                    if (opmvv && !(vm || M[e])) Rn = setel(Rn, k[5:0], vsew, d);
                end
            end else if (act) Rn = setel(Rn, k[5:0], vsew, o[63:0]);
        end
    end

    // memory: the unit's bytes against the group
    reg [63:0] wd8; reg [7:0] ws8; reg [VLEN*8-1:0] gld;
    integer bb;
    always @(*) begin : mem
        reg [63:0] a, o; reg [8:0] e;
        wd8 = 64'd0; ws8 = 8'd0; gld = gbuf;
        for (bb = 0; bb < 8; bb = bb + 1) begin
            a = ua + bb;
            if (a >= mfirst && a < mend) begin
                o = a - X1;                                 // byte offset in the group
                e = o[8:0] >> esew;
                if (vm || M[e]) begin
                    if (is_st) begin wd8[bb*8 +: 8] = gbuf[o[7:0]*8 +: 8]; ws8[bb] = 1'b1; end
                    else gld[o[7:0]*8 +: 8] = m_rdata[bb*8 +: 8];
                end
            end
        end
    end

    // mask bit helpers for vcpop / vfirst / mask logicals
    reg [8:0] pop; reg [63:0] first; reg [VLEN-1:0] mlog;
    integer q;
    always @(*) begin
        pop = 9'd0; first = {64{1'b1}}; mlog = vr[vd];
        for (q = 0; q < VLEN; q = q + 1) if (q < vl) begin
            if (vr[vs2][q] && (vm || vr[0][q])) begin pop = pop + 1'b1; if (first == {64{1'b1}}) first = q; end
            if (q >= vstart) case (f6[2:0])
                3'd0: mlog[q] = vr[vs2][q] & ~vr[vs1][q];   // vmandn
                3'd1: mlog[q] = vr[vs2][q] &  vr[vs1][q];   // vmand
                3'd2: mlog[q] = vr[vs2][q] |  vr[vs1][q];   // vmor
                3'd3: mlog[q] = vr[vs2][q] ^  vr[vs1][q];   // vmxor
                3'd4: mlog[q] = vr[vs2][q] | ~vr[vs1][q];   // vmorn
                3'd5: mlog[q] = ~(vr[vs2][q] & vr[vs1][q]); // vmnand
                3'd6: mlog[q] = ~(vr[vs2][q] | vr[vs1][q]); // vmnor
                default: mlog[q] = ~(vr[vs2][q] ^ vr[vs1][q]); // vmxnor
            endcase
        end
    end

    // ---------------- start: decode, legality, set-up
    function [3:0] lmulregs(input [1:0] l); lmulregs = 4'd1 << l; endfunction
    wire [6:0] sop = ins[6:0]; wire [2:0] sf3 = ins[14:12]; wire [5:0] sf6 = ins[31:26];
    task fail_ill; begin exc <= 1'b1; ecause <= 4'd2; tval <= {32'd0, ins}; done <= 1'b1; st <= S_FIN; end endtask
    reg [63:0] avl; reg [7:0] nvt; reg [8:0] vmx; reg nill;
    reg [3:0] grp; reg [2:0] el; reg [3:0] em; reg al;

    always @(posedge clk) begin
        if (rst) begin
            busy <= 0; done <= 0; st <= S_IDLE; vl <= 0; vtype <= 0; vill <= 1'b1; vstart <= 0; vxrm <= 0; vxsat <= 0;
            m_req <= 0; exc <= 0; xwr <= 0; dirty <= 0;
        end else begin
            done <= 1'b0; dirty <= 1'b0;
            if (csr_we) case (csr_a)
                12'h008: vstart <= csr_wd[7:0];
                12'h009: vxsat <= csr_wd[0];
                12'h00A: vxrm <= csr_wd[1:0];
                12'h00F: begin vxsat <= csr_wd[0]; vxrm <= csr_wd[2:1]; end
                default: ;
            endcase
            case (st)
            S_IDLE: if (start) begin
                busy <= 1'b1; I <= ins; X1 <= xs1; X2 <= xs2; exc <= 1'b0; xwr <= 1'b0; r <= 0; acc <= 64'd0;
                kind_mask <= 1'b0; kind_red <= 1'b0; kind_mv <= 1'b0;
                if (!vs_on) fail_ill;
                else if (sop == OPV && sf3 == 3'd7) begin : cfg
                    // vsetvli (31=0) / vsetivli (31:30=11) / vsetvl (31:30=10)
                    nvt = ins[31] ? (ins[30] ? ins[27:20] : xs2[7:0]) : ins[27:20];
                    nill = (ins[31] && !ins[30] && xs2[63:8] != 56'd0) || (!ins[31] && ins[30:28] != 3'd0) ||
                           (ins[31] && ins[30] && ins[29:28] != 2'd0) ||
                           nvt[2] || nvt[5];                                    // fractional LMUL, SEW 128+: unsupported (vta/vma: any)
                    vmx = (9'd32 >> nvt[4:3]) << nvt[1:0];
                    avl = (ins[31] && ins[30]) ? {59'd0, ins[19:15]} :
                          (ins[19:15] != 5'd0) ? xs1 : (ins[11:7] != 5'd0) ? 64'hFFFF_FFFF_FFFF_FFFF : {55'd0, vl};
                    if (nill) begin vill <= 1'b1; vtype <= 8'd0; vl <= 9'd0; xval <= 64'd0; end
                    else begin
                        vill <= 1'b0; vtype <= nvt;
                        vl <= (avl > vmx) ? vmx : avl[8:0];
                        xval <= (avl > vmx) ? {55'd0, vmx} : avl;
                    end
                    xwr <= (ins[11:7] != 5'd0); vstart <= 8'd0; dirty <= 1'b1; done <= 1'b1; st <= S_FIN;
                end
                else if (vill) fail_ill;
                else if (sop == 7'b0000111 || sop == 7'b0100111) begin : mem0
                    // unit-stride only: nf=0, mew=0, mop=00, lumop/sumop=0
                    el = (sf3 == 3'd0) ? 3'd0 : (sf3 == 3'd5) ? 3'd1 : (sf3 == 3'd6) ? 3'd2 : 3'd3;
                    em = {1'b0, el} + {2'b0, vlmul} - {2'b0, vsew};                  // log2 EMUL (signed in 4 bits)
                    if (ins[31:28] != 4'd0 || ins[27:26] != 2'd0 || ins[24:20] != 5'd0 || em[3] || em > 4'd3 ||
                        (ins[11:7] & (lmulregs(em[1:0]) - 1'b1)) != 5'd0 || (!ins[25] && ins[11:7] == 5'd0 && sop == 7'b0000111))
                        fail_ill;
                    else if (vstart >= vl) begin vstart <= 8'd0; done <= 1'b1; st <= S_FIN; end
                    else if ((xs1 & ((64'd1 << el) - 1)) != 64'd0) begin
                        exc <= 1'b1; ecause <= (sop == 7'b0100111) ? 4'd6 : 4'd4; tval <= xs1; done <= 1'b1; st <= S_FIN;
                    end else begin
                        esew <= el[1:0]; ng <= lmulregs(em[1:0]);
                        mfirst <= xs1 + ({56'd0, vstart} << el); mend <= xs1 + ({55'd0, vl} << el);
                        ua <= (xs1 + ({56'd0, vstart} << el)) & ~64'd7;
                        for (ii = 0; ii < 8; ii = ii + 1) gbuf[ii*VLEN +: VLEN] <= vr[(ins[11:7] + ii) & 5'd31];
                        m_req <= 1'b1; st <= S_MEM;
                    end
                end
                else if (sop == OPV) begin : alu0
                    grp = lmulregs(vlmul);
                    al = ((ins[24:20] & (grp - 1'b1)) == 5'd0);
                    ng <= grp;
                    if (sf3 == 3'd0 || sf3 == 3'd3 || sf3 == 3'd4) begin
                        // OPIVV / OPIVI / OPIVX
                        if (!(sf6 == 6'b000000 || ((sf6 == 6'b000010 || sf6 == 6'b000100 || sf6 == 6'b000101 || sf6 == 6'b000110 ||
                              sf6 == 6'b000111 || sf6 == 6'b011010 || sf6 == 6'b011011) && sf3 != 3'd3) ||
                              (sf6 == 6'b000011 && sf3 != 3'd0) || sf6 == 6'b001001 || sf6 == 6'b001010 || sf6 == 6'b001011 ||
                              sf6 == 6'b010111 || sf6 == 6'b011000 || sf6 == 6'b011001 || sf6 == 6'b011100 || sf6 == 6'b011101 ||
                              ((sf6 == 6'b011110 || sf6 == 6'b011111) && sf3 != 3'd0) ||
                              sf6 == 6'b100101 || sf6 == 6'b101000 || sf6 == 6'b101001) || !al ||
                            (sf3 == 3'd0 && (ins[19:15] & (grp - 1'b1)) != 5'd0) ||
                            (sf6 == 6'b010111 && ins[25] && ins[24:20] != 5'd0) ||
                            (sf6[5:3] != 3'b011 && (ins[11:7] & (grp - 1'b1)) != 5'd0) ||
                            (sf6[5:3] != 3'b011 && !ins[25] && ins[11:7] == 5'd0))
                            fail_ill;
                        else begin
                            kind_mask <= (sf6[5:3] == 3'b011); kind_mv <= (sf6 == 6'b010111);
                            st <= S_ARITH;
                        end
                    end else if (sf3 == 3'd2 || sf3 == 3'd6) begin
                        // OPMVV / OPMVX
                        if (sf3 == 3'd2 && sf6[5:3] == 3'b000) begin                  // reductions
                            if (!al) fail_ill;
                            else begin kind_red <= 1'b1; acc <= getel(vr[ins[19:15]], 6'd0, vsew); st <= S_RED; end
                        end else if (sf3 == 3'd2 && sf6 == 6'b010000 && ins[19:15] == 5'd0) begin   // vmv.x.s
                            xval <= sx(getel(vr[ins[24:20]], 6'd0, vsew), vsew); xwr <= (ins[11:7] != 5'd0);
                            vstart <= 8'd0; done <= 1'b1; st <= S_FIN;
                        end else if (sf3 == 3'd2 && sf6 == 6'b010000 && (ins[19:15] == 5'b10000 || ins[19:15] == 5'b10001)) begin
                            st <= S_POP;                                                              // vcpop.m / vfirst.m
                        end else if (sf3 == 3'd6 && sf6 == 6'b010000 && ins[24:20] == 5'd0) begin   // vmv.s.x
                            if (vstart < vl) vr[ins[11:7]] <= setel(vr[ins[11:7]], 6'd0, vsew, xs1);
                            vstart <= 8'd0; dirty <= 1'b1; done <= 1'b1; st <= S_FIN;
                        end else if (sf3 == 3'd2 && sf6[5:3] == 3'b011 && ins[25]) begin              // mask logicals
                            st <= S_MLOG;
                        end else if (sf3 == 3'd2 && sf6 == 6'b010100 && ins[19:15] == 5'b10001 && ins[24:20] == 5'd0) begin // vid.v
                            if ((ins[11:7] & (grp - 1'b1)) != 5'd0 || (!ins[25] && ins[11:7] == 5'd0)) fail_ill;
                            else begin kind_mv <= 1'b1; st <= S_ARITH; end
                        end else if (sf6 == 6'b100101 || sf6 == 6'b100111 || sf6 == 6'b100100 || sf6 == 6'b100110 ||
                                     sf6 == 6'b101101 || sf6 == 6'b101111 || sf6 == 6'b101001 || sf6 == 6'b101011) begin
                            if (!al || (sf3 == 3'd2 && (ins[19:15] & (grp - 1'b1)) != 5'd0) ||
                                (ins[11:7] & (grp - 1'b1)) != 5'd0 || (!ins[25] && ins[11:7] == 5'd0)) fail_ill;
                            else st <= S_ARITH;
                        end else fail_ill;
                    end else fail_ill;
                end
                else fail_ill;
            end
            S_ARITH: begin
                if (kind_mask) vr[vd] <= Mn; else vr[vd + r] <= Rn;
                if (r + 1'b1 == ng) begin vstart <= 8'd0; dirty <= 1'b1; done <= 1'b1; st <= S_FIN; end
                else r <= r + 1'b1;
            end
            S_MLOG: begin vr[vd] <= mlog; vstart <= 8'd0; dirty <= 1'b1; done <= 1'b1; st <= S_FIN; end
            S_POP: begin
                xval <= (vs1 == 5'b10000) ? {55'd0, pop} : first; xwr <= (vd != 5'd0);
                vstart <= 8'd0; done <= 1'b1; st <= S_FIN;
            end
            S_RED: begin
                acc <= accn;
                if (r + 1'b1 == ng) begin
                    if (vl != 9'd0 && vstart == 8'd0) vr[vd] <= setel(vr[vd], 6'd0, vsew, accn);
                    vstart <= 8'd0; dirty <= 1'b1; done <= 1'b1; st <= S_FIN;
                end else r <= r + 1'b1;
            end
            S_MEM: if (m_fault) begin
                // precise: elements before this unit are complete; restart at the first element of the unit
                m_req <= 1'b0; exc <= 1'b1; ecause <= m_fcause;
                tval <= (ua > mfirst) ? ua : mfirst;
                vstart <= (((ua > mfirst) ? ua : mfirst) - X1) >> esew;
                st <= S_MWB;
            end else if (m_ack) begin
                if (!is_st) gbuf <= gld;
                if (ua + 64'd8 >= mend) begin m_req <= 1'b0; vstart <= 8'd0; st <= S_MWB; end
                ua <= ua + 64'd8;
            end
            S_MWB: begin                                               // loads: write the group back
                if (!is_st) for (ii = 0; ii < 8; ii = ii + 1) if (ii < ng) vr[(vd + ii) & 5'd31] <= gbuf[ii*VLEN +: VLEN];
                dirty <= 1'b1; done <= 1'b1; st <= S_FIN;
            end
            S_FIN: begin busy <= 1'b0; st <= S_IDLE; end
            default: st <= S_IDLE;
            endcase
        end
    end
    always @(*) begin m_va = ua; m_we = is_st; m_wdata = wd8; m_wstrb = ws8; end
endmodule
