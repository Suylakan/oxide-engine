//! A live page: document, script engine, event loop and everything scripts can reach.
//! `web.js` defines the platform classes; the natives behind them live in the submodules.

mod canvas;
mod embed;
mod full;
pub mod input;
mod node;
pub mod print;
mod style;
pub mod sys;
pub mod touch;

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::css::{Selector, Stylesheet};
use crate::dom::{DOCUMENT, NodeId, NodeKind};
use crate::js::Vm;
use crate::js::builtins::arg;
use crate::js::code::Source;
use crate::js::value::*;
use crate::js::vm::R;
use crate::net::{self, Request, Response};
use crate::page::{Doc, Show, Wake};
use crate::socket::Live;
pub use embed::Post;
use embed::{Kid, Peer, Place};


const U: Value = Value::Undefined;

// Classes of host objects.
const NODE: u16 = 1;
const LIST: u16 = 2;
const TOKENS: u16 = 3;
const DATASET: u16 = 4;
const STYLE: u16 = 5;
const COMPUTED: u16 = 6;
const STORAGE: u16 = 7;
const DECLS: u16 = 8;

/// Script callbacks registered by `web.js`.
macro_rules! callbacks {
    ($($n:ident)*) => {
        #[derive(Default)]
        struct Callbacks { $($n: Value),* }
        impl Callbacks {
            fn trace(&self, m: &mut Marker) { $(m.value(&self.$n);)* }
            fn set(&mut self, name: &str, v: Value) { match name { $(stringify!($n) => self.$n = v,)* _ => unreachable!("{name}") } }
        }
    };
}
callbacks! { worker slots fire fonts motion focus connect attribute record observers submit navigated error rejection message show exception url_get url_set clipboard full print touch }

struct Protos {
    tags: HashMap<String, Obj>,
    svg_tags: HashMap<String, Obj>,
    named: HashMap<String, Obj>,
}

struct Timer {
    id: u32,
    due: Instant,
    every: Option<Duration>,
    f: Value,
    args: Vec<Value>,
}

struct Script {
    node: NodeId,
    /// Script URL, or the module map key for modules.
    url: String,
    /// Loaded text; the inner `None` marks a failed load.
    text: Option<Option<String>>,
    req: u32,
    module: bool,
    external: bool,
}

enum Pending {
    Script,
    Module(String),
    Fetch(Value),
    /// The document of a frame.
    Kid,
}

enum List {
    Child(NodeId),
    Kids(NodeId),
    Tag(NodeId, String),
    Class(NodeId, Vec<String>),
    Tokens(NodeId, String),
    Decls(String),
}

pub struct HistEntry {
    pub url: String,
    state: Value,
}

pub type Dialog = Rc<dyn Fn(&str, &str, &str) -> Option<String>>;

pub struct Web {
    pub doc: Doc,
    cb: Callbacks,
    protos: Option<Protos>,
    wrappers: Vec<Option<Obj>>,
    /// Style, dataset and list objects, one per (class, id).
    extras: FxMap<Host, Obj>,
    lists: Vec<(List, u64, Vec<NodeId>)>,
    list_ids: HashMap<(NodeId, String), u32>,
    selectors: HashMap<String, Rc<Vec<Selector>>>,
    sheets: HashMap<String, std::sync::Arc<Stylesheet>>,
    css_names: FxMap<Key, Option<Rc<str>>>,
    decls: HashMap<NodeId, (String, Vec<style::Item>)>,
    customs: HashSet<String>,
    observing: bool,
    watching: bool,
    /// What the slots showed when they were last looked at, and hosts to look at again.
    slots: HashMap<NodeId, Vec<NodeId>>,
    slot_hosts: Vec<NodeId>,
    // Scripts.
    blocking: VecDeque<Script>,
    deferred: VecDeque<Script>,
    ordered: VecDeque<Script>,
    asyncs: Vec<Script>,
    parser_scripts: HashSet<NodeId>,
    sync_scripts: HashSet<NodeId>,
    current: Option<NodeId>,
    write_at: Option<NodeId>,
    /// The end of what scripts of the head wrote into the body.
    head_wrote: Option<NodeId>,
    imports: Vec<(String, String)>,
    loading: HashSet<String>,
    module_errors: HashMap<String, Value>,
    waiters: Vec<(String, Value)>,
    pending: HashMap<u32, Pending>,
    /// Open sockets and event streams with the function that gets their news.
    live: HashMap<u32, (Value, Peer)>,
    pub place: Place,
    kids: Vec<Kid>,
    /// State of the page for which the frames were last looked up.
    kids_seen: (u64, (f32, f32), (f32, f32), usize),
    /// Some frames wait until they are near.
    kids_late: bool,
    arrived: Vec<(u32, Response)>,
    inbox: VecDeque<Post>,
    outbox: Vec<Post>,
    /// A worker that ended itself.
    closed: bool,
    pub caret_on: bool,
    next_id: u32,
    // Event loop.
    timers: Vec<Timer>,
    frames: Vec<(u32, Value)>,
    tasks: VecDeque<Value>,
    frame_wanted: bool,
    /// Version of the document at the end of the last tick.
    ticked: u64,
    last_frame: Instant,
    ready: u8,
    nav_times: [f64; 5],
    seen_scroll: (f32, f32),
    scrolled: Vec<NodeId>,
    image_waits: HashSet<NodeId>,
    reporting: bool,
    pub console: Vec<(String, String)>,
    pub errors: usize,
    pub repaint: bool,
    pub copied: Option<String>,
    /// Files that frames were sent, and whether the user had just acted on the page.
    pub files: Vec<(Response, Option<Instant>)>,
    /// Pictures of other origins drawn on a canvas, with the `crossorigin` of their element.
    soils: HashMap<NodeId, Vec<(String, Option<String>)>>,
    /// What servers said about reading such pictures.
    agreed: HashMap<(String, bool), bool>,
    pub visible: bool,
    pub has_focus: bool,
    /// Shows `alert`, `confirm` and `prompt`: (kind, message, default) → answer.
    pub dialog: Option<Dialog>,
    // History of this document; the shell keeps the rest.
    pub history: Vec<HistEntry>,
    pub hist_at: usize,
    pub hist_base: usize,
    /// Cross-document traversal asked for by a script.
    pub traverse: Option<i32>,
    referrer: String,
    epoch: f64,
    pointer: input::PointerState,
    fingers: touch::Fingers,
    full: full::Full,
    pub print: print::Printing,
}

