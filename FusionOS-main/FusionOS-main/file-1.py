"""Embed the built wasm module into the browser demo page.

    python3 tools/embed_wasm.py <wasm> <out.html>

Reads web/index.html, replaces the __WASM_BASE64__ placeholder with the
base64-encoded wasm binary, and writes the result to <out.html>.
"""

import base64
import pathlib
import sys

TEMPLATE = pathlib.Path(__file__).resolve().parent.parent / "web" / "index.html"
PLACEHOLDER = "__WASM_BASE64__"


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: embed_wasm.py <wasm> <out.html>")
    wasm = pathlib.Path(sys.argv[1])
    out = pathlib.Path(sys.argv[2])
    if not wasm.is_file():
        sys.exit(f"wasm not found: {wasm}")
    html = TEMPLATE.read_text()
    if PLACEHOLDER not in html:
        sys.exit(f"{TEMPLATE} has no {PLACEHOLDER} placeholder")
    html = html.replace(PLACEHOLDER, base64.b64encode(wasm.read_bytes()).decode())
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(html)
    print(f"embedded {wasm.stat().st_size} bytes into {out}")


if __name__ == "__main__":
    main()