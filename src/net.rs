//! HTTP(S) client: cookies, redirects, charset decoding, a worker pool and a
//! small response cache. TLS always goes through Windows' native provider.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::Url;

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) OxideEngine/0.3 (Pure Rust)";
pub const LANGS: &str = "tr-TR,tr;q=0.9,en-US;q=0.8,en;q=0.7";

// ───────────────────────── who asks ─────────────────────────

/// For whom a thread works. Threads that take over work also take over this.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Context {
    /// A private tab: cookies, storage and cache of its own that never reach the disk.
    pub private: bool,
    /// A document in a frame, shown by another site.
    pub guest: bool,
}
thread_local! {
    static CONTEXT: std::cell::Cell<Context> = const { std::cell::Cell::new(Context { private: false, guest: false }) };
}
pub fn context() -> Context {
    CONTEXT.get()
}
pub fn enter(c: Context) {
    CONTEXT.set(c);
}
/// Runs `f` for a document that may be the guest of another site.
pub fn as_guest<R>(guest: bool, f: impl FnOnce() -> R) -> R {
    let was = context();
    enter(Context { guest, ..was });
    let r = f();
    enter(was);
    r
}
/// Whether the user keeps cookies from sites that only appear inside of others.
pub fn blocks_guests() -> bool {
    crate::profile::setting("cookies").as_deref() == Some("own")
}

// ───────────────────────── cookies ─────────────────────────

struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    expires: Option<u64>,
    same: SameSite,
    /// When it was set or sent last.
    used: u64,
    /// When it was set last.
    made: u64,
}
#[derive(Clone, Copy, PartialEq)]
enum SameSite {
    Lax,
    Strict,
    /// Also sent from pages of other sites.
    Off,
}

/// How the page behind a request relates to its server; decides which cookies go along.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Reach {
    /// The same site, or the user's own doing.
    Own,
    /// A link followed from another site.
    Link,
    /// Something a page of another site loads.
    Other,
}

/// Second-level names under which others register their own: `example.com.tr`.
fn is_suffix(d: &str) -> bool {
    let Some((a, b)) = d.split_once('.') else { return true };
    if b.contains('.') {
        return d == "s3.amazonaws.com";
    }
    const HOSTS: &[&str] = &[
        "github.io", "gitlab.io", "vercel.app", "netlify.app", "pages.dev", "workers.dev", "web.app", "firebaseapp.com", "herokuapp.com", "blogspot.com", "azurewebsites.net", "cloudfront.net", "onrender.com",
        "fly.dev", "glitch.me", "surge.sh", "r2.dev", "repl.co", "wixsite.com", "translate.goog", "ngrok.io", "ngrok.app", "deno.dev",
    ];
    const LANDS: &str = " tr uk jp kr au nz br cn tw hk in za il th id my sg ph vn mx ar co pe ve ec uy py bo eg sa ae pk bd lk ng ke gh ua cy gr mt pl hu ro rs tn ma jo lb kw qa om bh ir iq az ge uz kz np mm kh ";
    let land = b.len() == 2 && LANDS.contains(&format!(" {b} "));
    HOSTS.contains(&d)
        || b.len() == 2 && a == "com"
        || land && ["co", "org", "net", "edu", "gov", "ac", "mil", "gob", "go", "or", "ne"].contains(&a)
        || b == "tr" && ["gen", "web", "bel", "k12", "av", "dr", "pol", "name", "info", "biz", "tel", "tv", "bbs", "kep", "tsk"].contains(&a)
        || b == "uk" && ["me", "ltd", "plc", "nhs", "sch", "police"].contains(&a)
        || b == "au" && ["id", "asn"].contains(&a)
}

/// The part of a host name that one owner registers.
pub fn site_of(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    let mut site = host;
    let mut rest = host;
    while !is_suffix(rest) {
        site = rest;
        rest = rest.split_once('.').map_or("", |p| p.1);
    }
    site
}

/// Reach of a request to `url` from a page of the origin `from`.
pub fn reach(from: Option<&str>, url: &str, link: bool) -> Reach {
    let Some(from) = from else { return Reach::Own };
    let part = |u: &str| Url::parse(u).ok().and_then(|u| Some((u.scheme().to_string(), site_of(&u.host_str()?.to_ascii_lowercase()).to_string())));
    match (part(from), part(url)) {
        (Some(a), Some(b)) if a == b => Reach::Own,
        _ if link => Reach::Link,
        _ => Reach::Other,
    }
}

/// In the order they were set: those that are kept, and those of private windows.
static JARS: [Mutex<Vec<Cookie>>; 2] = [const { Mutex::new(Vec::new()) }; 2];
fn jar() -> std::sync::MutexGuard<'static, Vec<Cookie>> {
    JARS[context().private as usize].lock().unwrap()
}
/// What browsers agree on: bytes of name and value, bytes of an attribute, cookies of a site, all cookies.
const COOKIE: usize = 4096;
const ATTRIBUTE: usize = 1024;
const PER_SITE: usize = 180;
const COOKIES: usize = 3300;

/// Drops cookies of sites that have too many, and some of all when there are too many of them.
/// The ones used least recently go first.
fn thin_out(jar: &mut Vec<Cookie>) {
    let mut sites: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, c) in jar.iter().enumerate() {
        sites.entry(site_of(&c.domain)).or_default().push(i);
    }
    let newest = |v: &mut Vec<usize>, n: usize| {
        v.sort_by_key(|&i| std::cmp::Reverse((jar[i].used, i)));
        v.truncate(n);
    };
    let mut all = vec![];
    for mut s in sites.into_values() {
        newest(&mut s, PER_SITE);
        all.append(&mut s);
    }
    newest(&mut all, COOKIES);
    let mut keep = vec![false; jar.len()];
    all.into_iter().for_each(|i| keep[i] = true);
    let mut keep = keep.into_iter();
    jar.retain(|_| keep.next().unwrap());
}