struct WebRef(*mut Web);

fn web(vm: &Vm) -> &'static mut Web {
    let p = vm.data.as_ref().and_then(|d| d.downcast_ref::<WebRef>()).expect("page is alive").0;
    // SAFETY: `Page` owns both the engine and this state on a single thread; borrows are
    // short and never overlap a call into script that touches the same field.
    unsafe { &mut *p }
}

fn trace(d: &dyn std::any::Any, m: &mut Marker) {
    let Some(p) = d.downcast_ref::<WebRef>() else { return };
    // SAFETY: as in `web`; the collector only reads.
    let w = unsafe { &*p.0 };
    w.cb.trace(m);
    if let Some(p) = &w.protos {
        p.tags.values().chain(p.svg_tags.values()).chain(p.named.values()).for_each(|o| m.obj(*o));
    }
    w.wrappers.iter().flatten().for_each(|o| m.obj(*o));
    w.extras.values().for_each(|o| m.obj(*o));
    for t in &w.timers {
        m.value(&t.f);
        m.values(&t.args);
    }
    w.frames.iter().for_each(|f| m.value(&f.1));
    w.tasks.iter().for_each(|f| m.value(f));
    w.module_errors.values().for_each(|f| m.value(f));
    w.history.iter().for_each(|h| m.value(&h.state));
    w.waiters.iter().for_each(|x| m.value(&x.1));
    w.pending.values().for_each(|x| if let Pending::Fetch(p) = x { m.value(p) });
    w.live.values().for_each(|x| m.value(&x.0));
}

/// Throws a `DOMException`.
fn dom_error(vm: &mut Vm, name: &str, msg: &str) -> Value {
    let f = web(vm).cb.exception.clone();
    match vm.call(&f, &U, &[name.into(), msg.into()]) {
        Ok(v) | Err(v) => v,
    }
}

/// Dispatches a trusted event. Returns false when it was canceled.
/// Handlers may collect garbage, so callers outside of script keep no handles but those of
/// nodes and the window, which stay.
fn fire(vm: &mut Vm, target: Value, ty: &str, class: &str, init: &[(&str, Value)]) -> bool {
    let f = web(vm).cb.fire.clone();
    if vm.at_rest() {
        // The time that is left belongs to an earlier task. A page that is left gets less.
        vm.set_budget(if matches!(ty, "pagehide" | "unload") { TASK_LIMIT / 8 } else { TASK_LIMIT });
    }
    let i = vm.record(init);
    match vm.call(&f, &U, &[target, ty.into(), class.into(), i]) {
        Ok(v) => v.truthy(),
        Err(e) => {
            vm.hold(|vm| report(vm, e));
            true
        }
    }
}

/// Reports an uncaught error to `window.onerror` and the console.
fn report(vm: &mut Vm, e: Value) {
    let w = web(vm);
    w.errors += 1;
    let (msg, stack) = match e.obj() {
        Some(o) if o.is_error() => {
            let s = o.plain(Key::stack).map(|s| vm.brief(&s)).unwrap_or_default();
            let s = match o.plain(Key::stack) {
                Some(Value::Str(s)) => s.to_string(),
                _ => s,
            };
            (vm.describe_error(o), s)
        }
        Some(o) => (vm.hold(|vm| describe(vm, &o.into())), String::new()),
        None => (vm.brief(&e), String::new()),
    };
    let text = if stack.is_empty() { format!("Uncaught {msg}") } else { format!("Uncaught {stack}") };
    log(vm, "error", text);
    if std::mem::replace(&mut w.reporting, true) {
        return;
    }
    // "    at name (url:line:col)"
    let at = stack.lines().find_map(|l| l.trim_start().strip_prefix("at ")).unwrap_or("");
    let at = at.rsplit(" (").next().unwrap_or("").trim_end_matches(')');
    let mut p = at.rsplitn(3, ':');
    let col: f64 = p.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let line: f64 = p.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let file = p.next().unwrap_or("").to_string();
    let f = w.cb.error.clone();
    if f.callable() {
        let _ = vm.call(&f, &U, &[e, format!("Uncaught {msg}").into(), file.into(), line.into(), col.into()]);
    }
    w.reporting = false;
}

fn describe(vm: &mut Vm, v: &Value) -> String {
    let f = web(vm).cb.show.clone();
    match vm.call(&f, &U, &[v.clone()]) {
        Ok(Value::Str(s)) => s.to_string(),
        _ => vm.brief(v),
    }
}

fn log(vm: &mut Vm, level: &str, mut text: String) {
    if let Some((i, _)) = text.char_indices().nth(10_000) {
        text.truncate(i);
        text.push('…');
    }
    let c = &mut web(vm).console;
    if c.len() > 2000 {
        c.drain(..1000);
    }
    c.push((level.into(), text));
}

