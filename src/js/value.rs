//! Runtime values: strings, interned property keys, objects and the heap with
//! its mark-and-sweep collector.

use std::cell::{Cell, UnsafeCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

// ───────────────────────── fast hashing ─────────────────────────

#[derive(Default, Clone, Copy)]
pub struct Fx(u64);
impl Hasher for Fx {
    fn write(&mut self, b: &[u8]) {
        b.iter().for_each(|c| self.write_u64(*c as u64));
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}
pub type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

// ───────────────────────── strings ─────────────────────────

/// Immutable string: ASCII bytes, UTF-16 units, or a lazily flattened concatenation.
#[derive(Clone)]
pub struct JsStr(Rc<StrBox>);
struct StrBox {
    repr: UnsafeCell<Repr>,
    len: u32,
    depth: Cell<u16>,
    /// Interned key id, 0 when not interned yet.
    key: Cell<u32>,
}
enum Repr {
    /// Every unit is below 128.
    A(Box<[u8]>),
    /// At least one unit is 128 or above.
    W(Box<[u16]>),
    Rope(JsStr, JsStr),
    /// The first `len` units of a buffer that later strings may extend.
    BufA(Rc<Buf<u8>>),
    BufW(Rc<Buf<u16>>),
}
/// Fixed-capacity append-only storage. `s += x` writes past the end of `s` in place;
/// units already handed out never move or change.
struct Buf<T> {
    data: Box<[std::mem::MaybeUninit<T>]>,
    used: Cell<usize>,
}
impl<T: Copy> Buf<T> {
    fn new(cap: usize) -> Rc<Buf<T>> {
        Rc::new(Buf { data: Box::new_uninit_slice(cap), used: Cell::new(0) })
    }
    fn push(&self, it: impl ExactSizeIterator<Item = T>) {
        let at = self.used.get();
        assert!(at + it.len() <= self.data.len());
        let mut n = at;
        // SAFETY: single-threaded, and units from `used` on belong to no string.
        let p = self.data.as_ptr() as *mut T;
        for v in it.take(self.data.len() - at) {
            unsafe { p.add(n).write(v) };
            n += 1;
        }
        self.used.set(n);
    }
    fn get(&self, len: usize) -> &[T] {
        assert!(len <= self.used.get());
        // SAFETY: everything below `used` is initialized.
        unsafe { std::slice::from_raw_parts(self.data.as_ptr() as *const T, len) }
    }
}
#[derive(Clone, Copy)]
pub enum View<'a> {
    A(&'a [u8]),
    W(&'a [u16]),
}
impl View<'_> {
    pub fn at(&self, i: usize) -> u16 {
        match self {
            View::A(b) => b[i] as u16,
            View::W(w) => w[i],
        }
    }
    pub fn len(&self) -> usize {
        match self {
            View::A(b) => b.len(),
            View::W(w) => w.len(),
        }
    }
}

impl JsStr {
    fn make(repr: Repr, len: usize) -> JsStr {
        JsStr(Rc::new(StrBox { repr: UnsafeCell::new(repr), len: len as u32, depth: Cell::new(0), key: Cell::new(0) }))
    }
    pub fn ascii(b: &[u8]) -> JsStr {
        debug_assert!(b.is_ascii());
        Self::make(Repr::A(b.into()), b.len())
    }
    pub fn new(s: &str) -> JsStr {
        if s.is_ascii() { Self::ascii(s.as_bytes()) } else { Self::utf16(&s.encode_utf16().collect::<Vec<_>>()) }
    }
    pub fn utf16(w: &[u16]) -> JsStr {
        if w.iter().all(|c| *c < 128) {
            let b: Vec<u8> = w.iter().map(|c| *c as u8).collect();
            return Self::make(Repr::A(b.into()), w.len());
        }
        Self::make(Repr::W(w.into()), w.len())
    }
    pub fn len(&self) -> usize {
        self.0.len as usize
    }
    pub fn view(&self) -> View<'_> {
        // SAFETY: single-threaded; `repr` only changes here, from Rope to a flat
        // form, and no borrow of a Rope's interior is ever handed out.
        unsafe {
            if let Repr::Rope(..) = &*self.0.repr.get() {
                self.flatten();
            }
            match &*self.0.repr.get() {
                Repr::A(b) => View::A(b),
                Repr::W(w) => View::W(w),
                Repr::BufA(b) => View::A(b.get(self.len())),
                Repr::BufW(b) => View::W(b.get(self.len())),
                Repr::Rope(..) => unreachable!(),
            }
        }
    }
    fn flatten(&self) {
        let mut todo = vec![self.clone()];
        let mut parts: Vec<JsStr> = Vec::new();
        let mut wide = false;
        while let Some(s) = todo.pop() {
            // SAFETY: see `view`.
            match unsafe { &*s.0.repr.get() } {
                Repr::Rope(a, b) => {
                    todo.push(b.clone());
                    todo.push(a.clone());
                    continue;
                }
                Repr::W(_) | Repr::BufW(_) => wide = true,
                Repr::A(_) | Repr::BufA(_) => {}
            }
            parts.push(s);
        }
        let flat = if wide {
            let mut v: Vec<u16> = Vec::with_capacity(self.len());
            for p in &parts {
                match p.view() {
                    View::A(b) => v.extend(b.iter().map(|c| *c as u16)),
                    View::W(w) => v.extend_from_slice(w),
                }
            }
            Repr::W(v.into())
        } else {
            let mut v: Vec<u8> = Vec::with_capacity(self.len());
            for p in &parts {
                if let View::A(b) = p.view() {
                    v.extend_from_slice(b);
                }
            }
            Repr::A(v.into())
        };
        self.0.depth.set(0);
        // SAFETY: see `view`.
        unsafe { *self.0.repr.get() = flat };
    }
    pub fn concat(&self, o: &JsStr) -> JsStr {
        if self.len() == 0 {
            return o.clone();
        }
        if o.len() == 0 {
            return self.clone();
        }
        let n = self.len() + o.len();
        if n < 64 {
            return match (self.view(), o.view()) {
                (View::A(a), View::A(b)) => {
                    let mut v = Vec::with_capacity(n);
                    v.extend_from_slice(a);
                    v.extend_from_slice(b);
                    Self::make(Repr::A(v.into()), n)
                }
                (a, b) => {
                    let v: Vec<u16> = (0..a.len()).map(|i| a.at(i)).chain((0..b.len()).map(|i| b.at(i))).collect();
                    Self::make(Repr::W(v.into()), n)
                }
            };
        }
        // Text that grows at both ends in turn stays a rope, or every step would copy it all.
        // SAFETY: see `view`.
        let loose = matches!(unsafe { &*self.0.repr.get() }, Repr::Rope(..));
        if self.len() >= o.len() && !loose {
            let (a, b) = (self.view(), o.view());
            // SAFETY: see `view`.
            let r = unsafe { &*self.0.repr.get() };
            let repr = match (r, a, b) {
                (Repr::BufA(s), _, View::A(b)) if s.used.get() == self.len() && n <= s.data.len() => {
                    s.push(b.iter().copied());
                    Repr::BufA(s.clone())
                }
                (Repr::BufW(s), ..) if s.used.get() == self.len() && n <= s.data.len() => {
                    match b {
                        View::A(b) => s.push(b.iter().map(|c| *c as u16)),
                        View::W(b) => s.push(b.iter().copied()),
                    }
                    Repr::BufW(s.clone())
                }
                (_, View::A(a), View::A(b)) => {
                    let s = Buf::new(if n < 1024 { n } else { n * 2 });
                    s.push(a.iter().copied());
                    s.push(b.iter().copied());
                    Repr::BufA(s)
                }
                _ => {
                    let s = Buf::new(if n < 1024 { n } else { n * 2 });
                    for v in [a, b] {
                        match v {
                            View::A(b) => s.push(b.iter().map(|c| *c as u16)),
                            View::W(b) => s.push(b.iter().copied()),
                        }
                    }
                    Repr::BufW(s)
                }
            };
            return Self::make(repr, n);
        }
        let d = self.0.depth.get().max(o.0.depth.get()) + 1;
        let r = Self::make(Repr::Rope(self.clone(), o.clone()), n);
        r.0.depth.set(d);
        if d > 400 {
            r.flatten();
        }
        r
    }
    pub fn repeat(&self, n: usize) -> JsStr {
        match self.view() {
            View::A(v) => Self::make(Repr::A(v.repeat(n).into()), v.len() * n),
            View::W(_) if n == 0 => Self::ascii(b""),
            View::W(v) => Self::make(Repr::W(v.repeat(n).into()), v.len() * n),
        }
    }
    pub fn slice(&self, a: usize, b: usize) -> JsStr {
        if a == 0 && b == self.len() {
            return self.clone();
        }
        match self.view() {
            View::A(v) => {
                if b == a + 1 {
                    return Key::of_ascii_char(v[a]).to_js();
                }
                Self::ascii(&v[a..b])
            }
            View::W(v) => Self::utf16(&v[a..b]),
        }
    }
    pub fn units(&self) -> Vec<u16> {
        match self.view() {
            View::A(b) => b.iter().map(|c| *c as u16).collect(),
            View::W(w) => w.to_vec(),
        }
    }
    pub fn at(&self, i: usize) -> u16 {
        self.view().at(i)
    }
    /// ASCII contents, when the string is ASCII.
    pub fn as_ascii(&self) -> Option<&str> {
        match self.view() {
            // SAFETY: every unit is below 128.
            View::A(b) => Some(unsafe { std::str::from_utf8_unchecked(b) }),
            View::W(_) => None,
        }
    }
    pub fn find(&self, pat: &JsStr, from: usize) -> Option<usize> {
        let (n, m) = (self.len(), pat.len());
        if m == 0 {
            return Some(from.min(n));
        }
        if from + m > n {
            return None;
        }
        match (self.view(), pat.view()) {
            (View::A(a), View::A(b)) => {
                // SAFETY: these are ASCII. Checking it again would take as long as the text is, for every match.
                let (a, b) = unsafe { (std::str::from_utf8_unchecked(&a[from..]), std::str::from_utf8_unchecked(b)) };
                if m == 1 { a.find(b.as_bytes()[0] as char) } else { a.find(b) }.map(|i| i + from)
            }
            (View::A(_), View::W(_)) => None,
            (View::W(a), _) => {
                let b = pat.units();
                (from..=n - m).find(|&i| a[i] == b[0] && a[i..i + m] == b[..])
            }
        }
    }
}
impl std::fmt::Display for JsStr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.view() {
            View::A(b) => f.write_str(std::str::from_utf8(b).unwrap_or("")),
            View::W(w) => f.write_str(&String::from_utf16_lossy(w)),
        }
    }
}
impl std::fmt::Debug for JsStr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}
impl PartialEq for JsStr {
    fn eq(&self, o: &JsStr) -> bool {
        if Rc::ptr_eq(&self.0, &o.0) {
            return true;
        }
        if self.0.len != o.0.len {
            return false;
        }
        let (a, b) = (self.0.key.get(), o.0.key.get());
        if a != 0 && b != 0 {
            return a == b;
        }
        match (self.view(), o.view()) {
            (View::A(a), View::A(b)) => a == b,
            (View::W(a), View::W(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for JsStr {}
impl std::hash::Hash for JsStr {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u64(hash_view(self.view()));
    }
}
impl PartialOrd for JsStr {
    fn partial_cmp(&self, o: &JsStr) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for JsStr {
    fn cmp(&self, o: &JsStr) -> std::cmp::Ordering {
        match (self.view(), o.view()) {
            (View::A(a), View::A(b)) => a.cmp(b),
            (View::W(a), View::W(b)) => a.cmp(b),
            (a, b) => (0..a.len()).map(|i| a.at(i)).cmp((0..b.len()).map(|i| b.at(i))),
        }
    }
}

fn hash_view(v: View) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut step = |c: u64| h = (h ^ c).wrapping_mul(0x0100_0000_01b3);
    match v {
        View::A(b) => b.iter().for_each(|c| step(*c as u64)),
        View::W(w) => w.iter().for_each(|c| step(*c as u64)),
    }
    h ^ (h >> 29)
}

// ───────────────────────── property keys ─────────────────────────

/// Interned property key. The top bit marks an array index stored inline.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(pub u32);
const IDX: u32 = 1 << 31;

struct Entry {
    hash: u32,
    s: JsStr,
    sym: bool,
}
struct Interner {
    table: Vec<u32>,
    entries: Vec<Entry>,
}
thread_local! {
    static KEYS: UnsafeCell<Interner> = UnsafeCell::new(Interner::new());
}

impl Interner {
    /// How many there are from the start.
    const fn fixed() -> usize {
        129 + NAMES.len() + SYMBOLS.len()
    }
    fn new() -> Interner {
        let mut i = Interner { table: vec![0; 1 << 14], entries: vec![Entry { hash: 0, s: JsStr::ascii(b""), sym: true }] };
        // Single characters first, then the well-known names, so ids are fixed.
        for c in 0..128u8 {
            i.intern(View::A(&[c]), None);
        }
        for n in NAMES {
            i.intern(View::A(n.as_bytes()), None);
        }
        for s in SYMBOLS {
            i.entries.push(Entry { hash: 0, s: JsStr::new(s), sym: true });
        }
        i
    }
    fn intern(&mut self, v: View, js: Option<&JsStr>) -> u32 {
        let h64 = hash_view(v);
        let h = h64 as u32;
        let mask = self.table.len() - 1;
        let mut i = h as usize & mask;
        loop {
            let id = self.table[i];
            if id == 0 {
                break;
            }
            let e = &self.entries[id as usize];
            if e.hash == h {
                let same = match (e.s.view(), v) {
                    (View::A(a), View::A(b)) => a == b,
                    (View::W(a), View::W(b)) => a == b,
                    _ => false,
                };
                if same {
                    return id;
                }
            }
            i = (i + 1) & mask;
        }
        let id = self.entries.len() as u32;
        let s = js.cloned().unwrap_or_else(|| match v {
            View::A(b) => JsStr::ascii(b),
            View::W(w) => JsStr::utf16(w),
        });
        s.0.key.set(id);
        self.entries.push(Entry { hash: h, s, sym: false });
        self.table[i] = id;
        if self.entries.len() * 2 > self.table.len() {
            let n = self.table.len() * 2;
            let mut t = vec![0u32; n];
            for (id, e) in self.entries.iter().enumerate().skip(1).filter(|e| !e.1.sym) {
                let mut j = e.hash as usize & (n - 1);
                while t[j] != 0 {
                    j = (j + 1) & (n - 1);
                }
                t[j] = id as u32;
            }
            self.table = t;
        }
        id
    }
}
thread_local!(static VMS: Cell<u32> = const { Cell::new(0) });
/// Called when an engine starts and ends. Property names are shared by all engines of a
/// thread; the first one of a new page starts with none of the page before.
pub fn start() {
    if VMS.replace(VMS.get() + 1) == 0 && keys(|k| k.entries.len() > Interner::fixed()) {
        super::regexp::forget();
        super::builtins::forget();
        keys(|k| *k = Interner::new());
    }
}
pub fn end() {
    VMS.set(VMS.get() - 1);
}
fn keys<R>(f: impl FnOnce(&mut Interner) -> R) -> R {
    // SAFETY: thread-local, and no callee re-enters the interner.
    KEYS.with(|k| f(unsafe { &mut *k.get() }))
}

/// Canonical array index in `v`, if it is one.
fn index_of(v: View) -> Option<u32> {
    let View::A(b) = v else { return None };
    if b.is_empty() || b.len() > 10 || !b[0].is_ascii_digit() || (b[0] == b'0' && b.len() > 1) {
        return None;
    }
    let mut n = 0u64;
    for c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (c - b'0') as u64;
    }
    (n < IDX as u64).then_some(n as u32)
}

impl Key {
    pub fn new(s: &str) -> Key {
        if s.is_ascii() {
            let v = View::A(s.as_bytes());
            return index_of(v).map(Key::index).unwrap_or_else(|| Key(keys(|k| k.intern(v, None))));
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        Key(keys(|k| k.intern(View::W(&w), None)))
    }
    /// Identifier names never look like indices, so this skips that check.
    pub fn hash8(self) -> usize {
        (self.0 ^ self.0 >> 8) as usize & 255
    }
    pub fn ident(s: &str) -> Key {
        if s.is_ascii() { Key(keys(|k| k.intern(View::A(s.as_bytes()), None))) } else { Key::new(s) }
    }
    pub fn from_js(s: &JsStr) -> Key {
        let c = s.0.key.get();
        if c != 0 {
            // Digit strings interned as single characters still map to indices.
            if (49..=58).contains(&c) {
                return Key::index(c - 49);
            }
            return Key(c);
        }
        let v = s.view();
        if let Some(i) = index_of(v) {
            return Key::index(i);
        }
        let id = keys(|k| k.intern(v, Some(s)));
        s.0.key.set(id);
        Key(id)
    }
    fn of_ascii_char(c: u8) -> Key {
        Key(c as u32 + 1)
    }
    pub fn char_str(c: u16) -> JsStr {
        if c < 128 { keys(|k| k.entries[c as usize + 1].s.clone()) } else { JsStr::utf16(&[c]) }
    }
    pub const fn index(i: u32) -> Key {
        Key(i | IDX)
    }
    pub fn as_index(self) -> Option<u32> {
        (self.0 & IDX != 0).then_some(self.0 & !IDX)
    }
    pub fn symbol(desc: &JsStr) -> Key {
        keys(|k| {
            k.entries.push(Entry { hash: 0, s: desc.clone(), sym: true });
            Key(k.entries.len() as u32 - 1)
        })
    }
    pub fn is_symbol(self) -> bool {
        self.0 & IDX == 0 && keys(|k| k.entries[self.0 as usize].sym)
    }
    /// String form (a symbol's description).
    pub fn to_js(self) -> JsStr {
        match self.as_index() {
            Some(i) => JsStr::new(&i.to_string()),
            None => keys(|k| k.entries[self.0 as usize].s.clone()),
        }
    }
    pub fn to_value(self) -> Value {
        if self.is_symbol() { Value::Sym(self) } else { Value::Str(self.to_js()) }
    }
}
impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.to_js())
    }
}
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "`{}`", self.to_js())
    }
}

