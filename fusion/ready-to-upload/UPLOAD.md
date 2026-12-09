# Upload shell.rs (browser only)

## What the GitHub API says about `main`

`GET https://api.github.com/repos/panhuysenrobbe-dev/fusionos/git/trees/main?recursive=1`
(tree `d6b3b60c2c20cc39ecfbd0a893cc6d316ace6312`) returns exactly two blobs and
`"truncated": false`:

    "path": "Makefile"
    "path": "README.md"

- Paths named `shell.rs` on `main`: **none**.
- Workflow YAML under any `.github/workflows` folder on `main`: **none**.
- Makefiles on `main`: **one**, `Makefile` (repository root).

`raw.githubusercontent.com/panhuysenrobbe-dev/fusionos/main/src/platform/shell.rs` and
`.../main/.github/workflows/test.yml` return `404: Not Found`, which matches the tree.

## What that means for this fix

There is no shell source on `main` of this repository, so no real-file-versus-workspace
comparison is possible. The only `shell.rs` that exists is the workspace copy
`src/platform/shell.rs`; `ready-to-upload/shell.rs` is that file with the back-home fix
applied.

**No file on `main` of this repository needs to change for this fix.** Do not edit the
root `Makefile`: the obsolete B64/canvas change targets lines that are not in it.

## Before / after (workspace `src/platform/shell.rs`)

1. `Shell::event` — home first, before dock, overlay, sheet and keyboard dispatch.

   Before:

       if self.locked {
           self.lock_event(ev);
           return;
       }

       // The dock remains a launcher even when another state would normally

   After:

       if self.locked {
           self.lock_event(ev);
           return;
       }

       // Home first: an upward swipe returns from any app on every repetition,
       // before the dock, overlay, sheet and keyboard can consume it.
       if self.app.is_some() && matches!(ev, Event::Swipe { dir: Dir::Up, .. }) {
           self.go_home();
           return;
       }

       // The dock remains a launcher even when another state would normally

2. `Shell::event` — the now-unreachable app-only swipe arm is removed.

   Before:

       Event::Swipe { dir: Dir::Up, .. } if self.app.is_some() => self.go_home(),
       _ if self.app.is_some() => self.app_event(ev, now),

   After:

       _ if self.app.is_some() => self.app_event(ev, now),

3. `Shell::frame` — Escape and upward swipes reach the shell before `osk_event`.

   Before:

       while let Some(ev) = ui::pop_event() {
           if self.locked || !osk_event(ev) {
               self.event(ev, now);
           }
           self.apply_osk_keys();
       }

   After:

       while let Some(ev) = ui::pop_event() {
           let home = ev == Event::KeyDown(KEY_ESCAPE)
               || matches!(ev, Event::Swipe { dir: Dir::Up, .. });
           if self.locked || home || !osk_event(ev) {
               self.event(ev, now);
           }
           self.apply_osk_keys();
       }

4. New helper after `osk_hide_field`:

       /// Drop every queued key and any press still in flight, so returning Home
       /// never replays keystrokes that belonged to the screen that was open.
       pub fn osk_clear_pending() {
           let mut osk = OSK.lock();
           osk.pending = [None; OSK_QUEUE];
           osk.head = 0;
           osk.len = 0;
           osk.pressed = None;
           osk.feedback = None;
           osk.scale = SpringState::new(FIX_ONE, FIX_ONE, 0);
       }

5. `Shell::go_home` — idempotent, also clears pending OSK keys and the gesture start.

   Before:

       fn go_home(&mut self) {
           osk_hide();
           self.app = None;
           self.zoom = Spring::default();
           self.layer_dirty = false;
           self.overlay = Overlay::None;
           self.overlay_pos = 0;
           self.overlay_open = false;
           self.sheet = Sheet::None;
           self.sheet_pos = 0;
           self.sheet_open = false;
           self.pull = Pull::None;
           self.drag = None;
           self.pressed = None;
           self.typing = false;

   After:

       /// Return every transient surface to the same clean Home state. Safe to
       /// call repeatedly: each call leaves exactly the same state behind.
       fn go_home(&mut self) {
           osk_hide();
           osk_clear_pending();
           self.app = None;
           self.zoom = Spring::default();
           self.layer_dirty = false;
           self.overlay = Overlay::None;
           self.overlay_pos = 0;
           self.overlay_open = false;
           self.sheet = Sheet::None;
           self.sheet_pos = 0;
           self.sheet_open = false;
           self.pull = Pull::None;
           self.drag = None;
           self.pressed = None;
           self.start = (0, 0);
           self.typing = false;

## Steps, for the tree that actually contains `src/platform/shell.rs`

1. Open that repository on GitHub and switch the branch selector to `main`.
2. Open the folder `src`, then `platform`, then the file `shell.rs`.
3. Click the pencil icon (Edit this file).
4. Select all the editor content and delete it.
5. Paste the complete contents of `ready-to-upload/shell.rs`.
6. Scroll to "Commit changes", select "Commit directly to the `main` branch", write a
   short message, and click "Commit changes".

Nothing here was built, run, pushed or uploaded.