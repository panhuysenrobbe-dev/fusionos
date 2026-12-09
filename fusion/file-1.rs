/// Drop every queued key. A return to Home must not replay input into the
/// next screen.
fn osk_clear_pending() {
    let mut osk = OSK.lock();
    osk.pending = [None; OSK_QUEUE];
    osk.head = 0;
    osk.len = 0;
}