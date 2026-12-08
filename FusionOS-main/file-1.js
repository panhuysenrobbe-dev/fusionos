  canvas.style.touchAction = "none";
  window.addEventListener("resize", function () { fit(); x.fusionos_resize(canvas.width, canvas.height); });
  function sendPointer(e, phase) {
    const r = canvas.getBoundingClientRect();
    const FW = x.fusionos_width();
    const FH = x.fusionos_height();
    const fx = Math.min(Math.max(Math.round((e.clientX - r.left) * (FW / r.width)), 0), FW - 1);
    const fy = Math.min(Math.max(Math.round((e.clientY - r.top) * (FH / r.height)), 0), FH - 1);
    console.log("[ptr]", phase, e.clientX, e.clientY, "->", fx, fy);
    x.fusionos_pointer(fx, fy, phase);
  }
  canvas.addEventListener("pointerdown", function (e) { e.preventDefault(); sendPointer(e, 1); }, { passive: false });
  canvas.addEventListener("pointermove", function (e) { sendPointer(e, 2); }, { passive: false });
  canvas.addEventListener("pointerup", function (e) { sendPointer(e, 0); }, { passive: false });
  canvas.addEventListener("pointercancel", function (e) { sendPointer(e, 0); }, { passive: false });