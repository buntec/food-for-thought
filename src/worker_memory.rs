//! Bound live Rust allocations in the plugin process, including parser
//! internals, retained DOMs and the Luau heap (also capped at 16 MiB).
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct WorkerAllocator;
#[global_allocator]
static ALLOCATOR: WorkerAllocator = WorkerAllocator;
const DISABLED: usize = usize::MAX;
static AVAILABLE: AtomicUsize = AtomicUsize::new(DISABLED);

pub fn enable() {
    AVAILABLE.store(fft_core::plugins::HOST_MEMORY, Relaxed);
}

fn reserve(size: usize) {
    if AVAILABLE.load(Relaxed) != DISABLED && AVAILABLE.fetch_sub(size, Relaxed) < size {
        // No allocation, formatting, unwinding or locks on this path.
        // SAFETY: this worker owns no persistent resources.
        unsafe { libc::_exit(86) }
    }
}

fn release(size: usize) {
    if AVAILABLE.load(Relaxed) != DISABLED {
        AVAILABLE.fetch_add(size, Relaxed);
    }
}

// SAFETY: all pointers and layouts go unchanged to the system allocator.
// Enable once in the single-threaded child before starting the VM.
unsafe impl GlobalAlloc for WorkerAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        reserve(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        reserve(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
        release(layout.size());
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        reserve(new_size.saturating_sub(layout.size()));
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        release(layout.size().saturating_sub(new_size));
        p
    }
}
