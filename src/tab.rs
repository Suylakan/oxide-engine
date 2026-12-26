//! One tab: a thread that owns the page and its engine. It receives input from the
//! window, runs the page and sends finished frames back, so that a busy page never
//! blocks the window or other tabs.

pub mod touch;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::dom::{DOCUMENT, NodeId};
use crate::downloads;
use crate::net::{self, Request, Response};
use crate::page::Nav;
use crate::paint::ScaleCache;
use crate::profile;
use crate::style::Cursor;
use crate::web::Page;
use crate::web::input::{Mods, Pointer};
use crate::web::touch::Phase;
use crate::win::Printer;

pub struct Key {
    pub down: bool,
    pub key: String,
    pub code: String,
    pub text: String,
    pub repeat: bool,
    pub mods: Mods,
}

pub enum Cmd {
    Wake,
    Open(String),
    Load(Request),
    Loaded(u32, Response),
    Reload,
    Stop,
    Traverse(i32),
    Pointer(Pointer, f32, f32, i32, Mods),
    Wheel(f32, f32, f32, f32, Mods),
    /// A finger with its number, where it is, and when. `touch::ALL`: no finger is there any more.
    Touch(Phase, u64, f32, f32, Mods, Instant),
    Key(Key),
    ScrollTo(f32),
    /// Size in device pixels and device pixels per CSS pixel.
    View(u32, u32, f32),
    Active { visible: bool, focused: bool },
    Buffer(Pixmap),
    Choose(NodeId, NodeId),
    Find(String, i32),
    Eval(String),
    Answer(Option<String>),
    /// The history of a tab that is there again, and where in it to begin.
    Restore(Vec<String>, usize),
    /// Saves what is at an address, where the user says.
    Fetch(String),
    /// The user wants to save the page, maybe as it is printed; and then where, and how (`save::KINDS`).
    Save(bool),
    Keep(std::path::PathBuf, usize),
    /// What came of it: the name that the page gave, and whether the user did it and is to be asked.
    File(Response, String, bool, bool),
    /// The browser is light or dark now, or its settings changed.
    Look,
    /// The page fills the screen, or no longer does.
    Full(bool),
    Print,
    /// The printer that the user chose.
    Printer(Option<Printer>),
    Close,
}

/// What a right click landed on.
#[derive(Default, Debug)]
pub struct Target {
    pub link: Option<String>,
    pub image: Option<String>,
    pub selection: String,
    pub field: bool,
}

pub enum Event {
    /// Pixels, scroll offset, document height and viewport height in CSS pixels.
    Frame(Pixmap, f32, f32, f32),
    /// `own`: written by the browser because the site gave nothing to show.
    Page { url: String, title: String, loading: bool, back: bool, forward: bool, own: bool },
    /// Addresses of the history and which of them is shown.
    Trail(Vec<String>, usize),
    Icon(Option<Pixmap>),
    Hover(Option<String>, Cursor),
    Console(Vec<(String, String)>),
    Open(Request, bool),
    Copied(String),
    Options { select: NodeId, x: f32, y: f32, w: f32, items: Vec<(NodeId, String)>, at: Option<usize> },
    Dialog { kind: String, message: String, value: String },
    Found(usize, usize),
    Menu(f32, f32, Target),
    /// The page does not want the two fingers that are on it.
    Pinch,
    Status(String),
    /// A file wants to know where to go: its number in the list of downloads, and its name.
    Place(u64, String),
    /// The page can be saved under this name.
    Save(String),
    /// The answer: where, and how.
    Keep(std::path::PathBuf, usize),
    /// The list of downloads changed.
    Files,
    /// The tab was opened for something that is no page.
    Spent,
    /// Another document took the place of the one before.
    Fresh,
    /// The page wants the whole screen, or gives it back.
    Full(bool),
    /// The page waits for a printer, maybe with paper that lies on its side.
    Print(Option<bool>),
    /// The answer.
    Printer(Option<Printer>),
    /// Another copy of the browser was started with these addresses.
    Opened(Vec<String>),
}
pub type Emit = Arc<dyn Fn(u64, Event) + Send + Sync>;

/// How a loaded document enters the session history.
enum Commit {
    Push,
    Replace,
    At(usize),
}

/// What happens to files that a page sends without the user having done anything.
#[derive(Clone, Copy, PartialEq)]
enum Unasked {
    Take,
    Ask,
    Refuse,
}

