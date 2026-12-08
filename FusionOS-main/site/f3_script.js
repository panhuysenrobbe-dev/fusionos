
// ================= F3: layout, out-of-order core, scaling + LogicFolding =================
const F = D.f3;
// ---------------- real layout
{
 const p = F.pnr;
 $('layoutImg').src = 'layout.jpg';
 $('lCells').textContent = fmt(p.cells_logic);
 $('lHead').textContent = `Sign-off: ${p.checks_pass} of ${p.checks.length} checks pass`;
 $('lKv').innerHTML = p.checks.map(c => `<dt>${esc(c[0])}</dt><dd class="${c[2] ? 'ok' : ''}" style="color:${c[2] ? 'var(--pass)' : '#e5484d'}">${esc(c[1])}</dd>`).join('') +
  `<dt>Clock reached after routing</dt><dd>${fmt(p.fmax_mhz)} MHz</dd><dt>Core size</dt><dd>${p.die[0].toFixed(1)} × ${p.die[1].toFixed(1)} µm</dd>` +
  `<dt>Cells (incl. fillers, taps)</dt><dd>${fmt(p.insts)}</dd><dt>Power at ${fmt(1e6 / p.period)} MHz</dt><dd>${p.power_mw.toFixed(2)} mW</dd>`;
 $('lLeg').innerHTML = [['#3d8bff','M2'],['#ff5c5c','M3'],['#43d17f','M4'],['#f2c14e','M5'],['#b46cff','M6'],['#2bd4c8','M7'],['#c9a227','Power grid'],['#7a4a1d','Flip-flops']]
  .map(l => `<span><i style="background:${l[0]}"></i>${l[1]}</span>`).join('');
}
// ---------------- out-of-order core
{
 const o = F.ooo;
 const box = (x, y, w, h, t, c, sub) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="6" fill="${c}" fill-opacity=".9"/><text x="${x + w / 2}" y="${y + h / 2 + (sub ? -2 : 4)}" text-anchor="middle" fill="#0d1014" style="font:600 12px Inter,sans-serif">${t}</text>` + (sub ? `<text x="${x + w / 2}" y="${y + h / 2 + 12}" text-anchor="middle" fill="#0d1014" style="font:500 10px Inter,sans-serif">${sub}</text>` : '');
 const ar = (x1, y1, x2, y2) => `<line x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}" stroke="#9aa5b1" stroke-width="1.5" marker-end="url(#ah)"/>`;
 $('oooSvg').innerHTML = `<defs><marker id="ah" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto"><path d="M0,0L8,4L0,8z" fill="#9aa5b1"/></marker></defs>` +
  box(6, 20, 96, 46, 'Fetch ×3', '#ff8a3d', 'gshare + RAS') + box(6, 92, 96, 46, 'Decode ×3', '#ff8a3d', 'RV32C expand') +
  box(130, 56, 100, 46, 'Rename ×3', '#f2c14e', '64 phys regs') + box(258, 6, 110, 46, 'Reorder buffer', '#b46cff', '32 entries') +
  box(258, 92, 110, 46, 'Issue queue', '#3d8bff', '16, oldest first') + box(258, 172, 110, 46, 'Load/store queue', '#2bb3a3', '16, loads pass stores') +
  box(400, 64, 72, 34, 'ALU 0', '#43d17f') + box(400, 104, 72, 34, 'ALU 1', '#43d17f') + box(400, 144, 72, 34, 'MUL/DIV', '#43d17f') + box(400, 184, 72, 34, 'Memory', '#2bb3a3') +
  box(488, 6, 66, 46, 'Commit ×3', '#b46cff', 'in order') +
  ar(54, 66, 54, 90) + ar(102, 115, 128, 85) + ar(230, 70, 256, 32) + ar(230, 80, 256, 112) + ar(230, 92, 256, 190) +
  ar(368, 108, 398, 81) + ar(368, 115, 398, 121) + ar(368, 122, 398, 160) + ar(368, 195, 398, 200) + ar(368, 29, 486, 29) +
  `<path d="M436,62 C436,40 470,44 486,40" fill="none" stroke="#9aa5b1" stroke-dasharray="3 3"/><text x="436" y="244" text-anchor="middle" fill="#9aa5b1" style="font:500 10px Inter,sans-serif">results wake waiting instructions next clock</text>`;
 $('oooKv').innerHTML = [['Official tests (Verilator)', `${o.isa.vl[0]}/${o.isa.vl[1]}`], ['Official tests (Icarus)', `${o.isa.iv[0]}/${o.isa.iv[1]}`],
  ['10-core system test', `${o.soc[0]}/${o.soc[1]}`], ['CoreMark validated', 'yes (2 builds)'], ['Mispredict recovery', 'fetch redirects at execute'],
  ['Logic on ASAP7', `${fmt(F.cores.o.area)} µm², ${Math.round(F.cores.o.ld)} ps`]]
  .map(r => `<dt>${r[0]}</dt><dd>${r[1]}</dd>`).join('');
 $('oooCmH').textContent = `CoreMark: ${o.cm_ima.toFixed(2)} per MHz, up ${Math.round(100 * (o.cm_ima / o.cm_inorder - 1))}% on the in-order core`;
 bars('oooCm', [['F3 Super, out of order', o.cm_ima, 'var(--x)', 0, o.cm_ima.toFixed(2)],
  ['F2 Super, in order, dual-issue', o.cm_inorder, 'color-mix(in srgb,var(--x) 45%,transparent)', 0, o.cm_inorder.toFixed(2)],
  ['F3 first version (2-wide)', 5.01, 'color-mix(in srgb,var(--x) 70%,transparent)', 0, '5.01'], ['Arm Cortex-M7', 5.01, 'var(--unc)', 0, '5.01'], ['SiFive U74', 4.9, 'var(--unc)', 0, '4.9']], 6);
 const P = o.prof, T = P.cycles;
 bars('oooProf', [['3 instructions dispatched', P.d3, 'var(--pass)', 0, Math.round(100 * P.d3 / T) + '%'], ['2 dispatched', P.d2, 'color-mix(in srgb,var(--pass) 60%,transparent)', 0, Math.round(100 * P.d2 / T) + '%'],
  ['1 dispatched', P.d1, 'var(--warn)', 0, Math.round(100 * P.d1 / T) + '%'],
  ['0: refilling after a mispredict', P.redirect, '#e5484d', 0, Math.round(100 * P.redirect / T) + '%'],
  ['0: fetch queue empty', P.qempty, 'var(--unc)', 0, Math.round(100 * P.qempty / T) + '%'],
  ['0: issue queue full', P.iq, 'var(--unc)', 0, Math.round(100 * P.iq / T) + '%']], T);
 $('oooNote').textContent = `Over ${fmt(T)} clocks it dispatches 3 instructions in ${Math.round(100 * P.d3 / T)}% of them and at least 2 in ${Math.round(100 * (P.d3 + P.d2) / T)}%. What is left is mostly refilling after mispredicted branches and a full issue queue. Flagship cores are 8 to 10 wide.`;
}
// ---------------- caches
{
 const C = F.cache;
 $('cLat').textContent = C.lat;
 $('cHead').textContent = `CoreMark still validates on every core with caches on; the 10-core system test passes ${C.soc[0]} / ${C.soc[1]}`;
 document.querySelector('#cTab tbody').innerHTML = C.rows.map(r => `<tr><td><b>${r.name}</b></td><td>${r.kb} KB + ${r.kb} KB</td><td>${fmt(r.ticks_nc)}</td><td>${fmt(r.ticks)}</td><td>${(100 * (r.ticks / r.ticks_nc - 1)).toFixed(2)}%</td><td>${fmt(r.imiss)} / ${fmt(r.dmiss)}</td></tr>`).join('');
}
// ---------------- RV64
{
 const R = F.rv64, iz = k => { const r = D.isa[k]; const v = Object.values(r); return `${v.filter(x => x === 'PASS').length}/${v.length}`; };
 $('r64Head').textContent = `Official 64-bit test suite (${R.ntests} programs) and system test`;
 $('r64Kv').innerHTML = [['Super, out of order (Verilator)', iz('v64_o')], ['Super, out of order (Icarus)', iz('iv64_o')], ['Super, out of order + caches', iz('c64_o')], ['Super, in order (Verilator)', iz('v64_x')], ['Performance (Verilator)', iz('v64_p')], ['Efficiency (Verilator)', iz('v64_e')],
  ['Efficiency (Icarus)', iz('iv64_e')], ['Efficiency with caches', iz('c64_e')], ['10-core system test, all 64-bit + caches', `${R.soc[0] - R.soc_full[0]}/${R.soc[1] - R.soc_full[1]}`], ['Same, with out-of-order Super cores', `${R.soc_full[0]}/${R.soc_full[1]}`]]
  .map(r => `<dt>${r[0]}</dt><dd style="color:var(--pass)">${r[1]}</dd>`).join('');
 document.querySelector('#r64Tab tbody').innerHTML = R.rows.map(r => `<tr><td><b>${r.name}</b></td><td>${fmt(r.t32)}</td><td>${r.t64n ? fmt(r.t64n) + ' (+' + Math.round(100 * (r.t64n / r.t32 - 1)) + '%)' : '—'}</td><td>${fmt(r.t64)} (+${Math.round(100 * (r.t64 / r.t32 - 1))}%)</td><td>${r.cm64.toFixed(2)}</td></tr>`).join('');
 $('r64Note').textContent = 'Widening the crossbar to 64 bits roughly halved the 64-bit penalty on the Super and Performance cores and cut it from 28% to 20% on the Efficiency core. What remains comes from 8-byte pointers and the small cores multiplying and dividing a few bits per clock, which takes twice as long at 64 bits. The out-of-order core is measured with 80 iterations (it is fast enough that 50 run under CoreMark\'s 10-second minimum); its 32-bit figure is the same 80-iteration build.';
}
// ---------------- X1
{
 const X = F.x1, iz = r => `${r[0]}/${r[1]}`;
 document.querySelector('#x1Cfg tbody').innerHTML = X.cfg.map(r => `<tr><td><b>${esc(r[0])}</b></td><td>${esc(r[1])}</td><td><b>${esc(r[2])}</b></td></tr>`).join('');
 $('x1VerH').textContent = 'Verification';
 $('x1Ver').innerHTML = [['Prime core, 64-bit suite (Verilator)', iz(X.isa.prime)], ['Prime core, 64-bit suite (Icarus)', iz(X.isa.prime_iv)],
  ['Performance core, 64-bit suite', iz(X.isa.perf)], ['Full X1 system test (10 cores, NPU, GPU, DMA)', iz(X.soc)],
  ['CoreMark/MHz, Prime / Perf', `${X.cm.prime.toFixed(2)} / ${X.cm.perf.toFixed(2)}`]]
  .map(r => `<dt>${r[0]}</dt><dd style="color:var(--pass)">${r[1]}</dd>`).join('');
 bars('x1Bars', [['F3 NPU', X.npu.f3, 'color-mix(in srgb,var(--npu) 45%,transparent)', 0, fmt(X.npu.f3) + ' clk'],
  ['X1 NPU', X.npu.x1, 'var(--npu)', 0, fmt(X.npu.x1) + ' clk']], X.npu.f3);
 $('x1Bars').insertAdjacentHTML('afterend', `<p class="note" style="margin-top:6px">A 64×64×64 INT8 matrix multiply. X1's NPU sustains ${(X.npu.macs / X.npu.x1).toFixed(0)} of its 256 peak MACs per clock, ${(X.npu.f3 / X.npu.x1).toFixed(1)}× faster than F3's.</p>`);
 // projection: same method as the F3 explorer (measured 7 nm routed core, measured Vt, TSMC node factors)
 const per7 = F.vt.L.flat.per * X.o64.ld / F.cores.e.ld;      // ps, low-Vt, 7 nm
 const perP = F.vt.L.flat.per * X.x64.ld / F.cores.e.ld;
 const rows = F.nodes.map(n => {
  const fo = 1e6 / per7 * n.s, fp = 1e6 / perP * n.s;          // MHz
  const area = (4 * X.o64.area + 6 * X.x64.area) / 0.55 / n.d;    // um^2 at 55 % utilisation
  return `<tr><td>${esc(n.name)}${n.measured ? ' (measured cells)' : ' (projected)'}</td><td>${(fo / 1000).toFixed(2)} GHz</td><td>${fmt(X.cm.prime * fo)}</td><td>${fmt(4 * X.cm.prime * fo + 6 * X.cm.perf * fp)}</td><td>${(area / 1e6).toFixed(3)} mm²</td></tr>`;
 });
 document.querySelector('#x1Proj tbody').innerHTML = rows.join('');
 $('x1Note').textContent = `Low-threshold cells. The 7 nm clock comes from X1's logic paths (Performance ${fmt(X.x64.ld)} ps, synthesized; Prime about ${fmt(X.o64.ld)} ps, estimated from the measured 32-to-64-bit growth because synthesizing it needs more memory than this workspace has), calibrated against F3's routed core; smaller nodes apply TSMC's published speed and density factors. The X1 cores are too large to route on this 7 GB workspace, so unlike F3's Efficiency core they have no layout yet. For scale: the XRING O3 runs 10 big cores past 4 GHz on 3 nm with 24 billion transistors. X1's whole CPU cluster is a fraction of one square millimetre, and its Prime core reaches only about a fifth of that clock at 3 nm. Closing that gap needs deeper pipelines and custom circuits, not just a smaller node.`;
}
// ---------------- scaling + folding explorer
{
 const NODES = F.nodes, VT = {R: 'Regular Vt', L: 'Low Vt', SL: 'Super-low Vt'};
 const FOLD = {flat: 'Flat (2D)', hb: 'Fold, 1.5 µm bonds', fine: 'Fold, fine-grain'};
 const MODE = {perf: 'Speed', eff: 'Battery'};
 let st = {node: 'n3', vt: 'L', fold: 'hb', mode: 'perf'};
 const grp = (el, opts, key) => {
  $(el).innerHTML = Object.entries(opts).map(([k, v]) => `<button data-k="${k}" style="border-color:var(--rule)">${esc(v)}</button>`).join('');
  for (const b of $(el).querySelectorAll('button')) b.addEventListener('click', () => { st[key] = b.dataset.k; upd(); });
 };
 grp('cNode', Object.fromEntries(NODES.map(n => [n.id, n.name])), 'node');
 grp('cVt', VT, 'vt'); grp('cFold', FOLD, 'fold'); grp('cMode', MODE, 'mode');
 const S = F.sta, per0 = k => S[k].per;
 function core(c) {
  const v = F.vt[st.vt], n = NODES.find(x => x.id === st.node);
  // measured 7 nm Efficiency-core period for this Vt, flat
  let per = v.flat.per, pw = v.flat.pw;                      // pw = [internal, switching, leakage, total] W at F.pnr.period
  let area = F.pnr.die[0] * F.pnr.die[1];                    // um^2, placed at 55 % utilisation
  if (st.fold === 'fine') {
   per *= per0('fold2_cell_legal') / per0('flat2d');
   const r = S.fold2_cell_legal.pw, f0 = S.flat2d.pw;
   pw = [pw[0] * r[0] / f0[0], pw[1] * r[1] / f0[1], pw[2], 0]; area *= 0.5;
  } else if (st.fold === 'hb') area /= F.huawei.density;
  const C = F.cores[c], E = F.cores.e;
  per *= C.ld / E.ld; const sc = C.area / E.area;
  let f = 1e6 / per;                                          // MHz
  const fRef = 1e6 / F.pnr.period;
  let P = ((pw[0] + pw[1]) * f / fRef + pw[2]) * sc * 1e3;   // mW at f
  if (st.mode === 'perf') f *= n.s; else P *= n.p;
  area = area * sc / n.d;
  return {f, P, area, cm: C.cm * f};
 }
 function upd() {
  for (const [el, k] of [['cNode', 'node'], ['cVt', 'vt'], ['cFold', 'fold'], ['cMode', 'mode']])
   for (const b of $(el).querySelectorAll('button')) b.setAttribute('aria-pressed', b.dataset.k === st[k]);
  const n = NODES.find(x => x.id === st.node);
  const rows = [['o', 'Super, out of order', 2], ['x', 'Super, in order (F2, for comparison)', 0], ['p', 'Performance', 4], ['e', 'Efficiency', 4]].map(([c, nm, cnt]) => ({c, nm, cnt, ...core(c)}));
  $('sHead').textContent = `${n.name} · ${VT[st.vt]} · ${FOLD[st.fold]}${n.measured && st.fold === 'flat' ? ' (measured)' : ' (projected)'}`;
  document.querySelector('#sTab tbody').innerHTML = rows.map(r => `<tr${r.cnt ? '' : ' style="color:var(--mute)"'}><td><b>${r.nm}</b>${r.cnt ? ' ×' + r.cnt : ''}</td><td>${(r.f / 1000).toFixed(2)} GHz</td><td>${fmt(r.cm)}</td><td>${fmt(r.area)} µm²</td><td>${r.P.toFixed(1)} mW</td></tr>`).join('') +
   `<tr><td><b>All 10 cores</b></td><td></td><td>${fmt(rows.reduce((a, r) => a + r.cm * r.cnt, 0))}</td><td>${(rows.reduce((a, r) => a + r.area * r.cnt, 0) / 1e6).toFixed(3)} mm²</td><td>${fmt(rows.reduce((a, r) => a + r.P * r.cnt, 0))} mW</td></tr>`;
  const fx = rows[0].f / 1000;
  $('sNote').innerHTML = (st.fold === 'hb' ? `With 1.5 µm bonds a core this small can't be folded internally (see the chart below), so the clock is unchanged. The density gain is Huawei's measured +${Math.round(100 * (F.huawei.density - 1))}% from stacking whole blocks. ` :
   st.fold === 'fine' ? `Fine-grain folding needs about ${F.fold.shrunk2d_sweep[0].pitch_needed_um} µm bond pitch, beyond today's hybrid bonding. Clock and power gains are measured with OpenSTA on our placed core. ` : '') +
   `For scale: the Apple A20 Pro peaks at 4.93 GHz. The Super core here reaches ${fx.toFixed(2)} GHz. The rest of the gap is design rather than process: flagship cores split each instruction into many more, shorter pipeline stages and use hand-tuned circuits.`;
 }
 upd();
 // tau bars: cell vs wire delay of the critical path
 const cellOnly = S.ideal_wires.per, taus = [['Flat (today)', 'flat2d'], ['2 tiers, fine-grain (measured layout)', 'fold2_cell_legal'], ['2 tiers, ideal', 'fold2_ideal'], ['3 tiers, ideal', 'fold3_ideal']];
 const mx = S.flat2d.per;
 $('tauBars').innerHTML = taus.map(([n, k]) => {
  const t = S[k].per, w = Math.max(0, t - cellOnly);
  return `<span>${n}</span><div class="track" style="display:flex;height:22px"><div style="width:${100 * cellOnly / mx}%;background:var(--x);border-radius:4px 0 0 4px"></div><div style="width:${100 * w / mx}%;background:var(--gpu);border-radius:0 4px 4px 0"></div></div><span class="v">${Math.round(t)} ps · wires ${Math.round(w)}</span>`;
 }).join('') + `<span></span><span class="note"><i style="display:inline-block;width:10px;height:10px;background:var(--x);border-radius:2px"></i> transistors ${Math.round(cellOnly)} ps &nbsp; <i style="display:inline-block;width:10px;height:10px;background:var(--gpu);border-radius:2px"></i> wires</span><span></span>`;
 // measured Vt options on the routed core
 const vtr = ['R', 'L', 'SL'].map(v => { const x = F.vt[v].flat; return [VT[v], 1e6 / x.per, x.pw[3] * 1e3, x.pw[2] * 1e6]; });
 $('tauBars').insertAdjacentHTML('afterend', `<h3 style="margin-top:18px">Transistor flavour, measured on the routed core</h3><div class="scroll"><table><thead><tr><th>Cells</th><th>Max clock</th><th>Power at 800 MHz</th><th>Leakage</th></tr></thead><tbody>${vtr.map(r => `<tr><td>${r[0]}</td><td>${fmt(r[1])} MHz</td><td>${r[2].toFixed(1)} mW</td><td>${r[3] < 100 ? r[3].toFixed(0) : fmt(r[3])} µW</td></tr>`).join('')}</tbody></table></div><p class="note" style="margin-top:6px">Same placement and wires, cells swapped for ASAP7's low- and super-low-threshold versions, timed with extracted parasitics. Faster transistors leak far more, which is why phones use them only on critical paths.</p>`);
 // bond budget chart
 const sw = F.fold.shrunk2d_sweep, ac = F.fold.accordion_sweep, cap = F.fold.bonds_per_mm2_available;
 const W = 520, H = 260, L = 48, R = 12, Tp = 12, B = 40;
 const lx = v => L + (Math.log10(v) - 4.5) / (7 - 4.5) * (W - L - R), ly = v => Tp + (1.35 - v) / (1.35 - 0.6) * (H - Tp - B);
 let g = '';
 for (const v of [1e5, 1e6, 1e7]) g += `<line x1="${lx(v)}" x2="${lx(v)}" y1="${Tp}" y2="${H - B}" stroke="var(--rule)"/><text x="${lx(v)}" y="${H - B + 16}" text-anchor="middle" fill="var(--mute)" style="font:11px Inter">${v >= 1e6 ? v / 1e6 + 'M' : v / 1e3 + 'k'}</text>`;
 for (const v of [0.7, 0.8, 0.9, 1.0, 1.1, 1.2, 1.3]) g += `<line x1="${L}" x2="${W - R}" y1="${ly(v)}" y2="${ly(v)}" stroke="var(--rule)"/><text x="${L - 6}" y="${ly(v) + 4}" text-anchor="end" fill="var(--mute)" style="font:11px Inter">${v.toFixed(1)}×</text>`;
 g += `<text x="${(L + W) / 2}" y="${H - 6}" text-anchor="middle" fill="var(--mute)" style="font:11px Inter">bonds needed per mm² (log)</text><text x="12" y="${(Tp + H - B) / 2}" transform="rotate(-90 12 ${(Tp + H - B) / 2})" text-anchor="middle" fill="var(--mute)" style="font:11px Inter">wire length vs flat</text>`;
 g += `<line x1="${lx(cap)}" x2="${lx(cap)}" y1="${Tp}" y2="${H - B}" stroke="#e5484d" stroke-width="2"/><text x="${lx(cap) + 4}" y="${Tp + 12}" fill="#e5484d" style="font:600 11px Inter">1.5 µm pitch limit</text>`;
 const pl = (pts, c, lab) => `<polyline fill="none" stroke="${c}" stroke-width="2" points="${pts.map(p => `${lx(p.bonds_per_mm2)},${ly(p.k)}`).join(' ')}"/>` + pts.map(p => `<circle cx="${lx(p.bonds_per_mm2)}" cy="${ly(p.k)}" r="4" fill="${c}"><title>${lab(p)}: ${fmt(p.bonds_per_mm2)} bonds/mm², wires ${p.k}×</title></circle>`).join('');
 g += pl(sw, 'var(--x)', p => `re-placed, ${p.bin_um} µm partitions`) + pl(ac, 'var(--npu)', p => `paper fold, ${p.stripe_um} µm stripes`);
 g += `<line x1="${L}" x2="${W - R}" y1="${ly(1)}" y2="${ly(1)}" stroke="var(--mute)" stroke-dasharray="4 3"/>`;
 $('bondSvg').innerHTML = g;
 const best = sw[0];
 $('bondNote').innerHTML = `<span style="color:var(--x)">●</span> re-placed for 3D (Shrunk-2D), <span style="color:var(--npu)">●</span> existing layout folded like paper. The best fold shortens wires to ${best.k.toFixed(2)}× but needs ${fmt(best.bonds_per_mm2)} bonds/mm², about ${(best.bonds_per_mm2 / cap).toFixed(1)}× what 1.5 µm bonding supplies. With 1.5 µm bonds you fold at block level (cores over caches, NPU over SRAM), which is how Huawei's ~5 million bonds can be enough for a whole phone chip.`;
}