macro_rules! names {
    ($($id:ident = $s:literal),* $(,)?) => {
        const NAMES: &[&str] = &[$($s),*];
        #[allow(non_camel_case_types, dead_code, clippy::upper_case_acronyms)]
        enum NameIdx { $($id),* }
        #[allow(non_upper_case_globals, dead_code)]
        impl Key { $(pub const $id: Key = Key(129 + NameIdx::$id as u32);)* }
    };
}
// Reserved words come first: an identifier token with id <= `LAST_RESERVED` is a keyword.
names! {
    k_break = "break", k_case = "case", k_catch = "catch", k_class = "class", k_const = "const", k_continue = "continue", k_debugger = "debugger",
    k_default = "default", k_delete = "delete", k_do = "do", k_else = "else", k_enum = "enum", k_export = "export", k_extends = "extends", k_false = "false",
    k_finally = "finally", k_for = "for", k_function = "function", k_if = "if", k_import = "import", k_in = "in", k_instanceof = "instanceof", k_new = "new",
    k_null = "null", k_return = "return", k_super = "super", k_switch = "switch", k_this = "this", k_throw = "throw", k_true = "true", k_try = "try",
    k_typeof = "typeof", k_var = "var", k_void = "void", k_while = "while", k_with = "with",
    k_let = "let", k_static = "static", k_yield = "yield", k_await = "await", k_async = "async", k_of = "of", k_get = "get", k_set = "set", k_as = "as", k_from = "from",
    arguments = "arguments", eval = "eval", new_target = "new.target", active_fn = "%fn", empty = "",
    undefined = "undefined", length = "length", prototype = "prototype", constructor = "constructor", name = "name", message = "message", stack = "stack", cause = "cause",
    value = "value", done = "done", next = "next", return_ = "return ", throw_ = "throw ", then = "then", resolve = "resolve", proto = "__proto__", to_string = "toString",
    value_of = "valueOf", to_json = "toJSON", index_ = "index", input = "input", groups = "groups", last_index = "lastIndex", raw = "raw", writable = "writable",
    enumerable = "enumerable", configurable = "configurable", callee = "callee", global_this = "globalThis", errors = "errors", flags = "flags", exec = "exec", source = "source",
    has = "has", apply = "apply", construct = "construct", own_keys = "ownKeys", delete_property = "deleteProperty", define_property = "defineProperty",
    get_own_property_descriptor = "getOwnPropertyDescriptor", get_prototype_of = "getPrototypeOf", set_prototype_of = "setPrototypeOf", join = "join", global = "global", indices = "indices",
    promise = "promise", reject = "reject", proxy = "proxy", revoke = "revoke", status = "status", reason = "reason", add = "add", size = "size", url = "url",
}
const SYMBOLS: &[&str] = &[
    "Symbol.iterator", "Symbol.asyncIterator", "Symbol.hasInstance", "Symbol.toPrimitive", "Symbol.toStringTag", "Symbol.species", "Symbol.isConcatSpreadable",
    "Symbol.unscopables", "Symbol.match", "Symbol.matchAll", "Symbol.replace", "Symbol.search", "Symbol.split", "Symbol.dispose", "Symbol.asyncDispose",
    // Private ones follow.
    "\u{1}#text",
];
#[allow(non_upper_case_globals)]
impl Key {
    const SYM0: u32 = 129 + NAMES.len() as u32;
    pub const sym_iterator: Key = Key(Self::SYM0);
    pub const sym_async_iterator: Key = Key(Self::SYM0 + 1);
    pub const sym_has_instance: Key = Key(Self::SYM0 + 2);
    pub const sym_to_primitive: Key = Key(Self::SYM0 + 3);
    pub const sym_to_string_tag: Key = Key(Self::SYM0 + 4);
    pub const sym_unscopables: Key = Key(Self::SYM0 + 7);
    pub const sym_species: Key = Key(Self::SYM0 + 5);
    pub const sym_concat_spreadable: Key = Key(Self::SYM0 + 6);
    pub const sym_replace: Key = Key(Self::SYM0 + 10);
    pub const sym_split: Key = Key(Self::SYM0 + 12);
    pub const sym_class_text: Key = Key(Self::SYM0 + 15);
    /// Single ASCII characters are interned first, as code + 1.
    pub const star: Key = Key(b'*' as u32 + 1);
    pub const LAST_RESERVED: Key = Key::k_with;
    /// All well-known symbols with their `Symbol.x` names.
    pub fn well_known() -> impl Iterator<Item = (&'static str, Key)> {
        SYMBOLS.iter().take(15).enumerate().map(|(i, s)| (&s[7..], Key(Self::SYM0 + i as u32)))
    }
    pub fn is_reserved(self) -> bool {
        self >= Key::k_break && self <= Key::LAST_RESERVED
    }
}

