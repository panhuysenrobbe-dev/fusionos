//! Bitmap-based physical frame allocator, driven by the real memory map.
//!
//! One bit per 4 KiB frame: 0 = free, 1 = used. Initialization is two-phase
//! (see memory/mod.rs for the orchestration):
//!
//!   Phase 1 (`init_bootstrap`): a static in-kernel bitmap covers the first
//!   256 MiB. It exists before any frame can be allocated, solving the
//!   chicken-and-egg problem of where the real bitmap itself should live.
//!
//!   Phase 2 (`init`): the real bitmap — sized for ALL of RAM — is allocated
//!   as a contiguous run of frames from the phase-1 allocator, then rebuilt
//!   from the memory map and accessed through the higher-half direct map.
//!
//! Why not keep Part 1's "bitmap right after _kernel_end"? Because the
//! bitmap's size scales with RAM, not with the kernel. A fixed offset from
//! the kernel end silently collides with reserved regions or runs past the
//! mapped area once the kernel image or the machine's memory grows. Taking
//! frames from the allocator guarantees the bitmap sits in known-available
//! RAM, wherever that happens to be.

pub const FRAME_SIZE: usize = 4096;

/// A physical memory frame (4 KiB aligned).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Frame {
    pub number: usize,
}

impl Frame {
    /// The frame containing the given physical address.
    pub const fn containing_address(address: usize) -> Frame {
        Frame { number: address / FRAME_SIZE }
    }

    /// Physical start address of this frame.
    pub const fn start_address(&self) -> usize {
        self.number * FRAME_SIZE
    }
}

pub struct BitmapFrameAllocator {
    bitmap: *mut u64,      // 64 frames per word
    frame_count: usize,    // total managed frames
    next_free_hint: usize, // first frame index worth scanning
    free_count: usize,
}

// The raw pointer is only ever dereferenced under the FRAME_ALLOCATOR
// spinlock in memory/mod.rs, so cross-thread Send is sound.
unsafe impl Send for BitmapFrameAllocator {}

impl BitmapFrameAllocator {
    /// Empty allocator for static initialization; must be initialized before use.
    pub const fn uninit() -> Self {
        Self {
            bitmap: core::ptr::null_mut(),
            frame_count: 0,
            next_free_hint: 0,
            free_count: 0,
        }
    }

    /// Initialize an early allocator with a caller-provided bitmap. Everything
    /// starts used; only complete frames inside `available` ranges are freed.
    /// Reservations are applied last because the kernel, boot protocol data,
    /// and firmware allocations often lie inside otherwise-available RAM.
    ///
    /// The input contains only available ranges: Multiboot and DTB backends
    /// perform their own protocol-specific filtering at the boot boundary.
    ///
    /// # Safety
    /// `bitmap` must point to `frame_count / 8` writable bytes (rounded up to
    /// 8) that nothing else uses for as long as the allocator is active.
    pub unsafe fn init_bootstrap<I>(
        &mut self,
        bitmap: *mut u64,
        frame_count: usize,
        available: I,
        reserved: &[(u64, u64)],
    ) where
        I: IntoIterator<Item = (u64, u64)>,
    {
        self.initialize(bitmap, frame_count, available, reserved);
    }

    /// Reinitialize the full allocator at a caller-selected bitmap address.
    /// On x86_64 this is the higher-half alias of the allocated physical
    /// bitmap; early AArch64 uses a static physical pointer until its MMU is
    /// enabled. The bitmap algorithm does not depend on either address model.
    ///
    /// # Safety
    /// `bitmap` must cover `bitmap_size(frame_count)` writable bytes reserved
    /// for the allocator's whole lifetime and be valid in the current address
    /// space. `available` and `reserved` use physical half-open byte ranges.
    pub unsafe fn init<I>(
        &mut self,
        bitmap: *mut u64,
        frame_count: usize,
        available: I,
        reserved: &[(u64, u64)],
    ) where
        I: IntoIterator<Item = (u64, u64)>,
    {
        self.initialize(bitmap, frame_count, available, reserved);
    }

    /// Shared architecture-neutral bitmap construction.
    ///
    /// # Safety
    /// The caller must uphold the selected public initializer's pointer
    /// contract. No protocol-specific memory-map types cross this boundary.
    unsafe fn initialize<I>(
        &mut self,
        bitmap: *mut u64,
        frame_count: usize,
        available: I,
        reserved: &[(u64, u64)],
    ) where
        I: IntoIterator<Item = (u64, u64)>,
    {
        self.bitmap = bitmap;
        self.frame_count = frame_count;
        self.mark_all_used();
        for (start, end) in available {
            self.mark_region_free(start, end);
        }
        // Re-reserve the kernel image, boot structures, firmware ranges, and
        // the bitmap itself after freeing RAM. Repeating a used bit is harmless.
        for &(start, end) in reserved {
            self.mark_region_used(start, end);
        }
        self.recount();
        self.next_free_hint = 0;
    }

