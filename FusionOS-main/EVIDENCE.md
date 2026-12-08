# EVIDENCE — make web (FusionOS-main)

Status: **nothing here was executed.** No shell, cargo, node or Chrome exists in
this environment and `build/web/index.html` has not been generated. Every claim is
labelled "verified by reading <file>" or "to be verified by CI"; no output is quoted.

## 1. `web:` recipe (point 1) — verified by reading `FusionOS-main/Makefile`

Line numbers are counted in the Makefile snapshot supplied with the task; confirm
with `grep -n` in CI, as must the presence of the edit on `origin/main`.

| Line | Recipe line (long lines abbreviated) | Proves |
|---|---|---|
| 109 | `web:` | target |
| 110 | `$(CARGO) build --manifest-path web/Cargo.toml --release --target wasm32-unknown-unknown --target-dir target` | wasm build |
| 111 | `mkdir -p build/web` | output dir |
| 112 | `printf '%s\n' '<!doctype html>' … '<canvas id="screen" width="1080" height="2340" style="width:540px;height:1170px"></canvas>' '<script>' > build/web/index.html` | html from one `printf '%s\n'`, last line `<script>` |
| 113 | `printf '%s' 'const B64 = "' >> build/web/index.html` | **opener is a second, separate printf call**, format has no `\n` |
| 114 | `printf '\n' >> build/web/index.html` | opener line ends; blob starts on its own line |
| 115 | `base64 $(WEB_WASM) \| tr -d '\r\n' >> build/web/index.html` | **no CR/LF inside the JS string** |
| 116 | `printf '%s' '";' >> build/web/index.html` | closer on the blob's line |
| 117 | `printf '%s\n' 'const bin = …' … '</html>' >> build/web/index.html` | JS body (listeners below) |
| 118 | `grep -q 'const B64 = "$$' build/web/index.html` | **self-check still matches** (make `$$` → shell `$`; 113+114 emit exactly `const B64 = "` + EOL) |
| 119 | `@echo "make web: build/web/index.html written (B64 opener on its own line)"` | success line |

Pointer handling emitted on line 117 (wrapped; one physical line):
