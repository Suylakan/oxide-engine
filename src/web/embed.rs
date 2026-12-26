//! What lives inside a page with an engine of its own: documents in frames, which run
//! on the thread of their tab, and workers, which get a thread each.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};

use super::*;
use crate::layout::Rect;

/// A script value on its way to another engine: text, and the bytes it refers to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Post {
    pub text: String,
    pub bytes: Vec<Vec<u8>>,
    /// Origin of the sender, and the one the receiver has to have.
    pub from: String,
    pub to: String,
    /// Meant for the outermost page.
    pub top: bool,
}
impl Post {
    pub fn weight(&self) -> usize {
        self.text.capacity() + self.bytes.iter().map(Vec::capacity).sum::<usize>()
    }
}

/// Where a document stands.
#[derive(Clone, Default)]
pub struct Place {
    /// Addresses of the documents around it, outermost first.
    pub around: Vec<String>,
    /// The global of a worker instead of a window.
    pub worker: bool,
    /// Sealed off from everything of its origin.
    pub sealed: bool,
    pub no_scripts: bool,
    /// What a `sandbox` around it forbids: downloads, new tabs, replacing the outer page.
    pub no_files: bool,
    pub no_tabs: bool,
    pub no_top: bool,
    /// Whether the pages around let it fill the screen.
    pub full: bool,
}

pub struct Kid {
    pub(super) node: NodeId,
    /// Attributes the current document was loaded for.
    key: String,
    load: u32,
    /// What the user had just done when that load began.
    asked: Option<Instant>,
    pub(super) page: Option<Box<Page>>,
    /// Content box in the viewport of the page around it.
    rect: Option<Rect>,
    dirty: bool,
    /// Version of the document at the last look; input changes it between ticks.
    version: u64,
    painted: Instant,
    cost: Duration,
    /// Its element has had the `load` event.
    told: bool,
}
impl Kid {
    pub(super) fn look(&mut self) {
        self.dirty = true;
        if let Some(p) = &mut self.page {
            p.look();
        }
    }
    /// Looks up where the frame is and gives its document that size.
    pub(super) fn place(&mut self, d: &mut Doc) {
        self.rect = content_box(d, self.node);
        if let (Some(p), Some(r)) = (&mut self.page, self.rect) {
            p.set_viewport(r.width, r.height, d.scale);
            self.dirty = true;
        }
    }
    fn next_paint(&self) -> Instant {
        self.painted + (self.cost * 2).max(FRAME)
    }
}

const MAX_DEPTH: usize = 6;

/// What a frame shows: its own markup or an address. Empty for a blank one.
fn source_of(w: &Web, n: NodeId) -> (bool, String) {
    if let Some(h) = w.doc.dom.attr(n, "srcdoc") {
        return (true, h.into());
    }
    let u = w.doc.dom.attr(n, "src").unwrap_or("").trim();
    if u.is_empty() || u.starts_with("about:") || u.starts_with("javascript:") { (false, String::new()) } else { (false, w.doc.resolve(u)) }
}

/// Content box of a frame in the viewport.
fn content_box(d: &mut Doc, n: NodeId) -> Option<Rect> {
    let (b, x, y) = d.field_box(n)?;
    let e: [f32; 4] = std::array::from_fn(|i| b.style.border(i) + b.style.padding[i].or0(b.w).max(0.0));
    Some(Rect { x: x + e[3], y: y + e[0], width: (b.w - e[1] - e[3]).max(0.0), height: (b.h - e[0] - e[2]).max(0.0) })
}