    /// Allocate one 4 KiB frame. `None` means out of memory.
    pub fn alloc_frame(&mut self) -> Option<Frame> {
        if self.free_count == 0 {
            return None;
        }
        let start = self.next_free_hint;
        let mut frame_idx = start;
        loop {
            if !self.test_bit(frame_idx) {
                self.mark_used(frame_idx);
                self.free_count -= 1;
                self.next_free_hint = frame_idx + 1;
                return Some(Frame { number: frame_idx });
            }
            frame_idx += 1;
            if frame_idx >= self.frame_count {
                frame_idx = 0; // wrap around and keep scanning
            }
            if frame_idx == start {
                return None; // full circle: nothing free
            }
        }
    }

    /// Allocate a run of `frames` physically contiguous frames. O(n) bit
    /// scan — fine at boot time (this exists for the bitmap itself); a fast
    /// path (per-word run search) is a worthwhile later optimization.
    pub fn alloc_contiguous(&mut self, frames: usize) -> Option<Frame> {
        if frames == 0 || frames > self.free_count {
            return None;
        }
        let mut run_start = 0;
        let mut run_len = 0;
        for i in 0..self.frame_count {
            if self.test_bit(i) {
                run_len = 0;
            } else {
                if run_len == 0 {
                    run_start = i;
                }
                run_len += 1;
                if run_len == frames {
                    for f in run_start..run_start + frames {
                        self.mark_used(f);
                    }
                    self.free_count -= frames;
                    return Some(Frame { number: run_start });
                }
            }
        }
        None
    }

    /// Return a frame to the pool.
    pub fn dealloc_frame(&mut self, frame: Frame) {
        assert!(
            frame.number < self.frame_count,
            "frame {} is outside managed memory",
            frame.number
        );
        assert!(
            self.test_bit(frame.number),
            "double free of frame {}",
            frame.number
        );
        self.clear_bit(frame.number);
        self.free_count += 1;
        if frame.number < self.next_free_hint {
            self.next_free_hint = frame.number;
        }
    }

    pub fn free_frames(&self) -> usize {
        self.free_count
    }

    pub fn total_frames(&self) -> usize {
        self.frame_count
    }

    // -- region marking ------------------------------------------------------

    fn mark_all_used(&mut self) {
        let words = self.frame_count.div_ceil(64);
        // SAFETY: per the init contract, `bitmap` covers `words * 8` bytes.
        unsafe {
            for i in 0..words {
                core::ptr::write_volatile(self.bitmap.add(i), u64::MAX);
            }
        }
    }

    /// Free the frames *fully inside* `[start, end)`. A frame straddling a
    /// boundary stays used: it is partially outside the region.
    fn mark_region_free(&mut self, start: u64, end: u64) {
        let fs = FRAME_SIZE as u64;
        let first = start.div_ceil(fs) as usize;
        let last = (end / fs).min(self.frame_count as u64) as usize; // exclusive
        for f in first..last {
            self.clear_bit(f);
        }
    }

    /// Reserve every frame *touched* by `[start, end)`, even partially.
    fn mark_region_used(&mut self, start: u64, end: u64) {
        let fs = FRAME_SIZE as u64;
        let first = (start / fs) as usize;
        let last = end.div_ceil(fs).min(self.frame_count as u64) as usize; // exclusive
        for f in first..last {
            self.mark_used(f);
        }
    }

    /// Recompute free_count from the bitmap. O(n); called once per init, and
    /// it doubles as an internal consistency check.
    fn recount(&mut self) {
        let mut free = 0;
        for f in 0..self.frame_count {
            if !self.test_bit(f) {
                free += 1;
            }
        }
        self.free_count = free;
    }

    // -- bit helpers ----------------------------------------------------------

    fn test_bit(&self, frame: usize) -> bool {
        // SAFETY: frame < frame_count per the allocator's invariants.
        unsafe { (core::ptr::read_volatile(self.bitmap.add(frame / 64)) >> (frame % 64)) & 1 == 1 }
    }

    fn mark_used(&mut self, frame: usize) {
        // SAFETY: frame < frame_count per the allocator's invariants.
        unsafe {
            let word = self.bitmap.add(frame / 64);
            core::ptr::write_volatile(word, core::ptr::read_volatile(word) | (1 << (frame % 64)));
        }
    }

    fn clear_bit(&mut self, frame: usize) {
        // SAFETY: frame < frame_count per the allocator's invariants.
        unsafe {
            let word = self.bitmap.add(frame / 64);
            core::ptr::write_volatile(word, core::ptr::read_volatile(word) & !(1 << (frame % 64)));
        }
    }
}
