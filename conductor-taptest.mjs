// Written by Conductor: opens the browser build in real Chrome, taps every dock icon and checks that an app opens.
import puppeteer from 'puppeteer-core';
const [, , file, chrome, out] = process.argv;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const b = await puppeteer.launch({ executablePath: chrome, args: ['--no-sandbox', '--allow-file-access-from-files'] });
const p = await b.newPage();
await p.setViewport({ width: 540, height: 1170 });
const logs = []; let crash = '';
p.on('console', (m) => { const t = m.text(); logs.push(t); if (/panic|\[fail\]|unreachable|RuntimeError/i.test(t)) crash ||= t; });
p.on('pageerror', (e) => { logs.push('page error: ' + e.message); crash ||= 'page error: ' + e.message; });
await p.goto('file://' + file);
await sleep(2500);
const shot = () => p.evaluate(() => {
  const c = document.querySelector('canvas'); if (!c) return [];
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data, s = [];
  for (let i = 0; i < d.length; i += 4 * 997) s.push(d[i], d[i + 1], d[i + 2]);
  return s;
});
const diff = (a, c) => { if (!a.length || a.length !== c.length) return 0; let n = 0; for (let i = 0; i < a.length; i++) if (Math.abs(a[i] - c[i]) > 14) n++; return n / a.length; };
const rect = await p.evaluate(() => { const c = document.querySelector('canvas'); if (!c) return null; const r = c.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height, W: c.width, H: c.height }; });
const lines = [];
if (!rect) { console.log('FAIL: no <canvas> on the page'); process.exit(1); }
const { W, H } = rect, k = Math.max(1, Math.floor(W / 360)), m = 16 * k, dockH = 48 * k, dockY = H - 16 * k - dockH, pw = W - 2 * m;
const at = (fx, fy) => [rect.x + fx * rect.w / W, rect.y + fy * rect.h / H];
await p.screenshot({ path: `${out}/tap-0.jpg`, type: 'jpeg', quality: 55 });
let home = await shot(), opened = 0;
for (let i = 0; i < 5 && !crash; i++) {
  const [x, y] = at(m + (2 * i + 1) * pw / 10, dockY + dockH / 2);
  await p.mouse.click(x, y); await sleep(1000);
  const d = diff(home, await shot()), ok = d > 0.2;
  if (ok) opened++;
  lines.push(`${ok ? 'OK  ' : 'FAIL'} dock icon ${i + 1}: screen changed ${Math.round(d * 100)}% after the tap${ok ? '' : ' (no app opened)'}`);
  await p.screenshot({ path: `${out}/tap-${i + 1}.jpg`, type: 'jpeg', quality: 55 });
  await p.keyboard.press('Escape'); await sleep(1000);
  let back = diff(home, await shot());
  if (back > 0.2) {
    const [sx, sy] = at(W / 2, H - 10);
    await p.mouse.move(sx, sy); await p.mouse.down(); await p.mouse.move(sx, sy - rect.h * 0.4, { steps: 10 }); await p.mouse.up(); await sleep(1000);
    back = diff(home, await shot());
    lines.push(back > 0.2 ? `     FAIL: could not get back home (Escape and swipe up)` : `     (Escape did nothing; swipe up went home)`);
    if (back > 0.2) home = await shot();
  }
}
console.log(lines.join('\n'));
if (crash) console.log('\nCRASH: ' + crash);
console.log(`\n${opened}/5 dock apps opened.`);
console.log('\nBrowser console (last 40 lines):\n' + logs.slice(-40).join('\n'));
await b.close();
process.exit(crash || opened < 5 ? 1 : 0);