// ---------------- FPU
{
 const P = F.fpu, iz = k => { const v = Object.values(D.isa[k]); return `${v.filter(x => x === 'PASS').length}/${v.length}`; };
 const ok = t => `<dd style="color:var(--pass)">${t}</dd>`;
 $('fpVer').innerHTML = [
  ['Official F + D suites, out-of-order core (Verilator / Icarus)', `${iz('fp_o')} · ${iz('fp_iv_o')}`],
  ['Official F + D suites, Super in-order (Verilator / Icarus)', `${iz('fp_x')} · ${iz('fp_iv_x')}`],
  ['Official F + D suites, Performance / Efficiency', `${iz('fp_p')} · ${iz('fp_e')}`],
  ['Official F + D suites, X1 Prime / X1 Performance (with caches)', `${iz('fp_x1p')} · ${iz('fp_x1perf')}`],
  ['Reference-model vectors, Verilator', `${fmt(P.vec_vl[0])}, ${P.vec_vl[1]} wrong`],
  ['Same vectors, Icarus', `${fmt(P.vec_iv[0])}, ${P.vec_iv[1]} wrong`],
  ['Reference model vs this PC\'s x86 FPU', `${fmt(P.x86[0])}, ${P.x86[1]} wrong`],
  ['Planted bugs caught by the vectors', `${P.mut.filter(m => m.vectors_caught > 0).length}/${P.mut.length}`],
  [`Random programs, ${P.diff[1]} cores must agree on every register and memory word`, `${fmt(P.diff[0])}, ${P.diff[2]} wrong`],
  ['Planted out-of-order FP bugs caught by the random programs', `${P.omut.filter(m => m.caught > 0).length}/${P.omut.filter(m => !m.equivalent).length}`],
  ['System test with FP, F3 / X1 (10 cores each)', `${P.soc_f3[0]}/${P.soc_f3[1]} · ${P.soc_x1[0]}/${P.soc_x1[1]}`],
  ['Benchmark: software floats and FPU give the same checksum', 'all 4 cores']]
  .map(r => `<dt>${esc(r[0])}</dt>${ok(r[1])}`).join('');
 $('fpVerNote').textContent = `The official suites turned out too thin: a planted rounding bug passed all 46 tests. So the FPU is also checked against an independent reference model: exact big-integer arithmetic with its own rounding code, fed random, special-value, tie and underflow-boundary operands in all five rounding modes. That model was first checked against this PC's x86 floating-point hardware in the four modes x86 has. The only difference is one the RISC-V spec requires: 0 × ∞ + quiet NaN raises the invalid flag. Every planted bug was caught.`;
 document.querySelector('#fpTab tbody').innerHTML = P.bench.map(r => `<tr><td><b>${esc(r.name)}</b></td><td>${fmt(r.soft)}</td><td>${fmt(r.hard)}</td><td><b>${(r.soft / r.hard).toFixed(1)}×</b></td><td>${(r.flops / r.hard).toFixed(2)}</td></tr>`).join('');
 const oo = P.bench[0], sx = P.bench[1];
 $('fpNote').textContent = `Six double-precision kernels (vector add, dot product, 24×24 matrix multiply, LU solve, square roots, a π integral), ${fmt(oo.flops)} FLOPs, built twice from the same C. Both builds print the same checksum, so the FPU and the compiler's software floats agree bit for bit. The out-of-order core now renames FP registers and issues FP work out of order with everything else, into a pipelined unit that starts one add, multiply or FMA per clock. That took it from ${fmt(P.ser_ooo)} clocks to ${fmt(oo.hard)}, ${(P.ser_ooo / oo.hard).toFixed(1)}× faster, and ${(sx.hard / oo.hard).toFixed(1)}× ahead of the in-order Super core. Divide and square root take 16 clocks. On all 10 cores the π job runs ${(P.pi.one / P.pi.all).toFixed(1)}× faster than on one. Honest limit: ${(oo.flops / oo.hard).toFixed(2)} FLOPs per clock. Flagship big cores do up to 16 double-precision FLOPs per clock with four 128-bit vector FMA pipes. Next: more FP lanes and the vector extension.`;
}

