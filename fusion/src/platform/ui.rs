//! The only platform surface the UI layer may use: time, a lock, an event
//! queue and a framebuffer target. Allocation goes through `alloc`.
//! x86_64 maps onto the existing IrqSpinLock and PIT timer; wasm32 and
//! riscv64 are single-threaded (re-entry panics instead of deadlocking).

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Dominant direction of a finished gesture. `None` means the pointer never
/// left the slop radius, i.e. the gesture was a tap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    None,
    Up,
    Down,
    Left,
    Right,
}

/// Total displacement in pixels below which a gesture is still a tap.
pub const SLOP: i32 = 10;

impl Dir {
    /// Classifies total displacement, so a backend only reports dx/dy.
    pub fn of(dx: i32, dy: i32) -> Dir {
        if dx.abs() <= SLOP && dy.abs() <= SLOP {
            return Dir::None;
        }
        if dx.abs() >= dy.abs() {
            return if dx < 0 { Dir::Left } else { Dir::Right };
        }
        if dy < 0 { Dir::Up } else { Dir::Down }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Pointer down at (x, y). Same payload as `DragStart`; kept so touch
    /// backends that only report presses still work.
    Tap { x: i32, y: i32 },
    /// Pointer down: origin of the deltas carried by `Drag` and `Release`.
    DragStart { x: i32, y: i32 },
    /// Pointer moved to (x, y); dx/dy are the displacement since `DragStart`.
    Drag { x: i32, y: i32, dx: i32, dy: i32 },
    /// Pointer up; dx/dy are the total displacement, `dir` the winner.
    Release { dx: i32, dy: i32, dir: Dir },
    /// A completed non-tap gesture. (x, y) is its origin and y2 its final
    /// vertical coordinate; dx/dy and `dir` describe the whole displacement.
    Swipe { x: i32, y: i32, y2: i32, dx: i32, dy: i32, dir: Dir },
    KeyDown(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct FrameTarget {
    pub base: usize,
    pub width: usize,
    pub height: usize,
    /// Bytes per scanline.
    pub stride: usize,
}

static LAST_DIRTY: Lock<[i32; 4]> = Lock::new([0; 4]);

impl FrameTarget {
    pub fn set_dirty(&self, rect: [i32; 4]) {
        *LAST_DIRTY.lock() = rect;
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn dirty_ptr() -> *const i32 {
        LAST_DIRTY.lock().as_ptr()
    }
}

#[cfg(target_arch = "x86_64")]
pub type Lock<T> = crate::spinlock::IrqSpinLock<T>;

#[cfg(target_arch = "x86_64")]
pub fn now_ms() -> u64 {
    crate::timer::uptime_ms()
}

#[cfg(not(target_arch = "x86_64"))]
static NOW_MS: AtomicU64 = AtomicU64::new(0);

/// wasm32: set from JS each frame. riscv64: set from mcycle by the boot code.
#[cfg(not(target_arch = "x86_64"))]
pub fn set_now_ms(ms: u64) {
    NOW_MS.store(ms, Ordering::Relaxed);
}

#[cfg(not(target_arch = "x86_64"))]
pub fn now_ms() -> u64 {
    NOW_MS.load(Ordering::Relaxed)
}

#[cfg(not(target_arch = "x86_64"))]
pub struct Lock<T> {
    held: AtomicBool,
    data: UnsafeCell<T>,
}

#[cfg(not(target_arch = "x86_64"))]
unsafe impl<T: Send> Sync for Lock<T> {}

#[cfg(not(target_arch = "x86_64"))]
impl<T> Lock<T> {
    pub const fn new(data: T) -> Self {
        Lock { held: AtomicBool::new(false), data: UnsafeCell::new(data) }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        assert!(!self.held.swap(true, Ordering::Acquire), "ui::Lock re-entered");
        Guard { lock: self }
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
}

#[cfg(not(target_arch = "x86_64"))]
impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

#[cfg(not(target_arch = "x86_64"))]
impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

#[cfg(not(target_arch = "x86_64"))]
impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.lock.held.store(false, Ordering::Release);
    }
}

const QLEN: usize = 32;

struct Queue {
    buf: [Option<Event>; QLEN],
    head: usize,
    len: usize,
}

static EVENTS: Lock<Queue> = Lock::new(Queue { buf: [None; QLEN], head: 0, len: 0 });

/// Returns false (event dropped) when the queue is full.
pub fn push_event(ev: Event) -> bool {
    let mut q = EVENTS.lock();
    if q.len == QLEN {
        return false;
    }
    let i = (q.head + q.len) % QLEN;
    q.buf[i] = Some(ev);
    q.len += 1;
    true
}

pub fn pop_event() -> Option<Event> {
    let mut q = EVENTS.lock();
    if q.len == 0 {
        return None;
    }
    let h = q.head;
    let ev = q.buf[h].take();
    q.head = (q.head + 1) % QLEN;
    q.len -= 1;
    ev
}