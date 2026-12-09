//! Kernel heap: dynamic memory for the kernel itself.
//!
//! Two allocators, in teaching order:
//!
//! 1. `BumpAllocator` — O(1), never frees. Correct by construction, which is
//!    exactly what you want while the rest of memory management is still
//!    coming up. It leaks every allocation by design, so it is only a
//!    bootstrap device and a test fixture — not the kernel allocator.
//!
//! 2. `FreeListAllocator` — the real one, registered as `#[global_allocator]`
//!    so `Box`, `Vec`, `String` from the `alloc` crate work in the kernel.
//!    Address-sorted free list, first-fit search, block splitting, and
//!    coalescing of adjacent free blocks on deallocation.
//!
//! Why free-list and not a slab allocator? Slabs win when allocation sizes
//! cluster around fixed object types. At this stage the heap serves arbitrary
//! `Layout`s from `alloc` (Vec growth, Strings, one-off structs); a
//! size-agnostic free list with coalescing handles that with far less code
//! than a network of slab caches. Slabs for hot fixed-size kernel objects
//! (task structs, IPC endpoints) are a later optimization.
//!
//! Region layout: the heap occupies [HEAP_START, HEAP_START + HEAP_MAX_SIZE)
//! in virtual space. Only the beginning is backed by frames at first; the
//! allocator maps fresh frames as it grows. The page immediately after
//! HEAP_MAX_SIZE is never mapped — a natural guard page: a heap overflow bug
//! page-faults there instead of silently corrupting whatever comes next.

use super::frame_allocator::FRAME_SIZE;
use crate::arch::x86_64::paging::{Mapper, PageFlags, PhysAddr, VirtAddr};
use super::FRAME_ALLOCATOR;
use crate::spinlock::SpinLock;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

pub const HEAP_START: u64 = 0xFFFF_9000_0000_0000; // PML4 slot 288
/// Virtual size cap. Growth past this returns null -> alloc error. The first
/// page beyond it is the unmapped guard page.
pub const HEAP_MAX_SIZE: usize = 16 * 1024 * 1024; // 16 MiB
const HEAP_INITIAL_SIZE: usize = 64 * 1024;
const HEAP_GROW_STEP: usize = 64 * 1024;

/// Block header size in bytes: magic (u32) + state (u32) + size (u64).
pub const HEADER_SIZE: usize = 16;
const BLOCK_ALIGN: usize = 16;
/// Smallest block we will split off: header + free-list link + slack.
const MIN_BLOCK_SIZE: usize = 32;
const MAGIC_USED: u32 = 0xB10C_A11C;
const MAGIC_FREE: u32 = 0xFEEE_EEEE;

// ---------------------------------------------------------------------------
// Block layout
//
//   used block:  [ header: magic=USED | size ] [ user payload ... ]
//   free block:  [ header: magic=FREE | size ] [ next: *mut FreeBlock ] [ .. ]
//
// `size` covers header + payload, always a multiple of BLOCK_ALIGN. The
// header sits IMMEDIATELY before the user pointer, so dealloc can always
// find it — including for over-aligned allocations, where the header is not
// at the start of the block it was carved from (the leftover becomes a
// front fragment on the free list).
// ---------------------------------------------------------------------------

#[repr(C)]
struct BlockHeader {
    magic: u32,
    state: u32,
    size: usize, // header + payload, BLOCK_ALIGN-aligned
}

/// Free-list link, stored in the body of a free block (free memory is ours).
struct FreeBlock {
    next: *mut FreeBlock,
}

// ---------------------------------------------------------------------------
// Bump allocator (bootstrap teaching implementation)
// ---------------------------------------------------------------------------

/// Hands out memory by advancing a pointer; `dealloc` is a no-op. Used to
/// bootstrap — and in self-tests — never as the global allocator.
pub struct BumpAllocator {
    start: usize,
    end: usize,
    next: usize,
    allocation_count: usize,
}

impl BumpAllocator {
    pub const fn new() -> Self {
        BumpAllocator { start: 0, end: 0, next: 0, allocation_count: 0 }
    }

    /// # Safety
    /// `[start, start + size)` must be writable memory owned by this allocator.
    pub unsafe fn init(&mut self, start: usize, size: usize) {
        self.start = start;
        self.end = start + size;
        self.next = start;
        self.allocation_count = 0;
    }

    pub fn alloc(&mut self, size: usize, align: usize) -> *mut u8 {
        let alloc_start = super::align_up(self.next, align);
        let alloc_end = alloc_start.saturating_add(size);
        if alloc_end > self.end {
            return ptr::null_mut();
        }
        self.next = alloc_end;
        self.allocation_count += 1;
        alloc_start as *mut u8
    }

    pub fn allocations(&self) -> usize {
        self.allocation_count
    }
}