/// Cookies that outlive the session, one per line.
pub fn export_cookies() -> String {
    let flag = |b: bool| if b { "1" } else { "0" };
    let same = |s: SameSite| match s {
        SameSite::Lax => "",
        SameSite::Strict => "strict",
        SameSite::Off => "none",
    };
    let line = |c: &Cookie| c.expires.map(|e| [&c.name, &c.value, &c.domain, flag(c.host_only), &c.path, flag(c.secure), flag(c.http_only), &e.to_string(), same(c.same), &c.used.to_string(), &c.made.to_string()].join("\t") + "\n");
    JARS[0].lock().unwrap().iter().filter_map(line).collect()
}
pub fn import_cookies(s: &str) {
    let t = now();
    let read = |l: &str| {
        // Older profiles do not say when a cookie was used or set.
        let mut l: Vec<&str> = l.split('\t').collect();
        let mut time = |n: usize| if l.len() == n { l.pop()?.parse().ok() } else { Some(0) };
        let (made, used) = (time(11)?, time(10)?);
        let [name, value, domain, host_only, path, secure, http_only, e, same] = l.try_into().ok()?;
        let same = match same {
            "strict" => SameSite::Strict,
            "none" => SameSite::Off,
            _ => SameSite::Lax,
        };
        let e = e.parse().ok().filter(|e| *e > t)?;
        if name.len() + value.len() > COOKIE || path.len() > ATTRIBUTE {
            return None;
        }
        Some(Cookie { name: name.into(), value: value.into(), domain: domain.into(), host_only: host_only == "1", path: path.into(), secure: secure == "1", http_only: http_only == "1", expires: Some(e), same, used, made })
    };
    let mut jar = JARS[0].lock().unwrap();
    jar.extend(s.lines().filter_map(read));
    thin_out(&mut jar);
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `Cookie` header value for `url`; `script` hides HttpOnly cookies.
pub fn cookies_for(url: &str, script: bool, reach: Reach) -> String {
    let Ok(u) = Url::parse(url) else { return String::new() };
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let t = now();
    let mut jar = jar();
    jar.retain(|c| c.expires.is_none_or(|e| e > t));
    let path = u.path();
    jar.iter_mut()
        .filter(|c| {
            (host == c.domain || (!c.host_only && host.ends_with(&format!(".{}", c.domain))))
                && (path == c.path || path.starts_with(&c.path) && (c.path.ends_with('/') || path.as_bytes().get(c.path.len()) == Some(&b'/')))
                && (!c.secure || u.scheme() == "https")
                && !(script && c.http_only)
                && match reach {
                    Reach::Own => true,
                    Reach::Link => c.same != SameSite::Strict,
                    Reach::Other => c.same == SameSite::Off,
                }
        })
        .map(|c| {
            c.used = t;
            format!("{}={}", c.name, c.value)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn store_cookie(url: &str, line: &str, script: bool, reach: Reach) {
    let Ok(u) = Url::parse(url) else { return };
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let mut parts = line.split(';');
    let first = parts.next().unwrap_or("");
    let (name, value) = first.split_once('=').unwrap_or(("", first));
    let dir = u.path().rfind('/').filter(|i| *i > 0).map(|i| &u.path()[..i]).unwrap_or("/");
    let mut c = Cookie { name: name.trim().into(), value: value.trim().into(), domain: host.clone(), host_only: true, path: dir.into(), secure: false, http_only: false, expires: None, same: SameSite::Lax, used: now(), made: now() };
    let mut max_age = false;
    for p in parts {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        let v = v.trim();
        if v.len() > ATTRIBUTE {
            continue;
        }
        match k.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                let d = v.trim_start_matches('.').to_ascii_lowercase();
                // Reject foreign domains and bare public suffixes.
                if is_suffix(&d) || !(host == d || host.ends_with(&format!(".{d}"))) {
                    if d != host && !d.is_empty() {
                        return;
                    }
                } else {
                    c.domain = d;
                    c.host_only = false;
                }
            }
            "path" if v.starts_with('/') => c.path = v.into(),
            "secure" => c.secure = true,
            "httponly" => c.http_only = true,
            "samesite" => {
                c.same = match v.to_ascii_lowercase().as_str() {
                    "strict" => SameSite::Strict,
                    "none" => SameSite::Off,
                    _ => SameSite::Lax,
                }
            }
            "max-age" => {
                if let Ok(n) = v.parse::<i64>() {
                    max_age = true;
                    c.expires = Some(if n <= 0 { 0 } else { now() + n as u64 });
                }
            }
            "expires" if !max_age => c.expires = parse_http_date(v),
            _ => {}
        }
    }
    if script && c.http_only {
        return;
    }
    if c.same == SameSite::Off && !c.secure {
        c.same = SameSite::Lax;
    }
    if reach == Reach::Other && c.same != SameSite::Off || c.secure && u.scheme() != "https" {
        return;
    }
    if [&c.name, &c.value, &c.path].iter().any(|s| s.contains(char::is_control)) || c.name.len() + c.value.len() > COOKIE || c.path.len() > ATTRIBUTE {
        return;
    }
    crate::profile::CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut jar = jar();
    jar.retain(|o| !(o.name == c.name && o.domain == c.domain && o.path == c.path));
    if c.expires.is_none_or(|e| e > now()) {
        let site = site_of(&c.domain).to_string();
        jar.push(c);
        // Only a full jar needs a closer look.
        if jar.len() > COOKIES || jar.len() > PER_SITE && jar.iter().filter(|c| c.domain.ends_with(&site)).count() > PER_SITE {
            thin_out(&mut jar);
        }
    }
}

/// Names and hosts of the cookies that the site of `url` has.
pub fn cookies_of(url: &str) -> Vec<(String, String)> {
    let Some(host) = host_of(url) else { return vec![] };
    let site = site_of(&host);
    jar().iter().filter(|c| site_of(&c.domain) == site && c.expires.is_none_or(|e| e > now())).map(|c| (c.name.clone(), c.domain.clone())).collect()
}
/// Deletes cookies: of the site of an address or of all, set since a moment.
pub fn forget_cookies(url: Option<&str>, since: u64) {
    let host = url.map(|u| host_of(u).unwrap_or_default());
    jar().retain(|c| c.made < since || host.as_ref().is_some_and(|h| site_of(&c.domain) != site_of(h)));
    crate::profile::CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
pub fn host_of(url: &str) -> Option<String> {
    Url::parse(url).ok()?.host_str().map(str::to_ascii_lowercase)
}

/// Days since the Unix epoch for a proleptic Gregorian date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn parse_http_date(s: &str) -> Option<u64> {
    let toks: Vec<&str> = s.split([' ', '-', ',']).filter(|t| !t.is_empty()).collect();
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let mi = toks.iter().position(|t| t.len() >= 3 && t.is_char_boundary(3) && months.contains(&t[..3].to_ascii_lowercase().as_str()))?;
    let m = months.iter().position(|m| toks[mi][..3].eq_ignore_ascii_case(m))? as i64 + 1;
    let d: i64 = toks.get(mi.checked_sub(1)?)?.parse().ok()?;
    let mut y: i64 = toks.get(mi + 1)?.parse().ok()?;
    if y < 100 {
        y += if y < 70 { 2000 } else { 1900 };
    }
    let hms: Vec<i64> = toks.iter().find(|t| t.contains(':'))?.split(':').filter_map(|x| x.parse().ok()).collect();
    let secs = days_from_civil(y, m, d) * 86400 + hms.first()? * 3600 + hms.get(1)? * 60 + hms.get(2).unwrap_or(&0);
    Some(secs.max(0) as u64)
}

// ───────────────────────── requests ─────────────────────────

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(20)))
            // What still arrives, however slowly, is waited for; a silent server is given up.
            .timeout_per_read(Some(Duration::from_secs(30)))
            .timeout_per_write(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(300)))
            .max_redirects(0)
            .max_redirects_will_error(false)
            .max_idle_connections(32)
            .max_idle_connections_per_host(8)
            .user_agent(USER_AGENT)
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .build()
            .new_agent()
    })
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Leave cookies out (cross-origin `omit`).
    pub no_cookies: bool,
    /// Origin of the page that causes the request; none when the user does.
    pub from: Option<String>,
    /// Loads the document of a tab.
    pub top: bool,
    /// For scripts: cookies only go to the page's own origin.
    pub own_cookies: bool,
    /// For scripts: other origins are asked for permission.
    pub cors: bool,
    /// With `cors`: needs permission in advance, so it must not be sent on elsewhere.
    pub special: bool,
    /// What comes is to be saved and not shown, under this name if it is not empty.
    pub save: Option<String>,
    /// What the object URL stood for when this was asked for. Scripts often take it back at once.
    pub blob: Option<Blob>,
}
impl Request {
    pub fn get(url: &str, accept: &str) -> Request {
        Request { method: "GET".into(), url: url.into(), headers: vec![("Accept".into(), accept.into())], blob: blob(url), ..Default::default() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub error: Option<String>,
    /// The body, if it is a file for the disk: it is read while it is written there.
    pub rest: Option<Rest>,
    /// Written by the browser because there is nothing of the server to show.
    pub notice: bool,
    /// A picture or a text that the browser put into a page to show it.
    pub wrapped: bool,
}

/// An answer that is still to be read.
#[derive(Clone)]
pub struct Rest {
    from: Arc<Mutex<Option<Box<dyn FnOnce() -> Box<dyn Read> + Send>>>>,
    /// Bytes in all, if the server says so.
    pub size: Option<u64>,
    /// Whether it answers something that was sent, so that the address alone does not bring it back.
    pub sent: bool,
}
impl Rest {
    pub fn new(from: impl Read + Send + 'static, size: Option<u64>) -> Rest {
        Rest { from: Arc::new(Mutex::new(Some(Box::new(move || Box::new(from))))), size, sent: false }
    }
    /// For bytes that are all there.
    pub fn of(body: Vec<u8>) -> Rest {
        let n = body.len();
        let p = crate::limits::Parcel::new(body, n, None);
        Rest { from: Arc::new(Mutex::new(Some(Box::new(move || Box::new(std::io::Cursor::new(p.open())))))), size: Some(n as u64), sent: false }
    }
    pub fn open(&self) -> Option<Box<dyn Read>> {
        let f = self.from.lock().unwrap().take();
        f.map(|f| f())
    }
}
impl std::fmt::Debug for Rest {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Rest({:?})", self.size)
    }
}

/// The answer to a request that could not even be tried.
pub fn failed(url: &str) -> Response {
    Response { url: url.into(), error: Some("Request failed".into()), ..Default::default() }
}
impl Response {
    pub fn header(&self, n: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        for (mark, unit) in [([0xff, 0xfe], u16::from_le_bytes as fn([u8; 2]) -> u16), ([0xfe, 0xff], u16::from_be_bytes)] {
            if let Some(r) = self.body.strip_prefix(&mark) {
                return char::decode_utf16(r.chunks_exact(2).map(|p| unit([p[0], p[1]]))).map(|c| c.unwrap_or('\u{fffd}')).collect();
            }
        }
        decode_text(&self.body, self.header("content-type").unwrap_or(""))
    }
    pub fn ok(&self) -> bool {
        self.error.is_none() && (200..300).contains(&self.status)
    }
}

fn run<B: ureq::AsSendBody>(r: ureq::http::Request<B>, files: bool) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    if !files {
        return agent().run(r);
    }
    // Large files take as long as they take.
    agent().run(agent().configure_request(r).timeout_global(None).timeout_recv_response(Some(Duration::from_secs(300))).build())
}
/// What a page may load: at most 48 MB in five minutes.
pub fn read_body(mut from: impl Read) -> std::io::Result<Vec<u8>> {
    let (mut out, mut buf, start) = (vec![], [0u8; 16 << 10], Instant::now());
    loop {
        let n = match from.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => r?,
        };
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > 48 << 20 {
            return Err(std::io::Error::other("the answer is too large"));
        }
        if start.elapsed() > Duration::from_secs(300) {
            return Err(std::io::Error::other("the answer takes too long"));
        }
    }
}