/// Runs microtasks and reports promises nobody handled.
fn checkpoint(vm: &mut Vm) {
    vm.run_jobs(report);
    // The list stays where the collector sees it: the reactions in between may start one.
    // What the listeners reject themselves is for the next time, or this might never end.
    for _ in 0..vm.rejected.len() {
        let Some(p) = vm.rejected.pop_front() else { break };
        let Kind::Promise(d) = &p.data().kind else { continue };
        let PState::Rejected(e) = &d.state else { continue };
        if d.handled {
            continue;
        }
        let (e, f) = (e.clone(), web(vm).cb.rejection.clone());
        vm.hold(|vm| {
            let go = vm.call(&f, &U, &[p.into(), e.clone()]).map_or(true, |v| v.truthy());
            if go {
                let s = match e.obj() {
                    Some(o) if o.is_error() => o.plain(Key::stack).map(|s| if let Value::Str(s) = s { s.to_string() } else { String::new() }).unwrap_or_default(),
                    _ => describe(vm, &e),
                };
                web(vm).errors += 1;
                log(vm, "error", format!("Uncaught (in promise) {s}"));
            }
        });
        vm.run_jobs(report);
    }
}

const TASK_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 90 } else { 20 });

/// Runs one task: a script callback followed by a microtask checkpoint.
fn task(vm: &mut Vm, f: &Value, args: &[Value]) {
    vm.set_budget(TASK_LIMIT);
    if let Err(e) = vm.call(f, &U, args) {
        vm.hold(|vm| report(vm, e));
    }
    checkpoint(vm);
}

fn now(vm: &Vm) -> f64 {
    let ms = web(vm).doc.started.elapsed().as_secs_f64() * 1000.0;
    (ms * 10.0).round() / 10.0
}

// ───────────────────────── scripts ─────────────────────────

/// Handles a `<script>` that entered the document. `parser`: part of the initial markup.
fn prepare_script(vm: &mut Vm, n: NodeId, parser: bool) {
    let w = web(vm);
    let Some(e) = w.doc.dom.el(n) else { return };
    if w.place.no_scripts || e.script_started || e.svg && e.attr("href").is_some() {
        return;
    }
    let ty = e.attr("type").map(|t| t.trim().to_ascii_lowercase()).unwrap_or_default();
    let ty = ty.split(';').next().unwrap_or("");
    let module = ty == "module";
    let classic = matches!(ty, "" | "text/javascript" | "application/javascript" | "text/ecmascript" | "application/ecmascript" | "application/x-javascript" | "text/x-javascript" | "text/javascript1.5");
    let src = e.attr("src").map(str::to_string);
    let text = w.doc.dom.text_content(n);
    if src.is_none() && text.trim().is_empty() {
        return;
    }
    let (is_async, defer, nomodule) = (e.attr("async").is_some(), e.attr("defer").is_some(), e.attr("nomodule").is_some());
    w.doc.dom.el_mut(n).unwrap().script_started = true;
    if ty == "importmap" {
        return import_map(vm, &text);
    }
    if !module && !classic || classic && nomodule {
        return;
    }
    let is_async = is_async || !parser && !w.sync_scripts.contains(&n);
    let mut s = Script { node: n, url: String::new(), text: None, req: 0, module, external: src.is_some() };
    match src {
        Some(u) if u.trim().is_empty() => s.text = Some(None),
        Some(u) => {
            s.url = w.doc.resolve(&u);
            if module {
                load_module(vm, &s.url);
            } else if !w.doc.may_load(&s.url) {
                s.text = Some(None);
            } else {
                s.req = start(vm, script_request(vm, &s.url), Pending::Script);
            }
        }
        None if module => {
            w.next_id += 1;
            s.url = format!("inline:{}", w.next_id);
            let base = w.doc.base.clone();
            add_module(vm, &s.url, &base, &text);
        }
        None => s.text = Some(Some(text)),
    }
    let external = s.external;
    if external || module {
        if is_async {
            w.asyncs.push(s);
        } else if parser && (module || defer) {
            w.deferred.push_back(s);
        } else if parser {
            w.blocking.push_back(s);
        } else {
            w.ordered.push_back(s);
        }
    } else if parser {
        w.blocking.push_back(s);
    } else {
        // Inline scripts inserted by scripts run at once.
        run_classic(vm, s);
    }
}

fn script_request(vm: &Vm, url: &str) -> Request {
    let w = web(vm);
    let mut r = Request::get(url, "*/*");
    r.headers.push(("Referer".into(), referrer_for(&w.doc.url, url)));
    r.from = w.doc.initiator();
    r
}

/// `strict-origin-when-cross-origin`.
pub fn referrer_for(from: &str, to: &str) -> String {
    let (a, b) = (net::origin_of(from), net::origin_of(to));
    if a == b { from.split('#').next().unwrap_or("").into() } else { format!("{a}/") }
}

fn start(vm: &mut Vm, req: Request, p: Pending) -> u32 {
    let w = web(vm);
    w.next_id += 1;
    let id = w.next_id;
    w.pending.insert(id, p);
    w.doc.start_request(id, req, true);
    id
}

