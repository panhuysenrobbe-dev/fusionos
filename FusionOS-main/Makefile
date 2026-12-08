CARGO ?= cargo
WEB_WASM ?= target/wasm32-unknown-unknown/release/fusionos_web.wasm

.PHONY: web

web:
	$(CARGO) build --manifest-path web/Cargo.toml --release --target wasm32-unknown-unknown --target-dir target
	mkdir -p build/web
	printf '%s\n' '<!doctype html>' '<html>' '<head>' '<meta charset="utf-8">' '<title>FusionOS web demo</title>' '</head>' '<body>' '<canvas id="screen" width="1080" height="2340" style="width:540px;height:1170px"></canvas>' '<script>' > build/web/index.html
	printf '%s' 'const B64 = "' >> build/web/index.html
	printf '\n' >> build/web/index.html
	base64 $(WEB_WASM) | tr -d '\r\n' >> build/web/index.html
	printf '%s' '";' >> build/web/index.html
	printf '%s\n' 'const bin = Uint8Array.from(atob(B64), c => c.charCodeAt(0));' 'WebAssembly.instantiate(bin, {}).then(({ instance }) => {' '  const x = instance.exports;' '  const canvas = document.getElementById("screen");' '  const ctx = canvas.getContext("2d");' '  x.fusionos_init(1080, 2340);' '  const W = x.fusionos_width();' '  const H = x.fusionos_height();' '  canvas.width = W;' '  canvas.height = H;' '  const img = ctx.createImageData(W, H);' '  const dst = img.data;' '  const n = W * H * 4;' '  function send(e, phase) {' '    e.preventDefault();' '    const r = canvas.getBoundingClientRect();' '    if (r.width === 0 || r.height === 0) return;' '    const px = Math.round((e.clientX - r.left) * (x.fusionos_width() / r.width));' '    const py = Math.round((e.clientY - r.top) * (x.fusionos_height() / r.height));' '    x.fusionos_pointer(px, py, phase);' '  }' '  canvas.addEventListener("pointerdown", e => send(e, 1));' '  canvas.addEventListener("pointermove", e => send(e, 2));' '  canvas.addEventListener("pointerup", e => send(e, 3));' '  canvas.addEventListener("pointercancel", e => send(e, 4));' '  let last = performance.now();' '  function frame(now) {' '    x.fusionos_tick(Math.max(0, Math.round(now - last)));' '    last = now;' '    const src = new Uint8Array(x.memory.buffer, x.fusionos_frame(), n);' '    for (let i = 0; i < n; i += 4) {' '      dst[i] = src[i + 2];' '      dst[i + 1] = src[i + 1];' '      dst[i + 2] = src[i];' '      dst[i + 3] = 255;' '    }' '    ctx.putImageData(img, 0, 0);' '    requestAnimationFrame(frame);' '  }' '  requestAnimationFrame(frame);' '});' '</script>' '</body>' '</html>' >> build/web/index.html
	grep -q 'const B64 = "$$' build/web/index.html
	@echo "make web: build/web/index.html written (B64 opener on its own line)"