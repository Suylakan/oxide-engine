//! Natives behind the non-DOM parts of the platform: timers, network, storage, encoding.

use super::node::{def, node_of, str_arg, wrap, wrap_opt};
use super::*;
use crate::net::Policy;
use std::sync::Mutex;

fn el(a: &[Value]) -> NodeId {
    node_of(&arg(a, 0)).unwrap_or(DOCUMENT)
}
fn nums(vm: &mut Vm, v: &[f64]) -> R {
    let v = v.iter().map(|v| Value::Num(*v)).collect();
    Ok(vm.array(v))
}

// ───────────────────────── storage ─────────────────────────

type Items = Vec<(String, String)>;
struct Store {
    /// The tab it belongs to, or 0 for `localStorage`, which all tabs share.
    session: u64,
    origin: String,
    /// Who answers for its size: its site, as subdomains and ports cost nothing, or the site
    /// that showed it in a frame until the user visits it.
    owner: String,
    guest: bool,
    items: Items,
    /// Bytes of all keys and values.
    size: usize,
    /// Seconds since 1970 at the last change.
    changed: u64,
}
impl Store {
    fn new(session: u64, origin: String) -> Store {
        Store { session, owner: Self::site(&origin), origin, guest: false, items: vec![], size: 0, changed: 0 }
    }
    fn site(url: &str) -> String {
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string));
        host.map_or(url.to_string(), |h| net::site_of(&h).to_string())
    }
}
/// What all private tabs share in place of 0, until the last one is closed.
const PRIVATE: u64 = u64::MAX;
/// Least recently used first.
static STORES: Mutex<Vec<Store>> = Mutex::new(Vec::new());
/// Bytes for one origin, for one owner and for all of them together.
const PER_ORIGIN: usize = 5 << 20;
const PER_OWNER: usize = 15 << 20;
const FOR_ALL: usize = 40 << 20;

/// Whether `s`, which is not in `all`, may grow to `size` bytes. Makes room by forgetting those
/// that hold the most, so that nobody can push out what the others keep: first of the same
/// owner, then of the one who has the most. Among equals the one used least recently goes.
/// What a site stored itself never makes room for the frames that it shows.
fn fits(all: &mut Vec<Store>, s: &Store, size: usize) -> bool {
    if size > PER_ORIGIN {
        return false;
    }
    let kept = |x: &Store| x.session == s.session && x.owner == s.owner && s.guest && !x.guest;
    if all.iter().filter(|x| kept(x)).map(|x| x.size).sum::<usize>() + size > PER_OWNER {
        return false;
    }
    loop {
        let mut owners: HashMap<&str, usize> = HashMap::new();
        for x in all.iter().filter(|x| x.session == s.session) {
            *owners.entry(&x.owner).or_default() += x.size;
        }
        let from = if owners.get(&*s.owner).is_some_and(|n| n + size > PER_OWNER) {
            s.owner.clone()
        } else if owners.values().sum::<usize>() + size > FOR_ALL {
            owners.iter().filter(|x| *x.0 != s.owner).max_by_key(|x| (*x.1, *x.0)).unwrap().0.to_string()
        } else {
            return true;
        };
        let of = all.iter().enumerate().rev().filter(|(_, x)| x.session == s.session && x.owner == from && !kept(x));
        let i = of.max_by_key(|(_, x)| (x.guest && from == s.owner, x.size)).unwrap().0;
        all.remove(i);
    }
}

thread_local! {
    /// Session of the tab that runs on this thread.
    pub static SESSION: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}
pub fn end_session(id: u64) {
    STORES.lock().unwrap().retain(|s| s.session != id);
}
/// Ends the storage of all private windows.
pub fn end_private() {
    end_session(PRIVATE);
}
fn shared() -> u64 {
    if net::context().private { PRIVATE } else { 0 }
}
/// How many bytes the site of an address keeps in `localStorage`.
pub fn storage_of(url: &str) -> usize {
    let site = Store::site(url);
    STORES.lock().unwrap().iter().filter(|s| s.session == shared() && Store::site(&s.origin) == site).map(|s| s.size).sum()
}
/// Deletes `localStorage`: of the site of an address or of all, if changed since a moment.
pub fn forget_storage(url: Option<&str>, since: u64) {
    let site = url.map(Store::site);
    STORES.lock().unwrap().retain(|s| s.session != shared() || s.changed < since || site.as_ref().is_some_and(|x| Store::site(&s.origin) != *x));
    crate::profile::CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
/// All of `localStorage`, for the profile: when each origin changed something, and the entries.
pub fn export_storage() -> String {
    let s = STORES.lock().unwrap();
    let times: Vec<String> = s.iter().filter(|s| s.session == 0 && s.origin.starts_with("http")).map(|s| format!("{}\u{1f}{}", s.origin, s.changed)).collect();
    format!("\u{1d}{}\u{1d}", times.join("\u{1f}")) + &pack(s.iter().filter(|s| s.session == 0 && s.origin.starts_with("http")).flat_map(|s| s.items.iter().map(move |(k, v)| [&s.origin, k, v])))
}
pub fn import_storage(t: &str) {
    let mut read: Vec<Store> = vec![];
    // Older profiles do not say when something changed.
    let (times, t) = t.strip_prefix('\u{1d}').and_then(|r| r.split_once('\u{1d}')).unwrap_or(("", t));
    let times: Vec<&str> = times.split('\u{1f}').collect();
    let times: HashMap<&str, u64> = times.chunks_exact(2).filter_map(|t| Some((t[0], t[1].parse().ok()?))).collect();
    for [o, k, v] in unpack(t) {
        // Entries of one origin follow each other.
        if read.last().is_none_or(|s| s.origin != o) {
            let changed = times.get(&*o).copied().unwrap_or(0);
            read.push(Store { changed, ..Store::new(0, o) });
        }
        let s = read.last_mut().unwrap();
        s.size += k.len() + v.len();
        s.items.push((k, v));
    }
    let mut all = STORES.lock().unwrap();
    // The most recent ones come first, so that the limits hit the others.
    let mut kept: Vec<Store> = vec![];
    for s in read.into_iter().rev() {
        let sum = |f: &dyn Fn(&Store) -> bool| kept.iter().filter(|x| f(x)).map(|x| x.size).sum::<usize>() + s.size;
        if s.size <= PER_ORIGIN && sum(&|x| x.owner == s.owner) <= PER_OWNER && sum(&|_| true) <= FOR_ALL && !kept.iter().any(|x| x.origin == s.origin) {
            kept.push(s);
        }
    }
    kept.reverse();
    all.extend(kept);
}
/// One text of all entries. Sites choose keys and values, so the separators inside them
/// are escaped: otherwise a value could continue as an entry of another site. An empty
/// entry at the start tells this from the unescaped texts of older profiles.
fn pack<'a>(entries: impl Iterator<Item = [&'a String; 3]>) -> String {
    let escape = |s: &str| s.replace('\u{1b}', "\u{1b}b").replace('\u{1e}', "\u{1b}e").replace('\u{1f}', "\u{1b}f");
    std::iter::once("\u{1e}".to_string()).chain(entries.map(|e| e.map(|s| escape(s)).join("\u{1f}") + "\u{1e}")).collect()
}
fn unpack(t: &str) -> Vec<[String; 3]> {
    let escaped = t.starts_with('\u{1e}');
    // The escape character itself comes last, so that what it stood for is not read again.
    let read = |s: &str| if escaped { s.replace("\u{1b}f", "\u{1f}").replace("\u{1b}e", "\u{1e}").replace("\u{1b}b", "\u{1b}") } else { s.into() };
    t.split('\u{1e}').filter_map(|e| e.splitn(3, '\u{1f}').map(read).collect::<Vec<_>>().try_into().ok()).collect()
}