fn run_classic(vm: &mut Vm, s: Script) {
    let w = web(vm);
    let el = node::wrap(vm, s.node);
    let Some(Some(text)) = s.text else {
        log(vm, "error", format!("Failed to load script {}", s.url));
        fire(vm, el, "error", "Event", &[]);
        return;
    };
    let shadow = matches!(w.doc.dom.node(w.doc.dom.root_of(s.node)).kind, NodeKind::Shadow(_));
    let old = std::mem::replace(&mut w.current, (!shadow).then_some(s.node));
    let at = std::mem::replace(&mut w.write_at, Some(s.node));
    let url = if s.external { s.url } else { w.doc.url.clone() };
    if vm.at_rest() {
        vm.set_budget(TASK_LIMIT);
    }
    if let Err(e) = vm.run_script(&text, &url, 0) {
        vm.hold(|vm| report(vm, e));
    }
    // Promise reactions of the script still see it as the current one.
    if vm.at_rest() {
        checkpoint(vm);
    }
    w.current = old;
    w.write_at = at;
    if s.external {
        fire(vm, el, "load", "Event", &[]);
    }
}

fn import_map(vm: &mut Vm, text: &str) {
    let base = web(vm).doc.base.clone();
    let r: R<()> = vm.hold(|vm| {
        let v = vm.json_parse(&JsStr::new(text))?;
        let Some(o) = v.obj() else { return Ok(()) };
        let Some(m) = vm.get_s(o, "imports")?.obj() else { return Ok(()) };
        for k in vm.own_keys(m)? {
            if let Value::Str(u) = vm.get(m, k)? {
                web(vm).imports.push((k.to_js().to_string(), net::resolve_url(&base, &u.to_string())));
            }
        }
        web(vm).imports.sort_by_key(|i| std::cmp::Reverse(i.0.len()));
        Ok(())
    });
    if let Err(e) = r {
        report(vm, e);
    }
}

fn resolve_specifier(vm: &Vm, spec: &str, from: &str) -> Option<String> {
    let w = web(vm);
    let relative = spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../");
    let url = if relative { Some(net::resolve_url(from, spec)) } else { url::Url::parse(spec).ok().map(|u| u.to_string()) };
    let full = url.clone().unwrap_or(spec.into());
    for (k, v) in &w.imports {
        if *k == full || k == spec {
            return Some(v.clone());
        }
        if k.ends_with('/') {
            if let Some(r) = spec.strip_prefix(k.as_str()) {
                return Some(net::resolve_url(v, r));
            }
        }
    }
    url
}

fn load_module(vm: &mut Vm, url: &str) {
    let w = web(vm);
    if vm.module_map.contains_key(url) || w.module_errors.contains_key(url) || !w.loading.insert(url.into()) {
        return;
    }
    // A request for nothing fails like one that the server refused.
    let from = if w.doc.may_load(url) { url } else { "" };
    start(vm, script_request(vm, from), Pending::Module(url.into()));
}

/// Registers module text under `key` and requests what it imports.
fn add_module(vm: &mut Vm, key: &str, url: &str, text: &str) {
    match vm.add_module(url, text, 0) {
        Ok(id) => {
            vm.module_map.insert(key.into(), id);
            for r in vm.modules[id as usize].info.requests.clone() {
                if let Some(u) = resolve_specifier(vm, &r.to_string(), url) {
                    load_module(vm, &u);
                }
            }
        }
        Err(e) => {
            web(vm).module_errors.insert(key.into(), e);
        }
    }
}

/// Whether a module and everything it imports arrived; connects the graph when so.
fn module_ready(vm: &mut Vm, key: &str) -> bool {
    let (mut todo, mut seen) = (vec![key.to_string()], HashSet::new());
    let mut links = vec![];
    while let Some(u) = todo.pop() {
        if !seen.insert(u.clone()) {
            continue;
        }
        if web(vm).loading.contains(&u) {
            return false;
        }
        let Some(&id) = vm.module_map.get(&u) else { continue };
        let m = &vm.modules[id as usize];
        for (i, r) in m.info.requests.iter().enumerate() {
            if let Some(d) = resolve_specifier(vm, &r.to_string(), &m.url) {
                links.push((id, i, d.clone()));
                todo.push(d);
            }
        }
    }
    for (id, i, d) in links {
        vm.modules[id as usize].deps[i] = vm.module_map.get(&d).copied();
    }
    true
}

fn run_module(vm: &mut Vm, s: Script) {
    let el = node::wrap(vm, s.node);
    match vm.module_map.get(&s.url).copied() {
        Some(id) => {
            vm.set_budget(TASK_LIMIT);
            vm.evaluate_module(id);
            checkpoint(vm);
            if s.external {
                fire(vm, el, "load", "Event", &[]);
            }
        }
        None => {
            match web(vm).module_errors.get(&s.url).cloned() {
                Some(e) => report(vm, e),
                None => log(vm, "error", format!("Failed to load module {}", s.url)),
            }
            fire(vm, el, "error", "Event", &[]);
        }
    }
}

/// `import(spec)`.
fn import_hook(vm: &mut Vm, spec: &str, from: Option<&Rc<Source>>) -> R {
    let base = match from {
        Some(s) if s.url.contains(':') => s.url.to_string(),
        _ => web(vm).doc.base.clone(),
    };
    let Some(u) = resolve_specifier(vm, spec, &base) else {
        return Err(vm.type_error(format!("Failed to resolve module specifier \"{spec}\"")));
    };
    load_module(vm, &u);
    let p: Value = vm.promise().into();
    web(vm).waiters.push((u, p.clone()));
    Ok(p)
}

