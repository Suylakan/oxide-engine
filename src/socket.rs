//! Connections that stay open: WebSocket (RFC 6455) and event streams. Each one
//! has a thread that waits for the server; the page only ever queues bytes.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use url::Url;

use crate::net;
use crate::web::sys::{random, sha1};

/// What a connection tells the page.
#[derive(Debug, Clone, PartialEq)]
pub enum Live {
    /// Connected; for a socket with the protocol the server chose.
    Open(String),
    Text(String),
    Binary(Vec<u8>),
    Event { name: String, data: String, id: String },
    /// An event stream broke off and is being set up again.
    Lost,
    Close { code: u16, reason: String },
    /// From a worker: a message, an uncaught error, something for the console.
    Post(crate::web::Post),
    Fault(String),
    Log(String, String),
    /// Over, with the reason for the console.
    Failed(String),
}
impl Live {
    /// Bytes that come with it, as far as they matter.
    pub fn weight(&self) -> usize {
        match self {
            Live::Text(s) => s.capacity(),
            Live::Binary(b) => b.capacity(),
            Live::Event { name, data, id } => name.capacity() + data.capacity() + id.capacity(),
            Live::Post(p) => p.weight(),
            _ => 0,
        }
    }
}

const MAX_MESSAGE: usize = 64 << 20;

enum Wire {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}
impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(s) => s.read(b),
            Wire::Tls(s) => s.read(b),
        }
    }
}
impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(s) => s.write(b),
            Wire::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Wire::Plain(s) => s.flush(),
            Wire::Tls(s) => s.flush(),
        }
    }
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<Vec<u8>>,
    /// Bytes of all of them.
    size: usize,
    /// Bytes of the first frame that are already gone.
    sent: usize,
    closing: Option<Instant>,
}
impl Drop for Queue {
    fn drop(&mut self) {
        // What was never sent is freed here, on whichever side was the last.
        crate::limits::adopt(self.size);
    }
}