/// Whether the server lets its document be shown inside `around`.
fn may_frame(r: &Response, around: &[String]) -> bool {
    let own = net::origin_of(&r.url);
    let all = |n: &str| r.headers.iter().filter(|h| h.0.eq_ignore_ascii_case(n)).map(|h| h.1.to_ascii_lowercase()).collect::<Vec<_>>();
    let mut listed = false;
    for d in all("content-security-policy").iter().flat_map(|v| v.split([';', ','])) {
        let Some(list) = d.trim().strip_prefix("frame-ancestors") else { continue };
        listed = true;
        let ok = |a: &String| {
            let Ok(u) = url::Url::parse(a) else { return false };
            list.split_whitespace().any(|s| match s {
                "'none'" => false,
                "'self'" => net::origin_of(a) == own,
                "*" => matches!(u.scheme(), "http" | "https"),
                s if s.ends_with(':') => s.trim_end_matches(':') == u.scheme(),
                s => {
                    let (scheme, host) = s.split_once("://").unwrap_or(("", s));
                    let host = host.split('/').next().unwrap_or("");
                    let (host, port) = host.rsplit_once(':').unwrap_or((host, ""));
                    let is = u.host_str().unwrap_or("");
                    let name = host.strip_prefix('*').map_or(host == is, |h| is.ends_with(h));
                    name && (scheme.is_empty() || scheme == u.scheme() || scheme == "http" && u.scheme() == "https") && (port.is_empty() || port == "*" || u.port_or_known_default().is_some_and(|p| p.to_string() == port))
                }
            })
        };
        if !around.iter().all(ok) {
            return false;
        }
    }
    listed || all("x-frame-options").iter().all(|v| match v.trim() {
        "deny" => false,
        "sameorigin" => around.iter().all(|a| net::origin_of(a) == own),
        _ => true,
    })
}

/// What the `allow` of a frame says about a feature for its document; none if it does not name it.
fn policy(allow: &str, feature: &str) -> Option<bool> {
    let mut parts = allow.split(';').map(|p| p.split_whitespace());
    let mut list = parts.find_map(|mut p| p.next().is_some_and(|n| n.eq_ignore_ascii_case(feature)).then_some(p))?;
    Some(!list.any(|s| s.eq_ignore_ascii_case("'none'")))
}

impl Web {
    pub fn embedded(&self) -> bool {
        !self.place.around.is_empty()
    }
    fn kid_state(&self) -> (u64, (f32, f32), (f32, f32), usize) {
        (self.doc.dom.version, self.doc.scroll, self.doc.viewport, self.doc.tree.as_ref().map_or(0, |t| Rc::as_ptr(t) as usize))
    }
    /// Whether the documents in frames are all there, as the `load` event asks for.
    pub fn kids_loaded(&self) -> bool {
        self.kids.iter().all(|k| k.told)
    }
    pub fn post_to(&mut self, n: NodeId, p: Post) {
        if let Some(k) = self.kids.iter_mut().find(|k| k.node == n).and_then(|k| k.page.as_mut()) {
            k.web.inbox.push_back(p);
        }
    }
    fn load_kid(&mut self, i: usize, own: bool, what: String, req: Option<Request>) {
        self.next_id += 1;
        let id = self.next_id;
        let k = &mut self.kids[i];
        let asked = [Some(&self.pointer), k.page.as_ref().map(|p| &p.web.pointer)].into_iter().flatten().filter(|p| p.active()).filter_map(|p| p.gesture).max();
        (k.load, k.told, k.asked) = (id, false, asked);
        self.pending.insert(id, Pending::Kid);
        let from = self.doc.url.clone();
        let bad = |u: &str| net::is_local(u) && !net::is_local(&from) || self.place.around.len() >= MAX_DEPTH || self.place.around.iter().chain([&from]).any(|a| a.split('#').next() == u.split('#').next());
        let blank = || Response { url: "about:blank".into(), ..Default::default() };
        if own {
            let r = Response { url: "about:srcdoc".into(), status: 200, headers: vec![("content-type".into(), "text/html; charset=utf-8".into())], body: what.into_bytes(), ..Default::default() };
            self.doc.start_job(id, move || r);
        } else if what.is_empty() || bad(&what) {
            self.doc.start_job(id, blank);
        } else {
            let req = req.unwrap_or_else(|| {
                let mut r = Request::get(&what, "text/html,application/xhtml+xml,*/*;q=0.8");
                r.headers.push(("Referer".into(), referrer_for(&from, &what)));
                r
            });
            let mut req = req;
            req.from = req.from.or_else(|| self.doc.initiator());
            self.doc.start_job(id, move || net::load_document(&req));
        }
    }
}