fn settle_imports(vm: &mut Vm) -> bool {
    let mut any = false;
    let mut i = 0;
    while i < web(vm).waiters.len() {
        let key = web(vm).waiters[i].0.clone();
        if !module_ready(vm, &key) {
            i += 1;
            continue;
        }
        any = true;
        let (_, p) = web(vm).waiters.remove(i);
        vm.set_budget(TASK_LIMIT);
        // The module may run for long and make garbage, so only the stack holds the promise.
        let at = vm.stack.len();
        vm.stack.push(p.clone());
        let id = vm.module_map.get(&key).copied();
        let done = id.map(|id| vm.evaluate_module(id));
        vm.hold(|vm| {
            let p = p.obj().unwrap();
            match id.zip(done) {
                Some((id, done)) => {
                    let ok = vm.native_with(0, vec![p.into(), id_value(id)], |vm, _, _| {
                        let Value::Num(id) = vm.data_of(1) else { return Ok(U) };
                        let p = vm.data_of(0).obj().unwrap();
                        let ns = vm.namespace(id as u32);
                        vm.resolve(p, ns.into());
                        Ok(U)
                    });
                    let no = vm.native_with(1, vec![p.into()], |vm, _, a| {
                        let p = vm.data_of(0).obj().unwrap();
                        vm.reject(p, arg(a, 0));
                        Ok(U)
                    });
                    vm.react(done, crate::js::vm::Reaction::Then { ful: ok, rej: no, cap: crate::js::vm::Cap::None });
                }
                None => {
                    let e = web(vm).module_errors.get(&key).cloned().unwrap_or_else(|| vm.type_error(format!("Failed to fetch dynamically imported module: {key}")));
                    vm.reject(p, e);
                }
            }
        });
        vm.stack.truncate(at);
        checkpoint(vm);
    }
    any
}
fn id_value(id: u32) -> Value {
    Value::Num(id as f64)
}

// ───────────────────────── the page ─────────────────────────

/// Connected elements with a tag, including those in shadow trees.
fn connected(w: &Web, tag: &str) -> Vec<NodeId> {
    node::deep(&w.doc.dom, DOCUMENT).into_iter().filter(|&n| w.doc.dom.tag(n) == tag).collect()
}

pub struct Page {
    pub vm: Box<Vm>,
    web: Box<Web>,
}

impl Page {
    pub fn new(resp: &Response, viewport: (f32, f32), scale: f32, wake: Wake, referrer: String, hist_base: usize) -> Page {
        Self::build(resp, viewport, scale, wake, referrer, hist_base, Place::default())
    }

    fn build(resp: &Response, viewport: (f32, f32), scale: f32, wake: Wake, referrer: String, hist_base: usize, place: Place) -> Page {
        let mut doc = Doc::new(&resp.url, &resp.text(), viewport, scale, wake);
        if resp.url == "about:srcdoc" {
            doc.base = referrer.clone();
        }
        doc.guest = place.around.first().is_some_and(|top| resp.url != "about:srcdoc" && net::reach(Some(top), &resp.url, false) != net::Reach::Own);
        if place.sealed {
            doc.sealed = Some(format!("sealed {:?}", std::time::SystemTime::now()));
        }
        let mut vm = Box::new(Vm::new());
        let at = Instant::now();
        let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let url = doc.url.clone();
        let mut web = Box::new(Web {
            doc,
            cb: Callbacks::default(),
            protos: None,
            wrappers: vec![],
            extras: FxMap::default(),
            lists: vec![],
            list_ids: HashMap::new(),
            selectors: HashMap::new(),
            sheets: HashMap::new(),
            css_names: FxMap::default(),
            decls: HashMap::new(),
            customs: HashSet::new(),
            observing: false,
            watching: false,
            slots: HashMap::new(),
            slot_hosts: vec![],
            blocking: VecDeque::new(),
            deferred: VecDeque::new(),
            ordered: VecDeque::new(),
            asyncs: vec![],
            parser_scripts: HashSet::new(),
            sync_scripts: HashSet::new(),
            current: None,
            write_at: None,
            head_wrote: None,
            imports: vec![],
            loading: HashSet::new(),
            module_errors: HashMap::new(),
            waiters: vec![],
            pending: HashMap::new(),
            live: HashMap::new(),
            place,
            kids: vec![],
            kids_seen: (0, (-1.0, -1.0), (0.0, 0.0), 0),
            kids_late: false,
            arrived: vec![],
            inbox: VecDeque::new(),
            outbox: vec![],
            closed: false,
            caret_on: true,
            next_id: 0,
            timers: vec![],
            frames: vec![],
            tasks: VecDeque::new(),
            frame_wanted: false,
            ticked: 0,
            last_frame: at,
            ready: 0,
            nav_times: [0.0; 5],
            seen_scroll: (0.0, 0.0),
            scrolled: vec![],
            image_waits: HashSet::new(),
            reporting: false,
            console: vec![],
            errors: 0,
            repaint: true,
            copied: None,
            files: vec![],
            soils: HashMap::new(),
            agreed: HashMap::new(),
            visible: true,
            has_focus: true,
            dialog: None,
            history: vec![HistEntry { url, state: Value::Null }],
            hist_at: 0,
            hist_base,
            traverse: None,
            referrer,
            epoch,
            pointer: Default::default(),
            fingers: Default::default(),
            full: Default::default(),
            print: Default::default(),
        });
        vm.data = Some(Box::new(WebRef(&mut *web)));
        vm.trace_data = trace;
        vm.hooks = crate::js::vm::Hooks { get: node::get_hook, set: node::set_hook, delete: node::delete_hook, keys: node::keys_hook, import: import_hook, missing: node::missing_hook };
        let mut p = Page { vm, web };
        p.install();
        for n in p.web.doc.dom.descendants(DOCUMENT) {
            if p.web.doc.dom.tag(n) == "script" {
                p.web.parser_scripts.insert(n);
                prepare_script(&mut p.vm, n, true);
            }
        }
        p
    }