struct Worker {
    id: u64,
    tx: Sender<Cmd>,
    rx: Rc<Receiver<Cmd>>,
    /// Commands put aside while a dialog was open.
    held: Rc<RefCell<VecDeque<Cmd>>>,
    closing: Rc<Cell<bool>>,
    /// Whether a page asked for a printer since the user did something.
    printed: Rc<Cell<bool>>,
    emit: Emit,
    page: Option<Page>,
    view: (u32, u32, f32),
    visible: bool,
    focused: bool,
    /// Session history around the current document's own entries.
    before: Vec<String>,
    after: Vec<String>,
    loads: u32,
    loading: Option<Commit>,
    /// Its address.
    wanted: String,
    /// Whether the user caused that load.
    by_user: bool,
    /// Whether what is loading was asked for in the interface of the browser. A page that is
    /// about to be left cannot put something else in its place.
    chosen: bool,
    unasked: Unasked,
    /// Actions of the user that already led to a file in a frame.
    framed: Vec<Instant>,
    /// Address of the document that is there or being made.
    at: String,
    /// The address and the reason of a crash that is still to be shown.
    crashed: Option<(String, &'static str)>,
    /// Address the user asked for, shown until its document arrives.
    asked: Option<String>,
    settled: bool,
    refresh: Option<(Instant, String)>,
    buffers: Vec<Pixmap>,
    out: usize,
    dirty: bool,
    painted: Instant,
    shown: bool,
    cost: Duration,
    blink: Instant,
    caret_on: bool,
    glide: Option<(f32, f32, f32, f32)>,
    glided: Instant,
    touch: touch::Gesture,
    sent: (String, String, bool, bool, bool, bool),
    /// What the window knows of the history: its length, the place in it and the address there.
    trail: (usize, usize, String),
    /// The page is a notice of the browser.
    own: bool,
    /// It only shows a picture or a text.
    wrapped: bool,
    title: (u64, String),
    hover: (Option<String>, Cursor),
    ticked: Instant,
}

/// `done` is dropped when the tab has closed its page.
pub fn spawn(id: u64, view: (u32, u32, f32), emit: Emit, done: Option<Sender<()>>, private: bool) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let own = tx.clone();
    let tell = emit.clone();
    let started = std::thread::Builder::new()
        .name(format!("tab {id}"))
        .stack_size(crate::js::STACK)
        .spawn(move || {
            crate::alloc::retire_at_exit();
            crate::web::sys::SESSION.set(id + 1);
            net::enter(net::Context { private, guest: false });
            let now = Instant::now();
            let mut w = Worker {
                id,
                tx: own,
                rx: Rc::new(rx),
                held: Rc::default(),
                closing: Rc::default(),
                printed: Rc::default(),
                emit,
                page: None,
                view,
                visible: true,
                focused: true,
                before: vec![],
                after: vec![],
                loads: 0,
                loading: None,
                wanted: String::new(),
                by_user: true,
                chosen: false,
                unasked: Unasked::Take,
                framed: vec![],
                at: String::new(),
                crashed: None,
                asked: None,
                settled: false,
                refresh: None,
                buffers: vec![],
                out: 0,
                dirty: true,
                painted: now,
                shown: false,
                cost: Duration::ZERO,
                blink: now,
                caret_on: true,
                glide: None,
                glided: now,
                touch: Default::default(),
                sent: Default::default(),
                trail: Default::default(),
                own: false,
                wrapped: false,
                title: Default::default(),
                hover: (None, Cursor::Auto),
                ticked: now,
            };
            let mut tries = 0;
            while let Err(why) = catch_unwind(AssertUnwindSafe(|| w.run())) {
                // Again while showing the notice: what is left belongs to nobody.
                if w.crashed.is_some() {
                    tries += 1;
                    crate::alloc::set_used(0);
                    if tries > 3 {
                        break;
                    }
                } else {
                    tries = 0;
                }
                let mut page = w.page.take();
                let url = page.as_mut().map_or(w.at.clone(), |p| p.doc().url.clone());
                let why = if why.is::<crate::limits::OutOfMemory>() {
                    // Stopped at a safe place, and only giving it all back helps.
                    let _ = catch_unwind(AssertUnwindSafe(|| drop(page)));
                    "Bu sayfa bir sekmenin kullanabileceğinden fazla bellek istedi."
                } else {
                    // The page's state is unusable now; leak it rather than risk another panic.
                    std::mem::forget(page);
                    "Bu sayfa gösterilirken motorda bir hata oluştu."
                };
                w.crashed.get_or_insert((url, why));
            }
            drop(done);
            crate::web::sys::end_session(id + 1);
        });
    if started.is_err() {
        tell(id, Event::Page { url: String::new(), title: "Sekme açılamadı".into(), loading: false, back: false, forward: false, own: true });
    }
    tx
}

impl Worker {
    fn send(&self, e: Event) {
        (self.emit)(self.id, e);
    }