impl Page {
    fn kid_index(&self, n: Option<NodeId>) -> Option<usize> {
        self.web.kids.iter().position(|k| Some(k.node) == n && k.page.is_some() && k.rect.is_some())
    }
    /// The document in frame `n` and where it starts in this viewport.
    pub(super) fn kid(&mut self, n: Option<NodeId>) -> Option<(&mut Page, f32, f32)> {
        let i = self.kid_index(n)?;
        let k = &mut self.web.kids[i];
        let r = k.rect.unwrap();
        k.page.as_mut().map(|p| (&mut **p, r.x, r.y))
    }
    /// The innermost document under the pointer and where it starts in this viewport.
    pub fn hovered(&mut self) -> (&mut Page, f32, f32) {
        let n = self.web.doc.dom.hovered;
        if self.kid_index(n).is_none() {
            return (self, 0.0, 0.0);
        }
        let (k, x, y) = self.kid(n).unwrap();
        let (p, dx, dy) = k.hovered();
        (p, x + dx, y + dy)
    }
    /// The innermost document with the focus.
    pub fn active(&mut self) -> &mut Page {
        let n = self.web.doc.dom.focused;
        if self.kid_index(n).is_none() {
            return self;
        }
        self.kid(n).unwrap().0.active()
    }
    /// Shows or hides the caret, wherever it is.
    pub fn show_caret(&mut self, on: bool) {
        self.web.caret_on = on;
        if let Some(i) = self.kid_index(self.web.doc.dom.focused) {
            let k = &mut self.web.kids[i];
            k.dirty = true;
            k.page.as_mut().unwrap().show_caret(on);
        }
    }

    pub(super) fn kids_due(&self) -> Option<Instant> {
        let w = &self.web;
        if w.kids.is_empty() {
            return None;
        }
        if w.kids_seen != w.kid_state() && !w.doc.dirty() {
            return Some(Instant::now());
        }
        let ready = |k: &Kid| k.page.as_ref().is_some_and(|p| !p.web.doc.css_blocked());
        let on = |k: &&Kid| k.dirty && w.visible && ready(k) && k.rect.is_some_and(|r| r.width >= 1.0 && r.height >= 1.0 && r.x < w.doc.viewport.0 && r.y < w.doc.viewport.1 && r.x + r.width > 0.0 && r.y + r.height > 0.0);
        let paint = w.kids.iter().filter(on).map(Kid::next_paint).min();
        w.kids.iter().filter_map(|k| k.page.as_ref()?.next_wake()).chain(paint).min()
    }
    pub(super) fn kids_busy(&self) -> bool {
        self.web.kids.iter().any(|k| !k.told || k.page.as_ref().is_some_and(|p| p.busy()))
    }

    /// Finds, loads, runs and paints the documents in frames.
    pub(super) fn run_kids(&mut self, budget: Duration) {
        self.route();
        self.find_kids();
        for (id, r) in std::mem::take(&mut self.web.arrived) {
            if let Some(i) = self.web.kids.iter().position(|k| k.load == id) {
                self.open_kid(i, r);
            }
        }
        for i in 0..self.web.kids.len() {
            self.run_kid(i, budget);
        }
        self.route();
    }

    /// Navigation of this document that is meant for one of its frames.
    fn route(&mut self) {
        let w = &mut *self.web;
        let Some(t) = w.doc.nav.as_ref().and_then(|n| n.target.clone()) else { return };
        if let Some(i) = w.kids.iter().position(|k| w.doc.dom.attr(k.node, "name") == Some(&t)) {
            let n = w.doc.nav.take().unwrap();
            w.load_kid(i, false, n.req.url.clone(), Some(n.req));
        }
    }