    fn install(&mut self) {
        let vm = &mut *self.vm;
        let r = vm.hold(|vm| {
            let s = vm.object();
            node::install(vm, s);
            style::install(vm, s);
            sys::install(vm, s);
            canvas::install(vm, s);
            let f = vm.run_script(include_str!("web.js"), "oxide:web", 0)?;
            let g = vm.global;
            vm.call(&f, &U, &[s.into(), g.into()])
        });
        if let Err(e) = r {
            let s = e.obj().and_then(|o| o.plain(Key::stack)).map(|s| if let Value::Str(s) = s { s.to_string() } else { String::new() });
            panic!("web platform setup failed: {}", s.unwrap_or_else(|| vm.brief(&e)));
        }
    }

    pub fn doc(&mut self) -> &mut Doc {
        &mut self.web.doc
    }
    pub fn web(&mut self) -> &mut Web {
        &mut self.web
    }

    /// Runs script typed into the console.
    pub fn eval(&mut self, src: &str) -> Result<String, String> {
        let vm = &mut *self.vm;
        vm.set_budget(TASK_LIMIT);
        let r = vm.run_script(src, "console", 0);
        let out = vm.hold(|vm| match r {
            Ok(v) => Ok(match &v {
                Value::Str(s) => format!("\"{s}\""),
                v => describe(vm, v),
            }),
            Err(e) => Err(describe(vm, &e)),
        });
        checkpoint(vm);
        self.web.repaint = true;
        out
    }

    /// Whether anything but far-off timers is outstanding.
    pub fn busy(&self) -> bool {
        let w = &self.web;
        !w.doc.idle() || self.kids_busy() || w.ready < 2 || !w.tasks.is_empty() || w.timers.iter().any(|t| t.every.is_none() && t.due < Instant::now() + Duration::from_millis(1500))
    }
    pub fn loaded(&self) -> bool {
        self.web.ready == 2
    }

    /// When `tick` should run next, if nothing arrives from the network.
    pub fn next_wake(&self) -> Option<Instant> {
        let w = &self.web;
        if !w.tasks.is_empty() {
            return Some(Instant::now());
        }
        let frame = (!w.frames.is_empty() || w.frame_wanted || w.doc.motion.busy()).then(|| w.last_frame + FRAME);
        w.timers.iter().map(|t| t.due).chain(frame).chain(w.doc.css_limit()).chain(self.kids_due()).min()
    }

    /// Runs due work for at most about `budget`. True when the page may look different.
    pub fn tick(&mut self, budget: Duration) -> bool {
        let start = Instant::now();
        // Also what the pointer changed since the last tick, such as styles for `:hover`.
        let v0 = self.web.ticked;
        let mut changed = self.web.doc.pump();
        self.network();
        while self.web.ready >= 1 {
            let Some(p) = self.web.inbox.pop_front() else { break };
            self.deliver(p, None);
        }
        loop {
            let ran = self.scripts() | settle_imports(&mut self.vm) | self.one_task() | self.one_timer();
            self.milestones();
            if self.web.last_frame.elapsed() >= FRAME && (!self.web.frames.is_empty() || self.web.frame_wanted || self.web.doc.motion.busy()) {
                self.frame();
            }
            if !ran || start.elapsed() > budget {
                break;
            }
        }
        if !self.web.place.worker {
            self.run_kids(budget);
            self.web.watch_full();
        }
        if self.web.watching && (changed || self.web.doc.dom.version != v0) {
            self.web.frame_wanted = true;
        }
        self.vm.maybe_gc();
        changed |= std::mem::take(&mut self.web.repaint) || self.web.doc.dom.version != v0;
        self.web.ticked = self.web.doc.dom.version;
        changed
    }

    fn scripts(&mut self) -> bool {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        let ready = |vm: &mut Vm, s: &Script| if s.module { module_ready(vm, &s.url) } else { s.text.is_some() };
        let mut s = None;
        // A script that holds up the parser also holds up the ones after it in the markup.
        let at = w.blocking.front().map_or(NodeId::MAX, |s| s.node);
        for i in 0..w.asyncs.len() {
            let reached = w.asyncs[i].node < at || !w.parser_scripts.contains(&w.asyncs[i].node);
            if reached && ready(vm, &w.asyncs[i]) {
                s = Some(w.asyncs.remove(i));
                break;
            }
        }
        if s.is_none() && w.blocking.front().is_some_and(|s| ready(vm, s)) && !w.doc.css_blocked() {
            s = w.blocking.pop_front();
        }
        if s.is_none() && w.ready >= 1 && w.deferred.front().is_some_and(|s| ready(vm, s)) {
            s = w.deferred.pop_front();
        }
        if s.is_none() && w.ordered.front().is_some_and(|s| ready(vm, s)) {
            s = w.ordered.pop_front();
        }
        let Some(s) = s else { return false };
        if s.module { run_module(vm, s) } else { run_classic(vm, s) }
        true
    }

    fn one_task(&mut self) -> bool {
        let Some(f) = self.web.tasks.pop_front() else { return false };
        task(&mut self.vm, &f, &[]);
        true
    }

