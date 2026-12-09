//! Scripted Force Shield check, run once from the wasm demo entry point.
//!
//! The sequence is fixed, so the log is deterministic: same coordinates, same
//! timestamps, same event kinds on every run. Each step feeds the container the
//! event the shell's gesture classifier delivers for that motion — `Event::Tap`
//! under the slop threshold, `Event::Swipe` past it — and prints the resulting
//! status and page, so the click/swipe decision is visible per step.

use crate::shell::{App, R};
use crate::ui::Event;
use crate::webapp::WebAppContainer;

/// The same 1080x2340 body the wasm demo renders.
const BODY: R = (0, 0, 1080, 2340);
/// Centre of the first content row (WhatsApp) in that body.
const ROW_0: (i32, i32) = (200, 400);
/// Centre of the second content row (Instagram).
const ROW_1: (i32, i32) = (200, 580);

/// True while the container reports that a tap actually opened the target.
fn clicked(status: &str) -> bool {
    status.starts_with("click: opened ")
}

fn step(out: &mut dyn FnMut(&str), label: &str, verdict: &str, c: &WebAppContainer) {
    out("[force-shield] ");
    out(label);
    out(" -> ");
    out(verdict);
    out(" | status: \"");
    out(c.status());
    out("\" | page: ");
    out(c.page());
    out("\n");
}

pub fn run(out: &mut dyn FnMut(&str)) {
    out("[force-shield] WebAppContainer, body 1080x2340, target WhatsApp\n");

    let mut c = WebAppContainer::new();
    let mut passed = 0;

    // A tap under the slop threshold is a click on the row it lands on.
    c.event(Event::Tap { x: ROW_0.0, y: ROW_0.1 }, BODY, 1_000);
    let ok = clicked(c.status()) && c.page() == "WhatsApp";
    passed += ok as u32;
    step(
        &mut *out,
        "step 1 tap(200,400)",
        if ok { "click fired" } else { "FAIL: no click" },
        &c,
    );

    // Movement past the slop threshold arrives as a swipe, never as a click.
    c.event(Event::Swipe { dx: 0, dy: 200 }, BODY, 2_000);
    let ok = !clicked(c.status()) && c.page() == "WhatsApp";
    passed += ok as u32;
    step(
        &mut *out,
        "step 2 swipe(dy=200)",
        if ok { "no click, no navigation" } else { "FAIL: the swipe clicked" },
        &c,
    );

    // A tap that belongs to the swipe that just ended is swallowed.
    c.event(Event::Tap { x: ROW_1.0, y: ROW_1.1 }, BODY, 2_100);
    let ok = !clicked(c.status()) && c.page() == "WhatsApp";
    passed += ok as u32;
    step(
        &mut *out,
        "step 3 tap(200,580) 100 ms after the swipe",
        if ok { "click suppressed, no navigation" } else { "FAIL: the swipe turned into a click" },
        &c,
    );

    // The veto is short: a later tap is a normal click again.
    c.event(Event::Tap { x: ROW_1.0, y: ROW_1.1 }, BODY, 4_000);
    let ok = clicked(c.status()) && c.page() == "Instagram";
    passed += ok as u32;
    step(
        &mut *out,
        "step 4 tap(200,580) 2000 ms after the swipe",
        if ok { "click fired again" } else { "FAIL: the veto never expired" },
        &c,
    );

    if passed == 4 {
        out("[force-shield] PASS 4/4\n");
    } else {
        out("[force-shield] FAIL - see the steps above\n");
    }
}

// The demo's only import (`web/index.html`): one log line to the page console.
#[cfg(target_arch = "wasm32")]
extern "C" {
    fn js_log(ptr: *const u8, len: usize);
}

/// wasm export called by `web/index.html` after `os_init()`.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn os_verify_force_shield() {
    let mut log = |s: &str| unsafe { js_log(s.as_ptr(), s.len()) };
    run(&mut log);
}