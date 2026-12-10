`ifdef FX_X1
`ifndef FX_X1_LEGACY   // X1 upgrade only (-DFX_X1_LEGACY builds the X1 before the upgrade)
`timescale 1ns/1ps
// ============================================================================
//  fx_therm_model.v — SIMULATION MODEL of the heat path (physics, not chip logic): X1 die -> phone body -> air
//
//  Two thermal nodes:  die (junction + package)  --R_jc--  phone body (frame, vapour chamber, back glass)  --R_ca--  air
//     C_die  dT_die/dt  = P - (T_die - T_body)/R_jc
//     C_body dT_body/dt = (T_die - T_body)/R_jc - (T_body - T_air)/R_ca
//  Skin temperature = body node (phones limit the back/skin to about 43-45 C).
//  Inputs: the PMU's power (mW) and DVFS level (each clock lasts 1/f ns). Outputs: the two sensor readings.
//
//  Cooling options (+cooling=...; values are assumptions for a 6.5-7" phone, ambient 25 C):
//    phone (default)  vapour chamber + graphite: R_jc 2.5 K/W, C_die 0.5 J/K, R_ca 7.0 K/W, C_body 60 J/K
//    micro            embedded microfluidic cooling in the die: coolant micrometres from the transistors. Microsoft
//                     reports a 65% lower peak temperature rise than cold plates -> R_jc x 0.35 = 0.9 K/W; the
//                     liquid still ends in the same phone body, so R_ca stays 7.0 K/W; pump +40 mW
//  +fold            LogicFolding (Huawei's idea: logic split over two hybrid-bonded tiers). Logic power x 0.87: our own
//                   tools/fold.py on the real placed Eff core (ASAP7) gives 29% shorter wires; with wires ~45% of
//                   the switched capacitance that is -13% (Huawei claims 41% better efficiency for its whole stack;
//                   we use our smaller, measured number). The lower tier's heat crosses the upper tier and power
//                   density doubles -> R_jc x 1.6 (assumption). With +cooling=micro the channels run between the
//                   tiers (the combination this models): R_jc 0.9 x 1.1.
//  +a13             logic on TSMC A13 instead of the N2/N3-class baseline of the power table: A14 gives 25-30% lower
//                   power than N2 at the same speed and A13 is a shrink of A14 with extra efficiency -> logic x 0.73
//                   (the NPU's DRAM I/O energy does not change with the logic process)
//  +tscale=N        thermal time runs N times faster than chip time (default 400000), so 1.5 ms of simulation covers
//                   10 minutes of phone time; powers and resistances are real, only the clock of the RC model is scaled
// ============================================================================
module fx_therm_model (
    input  wire        clk, rst,
    input  wire [31:0] pw_mw,                    // whole chip
    input  wire [31:0] pn_mw,                    // NPU share (DRAM channels: not changed by the logic process)
    input  wire [2:0]  level,
    output reg  [19:0] t_die, t_skin
);
`ifndef SYNTHESIS
    real Rjc, Cd, Rca, Cb, Ta, Td, Tb, P, dt, scale, pump, pk, pa, E, tt;
    reg [1023:0] s;
    integer ts, n;
    reg fold, micro, a13;
    initial begin
        Ta = 25.0; Td = 25.0; Tb = 25.0; n = 0; E = 0.0; tt = 0.0;
        micro = 1'b0; fold = 1'b0; ts = 400000;
        if ($value$plusargs("cooling=%s", s)) micro = (s[8*5-1:0] == "micro");
        if ($test$plusargs("fold")) fold = 1'b1;
        a13 = $test$plusargs("a13") ? 1'b1 : 1'b0;
        pa = a13 ? 0.73 : 1.0;
        if ($value$plusargs("tscale=%d", ts)) ;
        Rjc = micro ? 0.9 : 2.5; Cd = 0.5; Rca = 7.0; Cb = 60.0; pump = micro ? 0.040 : 0.0; pk = 1.0;
        if (fold) begin pk = 0.87; Rjc = micro ? 0.9 * 1.1 : 2.5 * 1.6; end
        scale = ts;
        t_die = 20'd25000; t_skin = 20'd25000;
        $display("THERMCFG cooling=%0s fold=%0d a13=%0d tscale=%0d Rjc=%0.2f Rca=%0.2f logic_power_x=%0.3f", micro ? "micro" : "phone",
                 fold, a13, ts, Rjc, Rca, pk * pa);
    end
    // integrate every 64 clocks; one clock = 1/f ns of chip time = tscale/f ns of thermal time
    always @(posedge clk) if (!rst) begin
        n = n + 1;
        if (n == 64) begin
            n = 0;
            dt = 64.0 / (1.0 - 0.1 * level) * 1e-9 * scale;              // levels 0-7: f = 1.0 .. 0.3
            P = (pw_mw - pn_mw) * 1e-3 * pk * pa + pn_mw * 1e-3 + pump;
            E = E + P * dt; tt = tt + dt;                   // joules and seconds of phone time
            Td = Td + dt * (P - (Td - Tb) / Rjc) / Cd;
            Tb = Tb + dt * ((Td - Tb) / Rjc - (Tb - Ta) / Rca) / Cb;
            t_die  = $rtoi(Td * 1000.0);
            t_skin = $rtoi(Tb * 1000.0);
        end
    end
    final $display("THERMMODEL phone_s=%0.1f energy_J=%0.1f avg_W=%0.3f t_die=%0.2f t_skin=%0.2f", tt, E, tt > 0 ? E / tt : 0.0, Td, Tb);
`else
    always @(*) begin t_die = 20'd25000; t_skin = 20'd25000; end
`endif
endmodule
`endif
`endif