    fn one_timer(&mut self) -> bool {
        let w = &mut *self.web;
        let t = Instant::now();
        let Some(i) = (0..w.timers.len()).filter(|&i| w.timers[i].due <= t).min_by_key(|&i| (w.timers[i].due, w.timers[i].id)) else { return false };
        let (f, args) = (w.timers[i].f.clone(), w.timers[i].args.clone());
        match w.timers[i].every {
            Some(d) => w.timers[i].due = t + d,
            None => {
                w.timers.swap_remove(i);
            }
        }
        task(&mut self.vm, &f, &args);
        true
    }

    /// Document lifecycle: `DOMContentLoaded`, then `load`.
    fn milestones(&mut self) {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        let doc = |vm: &mut Vm| node::wrap(vm, DOCUMENT);
        if w.ready == 0 && w.blocking.is_empty() {
            w.ready = 1;
            w.nav_times[0] = now(vm);
            let d = doc(vm);
            fire(vm, d, "readystatechange", "Event", &[]);
            checkpoint(vm);
        }
        if w.ready == 1 && w.nav_times[2] == 0.0 && w.deferred.is_empty() {
            w.nav_times[1] = now(vm);
            let d = doc(vm);
            fire(vm, d, "DOMContentLoaded", "Event", &[("bubbles", true.into())]);
            checkpoint(vm);
            w.nav_times[2] = now(vm).max(0.1);
            w.repaint = true;
        }
        if w.ready == 1 && w.nav_times[2] > 0.0 {
            let fetches = w.pending.values().filter(|p| matches!(p, Pending::Fetch(_))).count();
            if w.asyncs.is_empty() && w.ordered.is_empty() && w.doc.tree.is_none() {
                // Images are only discovered by layout.
                w.doc.update_layout();
            }
            if w.asyncs.is_empty() && w.ordered.is_empty() && w.doc.in_flight() <= fetches && w.kids_loaded() {
                w.ready = 2;
                w.nav_times[3] = now(vm);
                let (d, g) = (doc(vm), Value::Obj(vm.global));
                fire(vm, d, "readystatechange", "Event", &[]);
                fire(vm, g.clone(), "load", "Event", &[]);
                w.nav_times[4] = now(vm);
                fire(vm, g, "pageshow", "PageTransitionEvent", &[]);
                checkpoint(vm);
                if w.doc.scroll == (0.0, 0.0) && w.doc.url.contains('#') {
                    let u = w.doc.url.clone();
                    w.doc.scroll_to_fragment(&u);
                }
                if w.late_print() {
                    // First the page is shown.
                    let due = Instant::now() + Duration::from_millis(100);
                    w.timers.push(Timer { id: 0, f: w.cb.print.clone(), args: vec![], due, every: None });
                }
            }
        }
    }

    fn network(&mut self) {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        for (id, resp) in std::mem::take(&mut w.doc.net_done) {
            match w.pending.remove(&id) {
                Some(Pending::Script) => {
                    let text = Some(resp.ok().then(|| resp.text()));
                    let all = w.blocking.iter_mut().chain(&mut w.deferred).chain(&mut w.ordered).chain(&mut w.asyncs);
                    for s in all.filter(|s| s.req == id) {
                        s.text = text.clone();
                    }
                }
                Some(Pending::Module(url)) => {
                    w.loading.remove(&url);
                    if resp.ok() {
                        let json = resp.header("content-type").is_some_and(|c| c.contains("json"));
                        vm.hold(|vm| {
                            if json {
                                match vm.json_parse(&JsStr::new(&resp.text())).and_then(|v| vm.add_value_module(&url, v)) {
                                    Ok(id) => drop(vm.module_map.insert(url.clone(), id)),
                                    Err(e) => drop(web(vm).module_errors.insert(url.clone(), e)),
                                }
                            } else {
                                add_module(vm, &url, &url, &resp.text());
                            }
                        });
                    }
                }
                Some(Pending::Fetch(f)) => {
                    let a = vm.hold(|vm| sys::response_args(vm, resp));
                    task(vm, &f, &a);
                }
                Some(Pending::Kid) => w.arrived.push((id, resp)),
                None => {}
            }
        }
        for (id, ev) in std::mem::take(&mut w.doc.live_done) {
            let over = matches!(ev, Live::Close { .. } | Live::Failed(_));
            let Some(f) = w.live.get(&id).map(|l| l.0.clone()) else { continue };
            let args = vm.hold(|vm| -> Vec<Value> {
                match ev {
                    Live::Open(p) => vec!["open".into(), p.into()],
                    Live::Text(t) => vec!["message".into(), t.into()],
                    Live::Binary(b) => vec!["message".into(), vm.typed(TA::U8, b)],
                    Live::Event { name, data, id } => vec!["event".into(), name.into(), data.into(), id.into()],
                    Live::Lost => vec!["lost".into()],
                    Live::Post(p) => {
                        let b: Vec<Value> = p.bytes.into_iter().map(|b| vm.typed(TA::U8, b)).collect();
                        vec!["post".into(), p.text.into(), vm.array(b).into()]
                    }
                    Live::Fault(e) => vec!["fault".into(), e.into()],
                    Live::Log(k, t) => {
                        log(vm, &k, t);
                        vec![]
                    }
                    Live::Close { code, reason } => vec!["close".into(), Value::Num(code as f64), reason.into()],
                    Live::Failed(e) => {
                        log(vm, "error", e);
                        vec!["failed".into()]
                    }
                }
            });
            if over {
                w.live.remove(&id);
            }
            if !args.is_empty() {
                task(vm, &f, &args);
            }
        }
        if std::mem::take(&mut w.doc.loaded_fonts) > 0 {
            let f = w.cb.fonts.clone();
            task(&mut self.vm, &f, &[]);
        }
        let images: HashMap<String, bool> = std::mem::take(&mut w.doc.loaded_images).into_iter().collect();
        if !images.is_empty() {
            let vw = w.doc.viewport.0;
            let mut els: Vec<NodeId> = w.image_waits.iter().copied().collect();
            els.extend(connected(w, "img"));
            els.sort();
            els.dedup();
            for n in els {
                let Some(src) = crate::page::image_src(&w.doc.dom, n, vw) else { continue };
                let src = if src.starts_with("data:") { src } else { w.doc.resolve(&src) };
                if let Some(ok) = images.get(&src) {
                    w.image_waits.remove(&n);
                    let el = node::wrap(&mut self.vm, n);
                    fire(&mut self.vm, el, if *ok { "load" } else { "error" }, "Event", &[]);
                    checkpoint(&mut self.vm);
                }
            }
        }
        for (n, ok) in std::mem::take(&mut w.doc.loaded_links) {
            if w.doc.dom.is_connected(n) {
                let el = node::wrap(&mut self.vm, n);
                fire(&mut self.vm, el, if ok { "load" } else { "error" }, "Event", &[]);
                checkpoint(&mut self.vm);
            }
        }
    }

