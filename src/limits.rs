//! What a page may use of the stack and the memory. Running out of either ends the whole
//! browser, so everything that a page can make large asks here first.

use std::cell::Cell;
use std::sync::{Arc, OnceLock};

/// Bounds of the current thread's stack.
#[cfg(windows)]
fn stack() -> (usize, usize) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
    }
    let (mut low, mut high) = (0, 0);
    // SAFETY: both pointers are valid for the call, which cannot fail.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    (low, high)
}
#[cfg(not(windows))]
fn stack() -> (usize, usize) {
    // Every thread that handles pages gets at least this much.
    let here = &0u8 as *const u8 as usize;
    (here.saturating_sub(7 << 20), here)
}

/// Whether less than a quarter of the stack is left. Code that calls itself as deep as its
/// input is nested gives up then: with an error, or by ignoring the input.
#[inline]
pub fn deep() -> bool {
    thread_local!(static FLOOR: Cell<usize> = const { Cell::new(0) });
    let mark = 0u8;
    let here = std::hint::black_box(&mark) as *const u8 as usize;
    let floor = FLOOR.get();
    if floor != 0 {
        return here < floor;
    }
    let (low, high) = stack();
    FLOOR.set(low + (high - low) / 4);
    here < FLOOR.get()
}

/// Elements deeper than this are not shown. The HTML parser stops nesting much earlier.
pub const TREE: u16 = 1000;
/// Open elements of the HTML parser, as in other browsers.
pub const OPEN: usize = 512;
/// Operators in a row (`a + b + c …`) that one expression may have, and as how many of them
/// each member, call or template counts (`a.b().c …`). Even dropping such a tree takes stack.
pub const CHAIN: u32 = if cfg!(debug_assertions) { 20_000 } else { 60_000 };
pub const LINK: u32 = if cfg!(debug_assertions) { 1 } else { 3 };
/// Blocks inside blocks in a style sheet, and brackets inside brackets in a value.
pub const BLOCKS: u32 = 100;
pub const BRACKETS: u32 = 100;
/// Pixels of all layers that are open at a time while painting (4 bytes each).
pub const LAYERS: usize = 100_000_000;
/// Bytes of an address that a page may give itself.
pub const ADDRESS: usize = 2 << 20;
/// Sheets of paper for one document. A page may be as high as it likes.
pub const SHEETS: usize = 5000;
/// Functions inside functions in a selector.
pub const SELECTOR: u32 = 32;

/// Whether brackets in `s` are nested at most `max` times.
pub fn flat(s: &str, max: u32) -> bool {
    let mut n = 0u32;
    s.bytes().all(|c| {
        match c {
            b'(' | b'[' | b'{' => n += 1,
            b')' | b']' | b'}' => n = n.saturating_sub(1),
            _ => {}
        }
        n <= max
    })
}

/// Bytes one tab may use: half of the computer's memory, between 1 and 4 GB.
/// `OXIDE_MEMORY` sets another number of megabytes, for tests.
pub fn memory() -> isize {
    static LIMIT: OnceLock<isize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let set = std::env::var("OXIDE_MEMORY").ok().and_then(|s| s.parse::<u64>().ok()).map(|n| n.max(100) << 20);
        // The tests share one process and the computer.
        let most = if cfg!(test) { 700 << 20 } else { 4 << 30 };
        set.unwrap_or_else(|| (system().0 / 2).clamp(1 << 30, 4 << 30).min(most)) as isize
    })
}
/// Bytes of memory the computer has, and those that programs may still ask for.
#[cfg(windows)]
fn system() -> (u64, u64) {
    #[repr(C)]
    struct Status {
        len: u32,
        load: u32,
        total: u64,
        rest: [u64; 6],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(s: *mut Status) -> i32;
    }
    let mut s = Status { len: 64, load: 0, total: 0, rest: [0; 6] };
    // SAFETY: the structure has the size and layout the call expects.
    if unsafe { GlobalMemoryStatusEx(&mut s) } == 0 { (0, u64::MAX) } else { (s.total, s.rest[2]) }
}
#[cfg(not(windows))]
fn system() -> (u64, u64) {
    (8 << 30, u64::MAX)
}

/// Bytes the whole process has reserved.
#[cfg(windows)]
fn committed() -> isize {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        len: u32,
        faults: u32,
        sizes: [usize; 8],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut u8;
        fn K32GetProcessMemoryInfo(process: *mut u8, c: *mut Counters, len: u32) -> i32;
    }
    let mut c = Counters { len: 72, ..Default::default() };
    // SAFETY: the structure has the size and layout the call expects.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, 72) } == 0 { isize::MAX } else { c.sizes[6] as isize }
}
#[cfg(not(windows))]
fn committed() -> isize {
    isize::MAX
}

