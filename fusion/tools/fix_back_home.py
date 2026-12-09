#!/usr/bin/env python3
"""Apply the back-home fix to src/platform/shell.rs, then commit and push it."""

import argparse
import os
import subprocess
import sys

SHELL = "src/platform/shell.rs"
SELF = "tools/fix_back_home.py"
COMMIT = "Return to Home from every app on Escape and swipe-up"

# (a) early swipe-up home, right after the lock-screen return.
A_SEARCH = """        if self.locked {
            self.lock_event(ev);
            return;
        }

        // The dock remains a launcher even when another state would normally
"""
A_REPLACE = """        if self.locked {
            self.lock_event(ev);
            return;
        }

        // Escape and swipe-up always return Home before any other state or the
        // on-screen keyboard can swallow them.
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

        // The dock remains a launcher even when another state would normally
"""

# (b) the swipe-up arm the early return makes unreachable.
B_SEARCH = "            Event::Swipe { dir: Dir::Up, .. } if self.app.is_some() => self.go_home(),\n"

# (c) Escape and swipe-up reach the shell before the on-screen keyboard.
C_SEARCH = "            if self.locked || !osk_event(ev) {\n"
C_REPLACE = """            let home = ev == Event::KeyDown(KEY_ESCAPE) || matches!(ev, Event::Swipe { dir: Dir::Up, .. });
            if home || self.locked || !osk_event(ev) {
"""

# (d) helper that drops keys queued for a screen that is going away.
D_SEARCH = "pub fn osk_take_key() -> Option<(OskField, OskKey)> {\n"
D_REPLACE = """/// Drop every queued key so returning Home cannot deliver stale input to
/// whatever screen opens next.
fn osk_clear_pending() {
    let mut osk = OSK.lock();
    osk.pending = [None; OSK_QUEUE];
    osk.head = 0;
    osk.len = 0;
}

pub fn osk_take_key() -> Option<(OskField, OskKey)> {
"""

# (e) go_home resets every transient surface, including the OSK queue.
E_SEARCH = """    fn go_home(&mut self) {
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
        self.reply = false;
        self.key_focus = false;
        self.home_damage = Some(self.full());
        self.dirty = Some(self.full());
    }
"""
E_REPLACE = """    fn go_home(&mut self) {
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
        self.reply = false;
        self.key_focus = false;
        self.key_input.clear();
        self.home_damage = Some(self.full());
        self.dirty = Some(self.full());
    }
"""

EDITS = [
    ("a early swipe-up home", A_SEARCH, A_REPLACE, "|| self.key_focus)"),
    ("b drop unreachable swipe arm", B_SEARCH, "", ""),
    ("c event pump ordering", C_SEARCH, C_REPLACE, "if home || self.locked"),
    ("d osk_clear_pending helper", D_SEARCH, D_REPLACE, "fn osk_clear_pending()"),
    ("e go_home resets", E_SEARCH, E_REPLACE, "        osk_clear_pending();\n        self.app = None;"),
]


def say(kind, message):
    print("%s %s" % (kind, message), flush=True)


def fail(message):
    say("FAIL", message)
    sys.exit(1)


def git(root, *args):
    try:
        p = subprocess.run(["git"] + list(args), cwd=root, capture_output=True, text=True)
    except OSError as e:
        fail("cannot run git: %s" % e)
    for stream in (p.stdout, p.stderr):
        if stream.strip():
            print(stream.rstrip(), flush=True)
    return p.returncode, p.stdout + p.stderr


def repo_root():
    here = os.path.dirname(os.path.abspath(__file__))
    path = here
    while not os.path.isdir(os.path.join(path, ".git")):
        parent = os.path.dirname(path)
        if parent == path:
            fail("no .git directory above %s; run this script from inside the repo" % here)
        path = parent
    return path


def apply(text, label, search, replace, marker):
    if marker and marker in text:
        say("SKIP", label + ": already applied")
        return text
    count = text.count(search)
    if count == 0 and (replace == "" or replace in text):
        say("SKIP", label + ": already applied")
        return text
    if count != 1:
        fail("%s: search text matched %d times, expected exactly 1" % (label, count))
    say("OK", label)
    return text.replace(search, replace)


def read_lf(path):
    with open(path, "rb") as f:
        raw = f.read()
    text = raw.decode("utf-8")
    if text.startswith("\ufeff"):
        text = text[1:]
    return raw, text.replace("\r\n", "\n")


def check(label, ok):
    say("OK" if ok else "FAIL", "PASS: " + label)
    if not ok:
        sys.exit(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--branch", default="main")
    branch = parser.parse_args().branch

    root = repo_root()
    say("OK", "repo root " + root)
    target = os.path.join(root, SHELL.replace("/", os.sep))
    if not os.path.isfile(target):
        fail("missing " + SHELL)

    code, out = git(root, "rev-parse", "--abbrev-ref", "HEAD")
    current = out.strip()
    if code or current != branch:
        fail("on branch %r, expected %r" % (current, branch))
    say("OK", "branch " + current)

    code, status = git(root, "status", "--porcelain")
    if code:
        fail("git status failed")
    dirty = [line[3:].strip().split(" -> ")[-1] for line in status.splitlines() if line.strip()]
    others = [p for p in dirty if p not in (SHELL, SELF)]
    if others:
        fail("changes outside %s and %s: %s (nothing touched)" % (SHELL, SELF, ", ".join(others)))
    say("OK", "dirty paths allowed: %s" % (", ".join(dirty) or "clean tree"))

    code, out = git(root, "pull", "--ff-only")
    if code:
        fail("git pull --ff-only failed")
    say("SKIP" if "Already up to date" in out else "OK", "git pull --ff-only")

    raw, text = read_lf(target)
    say("OK", "read %s (%d bytes, %s)" % (SHELL, len(raw), "CRLF" if b"\r\n" in raw else "LF"))
    for label, search, replace, marker in EDITS:
        text = apply(text, label, search, replace, marker)
    if b"\r\n" in raw:
        text = text.replace("\n", "\r\n")
    with open(target, "wb") as f:
        f.write(text.encode("utf-8"))
    say("OK", "wrote " + SHELL)

    _, final = read_lf(target)
    start = final.find("fn go_home(&mut self) {")
    body = final[start:final.find("\n    }", start)] if start >= 0 else ""
    check("go_home calls osk_clear_pending()", "osk_clear_pending()" in body)
    check("dead swipe arm removed",
          "Event::Swipe { dir: Dir::Up, .. } if self.app.is_some() =>" not in final)
    check("one osk_clear_pending helper", final.count("fn osk_clear_pending") == 1)
    check("KEY_ESCAPE still present", "KEY_ESCAPE" in final)

    code, _ = git(root, "add", "--", SHELL, SELF)
    if code:
        fail("git add failed")
    say("OK", "git add %s %s" % (SHELL, SELF))

    code, _ = git(root, "diff", "--cached", "--quiet")
    if code == 0:
        say("SKIP", "nothing staged; commit and push skipped")
        return 0

    code, _ = git(root, "commit", "-m", COMMIT)
    if code:
        fail("git commit failed")
    say("OK", "git commit")

    code, _ = git(root, "push", "origin", branch)
    if code:
        say("FAIL", "git push failed; run this yourself from " + root + ":")
        print("git push origin " + branch, flush=True)
        return 1
    say("OK", "git push origin " + branch)

    git(root, "log", "-1", "--oneline")
    git(root, "diff", "--stat", "HEAD~1", "HEAD")
    say("OK", "all steps passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())