    /// One rendering opportunity: scroll events, animation callbacks, layout observers.
    pub fn frame(&mut self) {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        w.last_frame = Instant::now();
        w.frame_wanted = false;
        if w.doc.scroll != w.seen_scroll {
            w.seen_scroll = w.doc.scroll;
            let d = node::wrap(vm, DOCUMENT);
            fire(vm, d, "scroll", "Event", &[("bubbles", true.into())]);
            checkpoint(vm);
        }
        for n in std::mem::take(&mut w.scrolled) {
            let e = node::wrap(vm, n);
            fire(vm, e, "scroll", "Event", &[]);
            checkpoint(vm);
        }
        if w.doc.motion.busy() {
            w.repaint |= w.doc.animate();
            for e in std::mem::take(&mut w.doc.motion.events) {
                if e.kind.contains("tion") {
                    let (class, key) = if e.kind.starts_with('t') { ("TransitionEvent", "propertyName") } else { ("AnimationEvent", "animationName") };
                    let el = node::wrap(vm, e.target.0);
                    let pseudo = ["", "::before", "::after"][e.target.1 as usize];
                    fire(vm, el, e.kind, class, &[("bubbles", true.into()), (key, (&*e.name).into()), ("elapsedTime", Value::Num(e.elapsed as f64)), ("pseudoElement", pseudo.into())]);
                    checkpoint(vm);
                }
                if matches!(e.kind, "finish" | "transitionend" | "animationend" | "transitioncancel" | "animationcancel") {
                    let f = w.cb.motion.clone();
                    task(vm, &f, &[Value::Num(e.id as f64), (!e.kind.ends_with("cancel")).into()]);
                }
            }
        }
        let ts = Value::Num(now(vm));
        for (_, f) in std::mem::take(&mut w.frames) {
            // The rest of the list is only held here.
            vm.roots.push(f);
        }
        let n = vm.roots.len();
        for i in 0..n {
            let f = vm.roots[i].clone();
            task(vm, &f, &[ts.clone()]);
        }
        vm.roots.clear();
        if w.watching {
            w.doc.update_layout();
            let f = w.cb.observers.clone();
            vm.set_budget(TASK_LIMIT);
            match vm.call(&f, &U, &[]) {
                Ok(v) => w.watching = v.truthy(),
                Err(e) => report(vm, e),
            }
            checkpoint(vm);
        }
        w.frame_wanted |= w.doc.motion.busy();
    }

    pub fn set_viewport(&mut self, width: f32, height: f32, scale: f32) {
        if self.web.doc.viewport == (width, height) && self.web.doc.scale == scale {
            return;
        }
        self.web.doc.set_viewport(width, height, scale);
        // Media queries of scripts are looked at in the next frame.
        (self.web.frame_wanted, self.web.watching) = (true, true);
        let g = Value::Obj(self.vm.global);
        fire(&mut self.vm, g, "resize", "Event", &[]);
        checkpoint(&mut self.vm);
    }

    /// The browser is light or dark now: styles are computed again, and script hears of it.
    pub fn look(&mut self) {
        self.web.doc.look();
        (self.web.frame_wanted, self.web.watching) = (true, true);
        for k in &mut self.web.kids {
            k.look();
        }
    }

    /// Moves within this document's history. False when the entry belongs to another document.
    pub fn traverse(&mut self, by: i32) -> bool {
        let w = &mut *self.web;
        let to = w.hist_at as i32 + by;
        if to < 0 || to as usize >= w.history.len() {
            return false;
        }
        w.hist_at = to as usize;
        let (url, state) = (w.history[w.hist_at].url.clone(), w.history[w.hist_at].state.clone());
        let old = std::mem::replace(&mut w.doc.url, url.clone());
        let hash = old != url && old.split('#').next() == url.split('#').next();
        if hash {
            w.doc.scroll_to_fragment(&url);
        }
        let f = w.cb.navigated.clone();
        task(&mut self.vm, &f, &[state, old.into(), url.into(), hash.into()]);
        self.web.repaint = true;
        true
    }

    /// `beforeunload`/`pagehide` before the document goes away.
    pub fn unload(&mut self) {
        let g = Value::Obj(self.vm.global);
        for t in ["pagehide", "unload"] {
            fire(&mut self.vm, g.clone(), t, "PageTransitionEvent", &[]);
        }
        checkpoint(&mut self.vm);
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        self.vm.data = None;
    }
}

const FRAME: Duration = Duration::from_millis(16);