    fn find_kids(&mut self) {
        let w = &mut *self.web;
        let state = w.kid_state();
        if w.kids_seen == state {
            return;
        }
        if w.kids_seen.0 != state.0 || w.kids_late {
            let els = connected(w, "iframe");
            w.kids_seen.0 = state.0;
            w.kids_late = false;
            if els.is_empty() && w.kids.is_empty() {
                w.kids_seen = state;
                return;
            }
            let gone: Vec<Kid> = w.kids.extract_if(.., |k| !els.contains(&k.node)).collect();
            for k in gone {
                w.doc.canvases.remove(&k.node);
            }
            for n in els {
                let (own, what) = source_of(w, n);
                let key = format!("{own}{what}");
                let at = w.kids.iter().position(|k| k.node == n);
                if at.is_some_and(|i| w.kids[i].key == key) {
                    continue;
                }
                // Frames that may wait do so until they are near.
                if at.is_none() && w.doc.dom.attr(n, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy")) {
                    let near = !w.doc.dirty() && w.doc.field_box(n).is_some_and(|(_, _, y)| y < w.doc.viewport.1 + 1500.0);
                    if !near {
                        w.kids_late = true;
                        continue;
                    }
                }
                let i = at.unwrap_or(w.kids.len());
                if at.is_none() {
                    w.kids.push(Kid { node: n, key: String::new(), load: 0, asked: None, page: None, rect: None, dirty: false, version: 0, painted: Instant::now(), cost: Duration::ZERO, told: false });
                }
                w.kids[i].key = key;
                w.load_kid(i, own, what, None);
            }
        }
        // Boxes are looked up once the page has been laid out for painting.
        if w.doc.dirty() {
            return;
        }
        w.kids_seen = state;
        for i in 0..w.kids.len() {
            w.kids[i].rect = content_box(&mut w.doc, w.kids[i].node);
        }
    }

    fn open_kid(&mut self, i: usize, r: Response) {
        let w = &mut *self.web;
        let n = w.kids[i].node;
        let rules = w.doc.dom.attr(n, "sandbox").map(|s| s.to_ascii_lowercase());
        let may = |k: &str| rules.as_ref().is_none_or(|s| s.split_whitespace().any(|x| x == k));
        let no_files = w.place.no_files || !may("allow-downloads");
        if net::download_name(&r).is_some() && !r.url.starts_with("about:") {
            if no_files {
                log(&mut self.vm, "error", format!("Download blocked, the frame is sandboxed: {}", r.url));
            } else {
                // The tab knows what to do with files.
                w.files.push((r, w.kids[i].asked));
            }
            return w.kids[i].load = 0;
        }
        w.kids[i].load = 0;
        w.kids[i].page = None;
        if w.doc.dom.full.contains(&n) {
            w.give_back();
        }
        w.doc.canvases.remove(&n);
        if r.url == "about:blank" || matches!(r.status, 204 | 205) {
            return;
        }
        let mut around = w.place.around.clone();
        around.push(w.doc.url.clone());
        let own = r.url == "about:srcdoc";
        let r = if own || may_frame(&r, &around) { r } else { net::notice(&r.url, "Bu içerik burada gösterilemiyor", "Site, sayfasının başka sayfaların içinde açılmasına izin vermiyor.") };
        let place = Place {
            around,
            worker: false,
            sealed: own || w.place.sealed || !may("allow-same-origin"),
            no_scripts: w.place.no_scripts || !may("allow-scripts"),
            no_files,
            no_tabs: w.place.no_tabs || !may("allow-popups"),
            no_top: w.place.no_top || !(may("allow-top-navigation") || may("allow-top-navigation-by-user-activation")),
            full: w.may_fill() && (w.doc.dom.attr(n, "allowfullscreen").is_some() || policy(w.doc.dom.attr(n, "allow").unwrap_or(""), "fullscreen").unwrap_or(!own && net::origin_of(&r.url) == net::origin_of(&w.doc.url))),
        };
        w.kids[i].rect = content_box(&mut w.doc, n);
        let size = w.kids[i].rect.map_or((300.0, 150.0), |r| (r.width, r.height));
        let referrer = if own { w.doc.url.clone() } else { referrer_for(&w.doc.url, &r.url) };
        let mut p = Page::build(&r, size, w.doc.scale, w.doc.waker(), referrer, 0, place);
        if own {
            p.web.doc.base = w.doc.base.clone();
        } else if net::origin_of(&r.url) == net::origin_of(&w.doc.url) {
            p.web.dialog = w.dialog.clone();
        }
        if may("allow-modals") {
            p.web.print.ask = w.print.ask.clone();
        }
        p.web.doc.clear = true;
        p.web.visible = w.visible;
        p.web.has_focus = false;
        w.kids[i].page = Some(Box::new(p));
        w.kids[i].dirty = true;
    }

