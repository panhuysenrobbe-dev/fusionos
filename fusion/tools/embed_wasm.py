"""Embed the compiled wasm demo into the browser page.

Usage: python3 tools/embed_wasm.py <wasm> <out.html>

Reads the .wasm file, base64-encodes it, and substitutes it for the
__WASM_BASE64__ placeholder in web/index.html; the result is written to
<out.html>, creating its parent directory if needed.

The page keeps the exact template line
    const WASM_B64 = "__WASM_BASE64__";
and the demo's only wasm import is env.js_log(ptr, len).
"""

import base64
import pathlib
import sys

PLACEHOLDER = "__WASM_BASE64__"
TEMPLATE = pathlib.Path(__file__).resolve().parents[1] / "web" / "index.html"


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: embed_wasm.py <wasm> <out.html>", file=sys.stderr)
        return 2

    data = base64.b64encode(pathlib.Path(sys.argv[1]).read_bytes()).decode("ascii")
    html = TEMPLATE.read_text(encoding="utf-8")

    out = pathlib.Path(sys.argv[2])
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(html.replace(PLACEHOLDER, data), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())