/// Bytes this thread uses. Blocks that other threads freed make its own count too high in the
/// long run, but never does one thread use more than all of them together.
pub fn usage() -> isize {
    let (own, all) = (crate::alloc::used(), committed());
    if own > all {
        crate::alloc::set_used(all);
    }
    own.min(all)
}
/// Notes memory that another thread allocated and this one keeps from now on.
pub fn adopt(bytes: usize) {
    crate::alloc::set_used(crate::alloc::used() + bytes as isize);
}
/// Notes memory of this thread that another one is going to free.
pub fn give(bytes: usize) {
    crate::alloc::set_used(crate::alloc::used() - bytes as isize);
}
/// Whether this thread uses more than a tab may. When the computer has nothing left to give,
/// much less than that is too much: the next failed request would end the whole program.
#[inline]
pub fn full() -> bool {
    #[cold]
    fn sure() -> bool {
        let n = usage();
        if n > memory() {
            return true;
        }
        // Asking is slow, and this little is no hurry.
        thread_local!(static TURN: Cell<u32> = const { Cell::new(0) });
        TURN.set(TURN.get().wrapping_add(1));
        (n > memory() / 8 || TURN.get() % 64 == 0) && system().1 < SPARE
    }
    crate::alloc::used() > memory() / 64 && sure()
}
/// What has to be left for the rest of the computer.
const SPARE: u64 = 400 << 20;
/// Whether the computer can still give `bytes` more at once.
pub fn available(bytes: usize) -> bool {
    bytes < 4 << 20 || system().1 > SPARE.saturating_add(bytes as u64)
}

/// Bytes on their way from one thread to another, which neither of them counts.
#[derive(Default)]
pub struct Transit(std::sync::atomic::AtomicUsize);
impl Transit {
    /// Whether the receiver keeps up well enough for `bytes` more.
    pub fn room(&self, bytes: usize) -> bool {
        let n = self.0.load(std::sync::atomic::Ordering::Relaxed);
        n == 0 || may_wait(n, bytes)
    }
}
/// Whether `more` bytes may join `n` that wait for another thread already.
pub fn may_wait(n: usize, more: usize) -> bool {
    n + more <= memory() as usize / 4 && available(if n > memory() as usize / 64 { more.max(4 << 20) } else { more })
}

/// Something that goes to another thread. Its bytes belong to whoever opens it, or drops it unopened.
pub struct Parcel<T> {
    item: Option<T>,
    weight: usize,
    way: Option<Arc<Transit>>,
}
impl<T> Parcel<T> {
    /// `weight`: the bytes that were allocated for `item`, as far as they matter.
    pub fn new(item: T, weight: usize, way: Option<Arc<Transit>>) -> Parcel<T> {
        if let Some(w) = &way {
            w.0.fetch_add(weight, std::sync::atomic::Ordering::Relaxed);
        }
        give(weight);
        Parcel { item: Some(item), weight, way }
    }
    pub fn weight(&self) -> usize {
        self.weight
    }
    pub fn open(mut self) -> T {
        self.item.take().unwrap()
    }
}
impl<T> Drop for Parcel<T> {
    fn drop(&mut self) {
        if let Some(w) = &self.way {
            w.0.fetch_sub(self.weight, std::sync::atomic::Ordering::Relaxed);
        }
        adopt(self.weight);
    }
}

/// What a panic carries when a tab is ended for using too much memory.
pub struct OutOfMemory;
/// Ends the tab of this thread if it uses more than it may. Nothing of the page is used
/// afterwards, so this may be called anywhere.
pub fn check_memory() {
    if full() {
        std::panic::resume_unwind(Box::new(OutOfMemory));
    }
}

/// Whether next to nothing is left of what a tab may use.
pub fn scarce() -> bool {
    usage() > memory() / 32 * 31
}
/// The same after a collection. A page with too little left would only collect again and
/// again, so that ends its tab as well.
pub fn check_rest() {
    if full() || scarce() {
        std::panic::resume_unwind(Box::new(OutOfMemory));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stack_and_brackets() {
        fn down(n: u32) -> u32 {
            let room = std::hint::black_box([0u8; 512]);
            if super::deep() { n } else { down(n + 1) + room[0] as u32 }
        }
        let n = std::thread::Builder::new().stack_size(8 << 20).spawn(|| down(0)).unwrap().join().unwrap();
        assert!((1000..14_000).contains(&n), "{n}");
        assert!(super::flat("a(b[c{d}e]f)(g)", 3) && !super::flat("a(b[c{d}e]f)(g)", 2));
        let (way, before) = (std::sync::Arc::new(super::Transit::default()), crate::alloc::used());
        let pack = |n: usize| super::Parcel::new(vec![0u8; n], n, Some(way.clone()));
        let (a, b) = (pack(5 << 20), pack(3 << 20));
        assert!(way.0.load(std::sync::atomic::Ordering::Relaxed) == 8 << 20 && crate::alloc::used() - before < 1 << 20);
        let a = a.open();
        assert!(crate::alloc::used() - before > 4 << 20);
        // One that nobody opens is freed by the other side as well.
        drop((a, b));
        assert!(way.0.load(std::sync::atomic::Ordering::Relaxed) == 0 && (crate::alloc::used() - before).abs() < 1 << 20);
        assert!(super::system().0 > 1 << 30 && super::usage() < super::memory() && !super::full());
    }
}
