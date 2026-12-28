//! How much memory a piece of work takes, measured: the test programs count what each of their
//! threads allocates.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

#[global_allocator]
static COUNTING: Counting = Counting;

struct Counting;

thread_local! {
    /// What this thread holds, in bytes. It may free what another one allocated, so this can be
    /// below zero.
    static HELD: Cell<isize> = const { Cell::new(0) };
    /// The most it has held since `peak_of` began.
    static MOST: Cell<isize> = const { Cell::new(0) };
}

fn count(change: isize) {
    // A thread that is ending may still free something.
    HELD.try_with(|held| {
        held.set(held.get() + change);
        MOST.try_with(|most| most.set(most.get().max(held.get()))).ok();
    })
    .ok();
}

// Safety: all of it is left to the system's allocator, and counting allocates nothing. Growing
// is left to the trait's own `realloc`, which holds both blocks while it copies, and so counts the
// most that it can take.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        unsafe { System.dealloc(block, layout) }
    }
}

/// What this thread holds now, in bytes; only a difference between two of these says something.
pub fn held() -> isize {
    HELD.get()
}

/// What `work` gives, and the most bytes that it held at any one time on this thread, beside
/// what was there before.
pub fn peak_of<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = HELD.get();
    MOST.set(before);
    let result = work();
    (result, (MOST.get() - before) as usize)
}

#[test]
fn the_peak_is_what_was_held_at_once() {
    let kept = vec![0_u8; 5000];
    let ((), peak) = peak_of(|| {
        drop(vec![0_u8; 3000]);
        drop((vec![1_u8; 1000], vec![1_u8; 1000]));
    });
    assert_eq!(peak, 3000);
    let (grown, peak) = peak_of(|| {
        let mut grown = Vec::<u8>::with_capacity(1000);
        grown.reserve_exact(4000);
        grown
    });
    assert_eq!(peak, 5000);
    // What another thread does is not counted.
    let ((), peak) = peak_of(|| {
        thread_that_takes(1024 * 1024);
    });
    assert!(peak < 64 * 1024, "{peak}");
    drop((kept, grown));
}

fn thread_that_takes(bytes: usize) {
    std::thread::spawn(move || drop(vec![1_u8; bytes])).join().unwrap();
}
