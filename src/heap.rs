//! Large Rust buffers (decoded pixels, resize scratch and file bytes) should
//! go back to macOS as soon as the window drops them. libmalloc can retain
//! hundreds of MiB of empty large blocks even after pressure relief.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr;

const LARGE: usize = 2 * 1024 * 1024;

struct AppHeap;

fn mapped(layout: Layout) -> bool {
    // mmap is page aligned. A macOS page is at least 4096 bytes.
    layout.size() >= LARGE && layout.align() <= 4096
}

#[global_allocator]
static HEAP: AppHeap = AppHeap;

// SAFETY: Selection is a pure function of the original allocation layout.
// Each large allocation owns an independent anonymous mapping. All other
// allocations, including over-aligned layouts, always use System.
unsafe impl GlobalAlloc for AppHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !mapped(layout) {
            return unsafe { System.alloc(layout) };
        }
        // SAFETY: The caller supplies a nonzero size. No fixed address, file
        // descriptor, shared memory or executable permission is involved.
        let page = unsafe {
            libc::mmap(
                ptr::null_mut(),
                layout.size(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if page == libc::MAP_FAILED {
            ptr::null_mut()
        } else {
            page.cast()
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if mapped(layout) {
            // Anonymous mappings are zero-filled by the kernel.
            unsafe { self.alloc(layout) }
        } else {
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if mapped(layout) {
            // SAFETY: Same address and length as the original mmap.
            unsafe { libc::munmap(p.cast(), layout.size()) };
        } else {
            unsafe { System.dealloc(p, layout) };
        }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: GlobalAlloc::realloc requires this layout to be valid.
        let next = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if !mapped(layout) && !mapped(next) {
            return unsafe { System.realloc(p, layout, size) };
        }
        // Never pass a mapping to realloc, or a System pointer to munmap.
        // On failure the caller retains the original allocation.
        let new = unsafe { self.alloc(next) };
        if !new.is_null() {
            // SAFETY: Fresh disjoint blocks, copying only their common prefix.
            unsafe {
                ptr::copy_nonoverlapping(p, new, size.min(layout.size()));
                self.dealloc(p, layout);
            }
        }
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_buffers_are_zeroed_and_cross_the_boundary_both_ways() {
        let mut data = vec![0u8; LARGE];
        assert!(data.iter().all(|&v| v == 0));
        data[..10].fill(123);
        data.resize(LARGE * 2 + 1, 9);
        assert_eq!(data[LARGE * 2], 9);
        data.truncate(10);
        data.shrink_to_fit();
        assert_eq!(data, [123; 10]);
        data.resize(LARGE + 1, 4);
        assert_eq!(data[..10], [123; 10]);
        assert_eq!(data[LARGE], 4);
    }

    #[test]
    fn leaves_overaligned_allocations_to_system() {
        assert!(!mapped(Layout::from_size_align(LARGE, 8192).unwrap()));
        assert!(!mapped(Layout::from_size_align(LARGE - 1, 16).unwrap()));
        assert!(mapped(Layout::from_size_align(LARGE, 4096).unwrap()));
    }
}
