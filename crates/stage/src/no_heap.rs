//! Global allocator for heapless stages; fails link via undefined symbol if any allocation is reachable.

use core::alloc::{GlobalAlloc, Layout};

unsafe extern "Rust" {
    /// Deliberately undefined: see the module documentation.
    fn fstart_stage_without_alloc_feature_allocates() -> !;
}

struct NoHeap;

// SAFETY: neither method returns; a stage that calls them does not link.
unsafe impl GlobalAlloc for NoHeap {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        // SAFETY: never linked; see the module documentation.
        unsafe { fstart_stage_without_alloc_feature_allocates() }
    }

    unsafe fn dealloc(&self, _pointer: *mut u8, _layout: Layout) {
        // SAFETY: never linked; see the module documentation.
        unsafe { fstart_stage_without_alloc_feature_allocates() }
    }
}

#[global_allocator]
static NO_HEAP: NoHeap = NoHeap;
