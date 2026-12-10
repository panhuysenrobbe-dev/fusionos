# Web App Container - verification

## What runs

`src/platform/webapp_verify.rs` drives one `WebAppContainer` through a fixed
sequence of shell events. It is exported as `os_verify_force_shield`, called
once from `web/index.html` right after `os_init()`, and prints through the
demo's existing `js_log` import (page console / `build/web/console.txt`).

Coordinates target the 1080x2340 body the demo renders and every step uses a
fixed timestamp, so the log is identical on every run.

| step | input | expected |
|---|---|---|
| 1 | tap on the WhatsApp row (200,400) | click fires, target WhatsApp |
| 2 | swipe dy=200 | treated as a swipe: no click, page unchanged |
| 3 | tap on the Instagram row 100 ms after the swipe | click suppressed, page unchanged |
| 4 | the same tap 2000 ms after the swipe | click fires again, target Instagram |

Step 3 is the Force Shield: the tap that lands in the tail of a swipe can never
turn that swipe into a click or a navigation.

## Expected output (verbatim)