// ---------------- privilege modes
{
 const Q = F.priv, z = r => `${r[0]}/${r[1]}`, pz = r => `${r.pass_}/${r.n}`;
 $('prVer').innerHTML = [
  ['Official machine + supervisor suites, Super / Perf / Eff', `${pz(Q.priv.x)} · ${pz(Q.priv.p)} · ${pz(Q.priv.e)}`],
  ['Same, Icarus', pz(Q.priv.iv)],
  ['Official tests run under paging (user code, demand-paged by a small kernel), Super / Perf / Eff', [Q.vm.x, Q.vm.p, Q.vm.e].map(z).join(' · ')],
  ['Same, Icarus', z(Q.vm.iv)],
  ['Fusion privilege/PMP + virtual-memory tests, all cores and Icarus', [Q.own.x, Q.own.p, Q.own.e, Q.own.iv].map(z).join(' · ')],
  ['64-bit user-level suite, now really in user mode', [Q.intr.x, Q.intr.p, Q.intr.e, Q.intr.iv].map(z).join(' · ')],
  ['Out-of-order core: machine/supervisor, paging, Fusion tests (Verilator)', [Q.ooo.o.priv, Q.ooo.o.vm, Q.ooo.o.own].map(z).join(' · ')],
  ['Out-of-order core, same in Icarus', [Q.ooo.iv.priv, Q.ooo.iv.vm, Q.ooo.iv.own].map(z).join(' · ')],
  ['X1 Prime / X1 Performance with caches: paging tests', `${z(Q.ooo.x1p.vm)} · ${z(Q.ooo.x1e.vm)}`],
  ['Random programs under paging with real and speculative faults, cores agree', Q.diffvm.map(l => l.match(/(\d+) random programs x (\d+) cores, (\d+) mismatches/)).map(m => `${m[1]}×${m[2]}, ${m[3]} wrong`).join(' · ')],
  ['10-core system test with the new modes, F3 / X1', `${z(Q.soc)} · ${z(Q.soc_x1)}`]]
  .map(r => { const bad = String(r[1]).split(' · ').some(v => v.includes('wrong') ? !/, 0 wrong$/.test(v) : (q => q[0] !== q[1])(v.split('/')));
   return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${r[1]}</dd>`; }).join('');
 $('prNote').textContent = `Fusion's own tests check what the official ones barely touch. That covers precise faults on fetch, load and store, faulting and TLB-missing loads in the second issue lane, MPRV, locked regions and trap delegation. It also covers an instruction split across two pages that sit apart in physical memory, a fault on only its second half, user versus supervisor pages, SUM, MXR, accessed and dirty bits, non-canonical addresses, 2 MB and 1 GB pages, and code running at the kernel's 0xFFFFFFFF80000000. On the out-of-order core, random programs run user code under paging with faults on both real and mispredicted paths, and every core must agree on every register and memory word. Every planted bug that could produce a wrong result was caught. One that only shows up when page tables change was caught by the official demand-paging tests. One more turned out harmless: it only made things slower. Builds without these features run exactly as before (CoreMark clock counts unchanged).`;
 document.querySelector('#prRoad tbody').innerHTML = [
  ['1', 'Privilege modes, PMP, 64-bit PC (in-order cores)', 'Done'],
  ['2', 'Virtual memory: Sv39 page tables, TLBs, page faults (in-order cores)', 'Done'],
  ['3', 'The same on the out-of-order cores (precise faults at commit)', 'Done'],
  ['4', 'Boot firmware (SBI), device tree, Linux kernel + first program', 'Done'],
  ['5', 'Interrupt controller + UART, several cores (SMP), a real shell', 'Next']]
  .map(r => `<tr><td>${r[0]}</td><td>${esc(r[1])}</td><td><b style="color:${r[2] === 'Done' ? 'var(--pass)' : 'var(--mute)'}">${r[2]}</b></td></tr>`).join('');

 const X = F.linux, a = X.inorder, o = X.ooo, ms = c => (c / 1e6).toFixed(1) + ' ms';
 $('lxVer').innerHTML = [
  ['Kernel', `Linux ${esc(a.kver)}, riscv64, Sv39`],
  ['Boot to power-off, in-order Super core', `${fmt(a.cycles)} clocks (${ms(a.cycles)} at 1 GHz)`],
  ['Same, out-of-order core', `${fmt(o.cycles)} clocks (${ms(o.cycles)})`],
  ['User-space checks (math + FPU, timer, fork), in-order / out-of-order', `${a.passes + a.ok}/${a.passes + a.fails + 1} · ${o.passes + o.ok}/${o.passes + o.fails + 1}`],
  ['Clean power-off through the firmware', `${a.code === 0 ? 'yes' : 'no'} · ${o.code === 0 ? 'yes' : 'no'}`]]
  .map(r => `<dt>${esc(r[0])}</dt><dd style="color:var(--pass)">${r[1]}</dd>`).join('');
 $('lxNote').textContent = `Everything here was written for Fusion: a small boot firmware in machine mode (fsbi, 2.5 KB) that sets memory protection and hands traps and the timer to the kernel, a device tree describing the chip, and a 1.8 MB Linux kernel with a tiny first program built in. The program prints the kernel version, reads /proc, checks integer and floating-point math, measures three 5 ms sleeps (${fmt(a.sleep_us)} µs), forks a child process and collects its exit code, then powers the chip off. The same image boots unchanged on both core types. Of the ${ms(a.cycles)}, 15 ms is those sleeps. Honest scope: this is a single core in simulation with on-chip RAM and no caches modelled, the console goes through the firmware (no UART yet), and there is no shell yet. That comes with the interrupt controller, a UART and SMP.`;
 $('lxLog').textContent = a.log;
}

// ---------------- F4: TAGE branch predictor
{
 const G = D.f4, cmm = r => 80e6 / r;
 const r0 = G.cm[0], gain = r => Math.round(100 * (r.old / r.new - 1));
 $('f4CmH').textContent = `CoreMark per MHz: ${cmm(r0.old).toFixed(2)} → ${cmm(r0.new).toFixed(2)} (+${gain(r0)}%)`;
 const rows = [];
 G.cm.forEach(r => { rows.push([r.name + ' · F3', cmm(r.old), 'color-mix(in srgb,var(--x) 40%,transparent)', 0, cmm(r.old).toFixed(2)]);
                     rows.push([r.name + ' · TAGE', cmm(r.new), 'var(--x)', 0, cmm(r.new).toFixed(2) + ` (+${gain(r)}%)`]); });
 bars('f4Cm', rows, 7);
 const r3 = G.cm[3], mpki = (m, r) => (1000 * m / r.instret).toFixed(1);
 $('f4CmNote').textContent = `Wrong guesses on 64-bit CoreMark fell from ${fmt(r3.old_mis)} to ${fmt(r3.new_mis)}, ${(r3.old_mis / r3.new_mis).toFixed(0)}× fewer: ${mpki(r3.old_mis, r3)} → ${mpki(r3.new_mis, r3)} per 1,000 instructions. Linux now boots in ${fmt(G.linux.cycles)} clocks (was ${fmt(G.linux.old)}), and the FP benchmark runs in ${fmt(G.fpb.hard)} clocks (was ${fmt(G.fpb.old)}). The speed-up is smaller than the drop in wrong guesses because each one only cost about 5 clocks: the core is now held back by its width (3 instructions per clock, 2 ALUs, 1 memory port), which is step 2.`;
 const S = G.study, c = S.cm, l = S.lx, pc = v => v.toFixed(2) + '%';
 document.querySelector('#f4Study tbody').innerHTML = [
  ['F3 core as built (gshare, 4K counters)', '1 KB', pc(c.hw[1]), pc(l.hw[1])],
  ['gshare, 16K counters', '4 KB', pc(c.gshare14[1]), pc(l.gshare14[1])],
  ['gshare, 64K counters', '16 KB', pc(c.gshare16[1]), pc(l.gshare16[1])],
  ['TAGE, 3 tables, history up to 32', c.tage3x1024h32[0].toFixed(1) + ' KB', pc(c.tage3x1024h32[1]), pc(l.tage3x1024h32[1])],
  ['TAGE, 4 tables, history up to 80', c.tage4x1024h80[0].toFixed(1) + ' KB', pc(c.tage4x1024h80[1]), pc(l.tage4x1024h80[1])],
  ['<b>TAGE, 6 tables, history up to 160 (chosen)</b>', c.tage6x1024h160[0].toFixed(1) + ' KB', '<b>' + pc(c.tage6x1024h160[1]) + '</b>', '<b>' + pc(l.tage6x1024h160[1]) + '</b>'],
  ['TAGE, 7 tables, history up to 256', c.tage7x2048h256[0].toFixed(1) + ' KB', pc(c.tage7x2048h256[1]), pc(l.tage7x2048h256[1])],
  ['Chosen, learning 32 branches late (like the core)', '', pc(c.lag32), pc(l.lag32)]]
  .map(r => `<tr><td>${r[0]}</td><td>${r[1]}</td><td>${r[2]}</td><td>${r[3]}</td></tr>`).join('');
 $('f4StudyNote').textContent = `Share of conditional branches guessed wrong (${fmt(c.n_br)} branches in CoreMark, ${fmt(l.n_br)} in the Linux boot, recorded on the F3 core). The 6-table design is close to the 34 KB one at 14 KB. Indirect jumps: F3 missed ${fmt(c.hw_jump)} (CoreMark) and ${fmt(l.hw_jump)} (Linux); the target cache leaves ${fmt(c.itc)} and ${fmt(l.itc)}. In the real core, TAGE + target cache miss ${fmt(r3.new_mis)} of CoreMark's ${fmt(r3.br)} branches and jumps, matching the trace model.`;
 const V = G.ver, z = r => `${r[0]}/${r[1]}`, set = ks => ks.map(k => z(V[k])).join(' · ');
 const rowsV = [
  ['Official suite: 32-bit, 32-bit + caches, 64-bit, 64-bit + caches, X1 Prime', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p'])],
  ['Floating point: F3 Super, Linux-capable F3 Super, X1 Prime', set(['fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege + paging builds (F3 Super): user-mode suite, M/S, own tests, paging', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64'])],
  ['Same on X1 Prime (+ caches)', set(['int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Icarus: 32-bit suite; 64-bit user, FP, M/S, own, paging', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests: 10-core 32-bit, F3 (64-bit, FP, paging), X1', [G.soc.soc32, G.soc.socf3, G.soc.socx1].map(z).join(' · ')],
  ['Random programs, in-order vs new out-of-order cores agree', G.diff.map(t => t.match(/(\d+) random programs x (\d+) cores, (\d+) mismatches/)).map(m => `${m[1]}×${m[2]}, ${m[3]} wrong`).join(' · ')],
  ['CoreMark self-check (5 builds), FP benchmark checksum', `${G.cm.length}/${G.cm.length} · ${G.fpb.ok ? 'same' : 'DIFFERENT'}`],
  ['Linux boots, user checks, clean power-off', `${G.linux.passes + G.linux.ok}/${G.linux.passes + G.linux.fails + 1} · ${G.linux.code === 0 ? 'yes' : 'no'}`]];
 $('f4Ver').innerHTML = rowsV.map(r => { const bad = String(r[1]).split(' · ').some(v => v.includes('wrong') ? !/, 0 wrong$/.test(v) : v.includes('/') ? (q => q[0] !== q[1])(v.split('/')) : v === 'DIFFERENT' || v === 'no');
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${r[1]}</dd>`; }).join('');
 $('f4VerNote').textContent = `Every out-of-order configuration was rebuilt with the new predictor and run through the full set again, in both simulators where the run time allows. The F3 results above stay as the record of the F3 design (rebuild with -DFX_GSHARE).`;
 const MN = {no_training: 'Tables never learn', no_recovery: 'History not repaired after a wrong guess', no_itc: 'No indirect-target cache',
  slot_hist: 'Same history for all 3 fetch slots', no_usealt: 'Always trust the longest match', no_alloc: 'Never allocate new entries'};
 document.querySelector('#f4Mut tbody').innerHTML = [['None (the real design)', r3.new_mis, r3.new, true]].concat(G.mut.map(m => [MN[m.name] || m.name, m.mis, m.ticks, m.valid]))
  .map(r => `<tr><td>${r[0]}</td><td>${fmt(r[1])}</td><td>${fmt(r[2])}</td><td style="color:${r[3] ? 'var(--pass)' : '#e5484d'}">${r[3] ? 'yes' : 'NO'}</td></tr>`).join('');
 $('f4MutNote').textContent = `64-bit CoreMark. A predictor can only cost speed: whatever it guesses, the core checks every branch and repairs the path. So every fault still gives correct results, and each one shows up as extra wrong guesses and lost clocks. That shows each part of the design is doing real work.`;
 document.querySelector('#f4Part tbody').innerHTML = [
  ['CPU + GPU + NPU', 'Integrated SoC', 'Already the heart of F3 / X1', 'Yes (done)'],
  ['ISP (camera)', 'Integrated SoC', 'New block: demosaic, white balance, colour, denoise, tone mapping; camera input', 'Logic yes; sensor PHY no'],
  ['Memory controller', 'Integrated SoC', 'LPDDR-class controller: scheduling, refresh, priority for camera and display', 'Logic yes; DRAM PHY no'],
  ['5G/6G modem', 'Integrated if competitive', 'Until then: a fast link and mailbox to an external modem', 'Link yes; a competitive modem no'],
  ['Wi-Fi + Bluetooth', 'Separate connectivity chip', 'PCIe-class link, UART/audio link', 'Interfaces yes'],
  ['GNSS', 'Integrated or dedicated', 'On-chip baseband with external RF, or a receiver on UART/I2C', 'Baseband later; RF no'],
  ['Satellite modem, NFC', 'Separate', 'UART / I2C / SPI, interrupt and wake lines', 'Interfaces yes'],
  ['RF front-end, antennas', 'Separate', 'Driven by the modem, board design', 'No']]
  .map(r => `<tr><td>${r[0]}</td><td>${r[1]}</td><td>${esc(r[2])}</td><td>${r[3]}</td></tr>`).join('');
}

// ---------------- F4 step 2: wider back end
{
 const G = D.f4b, cmm = r => 80e6 / r, g = (a, b) => Math.round(100 * (a / b - 1));
 const r0 = G.cm[0];
 $('g2H').textContent = `CoreMark per MHz: ${cmm(r0.f3).toFixed(2)} (F3) → ${cmm(r0.old).toFixed(2)} (step 1) → ${cmm(r0.new).toFixed(2)}`;
 const rows = [];
 [0, 3, 4].forEach(i => { const r = G.cm[i];
  rows.push([r.name + ' · F3', cmm(r.f3), 'color-mix(in srgb,var(--x) 30%,transparent)', 0, cmm(r.f3).toFixed(2)]);
  rows.push([r.name + ' · step 1', cmm(r.old), 'color-mix(in srgb,var(--x) 60%,transparent)', 0, cmm(r.old).toFixed(2)]);
  rows.push([r.name + ' · step 2', cmm(r.new), 'var(--x)', 0, cmm(r.new).toFixed(2) + ` (+${g(r.f3, r.new)}% on F3)`]); });
 bars('g2Cm', rows, 7);
 const r3 = G.cm[3];
 $('g2Note').textContent = `Step 2 adds ${g(r0.old, r0.new)}% on 32-bit CoreMark and ${g(r3.old, r3.new)}% on 64-bit, ${g(G.fpb.old, G.fpb.hard)}% on the FP benchmark (${fmt(G.fpb.hard)} clocks) and ${(100 * (1 - G.linux.cycles / G.linux.old)).toFixed(1)}% on the Linux boot (${fmt(G.linux.cycles)} clocks). That is less than the extra hardware suggests, and the profile on the right shows why.`;
 document.querySelector('#g2Tab tbody').innerHTML = [['Integer ALU pipes', '2', '3'], ['Reorder buffer', '32', '64'], ['Physical registers', '64', '128'],
  ['Issue queue', '16', '32'], ['Load/store queue', '16', '32'], ['Store buffer (after commit)', 'none: stores write at commit', '8 entries'],
  ['Address generation', 'lowest queue slot first', 'oldest first'], ['Fetch / rename / retire per clock', '3', '3 (unchanged: step 3)']]
  .map(r => `<tr><td>${r[0]}</td><td>${r[1]}</td><td>${r[2]}</td></tr>`).join('');
 const P = G.prof, T = P['STAT.cycles'], d3 = P['PROF3.disp3'], d2 = P['PROF.disp2'], d1 = P['PROF.disp1'], d0 = P['PROF.disp0'];
 bars('g2Prof', [['3 instructions renamed', d3, 'var(--pass)', 0, Math.round(100 * d3 / T) + '%'], ['2 renamed', d2, 'color-mix(in srgb,var(--pass) 60%,transparent)', 0, Math.round(100 * d2 / T) + '%'],
  ['1 renamed', d1, 'var(--warn)', 0, Math.round(100 * d1 / T) + '%'], ['0 renamed', d0, '#e5484d', 0, Math.round(100 * d0 / T) + '%'],
  ['More than 3 ALU instructions ready', P['PROF4.alu_ready_beyond_pipes'], 'var(--unc)', 0, Math.round(100 * P['PROF4.alu_ready_beyond_pipes'] / T) + '%'],
  ['Memory port busy', P['PROF6.port_busy'], 'var(--unc)', 0, Math.round(100 * P['PROF6.port_busy'] / T) + '%']], T);
 $('g2ProfNote').textContent = `The core now averages ${(P['STAT.instret'] / T).toFixed(2)} instructions per clock out of a possible 3, and the memory port is idle more than half the time, so the limit is no longer one unit: it is the 3-wide front end and retirement, and CoreMark's chains of dependent instructions. Experiments that did not help and were dropped: a second address generator (+0.0%). The next step widens fetch, rename and retirement to 4 and adds a fourth ALU.`;
 const V = G.ver, z = r => `${r[0]}/${r[1]}`, set = ks => ks.map(k => z(V[k])).join(' · ');
 const rowsV = [
  ['Official suite: 32-bit, 32-bit + caches, 64-bit, 64-bit + caches, X1 Prime', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p'])],
  ['Floating point: F3 Super, Linux-capable F3 Super, X1 Prime', set(['fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege + paging builds (F3 Super): user-mode suite, M/S, own tests, paging', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64'])],
  ['Same on X1 Prime (+ caches)', set(['int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Icarus: 32-bit suite; 64-bit user, FP, M/S, own, paging', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests: 10-core 32-bit, F3 (64-bit, FP, paging), X1', [G.soc.soc32, G.soc.socf3, G.soc.socx1].map(z).join(' · ')],
  ['Random programs, in-order vs new out-of-order cores agree', G.diff.map(t => t.match(/(\d+) random programs x (\d+) cores, (\d+) mismatches/)).map(m => `${m[1]}×${m[2]}, ${m[3]} wrong`).join(' · ')],
  ['CoreMark self-check (5 builds), FP benchmark checksum', `${G.cm.length}/${G.cm.length} · ${G.fpb.ok ? 'same' : 'DIFFERENT'}`],
  ['Linux boots, user checks, clean power-off', `${G.linux.passes + G.linux.ok}/${G.linux.passes + G.linux.fails + 1} · ${G.linux.code === 0 ? 'yes' : 'no'}`],
  ['Planted faults caught', `${G.mut.filter(m => m.caught).length}/${G.mut.length}`]];
 $('g2Ver').insertAdjacentHTML('afterend', `<p class="note" style="margin-top:8px">One Icarus paging test (misaligned data) first hit the 5-minute wall-clock limit while three simulations shared two CPUs; run alone it passes in 148 s.</p>`);
 $('g2Ver').innerHTML = rowsV.map(r => { const bad = String(r[1]).split(' · ').some(v => v.includes('wrong') ? !/, 0 wrong$/.test(v) : v.includes('/') ? (q => q[0] !== q[1])(v.split('/')) : v === 'DIFFERENT' || v === 'no');
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${r[1]}</dd>`; }).join('');
 const MN = {no_sb_hit: 'Early loads ignore the store buffer', head_no_sb: 'Loads at the queue head ignore the store buffer', ser_no_drain: 'Atomics and fences do not wait for the buffer',
  sb_order: 'Buffer writes newest first', no_bypass_p2: 'Third ALU result not forwarded', pipe2_no_wb: 'Third ALU result never written', free_init: 'A mapped register starts out free at reset', flush_free: 'A mapped register is marked free after every flush'};
 document.querySelector('#g2Mut tbody').innerHTML = G.mut.map(m => `<tr><td>${MN[m.name] || m.name}</td><td>${esc(m.isa.replace(/^m_\S+: /, ''))}</td><td>${m.cm ? 'valid' : '<b style="color:#e5484d">wrong</b>'}</td><td>${m.soc.startsWith('SOC') ? esc(m.soc.replace('SOC TESTS: ', '')) : '<b style="color:#e5484d">hung</b>'}</td><td style="color:${m.caught ? 'var(--pass)' : '#e5484d'}">${m.caught ? 'yes' : 'NO'}</td></tr>`).join('');
}

// ---------------- F4 step 3: 4-wide
{
 const G = D.f4c, cmm = r => 80e6 / r, g = (a, b) => Math.round(100 * (a / b - 1));
 const r0 = G.cm[0], r3 = G.cm[3];
 $('g3H').textContent = `CoreMark per MHz: ${cmm(r0.f3).toFixed(2)} (F3) → ${cmm(r0.old).toFixed(2)} (step 2) → ${cmm(r0.new).toFixed(2)}`;
 const rows = [];
 [0, 3, 4].forEach(i => { const r = G.cm[i];
  rows.push([r.name + ' · F3', cmm(r.f3), 'color-mix(in srgb,var(--x) 30%,transparent)', 0, cmm(r.f3).toFixed(2)]);
  rows.push([r.name + ' · step 2', cmm(r.old), 'color-mix(in srgb,var(--x) 60%,transparent)', 0, cmm(r.old).toFixed(2)]);
  rows.push([r.name + ' · step 3', cmm(r.new), 'var(--x)', 0, cmm(r.new).toFixed(2) + ` (+${g(r.f3, r.new)}% on F3)`]); });
 bars('g3Cm', rows, 7.5);
 $('g3Note').textContent = `Step 3 adds ${g(r0.old, r0.new)}% on 32-bit CoreMark and ${g(r3.old, r3.new)}% on 64-bit. The FP benchmark runs in ${fmt(G.fpb.hard)} clocks (step 2: ${fmt(G.fpb.old)}) and Linux boots in ${fmt(G.linux.cycles)} (step 2: ${fmt(G.linux.old)}). Over all three F4 steps the 64-bit Super core is ${g(r3.f3, r3.new)}% faster than F3 at the same clock.`;
 document.querySelector('#g3Tab tbody').innerHTML = [['Fetch / rename / retire per clock', '3', '4'], ['Fetch window', '3 words', '5 words'], ['Integer ALU pipes', '3', '4'],
  ['Branch predictions per clock', '3', '4'], ['Fetch queue', '8', '16'], ['Predictor training queue', '4', '16'],
  ['Stores retire in', 'first slot only', 'any slot (non-FP)'], ['Store ready to retire', 'at the memory-queue head', 'as soon as address + data are known']]
  .map(r => `<tr><td>${r[0]}</td><td>${r[1]}</td><td>${r[2]}</td></tr>`).join('');
 const P = G.prof, T = P['STAT.cycles'], ipc = P['STAT.instret'] / T;
 bars('g3Prof', [['Retire stopped: next instruction not finished', P['PROF7.commit_stop_notdone'], 'var(--warn)', 0, Math.round(100 * P['PROF7.commit_stop_notdone'] / T) + '%'],
  ['Retire stopped: a store not first in line', P['PROF7.commit_stop_store'], 'var(--unc)', 0, Math.round(100 * P['PROF7.commit_stop_store'] / T) + '%'],
  ['Nothing retired', P['PROF3.commit0'], '#e5484d', 0, Math.round(100 * P['PROF3.commit0'] / T) + '%'],
  ['More than 4 ALU instructions ready', P['PROF4.alu_ready_beyond_pipes'], 'var(--unc)', 0, Math.round(100 * P['PROF4.alu_ready_beyond_pipes'] / T) + '%'],
  ['Memory port busy', P['PROF6.port_busy'], 'var(--unc)', 0, Math.round(100 * P['PROF6.port_busy'] / T) + '%']], T);
 $('g3ProfNote').textContent = `The core now averages ${ipc.toFixed(2)} instructions per clock (step 2: 2.04). What holds it back most is waiting for results: the oldest instruction is often still waiting on a chain of dependent work. Tried and dropped: doubling the window again to 128 instructions and 256 registers (+0.2%).`;
 const V = G.ver, z = r => `${r[0]}/${r[1]}`, set = ks => ks.map(k => z(V[k])).join(' · ');
 const rowsV = [
  ['Official suite: 32-bit, 32-bit + caches, 64-bit, 64-bit + caches, X1 Prime', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p'])],
  ['Floating point: F3 Super, Linux-capable F3 Super, X1 Prime', set(['fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege + paging builds (F3 Super): user-mode suite, M/S, own tests, paging', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64'])],
  ['Same on X1 Prime (+ caches)', set(['int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Icarus: 32-bit suite; 64-bit user, FP, M/S, own, paging', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests: 10-core 32-bit, F3 (64-bit, FP, paging), X1', [G.soc.soc32, G.soc.socf3, G.soc.socx1].map(z).join(' · ')],
  ['Random programs, in-order vs new out-of-order cores agree', G.diff.map(t => t.match(/(\d+) random programs x (\d+) cores, (\d+) mismatches/)).map(m => `${m[1]}×${m[2]}, ${m[3]} wrong`).join(' · ')],
  ['CoreMark self-check (5 builds), FP benchmark checksum', `${G.cm.length}/${G.cm.length} · ${G.fpb.ok ? 'same' : 'DIFFERENT'}`],
  ['Linux boots, user checks, clean power-off', `${G.linux.passes + G.linux.ok}/${G.linux.passes + G.linux.fails + 1} · ${G.linux.code === 0 ? 'yes' : 'no'}`],
  ['Planted faults caught (equivalent ones excluded)', `${G.mut.filter(m => m.caught && !m.equiv).length}/${G.mut.filter(m => !m.equiv).length}`]];
 $('g3Ver').innerHTML = rowsV.map(r => { const bad = String(r[1]).split(' · ').some(v => v.includes('wrong') ? !/, 0 wrong$/.test(v) : v.includes('/') ? (q => q[0] !== q[1])(v.split('/')) : v === 'DIFFERENT' || v === 'no');
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${r[1]}</dd>`; }).join('');
 $('g3VerNote').textContent = `Every new feature is a parameter; -DFX_W3 -DFX_ALU3 rebuilds step 2 clock-for-clock (12,261,966 CoreMark ticks), and the in-order cores are unchanged by the wider fetch port. Two Icarus paging tests (LR/SC, FP recoding) first hit the 5-minute wall-clock limit while other simulations shared the CPUs; run alone they pass (176 s and 100 s).`;
 const MN = {laneD_bypass: 'Fourth lane misses a value renamed one slot earlier', slot3_pc: 'Fourth fetch slot gets the wrong address', cmD_notdone: 'Fourth slot retires before it finishes',
  fp_store_late: 'FP store retires beside its producer (the real bug)', st_done_nodata: 'Store marked ready before its data', no_bypass_p3: 'Fourth ALU result not forwarded', free4_dup: 'Two lanes given the same free register', sb_nodata: 'Store enters the buffer without checking its data', store_nodata2: 'Both data checks removed'};
 const cell = (v, okTxt) => v ? okTxt : '<b style="color:#e5484d">wrong</b>';
 document.querySelector('#g3Mut tbody').innerHTML = G.mut.map(m => `<tr><td>${MN[m.name] || m.name}</td><td>${esc(m.isa.replace(/^m_\S+: /, ''))}</td><td>${cell(m.cm, 'valid')}</td><td>${cell(m.fpb, 'same')}</td><td>${m.soc.startsWith('SOC') ? esc(m.soc.replace('SOC TESTS: ', '')) : '<b style="color:#e5484d">hung</b>'}</td><td style="color:${m.caught ? 'var(--pass)' : m.equiv ? 'var(--mute)' : '#e5484d'}">${m.caught ? 'yes' : m.equiv ? 'equivalent' : 'NO'}</td></tr>`).join('');
}

// ---------------- F4 step 4: vector unit
{
 const G = D.f4d, V = G.vb.so64, X = G.vb.x1ps;
 const NM = {memcpy_8KB: 'Copy 8 KB', add_int32_2048: 'Add two int32 arrays (2,048)', dot_int32_2048: 'Dot product, int32 (2,048)',
  threshold_u8_8KB: 'Threshold an 8 KB greyscale image', matmul_int32_32: 'Matrix multiply, int32 32×32'};
 $('g4H').textContent = `Vector vs scalar on the same core: ${(V.s / V.v).toFixed(1)}× faster over the whole set`;
 bars('g4Bars', V.k.map(k => [NM[k.name] || k.name, k.s / k.v, k.s > k.v ? 'var(--x)' : 'var(--warn)', 1, (k.s / k.v).toFixed(2) + '× ' + (k.ok ? '' : '(WRONG)')]), 5);
 const mc = V.k.find(k => k.name === 'memcpy_8KB');
 $('g4Note').textContent = `Speed-up = scalar clocks ÷ vector clocks on an F3 Super core (bar line = 1×); every vector result matches the scalar one. Compute-heavy kernels gain 3 to 5×. Plain copying does not gain (${mc.s} vs ${mc.v} clocks): the vector unit still moves data through the core's 8-byte memory port, one 8-byte unit per clock, which is what the scalar loop already does. A wider memory path for the vector unit is the obvious next step. X1 Prime (with caches): ${(X.s / X.v).toFixed(1)}× over the set.`;
 document.querySelector('#g4Tab tbody').innerHTML = [
  ['Configuration', 'vsetvli, vsetivli, vsetvl; SEW 8/16/32/64, LMUL 1/2/4/8; vl, vtype, vlenb, vstart, vxrm, vxsat, vcsr'],
  ['Memory', 'unit-stride loads and stores, 8/16/32/64-bit elements, masked or not, exact page faults with restart'],
  ['Integer', 'add, sub, reverse sub, and/or/xor, shifts, min/max (signed, unsigned), merge, move'],
  ['Compare', 'eq, ne, lt, le, gt (signed and unsigned) into mask registers'],
  ['Multiply', 'mul, mulh, mulhu, mulhsu, multiply-add (vmacc, vnmsac, vmadd, vnmsub)'],
  ['Reductions', 'sum, and, or, xor, min, max (signed and unsigned)'],
  ['Masks and moves', 'vmv.x.s, vmv.s.x, vid, vcpop, vfirst, all 8 mask logic ops']]
  .map(r => `<tr><td>${r[0]}</td><td>${esc(r[1])}</td></tr>`).join('');
 $('g4Not').textContent = 'Not yet: strided and indexed memory, segment loads, widening and narrowing ops, slides and gathers, fixed-point, floating-point vectors, fractional LMUL. Those raise an illegal-instruction exception for now, so misa does not claim the full V extension yet.';
 const W = G.ver, z = r => `${r[0]}/${r[1]}`, set = ks => { const p = ks.reduce((a, k) => a + W[k][0], 0), t = ks.reduce((a, k) => a + W[k][1], 0); return `${fmt(p)}/${fmt(t)}`; };
 const rows = [
  ['Random vector programs vs QEMU, 2 cores', `${G.vdiff[0]}×${G.vdiff[1]}, ${G.vdiff[2]} wrong`],
  ['Directed vector test (14 checks)', G.vec_trap ? 'pass' : 'FAIL'],
  ['Vector benchmark self-check, 2 cores', `${V.ok ? 'pass' : 'FAIL'} · ${X.ok ? 'pass' : 'FAIL'}`],
  ['Official suites, all out-of-order builds', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p', 'fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege, paging and own tests, 2 cores', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64', 'int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Second simulator (Icarus)', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests (3 chips)', [G.soc.soc32, G.soc.socf3, G.soc.socx1].map(z).join(' · ')],
  ['Scalar CoreMark unchanged (3 builds)', G.cm.map(c => c.same ? 'same' : 'CHANGED').join(' · ')],
  ['Linux boots and powers off', `${G.linux.passes + G.linux.ok}/${G.linux.passes + G.linux.fails + 1} · ${G.linux.code === 0 ? 'yes' : 'no'}`],
  ['Planted faults caught', `${G.mut.filter(m => m.caught).length}/${G.mut.length}`]];
 $('g4Ver').innerHTML = rows.map(r => { const v = String(r[1]); const bad = /FAIL|CHANGED|no$/.test(v) || (/wrong/.test(v) && !/, 0 wrong/.test(v)) || v.split(' · ').some(x => /^\d+\/\d+$/.test(x) && (q => q[0] !== q[1])(x.split('/')));
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${v}</dd>`; }).join('');
 $('g4VerNote').textContent = `The reference for the random programs is QEMU, an independent implementation of the RISC-V vector spec. The comparison also turned up a bug in QEMU 8.2: it writes the result of a reduction when the vector length is 0, which the spec forbids (fixed in QEMU in 2025). Fusion follows the spec; reductions with length 0 are covered by Fusion's own directed test instead.`;
 const MN = {merge_pol: 'vmerge picks the wrong side', mask_ignored: 'Mask ignored', tail_written: 'Elements past vl written', vl_no_min: 'vl not limited to VLMAX',
  store_mask: 'Masked-off bytes stored', fault_vstart: 'vstart not set on a page fault', red_vl0: 'Reduction writes with vl = 0', mulh_unsigned: 'vmulh treated as unsigned',
  no_sb_drain: 'Vector op does not wait for the store buffer', no_barrier: 'Vector store does not hold back younger loads', vs_ignored: 'mstatus.VS = Off ignored'};
 const c = v => v === 'PASS' || v === '0 mismatches' || v === true ? 'ok' : '<b style="color:#e5484d">' + (v === false ? 'wrong' : esc(String(v).replace('FAIL RESULT FAIL test=', 'fails check ').replace('FAIL RESULT TIMEOUT after 200000 cycles', 'hangs'))) + '</b>';
 document.querySelector('#g4Mut tbody').innerHTML = G.mut.map(m => `<tr><td>${MN[m.name] || m.name}</td><td>${c(m.vt)}</td><td>${c(m.vd)}</td><td>${c(m.vb)}</td><td style="color:${m.caught ? 'var(--pass)' : '#e5484d'}">${m.caught ? 'yes' : 'NO'}</td></tr>`).join('');
}

// ---------------- M4: phone platform (512 MB, 1080x2340 display)
{
 const G = D.m4;
 $('m4Img').textContent = `What the display DMA sent to the panel, drawn by a stand-in for fusionOS in ${fmt(G.draw)} clocks (18 ms at 1 GHz). All ${fmt(G.pixels)} pixels match an independent Python model exactly, in display memory and on the panel, with ${G.under} underruns.`;
 document.querySelector('#m4Map tbody').innerHTML = [
  ['0x0200_0000', 'CLINT', 'timer (mtime counts every clock) and inter-core interrupts'],
  ['0x1000_0000', 'SYS', 'console output (byte write; 16550 drivers work for output), power-off (32-bit write), hart count, RAM size'],
  ['0x1000_1000', 'DMA engine', 'memory-to-memory copies, also into display memory'],
  ['0x1000_2000', 'NPU registers', 'INT8 matrix unit (buffers at 0x1100_0000)'],
  ['0x1000_3000', 'GPU raster', 'fixed-function triangles into its own 160×120 VRAM at 0x1200_0000'],
  ['0x1000_4000', 'Display controller', 'base address, size, format, frame counter (vsync), page flip'],
  ['0x4000_0000', 'Display memory, 32 MB', 'the frame: 1080×2340 ARGB8888, 4,320 bytes per line; 3 frames fit'],
  ['0x8000_0000', 'RAM, 512 MB', 'the OS image is loaded here and every core starts here']]
  .map(r => `<tr><td><code>${r[0]}</code></td><td>${r[1]}</td><td>${esc(r[2])}</td></tr>`).join('');
 const Y = '<span style="color:var(--pass)">yes</span>', N = t => `<span style="color:var(--warn)">${t}</span>`;
 document.querySelector('#m4Aud tbody').innerHTML = [
  ['Cores and ISA', '10 cores, all RV64GC (64-bit, integer multiply/divide, atomics, single + double float, compressed) with machine/supervisor/user modes, Sv39 paging and PMP. 2 Super (out-of-order, 4-wide, + vector subset), 4 Performance, 4 Efficiency', Y],
  ['Caches', 'Per-core L1 instruction and data caches (16/8/4 KB each by core type), write-through', Y],
  ['L2 cache', 'None yet: a miss pays a fixed 12-clock latency that stands in for an L2 (a modelled latency, not a cache)', N('not needed')],
  ['Coherence', 'Crossbar (12 masters × 6 ports, round-robin); every write is broadcast and other cores drop their copy, so all cores and the DMA engines see the same memory', Y],
  ['Memory', '512 MB on-chip RAM model; a real LPDDR memory controller is a later step', Y],
  ['Interrupt controller', 'CLINT only: timer and inter-core interrupts. No PLIC, so devices are polled', N('yes (poll)')],
  ['UART', 'No real UART: the SYS console sends text (no input). A 16550 driver works for output', N('yes (output)')],
  ['Display', '1080×2340 ARGB8888, 60 Hz scan-out DMA, page flips', Y],
  ['DMA, NPU, GPU', 'Present (GPU is a small fixed-function rasterizer, not a phone GPU)', Y],
  ['Input, storage, network', 'None yet', N('not needed')]]
  .map(r => `<tr><td>${r[0]}</td><td>${esc(r[1])}</td><td>${r[2]}</td></tr>`).join('');
 $('m4AudNote').textContent = 'Verdict: complete for the M4 bare-metal boot (banner on the console, one frame, power-off). Before fusionOS can be interactive it needs an interrupt controller (PLIC), a real UART with input, a touch/input device and storage; those come with Linux step 5.';
 const W = G.ver, set = ks => { const p = ks.reduce((a, k) => a + W[k][0], 0), t = ks.reduce((a, k) => a + W[k][1], 0); return `${fmt(p)}/${fmt(t)}`; };
 const rows = [
  ['Frame in display memory = model (pixels wrong)', `${G.ref[0]}`],
  ['Frame on the panel = model (pixels wrong)', `${G.ref[1]}`],
  ['Platform self-test checks (hart 0 build)', `${G.self[0]}/${G.self[1]}`],
  ['Platform self-test on the whole 10-core chip', G.full ? 'pass' : 'FAIL'],
  ['Display test on 3 core types', G.dt.map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['X1: frame in memory / on panel (pixels wrong)', `${G.x1.ref[0]} · ${G.x1.ref[1]}`],
  ['X1: self-test on one Prime core', `${G.x1.self[0]}/${G.x1.self[1]}`],
  ['X1: self-test on the whole chip (4 Prime + 6 Perf)', G.x1.full ? 'pass' : 'FAIL'],
  ['X1: display test (Prime core)', G.x1.dt ? 'pass' : 'FAIL'],
  ['Official suites, all out-of-order builds', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p', 'fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege, paging and own tests, 2 cores', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64', 'int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Second simulator (Icarus)', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests (3 chips)', [G.soc.soc32, G.soc.socf3, G.soc.socx1].map(r => `${r[0]}/${r[1]}`).join(' · ')],
  ['Random FP and vector programs, 0 wrong', G.diff ? 'pass' : 'FAIL'],
  ['CoreMark cycle counts unchanged (5 builds)', G.cm.map(c => c.same ? 'same' : 'CHANGED').join(' · ')],
  ['Linux boots and powers off', `${G.linux.passes + G.linux.ok}/${G.linux.passes + G.linux.fails + 1} · ${G.linux.code === 0 ? 'yes' : 'no'}`],
  ['Planted faults caught', `${G.mut.filter(m => m.caught).length}/${G.mut.length}`]];
 $('m4Ver').innerHTML = rows.map(r => { const v = String(r[1]); const bad = /FAIL|CHANGED|no$/.test(v) || /^[1-9]/.test(v) && !/\//.test(v) || /^0 · [1-9]/.test(v) || v.split(' · ').some(x => /^[\d,]+\/[\d,]+$/.test(x) && (q => q[0] !== q[1])(x.split('/')));
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${v}</dd>`; }).join('');
 $('m4VerNote').textContent = `Simulation speed matters for the OS test: about ${fmt(G.speed[0])} clocks per second with one core, ${fmt(G.speed[1])} for the whole F3 chip and about 5,000 for the whole X1 chip (4 big out-of-order cores). One 60 Hz frame is 16.7 million clocks, so a frame drawn in software costs minutes of simulation; fusionOS should draw its first frame once, without animation.`;
 const MN = {row_skip: 'Display fetches the wrong line address', tear_flip: 'Page flip takes effect mid-frame (tearing)', late_flip: 'Page flip one frame late',
  pair_swap: 'Pixel pair swapped', short_line: 'Last 2 pixels of each line dropped', frame_early: 'Frame counter moves mid-frame', fb_nostrobe: 'Display memory ignores byte enables',
  fb_index: 'Display memory addressed wrongly', ram_256mb: 'RAM above 256 MB not decoded', no_dma_snoop: 'DMA writes not snooped by the caches',
  byte_poweroff: 'Byte store to 0x1000_0004 powers off', no_lsr: '16550 status register reads 0'};
 document.querySelector('#m4Mut tbody').innerHTML = G.mut.map(m => `<tr><td>${MN[m.name] || m.name}</td><td>${m.r === 'PASS' ? '<b style="color:#e5484d">passes</b>' : 'fails'}</td><td style="color:${m.caught ? 'var(--pass)' : '#e5484d'}">${m.caught ? 'yes' : 'NO'}</td></tr>`).join('');
}

// ---------------- DEEPX-style NPU, phase 1 (F3)
if (D.dx1) {
 const X = D.dx1, G = X.gem.super_pim, R = G.runs;
 const row = (lab, r) => `<tr><td>${lab}</td><td>${fmt(r.cycles)}</td><td>${(r.us / 1000).toFixed(3)} ms</td><td>${r.pbytes ? 'inside the banks' : 'over the channel, ' + r.gbps.toFixed(1) + ' GB/s'}</td><td>${r.mac_per_clk.toFixed(1)}</td><td>${r.e_total_uJ.toFixed(0)} µJ</td><td>${r.power_W.toFixed(2)} W</td><td>${r.pj_per_mac.toFixed(1)}</td></tr>`;
 const cpu = G.cpu.cpu256x1024, cpm = cpu.mac / cpu.cycles;
 document.querySelector('#dxTab tbody').innerHTML = row('Hardwired GEMV over the NPU channel', R.big) + row('Processing in memory (-DPIM_SIM)', R.big_pim) +
  `<tr><td>Super core in software (measured on 256×1024, scaled)</td><td>${fmt(Math.round(R.big.mac / cpm))}</td><td>${(R.big.mac / cpm / 1e6).toFixed(1)} ms</td><td>from RAM through the caches</td><td>${cpm.toFixed(2)}</td><td>–</td><td>–</td><td>–</td></tr>`;
 $('dxNote').textContent = `The engine reaches ${(R.big.gbps / 32 * 100).toFixed(0)}% of the channel's 32 bytes per clock; the rest is DRAM refresh (${R.big.ref} refreshes) and page changes. Processing in memory is ${(R.big.cycles / R.big_pim.cycles).toFixed(1)}× faster and uses ${(100 - R.big_pim.e_total_uJ / R.big.e_total_uJ * 100).toFixed(0)}% less energy, because the 16 banks work in parallel and the weights stay inside the DRAM. The NPU is ${Math.round(R.big.mac_per_clk / cpm)}× faster than the Super core doing it in software. Energy and power are estimates: data over the channel 4 pJ/bit (Micron's LPDDR5X figure), data read inside a bank 0.8 pJ/bit (SK hynix's ~80% saving), 0.15 pJ per INT8 MAC in the NPU and 0.30 pJ in a PIM unit, plus 55 mW background. At this size one GEMV is one 4096-wide layer of a language model; the channel's ~1 W while streaming is what limits a phone NPU.`;
 const W = X.ver, set = ks => { const p = ks.reduce((a, k) => a + W[k][0], 0), t = ks.reduce((a, k) => a + W[k][1], 0); return `${fmt(p)}/${fmt(t)}`; };
 const gk = (n, lab) => X.gem[n] ? [lab, `${X.gem[n].npass}/${X.gem[n].nchecks}`] : [lab, 'missing'];
 const rows = [
  gk('super_pim', 'GEMV checks, Super core, PIM on'), gk('super_nopim', 'GEMV checks, Super core, PIM off'),
  gk('perf_pim', 'GEMV checks, Performance core'), gk('f3chip_pim', 'GEMV checks, whole F3 chip'), gk('icarus', 'GEMV checks, Icarus (small cases)'),
  ['Official suites, all out-of-order builds', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p', 'fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege, paging and own tests, 2 cores', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64', 'int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Second simulator (Icarus)', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests (3 chips)', [X.soc.soc32, X.soc.socf3, X.soc.socx1].map(r => `${r[0]}/${r[1]}`).join(' · ')],
  ['Random FP and vector programs, 0 wrong', X.diff ? 'pass' : 'FAIL'],
  ['CoreMark cycle counts unchanged (5 builds)', X.cm.map(c => c.same ? 'same' : 'CHANGED').join(' · ')],
  ['Linux boots and powers off', `${X.linux.passes + X.linux.ok}/${X.linux.passes + X.linux.fails + 1} · ${X.linux.code === 0 ? 'yes' : 'no'}`],
  ['M4 boot path: one core / whole chip, pixel-exact', X.m4.map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['Display test, 3 core types + Icarus', X.disp.map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['Display faults caught', `${X.dmut[0]}/${X.dmut[1]}`],
  ['NPU faults caught', `${X.mut.filter(m => m.caught).length}/${X.mut.length}`]];
 $('dxVer').innerHTML = rows.map(r => { const v = String(r[1]); const bad = /FAIL|CHANGED|missing|no$/.test(v) || v.split(' · ').some(x => /^[\d,]+\/[\d,]+$/.test(x) && (q => q[0] !== q[1])(x.split('/')));
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${v}</dd>`; }).join('');
 const MN = {mac_unsigned: 'Weights treated as unsigned', x_offset: 'Wrong x element', no_bias: 'Bias ignored', no_rounding: 'Shift without rounding', sat_wrong: 'No int8 saturation',
  pim_segment: 'PIM: wrong part of x', pim_last_group: 'PIM: last bank group skipped', cpu_port_write: 'CPU writes half lost', row_hit_any: 'Page hit ignores the row',
  no_refresh: 'No DRAM refresh', no_prefetch: 'No page opened ahead', no_tfaw: 'PIM ignores tFAW', no_trcd: 'No activate delay (tRCD)'};
 document.querySelector('#dxMut tbody').innerHTML = X.mut.map(m => `<tr><td>${MN[m.name] || m.name}</td><td style="color:${m.caught ? 'var(--pass)' : '#e5484d'}">${m.caught ? 'yes' : 'NO'}</td></tr>`).join('');
}

// ---------------- DEEPX-style NPU, phase 2 (X1) + comparison
if (D.dx2) {
 const X = D.dx2;
 document.querySelector('#dx2Cmp tbody').innerHTML = X.cmp.map(r => {
  const n = typeof r[1] === 'number' && typeof r[2] === 'number';
  const q = n ? r[1] / r[2] : 1;
  const d = n ? (Math.abs(q - 1) < 0.005 ? (r[1] === r[2] ? 'same' : 'same (within 0.5%)') : (q > 1 ? `${q.toFixed(2)}× faster` : `${(1 / q).toFixed(2)}× slower`)) : (r[1] === r[2] ? 'same' : 'see values');
  return `<tr><td>${esc(r[0])}</td><td>${n ? fmt(r[1]) : r[1]}</td><td>${n ? fmt(r[2]) : r[2]}</td><td>${d}</td></tr>`; }).join('');
 $('dx2Note').textContent = 'Clock counts at the same clock speed, on matched builds (one big core with caches, FPU, supervisor mode, 512 MB; the Performance-core rows likewise). X1\'s cores are the same designs with twice the L1 caches (32 KB vs 16 KB each for the big core), and its Performance cores issue two instructions per clock. The NPU rows match because the GEMV engine waits on the memory channel, which is the same on both chips; giving X1 a faster NPU would need a wider or second channel, not more multipliers. Small differences come from where a DRAM refresh happens to fall. The whole-chip rows include all cores running.';
 const W = X.ver, set = ks => { const p = ks.reduce((a, k) => a + W[k][0], 0), t = ks.reduce((a, k) => a + W[k][1], 0); return `${fmt(p)}/${fmt(t)}`; };
 const gk = (n, lab) => [lab, `${X.gem[n].npass}/${X.gem[n].nchecks}`];
 const rows = [
  gk('x1prime_pim', 'GEMV checks, Prime core, PIM on'), gk('x1prime_nopim', 'GEMV checks, Prime core, PIM off'),
  gk('x1perf_pim', 'GEMV checks, X1 Performance core'), gk('x1chip_pim', 'GEMV checks, whole X1 chip'),
  ['Official suites, X1 Prime builds', set(Object.keys(W))],
  ['System tests, whole X1 chip', `${X.socx[0]}/${X.socx[1]}`],
  ['Random FP and vector programs vs reference and F3', X.diff ? 'pass' : 'FAIL'],
  ['CoreMark validated on Prime', X.cm_ok ? 'pass' : 'FAIL'],
  ['Linux boots on a Prime core', `${X.linux.passes + X.linux.ok}/${X.linux.passes + X.linux.fails + 1} · ${X.linux.code === 0 ? 'yes' : 'no'}`],
  ['M4 boot path, one Prime core, pixel-exact', X.m4 ? 'pass' : 'FAIL'],
  ['Display test, Prime core', X.disp ? 'pass' : 'FAIL'],
  ['NPU faults caught', `${X.mut.filter(m => m.caught).length}/${X.mut.length}`]];
 $('dx2Ver').innerHTML = rows.map(r => { const v = String(r[1]); const bad = /FAIL|no$/.test(v) || v.split(' · ').some(x => /^[\d,]+\/[\d,]+$/.test(x) && (q => q[0] !== q[1])(x.split('/')));
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${v}</dd>`; }).join('');
 const MN = {mac_unsigned: 'Weights treated as unsigned', x_offset: 'Wrong x element', no_bias: 'Bias ignored', no_rounding: 'Shift without rounding', sat_wrong: 'No int8 saturation',
  pim_segment: 'PIM: wrong part of x', pim_last_group: 'PIM: last bank group skipped', cpu_port_write: 'CPU writes half lost', row_hit_any: 'Page hit ignores the row',
  no_refresh: 'No DRAM refresh', no_prefetch: 'No page opened ahead', no_tfaw: 'PIM ignores tFAW', no_trcd: 'No activate delay (tRCD)'};
 document.querySelector('#dx2Mut tbody').innerHTML = X.mut.map(m => `<tr><td>${MN[m.name] || m.name}</td><td style="color:${m.caught ? 'var(--pass)' : '#e5484d'}">${m.caught ? 'yes' : 'NO'}</td></tr>`).join('');
}

// ---------------- phone upgrades: FP8, hinge, PMU
if (D.t3) {
 const T = D.t3, G = T.G;
 const fr = (lab, g, k) => { const r = g.runs[k]; return `<tr><td>${lab}</td><td>${fmt(r.cycles)}</td><td style="color:var(--pass)">bit-exact</td><td>${r.e_total_uJ.toFixed(0)} µJ</td><td>${r.power_W.toFixed(2)} W</td></tr>`; };
 document.querySelector('#t3Fp8 tbody').innerHTML = fr('F3, NPU over its channel', G.f3_super_pim, 'big_fp8') + fr('F3, processing in memory', G.f3_super_pim, 'big_fp8_pim') +
   fr('X1, NPU over its channel', G.x1_prime_pim, 'big_fp8') + fr('X1, processing in memory', G.x1_prime_pim, 'big_fp8_pim');
 $('t3Fp8Note').textContent = `FP8 here is E4M3 (the OCP standard): 4 exponent bits, 3 mantissa bits, largest value 448. The engine adds up the products exactly and rounds once at the end, so the 4,096 FP32 results match the Python reference bit for bit, in both modes, on both chips. FP8 runs at the same speed as INT8 (${fmt(G.f3_super_pim.runs.big.cycles)} clocks) because the memory channel, not the multipliers, sets the pace. Energy estimates use 0.25 pJ per FP8 multiply-add (0.45 in a PIM unit); the rest as for INT8.`;
 const H = T.H.f3_chip;
 document.querySelector('#t3Hinge tbody').innerHTML = H.rows.map(r => `<tr><td>${(r[0] / 100).toFixed(2)}°${r[0] > 18000 ? (r[0] > 27000 ? ' (0.1° past closed)' : ' (over-opened)') : ''}</td><td>${(r[1] / 100).toFixed(2)}°</td><td>${r[2]}°</td></tr>`).join('');
 $('t3HingeNote').textContent = 'The sensor reads the angle of a magnet on the hinge in 4,096 steps per turn (0.088°). The chip polls it over I2C at 1 MHz every 100 µs, subtracts the closed-hinge calibration and keeps 0–180° in a register; every reading above matches the exact sensor arithmetic. A passive bus monitor decoded every I2C transfer: no framing errors and Fast-mode Plus timing met. Removing the magnet shows in the status register.';
 const P = T.P, ph = [['all_busy', 'All 10 cores busy'], ['9_in_wfi_clock_on', '9 cores in WFI, clock still running'], ['9_clock_gated', '9 cores clock-gated by the PMU']];
 document.querySelector('#t3Pmu tbody').innerHTML = ph.map(p => `<tr><td>${p[1]}</td><td>${fmt(P.f3_chip.ph[p[0]])} mW</td><td>${fmt(P.x1_chip.ph[p[0]])} mW</td></tr>`).join('') +
   `<tr><td><b>Drop, busy → gated</b></td><td><b>${fmt(P.f3_chip.ph.all_busy - P.f3_chip.ph['9_clock_gated'])} mW (−${Math.round(100 - P.f3_chip.ph['9_clock_gated'] / P.f3_chip.ph.all_busy * 100)}%)</b></td><td><b>${fmt(P.x1_chip.ph.all_busy - P.x1_chip.ph['9_clock_gated'])} mW (−${Math.round(100 - P.x1_chip.ph['9_clock_gated'] / P.x1_chip.ph.all_busy * 100)}%)</b></td></tr>`;
 $('t3PmuNote').textContent = `Average power over 100 µs windows from the PMU's energy account, at 1 GHz. Core 0 keeps running and measures. Clock gating alone saves ${fmt(P.f3_chip.ph['9_in_wfi_clock_on'] - P.f3_chip.ph['9_clock_gated'])} mW on F3 and ${fmt(P.x1_chip.ph['9_in_wfi_clock_on'] - P.x1_chip.ph['9_clock_gated'])} mW on X1 compared with sleeping cores whose clocks keep running. The clocks really stop: the testbench counted the edges each core received, and they equal the PMU's clocked cycles exactly (F3 withheld ${fmt(P.f3_chip.withheld)} edges). All 9 cores woke on a software interrupt. The milliwatt figures come from a stated per-core model (estimates), not silicon.`;
 const W = T.ver, set = ks => { const p = ks.reduce((a, k) => a + W[k][0], 0), t = ks.reduce((a, k) => a + W[k][1], 0); return `${fmt(p)}/${fmt(t)}`; };
 const g = n => `${G[n].p}/${G[n].n}`;
 const rows = [
  ['NPU checks (INT8 + FP8): F3 Super · Perf · chip', [g('f3_super_pim'), g('f3_perf_pim'), g('f3_chip_pim')].join(' · ')],
  ['NPU checks: F3 without PIM', g('f3_super_nopim')],
  ['NPU checks (INT8 + FP8): X1 Prime · Perf · chip', [g('x1_prime_pim'), g('x1_perf_pim'), g('x1_chip_pim')].join(' · ')],
  ['Hinge test: F3 chip · X1 chip · Icarus', [T.H.f3_chip.ok, T.H.x1_chip.ok, T.hinge_iv].map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['PMU test: F3 chip · X1 chip · Icarus', [T.P.f3_chip.ok, T.P.x1_chip.ok, T.pmu_iv].map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['Official suites, all out-of-order builds', set(['isa_o1', 'isa_co1', 'isa_o64', 'isa_co64', 'isa_x1p', 'fp_o64', 'fp_so64', 'fp_x1ps'])],
  ['Privilege, paging and own tests, F3 Super and X1 Prime', set(['int_so64', 'priv_so64', 'own_so64', 'vm_so64', 'int_x1ps', 'priv_x1ps', 'own_x1ps', 'vm_x1ps'])],
  ['Second simulator (Icarus)', set(['iv_isa_o1', 'iv_int_so64', 'iv_fp_so64', 'iv_priv_so64', 'iv_own_so64', 'iv_vm_so64'])],
  ['System tests (3 chips)', [T.soc.soc32, T.soc.socf3, T.soc.socx1].map(r => `${r[0]}/${r[1]}`).join(' · ')],
  ['Random FP and vector programs, 0 wrong', T.diff ? 'pass' : 'FAIL'],
  ['CoreMark cycle counts unchanged (5 builds)', T.cm.map(c => c.same ? 'same' : 'CHANGED').join(' · ')],
  ['Linux boots: F3 Super · X1 Prime', `${T.linux.code === 0 && T.linux.ok ? 'yes' : 'no'} · ${T.linx1 ? 'yes' : 'no'}`],
  ['M4 frame pixel-exact: F3 · X1', T.m4.map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['Display test: 3 F3 cores · X1 · Icarus', T.disp.map(x => x ? 'pass' : 'FAIL').join(' · ')],
  ['Planted faults caught: NPU (INT8 + FP8) · hinge + PMU · display', `${T.nmut[0]}/${T.nmut[1]} · ${T.tmut[0]}/${T.tmut[1]} · ${T.dmut[0]}/${T.dmut[1]}`]];
 $('t3Ver').innerHTML = rows.map(r => { const v = String(r[1]); const bad = /FAIL|CHANGED|no(\b| ·|$)/.test(v) || v.split(' · ').some(x => /^[\d,]+\/[\d,]+$/.test(x) && (q => q[0] !== q[1])(x.split('/')));
  return `<dt>${esc(r[0])}</dt><dd style="color:${bad ? 'var(--warn)' : 'var(--pass)'}">${v}</dd>`; }).join('');
}

if (D.x1up) {
 const X = D.x1up, L = X.llm;
 const nm = {dxm1: 'Gen 1 (DX-M1 style, 1 channel)', dxm2: 'Gen 2 (DX-M2 class, 8 channels)', dxm3: 'Gen 3 (2:4 sparse 4-bit)', zhbm: 'Gen 2 + zHBM (assumed)'};
 const sn = {i8: 'INT8', i8_pim: 'INT8 + PIM', w4: '4-bit (W4A8)', w4_pim: '4-bit + PIM', w4s: '4-bit 2:4 sparse', w4s_pim: '4-bit sparse + PIM'};
 const rows = [];
 for (const c of ['dxm1', 'dxm2', 'dxm3', 'zhbm']) if (L[c]) for (const s of ['i8', 'i8_pim', 'w4', 'w4_pim', 'w4s', 'w4s_pim']) if (L[c].sets[s]) {
  const r = L[c].sets[s];
  rows.push(`<tr><td>${s === Object.keys(L[c].sets)[0] ? '<b>' + nm[c] + '</b>' : ''}</td><td>${sn[s]}</td><td><b>${r.tok.toFixed(1)}</b></td><td>${r.mj.toFixed(0)}</td><td>${r.w.toFixed(1)} W</td><td>${fmt(Math.round(r.gbps))} GB/s</td></tr>`);
 }
 document.querySelector('#xuLlm tbody').innerHTML = rows.join('');
 const d2 = L.dxm2.sets;
 $('xuLlmNote').textContent = `Every matrix of one transformer layer (q, k, v, o, gate, up, down) runs on the simulated NPU with real data, and every result matches Python (${L.dxm1.ok + L.dxm2.ok + L.zhbm.ok + L.dxm3.ok} calls). Tokens/s = 1 GHz / (32 layers + the output layer); attention, CPU work and gaps are left out, so these are upper bounds for the NPU part. The eight channels reach ${Math.round(d2.i8.gbps)} of 153.6 GB/s. PIM gives ${(d2.w4_pim.tok / d2.w4.tok).toFixed(1)}× the tokens/s and ${(d2.w4.mj / d2.w4_pim.mj).toFixed(1)}× less energy per token at about the same power. Generation 3 stores 2:4-sparse 4-bit weights (3.2 bits per weight): ${(L.dxm3.sets.w4s_pim.tok).toFixed(0)} tokens/s and ${L.dxm3.sets.w4s_pim.mj.toFixed(1)} mJ per token with PIM, ${Math.round(100 * (1 - L.dxm3.sets.w4s_pim.mj / d2.w4_pim.mj))}% less energy per token than generation 2 at the same power (the model must be pruned to 2:4 first). DEEPX projects 6.7× for DX-M2 + PIM (at 2.7× power, simulated); Samsung measured 3.01× on its own test system. Power includes the DRAM (4 pJ/bit, estimate); zHBM figures rest on assumed numbers because Samsung has published none.`;
 const tn = {phone: 'Phone cooling', micro: 'Embedded microfluidic', fold: 'LogicFolding', fold_micro: 'Folding + microfluidic', a13_fold_micro: '+ TSMC A13', no_throttle: 'No throttling (unsafe)'};
 document.querySelector('#xuTherm tbody').innerHTML = Object.entries(X.therm).map(([k, v]) => `<tr><td>${tn[k] || k}</td><td>${v.first_throttle_s == null ? '—' : Math.round(v.first_throttle_s) + ' s'}</td><td>${v.tj_max.toFixed(0)} °C</td><td>${v.ts_max.toFixed(1)} °C</td><td>${Math.round(100 * v.sustained_work_rel)}%</td><td>${fmt(v.work_total)}</td></tr>`).join('');
 $('xuThermNote').textContent = `All 10 cores and the NPU run flat out for 10 minutes of phone time. The PMU lowers voltage and clock when the die passes 95 °C or the skin passes 45 °C. A phone is limited by its skin: only about 2.9 W can leave the body at 45 °C, so every option ends at the lowest level after about 3 minutes. Microfluidic cooling makes the die ${Math.round(X.therm.phone.tj_max - X.therm.micro.tj_max)} °C cooler but no faster; what helps is less energy per operation (A13 logic: ${Math.round(100 * (X.therm.a13_fold_micro.work_total / X.therm.phone.work_total - 1))}% more work). Without throttling the skin would reach ${X.therm.no_throttle.ts_max.toFixed(0)} °C. Thermal model values are assumptions; time is scaled 400,000× so 10 minutes fit in 1.5 ms of simulation.`;
 const tr = X.therm.phone.trace, W = 400, Hh = 220, px = s => 34 + s / 600 * (W - 44), py = c => Hh - 24 - (c - 20) / 50 * (Hh - 40);
 let svg = '';
 for (let i = 1; i < tr.length; i++) if (tr[i][3] > 0) svg += `<rect x="${px(tr[i - 1][0])}" y="16" width="${px(tr[i][0]) - px(tr[i - 1][0])}" height="${Hh - 40}" fill="currentColor" opacity="0.07"/>`;
 for (const c of [30, 45, 60]) svg += `<line x1="34" x2="${W - 10}" y1="${py(c)}" y2="${py(c)}" stroke="currentColor" opacity="0.15"/><text x="28" y="${py(c) + 4}" font-size="10" text-anchor="end" fill="currentColor" opacity="0.7">${c}°</text>`;
 for (const s of [0, 300, 600]) svg += `<text x="${px(s)}" y="${Hh - 6}" font-size="10" text-anchor="${s === 600 ? 'end' : s === 0 ? 'start' : 'middle'}" fill="currentColor" opacity="0.7">${s / 60} min</text>`;
 const pl = (j, dash) => `<polyline fill="none" stroke="currentColor" stroke-width="2" ${dash ? 'stroke-dasharray="5 4"' : ''} points="${[[0, 25]].concat(tr.map(r => [r[0], r[j]])).map(p => px(p[0]).toFixed(1) + ',' + py(p[1]).toFixed(1)).join(' ')}"/>`;
 $('xuChart').innerHTML = svg + pl(1, false) + pl(2, true);
 if (X.usb4) {
  const U = X.usb4, nmu = {sym_all: 'All tunnels', asym_all: 'All tunnels, display boost', pcie_only: 'SSD only (PCIe Gen4 x4)', sym_all_cpu: 'All tunnels + CPU copying', with_radios: 'All tunnels + all radios + CPU'};
  const g = x => x == null ? '—' : x.toFixed(1) + ' Gbps';
  document.querySelector('#xuUsb tbody').innerHTML = U.runs.map(r => `<tr><td>${nmu[r.name] || r.name}</td><td>${r.asym ? '120 / 40' : '80 / 80'}</td><td>${r.name === 'pcie_only' ? g(r.pcie_tx_data_gbps) + ' data' : g(r.tx_gbps_when_link_bound)}</td><td>${r.name === 'pcie_only' ? g(r.pcie_rx_data_gbps) + ' data' : g(r.rx_gbps_when_link_bound)}</td><td>all bytes equal</td></tr>`).join('');
  const sc = U.runs.find(r => r.name === 'sym_all_cpu');
  $('xuUsbNote').textContent = `A Thunderbolt 5 dock model (an SSD, a DisplayPort 2.1 monitor, a USB camera) checks every packet against its own rate limit and hashes every byte; every hash equals the X1's (${U.p}/${U.n} checks). Rates are measured while the link is the bottleneck: the link runs completely full. PCIe alone reaches 57.6 Gbps of data, the PCIe Gen4 x4 limit (63 Gbps with TLP headers; Thunderbolt 5's "64 Gbps"). While the CPU copies memory at the same time, it loses only ${Math.round(100 * sc.cpu_slowdown)}% of its speed. The PAM3 cable PHY is analog and not part of the model. Icarus: ${U.icarus}.`;
  const rn = {wifi_rx: 'Wi-Fi 8 download', wifi_tx: 'Wi-Fi 8 upload', '5g_dl': '5G-Advanced download', '5g_ul': '5G-Advanced upload', bt_rx: 'Bluetooth 7 in', bt_tx: 'Bluetooth 7 out'};
  const R0 = U.radio[0], R1 = U.radio[1];
  document.querySelector('#xuRad tbody').innerHTML = Object.entries(R0.streams).map(([k, v]) => `<tr><td>${rn[k]}</td><td>${v.gbps < 1 ? (v.gbps * 1000).toFixed(1) + ' Mbps' : v.gbps + ' Gbps'}</td><td>${v.ok && v.under === 0 ? 'at peak, bytes equal' : 'FAIL'}</td><td>${R1.streams[k] ? (R1.streams[k].ok && R1.streams[k].under === 0 ? 'at peak, bytes equal' : 'FAIL') : '—'}</td></tr>`).join('');
  $('xuRadNote').textContent = `The radios (RF, PHY and MAC) are separate chips in every phone; the X1 provides the data path: DMA rings, ports and memory bandwidth. A model runs each radio at its peak rate (Wi-Fi 8 4x4 320 MHz 11.6 Gbps, 5G-Advanced X105-class 14.8 / 4.2 Gbps, Bluetooth 7.0 HDT 7.5 Mbps) and counts every clock the chip is late: zero, also with USB4 at full speed and the CPU copying (CPU ${Math.round(100 * R1.cpu_slowdown)}% slower). The memory system did not need widening for this.`;
 }
 const ok = v => v ? 'pass' : 'FAIL';
 const su = X.suites.map(s => +s[1]).reduce((a, b) => a + b, 0), sf = X.suites.map(s => +s[2]).reduce((a, b) => a + b, 0);
 const vr = [['Official ISA suites, upgraded X1 Prime', `${fmt(su)}/${fmt(su + sf)}`], ['CoreMark validated', X.cm_ok ? fmt(X.cm) + ' ticks' : 'FAIL'],
  ['System tests, whole X1 chip', X.socx1 ? `${X.socx1[0]}/${+X.socx1[0] + +X.socx1[1]}` : 'missing'],
  ['GEMV gen 2, Prime core (INT8, FP8, W4A8, normal + PIM)', `${X.G.x1_prime_pim.p}/${X.G.x1_prime_pim.n}`], ['GEMV gen 2, Performance core', `${X.G.x1_perf_pim.p}/${X.G.x1_perf_pim.n}`],
  ['LLM calls matching Python', `${L.dxm1.ok + L.dxm2.ok + L.zhbm.ok + L.dxm3.ok}/${L.dxm1.ok + L.dxm2.ok + L.zhbm.ok + L.dxm3.ok + L.dxm1.bad + L.dxm2.bad + L.zhbm.bad + L.dxm3.bad}`],
  ['LLM calls inside independent timing bounds', `${L.dxm2.tb} · ${L.dxm3.tb} · ${L.zhbm.tb}`], ['Planted NPU faults caught', `${X.mut2[0]}/${X.mut2[1]}`],
  ['Load vs. a core writing the same line nonstop (starve_test)', X.starve.includes('loaded_before_stop=1') ? 'pass (' + X.starve.split('load_clocks=')[1] + ' clocks)' : 'FAIL'],
  ['USB4 / Thunderbolt 5 + wireless checks', X.usb4 ? `${X.usb4.p}/${X.usb4.n}` : 'missing'],
  ['Thermal limits held in every throttled run', Object.entries(X.therm).filter(([k]) => k !== 'no_throttle').every(([, v]) => v.limits_held) ? 'pass' : 'FAIL']];
 const short = v => /-> PASS|: PASS|ALL OK|^PASS|POWEROFF code=0/.test(v) ? 'pass' : /FAIL/.test(v) ? 'FAIL' : (v.length > 40 ? v.slice(0, 40) + '…' : v);
 for (const l of X.lines) { let m;
  if ((m = l.match(/^(linux X1|M4 x1|F3 pmu|F3 soc|F3 gemv vs T3|gemv icarus|pmu x1 chip|hinge x1 chip)[^:]*: (.*)$/))) vr.push([m[1], short(m[2])]); }
 for (const l of (X.fin || [])) { let m; if (!/^fault |^Icarus:/.test(l) && (m = l.match(/^([^:(]+)[^:]*: (.*)$/))) vr.push([m[1].trim() + ' (final RTL)', short(m[2])]); }
 $('xuVer').innerHTML = vr.map(r => `<dt>${r[0]}</dt><dd>${r[1]}</dd>`).join('');
 document.querySelector('#xuMut tbody').innerHTML = X.mutlist.map(m => `<tr><td>${m[0].replace(/_/g, ' ')}</td><td>${/yes/.test(m[2]) ? '✓' : '✗'}</td></tr>`).join('') +
  (X.spmut || []).map(m => `<tr><td>${m[0].replace('sp_', 'sparse ').replace(/_/g, ' ')}</td><td>${m[1] === 'yes' ? '✓' : '✗'}</td></tr>`).join('') +
  X.liveness.map(l => `<tr><td>Fix removed: ${l[0] === 'sbage' ? 'store-buffer aging' : 'fill-cancel bypass'}</td><td>${l[2] === 'yes' ? '✓' : '✗'}</td></tr>`).join('');
}
if (D.fix) {
 const F = D.fix, cn = {x_stf3: 'F3 Super (out-of-order)', x_stx1: 'X1 Prime (out-of-order)', x_stpe: 'Performance core (in-order)'};
 document.querySelector('#fixTab tbody').innerHTML = F.live.map(l => `<tr><td>${cn[l[0]] || l[0]}</td><td>${/before_stop=1/.test(l[1]) ? 'done in ' + l[1].split('load_clocks=')[1] + ' clocks' : 'FAIL'}</td><td>${/done=1/.test(l[2]) ? 'done in ' + l[2].split('clocks=')[1] + ' clocks' : 'FAIL'}</td></tr>`).join('');
 const cm = F.cm.map(c => c[1] ? Math.abs(c[2] - c[1]) / c[1] : 0), mx = Math.max(...cm);
 $('fixNote').textContent = `Before the fix: the first test waited 198,122 clocks (as long as the other core kept writing) and the second never finished (both cores waiting forever). Now a store that has waited 16 clocks goes before new loads, and a load whose cache fill was cancelled by another core's write still receives its value. Regression after the fix, both chips: ${fmt(F.p)}/${fmt(F.n)} official and own tests in both simulators, every system test, Linux ${/3 PASS/.test(F.linux) ? 'boots' : F.linux}, random FP and vector programs, the M4 frame pixel-exact on F3 and X1, USB4 + radios 49/49; CoreMark moved by at most ${(100 * mx).toFixed(3)}%.`;
}
if (D.pw) {
 const W = D.pw, pct = (a, b) => `${a < b ? '−' : '+'}${Math.abs(100 * (a / b - 1)).toFixed(1)}%`, ms = c => (c / 1e6).toFixed(1) + 'M';
 const P = W.prompt, C = W.chip, L = W.llm, LO = W.llmold, T = W.therm, TO = W.thermold, U = W.usb4;
 const pm = W.pmu, po = W.pmuold;
 const a1 = C && C.attn.find(a => a.L === 1024), a4 = C && C.attn.find(a => a.L === 4096);
 const big = W.gemv && W.gemv.pim.big_pim;
 const wb = W.wb, socG = W.socwt && W.socwb ? pct(W.socwb[1], W.socwt[1]) : '—';
 const items = [
  ['1', 'Investigate "slow X1 stores"', 'X1', `Not a bug: the old comparison used an F3 build without caches. With caches on both, F3 Super ${fmt(wb.p_f3wt.scalar)} vs X1 Prime ${fmt(wb.p_x1wt.scalar)} cycles (X1 faster).`],
  ['2', 'Write-back L1 data caches', 'F3 + X1', `Stores to a line the cache already owns stay local: 10-core system test ${socG} cycles, Linux on a cached core ${W.lx.p_lxwt && W.lx.p_lxwb ? pct(W.lx.p_lxwb[1], W.lx.p_lxwt[1]) : '—'} (slightly slower). Single-core benchmarks barely change (their data fits in L1).`],
  ['3', 'Next-line prefetcher', 'F3 + X1', `Streams: vecbench scalar ${pct(wb.p_f3wb.scalar, wb.p_f3pf.scalar)} (F3), ${pct(wb.p_x1wb.scalar, wb.p_x1wt.scalar)} (X1); ${wb.p_f3wb.cache ? Math.round(100 * wb.p_f3wb.cache[4] / Math.max(1, wb.p_f3wb.cache[3])) : '—'}% of prefetched lines were used.`],
  ['4', 'Overlapped PIM groups', 'X1', `${big ? (big[1] / big[0]).toFixed(2) + '×' : '—'} on a 4096×4096 PIM GEMV, +${Math.round(100 * (L.dxm3.sets.w4s_pim.tok / LO.dxm3.w4s_pim.tok - 1))}% tokens/s (W4S + PIM). Banks run in lockstep, so only the read-out hides; not the 1.4× first estimated.`],
  ['5', 'Batch (prompt) mode', 'X1', `16 prompt tokens share one weight stream: ${P.speed['16'].toFixed(1)}× throughput, prefill ${Math.round(P.prefill.tokens_per_s)} tokens/s (W4A8, weight GEMVs).`],
  ['6', 'Attention on the NPU', 'X1', `INT8 KV cache, softmax on 4 Prime cores: ${a1 ? a1.per_token_ms.toFixed(1) : '—'} ms per token at 1K context, ${a4 ? a4.per_token_ms.toFixed(1) : '—'} ms at 4K; CPU alone ${P.cpu ? Math.round(P.cpu.per_token_ms) : '—'} ms at 1K.`],
  ['7', 'Smoother thermal control (8 levels)', 'X1', `Settles on one level instead of jumping between full speed and the lowest. Same sustained speed (${Math.round(100 * T.phone.sustained_work_rel)}% vs ${Math.round(100 * TO.phone.sustained_work_rel)}%): the safe point is the same voltage/clock in both tables.`],
  ['8', 'Per-domain DVFS (CPU / NPU)', 'X1', T.cpu_first ? `NPU-first policy: CPU sustains ${Math.round(100 * T.cpu_first.sustained_work_rel)}% instead of ${Math.round(100 * T.phone.sustained_work_rel)}%; the NPU at level 7 runs at 0.3 of the clock (checked).` : '—'],
  ['9', 'Power gating of sleeping cores', 'F3 + X1', `9 sleeping cores: ${pm.f3.ph['9_clock_gated']} → ${pm.f3.ph['9_power_off']} mW (F3), 11: ${pm.x1.ph['9_clock_gated']} → ${pm.x1.ph['9_power_off']} mW (X1); waking takes ${pm.x1.wake} clocks.`],
  ['10', 'NPU DRAM self-refresh', 'X1', P.sr ? `Idle NPU memory ${P.sr.pmu_npu_mw} mW instead of 335 mW; the first call after idle waits ${P.sr.cyc_sr - P.sr.cyc_awake} clocks.` : '—'],
  ['11', 'USB-C link low-power states', 'X1', U && U.cl ? `Bursty transfers: port PHY ${Math.round(U.cl[0].phy_avg_mw)} mW instead of ${Math.round(U.cl[1].phy_avg_mw)} mW (−${Math.round(100 * U.saving)}%); a wake from the deepest state costs 10 µs.` : '—'],
  ['12', '2 Efficiency cores on X1', 'X1', `4 Prime + 6 Performance + 2 Efficiency: every whole-X1 test runs on 12 cores (system tests, PMU, thermal).`]];
 document.querySelector('#pwItems tbody').innerHTML = items.map(r => `<tr><td>${r[0]}</td><td>${esc(r[1])}</td><td>${r[2]}</td><td>${esc(r[3])}</td></tr>`).join('');
 $('pwItemsNote').textContent = `Every number is from simulation of the RTL, checked by the tests below. Power figures come from the PMU's model tables (assumptions, see README).`;
 const wr = [['vecbench scalar, F3 Super (cycles)', wb.p_f3wt.scalar, wb.p_f3wb.scalar], ['vecbench scalar, X1 Prime', wb.p_x1wt.scalar, wb.p_x1wb.scalar],
  ['CoreMark, F3 Super (ticks)', wb.p_f3wt.cm, wb.p_f3wb.cm], ['10-core F3 system test (cycles)', W.socwt && W.socwt[1], W.socwb && W.socwb[1]],
  ['Linux boot, F3 Super with caches', W.lx.p_lxwt && W.lx.p_lxwt[1], W.lx.p_lxwb && W.lx.p_lxwb[1]], ['Linux boot, X1 Prime with caches', W.lxx1old && W.lxx1old[1], W.lx.p_lxx1 && W.lx.p_lxx1[1]]];
 document.querySelector('#pwWb tbody').innerHTML = wr.map(r => `<tr><td>${r[0]}</td><td>${r[1] ? fmt(r[1]) : '—'}</td><td>${r[2] ? fmt(r[2]) : '—'}</td><td>${r[1] && r[2] ? pct(r[2], r[1]) : '—'}</td></tr>`).join('');
 $('pwWbNote').textContent = `Lower is faster. Write-back alone changes single-core runs very little (their data fits in the cache); the prefetcher gives the vecbench gain. With 10 cores the saved crossbar stores add up. A dirty line has one owner; anyone else who needs it (another core, DMA, USB4, the instruction caches) waits until the owner writes it back.`;
 const ph = [['All cores busy', 'all_busy'], ['Others waiting in WFI, clock on', '9_in_wfi_clock_on'], ['Others clock-gated', '9_clock_gated'], ['Others powered off (new)', '9_power_off']];
 document.querySelector('#pwPmu tbody').innerHTML = ph.map(r => `<tr><td>${r[0]}</td><td>${pm.f3.ph[r[1]]} mW</td><td>${pm.x1.ph[r[1]]} mW</td></tr>`).join('');
 $('pwPmuNote').textContent = `A core that stays clock-gated for 4096 clocks (4 µs) is switched off; its registers sit in retention flops and its L1 stays powered, so it keeps answering coherence requests. Waking costs ${pm.f3.wake} clocks on F3 and ${pm.x1.wake} on X1 (2 µs power-up). The X1 numbers include the idle NPU memory in self-refresh (39 mW) and its 12 cores.`;
 const nr = [['Prompt, 16 tokens through one 4096×4096 layer (INT8)', `${fmt(P.calls.find(c => c.name === 'q_i8_b1').cycles * 16)} clocks`, `${fmt(P.calls.find(c => c.name === 'q_i8_b16').cycles)} clocks`],
  ['Prefill speed (W4A8 weight GEMVs, no PIM)', `${Math.round(L.dxm3.sets.w4.tok)} tokens/s (one token at a time)`, `${Math.round(P.prefill.tokens_per_s)} tokens/s`],
  ['Attention per token, 1K context', P.cpu ? `${Math.round(P.cpu.per_token_ms)} ms (CPU)` : '—', a1 ? `${a1.per_token_ms.toFixed(1)} ms` : '—'],
  ['Attention per token, 4K context', '—', a4 ? `${a4.per_token_ms.toFixed(1)} ms` : '—'],
  ['Idle NPU memory', '335 mW', P.sr ? `${P.sr.pmu_npu_mw} mW` : '—']];
 document.querySelector('#pwNpu tbody').innerHTML = nr.map(r => `<tr><td>${r[0]}</td><td>${r[1]}</td><td>${r[2]}</td></tr>`).join('');
 $('pwNpuNote').textContent = `Batch mode: up to 16 activation vectors share each weight burst, so a prompt costs about as much DRAM traffic as one token. Attention: per KV head, one batch call computes 4 query heads' scores against the INT8 K cache, the CPU does softmax (an integer 2^x table) on up to 4 Prime cores, then a second call multiplies the transposed V cache. Every result matches Python (${P.p}/${P.n} and ${C ? C.p + '/' + C.n : '—'} checks). Attention cost is dominated by the CPU softmax (${a1 ? Math.round(100 * (1 - a1.npu_share)) : '—'}%), which reads the scores from uncached NPU memory.`;
 const lr = [['LPDDR5X, INT8 + PIM', LO.dxm2.i8_pim, L.dxm3.sets.i8_pim], ['LPDDR5X, W4A8 + PIM', LO.dxm2.w4_pim, L.dxm3.sets.w4_pim], ['LPDDR5X, 2:4 sparse W4 + PIM', LO.dxm3.w4s_pim, L.dxm3.sets.w4s_pim],
  ['LPDDR5X, W4A8 (no PIM)', LO.dxm2.w4, L.dxm3.sets.w4], ['zHBM, W4A8 + PIM', LO.zhbm.w4_pim, L.zhbm3.sets.w4_pim]];
 document.querySelector('#pwLlm tbody').innerHTML = lr.map(r => `<tr><td>${r[0]}</td><td>${r[1] ? r[1].tok.toFixed(0) : '—'}</td><td>${r[2].tok.toFixed(0)}</td><td>${r[2].mj.toFixed(1)}</td></tr>`).join('');
 $('pwLlmNote').textContent = `Weight GEMVs of one layer simulated on real data and checked against Python (${L.dxm3.ok + L.zhbm3.ok} calls match). PIM modes get faster at the same energy per token, so NPU power rises (W4S + PIM: ${L.dxm3.sets.w4s_pim.w.toFixed(1)} W). Without PIM nothing changes: the channels already run at 92% of their peak.`;
 const tn = {phone: 'Phone cooling', micro: 'Microfluidic', fold: 'LogicFolding', fold_micro: 'Folding + microfluidic', a13_fold_micro: '+ TSMC A13 logic', no_throttle: 'No throttling (unsafe)', cpu_first: 'Phone, NPU slowed first'};
 document.querySelector('#pwTherm tbody').innerHTML = Object.entries(T).map(([k, v]) => `<tr><td>${tn[k] || k}</td><td>${v.ts_max.toFixed(1)} °C</td><td>${Math.round(100 * v.sustained_work_rel)}%${TO[k] ? ` <span class="note">(was ${Math.round(100 * TO[k].sustained_work_rel)}%)</span>` : ''}</td><td>${Math.round(100 * v.sustained_npu_rel)}%</td><td>${v.level_changes ?? '—'}${TO[k] && TO[k].level_changes != null ? ` <span class="note">(was ${TO[k].level_changes})</span>` : ''}</td></tr>`).join('');
 $('pwThermNote').textContent = `The controller now looks at the trend: it starts stepping 1 °C before the limit when the skin is rising, holds when the skin is over the limit but falling, and steps back only after 16 calm samples. The old 4-level table had the same voltage/clock point (0.4 f, 0.7 V) as the new level 6, and that is where a phone body at 45 °C settles, so sustained speed stays the same; the new controller just gets there without the swing. The NPU-first policy keeps the CPU faster by slowing the NPU's own clock domain first.`;
 const svg = $('pwChart'), tr = W.trace.phone, to = W.tracold, xs = t => 30 + 360 * t / 600, ys = c => 200 - 180 * (c - 25) / 25;
 const path = (rows, i) => rows.map((r, j) => `${j ? 'L' : 'M'}${xs(r[0]).toFixed(1)},${ys(r[i]).toFixed(1)}`).join('');
 svg.innerHTML = `<line x1="30" y1="${ys(45)}" x2="390" y2="${ys(45)}" stroke="currentColor" stroke-opacity=".35" stroke-dasharray="2 3"/>
  <path d="${path(to, 2)}" fill="none" stroke="currentColor" stroke-opacity=".55" stroke-dasharray="5 4" stroke-width="1.5"/>
  <path d="${path(tr, 2)}" fill="none" stroke="var(--x)" stroke-width="2"/>
  ${[25, 35, 45].map(c => `<text x="4" y="${ys(c) + 4}" font-size="10" fill="currentColor" fill-opacity=".6">${c}°</text>`).join('')}
  ${[0, 200, 400, 600].map(t => `<text x="${xs(t) - 8}" y="215" font-size="10" fill="currentColor" fill-opacity=".6">${t}s</text>`).join('')}`;
 const cmp = [['vecbench scalar (cycles, cached)', wb.p_f3wb.scalar, wb.p_x1wb.scalar], ['vecbench vector (cycles)', wb.p_f3wb.vector, wb.p_x1wb.vector], ['CoreMark (ticks)', wb.p_f3wb.cm, wb.p_x1wb.cm],
  ['L1 data misses in vecbench', wb.p_f3wb.cache && wb.p_f3wb.cache[1], wb.p_x1wb.cache && wb.p_x1wb.cache[1]], ['Linux boot (cycles, cached big core)', W.lx.p_lxwb && W.lx.p_lxwb[1], W.lx.p_lxx1 && W.lx.p_lxx1[1]]];
 document.querySelector('#pwCmp tbody').innerHTML = cmp.map(r => `<tr><td>${r[0]}</td><td>${r[1] ? fmt(r[1]) : '—'}</td><td>${r[2] ? fmt(r[2]) : '—'}</td></tr>`).join('');
 $('pwCmpNote').textContent = `Both with caches, write-back and the prefetcher (the old comparison put an uncached F3 against a cached X1). The X1 Prime has the same core with twice the L1 (32 KB), so it misses about ${wb.p_f3wb.cache && wb.p_x1wb.cache ? Math.round(wb.p_f3wb.cache[1] / wb.p_x1wb.cache[1]) : '—'}× less often.`;
 const ml = [...W.mutl.map(m => ['L1: ' + m[0], m[m.length - 1]]), ...W.mutn.map(m => ['NPU: ' + m[0], m[m.length - 1]])];
 document.querySelector('#pwMut tbody').innerHTML = ml.map(m => `<tr><td>${esc(m[0])}</td><td style="color:${/caught=yes/.test(m[1]) ? '#43d17f' : '#e5484d'}">${/caught=yes/.test(m[1]) ? 'yes' : 'no'}</td></tr>`).join('');
 $('pwMutNote').textContent = `Each fault is planted in a copy of the RTL. Write-back faults run the 36 system tests and the self-modifying-code test on the whole F3 chip; NPU faults run the quick GEMV test and the batch / attention / self-refresh / NPU-DVFS test against Python. ${ml.filter(m => /caught=yes/.test(m[1])).length} of ${ml.length} caught.`;
 document.querySelector('#pwVer tbody').innerHTML = W.lines.map(l => { const i = l.indexOf(': '); return `<tr><td>${esc(l.slice(0, i))}</td><td style="white-space:normal">${esc(l.slice(i + 2))}</td></tr>`; }).join('');
}