/// Works on the storage of the page. It is the most recently used one from then on.
fn store<T>(vm: &Vm, session: u32, f: impl FnOnce(&mut Vec<Store>, &mut Store) -> T) -> T {
    let d = &web(vm).doc;
    let mut origin = d.sealed.clone().unwrap_or_else(|| net::origin_of(&d.url));
    // Documents without an origin of their own share nothing with other tabs.
    let session = match session {
        0 if d.guest && net::blocks_guests() => {
            origin.push_str(" guest");
            SESSION.get()
        }
        0 if origin.starts_with("http") || origin.starts_with("file") => shared(),
        0 => {
            origin.push_str(" local");
            SESSION.get()
        }
        _ => SESSION.get(),
    };
    let mut all = STORES.lock().unwrap();
    let mut s = match all.iter().rposition(|x| x.session == session && x.origin == origin) {
        Some(i) => all.remove(i),
        None => Store { guest: true, ..Store::new(session, origin) },
    };
    if s.guest {
        let top = web(vm).place.around.first().unwrap_or(&d.url);
        let (own, top) = (Store::site(&s.origin), Store::site(top));
        s.guest = own != top && !web(vm).place.around.is_empty();
        if s.guest && s.items.is_empty() {
            s.owner = top;
        } else if !s.guest {
            s.owner = own;
        }
    }
    let r = f(&mut all, &mut s);
    if !s.items.is_empty() {
        all.push(s);
    }
    r
}
pub fn storage_get(vm: &Vm, id: u32, k: &str) -> Option<String> {
    store(vm, id, |_, s| s.items.iter().find(|x| x.0 == k).map(|x| x.1.clone()))
}
pub fn storage_keys(vm: &Vm, id: u32) -> Vec<String> {
    store(vm, id, |_, s| s.items.iter().map(|x| x.0.clone()).collect())
}
pub fn storage_set(vm: &mut Vm, id: u32, k: &str, v: Option<String>) -> R<()> {
    crate::profile::CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ok = store(vm, id, |all, s| {
        let at = s.items.iter().position(|x| x.0 == k);
        s.changed = crate::profile::now();
        let old = at.map_or(0, |i| k.len() + s.items[i].1.len());
        let Some(v) = v else {
            if let Some(i) = at {
                s.items.remove(i);
                s.size -= old;
            }
            return true;
        };
        let size = s.size - old + k.len() + v.len();
        // Replacing something by less always works.
        if size > s.size && !fits(all, s, size) {
            return false;
        }
        s.size = size;
        match at {
            Some(i) => s.items[i].1 = v,
            None => s.items.push((k.into(), v)),
        }
        true
    });
    if ok { Ok(()) } else { Err(dom_error(vm, "QuotaExceededError", "The quota has been exceeded.")) }
}
fn storage_this(vm: &mut Vm, t: &Value) -> R<u32> {
    match t.obj().and_then(|o| o.host()) {
        Some(Host { class: STORAGE, id }) => Ok(id),
        _ => Err(vm.type_error("Illegal invocation")),
    }
}

// ───────────────────────── network ─────────────────────────

fn status_text(s: u16) -> &'static str {
    match s {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}
/// Private header that carries the response type from the network thread.
const TYPE: &str = "\0type";

/// Arguments of the completion callback: status, text, url, headers, body, type.
pub fn response_args(vm: &mut Vm, r: Response) -> Vec<Value> {
    let ty = r.header(TYPE).unwrap_or("error").to_string();
    let status = if r.error.is_some() { 0 } else { r.status };
    if let Some(e) = &r.error {
        log(vm, "error", format!("{}: {e}", r.url));
    }
    let h: Vec<Value> = r.headers.iter().filter(|h| h.0 != TYPE && !h.0.eq_ignore_ascii_case("set-cookie")).map(|(k, v)| vm.array(vec![k.as_str().into(), v.as_str().into()])).collect();
    let h = vm.array(h);
    let body = vm.typed(TA::U8, r.body);
    vec![Value::Num(status as f64), status_text(status).into(), r.url.into(), h, body, ty.into()]
}

fn connection(vm: &Vm, id: u32) -> Option<&crate::socket::Handle> {
    match web(vm).live.get(&id) {
        Some((_, Peer::Net(h))) => Some(h),
        _ => None,
    }
}

/// A packed value and the origin it is for, from argument `i` on.
fn post(vm: &mut Vm, a: &[Value], i: usize) -> R<Post> {
    let bytes = vm.list_of(&arg(a, i + 1))?.iter().filter_map(|b| vm.bytes_of(b)).collect();
    Ok(Post { text: str_arg(vm, a, i)?, bytes, from: web(vm).doc.origin(), to: str_arg(vm, a, i + 2)?, top: false })
}

fn build(vm: &mut Vm, a: &[Value], creds: usize, mode: &str) -> R<(Request, Policy)> {
    let url = str_arg(vm, a, 1)?;
    let mut req = Request { method: str_arg(vm, a, 0)?, blob: net::blob(&url), url, ..Default::default() };
    for p in vm.list_of(&arg(a, 2))? {
        let kv = vm.list_of(&p)?;
        req.headers.push((str_arg(vm, &kv, 0)?, str_arg(vm, &kv, 1)?));
    }
    if !req.headers.iter().any(|h| h.0.eq_ignore_ascii_case("accept")) {
        req.headers.push(("Accept".into(), "*/*".into()));
    }
    req.body = vm.bytes_of(&arg(a, 3));
    let url = web(vm).doc.url.clone();
    req.headers.push(("Referer".into(), referrer_for(&url, &req.url)));
    let origin = web(vm).doc.origin();
    if !matches!(req.method.as_str(), "GET" | "HEAD") && net::origin_of(&req.url) == origin {
        req.headers.push(("Origin".into(), origin.clone()));
    }
    let credentials = str_arg(vm, a, creds)?;
    Ok((req, Policy { origin, mode: mode.into(), credentials }))
}
fn perform(req: Request, p: &Policy) -> Response {
    let (mut r, ty) = net::fetch_for_script(req, p);
    r.headers.push((TYPE.into(), ty.into()));
    r
}

// ───────────────────────── digests ─────────────────────────