#[derive(Default)]
struct Link {
    wire: Mutex<Option<Wire>>,
    tcp: Mutex<Option<TcpStream>>,
    out: Mutex<Queue>,
    gone: AtomicBool,
}
impl Link {
    fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }
    fn flush(&self, w: &mut Wire) -> io::Result<()> {
        loop {
            let mut q = self.out.lock().unwrap();
            let sent = q.sent;
            let Some(f) = q.frames.front() else { return Ok(()) };
            let len = f.len();
            // After "would block" the same bytes have to be offered again, so frames are never merged.
            match w.write(&f[sent..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) if sent + n < len => q.sent += n,
                Ok(_) => {
                    q.frames.pop_front();
                    (q.sent, q.size) = (0, q.size - len);
                    crate::limits::adopt(len);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    fn queue(&self, frame: Vec<u8>) {
        let mut q = self.out.lock().unwrap();
        crate::limits::give(frame.len());
        q.size += frame.len();
        q.frames.push_back(frame);
        drop(q);
        // When the thread has the wire, it looks at the queue itself afterwards.
        if let Ok(mut w) = self.wire.try_lock() {
            if let Some(w) = w.as_mut() {
                let _ = self.flush(w);
            }
        }
    }
    /// Appends everything that has arrived to `buf`, waiting up to a second. False at the end.
    fn read(&self, tcp: &TcpStream, buf: &mut Vec<u8>, more: &mut bool) -> bool {
        if !*more {
            // On its own line, so that the queue is not locked while waiting.
            let write = !self.out.lock().unwrap().frames.is_empty();
            wait(tcp, write);
        }
        let mut w = self.wire.lock().unwrap();
        let Some(w) = w.as_mut() else { return false };
        if self.flush(w).is_err() {
            return false;
        }
        let mut tmp = [0u8; 16384];
        for _ in 0..64 {
            match w.read(&mut tmp) {
                Ok(0) => return false,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    *more = false;
                    return matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
                }
            }
        }
        *more = true;
        true
    }
}

/// The page's end; dropping it ends the connection.
pub struct Handle(Arc<Link>);
impl Handle {
    pub fn send(&self, text: bool, data: &[u8]) {
        // Whoever cannot buffer more has to give up the connection.
        if !crate::limits::may_wait(self.buffered(), data.len()) {
            return self.close(1009, "");
        }
        self.0.queue(frame(if text { 1 } else { 2 }, data));
    }
    pub fn close(&self, code: u16, reason: &str) {
        self.0.out.lock().unwrap().closing.get_or_insert_with(Instant::now);
        self.0.queue(frame(8, &close_body(code, reason)));
    }
    pub fn buffered(&self) -> usize {
        let q = self.0.out.lock().unwrap();
        q.size - q.sent
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        self.0.gone.store(true, Ordering::Relaxed);
        if let Some(t) = &*self.0.tcp.lock().unwrap() {
            let _ = t.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn close_body(code: u16, reason: &str) -> Vec<u8> {
    if code == 0 { vec![] } else { [&code.to_be_bytes()[..], reason.as_bytes()].concat() }
}

/// Waits until `s` can be read (or written, when asked for), at most a second.
#[cfg(windows)]
fn wait(s: &TcpStream, write: bool) {
    use std::os::windows::io::AsRawSocket;
    #[repr(C)]
    struct Poll {
        fd: usize,
        events: i16,
        got: i16,
    }
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAPoll(p: *mut Poll, n: u32, ms: i32) -> i32;
    }
    let mut p = Poll { fd: s.as_raw_socket() as usize, events: if write { 0x110 } else { 0x100 }, got: 0 };
    if unsafe { WSAPoll(&mut p, 1, 1000) } < 0 {
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[cfg(not(windows))]
fn wait(_: &TcpStream, _: bool) {
    std::thread::sleep(Duration::from_millis(10));
}

/// A frame from the client, which has to be masked.
fn frame(op: u8, data: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(data.len() + 14);
    f.push(0x80 | op);
    match data.len() {
        n @ 0..126 => f.push(0x80 | n as u8),
        n @ 126..65536 => {
            f.push(0x80 | 126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(0x80 | 127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    let mut mask = [0u8; 4];
    random(&mut mask);
    f.extend(mask);
    f.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    f
}

struct Frame<'a> {
    last: bool,
    op: u8,
    data: &'a [u8],
    size: usize,
}

/// The frame at the start of `b`, if all of it is there.
fn parse_frame(b: &[u8]) -> Result<Option<Frame<'_>>, &'static str> {
    let [h0, h1, ..] = *b else { return Ok(None) };
    if h0 & 0x70 != 0 {
        return Err("reserved bits are set");
    }
    if h1 & 0x80 != 0 {
        return Err("a server must not mask frames");
    }
    let (at, len) = match h1 & 127 {
        126 if b.len() >= 4 => (4, u16::from_be_bytes([b[2], b[3]]) as u64),
        127 if b.len() >= 10 => (10, u64::from_be_bytes(b[2..10].try_into().unwrap())),
        126 | 127 => return Ok(None),
        n => (2, n as u64),
    };
    if len > MAX_MESSAGE as u64 {
        return Err("message too big");
    }
    let (op, last) = (h0 & 15, h0 & 0x80 != 0);
    if op >= 8 && (!last || len > 125) {
        return Err("invalid control frame");
    }
    let size = at + len as usize;
    Ok((b.len() >= size).then(|| Frame { last, op, data: &b[at..size], size }))
}

struct Head {
    status: u16,
    headers: Vec<(String, String)>,
}
impl Head {
    fn get(&self, k: &str) -> &str {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(k)).map_or("", |h| h.1.as_str())
    }
}

/// Connects and exchanges the HTTP heads. `buf` receives what follows the server's.
fn request(link: &Link, url: &Url, lines: &[(&str, String)], buf: &mut Vec<u8>) -> Result<(Head, TcpStream), String> {
    let text = |e: io::Error| e.to_string();
    let mut tcp = Err("the host has no address".to_string());
    for a in url.socket_addrs(|| None).map_err(text)? {
        tcp = TcpStream::connect_timeout(&a, Duration::from_secs(10)).map_err(text);
        if tcp.is_ok() {
            break;
        }
    }
    let tcp = tcp?;
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(Duration::from_secs(15))).map_err(text)?;
    let own = tcp.try_clone().map_err(text)?;
    *link.tcp.lock().unwrap() = Some(tcp.try_clone().map_err(text)?);
    let host = url.host_str().unwrap_or("");
    let mut w = if matches!(url.scheme(), "wss" | "https") {
        static TLS: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
        let c = TLS.get_or_init(|| native_tls::TlsConnector::new().ok()).as_ref().ok_or("TLS is not available")?;
        Wire::Tls(Box::new(c.connect(host.trim_matches(['[', ']']), tcp).map_err(|e| e.to_string())?))
    } else {
        Wire::Plain(tcp)
    };

    let http = if url.scheme().starts_with("ws") { url.as_str().replacen("ws", "http", 1) } else { url.to_string() };
    let from = lines.iter().find(|l| l.0 == "Origin").map(|l| l.1.as_str());
    let reach = net::reach(from, &http, false);
    let guest = (reach == net::Reach::Other || net::context().guest) && net::blocks_guests();
    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
    let query = url.query().map_or(String::new(), |q| format!("?{q}"));
    let mut head = format!("GET {}{query} HTTP/1.1\r\nHost: {host}{port}\r\nUser-Agent: {}\r\nAccept-Language: {}\r\nCache-Control: no-cache\r\n", url.path(), net::USER_AGENT, net::LANGS);
    for (k, v) in lines.iter().filter(|l| !l.1.is_empty()) {
        // Nothing from a page may start a line of its own.
        head += &format!("{k}: {}\r\n", v.replace(['\r', '\n'], ""));
    }
    if !guest && !lines.iter().any(|l| l.0 == "Cookie") {
        let c = net::cookies_for(&http, false, reach);
        if !c.is_empty() {
            head += &format!("Cookie: {c}\r\n");
        }
    }
    head += "\r\n";
    w.write_all(head.as_bytes()).and_then(|_| w.flush()).map_err(text)?;

    buf.clear();
    let mut tmp = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 65536 || link.gone() {
            return Err("invalid response".into());
        }
        match w.read(&mut tmp).map_err(text)? {
            0 => return Err("the server closed the connection".into()),
            n => buf.extend_from_slice(&tmp[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    buf.drain(..end + 4);
    let mut l = head.split("\r\n");
    let status = l.next().and_then(|s| s.strip_prefix("HTTP/1.")?.get(2..5)?.parse().ok()).ok_or("invalid response")?;
    let headers: Vec<(String, String)> = l.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect();
    for h in headers.iter().filter(|h| !guest && h.0.eq_ignore_ascii_case("set-cookie")) {
        net::store_cookie(&http, &h.1, false, reach);
    }
    match &w {
        Wire::Plain(s) => s.set_nonblocking(true),
        Wire::Tls(s) => s.get_ref().set_nonblocking(true),
    }
    .map_err(text)?;
    *link.wire.lock().unwrap() = Some(w);
    Ok((Head { status, headers }, own))
}

fn start(run: impl FnOnce(&Link) + Send + 'static) -> Handle {
    let link = Arc::new(Link::default());
    let (l, who) = (link.clone(), net::context());
    let _ = std::thread::Builder::new().name("live".into()).stack_size(1 << 20).spawn(move || {
        net::enter(who);
        run(&l);
        *l.wire.lock().unwrap() = None;
        *l.tcp.lock().unwrap() = None;
    });
    Handle(link)
}

// ───────────────────────── WebSocket ─────────────────────────

pub fn open_socket(url: String, protocols: Vec<String>, origin: String, emit: impl Fn(Live) + Send + 'static) -> Handle {
    start(move |link| {
        let end = run_socket(link, &url, &protocols, &origin, &emit).unwrap_or_else(|e| Live::Failed(format!("WebSocket connection to '{url}' failed: {e}")));
        emit(end);
    })
}

fn run_socket(link: &Link, url: &str, protocols: &[String], origin: &str, emit: &dyn Fn(Live)) -> Result<Live, String> {
    let url = Url::parse(url).map_err(|e| e.to_string())?;
    let mut key = [0u8; 16];
    random(&mut key);
    let key = net::encode_base64(&key);
    let mut buf = vec![];
    let lines = [
        ("Upgrade", "websocket".to_string()),
        ("Connection", "Upgrade".into()),
        ("Origin", origin.into()),
        ("Sec-WebSocket-Version", "13".into()),
        ("Sec-WebSocket-Key", key.clone()),
        ("Sec-WebSocket-Protocol", protocols.join(", ")),
    ];
    let (head, tcp) = request(link, &url, &lines, &mut buf)?;
    if head.status != 101 {
        return Err(format!("unexpected response code {}", head.status));
    }
    let want = net::encode_base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    let chosen = head.get("sec-websocket-protocol").to_string();
    if !head.get("upgrade").eq_ignore_ascii_case("websocket") || head.get("sec-websocket-accept") != want {
        return Err("the server did not accept the handshake".into());
    }
    if !chosen.is_empty() && !protocols.contains(&chosen) || !head.get("sec-websocket-extensions").is_empty() {
        return Err("the server chose something that was not offered".into());
    }
    emit(Live::Open(chosen));

    let mut more = true;
    // Kind and content of a message whose last part is still to come.
    let mut part: Option<(u8, Vec<u8>)> = None;
    loop {
        let mut at = 0;
        while let Some(f) = parse_frame(&buf[at..])? {
            at += f.size;
            match f.op {
                8 => {
                    let code = if f.data.len() >= 2 { u16::from_be_bytes([f.data[0], f.data[1]]) } else { 1005 };
                    let reason = String::from_utf8_lossy(f.data.get(2..).unwrap_or(&[])).into_owned();
                    if link.out.lock().unwrap().closing.is_none() {
                        link.queue(frame(8, &close_body(if code == 1005 { 0 } else { code }, "")));
                    }
                    return Ok(Live::Close { code, reason });
                }
                9 => link.queue(frame(10, f.data)),
                10 => {}
                0..=2 => {
                    if (f.op == 0) != part.is_some() {
                        return Err("unexpected continuation of a message".into());
                    }
                    let p = part.get_or_insert_with(|| (f.op, vec![]));
                    if p.1.len() + f.data.len() > MAX_MESSAGE {
                        return Err("message too big".into());
                    }
                    p.1.extend_from_slice(f.data);
                    if f.last {
                        let (op, data) = part.take().unwrap();
                        emit(if op == 1 { Live::Text(String::from_utf8(data).map_err(|_| "text that is not UTF-8")?) } else { Live::Binary(data) });
                    }
                }
                _ => return Err("unknown kind of frame".into()),
            }
        }
        buf.drain(..at);
        let open = link.read(&tcp, &mut buf, &mut more);
        let late = link.out.lock().unwrap().closing.is_some_and(|t| t.elapsed() > Duration::from_secs(3));
        if link.gone() || late || !open && parse_frame(&buf)?.is_none() {
            return Ok(Live::Close { code: 1006, reason: String::new() });
        }
    }
}

// ───────────────────────── event streams ─────────────────────────

pub fn open_events(url: String, origin: String, credentials: bool, emit: impl Fn(Live) + Send + 'static) -> Handle {
    start(move |link| {
        let mut s = Events { retry: 3000, ..Default::default() };
        let mut fails = 0;
        while !link.gone() {
            match run_events(link, &url, &origin, credentials, &mut s, &emit) {
                Ok(true) => fails = 0,
                Ok(false) => fails += 1,
                Err(e) => return emit(Live::Failed(format!("EventSource '{url}': {e}"))),
            }
            if link.gone() {
                return;
            }
            emit(Live::Lost);
            let until = Instant::now() + Duration::from_millis(s.retry << fails.min(4));
            while Instant::now() < until && !link.gone() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    })
}

/// One connection of an event stream; true if it had been set up before it ended.
fn run_events(link: &Link, url: &str, origin: &str, credentials: bool, s: &mut Events, emit: &dyn Fn(Live)) -> Result<bool, String> {
    let mut url = Url::parse(url).map_err(|e| e.to_string())?;
    let mut buf = vec![];
    for _ in 0..8 {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("unsupported URL scheme".into());
        }
        let cross = net::origin_of(url.as_str()) != origin;
        let mut lines = vec![("Accept", "text/event-stream".to_string()), ("Last-Event-ID", s.id.clone())];
        if cross {
            lines.push(("Origin", origin.into()));
            if !credentials {
                lines.push(("Cookie", String::new()));
            }
        }
        let Ok((head, tcp)) = request(link, &url, &lines, &mut buf) else { return Ok(false) };
        if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
            url = url.join(head.get("location")).map_err(|e| e.to_string())?;
            continue;
        }
        let allow = head.get("access-control-allow-origin");
        if cross && !(allow == origin && (!credentials || head.get("access-control-allow-credentials") == "true") || allow == "*" && !credentials) {
            return Err("blocked by CORS policy".into());
        }
        if head.status != 200 || !head.get("content-type").to_ascii_lowercase().starts_with("text/event-stream") {
            return Err(format!("status {}, type '{}'", head.status, head.get("content-type")));
        }
        emit(Live::Open(String::new()));
        s.restart();
        let mut chunks = head.get("transfer-encoding").to_ascii_lowercase().contains("chunked").then(Chunks::default);
        let (mut more, mut open) = (true, true);
        loop {
            let done = match &mut chunks {
                Some(c) => c.take(&mut buf, &mut s.text),
                None => {
                    s.text.append(&mut buf);
                    false
                }
            };
            s.parse(emit);
            if done || !open || link.gone() {
                return Ok(true);
            }
            open = link.read(&tcp, &mut buf, &mut more);
        }
    }
    Err("too many redirects".into())
}

/// Takes the "chunked" transfer encoding apart.
#[derive(Default)]
struct Chunks {
    left: usize,
    /// A chunk has been read and its line end is still there.
    tail: bool,
}
impl Chunks {
    /// Moves content from `buf` to `out`; true after the last chunk.
    fn take(&mut self, buf: &mut Vec<u8>, out: &mut Vec<u8>) -> bool {
        let mut at = 0;
        let end = loop {
            let b = &buf[at..];
            if self.left > 0 {
                let n = self.left.min(b.len());
                out.extend_from_slice(&b[..n]);
                self.left -= n;
                at += n;
                self.tail = self.left == 0;
                if self.left > 0 {
                    break false;
                }
            } else if self.tail {
                if b.len() < 2 {
                    break false;
                }
                at += 2;
                self.tail = false;
            } else {
                let Some(e) = b.iter().position(|&c| c == b'\n') else { break false };
                let line = String::from_utf8_lossy(&b[..e]);
                let n = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16);
                at += e + 1;
                match n {
                    Ok(n) if n > 0 && n <= MAX_MESSAGE => self.left = n,
                    _ => break true,
                }
            }
        };
        buf.drain(..at);
        end
    }
}

/// The text of an event stream, turned into events.
#[derive(Default)]
struct Events {
    text: Vec<u8>,
    begun: bool,
    name: String,
    data: String,
    id: String,
    retry: u64,
}
impl Events {
    fn restart(&mut self) {
        self.text.clear();
        self.name.clear();
        self.data.clear();
        self.begun = false;
    }
    fn parse(&mut self, emit: &dyn Fn(Live)) {
        let text = std::mem::take(&mut self.text);
        let mut at = 0;
        while let Some(e) = text[at..].iter().position(|c| matches!(c, b'\n' | b'\r')) {
            let end = at + e;
            // Whether a line feed belongs to this line end is known once it is there.
            if text[end] == b'\r' && end + 1 == text.len() {
                break;
            }
            let mut line = &text[at..end];
            at = end + if text[end..].starts_with(b"\r\n") { 2 } else { 1 };
            if !std::mem::replace(&mut self.begun, true) {
                line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            }
            self.line(&String::from_utf8_lossy(line), emit);
        }
        self.text = text[at..].to_vec();
    }
    fn line(&mut self, line: &str, emit: &dyn Fn(Live)) {
        if line.is_empty() {
            let (name, mut data) = (std::mem::take(&mut self.name), std::mem::take(&mut self.data));
            if data.pop().is_some() {
                emit(Live::Event { name: if name.is_empty() { "message".into() } else { name }, data, id: self.id.clone() });
            }
            return;
        }
        let (k, v) = line.split_once(':').unwrap_or((line, ""));
        let v = v.strip_prefix(' ').unwrap_or(v);
        match k {
            "event" => self.name = v.into(),
            "data" => {
                self.data += v;
                self.data.push('\n');
            }
            "id" if !v.contains('\0') => self.id = v.into(),
            "retry" if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => self.retry = v.parse().unwrap_or(self.retry).min(600_000),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    fn head(s: &mut TcpStream) -> String {
        let (mut h, mut b) = (vec![], [0u8]);
        while !h.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).unwrap();
            h.push(b[0]);
        }
        String::from_utf8(h).unwrap()
    }
    fn next(r: &Receiver<Live>) -> Live {
        r.recv_timeout(Duration::from_secs(10)).unwrap()
    }
    /// Reads one masked frame.
    fn unmask(s: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut h = [0u8; 2];
        s.read_exact(&mut h).unwrap();
        assert!(h[1] & 0x80 != 0);
        let n = match h[1] & 127 {
            126 => {
                let mut l = [0u8; 2];
                s.read_exact(&mut l).unwrap();
                u16::from_be_bytes(l) as usize
            }
            127 => {
                let mut l = [0u8; 8];
                s.read_exact(&mut l).unwrap();
                u64::from_be_bytes(l) as usize
            }
            n => n as usize,
        };
        let mut m = [0u8; 4];
        s.read_exact(&mut m).unwrap();
        let mut d = vec![0u8; n];
        s.read_exact(&mut d).unwrap();
        d.iter_mut().enumerate().for_each(|(i, b)| *b ^= m[i & 3]);
        (h[0] & 15, d)
    }

    #[test]
    fn a_socket_talks_both_ways() {
        // The example of RFC 6455.
        assert_eq!(net::encode_base64(&sha1(b"dGhlIHNhbXBsZSBub25jZQ==258EAFA5-E914-47DA-95CA-C5AB0DC85B11")), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/chat?x=1", l.local_addr().unwrap());
        let big = vec![7u8; 3_000_000];
        let sent = big.clone();
        let server = std::thread::spawn(move || {
            let mut s = l.accept().unwrap().0;
            let h = head(&mut s);
            assert!(h.starts_with("GET /chat?x=1 HTTP/1.1\r\n") && h.contains("Origin: https://a.test\r\n") && h.contains("Sec-WebSocket-Protocol: one, two\r\n"));
            let key = h.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
            let accept = net::encode_base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
            // The first frames arrive together with the head: a message in two parts around a ping.
            let mut r = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Protocol: two\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").into_bytes();
            r.extend(b"\x01\x04mer \x89\x02hi\x80\x04haba");
            s.write_all(&r).unwrap();
            assert_eq!(unmask(&mut s), (10, b"hi".to_vec()));
            assert_eq!(unmask(&mut s), (1, "ğü".as_bytes().to_vec()));
            let (op, d) = unmask(&mut s);
            assert!(op == 2 && d == sent);
            let mut f = vec![0x82, 127];
            f.extend((d.len() as u64).to_be_bytes());
            f.extend(&d);
            s.write_all(&f).unwrap();
            assert_eq!(unmask(&mut s), (8, b"\x0f\xa0bye".to_vec()));
            s.write_all(b"\x88\x05\x0f\xa0bye").unwrap();
        });
        let (tx, rx) = channel();
        let h = open_socket(url, vec!["one".into(), "two".into()], "https://a.test".into(), move |e| drop(tx.send(e)));
        assert_eq!(next(&rx), Live::Open("two".into()));
        assert_eq!(next(&rx), Live::Text("mer haba".into()));
        // The answer to the ping was queued before that message.
        h.send(true, "ğü".as_bytes());
        h.send(false, &big);
        assert_eq!(next(&rx), Live::Binary(big));
        assert_eq!(h.buffered(), 0);
        h.close(4000, "bye");
        assert_eq!(next(&rx), Live::Close { code: 4000, reason: "bye".into() });
        server.join().unwrap();
    }

    #[test]
    fn event_streams_come_back_with_the_last_id() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut s = l.accept().unwrap().0;
            assert!(!head(&mut s).contains("Last-Event-ID"));
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            let body = "\u{feff}retry: 1\r\n: note\nid: 7\ndata: a\ndata:b\n\nevent: x\ndata\n\nevent: lost\n\n".as_bytes();
            for c in body.chunks(5) {
                s.write_all(format!("{:x}\r\n", c.len()).as_bytes()).unwrap();
                s.write_all(c).unwrap();
                s.write_all(b"\r\n").unwrap();
            }
            s.write_all(b"0\r\n\r\n").unwrap();
            drop(s);
            let mut s = l.accept().unwrap().0;
            assert!(head(&mut s).contains("Last-Event-ID: 7\r\n"));
            s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        });
        let (tx, rx) = channel();
        let origin = net::origin_of(&url);
        let _h = open_events(url, origin, false, move |e| drop(tx.send(e)));
        let event = |name: &str, data: &str| Live::Event { name: name.into(), data: data.into(), id: "7".into() };
        assert_eq!([next(&rx), next(&rx), next(&rx), next(&rx)], [Live::Open(String::new()), event("message", "a\nb"), event("x", ""), Live::Lost]);
        assert!(matches!(next(&rx), Live::Failed(_)));
        server.join().unwrap();
    }
}