// ───────────────────────── values ─────────────────────────

impl Clone for Value {
    /// Numbers and objects are copied inline: they dominate, and copying the tag and
    /// payload separately lets the CPU forward them straight from their last store.
    #[inline(always)]
    fn clone(&self) -> Value {
        fn rare(v: &Value) -> Value {
            match v {
                Value::Str(s) => Value::Str(s.clone()),
                Value::Sym(k) => Value::Sym(*k),
                Value::Big(b) => Value::Big(b.clone()),
                Value::Null => Value::Null,
                Value::Bool(b) => Value::Bool(*b),
                Value::Empty => Value::Empty,
                _ => Value::Undefined,
            }
        }
        match self {
            Value::Num(n) => Value::Num(*n),
            Value::Obj(o) => Value::Obj(*o),
            v => rare(v),
        }
    }
}


#[derive(Default)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(JsStr),
    Sym(Key),
    Big(Rc<super::big::Big>),
    Obj(Obj),
    /// Internal marker: array hole or uninitialized binding. Never visible to scripts.
    Empty,
}
impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(JsStr::new(s))
    }
    pub fn is_undef(&self) -> bool {
        matches!(self, Value::Undefined)
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
    pub fn obj(&self) -> Option<Obj> {
        if let Value::Obj(o) = self { Some(*o) } else { None }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null | Value::Empty => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => s.len() > 0,
            Value::Big(b) => !b.is_zero(),
            Value::Sym(_) | Value::Obj(_) => true,
        }
    }
    pub fn callable(&self) -> bool {
        self.obj().is_some_and(|o| o.callable())
    }
    /// Holes read as `undefined`.
    pub fn unhole(self) -> Value {
        if let Value::Empty = self { Value::Undefined } else { self }
    }
    pub fn strict_eq(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Obj(a), Value::Obj(b)) => a == b,
            (Value::Sym(a), Value::Sym(b)) => a == b,
            (Value::Big(a), Value::Big(b)) => a == b,
            _ => false,
        }
    }
    pub fn same_value_zero(&self, o: &Value) -> bool {
        matches!((self, o), (Value::Num(a), Value::Num(b)) if a.is_nan() && b.is_nan()) || self.strict_eq(o)
    }
    pub fn same_value(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Num(a), Value::Num(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
            _ => self.strict_eq(o),
        }
    }
}
impl From<Obj> for Value {
    fn from(o: Obj) -> Value {
        Value::Obj(o)
    }
}
impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::Num(n)
    }
}
impl From<usize> for Value {
    fn from(n: usize) -> Value {
        Value::Num(n as f64)
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}
impl From<JsStr> for Value {
    fn from(s: JsStr) -> Value {
        Value::Str(s)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::str(s)
    }
}
impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::str(&s)
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(s: Option<T>) -> Value {
        s.map(Into::into).unwrap_or(Value::Null)
    }
}

