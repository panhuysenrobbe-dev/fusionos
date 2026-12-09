# Upload shell.rs (browser only)

## Observed — GitHub API, branch `main` of `panhuysenrobbe-dev/fusionos`

`GET https://api.github.com/repos/panhuysenrobbe-dev/fusionos/git/trees/main?recursive=1`

- tree sha `d6b3b60c2c20cc39ecfbd0a893cc6d316ace6312`, `"truncated": false`
- exactly two blobs:

| path | sha | size |
|---|---|---|
| `Makefile` | `5f0abf85303c0e62a7c1de9c8040e9685c410415` | 24889 |
| `README.md` | `638f0a4f32d15aec95d37b3b23dc74dc163afe65` | 81 |

- `https://raw.githubusercontent.com/panhuysenrobbe-dev/fusionos/main/Makefile` → loads.
- `https://raw.githubusercontent.com/panhuysenrobbe-dev/fusionos/main/src/platform/shell.rs` → `404: Not Found`.
- `https://raw.githubusercontent.com/panhuysenrobbe-dev/fusionos/main/.github/workflows/test.yml` → `404: Not Found`.
- Literal paths on `main`: shell source — **none**; Makefiles — one, `Makefile`; workflow files — **none**.
- The `main` `Makefile` names `web/Cargo.toml`, `tools/embed_wasm.py`, `boot/boot.asm`, `src/arch/aarch64/boot.s`, `scripts/*.py`, `linker-rv64.ld` — none of these paths exist in the `main` tree.

## Not observed

- No shell source exists on `main` of this repository, so no file could be fetched from `main` to base the fix on. The fix below is applied to the shell source held in this workspace, not to a file fetched from `main`.
- The tree CI actually builds (`github.com/fusionos/fusionos`, `/home/runner/work/fusionos/fusionos/FusionOS-main`) was not fetched; its path layout is unverified.
- Nothing was built, run, pushed or verified. No compiler, no simulator, no test output.

## The artifact

`src/platform/shell.rs` — the path the web build compiles, per the workspace module chain
`web/Cargo.toml` (`[lib] path = "../src/platform/wasm.rs"`) → `#[path = "shell.rs"] mod shell;`.

That file already carries the back-home fix; it is the file to paste. Do **not** paste
`ready-to-upload/shell.rs`: it is an older variant and its `draw_sheet` contains
`strideas u32`, which is not valid Rust.

## What the file does

1. `Shell::event` — after the locked check and before dock / overlay / sheet / keyboard dispatch:

       if matches!(ev, Event::Swipe { dir: Dir::Up, .. })
           && (self.app.is_some()
               || self.overlay != Overlay::None
               || self.sheet != Sheet::None
               || osk_is_open()
               || self.drag.is_some()
               || self.pressed.is_some()
               || self.typing
               || self.reply
               || self.key_focus)
       {
           self.go_home();
           return;
       }

2. The now-unreachable arm `Event::Swipe { dir: Dir::Up, .. } if self.app.is_some() => self.go_home()` is gone.

3. `Shell::frame` — Escape and upward swipes reach the shell before `osk_event` can swallow them:

       let home = ev == Event::KeyDown(KEY_ESCAPE) || matches!(ev, Event::Swipe { dir: Dir::Up, .. });
       if home || self.locked || !osk_event(ev) {
           self.event(ev, now);
       }

4. New helper `osk_clear_pending()` drops every queued key before `osk_take_key`.

5. `Shell::go_home` is idempotent: it calls `osk_hide()` and `osk_clear_pending()`, then resets app, zoom spring, layer_dirty, overlay, sheet, pull, drag, pressed, start, typing, reply, key_focus, key_input, and sets full-screen `home_damage` and `dirty`.

The fix adds no `unsafe`, no `unwrap`/`expect`/panic path and no colour literal.

## Browser steps — for the tree that actually contains `src/platform/shell.rs`

1. Open that repository on GitHub and select branch `main`.
2. Open `src` → `platform` → `shell.rs`.
3. Click the pencil icon (Edit this file).
4. Ctrl+A, then paste the complete contents of `src/platform/shell.rs` from this workspace.
5. Scroll to "Commit changes", choose "Commit directly to the `main` branch", write a short message.
6. Click "Commit changes".

## No change needed on `panhuysenrobbe-dev/fusionos`

`main` there holds only `Makefile` and `README.md`; neither is the shell. Do not edit the root
`Makefile`: its B64/canvas targets are not present in it.