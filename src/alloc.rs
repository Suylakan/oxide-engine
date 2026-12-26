//! Memory allocator: per-thread free lists for small blocks in front of the system
//! heap. DOM nodes, boxes and script objects are small, numerous and short-lived,
//! and the system heap's locking is a large part of their cost.
//!
//! A block freed on another thread than the one that allocated it simply joins that
//! thread's list. Small blocks are carved from chunks that are reused, never returned.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

const STEP: usize = 16;
const MAX: usize = 512;
const CHUNK: usize = 64 * 1024;

struct Cache {
    free: [*mut u8; MAX / STEP],
    bump: *mut u8,
    left: usize,
    /// Bytes this thread allocated less those it freed, whichever thread they came from.
    used: isize,
}
thread_local! {
    // Constant initialization and no destructor: touching it never allocates.
    static CACHE: UnsafeCell<Cache> = const { UnsafeCell::new(Cache { free: [null_mut(); MAX / STEP], bump: null_mut(), left: 0, used: 0 }) };
}

/// Bytes in use by this thread, as far as it knows; see `limits::usage`.
#[inline]
pub fn used() -> isize {
    CACHE.with(|k| unsafe { (*k.get()).used })
}
pub fn set_used(n: isize) {
    CACHE.with(|k| unsafe { (*k.get()).used = n });
}

/// Free lists left behind by finished threads, picked up by whoever runs dry first.
static ORPHANS: [AtomicPtr<u8>; MAX / STEP] = [const { AtomicPtr::new(null_mut()) }; MAX / STEP];

/// Gives this thread's free blocks to the others. Called when a tab's thread ends.
pub fn retire() {
    CACHE.with(|k| unsafe {
        let k = &mut *k.get();
        for (c, orphans) in ORPHANS.iter().enumerate() {
            let head = std::mem::replace(&mut k.free[c], null_mut());
            if head.is_null() {
                continue;
            }
            let mut tail = head;
            while !(*(tail as *mut *mut u8)).is_null() {
                tail = *(tail as *mut *mut u8);
            }
            let mut old = orphans.load(Ordering::Acquire);
            loop {
                *(tail as *mut *mut u8) = old;
                match orphans.compare_exchange_weak(old, head, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => break,
                    Err(o) => old = o,
                }
            }
        }
    });
}

/// Arranges `retire` to run after all other thread-local values are gone.
pub fn retire_at_exit() {
    struct Last;
    impl Drop for Last {
        fn drop(&mut self) {
            retire();
        }
    }
    // Destructors run in reverse order of first use, so this must be the first one.
    thread_local!(static LAST: Last = const { Last });
    LAST.with(|_| {});
}

#[inline]
fn count(n: isize) {
    CACHE.with(|k| unsafe { (*k.get()).used += n });
}

pub struct Pool;
#[inline(always)]
fn class(l: &Layout) -> Option<usize> {
    (l.size() <= MAX && l.size() > 0 && l.align() <= STEP).then(|| (l.size() - 1) / STEP)
}

/// Counts a large block if there is one: some requests may fail.
#[inline]
fn counted(p: *mut u8, l: &Layout) -> *mut u8 {
    if !p.is_null() {
        count(l.size() as isize);
    }
    p
}

// SAFETY: blocks of a class are `(class + 1) * 16` bytes, 16-aligned, and owned by
// exactly one of: the caller, one thread's free list, one thread's chunk remainder.
unsafe impl GlobalAlloc for Pool {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let Some(c) = class(&l) else {
            return counted(unsafe { System.alloc(l) }, &l);
        };
        CACHE.with(|k| unsafe {
            let k = &mut *k.get();
            k.used += l.size() as isize;
            let p = k.free[c];
            if !p.is_null() {
                k.free[c] = *(p as *mut *mut u8);
                return p;
            }
            let size = (c + 1) * STEP;
            if k.left < size {
                // Taking a whole list at once has no ABA problem.
                let p = ORPHANS[c].swap(null_mut(), Ordering::AcqRel);
                if !p.is_null() {
                    k.free[c] = *(p as *mut *mut u8);
                    return p;
                }
                let n = System.alloc(Layout::from_size_align_unchecked(CHUNK, STEP));
                if n.is_null() {
                    return n;
                }
                k.bump = n;
                k.left = CHUNK;
            }
            let p = k.bump;
            k.bump = p.add(size);
            k.left -= size;
            p
        })
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        unsafe {
            if class(&l).is_none() {
                return counted(System.alloc_zeroed(l), &l);
            }
            let p = self.alloc(l);
            if !p.is_null() {
                p.write_bytes(0, l.size());
            }
            p
        }
    }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let Some(c) = class(&l) else {
            count(-(l.size() as isize));
            return unsafe { System.dealloc(p, l) };
        };
        CACHE.with(|k| unsafe {
            let k = &mut *k.get();
            k.used -= l.size() as isize;
            *(p as *mut *mut u8) = k.free[c];
            k.free[c] = p;
        })
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        unsafe {
            let n = Layout::from_size_align_unchecked(size, l.align());
            match (class(&l), class(&n)) {
                (None, None) => {
                    let q = System.realloc(p, l, size);
                    if !q.is_null() {
                        count(size as isize - l.size() as isize);
                    }
                    q
                }
                (a, b) if a == b => {
                    count(size as isize - l.size() as isize);
                    p
                }
                _ => {
                    let q = self.alloc(n);
                    if !q.is_null() {
                        std::ptr::copy_nonoverlapping(p, q, l.size().min(size));
                        self.dealloc(p, l);
                    }
                    q
                }
            }
        }
    }
}