fn padded(d: &[u8], block: usize) -> Vec<u8> {
    let mut v = d.to_vec();
    v.push(0x80);
    let len = block / 8;
    while v.len() % block != block - len {
        v.push(0);
    }
    v.resize(v.len() + len - 8, 0);
    v.extend((d.len() as u64 * 8).to_be_bytes());
    v
}
pub fn sha1(d: &[u8]) -> Vec<u8> {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    for c in padded(d, 64).chunks(64) {
        let mut w: Vec<u32> = c.chunks(4).map(|b| u32::from_be_bytes(b.try_into().unwrap())).collect();
        for i in 16..80 {
            w.push((w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1));
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, x) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => (b & c | !b & d, 0x5a827999u32),
                1 => (b ^ c ^ d, 0x6ed9eba1),
                2 => (b & c | b & d | c & d, 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*x);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }
    h.iter().flat_map(|v| v.to_be_bytes()).collect()
}
/// The first `n` primes; the SHA-2 constants are bits of their roots.
fn primes(n: usize) -> Vec<u64> {
    (2u64..).filter(|p| (2..*p).take_while(|d| d * d <= *p).all(|d| p % d != 0)).take(n).collect()
}
/// Fractional 64 bits of the `k`-th root of `p`, by bisection on exact integers.
fn root_bits(p: u64, k: u32) -> u64 {
    // Largest x with (x / 2^64)^k <= p, compared in 64-bit limbs.
    let mul = |a: &[u64], b: &[u64]| {
        let mut r = vec![0u64; a.len() + b.len()];
        for (i, x) in a.iter().enumerate() {
            let mut carry = 0u128;
            for (j, y) in b.iter().enumerate() {
                let t = *x as u128 * *y as u128 + r[i + j] as u128 + carry;
                r[i + j] = t as u64;
                carry = t >> 64;
            }
            r[i + b.len()] = carry as u64;
        }
        r
    };
    let (mut lo, mut hi) = (0u128, 1u128 << 72);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let m = [mid as u64, (mid >> 64) as u64];
        let mut pw = m.to_vec();
        for _ in 1..k {
            pw = mul(&pw, &m);
        }
        // Integer part starts at limb k.
        let above = pw[k as usize + 1..].iter().any(|v| *v != 0) || pw[k as usize] >= p;
        if above { hi = mid } else { lo = mid }
    }
    lo as u64
}
fn sha2(d: &[u8], bits: usize) -> Vec<u8> {
    macro_rules! run {
        ($t:ty, $block:expr, $rounds:expr, $h:expr, $k:expr, $s:expr) => {{
            let (mut h, k, s): (Vec<$t>, Vec<$t>, [u32; 12]) = ($h, $k, $s);
            for c in padded(d, $block).chunks($block) {
                let mut w: Vec<$t> = c.chunks($block / 16).map(|b| <$t>::from_be_bytes(b.try_into().unwrap())).collect();
                for i in 16..$rounds {
                    let (a, b) = (w[i - 15], w[i - 2]);
                    let x = a.rotate_right(s[0]) ^ a.rotate_right(s[1]) ^ (a >> s[2]);
                    let y = b.rotate_right(s[3]) ^ b.rotate_right(s[4]) ^ (b >> s[5]);
                    w.push(w[i - 16].wrapping_add(x).wrapping_add(w[i - 7]).wrapping_add(y));
                }
                let mut v = h.clone();
                for i in 0..$rounds {
                    let e = v[4].rotate_right(s[9]) ^ v[4].rotate_right(s[10]) ^ v[4].rotate_right(s[11]);
                    let ch = v[4] & v[5] ^ !v[4] & v[6];
                    let t1 = v[7].wrapping_add(e).wrapping_add(ch).wrapping_add(k[i]).wrapping_add(w[i]);
                    let a = v[0].rotate_right(s[6]) ^ v[0].rotate_right(s[7]) ^ v[0].rotate_right(s[8]);
                    let t2 = a.wrapping_add(v[0] & v[1] ^ v[0] & v[2] ^ v[1] & v[2]);
                    v.rotate_right(1);
                    v[4] = v[4].wrapping_add(t1);
                    v[0] = t1.wrapping_add(t2);
                }
                h.iter_mut().zip(&v).for_each(|(h, v)| *h = h.wrapping_add(*v));
            }
            let mut out: Vec<u8> = h.iter().flat_map(|v| v.to_be_bytes()).collect();
            out.truncate(bits / 8);
            out
        }};
    }
    if bits == 256 {
        let h = primes(8).iter().map(|p| (root_bits(*p, 2) >> 32) as u32).collect();
        let k = primes(64).iter().map(|p| (root_bits(*p, 3) >> 32) as u32).collect();
        run!(u32, 64, 64, h, k, [7, 18, 3, 17, 19, 10, 2, 13, 22, 6, 11, 25])
    } else {
        let h = if bits == 384 { primes(16)[8..].to_vec() } else { primes(8) };
        let h = h.iter().map(|p| root_bits(*p, 2)).collect();
        let k = primes(80).iter().map(|p| root_bits(*p, 3)).collect();
        run!(u64, 128, 80, h, k, [1, 8, 7, 19, 61, 6, 28, 34, 39, 14, 18, 41])
    }
}

/// Cryptographic randomness from the system.
pub fn random(b: &mut [u8]) {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(alg: *mut u8, buf: *mut u8, len: u32, flags: u32) -> i32;
    }
    // SAFETY: the buffer is valid for its length; flag 2 selects the system generator.
    let r = unsafe { BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), b.len() as u32, 2) };
    assert!(r == 0, "system random generator failed");
}

fn url_parts(u: &url::Url) -> Vec<Value> {
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let host = u.host_str().unwrap_or("");
    let q = u.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default();
    let h = u.fragment().filter(|h| !h.is_empty()).map(|h| format!("#{h}")).unwrap_or_default();
    let origin = if u.scheme() == "blob" { net::origin_of(u.as_str()) } else { u.origin().ascii_serialization() };
    [u.as_str(), &origin, &format!("{}:", u.scheme()), u.username(), u.password().unwrap_or(""), &format!("{host}{port}"), host, port.trim_start_matches(':'), u.path(), &q, &h].iter().map(|s| Value::str(s)).collect()
}

fn latin1(b: &[u8]) -> Value {
    let w: Vec<u16> = b.iter().map(|b| *b as u16).collect();
    JsStr::utf16(&w).into()
}

fn navigate(vm: &mut Vm, url: &str, replace: bool) {
    let w = web(vm);
    let old = w.doc.url.clone();
    if url.starts_with("javascript:") {
        return;
    }
    let same = url.split('#').next() == old.split('#').next() && url.contains('#');
    if same {
        if url != old {
            push(w, Value::Null, url, replace);
            w.doc.scroll_to_fragment(url);
            let f = w.cb.navigated.clone();
            let f = vm.native_with(0, vec![f, old.into(), url.into()], |vm, _, _| {
                let (f, a) = (vm.data_of(0), [Value::Null, vm.data_of(1), vm.data_of(2), true.into()]);
                vm.call(&f, &U, &a)
            });
            w.tasks.push_back(f);
        }
        return;
    }
    w.doc.navigate(url, false);
    if let Some(n) = &mut w.doc.nav {
        n.replace = replace || w.ready < 2;
        n.req.headers.push(("Referer".into(), referrer_for(&old, url)));
    }
}
pub fn push(w: &mut Web, state: Value, url: &str, replace: bool) {
    w.doc.url = url.into();
    if !replace {
        w.history.truncate(w.hist_at + 1);
        w.history.push(HistEntry { url: url.into(), state: Value::Null });
        w.hist_at += 1;
    }
    w.history[w.hist_at] = HistEntry { url: url.into(), state };
}

