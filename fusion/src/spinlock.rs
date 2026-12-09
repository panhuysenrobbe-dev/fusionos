//! A minimal spinlock.
//!
//! fusionOS Part 1 is single-core, but interrupt handlers can preempt kernel
//! code at any time, so shared statics (VGA writer, frame allocator) still
//! need mutual exclusion. A full blocking mutex comes with the scheduler.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: SpinLock provides mutual exclusion via the AtomicBool, so &SpinLock<T>
// can be shared across threads iff T can be sent between them.
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(data: T) -> Self {
        SpinLock {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }

    /// Spin until the lock is acquired.
    pub fn lock(&self) -> SpinGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // Architecture spin hint: lowers power and avoids pipeline flushes.
            core::hint::spin_loop();
        }
        SpinGuard { lock: self }
    }
}

/// RAII guard: releases the lock on drop.
pub struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard exists only while the lock is held (acquire in
        // lock(), released in Drop), so this &T cannot alias a &mut T.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: same invariant as deref — exclusive access is guaranteed by
        // the held lock.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// IRQ-safe spinlock
// ---------------------------------------------------------------------------

/// Why the plain `SpinLock` is UNSAFE in interrupt context, even for short
/// critical sections: if a normal path holds lock L with interrupts enabled
/// and an IRQ fires, the handler preempts the holder ON THE SAME CPU. If the
/// handler (or anything it calls) tries to acquire L, it spins forever —
/// the holder it waits for is the very context it preempted, which can never
/// run again to release the lock. Single-CPU deadlock, no timing luck needed.
///
/// The fix is not "keep it short"; it is to make the critical section
/// uninterruptible. `IrqSpinLock` does that: save the architecture's local
/// interrupt state, mask interrupts, acquire; release, then restore the saved
/// state. Nested IRQ-off regions therefore stay masked — we restore, never
/// blindly enable.
///
/// Which lock where:
/// - `IrqSpinLock` for anything touched from BOTH IRQ handlers and normal
///   paths (the scheduler run queue, the tick counter, shared test state).
/// - Plain `SpinLock` stays where the "never taken from an IRQ handler"
///   invariant holds by construction (boot-only paths, the test harness).
///   It saves the interrupt-state round-trip on hot paths that don't need it.
pub struct IrqSpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: same reasoning as SpinLock — the AtomicBool provides mutual
// exclusion; the interrupt-mask window additionally excludes IRQ contenders.
unsafe impl<T: Send> Sync for IrqSpinLock<T> {}

impl<T> IrqSpinLock<T> {
    pub const fn new(data: T) -> Self {
        IrqSpinLock {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }

    /// Disable local interrupts, then spin until acquired. The returned guard
    /// restores the caller's previous interrupt state on drop.
    pub fn lock(&self) -> IrqGuard<'_, T> {
        let interrupt_state = crate::arch::save_and_disable_interrupts();
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        IrqGuard { lock: self, interrupt_state }
    }
}

/// RAII guard for `IrqSpinLock`: unlocks and restores interrupt state on drop.
pub struct IrqGuard<'a, T> {
    lock: &'a IrqSpinLock<T>,
    interrupt_state: crate::arch::InterruptState,
}

impl<T> Deref for IrqGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: guard exists only while the lock is held.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for IrqGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: exclusive access guaranteed by the held lock.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for IrqGuard<'_, T> {
    fn drop(&mut self) {
        // Release FIRST, then restore interrupts: enabling delivery while
        // still holding the lock would let an IRQ handler spin on it briefly.
        self.lock.locked.store(false, Ordering::Release);
        // SAFETY: the token came from this same logical CPU in lock(), and
        // guards restore their tokens in nested drop order.
        unsafe { crate::arch::restore_interrupts(self.interrupt_state) };
    }
}
