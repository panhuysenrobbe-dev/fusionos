# UPLOAD.md — land the corrected FusionOS tree on main

## Evidence this package is based on
- Latest failed run seen: https://github.com/panhuysenrobbe-dev/fusionos/actions/runs/48294289538
  "Conductor#21", commit `6d3b08b2ef0c0de6ca90ef6529ff54ebf5b73a6c`, head branch
  `conductor/j212-gmxg27n96`, "failed".
- Newest Conductor run fetched from the API:
  `"name": "Conductor"`, `"path": ".github/workflows/conductor.yml"`,
  `"repository": { "full_name": "panhuysenrobbe-dev/fusionos" }`.
  The workflow path of run 48294289538 itself was not fetched.
- `main` → `.github/workflows`: "Files (0 in .github/workflows)".
- How `/home/runner/work/fusionos/fusionos/FusionOS-main` is produced: not established.
  The supplied `.github/workflows/test.yml` contains only `- uses: actions/checkout@v4`
  and no `FusionOS-main` reference; the Makefile has none either.
- Write access: not established (API returned `"message": "Not Found"`).

## Not done in this environment
- No `cargo check` / `cargo build` (web wasm, riscv64): no shell available.
- No commit, no push, no Actions trigger or watched run.
- No archive of the tree.
- Makefile web edit NOT applied: the tracked Makefile is not proven to be the one the
  build uses, and this tree's Makefile has no `B64` line at all — it builds the web
  page with `python3 tools/embed_wasm.py`.
- `src/platform/shell.rs` in this package has no `strideas u32` token; `draw_sheet` reads
  `fn draw_sheet(&self, out: &mut [u32], stride: usize)`. If your copy still has the
  token, that is the line it must become.

## Steps (PowerShell, on the machine with push access)