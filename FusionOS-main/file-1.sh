cd <project root>
ls src/platform/shell.rs src/platform/apps.rs src/platform/apps/dream.rs src/platform/wasm.rs
grep -n "const DRAWER: \[DrawerApp; 12\]" src/platform/shell.rs
grep -n "Sheet::Enterprise" src/platform/shell.rs
grep -n "let activity = \*DREAM_ACTIVITY" src/platform/apps.rs
grep -n "dream_entry_count" src/platform/apps.rs src/platform/shell.rs
grep -n "FUSOSAV2" src/platform/wasm.rs