pub fn fetch(req: &Request) -> Response {
    request(req, false)
}
/// `files`: what is to be saved comes as `rest`.
fn request(req: &Request, files: bool) -> Response {
    let mut url = req.url.clone();
    let mut method = if req.method.is_empty() { "GET".to_string() } else { req.method.to_ascii_uppercase() };
    let mut body = req.body.clone();
    let fail = |url: &str, e: String| Response { url: url.into(), error: Some(e), ..Default::default() };
    if let Some(d) = url.strip_prefix("data:") {
        let Some((mime, bytes)) = decode_data_url(d) else { return fail(&url, "invalid data URL".into()) };
        return Response { url, status: 200, headers: vec![("content-type".into(), mime)], body: bytes, ..Default::default() };
    }
    if url.starts_with("blob:") {
        return match req.blob.clone().or_else(|| blob(&url)) {
            Some(b) => Response { status: 200, headers: vec![("content-type".into(), b.0.clone())], body: b.1.clone(), url, ..Default::default() },
            None => fail(&url, "blob not found".into()),
        };
    }
    if url.starts_with("file:") {
        let path = Url::parse(&url).ok().and_then(|u| u.to_file_path().ok());
        return match path.map(std::fs::read) {
            Some(Ok(b)) => Response { status: 200, headers: vec![("content-type".into(), String::new())], body: b, url, ..Default::default() },
            _ => fail(&url, "file not found".into()),
        };
    }
    let first = origin_of(&url);
    for hop in 0..12 {
        let at = origin_of(&url);
        if hop > 0 && at != first && req.special {
            return fail(&url, "blocked by CORS policy: a request that needs a preflight was redirected".into());
        }
        let away = req.from.as_ref().is_some_and(|f| *f != at);
        let reach = reach(req.from.as_deref(), &url, req.top && matches!(method.as_str(), "GET" | "HEAD"));
        let guest = !req.top && (reach == Reach::Other || context().guest) && blocks_guests();
        let cookies = !(req.no_cookies || guest || req.own_cookies && away);
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return fail(&url, "unsupported URL scheme".into());
        }
        let mut b = ureq::http::Request::builder().method(method.as_str()).uri(&url);
        for (k, v) in req.headers.iter().filter(|h| at == first || !h.0.eq_ignore_ascii_case("authorization")) {
            b = b.header(k, v);
        }
        if req.cors && away && !req.headers.iter().any(|h| h.0.eq_ignore_ascii_case("origin")) {
            b = b.header("Origin", req.from.as_deref().unwrap_or("null"));
        }
        if !req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("accept-language")) {
            b = b.header("Accept-Language", LANGS);
        }
        if cookies {
            let c = cookies_for(&url, false, reach);
            if !c.is_empty() {
                b = b.header("Cookie", c);
            }
        }
        // Only methods that are about content say that they have none.
        let r = if body.is_none() && !matches!(method.as_str(), "POST" | "PUT" | "PATCH") { b.body(()).map(|r| run(r, files)) } else { b.body(body.clone().unwrap_or_default()).map(|r| run(r, files)) };
        let r = match r {
            Ok(r) => r,
            Err(e) => return fail(&url, e.to_string()),
        };
        let mut resp = match r {
            Ok(r) => r,
            Err(e) => return fail(&url, e.to_string()),
        };
        let mut headers = Vec::new();
        for (k, v) in resp.headers() {
            let v = String::from_utf8_lossy(v.as_bytes()).into_owned();
            if k.as_str() == "set-cookie" && cookies {
                store_cookie(&url, &v, false, reach);
            }
            headers.push((k.as_str().to_string(), v));
        }
        let status = resp.status().as_u16();
        let loc = headers.iter().find(|(k, _)| k == "location").map(|(_, v)| v.clone());
        if let (301 | 302 | 303 | 307 | 308, Some(l)) = (status, loc) {
            let next = resolve_url(&url, &l);
            if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
                method = "GET".into();
                body = None;
            }
            url = next;
            continue;
        }
        let mut r = Response { url, status, headers, ..Default::default() };
        if files && (req.save.is_some() && r.ok() || download_name(&r).is_some()) {
            // The length is that of what is sent, which may be packed.
            let size = r.header("content-length").filter(|_| r.header("content-encoding").is_none()).and_then(|n| n.trim().parse().ok());
            r.rest = Some(Rest { sent: method != "GET", ..Rest::new(resp.into_body().into_reader(), size) });
            return r;
        }
        return match read_body(resp.body_mut().as_reader()) {
            Ok(body) => Response { body, ..r },
            Err(e) => fail(&r.url, e.to_string()),
        };
    }
    fail(&url, "too many redirects".into())
}

/// Type and bytes.
type Blob = Arc<(String, Vec<u8>)>;
/// Object URLs created by scripts.
static BLOBS: Mutex<Vec<(String, Blob)>> = Mutex::new(Vec::new());
pub fn blob(url: &str) -> Option<Blob> {
    let url = url.split('#').next().filter(|u| u.starts_with("blob:"))?;
    BLOBS.lock().unwrap().iter().find(|b| b.0 == url).map(|b| b.1.clone())
}
pub fn put_blob(url: &str, data: Option<(String, Vec<u8>)>) {
    let mut b = BLOBS.lock().unwrap();
    b.retain(|x| x.0 != url);
    if let Some(d) = data {
        b.push((url.into(), d.into()));
    }
}

pub fn origin_of(url: &str) -> String {
    let u = url.strip_prefix("blob:").unwrap_or(url);
    Url::parse(u).map(|u| u.origin().ascii_serialization()).unwrap_or("null".into())
}

/// How a script-initiated request may be used by its page.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub origin: String,
    pub mode: String,
    pub credentials: String,
}

/// `fetch` for scripts: applies the same-origin policy and CORS. The second value is the
/// response type (`basic`, `cors`, `opaque` or `error`).
pub fn fetch_for_script(mut req: Request, p: &Policy) -> (Response, &'static str) {
    // Data in the address itself, or made by a script of the same origin.
    let inline = req.url.starts_with("data:") || req.url.starts_with("blob:");
    let own = |u: &str| p.origin != "null" && origin_of(u) == p.origin;
    let cross = !inline && !own(&req.url);
    let deny = |url: &str, why: &str| (Response { url: url.into(), error: Some(why.into()), ..Default::default() }, "error");
    if is_local(&req.url) {
        return deny(&req.url, "not allowed to load local resource");
    }
    if req.url.starts_with("blob:") && origin_of(&req.url) != p.origin {
        return deny(&req.url, "blocked: object URL of another origin");
    }
    if cross && p.mode == "same-origin" {
        return deny(&req.url, "blocked: cross-origin request in same-origin mode");
    }
    let creds = p.credentials == "include";
    req.no_cookies = p.credentials == "omit";
    req.own_cookies = !creds;
    req.from = Some(p.origin.clone());
    if p.mode == "no-cors" {
        let r = fetch(&req);
        if !cross && (inline || own(&r.url)) {
            return (r, "basic");
        }
        return (Response { url: String::new(), error: r.error, ..Default::default() }, "opaque");
    }
    let allowed = |r: &Response| {
        let o = r.header("access-control-allow-origin").unwrap_or("").trim();
        if creds { o == p.origin && r.header("access-control-allow-credentials").is_some_and(|c| c.trim() == "true") } else { o == "*" || o == p.origin }
    };
    let simple = |(k, v): &(String, String)| match k.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" | "referer" => true,
        "content-type" => ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"].contains(&v.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str()),
        _ => false,
    };
    let mut extra: Vec<String> = req.headers.iter().filter(|h| !simple(h)).map(|h| h.0.to_ascii_lowercase()).collect();
    extra.sort();
    req.cors = true;
    req.special = !extra.is_empty() || !matches!(req.method.as_str(), "GET" | "HEAD" | "POST");
    if cross && req.special {
        let mut pre = Request { method: "OPTIONS".into(), url: req.url.clone(), no_cookies: true, ..Default::default() };
        pre.headers = vec![("Accept".into(), "*/*".into()), ("Origin".into(), p.origin.clone()), ("Access-Control-Request-Method".into(), req.method.clone())];
        if !extra.is_empty() {
            pre.headers.push(("Access-Control-Request-Headers".into(), extra.join(",")));
        }
        let r = fetch(&pre);
        let list = |n: &str| r.headers.iter().filter(|h| h.0.eq_ignore_ascii_case(n)).flat_map(|h| h.1.split(',')).map(|s| s.trim().to_ascii_lowercase()).collect::<Vec<_>>();
        let (h, m) = (list("access-control-allow-headers"), list("access-control-allow-methods"));
        let star = |l: &[String]| !creds && l.iter().any(|x| x == "*");
        let method_ok = matches!(req.method.as_str(), "GET" | "HEAD" | "POST") || star(&m) || m.contains(&req.method.to_ascii_lowercase());
        let bad = extra.iter().find(|e| !h.contains(e) && (!star(&h) || *e == "authorization"));
        let why = match bad {
            _ if !r.ok() => format!("the preflight request failed ({})", r.error.clone().unwrap_or(r.status.to_string())),
            _ if !allowed(&r) => format!("the server does not allow the origin {}{}", p.origin, if creds { " with credentials" } else { "" }),
            _ if !method_ok => format!("the server does not allow the method {}", req.method),
            Some(h) => format!("the server does not allow the header {h}"),
            None => String::new(),
        };
        if !why.is_empty() {
            return deny(&req.url, &format!("blocked by CORS policy: {why}"));
        }
    }
    if cross {
        req.headers.push(("Origin".into(), p.origin.clone()));
    }
    let mut r = fetch(&req);
    if r.error.is_some() {
        return (r, "error");
    }
    // The server may have sent the request on to somewhere else.
    if !cross && (inline || own(&r.url)) {
        return (r, "basic");
    }
    if p.mode == "same-origin" {
        return deny(&req.url, "blocked: redirected to another origin in same-origin mode");
    }
    if !allowed(&r) {
        return deny(&req.url, "blocked by CORS policy");
    }
    let expose = r.header("access-control-expose-headers").unwrap_or("").to_ascii_lowercase();
    let all = !creds && expose.trim() == "*";
    let expose: Vec<String> = expose.split(',').map(|s| s.trim().to_string()).collect();
    r.headers.retain(|(k, _)| {
        let k = k.to_ascii_lowercase();
        all || expose.contains(&k) || matches!(k.as_str(), "cache-control" | "content-language" | "content-length" | "content-type" | "expires" | "last-modified" | "pragma")
    });
    (r, "cors")
}

#[derive(Default)]
struct Cache {
    kept: HashMap<String, Response>,
    size: usize,
    /// On their way; whoever wants the same waits for them.
    busy: HashSet<String>,
}

/// Private windows have one of their own, as it tells what was visited.
static CACHES: LazyLock<[(Mutex<Cache>, Condvar); 2]> = LazyLock::new(Default::default);
fn cache() -> &'static (Mutex<Cache>, Condvar) {
    &CACHES[context().private as usize]
}
pub fn forget_cache() {
    let mut c = cache().0.lock().unwrap_or_else(|e| e.into_inner());
    c.kept.clear();
    c.size = 0;
}

/// What `fetch_cached` has kept.
pub fn cached(url: &str) -> Option<Response> {
    cache().0.lock().unwrap_or_else(|e| e.into_inner()).kept.get(url).cloned()
}