    fn run_kid(&mut self, i: usize, budget: Duration) {
        let w = &mut *self.web;
        let n = w.kids[i].node;
        let mut posts = vec![];
        if let Some(mut p) = w.kids[i].page.take() {
            let on = w.has_focus && w.doc.dom.focused == Some(n);
            if p.web.visible != w.visible || p.web.has_focus != on {
                p.set_active(w.visible, on);
            }
            w.kids[i].dirty |= p.tick(budget);
            let k = &mut *p.web;
            w.kids[i].dirty |= std::mem::replace(&mut w.kids[i].version, k.doc.dom.version) != k.doc.dom.version;
            w.console.append(&mut k.console);
            w.errors += std::mem::take(&mut k.errors);
            if let Some(c) = k.copied.take() {
                w.copied = Some(c);
            }
            w.kid_wants(n, k);
            w.files.append(&mut k.files);
            posts = std::mem::take(&mut k.outbox);
            let by = k.traverse.take();
            let saves = std::mem::take(&mut k.doc.saves);
            if !k.place.no_files {
                w.doc.saves.extend(saves);
            }
            if let Some(mut nav) = k.doc.nav.take() {
                let up = matches!(nav.target.as_deref(), Some("_top" | "_parent"));
                if net::is_local(&nav.req.url) && !net::is_local(&k.doc.url) {
                    log(&mut self.vm, "error", format!("Not allowed to load local resource: {}", nav.req.url));
                } else if up || nav.new_tab {
                    if k.pointer.active() && !(if nav.new_tab { k.place.no_tabs } else { k.place.no_top }) {
                        nav.target = None;
                        w.doc.nav.get_or_insert(nav);
                    }
                } else {
                    w.load_kid(i, false, nav.req.url.clone(), Some(nav.req));
                }
            }
            if let Some(by) = by.filter(|&by| !p.traverse(by)) {
                w.traverse.get_or_insert(by);
            }
            if let Some(r) = w.kids[i].rect {
                self.paint_kid(i, &mut p, r);
            }
            self.web.kids[i].page = Some(p);
        }
        for p in posts {
            if p.top && self.web.embedded() {
                self.web.outbox.push(p);
            } else {
                self.deliver(p, Some(n));
            }
        }
        let k = &mut self.web.kids[i];
        if !k.told && k.load == 0 && k.page.as_ref().is_none_or(|p| p.loaded()) {
            k.told = true;
            let el = node::wrap(&mut self.vm, n);
            fire(&mut self.vm, el, "load", "Event", &[]);
            checkpoint(&mut self.vm);
        }
    }

    /// The page as it is now, with its frames, for saving it.
    pub fn draft(&mut self) -> crate::save::Draft {
        let mut kids = HashMap::new();
        for k in &mut self.web.kids {
            if let Some(p) = &mut k.page {
                kids.insert(k.node, p.draft());
            }
        }
        let w = &*self.web;
        let text = |root| {
            let list = w.doc.adopted.get(&root).map(|v| v.as_slice()).unwrap_or_default();
            list.iter().filter_map(|s| w.sheets.iter().find(|x| std::sync::Arc::ptr_eq(x.1, s)).map(|x| x.0.clone())).collect()
        };
        crate::save::draft(&w.doc, kids, &text)
    }

