#!/usr/bin/env python3
"""Usage: python3 web/capture_panel.py [--out panel.png] [--browser PATH]

Screenshots the wasm demo with headless Chromium; run `make web` first.

panel.png is the demo screen at capture time - the Web App Container when it is
open (drawer -> Web Apps), Home otherwise. The Force Shield sequence runs once
on load, so its per-step outcome always lands in build/web/console.txt.
"""
import argparse
import os
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PAGE = os.path.join(ROOT, "build", "web", "index.html")
LOG = os.path.join(ROOT, "build", "web", "console.txt")


def browser() -> str:
    for name in ("chromium", "chromium-browser", "google-chrome", "google-chrome-stable"):
        path = shutil.which(name)
        if path:
            return path
    sys.exit("no chromium/google-chrome found on PATH")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(ROOT, "panel.png"))
    ap.add_argument("--browser", default=None)
    args = ap.parse_args()

    if not os.path.exists(PAGE):
        sys.exit(f"{PAGE} missing - run `make web` first")
    out = os.path.abspath(args.out)

    cmd = [
        args.browser or browser(),
        "--headless",
        "--disable-gpu",
        "--no-sandbox",
        "--hide-scrollbars",
        "--window-size=1080,2340",
        "--virtual-time-budget=5000",
        "--enable-logging=stderr",
        "--v=0",
        f"--screenshot={out}",
        "file://" + PAGE,
    ]
    res = subprocess.run(cmd, capture_output=True, text=True)

    lines = [l for l in res.stderr.splitlines() if "CONSOLE" in l or "force-shield" in l]
    os.makedirs(os.path.dirname(LOG), exist_ok=True)
    with open(LOG, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    for line in lines:
        print(line)

    if res.returncode != 0:
        sys.exit(f"{cmd[0]} exited {res.returncode}")
    print("wrote", out, "and", LOG)


main()