/// GET with a bounded in-memory cache, for static subresources of a page of `from`.
pub fn fetch_cached(url: &str, accept: &str, from: Option<String>) -> Response {
    struct Busy<'a>(&'a str);
    impl Drop for Busy<'_> {
        fn drop(&mut self) {
            cache().0.lock().unwrap_or_else(|e| e.into_inner()).busy.remove(self.0);
            cache().1.notify_all();
        }
    }
    {
        let mut c = cache().0.lock().unwrap();
        let mut waited = false;
        loop {
            if let Some(r) = c.kept.get(url) {
                return r.clone();
            }
            // What could not be kept is fetched by everyone at the same time.
            if waited || !c.busy.contains(url) {
                break;
            }
            while c.busy.contains(url) {
                c = cache().1.wait(c).unwrap();
            }
            waited = true;
        }
        c.busy.insert(url.to_string());
    }
    let _busy = Busy(url);
    let r = fetch(&Request { from, ..Request::get(url, accept) });
    let no_store = r.header("cache-control").is_some_and(|c| c.contains("no-store"));
    if r.ok() && !no_store && r.body.len() < 4 << 20 {
        let mut c = cache().0.lock().unwrap();
        if c.size + r.body.len() > 40 << 20 {
            c.kept.clear();
            c.size = 0;
        }
        c.size += r.body.len();
        c.kept.insert(url.to_string(), r.clone());
    }
    r
}

type Job = Box<dyn FnOnce() + Send>;

/// Runs `job` on a shared pool of network threads.
pub fn spawn(job: impl FnOnce() + Send + 'static) {
    static POOL: OnceLock<(Mutex<(VecDeque<Job>, usize, usize)>, Condvar)> = OnceLock::new();
    let (m, cv) = POOL.get_or_init(Default::default);
    let mut q = m.lock().unwrap();
    let who = context();
    q.0.push_back(Box::new(move || {
        enter(who);
        job()
    }));
    if q.1 < q.0.len() && q.2 < 16 {
        q.2 += 1;
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || {
                loop {
                    let mut q = m.lock().unwrap();
                    while q.0.is_empty() {
                        q.1 += 1;
                        q = cv.wait(q).unwrap();
                        q.1 -= 1;
                    }
                    let j = q.0.pop_front().unwrap();
                    drop(q);
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(j));
                }
            })
            .ok();
    }
    cv.notify_one();
}

// ───────────────────────── URLs & decoding ─────────────────────────

/// Whether an address belongs to this computer: files and the browser's own pages.
/// Pages from the web may neither open nor embed these.
pub fn is_local(u: &str) -> bool {
    let has = |s: &str| u.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s));
    has("oxide:") || has("file:") || has(crate::source::SCHEME)
}

/// What the user typed: a Windows path becomes the address of the file. Never for
/// text that comes from a page.
pub fn typed(raw: &str) -> String {
    let path = raw.trim().trim_matches('"');
    Url::from_file_path(path).map_or_else(|_| raw.to_string(), |u| u.to_string())
}

/// Where to search: short name, name, and the address with `%s` for the words.
/// The first one is used until the user chooses.
pub const ENGINES: [(&str, &str, &str); 6] = [
    ("google", "Google", "https://www.google.com/search?q=%s"),
    ("bing", "Bing", "https://www.bing.com/search?q=%s"),
    ("brave", "Brave Search", "https://search.brave.com/search?q=%s"),
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("lite", "DuckDuckGo Lite", "https://lite.duckduckgo.com/lite/?q=%s"),
    ("yandex", "Yandex", "https://yandex.com.tr/search/?text=%s"),
];

/// Name and address of the engine in use.
pub fn engine() -> (String, String) {
    let id = crate::profile::setting("search").unwrap_or_default();
    let own = (id == "own").then(|| crate::profile::setting("search-own")).flatten().filter(|a| is_template(a));
    own.map(|a| ("kendi adresin".to_string(), a)).unwrap_or_else(|| {
        let e = ENGINES.iter().find(|e| e.0 == id).unwrap_or(&ENGINES[0]);
        (e.1.into(), e.2.into())
    })
}
/// Whether words can be searched for with this address.
pub fn is_template(a: &str) -> bool {
    a.contains("%s") && Url::parse(&a.replace("%s", "x")).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some_and(|h| h.to_string() != "x"))
}
/// The address that searches for `words`.
pub fn search_url(words: &str) -> String {
    engine().1.replace("%s", &percent_encode(words.trim()))
}

pub fn normalize_input(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "oxide://home".to_string();
    }
    if t.get(..12).is_some_and(|s| s.eq_ignore_ascii_case(crate::source::SCHEME)) {
        let of = normalize_input(&t[12..]);
        return crate::source::address(&of).unwrap_or(of);
    }
    if ["oxide://", "http://", "https://", "file://", "data:", "about:"].iter().any(|p| t.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p))) {
        return url::Url::parse(t).map_or(t.to_string(), |u| u.to_string());
    }
    // This computer: the whole name, not every word that begins like it.
    let (host, rest) = t.split_at(t.find([':', '/', '?', '#']).unwrap_or(t.len()));
    let port = rest.strip_prefix(':').map(|r| r.split(['/', '?', '#']).next().unwrap_or(""));
    let host = host.to_ascii_lowercase();
    let here = host == "localhost" || host.ends_with(".localhost") && !host.contains(' ') || host.parse::<std::net::Ipv4Addr>().is_ok_and(|a| a.is_loopback());
    if here && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) || t.starts_with("[::1]") {
        let t = format!("http://{t}");
        return Url::parse(&t).map_or(t, |u| u.to_string());
    }
    if !t.contains(' ') && t.contains('.') {
        return format!("https://{t}");
    }
    search_url(t)
}

pub fn resolve_url(base: &str, href: &str) -> String {
    let h = href.trim();
    match Url::parse(base) {
        Ok(b) => b.join(h).map(|u| u.to_string()).unwrap_or_else(|_| h.to_string()),
        Err(_) => Url::parse(h).map(|u| u.to_string()).unwrap_or_else(|_| h.to_string()),
    }
}

pub fn form_encode(fields: &[(String, String)]) -> String {
    fields.iter().map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v))).collect::<Vec<_>>().join("&")
}

pub fn percent_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    o
}

/// Body of a `data:` URL (after the scheme): (mime, bytes).
pub fn decode_data_url(d: &str) -> Option<(String, Vec<u8>)> {
    let (meta, data) = d.split_once(',')?;
    let raw = percent_decode(data);
    match meta.strip_suffix(";base64") {
        Some(m) => Some((m.to_string(), decode_base64(&raw)?)),
        None => Some((if meta.is_empty() { "text/plain".into() } else { meta.to_string() }, raw)),
    }
}

pub fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &b in input {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b if b.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

pub fn encode_base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}

/// Decodes text honoring the BOM of UTF-8, `charset=` in the content type, or a `<meta charset>`.
pub fn decode_text(b: &[u8], ctype: &str) -> String {
    if let Some(r) = b.strip_prefix(b"\xef\xbb\xbf") {
        return String::from_utf8_lossy(r).into_owned();
    }
    let find = |s: &str| -> Option<String> {
        let i = s.find("charset")?;
        let r = s[i + 7..].trim_start().strip_prefix('=')?.trim_start().trim_start_matches(['"', '\'']);
        Some(r.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect())
    };
    let cs = find(&ctype.to_ascii_lowercase()).or_else(|| {
        let head = String::from_utf8_lossy(&b[..b.len().min(2048)]).to_ascii_lowercase();
        find(&head)
    });
    let tr = match cs.as_deref() {
        Some("iso-8859-9" | "windows-1254" | "latin5") => true,
        Some("iso-8859-1" | "windows-1252" | "latin1" | "iso-8859-15") => false,
        _ => return String::from_utf8_lossy(b).into_owned(),
    };
    const HI: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ',
        '\u{9d}', 'ž', 'Ÿ',
    ];
    b.iter()
        .map(|&c| match c {
            0x80..=0x9f => HI[c as usize - 0x80],
            0xd0 if tr => 'Ğ',
            0xdd if tr => 'İ',
            0xde if tr => 'Ş',
            0xf0 if tr => 'ğ',
            0xfd if tr => 'ı',
            0xfe if tr => 'ş',
            _ => c as char,
        })
        .collect()
}

/// What a file of the disk is, by its name and how it begins.
fn local_type(name: &str, b: &[u8]) -> &'static str {
    let ext = name.rsplit_once('.').map_or(String::new(), |p| p.1.to_ascii_lowercase());
    match ext.as_str() {
        "html" | "htm" | "xhtml" | "xht" | "shtml" => return "text/html",
        "svg" => return "image/svg+xml",
        _ => {}
    }
    let text = ["txt", "text", "log", "md", "csv", "tsv", "json", "js", "mjs", "ts", "css", "xml", "ini", "cfg", "conf", "toml", "yml", "yaml", "rs", "py", "c", "h", "cpp", "java", "cs", "sh", "bat", "ps1", "srt", "vtt"].contains(&ext.as_str());
    let magic: [(&[u8], &str); 7] = [
        (b"\x89PNG\r\n\x1a\n", "image/png"), (b"\xff\xd8\xff", "image/jpeg"), (b"GIF87a", "image/gif"), (b"GIF89a", "image/gif"), (b"BM", "image/bmp"),
        (b"\0\0\x01\0", "image/x-icon"), (b"%PDF-", "application/pdf"),
    ];
    // Text may begin like a picture too, but has no zeros.
    let binary = b[..b.len().min(4096)].contains(&0) && !b.starts_with(&[0xff, 0xfe]) && !b.starts_with(&[0xfe, 0xff]);
    if let Some(m) = magic.iter().find(|m| b.starts_with(m.0) && if text { binary && m.1.starts_with("image/") } else { binary || m.0 != b"BM" }) {
        return m.1;
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    if binary && !text {
        return "application/octet-stream";
    }
    let head = String::from_utf8_lossy(&b[..b.len().min(600)]).trim_start_matches('\u{feff}').trim_start().to_ascii_lowercase();
    let page = ["<!doctype html", "<html", "<head", "<body", "<script", "<style", "<title", "<meta", "<!--", "<table", "<div", "<iframe", "<h1", "<p>", "<br>"];
    let inner = head.strip_prefix("<?xml").and_then(|h| h.split_once("?>")).map_or(head.as_str(), |h| h.1.trim_start());
    let is_page = match ext.as_str() {
        "xml" => inner.starts_with("<!doctype html") || inner.starts_with("<html") && inner.contains("http://www.w3.org/1999/xhtml"),
        // Scripts of a server are often saved with the name of the address.
        "php" | "asp" | "aspx" | "jsp" => page.iter().any(|t| head.starts_with(t)),
        // Without any ending. A name that says something else must not run as a page.
        e => (e.is_empty() || e.contains(['/', '\\'])) && page.iter().any(|t| inner.starts_with(t)),
    };
    if is_page { "text/html" } else { "text/plain" }
}