    fn paint_kid(&mut self, i: usize, p: &mut Page, r: Rect) {
        let w = &mut *self.web;
        let s = w.doc.scale;
        if p.web.doc.viewport != (r.width, r.height) || p.web.doc.scale != s {
            p.set_viewport(r.width, r.height, s);
            w.kids[i].dirty = true;
        }
        let shown = r.x < w.doc.viewport.0 && r.y < w.doc.viewport.1 && r.x + r.width > 0.0 && r.y + r.height > 0.0;
        if !shown || !w.visible || !w.kids[i].dirty || Instant::now() < w.kids[i].next_paint() || p.web.doc.css_blocked() {
            return;
        }
        let (pw, ph) = ((r.width * s).round() as u32, (r.height * s).round() as u32);
        if pw == 0 || ph == 0 || pw as u64 * ph as u64 > 1 << 25 {
            w.kids[i].dirty = false;
            return;
        }
        let n = w.kids[i].node;
        let t = Instant::now();
        let old = w.doc.canvases.remove(&n).filter(|c| (c.width(), c.height()) == (pw, ph));
        let Some(mut pm) = old.or_else(|| tiny_skia::Pixmap::new(pw, ph)) else { return };
        let caret = w.caret_on && p.web.has_focus;
        // The page shows through a frame only if both are light, or both dark.
        p.web.doc.update_styles();
        p.web.doc.clear = p.web.doc.styles.dark(&p.web.doc.dom) == w.doc.styles.get(n).is_some_and(|s| s.dark);
        p.web.doc.paint(&mut pm, 0.0, 0.0, caret);
        w.doc.canvases.insert(n, pm);
        let k = &mut w.kids[i];
        (k.dirty, k.painted, k.cost) = (false, Instant::now(), t.elapsed());
        w.repaint = true;
    }

    /// Hands a message to the page's listeners. `source`: the frame it comes from.
    pub(super) fn deliver(&mut self, p: Post, source: Option<NodeId>) {
        let own = self.web.doc.origin();
        if p.to != "*" && !(p.to == "/" && p.from == own) && net::origin_of(&p.to) != own {
            return;
        }
        let vm = &mut *self.vm;
        let f = web(vm).cb.message.clone();
        let a = vm.hold(|vm| {
            let b: Vec<Value> = p.bytes.into_iter().map(|b| vm.typed(TA::U8, b)).collect();
            vec![p.text.into(), vm.array(b).into(), p.from.into(), node::wrap_opt(vm, source)]
        });
        task(vm, &f, &a);
    }
}

// ───────────────────────── workers ─────────────────────────

enum ToWorker {
    Wake,
    Post(crate::limits::Parcel<Post>),
}

/// The page's end of a worker; dropping it ends the worker.
pub struct Remote {
    tx: Sender<ToWorker>,
    stop: Arc<AtomicBool>,
    mail: Arc<crate::limits::Transit>,
}
impl Remote {
    /// False when the worker has too much to do already.
    pub fn post(&self, p: Post) -> bool {
        if !self.mail.room(p.weight()) {
            return false;
        }
        let n = p.weight();
        // One that has ended reads nothing any more, which is no error.
        let _ = self.tx.send(ToWorker::Post(crate::limits::Parcel::new(p, n, Some(self.mail.clone()))));
        true
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.send(ToWorker::Wake);
    }
}

/// Workers of all tabs, and how many there may be; further ones never start.
static WORKERS: AtomicUsize = AtomicUsize::new(0);
const MOST_WORKERS: usize = 200;

