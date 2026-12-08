const r = canvas.getBoundingClientRect();
const fx = icon_cx;                  // framebuffer x already from hit-box source
const fy = icon_cy;                  // framebuffer y already from hit-box source
const clientX = r.left + fx * r.width / fusionos_width();
const clientY = r.top  + fy * r.height / fusionos_height();