pub fn install(vm: &mut Vm, sys: Obj) {
    macro_rules! callbacks { ($($n:literal => $f:literal),*) => { $(vm.def(sys, $n, 1, |vm, _, a| { web(vm).cb.set($f, arg(a, 0)); Ok(U) });)* } }
    callbacks!("setDOMException" => "exception", "setFire" => "fire", "setFocus" => "focus", "setMotion" => "motion", "setFonts" => "fonts", "setRecorder" => "record", "setObservers" => "observers", "setSubmit" => "submit", "setNavigated" => "navigated", "setErrorReporter" => "error", "setRejection" => "rejection", "setMessage" => "message", "setShow" => "show", "setClipboard" => "clipboard", "setWorker" => "worker", "setSlots" => "slots", "setFullscreen" => "full", "setPrint" => "print", "setTouch" => "touch");

    let o = vm.object();
    sys.m().props.set(Key::new("Storage"), Prop::data(o.into(), WEC));
    vm.getter(o, "length", |vm, t, _| { let i = storage_this(vm, t)?; Ok(storage_keys(vm, i).len().into()) });
    def! { vm, o,
        "getItem" 1: |vm, t, a| { let (i, k) = (storage_this(vm, t)?, str_arg(vm, a, 0)?); Ok(storage_get(vm, i, &k).map_or(Value::Null, Value::from)) },
        "setItem" 2: |vm, t, a| { let (i, k, v) = (storage_this(vm, t)?, str_arg(vm, a, 0)?, str_arg(vm, a, 1)?); storage_set(vm, i, &k, Some(v))?; Ok(U) },
        "removeItem" 1: |vm, t, a| { let (i, k) = (storage_this(vm, t)?, str_arg(vm, a, 0)?); storage_set(vm, i, &k, None)?; Ok(U) },
        "clear" 0: |vm, t, _| { let i = storage_this(vm, t)?; crate::profile::CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed); store(vm, i, |_, s| { s.items.clear(); s.size = 0; }); Ok(U) },
        "key" 1: |vm, t, a| { let i = storage_this(vm, t)?; let n = vm.to_int(&arg(a, 0))?; Ok(storage_keys(vm, i).get(n as usize).map_or(Value::Null, |s| Value::str(s))) },
    }

    def! { vm, sys,
        "hidden" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; Ok(Key::symbol(&JsStr::new(&format!("\u{1}{s}"))).to_value()) },
        "setReactions" 2: |vm, _, a| { web(vm).cb.connect = arg(a, 0); web(vm).cb.attribute = arg(a, 1); Ok(U) },
        "setURLState" 2: |vm, _, a| { web(vm).cb.url_get = arg(a, 0); web(vm).cb.url_set = arg(a, 1); Ok(U) },
        "setProtos" 1: |vm, _, a| {
            let Some(o) = arg(a, 0).obj() else { return Ok(U) };
            let map = |vm: &mut Vm, o: Obj| -> R<HashMap<String, Obj>> {
                let mut m = HashMap::new();
                for k in vm.own_keys(o)? {
                    if let Some(p) = vm.get(o, k)?.obj() {
                        m.insert(k.to_js().to_string(), p);
                    }
                }
                Ok(m)
            };
            let mut named = map(vm, o)?;
            let (t, s) = (named.remove("tags"), named.remove("svgTags"));
            let (tags, svg_tags) = (map(vm, t.unwrap())?, map(vm, s.unwrap())?);
            web(vm).protos = Some(Protos { tags, svg_tags, named });
            Ok(U)
        },
        "document" 0: |vm, _, _| Ok(wrap(vm, DOCUMENT)),
        "report" 1: |vm, _, a| { report(vm, arg(a, 0)); Ok(U) },
        "log" 2: |vm, _, a| { let (l, t) = (str_arg(vm, a, 0)?, str_arg(vm, a, 1)?); log(vm, &l, t); Ok(U) },
        "observing" 1: |vm, _, a| { web(vm).observing = arg(a, 0).truthy(); Ok(U) },
        "requestFrame" 0: |vm, _, _| { let w = web(vm); w.watching = true; w.frame_wanted = true; Ok(U) },
        "compileHandler" 3: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let p = if arg(a, 2).truthy() { "event, source, lineno, colno, error" } else { "event" };
            let url = web(vm).doc.url.clone();
            // Names resolve against the element, its form and the document first.
            let f = vm.run_script(&format!("(function() {{ with (document) with (this.form || {{}}) with (this) return function on({p}) {{{s}\n}} }})"), &url, 0)?;
            vm.call(&f, &arg(a, 1), &[])
        },

        // time
        "now" 0: |vm, _, _| Ok(Value::Num(now(vm))),
        "timeOrigin" 0: |vm, _, _| Ok(Value::Num(web(vm).epoch)),
        "navTiming" 0: |vm, _, _| { let t = web(vm).nav_times; nums(vm, &t) },
        "memory" 0: |vm, _, _| Ok(Value::Num(vm.heap.live() as f64 * 96.0)),
        "task" 1: |vm, _, a| { web(vm).tasks.push_back(arg(a, 0)); Ok(U) },
        "timer" 4: |vm, _, a| {
            let mut f = arg(a, 0);
            if !f.callable() {
                let s = vm.to_string(&f)?;
                f = vm.run_script(&format!("(function() {{{s}\n}})"), "timer", 0)?;
            }
            let ms = vm.to_number(&arg(a, 1))?;
            let ms = if ms.is_finite() { ms.clamp(0.0, 2147483647.0) } else { 0.0 };
            let repeat = arg(a, 2).truthy();
            let d = Duration::from_secs_f64(ms.max(if repeat { 4.0 } else { 0.0 }) / 1000.0);
            let args = vm.list_of(&arg(a, 3))?;
            let w = web(vm);
            w.next_id += 1;
            w.timers.push(Timer { id: w.next_id, due: Instant::now() + d, every: repeat.then_some(d), f, args });
            Ok(id_value(w.next_id))
        },
        "clearTimer" 1: |vm, _, a| { if let Value::Num(id) = arg(a, 0) { web(vm).timers.retain(|t| t.id as f64 != id); } Ok(U) },
        "frame" 1: |vm, _, a| {
            if !arg(a, 0).callable() {
                return Err(vm.type_error("Failed to execute 'requestAnimationFrame' on 'Window': parameter 1 is not of type 'Function'."));
            }
            let w = web(vm);
            w.next_id += 1;
            w.frames.push((w.next_id, arg(a, 0)));
            Ok(id_value(w.next_id))
        },
        "cancelFrame" 1: |vm, _, a| { if let Value::Num(id) = arg(a, 0) { web(vm).frames.retain(|t| t.0 as f64 != id); } Ok(U) },

        // document
        "active" 0: |vm, _, _| { let f = web(vm).doc.dom.focused; Ok(wrap_opt(vm, f)) },
        "focus" 2: |vm, _, a| {
            let (n, quiet) = (node_of(&arg(a, 0)), arg(a, 1).truthy());
            let w = web(vm);
            w.doc.focus(n);
            w.repaint = true;
            if let Some(n) = n.filter(|_| !quiet) {
                super::node::reveal_focus(w, n);
            }
            Ok(U)
        },
        "canFocus" 1: |vm, _, a| Ok(web(vm).doc.can_focus(el(a)).into()),
        "focusTarget" 1: |vm, _, a| { let w = web(vm); let n = w.doc.focusable(el(a)); Ok(wrap_opt(vm, n)) },
        "title" 0: |vm, _, _| Ok(web(vm).doc.dom.title().unwrap_or_default().into()),
        "url" 0: |vm, _, _| Ok(web(vm).doc.url.as_str().into()),
        "base" 0: |vm, _, _| Ok(web(vm).doc.base.as_str().into()),
        "resolve" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; Ok(web(vm).doc.resolve(&s).into()) },
        "readyState" 0: |vm, _, _| Ok(["loading", "interactive", "complete"][web(vm).ready as usize].into()),
        "currentScript" 0: |vm, _, _| { let c = web(vm).current; Ok(wrap_opt(vm, c)) },
        "scriptAsync" 2: |vm, _, a| {
            let (w, n) = (web(vm), el(a));
            if let Value::Bool(b) = arg(a, 1) {
                if b { w.sync_scripts.remove(&n); } else { w.sync_scripts.insert(n); }
                return Ok(U);
            }
            Ok((w.doc.dom.attr(n, "async").is_some() || !w.parser_scripts.contains(&n) && !w.sync_scripts.contains(&n)).into())
        },
        "cookie" 0: |vm, _, _| { let d = &web(vm).doc; Ok(if d.sealed.is_some() || d.guest && net::blocks_guests() { "".into() } else { net::cookies_for(&d.url, true, net::Reach::Own).into() }) },
        "setCookie" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; let d = &web(vm).doc; if d.sealed.is_none() && !(d.guest && net::blocks_guests()) { net::store_cookie(&d.url, &s, true, net::Reach::Own); } Ok(U) },
        "referrer" 0: |vm, _, _| Ok(web(vm).referrer.as_str().into()),
        "write" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let w = web(vm);
            let at = w.write_at.filter(|&n| w.doc.dom.is_connected(n));
            let (p, before) = match at {
                Some(n) => (w.doc.dom.parent(n).unwrap(), w.doc.dom.next_sibling(n)),
                None => (w.doc.dom.find_tag(DOCUMENT, "body").unwrap_or(DOCUMENT), None),
            };
            let (mut p, mut before) = (p, before);
            let mut early = at.is_some() && at == w.head_wrote;
            let kids = node::parse(vm, p, &s, true);
            for &k in &kids {
                // Unlike innerHTML, written scripts do run.
                for x in node::deep(&w.doc.dom, k) {
                    if let Some(e) = w.doc.dom.el_mut(x).filter(|e| e.tag == "script") {
                        e.script_started = false;
                        w.sync_scripts.insert(x);
                    }
                }
            }
            for k in kids {
                let dom = &web(vm).doc.dom;
                // What cannot be in the head begins the body.
                let heading = match &dom.node(k).kind {
                    NodeKind::Element(e) => ["base", "link", "meta", "noscript", "script", "style", "template", "title"].contains(&e.tag.as_str()),
                    NodeKind::Text(t) => t.trim().is_empty(),
                    _ => true,
                };
                if !heading && dom.tag(p) == "head" {
                    if let Some(b) = dom.find_tag(DOCUMENT, "body") {
                        // After what earlier scripts of the head wrote.
                        let last = web(vm).head_wrote.filter(|&n| dom.parent(n) == Some(b));
                        (p, before) = (b, last.map_or(dom.children(b).first().copied(), |n| dom.next_sibling(n)));
                        early = true;
                    }
                }
                node::insert(vm, p, k, before)?;
                // Behind what a written script wrote itself.
                let w = web(vm);
                let last = before.map_or(w.doc.dom.children(p).last().copied(), |b| w.doc.dom.prev_sibling(b)).or(Some(k));
                if at.is_some() {
                    w.write_at = last;
                }
                if early {
                    w.head_wrote = last;
                }
            }
            Ok(U)
        },
        "embedded" 0: |vm, _, _| Ok(web(vm).embedded().into()),
        "isWorker" 0: |vm, _, _| Ok(web(vm).place.worker.into()),
        "postToParent" 4: |vm, _, a| { let mut p = post(vm, a, 0)?; p.top = arg(a, 3).truthy(); web(vm).outbox.push(p); Ok(U) },
        "postToFrame" 4: |vm, _, a| { let p = post(vm, a, 1)?; web(vm).post_to(el(a), p); Ok(U) },
        "worker" 4: |vm, _, a| {
            let (url, name) = (str_arg(vm, a, 0)?, str_arg(vm, a, 1)?);
            let w = web(vm);
            let own = w.doc.origin();
            if !url.starts_with("data:") && net::origin_of(&url) != own {
                return Err(dom_error(vm, "SecurityError", &format!("Failed to construct 'Worker': Script at '{url}' cannot be accessed from origin '{own}'.")));
            }
            w.next_id += 1;
            let id = w.next_id;
            let url = if w.doc.may_load(&url) { url } else { String::new() };
            let r = net::as_guest(w.doc.guest, || super::embed::start_worker(url, name, arg(a, 2).truthy(), own, w.doc.initiator(), w.doc.posts.clone(), w.doc.live(id)));
            w.live.insert(id, (arg(a, 3), Peer::Worker(r)));
            Ok(id_value(id))
        },
        "workerPost" 3: |vm, _, a| {
            let mut p = post(vm, a, 1)?;
            p.to = "*".into();
            let id = vm.to_int(&arg(a, 0))? as u32;
            if let Some((_, Peer::Worker(r))) = web(vm).live.get(&id) {
                if !r.post(p) {
                    return Err(vm.range_error("Out of memory"));
                }
            }
            Ok(U)
        },
        "closeWorker" 0: |vm, _, _| { web(vm).closed = true; Ok(U) },
        "importScript" 1: |vm, _, a| {
            let u = str_arg(vm, a, 0)?;
            let d = &web(vm).doc;
            let r = match d.may_load(&u) {
                false => Default::default(),
                true if u.starts_with("http") => net::as_guest(d.guest, || net::fetch_cached(&u, "*/*", d.initiator())),
                true => net::fetch(&Request::get(&u, "*/*")),
            };
            if !r.ok() {
                return Err(dom_error(vm, "NetworkError", &format!("Failed to execute 'importScripts' on 'WorkerGlobalScope': The script at '{u}' failed to load.")));
            }
            vm.run_script(&r.text(), &r.url, 0)
        },
        "viewport" 0: |vm, _, _| {
            let d = &web(vm).doc;
            let v = [d.viewport.0, d.viewport.1, d.viewport.1 + 90.0, d.scale, d.scroll.0, d.scroll.1].map(|v| v as f64);
            nums(vm, &v)
        },
        "screen" 0: |vm, _, _| { let d = &web(vm).doc; let v = [d.viewport.0.max(1920.0) as f64, (d.viewport.1 + 90.0).max(1080.0) as f64]; nums(vm, &v) },
        "scrollTo" 2: |vm, _, a| {
            let (x, y) = (vm.to_number(&arg(a, 0))? as f32, vm.to_number(&arg(a, 1))? as f32);
            let w = web(vm);
            if x.is_finite() && y.is_finite() {
                w.doc.scroll = (x, y);
                w.doc.clamp_scroll();
                w.repaint = true;
                w.frame_wanted = true;
            }
            Ok(U)
        },
        "go" 2: |vm, _, a| { let s = str_arg(vm, a, 0)?; navigate(vm, &s, arg(a, 1).truthy()); Ok(U) },
        "reload" 0: |vm, _, _| { let w = web(vm); let u = w.doc.url.clone(); w.doc.nav = Some(crate::page::Nav { req: Request::get(&u, "text/html,*/*;q=0.8"), replace: true, ..Default::default() }); Ok(U) },
        "openTab" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            // Windows open only in response to the user.
            let w = web(vm);
            if w.pointer.active() { w.doc.navigate(&s, true); } else { log(vm, "warn", format!("Popup blocked: {s}")); }
            Ok(U)
        },
        "historyLength" 0: |vm, _, _| { let w = web(vm); Ok((w.hist_base + w.history.len()).into()) },
        "historyState" 0: |vm, _, _| { let w = web(vm); Ok(w.history[w.hist_at].state.clone()) },
        "pushState" 3: |vm, _, a| {
            let u = str_arg(vm, a, 1)?;
            let d = &web(vm).doc;
            // Checked here because pages can replace everything that script could check with.
            if !d.may_rename(&u) {
                let m = format!("A history state object with URL '{u}' cannot be created in a document with URL '{}'.", d.url);
                return Err(dom_error(vm, "SecurityError", &m));
            }
            push(web(vm), arg(a, 0), &u, arg(a, 2).truthy());
            web(vm).repaint = true;
            Ok(U)
        },
        "traverse" 1: |vm, _, a| { let n = vm.to_int(&arg(a, 0))?; web(vm).traverse = Some(n as i32); Ok(U) },
        "isHidden" 0: |vm, _, _| Ok((!web(vm).visible).into()),
        "hasFocus" 0: |vm, _, _| Ok(web(vm).has_focus.into()),
        "selectedText" 0: |vm, _, _| { let s = web(vm).doc.selected_text(); Ok(s.into()) },
        // [family, italic, weights, state] of the page's fonts.
        "fontList" 0: |vm, _, _| {
            let w = web(vm);
            w.doc.update_styles();
            let list = w.doc.fonts.list();
            vm.hold(|vm| {
                let v = list.into_iter().map(|(r, s)| {
                    let weight = if r.weight.0 == r.weight.1 { r.weight.0.to_string() } else { format!("{} {}", r.weight.0, r.weight.1) };
                    vm.array(vec![(&*r.family).into(), r.italic.into(), (&*weight).into(), Value::Num(s as u8 as f64)])
                }).collect();
                Ok(vm.array(v))
            })
        },
        // CSS font and text; starts loading and returns the fonts involved.
        "fontLoad" 2: |vm, _, a| {
            let (f, t) = (str_arg(vm, a, 0)?, str_arg(vm, a, 1)?);
            let f = super::canvas::font(vm, &f);
            let w = web(vm);
            w.doc.update_styles();
            let v = w.doc.fonts.request(&f, &t);
            w.doc.load_fonts();
            Ok(vm.array(v.into_iter().map(Value::from).collect()))
        },
        "fontAdd" 1: |vm, _, a| {
            let css = str_arg(vm, a, 0)?;
            let w = web(vm);
            let Some(mut f) = crate::css::FontRule::parse(&css) else { return Ok(false.into()) };
            f.src.iter_mut().filter(|s| !s.starts_with("local:") && !s.starts_with("data:")).for_each(|s| *s = w.doc.resolve(s));
            w.doc.update_styles();
            w.doc.add_font(f);
            w.repaint = true;
            Ok(true.into())
        },
        "fontBusy" 0: |vm, _, _| {
            let w = web(vm);
            // Text decides which files are needed.
            w.doc.update_layout();
            Ok(w.doc.fonts.busy().into())
        },
        // Element, pseudo-element, keyframes as in a style sheet, the seven values of its timing.
        "animate" 9: |vm, _, a| {
            let (n, pseudo, css) = (el(a), vm.to_int(&arg(a, 1))? as u8, str_arg(vm, a, 2)?);
            let mut sheet = crate::css::parse_stylesheet(&format!("@keyframes x{{{css}}}"));
            let frames = sheet.keyframes.remove("x").unwrap_or_default().into_iter().map(|(t, d)| (t / 100.0, d)).collect();
            let (delay, dur, iter) = (vm.to_number(&arg(a, 3))? as f32, vm.to_number(&arg(a, 4))? as f32, vm.to_number(&arg(a, 5))? as f32);
            let (dir, fill, ease) = (str_arg(vm, a, 6)?, str_arg(vm, a, 7)?, str_arg(vm, a, 8)?);
            use crate::motion::{Ease, Timing, direction, fill as fills};
            let timing = Timing { delay, dur, iter, dir: direction(&dir).unwrap_or(0), fill: fills(&fill).unwrap_or(0), ease: Ease::parse(&ease).unwrap_or_default(), frame_ease: Ease::Linear };
            let id = web(vm).doc.with_motion(|m, d, s, st| m.animate(d, s, st, (n, pseudo), frames, timing));
            Ok(Value::Num(id as f64))
        },
        "animState" 1: |vm, _, a| {
            let id = vm.to_int(&arg(a, 0))? as u32;
            match web(vm).doc.motion.state(id) {
                Some((t, s)) => Ok(vm.array(vec![Value::Num(t), Value::Num(s as f64)])),
                None => Ok(Value::Null),
            }
        },
        "animControl" 3: |vm, _, a| {
            let (id, op, v) = (vm.to_int(&arg(a, 0))? as u32, str_arg(vm, a, 1)?, vm.to_number(&arg(a, 2))?);
            let w = web(vm);
            w.doc.with_motion(|m, d, s, st| m.control(d, s, st, id, &op, v));
            w.repaint = true;
            Ok(U)
        },
        "animList" 2: |vm, _, a| {
            let (n, deep) = (el(a), arg(a, 1).truthy());
            let w = web(vm);
            w.doc.update_styles();
            let list = w.doc.motion.list(|x| x == n || deep && w.doc.dom.contains(n, x));
            vm.hold(|vm| {
                let v = list.into_iter().map(|(id, kind, name, n)| { let e = wrap(vm, n); vm.array(vec![Value::Num(id as f64), kind.into(), (&*name).into(), e]) }).collect();
                Ok(vm.array(v))
            })
        },
        // 1: an open popover, 2: a modal dialog, 3: in full screen
        "top" 1: |vm, _, a| { let n = el(a); let d = &web(vm).doc.dom; Ok(Value::Num(match d.on_top(n) { None => 0.0, _ if d.full.contains(&n) => 3.0, Some(false) => 1.0, Some(true) => 2.0 })) },
        "fullList" 0: |vm, _, _| { let v = web(vm).doc.dom.full.clone().into_iter().map(|n| wrap(vm, n)).collect(); Ok(vm.array(v)) },
        "setFull" 2: |vm, _, a| { let w = web(vm); w.doc.dom.set_full(el(a), arg(a, 1).truthy()); w.repaint = true; Ok(U) },
        "mayFill" 0: |vm, _, _| Ok(web(vm).may_fill().into()),
        "askFull" 1: |vm, _, a| Ok(web(vm).ask_full(el(a)).unwrap_or("").into()),
        "mayPrint" 0: |vm, _, _| Ok(web(vm).may_print().into()),
        // Matters to `matchMedia` only.
        "printing" 1: |vm, _, a| { web(vm).doc.printing = arg(a, 0).truthy(); Ok(U) },
        "print" 0: |vm, _, _| { web(vm).print_now(); vm.set_budget(TASK_LIMIT); Ok(U) },
        "leaveFull" 0: |vm, _, _| { web(vm).give_back(); Ok(U) },
        "topList" 0: |vm, _, _| { let d = &web(vm).doc.dom; let v = d.top.iter().map(|t| t.0).filter(|n| !d.full.contains(n)).collect::<Vec<_>>(); let v = v.into_iter().map(|n| wrap(vm, n)).collect(); Ok(vm.array(v)) },
        "setTop" 2: |vm, _, a| { let n = el(a); let k = vm.to_int(&arg(a, 1))?; let w = web(vm); w.doc.dom.set_top(n, (k > 0.0).then_some(k == 2.0)); w.repaint = true; Ok(U) },
        "dialog" 3: |vm, _, a| {
            let (k, m, d) = (str_arg(vm, a, 0)?, str_arg(vm, a, 1)?, str_arg(vm, a, 2)?);
            let Some(f) = web(vm).dialog.clone() else {
                log(vm, "info", format!("{k}: {m}"));
                return Ok(Value::Null);
            };
            Ok(f(&k, &m, &d).map_or(Value::Null, Value::from))
        },
        "acting" 0: |vm, _, _| Ok(web(vm).pointer.active().into()),
        "copy" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let w = web(vm);
            let ok = w.pointer.active();
            if ok { w.copied = Some(s); }
            Ok(ok.into())
        },
        "agent" 0: |vm, _, _| {
            let langs: Vec<Value> = ["tr-TR", "tr", "en-US", "en"].iter().map(|s| Value::str(s)).collect();
            let l = vm.array(langs);
            if let Some(o) = l.obj() { o.m().flags |= NOT_EXTENSIBLE | FROZEN; }
            let n = std::thread::available_parallelism().map_or(4, |n| n.get());
            Ok(vm.array(vec![net::USER_AGENT.into(), l, n.into()]))
        },
        "storage" 1: |vm, _, a| {
            let id = arg(a, 0).truthy() as u32;
            let w = web(vm);
            let h = Host { class: STORAGE, id };
            if let Some(o) = w.extras.get(&h) { return Ok((*o).into()); }
            let p = w.protos.as_ref().unwrap().named["Storage"];
            let o = vm.heap.alloc(Some(p), Kind::Host(h));
            w.extras.insert(h, o);
            Ok(o.into())
        },

        // forms
        "value" 1: |vm, _, a| Ok(web(vm).doc.dom.value_of(el(a)).into()),
        "setValue" 2: |vm, _, a| {
            let s = str_arg(vm, a, 1)?;
            let (w, n) = (web(vm), el(a));
            if w.doc.dom.value_of(n) != s {
                let end = s.chars().count();
                if w.doc.dom.focused == Some(n) { w.doc.move_caret(end, false); } else { w.doc.carets.insert(n, (end, end)); }
            }
            w.doc.set_value(n, s);
            Ok(U)
        },
        "checked" 1: |vm, _, a| Ok(web(vm).doc.dom.is_checked(el(a)).into()),
        "setChecked" 2: |vm, _, a| { web(vm).doc.set_checked(el(a), arg(a, 1).truthy()); Ok(U) },
        "selection" 1: |vm, _, a| {
            let (w, n) = (web(vm), el(a));
            let v = w.doc.dom.value_of(n);
            let units = |i: usize| v.chars().take(i).map(char::len_utf16).sum::<usize>() as f64;
            let (a, b) = if w.doc.dom.focused == Some(n) { (w.doc.anchor, w.doc.caret) } else { w.doc.carets.get(&n).copied().unwrap_or((0, 0)) };
            nums(vm, &[units(a.min(b)), units(a.max(b))])
        },
        "setSelection" 3: |vm, _, a| {
            // Negative numbers wrap around and mean the end.
            let (s, e) = (vm.to_int(&arg(a, 1))? as i64 as u32 as usize, vm.to_int(&arg(a, 2))? as i64 as u32 as usize);
            let (w, n) = (web(vm), el(a));
            // UTF-16 offsets to characters.
            let v = w.doc.dom.value_of(n);
            let chars = |u: usize| v.chars().scan(0, |t, c| { *t += c.len_utf16(); Some(*t) }).take_while(|t| *t <= u).count();
            let new = (chars(s.min(e)), chars(e));
            if w.doc.dom.focused == Some(n) {
                (w.doc.anchor, w.doc.caret) = new;
                w.repaint = true;
            } else {
                w.doc.carets.insert(n, new);
            }
            Ok(U)
        },
        "options" 1: |vm, _, a| { let v = web(vm).doc.dom.options(el(a)); let v = v.into_iter().map(|n| wrap(vm, n)).collect(); Ok(vm.array(v)) },
        // Changes with every change of a tree.
        "edits" 0: |vm, _, _| Ok((web(vm).doc.dom.edits as f64).into()),
        "selectedOption" 1: |vm, _, a| { let o = web(vm).doc.dom.selected_option(el(a)); Ok(wrap_opt(vm, o)) },
        "selectOption" 2: |vm, _, a| {
            web(vm).doc.dom.select_option(el(a), node_of(&arg(a, 1)));
            Ok(U)
        },
        "isSelected" 1: |vm, _, a| Ok(web(vm).doc.dom.is_selected(el(a)).into()),
        "setSelected" 2: |vm, _, a| { web(vm).doc.dom.set_selected(el(a), arg(a, 1).truthy()); Ok(U) },
        "formOf" 1: |vm, _, a| { let f = web(vm).doc.form_of(el(a)); Ok(wrap_opt(vm, f)) },
        "formControls" 1: |vm, _, a| { let v = web(vm).doc.form_controls(el(a)); let v = v.into_iter().map(|n| wrap(vm, n)).collect(); Ok(vm.array(v)) },
        "formData" 2: |vm, _, a| {
            let v = web(vm).doc.form_data(el(a), node_of(&arg(a, 1)));
            let v = v.into_iter().map(|(k, v)| vm.array(vec![k.into(), v.into()])).collect();
            Ok(vm.array(v))
        },
        "submit" 2: |vm, _, a| { web(vm).doc.submit(el(a), node_of(&arg(a, 1))); Ok(U) },
        "requestSubmit" 2: |vm, _, a| { let f = web(vm).cb.submit.clone(); vm.call(&f, &U, &[arg(a, 0), arg(a, 1)]) },
        "resetForm" 1: |vm, _, a| {
            web(vm).doc.reset(el(a));
            Ok(U)
        },
        "preActivate" 1: input::pre_activate,
        "undoActivate" 1: input::undo_activate,
        "postActivate" 2: input::post_activate,

        // images
        "currentSrc" 1: |vm, _, a| { let d = &web(vm).doc; Ok(crate::page::image_src(&d.dom, el(a), d.viewport.0).map_or(String::new(), |s| if s.starts_with("data:") { s } else { d.resolve(&s) }).into()) },
        "imageSize" 2: |vm, _, a| {
            let (w, n) = (web(vm), el(a));
            let src = crate::page::image_src(&w.doc.dom, n, w.doc.viewport.0);
            let st = src.and_then(|s| w.doc.image_state(&s));
            let (nw, nh, k) = match st { Some(Some((w, h))) => (w, h, 1.0), Some(None) => (0.0, 0.0, 2.0), None => (0.0, 0.0, 0.0) };
            let (mut nw, mut nh) = (nw, nh);
            if arg(a, 1).truthy() {
                let attr = |k: &str| w.doc.dom.attr(n, k).and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
                let (aw, ah) = (attr("width"), attr("height"));
                match w.doc.dom.is_connected(n).then(|| w.doc.geometry().get(&n).map(|g| g.rect)).flatten() {
                    Some(r) => (nw, nh) = (r.width, r.height),
                    None => (nw, nh) = (aw.unwrap_or(nw), ah.unwrap_or(nh)),
                }
            }
            nums(vm, &[nw as f64, nh as f64, k])
        },
        "pathLength" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let mut len = 0.0;
            let mut last = tiny_skia::Point::from_xy(0.0, 0.0);
            let mut start = last;
            if let Some(p) = crate::svg::parse_path(&s) {
                use tiny_skia::PathSegment as S;
                let mut to = |last: &mut tiny_skia::Point, q: tiny_skia::Point| { len += last.distance(q); *last = q; };
                for s in p.segments() {
                    match s {
                        S::MoveTo(q) => { last = q; start = q; }
                        S::LineTo(q) => to(&mut last, q),
                        S::QuadTo(c, q) => { let o = last; for i in 1..=16 { let t = i as f32 / 16.0; let u = 1.0 - t; to(&mut last, tiny_skia::Point::from_xy(u * u * o.x + 2.0 * u * t * c.x + t * t * q.x, u * u * o.y + 2.0 * u * t * c.y + t * t * q.y)); } }
                        S::CubicTo(c, d, q) => { let o = last; for i in 1..=16 { let t = i as f32 / 16.0; let u = 1.0 - t; let f = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d; to(&mut last, tiny_skia::Point::from_xy(f(o.x, c.x, d.x, q.x), f(o.y, c.y, d.y, q.y))); } }
                        S::Close => to(&mut last, start),
                    }
                }
            }
            Ok(Value::Num(len as f64))
        },

        // network
        "request" 7: |vm, _, a| {
            let mode = str_arg(vm, a, 4)?;
            let (req, p) = build(vm, a, 5, &mode)?;
            let w = web(vm);
            w.next_id += 1;
            w.pending.insert(w.next_id, Pending::Fetch(arg(a, 6)));
            let size = req.body.as_ref().map_or(0, Vec::capacity);
            let req = crate::limits::Parcel::new(req, size, None);
            w.doc.start_job(w.next_id, move || perform(req.open(), &p));
            Ok(id_value(w.next_id))
        },
        "requestSync" 5: |vm, _, a| { let (req, p) = build(vm, a, 4, "cors")?; let r = net::as_guest(web(vm).doc.guest, || perform(req, &p)); let v = response_args(vm, r); Ok(vm.array(v)) },
        "cancel" 1: |vm, _, a| { if let Value::Num(id) = arg(a, 0) { web(vm).pending.remove(&(id as u32)); } Ok(U) },
        "live" 4: |vm, _, a| {
            let url = str_arg(vm, a, 0)?;
            let origin = web(vm).doc.origin();
            let list = vm.list_of(&arg(a, 1))?;
            let w = web(vm);
            let guest = w.doc.guest;
            w.next_id += 1;
            let id = w.next_id;
            let emit = w.doc.live(id);
            let h = if url.starts_with("ws") {
                let mut p = vec![];
                for i in 0..list.len() {
                    p.push(str_arg(vm, &list, i)?);
                }
                net::as_guest(guest, || crate::socket::open_socket(url, p, origin, emit))
            } else {
                net::as_guest(guest, || crate::socket::open_events(url, origin, arg(a, 2).truthy(), emit))
            };
            web(vm).live.insert(id, (arg(a, 3), Peer::Net(h)));
            Ok(id_value(id))
        },
        "liveSend" 2: |vm, _, a| {
            let v = arg(a, 1);
            let (text, d) = match vm.bytes_of(&v) { Some(b) => (false, b), None => (true, str_arg(vm, a, 1)?.into_bytes()) };
            let id = vm.to_int(&arg(a, 0))? as u32;
            if let Some(h) = connection(vm, id) { h.send(text, &d); }
            Ok(U)
        },
        "liveBuffered" 1: |vm, _, a| { let id = vm.to_int(&arg(a, 0))? as u32; Ok(connection(vm, id).map_or(0, |h| h.buffered()).into()) },
        "liveClose" 3: |vm, _, a| {
            let (id, code, why) = (vm.to_int(&arg(a, 0))? as u32, vm.to_int(&arg(a, 1))? as u16, str_arg(vm, a, 2)?);
            if let Some(h) = connection(vm, id) { h.close(code, &why); }
            Ok(U)
        },
        "liveDrop" 1: |vm, _, a| { let id = vm.to_int(&arg(a, 0))? as u32; web(vm).live.remove(&id); Ok(U) },
        // Object URLs carry the origin of their page, so their names are given here.
        "putBlob" 2: |vm, _, a| {
            let (ty, d) = (str_arg(vm, a, 0)?, vm.bytes_of(&arg(a, 1)).unwrap_or_default());
            let mut b = [0u8; 16];
            random(&mut b);
            (b[6], b[8]) = (b[6] & 15 | 64, b[8] & 63 | 128);
            let h: String = b.iter().map(|b| format!("{b:02x}")).collect();
            let u = format!("blob:{}/{}-{}-{}-{}-{}", web(vm).doc.origin(), &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
            net::put_blob(&u, Some((ty, d)));
            Ok(u.into())
        },
        "dropBlob" 1: |vm, _, a| {
            let u = str_arg(vm, a, 0)?;
            if u.starts_with(&format!("blob:{}/", web(vm).doc.origin())) { net::put_blob(&u, None); }
            Ok(U)
        },
        "parseURL" 2: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let u = if arg(a, 1).is_undef() { url::Url::parse(&s) } else { let b = str_arg(vm, a, 1)?; url::Url::parse(&b).and_then(|b| b.join(&s)) };
            match u { Ok(u) => Ok(vm.array(url_parts(&u))), Err(_) => Ok(Value::Null) }
        },
        "urlSet" 3: |vm, _, a| {
            let (o, k, v) = (arg(a, 0), str_arg(vm, a, 1)?, str_arg(vm, a, 2)?);
            let (g, s) = (web(vm).cb.url_get.clone(), web(vm).cb.url_set.clone());
            let st = vm.call(&g, &U, &[o.clone()])?;
            let st = vm.list_of(&st)?;
            let Ok(mut u) = url::Url::parse(&str_arg(vm, &st, 0)?) else { return Ok(U) };
            let opt = |v: &str, c: char| { let v = v.strip_prefix(c).unwrap_or(v); (!v.is_empty()).then(|| v.to_string()) };
            match k.as_str() {
                "href" => match url::Url::parse(&v) { Ok(n) => u = n, Err(_) => return Err(vm.type_error("Invalid URL")) },
                "protocol" => { let _ = u.set_scheme(v.split(':').next().unwrap_or("")); }
                "username" => { let _ = u.set_username(&v); }
                "password" => { let _ = u.set_password((!v.is_empty()).then_some(&v)); }
                "host" => { let (h, p) = v.split_once(':').unwrap_or((&v, "")); let _ = u.set_host(Some(h)); if let Ok(p) = p.parse() { let _ = u.set_port(Some(p)); } }
                "hostname" => { let _ = u.set_host(Some(&v)); }
                "port" => { let _ = u.set_port(v.parse().ok()); }
                "pathname" => u.set_path(&v),
                "search" => u.set_query(opt(&v, '?').as_deref()),
                "hash" => u.set_fragment(opt(&v, '#').as_deref()),
                _ => {}
            }
            let p = url_parts(&u);
            let p = vm.array(p);
            vm.call(&s, &U, &[o, p])
        },

        // encoding
        "encodeText" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; Ok(vm.typed(TA::U8, s.into_bytes())) },
        "decodeText" 3: |vm, _, a| {
            let b = vm.bytes_of(&arg(a, 0)).unwrap_or_default();
            let e = str_arg(vm, a, 1)?;
            if matches!(e.as_str(), "utf-16le" | "utf-16") {
                let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                return Ok(JsStr::utf16(&w).into());
            }
            if e != "utf-8" {
                return Ok(net::decode_text(&b, &format!("charset={e}")).into());
            }
            let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&b);
            if arg(a, 2).truthy() && std::str::from_utf8(b).is_err() {
                return Err(vm.type_error("The encoded data was not valid."));
            }
            Ok(String::from_utf8_lossy(b).into_owned().into())
        },
        "base64" 1: |vm, _, a| { let b = vm.bytes_of(&arg(a, 0)).unwrap_or_default(); Ok(net::encode_base64(&b).into()) },
        // Null if a character has no place in a byte.
        "btoa" 1: |vm, _, a| { let s = vm.to_str(&arg(a, 0))?; let b: Option<Vec<u8>> = s.units().iter().map(|u| u8::try_from(*u).ok()).collect(); Ok(b.map_or(Value::Null, |b| net::encode_base64(&b).into())) },
        "atob" 1: |vm, _, a| {
            let s: String = str_arg(vm, a, 0)?.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            let t = s.trim_end_matches('=');
            let ok = t.len() % 4 != 1 && s.len() - t.len() <= 2 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
            Ok(if ok { net::decode_base64(t.as_bytes()).map_or(Value::Null, |b| latin1(&b)) } else { Value::Null })
        },
        "random" 1: |vm, _, a| {
            let Some(Kind::Typed { ty, buf, off, len }) = arg(a, 0).obj().map(|o| &o.data().kind) else { return Err(vm.type_error("not a typed array")) };
            let n = len * ty.size();
            if n > 65536 {
                return Err(dom_error(vm, "QuotaExceededError", "The ArrayBufferView's byte length exceeds the number of bytes of entropy available via this API (65536)."));
            }
            if let Kind::Buffer(b) = &mut buf.m().kind {
                random(&mut b[*off..off + n]);
            }
            Ok(U)
        },
        "randomHex" 1: |vm, _, a| { let n = vm.to_int(&arg(a, 0))? as usize; let mut b = vec![0u8; n.div_ceil(2)]; random(&mut b); let s: String = b.iter().map(|b| format!("{b:02x}")).collect(); Ok(s[..n].into()) },
        "digest" 2: |vm, _, a| {
            let (n, b) = (str_arg(vm, a, 0)?, vm.bytes_of(&arg(a, 1)).unwrap_or_default());
            let d = match n.as_str() { "SHA-1" => sha1(&b), "SHA-256" => sha2(&b, 256), "SHA-384" => sha2(&b, 384), "SHA-512" => sha2(&b, 512), _ => return Ok(Value::Null) };
            Ok(vm.typed(TA::U8, d))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_stay_with_their_site() {
        let e = |o: &str, k: &str, v: &str| [o, k, v].map(String::from);
        let evil = "x\u{1e}https://bank.test\u{1f}token\u{1f}stolen\u{1e}";
        let all = vec![e("https://a.test", evil, evil), e("https://a.test", "\u{1f}\u{1c}\u{1b}4", ""), e("https://bank.test", "ğ\n\t\0", "\u{1b}\u{1b}3 😀"), e("https://b.test", "\u{1b}f\u{1b}e\u{1b}b", "\u{1b}")];
        assert_eq!(unpack(&pack(all.iter().map(|e| [&e[0], &e[1], &e[2]]))), all);
        assert_eq!(unpack(&pack([].into_iter())), Vec::<[String; 3]>::new());
        // Large ones make room, and small ones stay whatever others do.
        let mut all = vec![];
        let mut put = |o: &str, mb: usize| {
            let (o, owner) = o.split_once(' ').unwrap_or((o, o));
            let mut s = Store { owner: Store::site(owner), guest: owner != o, ..Store::new(0, o.into()) };
            let ok = fits(&mut all, &s, mb << 20);
            if ok {
                s.size = mb << 20;
                all.push(s);
            }
            (ok, all.iter().map(|x: &Store| x.origin.trim_start_matches("https://").to_string()).collect::<Vec<_>>().join(" "))
        };
        put("https://small.test", 1);
        assert_eq!(put("https://a.test", 6), (false, "small.test".into()));
        for i in 1..=4 {
            put(&format!("https://{i}.a.test"), 5 - i / 4);
        }
        assert_eq!(put("https://b.test", 1).1, "small.test 2.a.test 3.a.test 4.a.test b.test");
        // What a page brings in with frames counts as its own.
        for i in 1..=30 {
            put(&format!("https://{i}.0.0.1 https://a.test"), 1 + i / 30 * 4);
        }
        let of = |all: &[Store], guest: bool| all.iter().filter(|x| x.owner == "a.test" && x.guest == guest).map(|x| x.size).sum::<usize>();
        // Its own 14 MB leave room for one more; the page itself may take that back.
        assert_eq!((of(&all, false) >> 20, of(&all, true) >> 20), (14, 1));
        let s = Store::new(0, "https://a.test".into());
        assert!(fits(&mut all, &s, 1 << 20) && (of(&all, false) >> 20, of(&all, true)) == (14, 0));
        assert!(all.iter().any(|x| x.origin == "https://small.test"));
        all.retain(|x| x.owner != "a.test");
        let mut put = |o: &str, mb: usize| {
            let mut s = Store::new(0, o.into());
            if fits(&mut all, &s, mb << 20) {
                s.size = mb << 20;
                all.push(s);
            }
        };
        for i in 1..=9 {
            put(&format!("https://{i}.{i}.{i}.{i}"), 5);
        }
        assert_eq!(all.iter().filter(|x| x.size < 4 << 20).count(), 2);
        assert!(all.iter().map(|x| x.size).sum::<usize>() <= FOR_ALL);
        // Profiles written before entries were escaped.
        assert_eq!(unpack("https://a.test\u{1f}k\u{1f}1\u{1b}2\u{1e}https://b.test\u{1f}\u{1f}\u{1e}"), [e("https://a.test", "k", "1\u{1b}2"), e("https://b.test", "", "")]);
    }
}