// ───────────────────────── property maps ─────────────────────────

pub const W: u8 = 1;
pub const E: u8 = 2;
pub const C: u8 = 4;
pub const WEC: u8 = 7;
pub const WC: u8 = 5;

#[derive(Clone)]
pub enum Slot {
    V(Value),
    /// Getter and setter (`Undefined` when missing).
    A(Rc<(Value, Value)>),
}
#[derive(Clone)]
pub struct Prop {
    pub slot: Slot,
    pub flags: u8,
    /// Set by the map holding the property; fits in what would be padding.
    key: Key,
}
impl Prop {
    pub fn data(v: Value, flags: u8) -> Prop {
        Prop { slot: Slot::V(v), flags, key: GONE }
    }
    pub fn accessor(get: Value, set: Value, flags: u8) -> Prop {
        Prop { slot: Slot::A(Rc::new((get, set))), flags, key: GONE }
    }
    pub fn enumerable(&self) -> bool {
        self.flags & E != 0
    }
}

/// Insertion-ordered map; a hash index appears once it outgrows a linear scan.
#[derive(Default)]
pub struct PropMap {
    props: Vec<Prop>,
    index: Option<Box<FxMap<Key, u32>>>,
    dead: usize,
}
const GONE: Key = Key(0);
impl PropMap {
    #[inline]
    fn find(&self, k: Key) -> Option<usize> {
        match &self.index {
            Some(i) => i.get(&k).map(|i| *i as usize),
            None => self.props.iter().position(|x| x.key == k),
        }
    }
    #[inline]
    pub fn get(&self, k: Key) -> Option<&Prop> {
        match &self.index {
            Some(i) => i.get(&k).map(|i| &self.props[*i as usize]),
            None => self.props.iter().find(|x| x.key == k),
        }
    }
    #[inline]
    pub fn get_mut(&mut self, k: Key) -> Option<&mut Prop> {
        match &self.index {
            Some(i) => i.get(&k).map(|i| &mut self.props[*i as usize]),
            None => self.props.iter_mut().find(|x| x.key == k),
        }
    }
    pub fn set(&mut self, k: Key, mut p: Prop) {
        p.key = k;
        if let Some(i) = self.find(k) {
            self.props[i] = p;
            return;
        }
        let i = self.props.len();
        self.props.push(p);
        match &mut self.index {
            Some(m) => {
                m.insert(k, i as u32);
            }
            None if i >= 12 => self.reindex(),
            None => {}
        }
    }
    /// Lookup that first tries the slot it was found in last time.
    #[inline]
    pub fn get_at(&self, k: Key, hint: &mut u32) -> Option<&Prop> {
        if let Some(p) = self.props.get(*hint as usize) {
            if p.key == k {
                return Some(p);
            }
        }
        let i = self.find(k)?;
        *hint = i as u32;
        Some(&self.props[i])
    }
    fn reindex(&mut self) {
        self.index = Some(Box::new(self.props.iter().enumerate().filter(|p| p.1.key != GONE).map(|(i, p)| (p.key, i as u32)).collect()));
    }
    pub fn remove(&mut self, k: Key) -> bool {
        let Some(i) = self.find(k) else { return false };
        if let Some(m) = &mut self.index {
            m.remove(&k);
            self.props[i] = Prop::data(Value::Undefined, 0);
            self.dead += 1;
            if self.dead > 16 && self.dead * 2 > self.props.len() {
                self.props.retain(|p| p.key != GONE);
                self.dead = 0;
                self.reindex();
            }
        } else {
            self.props.remove(i);
        }
        true
    }
    pub fn len(&self) -> usize {
        self.props.len() - self.dead
    }
    pub fn iter(&self) -> impl Iterator<Item = (Key, &Prop)> {
        self.props.iter().filter(|p| p.key != GONE).map(|p| (p.key, p))
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Key, &mut Prop)> {
        self.props.iter_mut().filter(|p| p.key != GONE).map(|p| (p.key, p))
    }
}