// ---------------------------------------------------------------------------
// Free-list allocator
// ---------------------------------------------------------------------------

pub struct FreeListAllocator {
    heap_end: usize, // end of the currently *mapped* heap region
    free_head: *mut FreeBlock, // address-sorted singly linked list
    used_bytes: usize, // sum of live payload sizes (leak accounting)
    initialized: bool,
}

// Raw free-list pointers are only dereferenced under the HEAP spinlock.
unsafe impl Send for FreeListAllocator {}

impl FreeListAllocator {
    pub const fn new() -> Self {
        FreeListAllocator {
            heap_end: HEAP_START as usize,
            free_head: ptr::null_mut(),
            used_bytes: 0,
            initialized: false,
        }
    }

    /// Create the initial free block over an already-mapped region.
    ///
    /// # Safety
    /// `[HEAP_START, HEAP_START + initial_size)` must be mapped writable and
    /// owned exclusively by the heap.
    unsafe fn init(&mut self, initial_size: usize) {
        // SAFETY: per the init contract, the region is mapped and ours.
        unsafe {
            write_header(HEAP_START as usize, initial_size, MAGIC_FREE);
            (*(HEAP_START as *mut FreeBlock)).next = ptr::null_mut();
        }
        self.free_head = HEAP_START as *mut FreeBlock;
        self.heap_end = (HEAP_START as usize) + initial_size;
        self.initialized = true;
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// First-fit allocation. Returns null only if growing the heap failed.
    fn alloc_block(&mut self, size: usize, align: usize) -> *mut u8 {
        let align = align.max(BLOCK_ALIGN);
        let mut prev: *mut FreeBlock = ptr::null_mut();
        let mut cur = self.free_head;

        while !cur.is_null() {
            let block_start = cur as usize;
            // SAFETY: free-list nodes always point at valid free blocks.
            let (block_size, next) = unsafe {
                ((*(cur as *const BlockHeader)).size, (*cur).next)
            };
            let block_end = block_start + block_size;

            // User pointer aligned to `align`; header immediately before it.
            let user = super::align_up(block_start + HEADER_SIZE, align);
            let header_addr = user - HEADER_SIZE;
            let back_start = super::align_up(user + size, BLOCK_ALIGN);

            if back_start <= block_end {
                let front_size = header_addr - block_start;
                let back_size = block_end - back_start;

                // Unlink `cur` from the free list.
                if prev.is_null() {
                    self.free_head = next;
                } else {
                    // SAFETY: `prev` is a valid free block we just walked past.
                    unsafe { (*prev).next = next };
                }

                // Front fragment: if it's big enough to be useful it goes back
                // on the free list; otherwise the bytes become internal slack
                // inside the allocated block (bounded by MIN_BLOCK_SIZE + the
                // alignment). Either way the header goes at `header_addr`,
                // immediately before the user pointer — dealloc depends on it.
                if front_size >= MIN_BLOCK_SIZE {
                    // SAFETY: the fragment is free memory we own.
                    unsafe {
                        write_header(block_start, front_size, MAGIC_FREE);
                        (*(block_start as *mut FreeBlock)).next = next;
                    }
                    // Reinsert in place of `cur` (same list position).
                    if prev.is_null() {
                        self.free_head = block_start as *mut FreeBlock;
                    } else {
                        // SAFETY: as above.
                        unsafe { (*prev).next = block_start as *mut FreeBlock };
                    }
                }

                // Back fragment: becomes a free block of its own.
                if back_size >= MIN_BLOCK_SIZE {
                    self.insert_free(back_start, back_size);
                }

                let consumed_end = if back_size >= MIN_BLOCK_SIZE { back_start } else { block_end };
                // SAFETY: [header_addr, consumed_end) is memory we own, no
                // longer on the free list.
                unsafe { write_header(header_addr, consumed_end - header_addr, MAGIC_USED) };
                self.used_bytes += size;
                return user as *mut u8;
            }

            prev = cur;
            cur = next;
        }

        ptr::null_mut()
    }

    /// Free the block whose user pointer is `ptr`.
    ///
    /// # Safety
    /// `ptr`/`layout` must come from a previous `alloc_block` on this heap.
    unsafe fn dealloc_block(&mut self, ptr: *mut u8, size: usize) {
        let header_addr = (ptr as usize) - HEADER_SIZE;
        // SAFETY: per the dealloc contract, the header is ours to inspect.
        let header = unsafe { &mut *(header_addr as *mut BlockHeader) };
        assert_eq!(
            header.magic, MAGIC_USED,
            "double free or corrupted heap header at {:#x}",
            header_addr
        );
        let block_size = header.size;
        // SAFETY: as above; marking this block free.
        unsafe { write_header(header_addr, block_size, MAGIC_FREE) };
        self.used_bytes -= size;
        self.insert_free(header_addr, block_size);
    }

    /// Insert `[start, start + size)` into the address-sorted free list and
    /// coalesce with physically adjacent free neighbors. Coalescing on every
    /// free keeps the largest block as big as the fragmentation pattern
    /// allows — deferred coalescing would be faster but complicates growth.
    fn insert_free(&mut self, start: usize, size: usize) {
        // SAFETY: caller guarantees the range is free memory owned by the heap.
        unsafe {
            write_header(start, size, MAGIC_FREE);
        }
        let block = start as *mut FreeBlock;

        // Find the sorted position: first node with an address > ours.
        let mut prev: *mut FreeBlock = ptr::null_mut();
        let mut cur = self.free_head;
        while !cur.is_null() && (cur as usize) < start {
            prev = cur;
            // SAFETY: valid free block per list invariant.
            cur = unsafe { (*cur).next };
        }

        // SAFETY: `block` is a valid free block we just initialized.
        unsafe { (*block).next = cur };
        if prev.is_null() {
            self.free_head = block;
        } else {
            // SAFETY: as above.
            unsafe { (*prev).next = block };
        }

        // Coalesce forward first, then let the previous block absorb us.
        self.try_merge(block);
        if !prev.is_null() {
            // SAFETY: `prev` is a valid free block.
            let prev_size = unsafe { (*(prev as *const BlockHeader)).size };
            if (prev as usize) + prev_size == start {
                self.try_merge(prev);
            }
        }
    }

    /// Merge `block` with its successor if they are physically adjacent.
    fn try_merge(&mut self, block: *mut FreeBlock) {
        // SAFETY: `block` is a valid free block per list invariant.
        unsafe {
            let size = (*(block as *const BlockHeader)).size;
            let next = (*block).next;
            if !next.is_null() && (block as usize) + size == next as usize {
                let next_size = (*(next as *const BlockHeader)).size;
                write_header(block as usize, size + next_size, MAGIC_FREE);
                (*block).next = (*next).next;
            }
        }
    }

}

// ---------------------------------------------------------------------------
// The global allocator
// ---------------------------------------------------------------------------

pub struct Heap(SpinLock<FreeListAllocator>);

impl Heap {
    pub fn used_bytes(&self) -> usize {
        self.0.lock().used_bytes()
    }