/// `own`: the origin of the page, which the script has to come from.
pub fn start_worker(url: String, name: String, module: bool, own: String, from: Option<String>, mail: Arc<crate::limits::Transit>, emit: impl Fn(Live) + Send + 'static) -> Remote {
    let (tx, rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let remote = Remote { tx: tx.clone(), stop: stop.clone(), mail };
    let (session, who) = (sys::SESSION.get(), net::context());
    // An object URL may be withdrawn right after this.
    let script = (url.starts_with("blob:") || url.starts_with("data:")).then(|| net::fetch(&Request::get(&url, "*/*")));
    let run = move || {
        crate::alloc::retire_at_exit();
        sys::SESSION.set(session);
        net::enter(who);
        let r = script.unwrap_or_else(|| net::fetch_cached(&url, "*/*", from));
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // The server may have sent the request on to another site.
        if !r.ok() || !url.starts_with("data:") && net::origin_of(&r.url) != own {
            emit(Live::Log("error".into(), format!("Failed to load worker script {url}")));
            return emit(Live::Fault("Failed to load worker script".into()));
        }
        let doc = Response { url: r.url.clone(), status: 200, headers: vec![("content-type".into(), "text/html; charset=utf-8".into())], ..Default::default() };
        let wake: Wake = Arc::new(move || drop(tx.send(ToWorker::Wake)));
        let mut p = Page::build(&doc, (0.0, 0.0), 1.0, wake, String::new(), 0, Place { worker: true, sealed: url.starts_with("data:"), ..Default::default() });
        p.vm.stop = Some(stop.clone());
        let vm = &mut *p.vm;
        let f = web(vm).cb.worker.clone();
        task(vm, &f, &[name.into()]);
        if module {
            add_module(vm, &r.url, &r.url, &r.text());
            web(vm).asyncs.push(Script { node: DOCUMENT, url: r.url.clone(), text: None, req: 0, module: true, external: false });
        } else {
            vm.set_budget(TASK_LIMIT);
            if let Err(e) = vm.run_script(&r.text(), &r.url, 0) {
                vm.hold(|vm| report(vm, e));
            }
            checkpoint(vm);
        }
        // Messages that came before the module could listen.
        let mut early = vec![];
        while !stop.load(Ordering::Relaxed) {
            p.tick(Duration::from_millis(50));
            if p.web.asyncs.is_empty() {
                early.drain(..).for_each(|m: crate::limits::Parcel<Post>| p.deliver(m.open(), None));
            }
            let w = &mut *p.web;
            for (k, t) in std::mem::take(&mut w.console) {
                if k == "error" && w.errors > 0 {
                    w.errors -= 1;
                    emit(Live::Fault(t.lines().next().unwrap_or("").into()));
                }
                emit(Live::Log(k, t));
            }
            w.errors = 0;
            for m in std::mem::take(&mut w.outbox) {
                emit(Live::Post(m));
            }
            if w.closed {
                return;
            }
            let wait = p.next_wake().map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()));
            let mut next = rx.recv_timeout(wait);
            while let Ok(m) = next {
                match m {
                    ToWorker::Post(m) if p.web.asyncs.is_empty() => p.deliver(m.open(), None),
                    ToWorker::Post(m) => early.push(m),
                    ToWorker::Wake => {}
                }
                next = rx.try_recv().map_err(|_| RecvTimeoutError::Timeout);
            }
        }
    };
    // A worker that fails ends alone.
    let run = move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        WORKERS.fetch_sub(1, Ordering::Relaxed);
    };
    let room = WORKERS.fetch_add(1, Ordering::Relaxed) < MOST_WORKERS;
    if !room || std::thread::Builder::new().name("worker".into()).stack_size(crate::js::STACK).spawn(run).is_err() {
        WORKERS.fetch_sub(1, Ordering::Relaxed);
    }
    remote
}

/// What a page is connected to.
pub enum Peer {
    Net(crate::socket::Handle),
    Worker(Remote),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_decide_who_may_frame_them() {
        let ok = |h: &[(&str, &str)], around: &[&str]| {
            let r = Response { url: "https://b.test/x".into(), headers: h.iter().map(|h| (h.0.to_string(), h.1.to_string())).collect(), ..Default::default() };
            may_frame(&r, &around.iter().map(|a| a.to_string()).collect::<Vec<_>>())
        };
        let xfo = |v| [("X-Frame-Options", v)];
        assert!(ok(&[], &["https://a.test/"]) && !ok(&xfo("DENY"), &["https://b.test/"]));
        assert!(ok(&xfo("SAMEORIGIN"), &["https://b.test/y"]) && !ok(&xfo("sameorigin"), &["https://a.test/", "https://b.test/"]));
        let csp = |v| [("content-security-policy", v), ("x-frame-options", "deny")];
        assert!(ok(&csp("default-src 'none'; frame-ancestors 'self' https://*.a.test"), &["https://w.a.test/"]));
        assert!(!ok(&csp("frame-ancestors 'self' https://*.a.test"), &["https://a.test/"]) && !ok(&csp("frame-ancestors 'none'"), &["https://b.test/"]));
        assert!(ok(&csp("frame-ancestors https:"), &["https://c.test/"]) && !ok(&csp("frame-ancestors a.test:8080"), &["https://a.test/"]));
    }
}