// ───────────────────────── objects ─────────────────────────

pub type Native = fn(&mut super::vm::Vm, &Value, &[Value]) -> Result<Value, Value>;

#[derive(Hash, PartialEq, Eq, Clone)]
pub enum HKey {
    Undef,
    Null,
    Bool(bool),
    Num(u64),
    Str(JsStr),
    Sym(Key),
    Big(Rc<super::big::Big>),
    Obj(usize),
}
impl HKey {
    pub fn of(v: &Value) -> HKey {
        match v {
            Value::Undefined | Value::Empty => HKey::Undef,
            Value::Null => HKey::Null,
            Value::Bool(b) => HKey::Bool(*b),
            Value::Num(n) => HKey::Num(if *n == 0.0 { 0 } else if n.is_nan() { u64::MAX } else { n.to_bits() }),
            Value::Str(s) => HKey::Str(s.clone()),
            Value::Sym(k) => HKey::Sym(*k),
            Value::Big(b) => HKey::Big(b.clone()),
            Value::Obj(o) => HKey::Obj(o.0 as usize),
        }
    }
}

/// Backing store of Map, Set, WeakMap and WeakSet.
#[derive(Default)]
pub struct Table {
    pub entries: Vec<Option<(Value, Value)>>,
    index: FxMap<HKey, usize>,
}
impl Table {
    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.index.get(&HKey::of(k)).and_then(|i| self.entries[*i].as_ref()).map(|e| &e.1)
    }
    pub fn has(&self, k: &Value) -> bool {
        self.index.contains_key(&HKey::of(k))
    }
    pub fn set(&mut self, k: Value, v: Value) {
        let h = HKey::of(&k);
        if let Some(i) = self.index.get(&h) {
            self.entries[*i].as_mut().unwrap().1 = v;
            return;
        }
        if self.entries.len() > 64 && self.index.len() * 4 < self.entries.len() {
            self.entries.retain(Option::is_some);
            self.index = self.entries.iter().enumerate().map(|(i, e)| (HKey::of(&e.as_ref().unwrap().0), i)).collect();
        }
        self.index.insert(h, self.entries.len());
        let k = if let Value::Num(n) = k { Value::Num(n + 0.0) } else { k };
        self.entries.push(Some((k, v)));
    }
    pub fn delete(&mut self, k: &Value) -> bool {
        match self.index.remove(&HKey::of(k)) {
            Some(i) => {
                self.entries[i] = None;
                true
            }
            None => false,
        }
    }
    pub fn clear(&mut self) {
        // Keep indices valid for live iterators: they simply run off the end.
        self.entries.iter_mut().for_each(|e| *e = None);
        self.index.clear();
    }
    pub fn len(&self) -> usize {
        self.index.len()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TA {
    I8,
    U8,
    U8C,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
    I64,
    U64,
}
impl TA {
    pub const ALL: [(TA, &'static str); 11] = [
        (TA::I8, "Int8Array"),
        (TA::U8, "Uint8Array"),
        (TA::U8C, "Uint8ClampedArray"),
        (TA::I16, "Int16Array"),
        (TA::U16, "Uint16Array"),
        (TA::I32, "Int32Array"),
        (TA::U32, "Uint32Array"),
        (TA::F32, "Float32Array"),
        (TA::F64, "Float64Array"),
        (TA::I64, "BigInt64Array"),
        (TA::U64, "BigUint64Array"),
    ];
    pub fn size(self) -> usize {
        match self {
            TA::I8 | TA::U8 | TA::U8C => 1,
            TA::I16 | TA::U16 => 2,
            TA::I32 | TA::U32 | TA::F32 => 4,
            _ => 8,
        }
    }
}

pub enum PState {
    Pending,
    Fulfilled(Value),
    Rejected(Value),
}
pub struct PromiseData {
    pub state: PState,
    pub reactions: Vec<super::vm::Reaction>,
    pub handled: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum IterKind {
    Keys,
    Values,
    Entries,
}

/// Payload of host objects (DOM wrappers and the like). The host assigns meaning.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Host {
    pub class: u16,
    pub id: u32,
}

pub enum Kind {
    Ordinary,
    Array(Vec<Value>),
    Function(Box<super::vm::Closure>),
    Native { f: Native, name: Key, len: u8, ctor: bool, data: Vec<Value> },
    Bound { target: Obj, this: Value, args: Vec<Value> },
    Error,
    Primitive(Value),
    Date(f64),
    RegExp(Box<super::regexp::RegExp>),
    Map(Table),
    Set(Table),
    WeakMap(Table),
    WeakRef(Value),
    Promise(Box<PromiseData>),
    Generator(Box<super::vm::GenState>),
    Proxy(Option<(Obj, Obj)>),
    Buffer(Vec<u8>),
    Typed { ty: TA, buf: Obj, off: usize, len: usize },
    DataView { buf: Obj, off: usize, len: usize },
    Arguments(Vec<Value>),
    /// Built-in iterator over an array-like, Map or Set.
    Iter { src: Value, pos: usize, kind: IterKind },
    /// `for-in` key list, or a string iterator's remaining state.
    KeyList { obj: Value, keys: Vec<Key>, pos: usize },
    Namespace(FxMap<Key, (Env, u32)>),
    Host(Host),
}

pub const NOT_EXTENSIBLE: u8 = 1;
pub const FROZEN: u8 = 2;
/// Function `name`/`length`/`prototype` have been created.
pub const MATERIALIZED: u8 = 4;
/// Only with `OXIDE_GC`: the object was garbage and must not be used.
const DEAD: u8 = 128;

/// Debug builds with `OXIDE_GC=n` collect at every n-th opportunity, and panic when something
/// is used that was collected.
#[cfg(debug_assertions)]
pub fn stress() -> Option<u32> {
    static N: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("OXIDE_GC").ok()?.parse().ok().filter(|&n| n > 0))
}
#[cfg(not(debug_assertions))]
pub fn stress() -> Option<u32> {
    None
}

pub struct ObjData {
    pub proto: Option<Obj>,
    pub props: PropMap,
    pub kind: Kind,
    pub flags: u8,
    mark: Cell<bool>,
}

/// Handle to a garbage-collected object. Valid as long as the object is reachable
/// from the roots; collections only run when no native code holds loose handles.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Obj(*mut ObjData);
impl std::ops::Deref for Obj {
    type Target = ObjData;
    fn deref(&self) -> &ObjData {
        self.check();
        // SAFETY: see the type's documentation.
        unsafe { &*self.0 }
    }
}
impl Obj {
    #[inline(always)]
    fn check(&self) {
        // SAFETY: with `OXIDE_GC` objects are never freed.
        debug_assert!(stress().is_none() || unsafe { (*self.0).flags } & DEAD == 0, "an object was used after it was collected");
    }
    /// Mutable access. Callers must not run script or re-derive the object while holding it.
    #[allow(clippy::mut_from_ref)]
    pub fn m(&self) -> &mut ObjData {
        self.check();
        // SAFETY: single-threaded, short-lived borrows (see above).
        unsafe { &mut *self.0 }
    }
    /// Like `m`, not tied to the handle: valid while the object stays reachable.
    pub fn data(self) -> &'static mut ObjData {
        self.check();
        // SAFETY: as for `m`; the collector never runs while a native holds the borrow.
        unsafe { &mut *self.0 }
    }
    pub fn callable(&self) -> bool {
        let mut o = self;
        loop {
            o = match &o.kind {
                Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => return true,
                Kind::Proxy(Some((t, _))) => t,
                _ => return false,
            };
        }
    }
    pub fn array(&self) -> Option<&Vec<Value>> {
        if let Kind::Array(v) = &self.kind { Some(v) } else { None }
    }
    pub fn host(&self) -> Option<Host> {
        if let Kind::Host(h) = &self.kind { Some(*h) } else { None }
    }
    pub fn is_error(&self) -> bool {
        matches!(self.kind, Kind::Error)
    }
}