    /// Debug aid for the corruption self-test: check a live pointer's header.
    pub fn validate_ptr(&self, ptr: *mut u8) -> Result<(), &'static str> {
        let header_addr = (ptr as usize).checked_sub(HEADER_SIZE).ok_or("null pointer")?;
        if header_addr < HEAP_START as usize || header_addr >= (HEAP_START as usize) + HEAP_MAX_SIZE {
            return Err("pointer outside the heap region");
        }
        // SAFETY: address is inside the heap region; we only read the header.
        let header = unsafe { &*(header_addr as *const BlockHeader) };
        if header.magic != MAGIC_USED && header.magic != MAGIC_FREE {
            return Err("bad header magic: header corrupted or not a heap pointer");
        }
        if header.size < MIN_BLOCK_SIZE || header.size > HEAP_MAX_SIZE {
            return Err("implausible block size: header corrupted");
        }
        Ok(())
    }
}

/// Counting wrapper around the real allocator (Part 6.8): every GlobalAlloc
/// call bumps a counter, so the §6.8 gate "0 allocations per frame in steady
/// state" has something deterministic to read. The counters are atomic-only
/// (no lock) — they are introspection, not synchronization.
pub struct CountingAllocator {
    inner: Heap,
    allocs: AtomicUsize,
    deallocs: AtomicUsize,
}

impl CountingAllocator {
    const fn new(inner: Heap) -> Self {
        CountingAllocator {
            inner,
            allocs: AtomicUsize::new(0),
            deallocs: AtomicUsize::new(0),
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.inner.used_bytes()
    }

    pub fn validate_ptr(&self, ptr: *mut u8) -> Result<(), &'static str> {
        self.inner.validate_ptr(ptr)
    }
}

#[global_allocator]
pub static HEAP: CountingAllocator = CountingAllocator::new(Heap(SpinLock::new(FreeListAllocator::new())));

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.allocs.fetch_add(1, Ordering::Relaxed);
        // SAFETY: pure delegation under the same GlobalAlloc contract.
        unsafe { self.inner.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.deallocs.fetch_add(1, Ordering::Relaxed);
        // SAFETY: pure delegation under the same GlobalAlloc contract.
        unsafe { self.inner.dealloc(ptr, layout) }
    }
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut heap = self.0.lock();
        debug_assert!(heap.initialized, "heap used before heap::init()");
        let ptr = heap.alloc_block(layout.size(), layout.align());
        if !ptr.is_null() {
            return ptr;
        }
        // No suitable free block: grow the heap and retry once per grow.
        // SAFETY: called from the GlobalAlloc contract; layout is valid.
        if unsafe { heap.grow_for(layout.size(), layout.align()) } {
            heap.alloc_block(layout.size(), layout.align())
        } else {
            ptr::null_mut()
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: per the GlobalAlloc contract, ptr/layout came from us.
        unsafe { self.0.lock().dealloc_block(ptr, layout.size()) };
    }
}