    fn run(&mut self) {
        // Nothing else may come for long after a crash.
        if let Some((url, why)) = self.crashed.clone() {
            self.loads += 1;
            self.loading = Some(Commit::Replace);
            self.commit(net::notice(&url, "Sekme çöktü", why));
            self.step();
            self.paint();
            self.crashed = None;
        }
        loop {
            let wait = self.wait();
            let mut next = self.held.borrow_mut().pop_front();
            if next.is_none() {
                next = match if wait.is_zero() { self.rx.try_recv().map_err(|_| RecvTimeoutError::Timeout) } else { self.rx.recv_timeout(wait) } {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
            }
            while let Some(c) = next {
                let mut c = c;
                next = self.rx.try_recv().ok();
                // Only the latest of queued moves matters; wheel steps add up.
                match (&mut c, &mut next) {
                    (Cmd::Pointer(Pointer::Move, ..), Some(Cmd::Pointer(Pointer::Move, ..))) => continue,
                    (Cmd::Wheel(_, _, dx, dy, _), Some(Cmd::Wheel(_, _, ex, ey, _))) => {
                        *ex += *dx;
                        *ey += *dy;
                        continue;
                    }
                    (Cmd::Touch(Phase::Move, a, ..), Some(Cmd::Touch(Phase::Move, b, ..))) if a == b => continue,
                    _ => {}
                }
                if matches!(c, Cmd::Close) || self.closing.get() {
                    if let Some(p) = &mut self.page {
                        self.closing.set(true);
                        p.unload();
                    }
                    return;
                }
                self.command(c);
            }
            self.step();
            self.paint();
        }
    }

    /// Time until something has to be done without a command.
    fn wait(&mut self) -> Duration {
        let now = Instant::now();
        let mut at = now + Duration::from_secs(3600);
        let Some(p) = &self.page else { return Duration::from_secs(3600) };
        if let Some(t) = p.next_wake() {
            // Pages in the background get their timers once a second.
            at = at.min(if self.visible || !p.loaded() { t } else { t.max(self.ticked + Duration::from_secs(1)) });
        }
        if self.glide.is_some() {
            at = at.min(self.glided + Duration::from_millis(12));
        }
        if let Some(t) = self.touch.due() {
            at = at.min(t);
        }
        if let Some((t, _)) = &self.refresh {
            at = at.min(*t);
        }
        if self.visible && self.dirty && self.out < 2 {
            at = at.min(self.due());
        }
        if self.visible && self.focused && self.page.as_mut().is_some_and(|p| p.active().doc().focused_field().is_some()) {
            at = at.min(self.blink + Duration::from_millis(530));
        }
        at.saturating_duration_since(now)
    }

    fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Wake | Cmd::Answer(_) | Cmd::Close => {}
            Cmd::Open(u) => {
                let r = Request::get(&net::normalize_input(&u), "text/html,application/xhtml+xml,*/*;q=0.8");
                let url = r.url.clone();
                self.load(r, self.next(), true);
                (self.asked, self.chosen) = (Some(url), true);
            }
            Cmd::Load(r) => {
                self.load(r, self.next(), true);
                self.chosen = true;
            }
            Cmd::Restore(mut urls, at) => {
                self.after = urls.split_off((at + 1).min(urls.len()));
                self.at = urls.pop().unwrap_or_default();
                self.before = urls;
                let r = Request::get(&self.at, "text/html,application/xhtml+xml,*/*;q=0.8");
                let url = r.url.clone();
                // Nobody clicked anything, so a file has to ask.
                self.load(r, Commit::At(self.before.len()), false);
                (self.asked, self.chosen) = (Some(url), true);
            }
            Cmd::Fetch(u) => {
                let from = self.page.as_mut().map(|p| (p.doc().may_load(&u), p.doc().initiator()));
                if let Some((true, from)) = from {
                    self.fetch(Request { from, save: Some(String::new()), ..Request::get(&u, "*/*") }, true, true);
                }
            }
            Cmd::File(r, name, by_user, ask) => match (r.ok(), &r.error) {
                (true, None) => self.download(r, &name, by_user, ask),
                (_, e) => self.send(Event::Status(format!("İndirilemedi: {}", e.clone().unwrap_or_else(|| format!("sunucu {} yanıtını verdi", r.status))))),
            },
            Cmd::Print => {
                self.printed.set(false);
                if let Some(p) = &mut self.page {
                    p.print(None);
                    self.say_printed();
                }
            }
            Cmd::Printer(_) => {}
            Cmd::Save(true) => {
                let Some(d) = self.page.as_mut().map(|p| p.doc()) else { return };
                let title: String = d.title().chars().map(|c| if matches!(c, '/' | '\\') { '-' } else { c }).collect();
                let name = net::file_name(&Response::default(), &format!("{}.pdf", if title.trim().is_empty() { "sayfa" } else { title.trim() }));
                self.send(Event::Save(name));
            }
            Cmd::Save(false) => {
                let Some(d) = self.page.as_mut().map(|p| p.doc()) else { return };
                if self.own || crate::source::address(&d.url).is_none() {
                    return self.send(Event::Status("Bu sayfa kaydedilemez.".into()));
                }
                if self.wrapped {
                    let u = d.url.clone();
                    return self.command(Cmd::Fetch(u));
                }
                let title: String = d.title().chars().map(|c| if matches!(c, '/' | '\\') { '-' } else { c }).collect();
                let title = if title.trim().is_empty() { net::host_of(&d.url).unwrap_or("sayfa".into()) } else { title };
                let name = net::file_name(&Response { url: d.url.clone(), ..Default::default() }, &format!("{}.html", title.trim()));
                self.send(Event::Save(name));
            }
            Cmd::Keep(path, crate::save::PDF) => {
                let Some(p) = &mut self.page else { return };
                p.print(Some(crate::page::print::Output::Pdf(path.clone())));
                match p.take_printed() {
                    Some(Ok(n)) => self.send(Event::Status(format!("{n} sayfa kaydedildi: {}", path.display()))),
                    r => self.send(Event::Status(format!("Sayfa kaydedilemedi: {}", r.and_then(|r| r.err()).unwrap_or_default()))),
                }
            }
            Cmd::Keep(path, how) => {
                let Some(p) = &mut self.page else { return };
                let (draft, url, emit, id, who) = ((how < 2).then(|| p.draft()), p.doc().url.clone(), self.emit.clone(), self.id, net::context());
                self.send(Event::Status("Sayfa kaydediliyor…".into()));
                std::thread::spawn(move || {
                    net::enter(who);
                    let r = match draft {
                        Some(d) => crate::save::write(&d, &path, how == 1),
                        None => crate::save::write_source(&url, &path),
                    };
                    emit(id, Event::Status(match r {
                        Ok(0) => format!("Sayfa kaydedildi: {}", path.display()),
                        Ok(n) => format!("Sayfa kaydedildi: {} ({n} parçası alınamadı)", path.display()),
                        Err(e) => format!("Sayfa kaydedilemedi: {e}"),
                    }));
                });
            }
            Cmd::Look => {
                if let Some(p) = &mut self.page {
                    p.look();
                    self.dirty = true;
                }
            }
            Cmd::Loaded(id, r) if id == self.loads => self.commit(r),
            Cmd::Loaded(..) => {}
            Cmd::Reload => {
                self.reload(true);
                self.chosen = true;
            }
            Cmd::Stop => {
                self.loads += 1;
                self.asked = None;
                if self.page.is_none() && self.loading.is_some() {
                    return self.commit(net::notice(&self.wanted.clone(), "Yükleme durduruldu", "Sayfa açılmadan durduruldu. Yeniden yüklemek için F5'e bas."));
                }
                self.loading = None;
            }
            Cmd::Traverse(by) => {
                let n = self.loads;
                self.traverse(by, true);
                self.chosen |= self.loads != n;
            }
            Cmd::View(w, h, s) => {
                if self.view != (w, h, s) {
                    self.view = (w, h, s);
                    self.dirty = true;
                    if let Some(p) = &mut self.page {
                        p.set_viewport(w as f32 / s, h as f32 / s, s);
                    }
                }
            }
            Cmd::Full(on) => {
                self.dirty = true;
                if let Some(p) = &mut self.page {
                    p.set_full(on);
                }
            }
            Cmd::Active { visible, focused } => {
                self.dirty |= visible && !self.visible;
                (self.visible, self.focused) = (visible, focused);
                if let Some(p) = &mut self.page {
                    p.set_active(visible, focused);
                }
                self.show_caret();
            }
            Cmd::Buffer(b) => {
                self.out = self.out.saturating_sub(1);
                self.buffers.truncate(1);
                self.buffers.push(b);
            }
            c => self.input(c),
        }
    }

    fn show_caret(&mut self) {
        self.blink = Instant::now();
        self.caret_on = true;
        if let Some(p) = &mut self.page {
            p.show_caret(true);
        }
        self.dirty = true;
    }

    fn input(&mut self, c: Cmd) {
        let Some(p) = &mut self.page else { return };
        if matches!(c, Cmd::Pointer(Pointer::Down, ..) | Cmd::Key(_) | Cmd::Choose(..)) {
            self.printed.set(false);
        }
        match c {
            Cmd::Pointer(kind, x, y, button, m) => {
                let canceled = p.pointer(kind, x, y, button, m);
                let hit = p.hovered().0.doc().dom.hovered;
                match (kind, button) {
                    (Pointer::Down, 0) if !canceled => {
                        self.show_caret();
                        if let Some(h) = hit {
                            self.open_select(h);
                        }
                    }
                    (Pointer::Up, 2) if !canceled => {
                        if let Some(h) = hit {
                            self.open_menu(h, x, y);
                        }
                    }
                    _ => {}
                }
                self.report_hover(x, y);
            }
            Cmd::Wheel(x, y, dx, dy, m) => {
                if p.wheel(x, y, dx, dy, m) {
                    let (rx, ry) = self.glide.filter(|g| g.2 * dx >= 0.0 && g.3 * dy >= 0.0).map_or((0.0, 0.0), |g| (g.2, g.3));
                    self.glide = Some((x, y, rx + dx, ry + dy));
                }
            }
            Cmd::Touch(phase, id, x, y, m, at) => self.touch(phase, id, x, y, m, at),
            Cmd::ScrollTo(y) => {
                self.touch.stop();
                self.glide = None;
                let now = p.doc().scroll.1;
                p.scroll_by(None, 0.0, y - now);
                self.dirty = true;
            }
            Cmd::Key(k) => self.key(k),
            Cmd::Choose(s, o) => {
                p.acted();
                // The page may have changed, or be another one, since it showed the list.
                let p = p.active();
                let d = p.doc();
                if d.listed.take() == Some(s) && d.dom.is_connected(s) && d.dom.enabled_options(s).contains(&o) {
                    p.choose(s, o);
                }
            }
            Cmd::Find(q, step) => {
                let (at, n) = p.doc().find(&q, step);
                self.dirty = true;
                self.send(Event::Found(at, n));
            }
            Cmd::Eval(src) => {
                let r = match p.eval(&src) {
                    Ok(v) => ("result".to_string(), v),
                    Err(e) => ("error".to_string(), e),
                };
                self.flush_console();
                self.send(Event::Console(vec![r]));
            }
            _ => {}
        }
    }

    /// Asks for the menu of what is at a point.
    fn open_menu(&mut self, h: NodeId, x: f32, y: f32) {
        let Some(p) = &mut self.page else { return };
        let d = p.hovered().0.doc();
        let image = d.dom.closest(h, |e| e.tag == "img").and_then(|i| crate::page::image_src(&d.dom, i, d.viewport.0)).map(|u| d.resolve(&u)).filter(|u| !u.starts_with("data:"));
        let t = Target { link: d.link_at(h).map(|l| l.1).filter(|u| !u.starts_with("javascript:")), image, selection: d.selected_text(), field: d.focused_field() == Some(h) };
        self.send(Event::Menu(x, y, t));
    }

    fn open_select(&mut self, hit: NodeId) {
        let Some(p) = &mut self.page else { return };
        let (p, ox, oy) = p.hovered();
        let d = p.doc();
        let Some(s) = d.dom.closest(hit, |e| e.tag == "select" && e.attr("multiple").is_none()).filter(|&s| !d.dom.disabled(s)) else { return };
        let Some((b, x, y)) = d.field_box(s) else { return };
        d.listed = Some(s);
        let opts = d.dom.enabled_options(s);
        let at = d.dom.selected_option(s).and_then(|o| opts.iter().position(|x| *x == o));
        let items = opts.into_iter().map(|o| (o, d.dom.option_value_text(o))).collect();
        self.send(Event::Options { select: s, x: x + ox, y: y + oy + b.h, w: b.w, items, at });
    }

    fn report_hover(&mut self, x: f32, y: f32) {
        let Some(p) = &mut self.page else { return };
        let (p, ox, oy) = p.hovered();
        let d = p.doc();
        let hit = d.dom.hovered;
        let link = hit.and_then(|h| d.link_at(h)).map(|l| l.1);
        let cursor = d.cursor(hit, x - ox, y - oy);
        if self.hover.0 != link || self.hover.1 != cursor {
            self.hover = (link.clone(), cursor);
            self.send(Event::Hover(link, cursor));
        }
    }

    fn key(&mut self, k: Key) {
        let Some(p) = &mut self.page else { return };
        let used = p.key(k.down, &k.key, &k.code, &k.text, k.repeat, k.mods);
        if !k.down {
            return;
        }
        self.show_caret();
        if used {
            return;
        }
        let p = self.page.as_mut().unwrap().active();
        let (ctrl, shift, alt) = k.mods;
        if ctrl && !alt {
            match k.key.to_lowercase().as_str() {
                "a" => p.select_all(),
                k @ ("c" | "x") => {
                    if let Some(s) = p.copy(k == "x") {
                        (self.emit)(self.id, Event::Copied(s));
                    }
                }
                "v" => {
                    if let Ok(s) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                        p.paste(&s);
                    }
                }
                _ => {}
            }
        }
        let (h, all) = (p.doc().viewport.1, 1e7);
        let dy = match k.key.as_str() {
            "ArrowDown" if ctrl => all,
            "ArrowUp" if ctrl => -all,
            "ArrowDown" => 60.0,
            "ArrowUp" => -60.0,
            "PageDown" => h * 0.88,
            "PageUp" => -h * 0.88,
            " " if !ctrl => if shift { -h * 0.88 } else { h * 0.88 },
            "Home" => -all,
            "End" => all,
            "ArrowLeft" | "ArrowRight" if !alt => {
                p.scroll_by(None, if k.key == "ArrowLeft" { -60.0 } else { 60.0 }, 0.0);
                return;
            }
            _ => return,
        };
        if dy.abs() == all || p.web().embedded() {
            p.scroll_by(None, 0.0, dy);
        } else {
            let (vw, vh) = p.doc().viewport;
            let rest = self.glide.map_or(0.0, |g| g.3);
            self.glide = Some((vw * 0.5, vh * 0.5, 0.0, rest + dy));
        }
    }

    // ───────────────────────── navigation ─────────────────────────

    /// How what the user opens now enters the history.
    fn next(&self) -> Commit {
        if self.page.is_some() || !self.at.is_empty() { Commit::Push } else { Commit::Replace }
    }

    /// Gets something that is to be saved and leaves the page as it is.
    fn fetch(&mut self, mut req: Request, by_user: bool, ask: bool) {
        req.top = true;
        let (tx, name) = (self.tx.clone(), req.save.clone().unwrap_or_default());
        net::spawn(move || {
            let _ = tx.send(Cmd::File(net::load_document(&req), name, by_user, ask));
        });
    }

    fn load(&mut self, mut req: Request, how: Commit, by_user: bool) {
        if !by_user && self.chosen && self.loading.is_some() {
            return;
        }
        self.chosen = false;
        req.top = true;
        self.by_user = by_user;
        if by_user {
            self.unasked = Unasked::Take;
        }
        self.loads += 1;
        self.loading = Some(how);
        self.wanted.clone_from(&req.url);
        self.asked = None;
        self.refresh = None;
        let (id, tx) = (self.loads, self.tx.clone());
        net::spawn(move || {
            let _ = tx.send(Cmd::Loaded(id, net::load_document(&req)));
        });
    }

    /// All history entries and the index of the current one.
    fn entries(&mut self) -> (Vec<String>, usize) {
        let mut v = self.before.clone();
        let mut at = v.len();
        if let Some(p) = &mut self.page {
            let w = p.web();
            at += w.hist_at;
            v.extend(w.history.iter().map(|h| h.url.clone()));
        } else if !self.at.is_empty() {
            v.push(self.at.clone());
        }
        v.extend(self.after.iter().cloned());
        (v, at)
    }

    fn reload(&mut self, by_user: bool) {
        if let Some(p) = &mut self.page {
            let u = p.doc().url.clone();
            self.load(Request::get(&u, "text/html,application/xhtml+xml,*/*;q=0.8"), Commit::Replace, by_user);
        }
    }

    fn traverse(&mut self, by: i32, by_user: bool) {
        let (v, at) = self.entries();
        let to = at as i64 + by as i64;
        if to < 0 || to >= v.len() as i64 {
            return;
        }
        if by != 0 && self.page.as_mut().is_some_and(|p| p.traverse(by)) {
            self.dirty = true;
            return;
        }
        // Only leaving the document uses up what the user did.
        let by_user = by_user || self.page.as_mut().is_some_and(|p| p.take_gesture());
        if by == 0 {
            return self.reload(by_user);
        }
        let to = to as usize;
        self.load(Request::get(&v[to], "text/html,application/xhtml+xml,*/*;q=0.8"), Commit::At(to), by_user);
    }

    /// Saves a file. A page may send one by itself; for more of them the user is asked.
    /// `hint` is the name that the page gives, and `ask` says that the user chooses the place.
    fn download(&mut self, mut r: Response, hint: &str, by_user: bool, ask: bool) {
        let name = net::file_name(&r, hint);
        if !by_user {
            let ok = match self.unasked {
                Unasked::Take => true,
                Unasked::Ask => self.dialogs()("confirm", &format!("{} bir dosya daha indirmek istiyor:\n{name}\n\nİndirilsin mi?", net::origin_of(&r.url)), "").is_some(),
                Unasked::Refuse => false,
            };
            self.unasked = if ok { Unasked::Ask } else { Unasked::Refuse };
            if !ok {
                return self.send(Event::Status(format!("İndirme engellendi: {name}")));
            }
        }
        let rest = r.rest.take().unwrap_or_else(|| net::Rest::of(std::mem::take(&mut r.body)));
        let ask = ask || crate::settings::asks_where();
        self.send(Event::Status(format!("İndiriliyor: {name}")));
        let (emit, id, file) = (self.emit.clone(), self.id, name.clone());
        let tell = move |r: Result<std::path::PathBuf, String>| {
            emit(id, Event::Status(match r {
                Ok(p) => format!("İndirildi: {}", p.display()),
                Err(e) => format!("İndirilemedi: {file} ({e})"),
            }))
        };
        let n = downloads::begin(&name, &r.url, rest, ask, tell);
        if ask {
            self.send(Event::Place(n, name));
        }
    }

    /// Nothing came that could be shown.
    fn spent(&mut self) {
        if self.page.is_some() {
        } else if self.entries().0.is_empty() {
            self.send(Event::Spent);
        } else {
            self.loading = Some(Commit::At(self.before.len()));
            self.commit(net::notice(&self.wanted.clone(), "Gösterilecek bir sayfa yok", "Bu adresten sayfa yerine bir dosya ya da boş bir yanıt geldi."));
        }
    }
    fn commit(&mut self, r: Response) {
        let Some(how) = self.loading.take() else { return };
        self.asked = None;
        if matches!(r.status, 204 | 205) {
            return self.spent();
        }
        if let Some(name) = net::download_name(&r) {
            if r.ok() {
                self.download(r, "", self.by_user, false);
            } else {
                self.send(Event::Status(format!("İndirilemedi: {name} (sunucu {} yanıtını verdi)", r.status)));
            }
            return self.spent();
        }
        if self.by_user {
            self.printed.set(false);
        }
        let (v, at) = self.entries();
        self.at = r.url.clone();
        (self.before, self.after) = match how {
            _ if self.page.is_none() && self.before.is_empty() && self.after.is_empty() => (vec![], vec![]),
            Commit::Push => (v[..=at].to_vec(), vec![]),
            Commit::Replace => (v[..at.min(v.len())].to_vec(), v.get(at + 1..).unwrap_or_default().to_vec()),
            Commit::At(i) => (v[..i].to_vec(), v[i + 1..].to_vec()),
        };
        let referrer = self.page.as_mut().map(|p| {
            p.unload();
            p.doc().url.clone()
        });
        let referrer = referrer.filter(|u| u.starts_with("http")).map(|u| crate::web::referrer_for(&u, &r.url)).unwrap_or_default();
        self.page = None;
        // Style sheets and fonts of the last page came from other threads, so it gave back more than it was counted for.
        crate::alloc::set_used(crate::alloc::used().max(0));
        (self.own, self.wrapped) = (r.notice, r.wrapped);
        let (w, h, s) = self.view;
        let tx = self.tx.clone();
        let wake = Arc::new(move || drop(tx.send(Cmd::Wake)));
        let mut p = Page::new(&r, (w as f32 / s, h as f32 / s), s, wake, referrer, self.before.len());
        p.web().dialog = Some(self.dialogs());
        p.web().print.ask = Some(self.printers());
        p.set_active(self.visible, self.focused);
        self.page = Some(p);
        self.send(Event::Fresh);
        (self.settled, self.shown, self.dirty, self.glide, self.touch) = (false, false, true, None, Default::default());
        self.title.0 = u64::MAX;
        self.hover = (None, Cursor::Auto);
        self.send(Event::Hover(None, Cursor::Auto));
        self.send(Event::Icon(None));
    }

    /// Dialogs stop the page, as script expects, while the window stays alive.
    fn dialogs(&self) -> crate::web::Dialog {
        let ask = self.asks();
        Rc::new(move |kind, message, value| match ask(Event::Dialog { kind: kind.into(), message: message.chars().take(2000).collect(), value: value.chars().take(10_000).collect() }) {
            Some(Cmd::Answer(a)) => a,
            _ => None,
        })
    }
    fn printers(&self) -> crate::web::print::Ask {
        let (ask, printed) = (self.asks(), self.printed.clone());
        Rc::new(move |side| {
            // The dialog locks the window, so a page that loads itself again must not keep bringing it.
            if printed.replace(true) {
                return None;
            }
            match ask(Event::Print(side)) {
                Some(Cmd::Printer(p)) => p,
                _ => None,
            }
        })
    }
    /// Asks the user something, and stops the page until the answer is there.
    fn asks(&self) -> impl Fn(Event) -> Option<Cmd> + 'static {
        let (rx, held, closing, emit, id) = (self.rx.clone(), self.held.clone(), self.closing.clone(), self.emit.clone(), self.id);
        move |question| {
            if closing.get() {
                return None;
            }
            emit(id, question);
            loop {
                match rx.recv() {
                    Ok(c @ (Cmd::Answer(_) | Cmd::Printer(_))) => return Some(c),
                    Ok(Cmd::Close) | Err(_) => {
                        closing.set(true);
                        held.borrow_mut().push_back(Cmd::Close);
                        return None;
                    }
                    Ok(Cmd::Pointer(..) | Cmd::Wheel(..) | Cmd::Touch(Phase::Down | Phase::Move, ..) | Cmd::Key(_) | Cmd::Wake) => {}
                    Ok(c) => held.borrow_mut().push_back(c),
                }
            }
        }
    }
    /// Tells the user what came of printing.
    fn say_printed(&mut self) {
        match self.page.as_mut().and_then(|p| p.take_printed()) {
            Some(Ok(n)) => self.send(Event::Status(format!("Yazıcıya gönderildi: {n} sayfa"))),
            Some(Err(e)) => self.send(Event::Status(format!("Yazdırılamadı: {e}"))),
            None => {}
        }
    }

    // ───────────────────────── running and painting ─────────────────────────

    fn step(&mut self) {
        let Some(p) = &mut self.page else {
            return self.report_page();
        };
        if let Some((x, y, dx, dy)) = self.glide.filter(|_| self.glided.elapsed() >= Duration::from_millis(12)) {
            self.glided = Instant::now();
            let part = |d: f32| if d.abs() < 1.5 { d } else { d * 0.32 };
            let (px, py) = (part(dx), part(dy));
            let moved = p.scroll_by(Some((x, y)), px, py);
            let rest = (dx - px, dy - py);
            self.glide = (moved && rest != (0.0, 0.0)).then_some((x, y, rest.0, rest.1));
            self.dirty = true;
        }
        self.touch_step();
        let Some(p) = &mut self.page else { return };
        self.ticked = Instant::now();
        self.dirty |= p.tick(Duration::from_millis(10));
        let nav = p.doc().nav.take();
        let saves = std::mem::take(&mut p.doc().saves);
        let by = p.web().traverse.take();
        let copied = p.web().copied.take();
        let files = std::mem::take(&mut p.web().files);
        if let Some(s) = copied {
            (self.emit)(self.id, Event::Copied(s));
        }
        if let Some(on) = p.take_full() {
            (self.emit)(self.id, Event::Full(on));
        }
        if self.blink.elapsed() >= Duration::from_millis(530) {
            self.blink = Instant::now();
            let on = !self.caret_on;
            let field = p.active().doc().focused_field().is_some();
            if on || field {
                self.dirty |= field;
                self.caret_on = on;
                p.show_caret(on);
            }
        }
        for (r, asked) in files {
            // One action may load several frames, but only one file.
            let new = asked.filter(|a| !self.framed.contains(a));
            self.framed.extend(new);
            self.download(r, "", new.is_some(), false);
        }
        for req in saves {
            let by_user = self.page.as_mut().is_some_and(|p| p.take_gesture());
            self.fetch(req, by_user, false);
        }
        if let Some(n) = nav {
            self.follow(n);
        }
        if let Some(by) = by {
            self.traverse(by, false);
        }
        if let Some((_, u)) = self.refresh.take_if(|(t, _)| *t <= Instant::now()) {
            self.follow(Nav { req: Request::get(&u, "text/html,application/xhtml+xml,*/*;q=0.8"), replace: true, ..Default::default() });
        }
        self.settle();
        self.say_printed();
        self.flush_console();
        self.report_page();
    }

    fn follow(&mut self, mut n: Nav) {
        n.req.from = n.req.from.or_else(|| self.page.as_mut().and_then(|p| p.doc().initiator()));
        let from = self.page.as_mut().map(|p| p.doc().url.clone()).unwrap_or_default();
        if net::is_local(&n.req.url) && !net::is_local(&from) {
            // Web pages may not open local files or the browser's own pages.
            self.send(Event::Console(vec![("error".into(), format!("Yerel adrese geçiş engellendi: {}", n.req.url))]));
            return;
        }
        let by_user = self.page.as_mut().is_some_and(|p| p.take_gesture());
        if !n.new_tab {
            self.load(n.req, if n.replace { Commit::Replace } else { Commit::Push }, by_user);
        } else if by_user {
            self.send(Event::Open(n.req, !n.behind));
        } else {
            self.send(Event::Console(vec![("warn".into(), format!("Popup blocked: {}", n.req.url))]));
        }
    }

    /// Work that waits for the `load` event.
    fn settle(&mut self) {
        let Some(p) = self.page.as_mut().filter(|p| !self.settled && p.loaded()) else { return };
        self.settled = true;
        let d = p.doc();
        if let Some((t, u)) = d.meta_refresh() {
            self.refresh = Some((Instant::now() + Duration::from_secs(t.min(86400) as u64), u));
        }
        profile::visit(&d.url, &d.title());
        let icon = d.dom.descendants(DOCUMENT).into_iter().filter(|&n| d.dom.tag(n) == "link" && d.dom.attr(n, "rel").is_some_and(|r| r.split_whitespace().any(|t| t.eq_ignore_ascii_case("icon"))));
        let icon = icon.filter_map(|n| d.dom.attr(n, "href")).next_back().map(|h| d.resolve(h));
        let icon = icon.or_else(|| d.url.starts_with("http").then(|| format!("{}/favicon.ico", net::origin_of(&d.url))));
        let (emit, id) = (self.emit.clone(), self.id);
        if let Some(u) = icon.filter(|u| p.doc().may_load(u)) {
            let from = p.doc().initiator();
            net::spawn(move || {
                let r = net::fetch_cached(&u, "image/*,*/*;q=0.5", from);
                let img = r.ok().then(|| crate::page::decode_image(&r.body, r.header("content-type").unwrap_or(""), &Default::default())).flatten();
                if let Some(pm) = img.and_then(|i| ScaleCache::default().get(&Arc::new(i), 32, 32)) {
                    emit(id, Event::Icon(Some((*pm).clone())));
                }
            });
        }
    }

    fn flush_console(&mut self) {
        if let Some(p) = &mut self.page {
            let v = std::mem::take(&mut p.web().console);
            if !v.is_empty() {
                self.send(Event::Console(v));
            }
        }
    }

    fn report_page(&mut self) {
        let loading = self.loading.is_some() || self.page.as_ref().is_some_and(|p| !p.loaded());
        let (v, at) = self.entries();
        let here = v.get(at).cloned().unwrap_or_default();
        if self.trail != (v.len(), at, here.clone()) {
            self.trail = (v.len(), at, here);
            // Far more than anyone goes back.
            let from = at.saturating_sub(40);
            self.send(Event::Trail(v.iter().skip(from).take(50).cloned().collect(), at - from));
        }
        let Some(p) = &mut self.page else { return };
        let d = p.doc();
        if self.title.0 != d.dom.version {
            self.title = (d.dom.version, d.title().chars().take(1000).collect());
        }
        let now = (self.asked.clone().unwrap_or_else(|| d.url.clone()), self.title.1.clone(), loading, at > 0, at + 1 < v.len(), self.own);
        if now != self.sent {
            self.sent = now.clone();
            self.send(Event::Page { url: now.0, title: now.1, loading, back: now.3, forward: now.4, own: now.5 });
        }
    }

    /// Earliest time for the next frame: expensive frames are spaced out.
    fn due(&self) -> Instant {
        self.painted + (self.cost / 2).clamp(Duration::from_millis(7), Duration::from_millis(150))
    }

    fn paint(&mut self) {
        let (w, h, _) = self.view;
        if !self.dirty || !self.visible || self.out >= 2 || w == 0 || h == 0 || Instant::now() < self.due() {
            return;
        }
        let Some(p) = &mut self.page else { return };
        // Unstyled content is not worth showing.
        if !self.shown && p.doc().css_blocked() {
            self.painted = Instant::now();
            return;
        }
        let t = Instant::now();
        let mut pm = match self.buffers.pop() {
            Some(b) if (b.width(), b.height()) == (w, h) => b,
            _ => {
                let Some(b) = Pixmap::new(w, h) else { return };
                b
            }
        };
        let d = p.doc();
        d.paint(&mut pm, 0.0, 0.0, self.caret_on && self.focused);
        let (y, vh) = (d.scroll.1, d.viewport.1);
        let height = d.tree.as_ref().map_or(0.0, |t| if d.locked().1 { vh } else { t.height });
        self.cost = t.elapsed();
        self.painted = Instant::now();
        (self.dirty, self.shown) = (false, true);
        self.out += 1;
        self.send(Event::Frame(pm, y, height, vh));
    }
}