// ───────────────────────── closure environments ─────────────────────────

pub struct EnvData {
    pub parent: Option<Env>,
    pub vars: Vec<Value>,
    mark: Cell<bool>,
    dead: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Env(*mut EnvData);
impl Env {
    #[inline(always)]
    fn check(&self) {
        // SAFETY: as for `Obj`.
        debug_assert!(stress().is_none() || unsafe { !(*self.0).dead }, "variables were used after they were collected");
    }
    #[inline]
    pub fn d(&self) -> &EnvData {
        self.check();
        // SAFETY: same contract as `Obj`.
        unsafe { &*self.0 }
    }
    #[inline]
    #[allow(clippy::mut_from_ref)]
    pub fn m(&self) -> &mut EnvData {
        self.check();
        // SAFETY: same contract as `Obj`.
        unsafe { &mut *self.0 }
    }
}

// ───────────────────────── heap ─────────────────────────

#[derive(Default)]
pub struct Heap {
    objs: Vec<Obj>,
    envs: Vec<Env>,
    pub allocated: usize,
    pub threshold: usize,
    /// Bytes in use at which it is time to look for garbage, however few objects there are.
    pub room: isize,
    /// It was time, but native code was running.
    pub late: bool,
    /// A lot was in use at the last collection, which came in the middle of a script; its end is a better time.
    pub again: bool,
    /// Requests that were too large since the script was started.
    pub refused: u32,
}
/// Garbage below this size does not matter.
const LEAST: isize = 256 << 20;

#[derive(Default)]
pub struct Marker {
    objs: Vec<Obj>,
    envs: Vec<Env>,
    weak: Vec<Obj>,
}
impl Marker {
    pub fn value(&mut self, v: &Value) {
        if let Value::Obj(o) = v {
            self.obj(*o);
        }
    }
    pub fn values(&mut self, v: &[Value]) {
        v.iter().for_each(|v| self.value(v));
    }
    pub fn obj(&mut self, o: Obj) {
        if !o.mark.replace(true) {
            self.objs.push(o);
        }
    }
    pub fn env(&mut self, e: Option<Env>) {
        if let Some(e) = e {
            if !e.d().mark.replace(true) {
                self.envs.push(e);
            }
        }
    }
    fn drain(&mut self) {
        loop {
            if let Some(e) = self.envs.pop() {
                self.env(e.d().parent);
                self.values(&e.d().vars);
            } else if let Some(o) = self.objs.pop() {
                self.trace(o);
            } else {
                break;
            }
        }
    }
    fn trace(&mut self, o: Obj) {
        if let Some(p) = o.proto {
            self.obj(p);
        }
        for (_, p) in o.props.iter() {
            match &p.slot {
                Slot::V(v) => self.value(v),
                Slot::A(a) => {
                    self.value(&a.0);
                    self.value(&a.1);
                }
            }
        }
        match &o.kind {
            Kind::Array(v) | Kind::Arguments(v) => self.values(v),
            Kind::Function(c) => c.trace(self),
            Kind::Native { data, .. } => self.values(data),
            Kind::Bound { target, this, args } => {
                self.obj(*target);
                self.value(this);
                self.values(args);
            }
            Kind::Primitive(v) => self.value(v),
            Kind::Map(t) | Kind::Set(t) => {
                for (k, v) in t.entries.iter().flatten() {
                    self.value(k);
                    self.value(v);
                }
            }
            Kind::WeakMap(_) | Kind::WeakRef(_) => self.weak.push(o),
            Kind::Promise(p) => {
                if let PState::Fulfilled(v) | PState::Rejected(v) = &p.state {
                    self.value(v);
                }
                p.reactions.iter().for_each(|r| r.trace(self));
            }
            Kind::Generator(g) => g.trace(self),
            Kind::Proxy(Some((t, h))) => {
                self.obj(*t);
                self.obj(*h);
            }
            Kind::Typed { buf, .. } | Kind::DataView { buf, .. } => self.obj(*buf),
            Kind::Iter { src, .. } => self.value(src),
            Kind::KeyList { obj, .. } => self.value(obj),
            Kind::Namespace(m) => m.values().for_each(|(e, _)| self.env(Some(*e))),
            _ => {}
        }
    }
}

impl Heap {
    /// Whether enough was allocated to make a collection worthwhile.
    #[inline]
    pub fn due(&self) -> bool {
        self.allocated > self.threshold || self.late || crate::alloc::used() > self.room
    }
    /// Sets when to collect next.
    pub fn plan(&mut self) {
        (self.allocated, self.late) = (0, false);
        self.threshold = (self.live() / 2).max(200_000);
        self.room = (crate::limits::usage() / 2 * 3).max(LEAST).min(crate::limits::memory());
        if stress().is_some() {
            self.room = 0;
        }
    }
    pub fn alloc(&mut self, proto: Option<Obj>, kind: Kind) -> Obj {
        let o = Obj(Box::into_raw(Box::new(ObjData { proto, props: PropMap::default(), kind, flags: 0, mark: Cell::new(false) })));
        self.objs.push(o);
        self.allocated += 1;
        o
    }
    pub fn env(&mut self, parent: Option<Env>, n: usize, fill: Value) -> Env {
        self.env_from(parent, vec![fill; n])
    }
    pub fn env_from(&mut self, parent: Option<Env>, vars: Vec<Value>) -> Env {
        let e = Env(Box::into_raw(Box::new(EnvData { parent, vars, mark: Cell::new(false), dead: false })));
        self.envs.push(e);
        self.allocated += 1;
        e
    }
    pub fn live(&self) -> usize {
        self.objs.len() + self.envs.len()
    }
    /// Frees everything not reachable from what `roots` marks.
    pub fn collect(&mut self, roots: impl FnOnce(&mut Marker)) {
        let mut m = Marker::default();
        roots(&mut m);
        m.drain();
        // Ephemerons: a weak entry's value lives only while its key does.
        loop {
            let weak = m.weak.clone();
            for w in &weak {
                if let Kind::WeakMap(t) = &w.kind {
                    for (k, v) in t.entries.iter().flatten() {
                        if k.obj().is_none_or(|k| k.mark.get()) {
                            m.value(v);
                        }
                    }
                }
            }
            if m.objs.is_empty() && m.envs.is_empty() && m.weak.len() == weak.len() {
                break;
            }
            m.drain();
        }
        for w in &m.weak {
            match &mut w.m().kind {
                Kind::WeakMap(t) => {
                    let dead: Vec<Value> = t.entries.iter().flatten().filter(|(k, _)| k.obj().is_some_and(|k| !k.mark.get())).map(|e| e.0.clone()).collect();
                    dead.iter().for_each(|k| {
                        t.delete(k);
                    });
                }
                Kind::WeakRef(v) => {
                    if v.obj().is_some_and(|o| !o.mark.get()) {
                        *v = Value::Undefined;
                    }
                }
                _ => {}
            }
        }
        let leak = stress().is_some();
        self.objs.retain(|o| {
            let keep = o.mark.replace(false);
            if !keep && leak {
                o.m().flags |= DEAD;
            } else if !keep {
                // SAFETY: unreachable, and dropping an ObjData never follows handles.
                drop(unsafe { Box::from_raw(o.0) });
            }
            keep
        });
        self.envs.retain(|e| {
            let keep = e.d().mark.replace(false);
            if !keep && leak {
                e.m().dead = true;
            } else if !keep {
                // SAFETY: as above.
                drop(unsafe { Box::from_raw(e.0) });
            }
            keep
        });
        self.plan();
    }
}
impl Drop for Heap {
    fn drop(&mut self) {
        // SAFETY: the VM owning every handle is going away.
        self.objs.drain(..).for_each(|o| drop(unsafe { Box::from_raw(o.0) }));
        self.envs.drain(..).for_each(|e| drop(unsafe { Box::from_raw(e.0) }));
    }
}
