//! Bare-metal networking: VirtIO Ethernet, smoltcp TCP/IP, and plain HTTP.
//!
//! TLS is intentionally absent from A2 Commit 1. This low-level HTTP capability
//! does not relax the Browser's HTTPS-only navigation policy.

pub mod provider;
pub mod virtio_net;

pub use provider::NetworkProvider;

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetError {
    NotPresent,
    Unsupported,
    NoMemory,
    Device,
    Timeout,
    InvalidBuffer,
    InvalidUrl,
    UnsupportedScheme,
    Dns,
    Connect,
    Io,
    BadResponse,
    HttpStatus(u16),
    ResponseTooLarge,
}

/// Poll one future on the kernel's current single CPU. Network futures yield
/// between device polls; `hlt` lets the timer interrupt advance their bounded
/// deadlines instead of spinning forever when a peer stops responding.
pub fn block_on<F: Future>(future: F) -> F::Output {
    fn raw_waker() -> RawWaker {
        fn clone(_: *const ()) -> RawWaker {
            raw_waker()
        }
        fn no_op(_: *const ()) {}
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, no_op, no_op, no_op);
        RawWaker::new(core::ptr::null(), &VTABLE)
    }

    // SAFETY: the vtable functions never dereference the null context pointer;
    // cloning and dropping this no-op waker have no ownership side effects.
    let waker = unsafe { Waker::from_raw(raw_waker()) };
    let mut context = Context::from_waker(&waker);
    let mut future = future;
    // SAFETY: the stack future is never moved after this pinning operation and
    // remains alive until block_on returns or completes it.
    let mut future = unsafe { Pin::new_unchecked(&mut future) };
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => crate::hlt(),
        }
    }
}

pub(crate) struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Self::Output> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            Poll::Pending
        }
    }
}
