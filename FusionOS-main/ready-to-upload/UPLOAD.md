# Upload

- Upload this file only: `src/platform/shell.rs` (paste into GitHub's editor for that path).
- Destination repository: **not determined by the workflow/Makefile evidence** — no step in
  `.github/workflows/test.yml`, `github/workflows/test.yml` or the root `Makefile` names a
  repository, URL, release asset or artifact that yields `/home/runner/work/fusionos/fusionos/FusionOS-main`.
  It must land in whichever repository that Action checks out; confirm from the failing run's
  "Set up job" log before uploading.
- The uploaded copy must be byte-identical to the workspace `src/platform/shell.rs`
  (`stride as u32` in `draw_sheet`, back-home fix intact).
- Nothing has been pushed and no credentialed upload was attempted.