impl FreeListAllocator {
    /// Grow the heap by at least `size` bytes and add the new range as a free
    /// block. Returns false when the virtual cap is reached or frames run out.
    ///
    /// # Safety
    /// Must only be called with the heap lock held and the direct map active.
    unsafe fn grow_for(&mut self, size: usize, align: usize) -> bool {
        let need = size + HEADER_SIZE + align; // worst case with alignment slack
        let additional = super::align_up(need.max(HEAP_GROW_STEP), FRAME_SIZE);
        if self.heap_end + additional > (HEAP_START as usize) + HEAP_MAX_SIZE {
            return false;
        }

        let mut allocator = FRAME_ALLOCATOR.lock();
        let mut mapper = Mapper::for_current(&mut allocator);

        // Map page by page: frames need not be contiguous (unlike the frame
        // bitmap, the heap has no contiguous physical requirement).
        let mut mapped = 0usize;
        while mapped < additional {
            let Some(frame) = mapper.allocator().alloc_frame() else { break };
            let va = VirtAddr::new(self.heap_end as u64 + mapped as u64);
            let pa = PhysAddr::new(frame.start_address() as u64);
            // No GLOBAL bit (5.6.2): measured ~1-2% SLOWER under QEMU/TCG,
            // removed per the "doesn't pay for itself" rule.
            if mapper
                .map_to(va, pa, PageFlags::WRITABLE | PageFlags::NO_EXECUTE)
                .is_err()
            {
                mapper.allocator().dealloc_frame(frame);
                break;
            }
            mapped += FRAME_SIZE;
        }

        // Whatever we managed to map — even partially — becomes usable heap
        // right now. Simply returning false without doing this would leak the
        // mapped pages AND make every future grow retry the same VAs.
        if mapped == 0 {
            return false;
        }
        let new_block_start = self.heap_end;
        self.heap_end += mapped;
        self.insert_free(new_block_start, mapped);
        mapped == additional
    }
}

// ---------------------------------------------------------------------------
// Public interface
// ---------------------------------------------------------------------------

/// Map the initial heap region and register it with the allocator.
/// Must be called after memory::init (needs the direct map + Mapper).
pub fn init() {
    {
        let mut allocator = FRAME_ALLOCATOR.lock();
        let mut mapper = Mapper::for_current(&mut allocator);
        for offset in (0..HEAP_INITIAL_SIZE).step_by(FRAME_SIZE) {
            let frame = mapper.allocator().alloc_frame().expect("heap init: out of frames");
            let va = VirtAddr::new(HEAP_START + offset as u64);
            let pa = PhysAddr::new(frame.start_address() as u64);
            mapper
                .map_to(va, pa, PageFlags::WRITABLE | PageFlags::NO_EXECUTE)
                .expect("heap init: map failed");
        }
    }
    // SAFETY: the region was just mapped and is exclusively the heap's.
    unsafe { HEAP.inner.0.lock().init(HEAP_INITIAL_SIZE) };
}

pub fn used_bytes() -> usize {
    HEAP.used_bytes()
}

/// Total GlobalAlloc calls since boot (or since the last reset) — the §6.8
/// "0 allocations per frame" gate reads the DELTA of this over a frame.
pub fn alloc_call_count() -> usize {
    HEAP.allocs.load(Ordering::Relaxed)
}

/// Total dealloc calls (introspection symmetry; leaks show up as drift
/// between this and alloc_call_count).
pub fn dealloc_call_count() -> usize {
    HEAP.deallocs.load(Ordering::Relaxed)
}

/// Zero both counters (test checkpoints: reset, run the measured window,
/// read the delta).
pub fn reset_alloc_counters() {
    HEAP.allocs.store(0, Ordering::Relaxed);
    HEAP.deallocs.store(0, Ordering::Relaxed);
}

/// Debug aid for the corruption self-test.
pub fn validate_ptr(ptr: *mut u8) -> Result<(), &'static str> {
    HEAP.validate_ptr(ptr)
}

/// Write a block header.
///
/// # Safety
/// `addr` must point to at least HEADER_SIZE writable bytes owned by the heap.
unsafe fn write_header(addr: usize, size: usize, magic: u32) {
    // SAFETY: per the caller contract.
    unsafe {
        ptr::write_volatile(addr as *mut BlockHeader, BlockHeader { magic, state: 0, size });
    }
}
