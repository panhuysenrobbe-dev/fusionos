
`embed_wasm.py` now aborts with a clear message if that call is missing, so `make web` cannot silently produce a page without it.

**Behaviour**
- `os_set_wall_clock` stores the wall time and the monotonic time at that moment. `wall_ms()` returns the stored wall time plus the elapsed monotonic time since then.
- Before the clock is set, `wall_ms()` returns the monotonic value.
- `os_wall_ms()` is exported so JS can read the time source.
- `wall_ms()` assumes `ui::now_ms()` returns the value last passed to `ui::set_now_ms`, with the same epoch as `time_ms`. I did not see `ui.rs`, so this is unconfirmed.
- To make the home clock show real time, the home clock code must call `wall_ms()` instead of its fixed time. That code is still x86-only and was not touched here.

**riscv64:** no changes. It keeps the fixed time source and no real clock, and the wasm code is cfg-gated away from it.

**Makefile:** no changes. `make web` already builds the wasm and runs `embed_wasm.py` to write `build/web/index.html`, and the other targets are untouched. `make run`, `make run-phone` and `make rv64-sim` are therefore not affected by this change.

**Commands I could not run:** I have no shell or toolchain in this session, so none of these were run:
- `cargo build --release --target wasm32-unknown-unknown`
- `make web`
- `make rv64-sim` under Verilator, so there is no cycle count, BOOT OK line or exit code to quote
- `make run` and `make run-phone`

Everything above, including `ui::now_ms` being `pub` and returning `u64`, is untested, since the project has not compiled on any target yet.

### t4: Merge and final report (by GPT-6.2 Astra)
## 1. Files

| File | Status | Purpose |
|---|---|---|
| `src/arch/riscv64/fb.rs` | changed (edit block from t1) | Drawing primitives made `pub`. Adds `HomeLayout`/`home_layout` for drawing and hit-testing, and `draw_home_ui(time, date, prompt, active)`. `draw_home` keeps the fixed text, so riscv64 draws the same pixels with no allocation. |
| `src/platform/shell.rs` | new, **incomplete as received** | Event dispatch, home/app navigation with slide, prompt input mode, ripples, dirty-rect composition, wall-clock helpers. |
| `src/platform/apps.rs` | new (t2) | Settings, Notes, Calculator, Clock and Terminal behind `shell::App`. |
| `src/platform/wasm.rs` | changed (t3) | `os_set_wall_clock(f64)`, `os_wall_ms() -> f64`, internal `wall_ms()`. |
| `tools/embed_wasm.py` | changed (t3) | Aborts if `index.html` lacks `os_set_wall_clock`. |
| `web/index.html` | changed (full file below) | Calls `os_set_wall_clock(Date.now())` before `os_init`. Sends real characters for typing. Maps Enter/Backspace/Escape to 13/8/27. |
| `Makefile`, `Cargo.toml`, `web/Cargo.toml` | unchanged | `make web`, `make run`, `make run-phone` and `make rv64-sim` need no edit. |

Edit blocks for `fb.rs`, `wasm.rs` and `embed_wasm.py` are exactly as delivered by the earlier steps. `apps.rs` is exactly as delivered.

### `src/platform/shell.rs`
The output I received was cut off in the middle of `clock_text`. Everything after `MONTHS[((mp + 2) % ` is missing. That includes the shell state, `event`/`frame` entry points, slide and ripple logic, and the app dispatch. I cannot reconstruct it without inventing code, so the file must be re-emitted in full. The visible part defines:
- `KEY_BACKSPACE=8`, `KEY_ENTER=13`, `KEY_ESCAPE=27`
- `APP_NAMES`
- the `App` trait
- `set_wall_clock(epoch_ms, east_min)`
- `wall_ms()`

## 2. Complete `web/index.html`
