//! Memory that is given back is given back empty (ADR-098).
//!
//! Keys wipe themselves, but what is computed from them leaves copies in
//! buffers nobody thinks of: a hash block, a line of a request, a vector that
//! grew and moved. With this allocator none of them outlives its block. It is
//! for the one process that holds keys; the stack is not its concern.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};

/// The allocator of the system, which wipes every block before it frees it.
/// Growing a block goes through the same door: the old one is wiped.
pub struct WipingAllocator;

// SAFETY: every block comes from and goes to `System` with the layout it was
// asked for. `dealloc` writes only inside the block, which is still owned by
// the caller and valid for `layout.size()` bytes until `System` takes it.
unsafe impl GlobalAlloc for WipingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: see above. The block is shown to `black_box`, so that the
        // writes are not dropped as writes to memory nobody reads.
        unsafe {
            block.write_bytes(0, layout.size());
            std::hint::black_box(block);
            System.dealloc(block, layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks of every size and alignment are taken, moved and given back.
    #[test]
    fn blocks_keep_their_bytes_when_they_grow() -> Result<(), String> {
        for (size, align) in [(1usize, 1usize), (31, 8), (4096, 16), (100_000, 64)] {
            let layout = Layout::from_size_align(size, align).map_err(|e| e.to_string())?;
            // SAFETY: the layout is not empty, and every access stays inside the block.
            unsafe {
                let block = WipingAllocator.alloc(layout);
                assert!(!block.is_null());
                block.write_bytes(0xa5, size);
                let grown = WipingAllocator.realloc(block, layout, size * 3);
                assert!(!grown.is_null() && (grown as usize).is_multiple_of(align));
                assert!(std::slice::from_raw_parts(grown, size).iter().all(|b| *b == 0xa5));
                let layout = Layout::from_size_align(size * 3, align).map_err(|e| e.to_string())?;
                WipingAllocator.dealloc(grown, layout);
                let empty = WipingAllocator.alloc_zeroed(layout);
                assert!(std::slice::from_raw_parts(empty, size * 3).iter().all(|b| *b == 0));
                WipingAllocator.dealloc(empty, layout);
            }
        }
        Ok(())
    }
}
