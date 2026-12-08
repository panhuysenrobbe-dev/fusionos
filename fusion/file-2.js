const cv = document.querySelector('canvas');
cv.style.touchAction = 'none';
function fb(e) {
  const r = cv.getBoundingClientRect();
  return [(e.clientX - r.left) * 1080 / r.width, (e.clientY - r.top) * 2340 / r.height];
}
cv.addEventListener('pointerdown', e => { const p = fb(e); fusionos_pointer(p[0], p[1], 1); });
cv.addEventListener('pointermove', e => { const p = fb(e); fusionos_pointer(p[0], p[1], 1); });
cv.addEventListener('pointerup', e => { const p = fb(e); fusionos_pointer(p[0], p[1], 0); });
cv.addEventListener('pointercancel', () => fusionos_pointer(0, 0, 0));
window.addEventListener('keydown', e => { if (e.key === 'Escape') fusionos_home(); });