/// Loads a top-level document (including the built-in `oxide://` pages).
pub fn load_document(req: &Request) -> Response {
    let url = &req.url;
    let failed = |e: &str| notice(url, "Sayfa Yüklenemedi", e);
    let html = |s: String| Response { url: url.clone(), status: 200, headers: vec![("content-type".into(), "text/html; charset=utf-8".into())], body: s.into_bytes(), ..Default::default() };
    if let Some(p) = url.strip_prefix("oxide://") {
        let p = p.split('#').next().unwrap_or("");
        let (p, query) = p.split_once('?').unwrap_or((p, ""));
        let sent = req.body.as_deref().unwrap_or(query.as_bytes());
        let fields: Vec<(String, String)> = url::form_urlencoded::parse(sent).into_owned().collect();
        let field = |k: &str| fields.iter().find(|f| f.0 == k).map(|f| f.1.trim());
        return html(match p.trim_end_matches('/') {
            "search" => match field("q").filter(|q| !q.is_empty()) {
                Some(q) => return load_document(&Request { url: search_url(q), ..req.clone() }),
                None => home_page(),
            },
            "settings" => match crate::settings::answer(&fields) {
                Some(page) => page,
                // Going back or reloading must not do it again.
                None => return load_document(&Request::get(&format!("oxide://settings#{}", field("part").unwrap_or("")), "*/*")),
            },
            "about" => colored(ABOUT_PAGE_HTML),
            "js-demo" => colored(JS_DEMO_HTML),
            k @ ("history" | "bookmarks") => crate::profile::page(k),
            _ => home_page(),
        });
    }
    if url.starts_with("about:") {
        return html(String::new());
    }
    if let Some(of) = url.strip_prefix(crate::source::SCHEME) {
        return crate::source::load(req, of);
    }
    let mut r = if url.starts_with("file:") {
        let Some(path) = Url::parse(url).ok().and_then(|u| u.to_file_path().ok()) else { return failed("Geçersiz dosya yolu") };
        let body = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => return failed(&e.to_string()),
        };
        let kind = match local_type(&path.to_string_lossy(), &body) {
            "application/octet-stream" | "application/pdf" => return failed("Bu dosya bir web sayfası, resim ya da düz metin değil. Oxide onu gösteremiyor."),
            // Editors of Windows also write the old Turkish encoding.
            "text/plain" => if std::str::from_utf8(&body).is_ok() { "text/plain; charset=utf-8" } else { "text/plain; charset=windows-1254" },
            k => k,
        };
        let r = Response { url: url.clone(), status: 200, headers: vec![("content-type".into(), kind.into())], body, ..Default::default() };
        if matches!(kind, "text/html" | "image/svg+xml") {
            return r;
        }
        r
    } else {
        request(req, true)
    };
    if r.rest.is_some() {
        return r;
    }
    if req.save.is_some() {
        return r;
    }
    if let Some(e) = r.error.take() {
        r = failed(&e);
    }
    let ct = r.header("content-type").unwrap_or("text/html").to_ascii_lowercase();
    if ct.starts_with("image/") {
        r.body = format!("<!DOCTYPE html><title>{0}</title><body style='margin:0;background:#0e0e0e;text-align:center'><img src='{0}' style='max-width:100%'>", escape_html(&r.url)).into_bytes();
        r.wrapped = true;
        r.headers = vec![("content-type".into(), "text/html".into())];
    } else if ct.starts_with("text/plain") || ct.contains("json") || ct.contains("javascript") || ct.starts_with("text/css") {
        let t = escape_html(&r.text());
        r.body = format!("<!DOCTYPE html><meta charset=utf-8><body><pre style='white-space:pre-wrap;word-break:break-word'>{t}</pre>").into_bytes();
        r.wrapped = true;
        r.headers = vec![("content-type".into(), "text/html; charset=utf-8".into())];
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers one request per entry and returns what it was asked.
    fn server(host: &str, answers: Vec<String>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind((host, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let run = move || {
            let one = |a: &String| {
                let (mut s, mut got, mut b) = (l.accept().unwrap().0, String::new(), [0u8; 2048]);
                while !got.contains("\r\n\r\n") {
                    let n = s.read(&mut b).unwrap();
                    got += std::str::from_utf8(&b[..n]).unwrap();
                }
                s.write_all(format!("HTTP/1.1 {a}\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecret").as_bytes()).unwrap();
                got.to_ascii_lowercase()
            };
            answers.iter().map(one).collect()
        };
        (port, std::thread::spawn(run))
    }

    #[test]
    fn scripts_only_read_what_they_may() {
        // Two origins: the page's server sends requests on to the other one.
        let policy = |port: u16, credentials: &str| Policy { origin: format!("http://127.0.0.1:{port}"), mode: "cors".into(), credentials: credentials.into() };
        let run = |answer: &str, extra: &[(&str, &str)], credentials: &str| {
            let (other, theirs) = server("127.0.0.2", vec![answer.into()]);
            store_cookie(&format!("http://127.0.0.2:{other}/"), "their=1; SameSite=Strict", false, Reach::Own);
            let (own, ours) = server("127.0.0.1", vec![format!("302 Found\r\nLocation: http://127.0.0.2:{other}/x")]);
            let mut req = Request::get(&format!("http://127.0.0.1:{own}/"), "*/*");
            req.headers.extend(extra.iter().map(|h| (h.0.to_string(), h.1.to_string())));
            let (r, ty) = fetch_for_script(req, &policy(own, credentials));
            if r.error.as_ref().is_some_and(|e| e.contains("preflight")) {
                // Nobody asked the other server; let it finish.
                let _ = fetch(&Request::get(&format!("http://127.0.0.2:{other}/end"), "*/*"));
            }
            ours.join().unwrap();
            (r, ty, theirs.join().unwrap().remove(0), own)
        };
        let (r, ty, _, _) = run("200 OK", &[], "same-origin");
        assert!(ty == "error" && r.body.is_empty() && r.error.is_some());
        let (r, ty, asked, own) = run("200 OK\r\nAccess-Control-Allow-Origin: *\r\nX-Own: 1", &[], "same-origin");
        assert_eq!((ty, r.text().as_str(), r.header("x-own")), ("cors", "secret", None));
        assert!(asked.contains(&format!("origin: http://127.0.0.1:{own}\r\n")) && !asked.contains("cookie:"), "{asked}");
        let (_, ty, asked, _) = run("200 OK\r\nAccess-Control-Allow-Origin: *", &[], "include");
        assert!(ty == "error" && !asked.contains("cookie:"), "a wildcard is no permission with cookies: {asked}");
        let (_, ty, asked, _) = run("200 OK\r\nAccess-Control-Allow-Origin: *", &[("X-Token", "a")], "same-origin");
        assert!(ty == "error" && asked.starts_with("get /end"), "{asked}");

        // What the user opens may be sent on, but a password for one server is not for another.
        let (other, theirs) = server("127.0.0.2", vec!["200 OK".into()]);
        let (own, ours) = server("127.0.0.1", vec![format!("302 Found\r\nLocation: http://127.0.0.2:{other}/x")]);
        let mut req = Request::get(&format!("http://127.0.0.1:{own}/"), "*/*");
        req.headers.push(("Authorization".into(), "Basic eA==".into()));
        assert_eq!(fetch(&req).text(), "secret");
        assert!(ours.join().unwrap()[0].contains("authorization:") && !theirs.join().unwrap()[0].contains("authorization:"));

        let file = Url::from_file_path(std::fs::canonicalize("Cargo.toml").unwrap()).unwrap().to_string();
        for origin in ["null", "https://a.test"] {
            for mode in ["cors", "no-cors", "same-origin"] {
                let p = Policy { origin: origin.into(), mode: mode.into(), credentials: "include".into() };
                for u in [&file, "oxide://history", "blob:https://b.test/1"] {
                    let (r, ty) = fetch_for_script(Request::get(u, "*/*"), &p);
                    assert!(ty == "error" && r.body.is_empty(), "{origin} {mode} {u}");
                }
            }
        }
    }

    #[test]
    fn cookies_in_use_stay() {
        let c = |site: usize, i: usize, used: u64| Cookie { name: format!("c{i}"), value: String::new(), domain: format!("a.s{site}.com"), host_only: true, path: "/".into(), secure: false, http_only: false, expires: Some(u64::MAX), same: SameSite::Lax, used, made: used };
        let mut jar = vec![c(0, 0, 9), c(0, 1, 1)];
        jar.extend((1..30).flat_map(|s| (0..200).map(move |i| (s, i))).map(|(s, i)| c(s, i, 5 + (i == 3) as u64)));
        thin_out(&mut jar);
        let of = |s: usize| jar.iter().filter(|c| c.domain == format!("a.s{s}.com")).map(|c| c.name.as_str()).collect::<Vec<_>>();
        // What was used last stays, however many cookies a site has.
        assert_eq!((of(0), of(1), of(29).len(), of(29)[0], of(29)[1]), (vec!["c0"], vec!["c3"], PER_SITE, "c3", "c21"));
        assert_eq!(jar.len(), COOKIES);
        // A sign-in keeps all that it sets, even when every other site has less.
        let mut jar: Vec<Cookie> = (100..925).flat_map(|s| (0..4).map(move |i| (s, i))).map(|(s, i)| c(s, i, 7)).collect();
        for i in 0..20 {
            jar.push(c(1, i, 7));
            thin_out(&mut jar);
        }
        assert_eq!((jar.len(), jar.iter().filter(|c| c.domain == "a.s1.com").count()), (COOKIES, 20));
    }

    #[test]
    fn cookies_scope_and_expiry() {
        use Reach::{Link, Other, Own};
        let set = |l: &str| store_cookie("https://a.cookie-test.com/x/y", l, false, Own);
        set("s=1; Domain=.cookie-test.com; Path=/; Secure; HttpOnly");
        set("h=2");
        set("evil=1; Domain=other.com");
        set("old=1; Path=/; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
        let at = |u: &str, script: bool| cookies_for(u, script, Own);
        assert_eq!(at("https://a.cookie-test.com/x/z", false), "s=1; h=2");
        assert_eq!(at("https://b.cookie-test.com/", false), "s=1");
        assert_eq!(at("https://a.cookie-test.com/x/z", true), "h=2");
        assert_eq!(at("http://a.cookie-test.com/", false), "");
        // Nobody fills the jar: one cookie, one attribute and one site have their limits.
        let many = |l: &str| store_cookie("https://x.many-test.com/", l, false, Own);
        many("first=1; Path=/");
        many(&format!("long={}; Path=/", "x".repeat(COOKIE)));
        many(&format!("p=1; Path=/{}", "x".repeat(ATTRIBUTE)));
        assert_eq!(cookies_for("https://x.many-test.com/", false, Own), "first=1; p=1");
        (0..300).for_each(|i| store_cookie(&format!("https://h{}.many-test.com/", i % 7), &format!("c{i}=1; Domain=many-test.com; Path=/"), false, Own));
        let left = cookies_for("https://x.many-test.com/", false, Own);
        assert!(left.split("; ").count() == PER_SITE && left.starts_with("c120=1;") && left.ends_with("c299=1"), "{left}");
        assert_eq!(at("https://b.cookie-test.com/", false), "s=1");
        // Pages of other sites only get what is meant for them.
        for l in ["a=1", "b=2; SameSite=Strict", "c=3; SameSite=None; Secure", "d=4; SameSite=None"] {
            store_cookie("https://same.site-test.com.tr/", l, false, Own);
        }
        store_cookie("https://same.site-test.com.tr/", "e=5", false, Other);
        store_cookie("https://same.site-test.com.tr/", "f=6; Domain=com.tr", false, Own);
        let to = |r| cookies_for("https://same.site-test.com.tr/", false, r);
        assert_eq!((to(Own), to(Link), to(Other)), ("a=1; b=2; c=3; d=4".into(), "a=1; c=3; d=4".into(), "c=3".into()));
        let r = |from: &str, to: &str| reach(Some(from), to, false);
        assert_eq!(r("https://www.a.com.tr", "https://api.a.com.tr/x"), Own);
        assert_eq!(r("https://a.com.tr", "https://b.com.tr/"), Other);
        assert_eq!(r("https://a.github.io", "https://b.github.io/"), Other);
        assert_eq!(r("http://a.com", "https://a.com/"), Other);
        assert_eq!(r("null", "https://a.com/"), Other);
        assert_eq!(reach(Some("https://b.com"), "https://a.com/", true), Link);
        assert_eq!(["a.b.web.de", "10.0.0.1", "localhost", "x.y.co.uk"].map(site_of), ["web.de", "10.0.0.1", "localhost", "y.co.uk"]);
    }

    #[test]
    fn addresses_cannot_add_markup_to_our_pages() {
        // The page around a picture belongs to the site that sent the picture.
        for path in ["/a.png'onload='top.x=1", "/a.png?a=1&copy=2&lt;b", "/a&#39;onload=&#39;x"] {
            let (port, _own) = server("127.0.0.1", vec!["200 OK\r\nContent-Type: image/png".into()]);
            let url = format!("http://127.0.0.1:{port}{path}");
            let r = load_document(&Request::get(&url, "*/*"));
            let dom = crate::html::parse_html(&r.text());
            let img = dom.descendants(crate::dom::DOCUMENT).into_iter().find(|&n| dom.tag(n) == "img").unwrap();
            let names: Vec<_> = dom.el(img).unwrap().attrs.iter().map(|a| a.0.to_string()).collect();
            assert_eq!((names, dom.attr(img, "src")), (vec!["src".to_string(), "style".into()], Some(r.url.as_str())), "{path}");
        }
        let r = notice("data:text/html,<img src=x>", "<b>t", "'<script>x</script>&amp;");
        let dom = crate::html::parse_html(&r.text());
        let tags: Vec<_> = dom.descendants(crate::dom::DOCUMENT).into_iter().map(|n| dom.tag(n).to_string()).collect();
        assert!(!tags.iter().any(|t| ["img", "script", "b"].contains(&t.as_str())), "{tags:?}");
        assert!(r.text().contains("&amp;amp;"));
    }

    #[test]
    fn what_is_typed_is_an_address_or_a_search() {
        for here in ["localhost", "localhost:3000", "127.0.0.1:81/", "127.1.2.3", "app.localhost:5173", "[::1]:8080"] {
            assert_eq!(normalize_input(here), format!("http://{}/", here.trim_end_matches('/')));
        }
        assert_eq!(["LocalHost/X", "localhost:3000/a b?ş"].map(normalize_input), ["http://localhost/X", "http://localhost:3000/a%20b?%C5%9F"]);
        for words in ["localhost nedir", "localhost: bağlanamıyor", "localhost:3000 açılmıyor", "localhosts", "127.0.0.1 nedir", "rust"] {
            assert_eq!(normalize_input(words), format!("https://www.google.com/search?q={}", percent_encode(words)));
        }
        assert_eq!(["localhost.com", "example.com/a", "HTTPS://Example.com/A"].map(normalize_input), ["https://localhost.com", "https://example.com/a", "https://example.com/A"]);
        // The page of settings changes where words go; what cannot be used changes nothing.
        let set = |q: &str| load_document(&Request { body: Some(format!("key={}&part=search&{q}", crate::settings::key()).into_bytes()), ..Request::get("oxide://settings", "*/*") });
        assert!(load_document(&Request::get("oxide://settings", "*/*")).text().contains("value=google checked"));
        let r = set("search=bing");
        assert!(r.url == "oxide://settings#search" && r.text().contains("value=bing checked"));
        assert_eq!(normalize_input(" ağaç & su "), "https://www.bing.com/search?q=a%C4%9Fa%C3%A7+%26+su");
        for own in ["", "ornek.com?q=%s", "https://ornek.com", "javascript:%s", "https://%s/", "file:///c:/%s"] {
            let r = set(&format!("search=own&own={}", percent_encode(own)));
            assert!(r.text().contains("class=bad") && normalize_input("a").contains("bing"), "{own}");
        }
        assert!(set("search=own&own=%22%3E%3Cscript%3E").text().contains("value=\"&quot;&gt;&lt;script&gt;\""));
        assert!(set("search=own&own=https%3A%2F%2Fornek.com%2Fara%3Fq%3D%25s%26d%3Dtr").text().contains("value=own checked"));
        assert_eq!(normalize_input("bir iki"), "https://ornek.com/ara?q=bir+iki&d=tr");
        assert!(load_document(&Request::get("oxide://home", "*/*")).text().contains("Web'de ara (kendi adresin)"));
        set("search=google");
        assert_eq!(search_url("x"), "https://www.google.com/search?q=x");
    }

    #[test]
    fn files_of_the_disk() {
        let png = b"\x89PNG\r\n\x1a\n\0\0";
        let all: [(&str, &[u8], &str); 23] = [
            ("a.png", png, "image/png"), ("photo", png, "image/png"), ("a.jpg", b"\xff\xd8\xff\xe0\0", "image/jpeg"), ("a.webp", b"RIFF\x10\0\0\0WEBPVP8 ", "image/webp"),
            ("a.bmp", b"BM\x46\0\0\0", "image/bmp"), ("a.txt", b"BMW ve Mercedes", "text/plain"), ("a.txt", b"<html>", "text/plain"), ("a.rs", b"fn main() {}", "text/plain"),
            ("a.htm", b"merhaba", "text/html"), ("a", b" \n<!DOCTYPE HTML><p>x", "text/html"), ("a.php", b"<html>", "text/html"), ("a.svg", b"<svg/>", "image/svg+xml"),
            ("a.log", b"one\n\0two", "text/plain"), ("a.txt", b"%PDF- is", "text/plain"), ("a.txt", b"GIF89a is", "text/plain"), ("a.txt", png, "image/png"), ("a.eml", b"<html>", "text/plain"), ("a.b/c", b"<html>", "text/html"),
            ("a.xml", b"<?xml version='1.0'?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\">", "text/html"), ("a.xml", b"<?xml version='1.0'?><rss>", "text/plain"), ("a", b"<?xml version='1.0'?><!DOCTYPE html>", "text/html"),
            ("a.txt", b"\xff\xfea\0b\0", "text/plain"), ("a.zip", b"PK\x03\x04\0\0", "application/octet-stream"),
        ];
        for (n, b, t) in all {
            assert_eq!(local_type(n, b), t, "{n}");
        }
        let dir = std::env::temp_dir().join(format!("oxide-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let load = |n: &str, b: &[u8]| {
            std::fs::write(dir.join(n), b).unwrap();
            load_document(&Request::get(Url::from_file_path(dir.join(n)).unwrap().as_str(), "*/*")).text()
        };
        assert!(load("ö.txt", "ığ <b>&".as_bytes()).contains(">ığ &lt;b&gt;&amp;</pre>"));
        assert!(load("eski.txt", b"\xfd\xf0 \xddl").contains(">ığ İl</pre>"));
        assert!(load("not.txt", b"\xff\xfe\x31\x01<\0").contains(">ı&lt;</pre>"));
        assert!(load("a.png", png).contains("<img src='file:///"));
        assert!(load("a.bin", b"a\0b").contains("gösteremiyor"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_of_downloads() {
        let name = |n: &str| {
            let h = vec![("content-disposition".into(), format!("attachment; filename=\"{n}\"; filename*=UTF-8''{}", percent_encode(n).replace('+', "%20")))];
            download_name(&Response { url: "https://a.test/x".into(), headers: h, ..Default::default() }).unwrap()
        };
        for (n, want) in [("a.pdf", "a.pdf"), ("..\\..\\x/ev il.exe ", "ev il.exe"), ("ab\u{202e}fdp.exe", "abfdp.exe"), ("x.LNK", "x.LNK.download"), ("a.{3050f4d8-98B5-11CF-BB82-00AA00BDCE0B}", "a.{3050f4d8-98B5-11CF-BB82-00AA00BDCE0B}.download"), ("version.dll", "version.dll"), ("nul.txt", "indirilen"), ("...", "indirilen"), (".gitignore", "gitignore")] {
            assert_eq!(name(n), want);
        }
        for (h, want) in [("filename=\"a;b=c.pdf\"; size=3", "a;b=c.pdf"), ("filename=\"\\\"iki\\\" söz.pdf\"", "iki söz.pdf"), ("filename=\"C:\\yol\\a.pdf\"", "a.pdf"), ("filename=a.pdf ; x", "a.pdf"), ("filename=\"yarim.pdf", "yarim.pdf"), ("filename", "x")] {
            assert_eq!(download_name(&Response { url: "https://a.test/x".into(), headers: vec![("content-disposition".into(), format!("attachment; {h}"))], ..Default::default() }).unwrap(), want);
        }
        let long = name(&format!("{}.pdf", "😀".repeat(200)));
        assert!(long.ends_with("😀.pdf") && long.encode_utf16().count() == 154, "{long}");
    }

    #[test]
    fn data_urls_and_charsets() {
        assert_eq!(decode_data_url("text/plain;base64,aGk=").unwrap().1, b"hi");
        assert_eq!(decode_data_url("image/svg+xml,%3Csvg%3E").unwrap().1, b"<svg>");
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(decode_text(b"\xddstanbul", "text/html; charset=ISO-8859-9"), "İstanbul");
    }
}

/// A page of the browser's own in place of `url`.
pub fn notice(url: &str, title: &str, text: &str) -> Response {
    let body = error_html(title, url, text).into_bytes();
    Response { url: url.into(), status: 200, headers: vec![("content-type".into(), "text/html; charset=utf-8".into())], body, notice: true, ..Default::default() }
}

/// File name for a response that is to be saved rather than shown.
pub fn download_name(r: &Response) -> Option<String> {
    let disp = r.header("content-disposition").unwrap_or("");
    let ct = r.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let shown = ct.is_empty() || ct.starts_with("text/") || ct.starts_with("image/") || ["html", "xml", "json", "javascript"].iter().any(|t| ct.contains(t));
    let attached = disp.trim_start().to_ascii_lowercase().starts_with("attachment");
    // Files that a page made carry such a header only if it wants them saved.
    let made = attached && (r.url.starts_with("blob:") || r.url.starts_with("data:"));
    (r.url.starts_with("http") && (attached || !shown) || made).then(|| file_name(r, ""))
}
/// What follows the first word of a header: `; name=value; name="value; \"with\" marks"`.
fn params(s: &str) -> Vec<(String, String)> {
    let (mut out, mut quoted, mut free) = (vec![String::new()], false, false);
    for c in s.chars() {
        let last = out.last_mut().unwrap();
        match c {
            '\\' if quoted && !free => {
                free = true;
                continue;
            }
            '"' if !free => quoted = !quoted,
            ';' if !quoted => out.push(String::new()),
            // Many servers send whole paths and do not know that a backslash takes the next sign as it is.
            c => {
                if free && !matches!(c, '"' | '\\') {
                    last.push('\\');
                }
                last.push(c);
            }
        }
        free = false;
    }
    out.iter().skip(1).filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect()
}
/// The name for a file: the server says it, or else the page (`hint`), or it follows from the address.
pub fn file_name(r: &Response, hint: &str) -> String {
    let disp = r.header("content-disposition").unwrap_or("");
    let ct = r.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let params = params(disp);
    let param = |k: &str| params.iter().find(|p| p.0 == k).map(|p| p.1.clone());
    let name = match param("filename*") {
        Some(v) => String::from_utf8_lossy(&percent_decode(v.rsplit('\'').next().unwrap_or(""))).into_owned(),
        None => param("filename").or_else(|| Some(hint.to_string()).filter(|h| !h.trim().is_empty())).unwrap_or_else(|| {
            if !r.url.starts_with("http") {
                return String::new();
            }
            let path = Url::parse(&r.url).map(|u| u.path().to_string()).unwrap_or_default();
            String::from_utf8_lossy(&percent_decode(path.rsplit('/').next().unwrap_or(""))).into_owned()
        }),
    };
    // Only the last component, without characters that Windows treats specially or that
    // reorder the text around them.
    let hidden = |c: char| c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name: String = name.rsplit(['/', '\\']).next().unwrap_or("").chars().filter(|&c| !hidden(c) && !"<>:\"|?*".contains(c)).collect();
    let name = name.trim_matches(['.', ' ']);
    // Long names lose their middle, not the ending that says what the file is.
    let (base, ext) = name.rsplit_once('.').filter(|p| p.1.len() <= 20).map_or((name, String::new()), |p| (p.0, format!(".{}", p.1)));
    let mut units = 0;
    let base: String = base.chars().take_while(|c| { units += c.len_utf16(); units <= 150 }).collect();
    let name = format!("{}{ext}", base.trim_end_matches(['.', ' ']));
    // Explorer acts on these as soon as it shows their folder. Class ids are types as well.
    let live = |e: &str| e.starts_with('{') || ["lnk", "scf", "url", "local", "library-ms", "search-ms", "searchconnector-ms"].iter().any(|l| e.eq_ignore_ascii_case(l));
    let name = if name.rsplit_once('.').is_some_and(|p| live(p.1)) { name + ".download" } else { name };
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    let name = if name.is_empty() || device { "indirilen".into() } else { name };
    // A name without an ending gets the one that belongs to the type.
    let known = [("text/html", "html"), ("text/plain", "txt"), ("text/css", "css"), ("text/csv", "csv"), ("application/json", "json"), ("application/pdf", "pdf"), ("application/zip", "zip"), ("image/png", "png"), ("image/jpeg", "jpg"), ("image/gif", "gif"), ("image/webp", "webp"), ("image/svg+xml", "svg")];
    match known.iter().find(|k| k.0 == ct) {
        Some(k) if !name.contains('.') => format!("{name}.{}", k.1),
        _ => name,
    }
}

/// Text for use in markup, also inside attributes with either kind of quote.
pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn error_html(title: &str, url: &str, err: &str) -> String {
    let [title, url, err] = [title, url, err].map(escape_html);
    format!(
        r#"<!DOCTYPE html>
<html>
<head><title>{title}</title>
<style>{}
  body {{ font-family: "Segoe UI", sans-serif; background-color: var(--bg); color: var(--text); margin: 0; padding: 48px 24px; }}
  .box {{ max-width: 640px; margin: 0 auto; background-color: var(--card); border: 1px solid var(--line); border-radius: 12px; padding: 28px; }}
  h1 {{ color: var(--accent); font-size: 26px; margin: 0 0 12px 0; }}
  .url {{ color: var(--soft); font-size: 13px; margin-bottom: 16px; }}
  .err {{ background-color: var(--row); color: var(--bad); padding: 12px; border-radius: 8px; font-family: monospace; font-size: 13px; }}
  a {{ color: var(--link); }}
</style>
</head>
<body>
  <div class="box">
    <h1>{title}</h1>
    <p class="url">{url}</p>
    <p class="err">{err}</p>
    <p style="margin-top: 18px;"><a href="oxide://home">← Oxide Ana Sayfaya Dön</a></p>
  </div>
</body>
</html>"#,
        crate::theme::PAGE_COLORS
    )
}

fn home_page() -> String {
    let note = if context().private { PRIVATE_NOTE } else { HOME_NOTE };
    colored(HOME_PAGE_HTML).replace("{engine}", &escape_html(&engine().0)).replace("{note}", note)
}
/// A page of the browser in the colours that hold now.
fn colored(page: &str) -> String {
    page.replacen("<style>", &format!("<style>{}", crate::theme::PAGE_COLORS), 1)
}

const HOME_NOTE: &str = "<strong>İpucu:</strong> Adres çubuğuna herhangi bir URL veya arama kelimesi yazıp <strong>Enter</strong>'a basabilirsin. <strong>Ctrl+T</strong> yeni sekme, <strong>Ctrl+W</strong> sekmeyi kapat, <strong>Ctrl+L</strong> adres çubuğu, <strong>Alt+Sol/Sağ</strong> geri/ileri, fare tekerleği ile kaydırma.";
const PRIVATE_NOTE: &str = "<strong>Gizli pencere:</strong> Açtığın sayfalar geçmişe yazılmaz. Çerezler ve sitelerin sakladıkları, son gizli pencere kapanınca silinir. İndirdiğin dosyalar bilgisayarında kalır. Siteler ve internet sağlayıcın seni yine de görebilir.";

const HOME_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="tr">
<head>
<title>Oxide Engine — Ana Sayfa</title>
<style>
  body { font-family: "Segoe UI", sans-serif; background-color: var(--bg); color: var(--text); margin: 0; padding: 36px 24px; }
  .wrap { max-width: 820px; margin: 0 auto; }
  .hero { background-color: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 28px 32px; margin-bottom: 22px; }
  .brand { font-size: 38px; font-weight: bold; color: var(--accent); margin: 0 0 6px 0; }
  .sub { color: var(--soft); font-size: 15px; margin: 0 0 16px 0; }
  .badge-row { display: flex; gap: 10px; margin-top: 12px; }
  .badge { background-color: var(--row); border: 1px solid var(--line); border-radius: 8px; padding: 8px 12px; color: var(--text); font-size: 13px; }
  .section-title { font-size: 18px; font-weight: bold; color: var(--text); margin: 20px 0 10px 0; }
  .cards { display: flex; gap: 12px; margin-bottom: 14px; }
  .card { background-color: var(--card); border: 1px solid var(--line); border-radius: 10px; padding: 14px 16px; }
  .card a { color: var(--link); font-weight: bold; font-size: 15px; text-decoration: none; }
  .card p { color: var(--soft); font-size: 13px; margin: 6px 0 0 0; }
  .note { background-color: var(--card); border-left: 4px solid var(--accent); padding: 12px 16px; color: var(--text); font-size: 14px; margin-top: 18px; }
</style>
</head>
<body>
  <div class="wrap">
    <div class="hero">
      <div class="brand">Oxide Engine</div>
      <p class="sub">%100 sıfırdan saf Rust ile yazılmış tarayıcı motoru — Chromium yok, WebView2 yok, Servo yok.</p>
      <form action="oxide://search" method="get" style="display: flex; gap: 10px; margin: 16px 0 12px 0;">
        <input type="text" name="q" placeholder="Web'de ara ({engine})..." style="width: 540px; background-color: var(--bg); color: var(--text); border: 1px solid var(--line); border-radius: 8px; font-size: 15px;" />
        <button type="submit" style="background-color: var(--accent); color: #ffffff; border: 0; border-radius: 8px; font-size: 14px; width: 100px;">Ara</button>
      </form>
      <div class="badge-row">
        <div class="badge">Kendi HTML5 Parser</div>
        <div class="badge">Kendi CSS Kaskad</div>
        <div class="badge">Kendi OxideJS Motoru</div>
        <div class="badge">Kendi yazı tipi motoru</div>
      </div>
    </div>

    <div class="section-title">Hemen Test Et (Gerçek Siteler)</div>
    <div class="cards">
      <div class="card">
        <a href="https://example.com">example.com</a>
        <p>Klasik HTML + CSS test sayfası</p>
      </div>
      <div class="card">
        <a href="https://info.cern.ch">info.cern.ch</a>
        <p>Dünyanın ilk web sitesi (CERN)</p>
      </div>
      <div class="card">
        <a href="oxide://settings">Ayarlar</a>
        <p>Arama motorunu seç</p>
      </div>
    </div>
    <div class="cards">
      <div class="card">
        <a href="https://news.ycombinator.com">Hacker News</a>
        <p>Teknoloji gündemi ve tartışmalar</p>
      </div>
      <div class="card">
        <a href="https://tr.wikipedia.org/wiki/Rust_(programlama_dili)">Wikipedia (Rust)</a>
        <p>Türkçe karakter &amp; uzun makale testi</p>
      </div>
      <div class="card">
        <a href="oxide://js-demo">oxide://js-demo (Canlı JS!)</a>
        <p>Sıfırdan yazdığımız OxideJS + canlı DOM testi</p>
      </div>
    </div>

    <div class="note">{note}</div>
  </div>
</body>
</html>"#;

const ABOUT_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="tr">
<head>
<title>Oxide Engine — Hakkında</title>
<style>
  body { font-family: "Segoe UI", sans-serif; background-color: var(--bg); color: var(--text); margin: 0; padding: 36px 24px; }
  .wrap { max-width: 760px; margin: 0 auto; background-color: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 28px 32px; }
  h1 { color: var(--accent); margin: 0 0 10px 0; }
  h2 { color: var(--text); font-size: 18px; margin: 20px 0 8px 0; }
  p, li { color: var(--text); font-size: 14px; }
  a { color: var(--link); }
</style>
</head>
<body>
  <div class="wrap">
    <h1>Oxide Engine v0.1</h1>
    <p>Bu sayfa bile doğrudan bizim yazdığımız HTML ayrıştırıcı, CSS kaskad motoru, yerleşim motoru ve 2D çizici tarafından ekrana çiziliyor.</p>
    <h2>Mimari Katmanlar</h2>
    <ul>
      <li><strong>net.rs:</strong> HTTP/HTTPS istemcisi (native Windows TLS), aşamalı CSS ve görsel yükleme</li>
      <li><strong>html.rs &amp; dom.rs:</strong> Hata toleranslı HTML ayrıştırıcı ve DOM ağacı</li>
      <li><strong>css.rs &amp; style.rs:</strong> Seçici eşleme, özgüllük, kaskad ve miras</li>
      <li><strong>layout.rs:</strong> Box Model, metin sarma, Flexbox, etkileşimli formlar ve link hit-testing</li>
      <li><strong>paint.rs:</strong> HiDPI piksel çizicisi (yazı tipleri de kendi TrueType okuyucusuyla)</li>
    </ul>
    <p style="margin-top: 18px;"><a href="oxide://home">← Ana Sayfaya Dön</a></p>
  </div>
</body>
</html>"#;

const JS_DEMO_HTML: &str = r##"<!DOCTYPE html>
<html lang="tr">
<head>
<title>OxideJS — Canlı JavaScript + DOM Testi</title>
<style>
  body { font-family: "Segoe UI", sans-serif; background-color: var(--bg); color: var(--text); margin: 0; padding: 36px 24px; }
  .wrap { max-width: 760px; margin: 0 auto; background-color: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 28px 32px; }
  h1 { color: var(--accent); margin: 0 0 8px 0; }
  .sub { color: var(--soft); font-size: 14px; margin-bottom: 20px; }
  .panel { background-color: var(--bg); border: 1px solid var(--line); border-radius: 10px; padding: 18px; margin-bottom: 16px; }
  .big { font-size: 28px; font-weight: bold; color: #38bdf8; margin: 6px 0 14px 0; }
  .warn { background-color: #7f1d1d; color: #fecaca; padding: 12px; border-radius: 8px; margin-bottom: 16px; }
  .ok { background-color: #14532d; color: #bbf7d0; padding: 10px 14px; border-radius: 8px; margin-bottom: 16px; font-size: 14px; }
  a { color: var(--link); }
</style>
</head>
<body>
  <div class="wrap">
    <h1>OxideJS Canlı DOM Demo</h1>
    <p class="sub">Bu sayfadaki tüm etkileşimler %100 sıfırdan yazdığımız kendi JavaScript motorumuz (OxideJS) tarafından çalıştırılıyor.</p>

    <div id="no-js" class="warn">JavaScript çalışmadı!</div>
    <div id="js-status" class="ok">Başlatılıyor...</div>

    <div class="panel">
      <div id="counter" class="big">Sayaç: 0</div>
      <button type="button" id="btn-inc" style="background-color: var(--accent); color: #ffffff; border: 0; width: 120px;">+1 Artır</button>
      <button type="button" id="btn-dec" style="background-color: #334155; color: #ffffff; border: 0; width: 120px;">-1 Azalt</button>
      <button type="button" id="btn-reset" style="background-color: #475569; color: #ffffff; border: 0; width: 110px;">Sıfırla</button>
    </div>

    <div class="panel">
      <div style="font-weight: bold; margin-bottom: 10px;">Dinamik DOM Öğesi Ekleme (createElement + appendChild)</div>
      <button type="button" id="btn-add" style="background-color: #22c55e; color: #ffffff; border: 0; width: 170px;">+ Yeni Öğe Ekle</button>
      <ul id="items"></ul>
    </div>

    <p><a href="oxide://home">← Ana Sayfaya Dön</a> &nbsp;·&nbsp; <a href="oxide://about">oxide://about</a></p>
  </div>

  <script>
    // 1. Hide fallback warning on load (just like real websites!)
    let warn = document.getElementById("no-js");
    warn.style.display = "none";
    document.getElementById("js-status").textContent = "✓ OxideJS aktif — DOM canlı olarak güncellendi! (F12 ile Konsolu aç)";
    console.log("OxideJS başlatıldı:", Date.now());

    // 2. Interactive counter persisted in localStorage!
    let saved = localStorage.getItem("demo_count");
    let count = saved ? parseInt(saved) : 0;
    if (isNaN(count)) { count = 0; }
    let counterEl = document.getElementById("counter");
    function updateCounter() {
      counterEl.textContent = "Sayaç: " + count;
      localStorage.setItem("demo_count", String(count));
      if (count > 0) {
        counterEl.style.color = "#22c55e";
      } else if (count < 0) {
        counterEl.style.color = "#f87171";
      } else {
        counterEl.style.color = "#38bdf8";
      }
    }
    updateCounter();

    // 3. setTimeout async timer test
    setTimeout(() => {
      console.log("setTimeout(800ms) tetiklendi!");
      document.getElementById("js-status").textContent = "✓ OxideJS + localStorage + setTimeout aktif! (F12 ile Konsolu aç)";
    }, 800);

    document.getElementById("btn-inc").addEventListener("click", () => {
      count++;
      updateCounter();
    });
    document.getElementById("btn-dec").addEventListener("click", () => {
      count--;
      updateCounter();
    });
    document.getElementById("btn-reset").addEventListener("click", () => {
      count = 0;
      updateCounter();
    });

    // 3. Dynamic createElement + appendChild
    let itemNum = 0;
    document.getElementById("btn-add").addEventListener("click", () => {
      itemNum++;
      let li = document.createElement("li");
      li.textContent = "OxideJS tarafından oluşturulan öğe #" + itemNum;
      document.getElementById("items").appendChild(li);
    });
  </script>
</body>
</html>"##;
