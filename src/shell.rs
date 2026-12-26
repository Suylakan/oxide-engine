//! The browser window: tabs, toolbar, address bar, find bar, console and menus.
//! Everything here is independent of the windowing library; `main` feeds it input.

#[cfg(test)]
mod checks;
mod console;
mod panel;
mod stage;
mod touch;
pub mod session;

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::css::Color;
use crate::dom::NodeId;
use crate::fonts::FontSet;
use crate::layout::Rect;
use crate::net::Request;
use crate::paint::*;
use crate::profile;
use crate::style::Cursor;
use crate::tab::{self, Cmd, Emit, Event, Key, Target};
use crate::theme::{self, Theme};
use crate::web::input::{Mods, Pointer};
use console::{Log, Show};
use panel::Panel;
use session::{Closed, Group, Opening};

const TAB_BAR_H: f32 = 38.0;
const TOOLBAR_H: f32 = 44.0;
const STATUS_H: f32 = 24.0;
const CONSOLE_H: f32 = 220.0;
const ROW_H: f32 = 28.0;
const ZOOMS: [f32; 14] = [0.3, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
const HOME: &str = "oxide://home";
/// The title of a tab that has none yet.
const LOADING: &str = "Yükleniyor…";
const CTRL: Mods = (true, false, false);

/// The bar after a crash.
const OFFER_H: f32 = 40.0;
/// Width of a pinned tab, and what the others need at least and get at most.
const PINNED_W: f32 = 42.0;
const TAB_W: (f32, f32) = (76.0, 215.0);

/// No two tabs have the same number, in whatever window they are.
static NEXT_TAB: AtomicU64 = AtomicU64::new(1);
static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);

/// A single line of editable text.
#[derive(Default, Clone)]
struct Line {
    text: Vec<char>,
    caret: usize,
    anchor: usize,
    /// Earlier texts with caret and anchor, and those that were taken back.
    past: Vec<(Vec<char>, usize, usize)>,
    future: Vec<(Vec<char>, usize, usize)>,
    /// What the last change was, so that typing on is one step.
    last: Step,
}
#[derive(Clone, Copy, Default, PartialEq)]
enum Step {
    #[default]
    Other,
    Typed,
    Deleted,
}
impl Line {
    fn set(&mut self, s: &str) {
        self.text = s.chars().filter(|c| !c.is_control()).collect();
        self.caret = self.text.len();
        self.anchor = self.caret;
        (self.past, self.future, self.last) = (vec![], vec![], Step::Other);
    }
    fn get(&self) -> String {
        self.text.iter().collect()
    }
    fn all(&mut self) {
        (self.anchor, self.caret) = (0, self.text.len());
    }
    fn range(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    fn selected(&self) -> String {
        let (a, b) = self.range();
        self.text[a..b].iter().collect()
    }
    fn insert(&mut self, s: &str) {
        let (a, b) = self.range();
        let v: Vec<char> = s.chars().filter(|c| !c.is_control()).collect();
        self.caret = a + v.len();
        self.anchor = self.caret;
        self.text.splice(a..b, v);
    }
    /// Characters to the next word boundary.
    fn word(&self, back: bool) -> usize {
        let it: Vec<char> = if back { self.text[..self.caret].iter().rev().copied().collect() } else { self.text[self.caret..].to_vec() };
        let s = it.iter().take_while(|c| !c.is_alphanumeric()).count();
        s + it[s..].iter().take_while(|c| c.is_alphanumeric()).count()
    }
    /// Marks the word around the caret.
    fn mark_word(&mut self) {
        let kind = |c: char| if c.is_alphanumeric() { 0 } else if c.is_whitespace() { 1 } else { 2 };
        let Some(k) = self.text.get(self.caret.min(self.text.len().saturating_sub(1))).map(|c| kind(*c)) else { return };
        let i = self.caret.min(self.text.len() - 1);
        self.anchor = i - self.text[..i].iter().rev().take_while(|c| kind(**c) == k).count();
        self.caret = i + self.text[i..].iter().take_while(|c| kind(**c) == k).count();
    }
    /// Takes back the last change, or does it again.
    fn undo(&mut self, back: bool) -> bool {
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        let Some(s) = from.pop() else { return false };
        to.push((std::mem::replace(&mut self.text, s.0), self.caret, self.anchor));
        (self.caret, self.anchor, self.last) = (s.1, s.2, Step::Other);
        true
    }
    /// Handles an editing key. Returns whether the text changed.
    fn key(&mut self, k: &Key) -> bool {
        match k.key.as_str() {
            "z" | "Z" if k.mods.0 && !k.mods.2 => return self.undo(!k.mods.1),
            "y" | "Y" if k.mods.0 && !k.mods.2 => return self.undo(false),
            _ => {}
        }
        let was = (self.text.clone(), self.caret, self.anchor);
        let new = self.edit(k);
        let step = match (new, k.key.as_str()) {
            (_, "Backspace" | "Delete") => Step::Deleted,
            (true, _) if !k.mods.0 => Step::Typed,
            _ => Step::Other,
        };
        if new {
            // Every word is a step of its own, and so is what replaces something.
            if step == Step::Other || step != self.last || was.1 != was.2 || k.text == " " {
                self.past.push(was);
                let n = self.past.len().saturating_sub(200);
                self.past.drain(..n);
            }
            self.future.clear();
        }
        self.last = if new { step } else { Step::Other };
        new
    }
    fn edit(&mut self, k: &Key) -> bool {
        let (ctrl, shift, _) = k.mods;
        let step = |back: bool| if ctrl { self.word(back) } else { 1 };
        let ((a, b), marked) = (self.range(), self.caret != self.anchor);
        let to = match k.key.as_str() {
            "ArrowLeft" if marked && !shift => Some(a),
            "ArrowLeft" => Some(self.caret.saturating_sub(step(true))),
            "ArrowRight" if marked && !shift => Some(b),
            "ArrowRight" => Some((self.caret + step(false)).min(self.text.len())),
            "Home" => Some(0),
            "End" => Some(self.text.len()),
            _ => None,
        };
        if let Some(to) = to {
            self.caret = to;
            if !shift {
                self.anchor = to;
            }
            return false;
        }
        match k.key.as_str() {
            "Backspace" | "Delete" => {
                if self.caret == self.anchor {
                    let back = k.key == "Backspace";
                    let n = if ctrl { self.word(back) } else { 1 };
                    self.anchor = if back { self.caret.saturating_sub(n) } else { (self.caret + n).min(self.text.len()) };
                }
                let some = self.caret != self.anchor;
                self.insert("");
                some
            }
            _ if ctrl => match k.key.to_lowercase().as_str() {
                "a" => {
                    self.all();
                    false
                }
                "c" => {
                    copy(&self.selected());
                    false
                }
                "x" => {
                    copy(&self.selected());
                    self.insert("");
                    true
                }
                "v" => {
                    let s = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
                    self.insert(s.trim());
                    true
                }
                _ => false,
            },
            _ => {
                let typed = k.text.chars().any(|c| !c.is_control());
                if typed {
                    self.insert(&k.text);
                }
                typed
            }
        }
    }
}

/// What tests would have put on the clipboard.
#[cfg(test)]
static COPIED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);

fn copy(s: &str) {
    #[cfg(test)]
    return COPIED.lock().unwrap().push(s.into());
    #[cfg(not(test))]
    if !s.is_empty() {
        let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(s.to_string()));
    }
}

struct Tab {
    id: u64,
    tx: Sender<Cmd>,
    url: String,
    title: String,
    loading: bool,
    back: bool,
    forward: bool,
    icon: Option<Pixmap>,
    frame: Option<Pixmap>,
    /// Scroll offset, document height and viewport height.
    extent: (f32, f32, f32),
    console: Log,
    link: Option<String>,
    cursor: Cursor,
    zoom: f32,
    status: Option<String>,
    dialog: Option<Dialog>,
    found: (usize, usize),
    pinned: bool,
    /// Has no thread yet and loads when it is looked at for the first time.
    asleep: bool,
    /// Addresses of the history and which of them is shown.
    trail: (Vec<String>, usize),
    /// Shows a notice of the browser and not what the site sent.
    own: bool,
    /// The tab whose link opened it.
    from: u64,
}
impl Tab {
    /// One without a thread: what it is sent goes nowhere.
    fn new(url: String, title: String) -> Tab {
        let id = NEXT_TAB.fetch_add(1, Relaxed);
        Tab { id, tx: channel().0, url, title, loading: false, back: false, forward: false, icon: None, frame: None, extent: (0.0, 0.0, 0.0), console: Log::default(), link: None, cursor: Cursor::Auto, zoom: 1.0, status: None, dialog: None, found: (0, 0), pinned: false, asleep: false, trail: Default::default(), own: false, from: 0 }
    }
}
/// Where a page comes from and who may have seen it on the way.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Trust {
    /// The browser's own page.
    Own,
    Disk,
    Secure,
    Open,
    /// There is nothing of the site.
    Failed,
    /// Made by another page.
    Page,
}
struct Dialog {
    kind: String,
    message: String,
    input: Line,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Focus {
    Page,
    Address,
    Find,
    Console,
    /// The filter of the console.
    Filter,
}

#[derive(Clone)]
enum Act {
    Choose(NodeId, NodeId),
    Open(String),
    Copy(String),
    /// A command key for the page, such as `c` for copy.
    Edit(&'static str),
    Back,
    Forward,
    Reload,
    Bookmark,
    /// Something with a tab, by its number.
    Tab(OnTab, u64),
    /// Opens an address in a private window.
    Private(String),
    /// Saves what is at an address.
    Fetch(String),
    ClearConsole,
    /// What a key does as well.
    Press(&'static str, Mods),
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum OnTab {
    Reload,
    Copy,
    Pin,
    Close,
    CloseOthers,
    CloseRight,
}
struct Menu {
    area: Rect,
    items: Vec<(String, Act)>,
    at: Option<usize>,
    first: usize,
    rows: usize,
}
impl Menu {
    fn chosen(&self) -> Option<Act> {
        self.items.get(self.at?).map(|i| i.1.clone())
    }
    /// The item under the pointer.
    fn under(&self, (x, y): (f32, f32)) -> Option<usize> {
        let i = ((y - self.area.y - 4.0) / ROW_H).floor();
        (self.area.contains(x, y) && i >= 0.0 && (i as usize) < self.rows).then(|| self.first + i as usize)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    None,
    Page,
    /// Distance from the thumb's top to the pointer.
    Scrollbar(f32),
    Address,
    /// A tab: its number, the distance from its left edge to the pointer, where that went
    /// down, and whether it moved since.
    Tab(u64, f32, f32, bool),
}

/// What the window itself should do.
#[derive(Debug, PartialEq)]
pub enum Window {
    Close,
    /// Closes all windows and remembers the tabs of all of them.
    Quit,
    New(Opening),
    /// Asks where a file of the list of downloads should go.
    Place(u64, String),
    /// Asks where the page of a tab should be saved, and how.
    Keep(u64, String),
    /// A tab wants to print, maybe on paper that lies on its side.
    Print(u64, Option<bool>),
    /// Shows a file in its folder.
    Reveal(std::path::PathBuf),
    /// Opens a file or folder with its program.
    Launch(std::path::PathBuf),
    Minimize,
    Maximize,
    Move,
    /// Moves the window by so many pixels, along with a finger.
    Shift(i32, i32),
    Fullscreen(bool),
    Front,
}

pub struct App {
    /// The number of this window.
    pub number: u64,
    pub private: bool,
    emit: Emit,
    fonts: FontSet,
    pub canvas: Option<Pixmap>,
    size: (u32, u32),
    scale: f32,
    tabs: Vec<Tab>,
    active: usize,
    closed: Vec<Closed>,
    /// Tabs that a crash took, until the user says whether they are wanted.
    offer: Vec<Group>,
    /// When the tabs are to be written down.
    unsaved: Option<Instant>,
    /// `settings::FORGOTTEN` when it was last seen.
    forgotten: u64,
    /// How far the tabs are scrolled to the side if there are too many.
    scrolled: f32,
    panel: Option<Panel>,
    /// Whether there are downloads, and what part of the running ones is there.
    files: Option<Option<f32>>,
    /// When this window was opened, in seconds since 1970.
    since: u64,
    focus: Focus,
    focused: bool,
    address: Line,
    suggest: Vec<(String, String)>,
    /// The marked row of `suggest`; both change together (`set_suggestions`).
    suggest_at: Option<usize>,
    find_open: bool,
    find: Line,
    console_open: bool,
    console: Line,
    filter: Line,
    show: Show,
    /// How many rows the console is scrolled up.
    console_up: usize,
    commands: Vec<String>,
    command_at: usize,
    mouse: (f32, f32),
    touch: touch::Touch,
    drag: Drag,
    menu: Option<Menu>,
    fullscreen: bool,
    stage: Option<stage::Stage>,
    marked: bool,
    last_click: (Instant, f32),
    start: Instant,
    pub redraw: bool,
    pub requests: Vec<Window>,
    /// Something to tell the user, until the next click.
    pub note: Option<String>,
    /// A question of the browser itself, and what to do after a yes.
    ask: Option<(Dialog, Window)>,
    sure: bool,
    /// Closed as soon as no tab holds the sender any more.
    done: (Option<Sender<()>>, Receiver<()>),
}

fn icon_button(x: f32) -> Rect {
    Rect { x, y: TAB_BAR_H + 7.0, width: 32.0, height: 30.0 }
}

/// Drawing helpers in logical pixels.
struct Ui<'a> {
    pm: &'a mut Pixmap,
    fonts: &'a FontSet,
    s: f32,
    th: &'static Theme,
}
impl Ui<'_> {
    fn rect(&mut self, r: Rect, c: Color) {
        let s = self.s;
        fill_rect(self.pm, r.x * s, r.y * s, r.width * s, r.height * s, c);
    }
    fn round(&mut self, r: Rect, rad: f32, c: Color) {
        let s = self.s;
        fill_rounded_rect(self.pm, r.x * s, r.y * s, r.width * s, r.height * s, rad * s, c);
    }
    fn outline(&mut self, r: Rect, rad: f32, c: Color) {
        let s = self.s;
        stroke_rounded_rect(self.pm, r.x * s, r.y * s, r.width * s, r.height * s, rad * s, 1.2 * s, c);
    }
    /// One line of text, vertically centered in `r` and cut with an ellipsis.
    fn label(&mut self, r: Rect, t: &str, size: f32, bold: bool, mono: bool, c: Color) {
        let s = self.s;
        let t = match self.fonts.cut(t, size, bold, mono, r.width) {
            Some(n) => format!("{}…", &t[..n]),
            None => t.to_string(),
        };
        let clip = (r.x * s, r.y * s, (r.x + r.width) * s, (r.y + r.height) * s);
        draw_text_in(self.pm, self.fonts, &t, r.x * s, (r.y + (r.height - size * 1.15) * 0.5) * s, size * s, bold, mono, c, clip);
    }
    fn line(&mut self, r: Rect, l: &Line, size: f32, mono: bool, caret: bool, hint: &str) {
        if l.text.is_empty() {
            self.label(r, hint, size, false, mono, self.th.faint);
        }
        let s = self.s;
        let all = self.fonts.offsets(&l.text, size, false, mono);
        let at = |i: usize| all[i];
        let shift = if caret { (at(l.caret) - r.width + 4.0).max(0.0) } else { 0.0 };
        let (a, b) = l.range();
        let (xa, xb, xc) = (at(a), at(b), at(l.caret));
        let x = r.x - shift;
        let bounds = |x0: f32, x1: f32| Rect { x: x0.max(r.x), y: r.y + (r.height - size * 1.5) * 0.5, width: x1.min(r.x + r.width) - x0.max(r.x), height: size * 1.5 };
        if caret && a != b {
            self.rect(bounds(x + xa, x + xb), self.th.mark(90));
        }
        let clip = (r.x * s, r.y * s, (r.x + r.width) * s, (r.y + r.height) * s);
        draw_text_in(self.pm, self.fonts, &l.get(), x * s, (r.y + (r.height - size * 1.15) * 0.5) * s, size * s, false, mono, self.th.text, clip);
        if caret && a == b {
            self.rect(bounds(x + xc, x + xc + 1.6), self.th.accent);
        }
    }
    /// `main`: the one that is expected.
    fn button(&mut self, r: Rect, t: &str, main: bool, hot: bool) {
        let th = self.th;
        self.round(r, 6.0, if main { th.accent } else { th.edge });
        if hot {
            self.round(r, 6.0, th.hover);
        }
        let w = self.fonts.measure_text(t, 12.0, true, false).min(r.width - 8.0);
        self.label(Rect { x: r.x + (r.width - w) * 0.5, width: w + 4.0, ..r }, t, 12.0, true, false, if main { Color::WHITE } else { th.text });
    }
    /// Text of several lines; returns how high they are.
    fn paragraph(&mut self, r: Rect, t: &str, size: f32, max: usize, c: Color) -> f32 {
        let (lines, h) = (wrap(self.fonts, t, size, r.width), size * 1.5);
        let n = lines.len().min(max);
        for (i, l) in lines[..n].iter().enumerate() {
            self.label(Rect { y: r.y + i as f32 * h, height: h, ..r }, l, size, false, false, c);
        }
        n as f32 * h
    }
    fn icon(&mut self, r: Rect, f: fn(&mut Pixmap, f32, f32, f32, Color), c: Color) {
        f(self.pm, (r.x + r.width * 0.5) * self.s, (r.y + r.height * 0.5) * self.s, self.s, c);
    }
}
/// Divides a text greedily into lines that are not wider than `max`.
fn wrap(fonts: &FontSet, t: &str, size: f32, max: f32) -> Vec<String> {
    let mut lines = vec![];
    for p in t.lines() {
        let mut l = String::new();
        for word in p.split(' ') {
            let next = if l.is_empty() { word.to_string() } else { format!("{l} {word}") };
            if fonts.measure_text(&next, size, false, false) > max && !l.is_empty() {
                lines.push(std::mem::replace(&mut l, word.into()));
            } else {
                l = next;
            }
        }
        lines.push(l);
    }
    lines
}
fn cross(pm: &mut Pixmap, x: f32, y: f32, s: f32, c: Color) {
    draw_icon_close(pm, x, y, 4.0, s, c);
}

/// How many private windows there are. The last one takes along what they stored.
static PRIVATE: AtomicU64 = AtomicU64::new(0);

/// The pages of a window that is gone, while they end.
pub struct Ending(Receiver<()>, bool);
impl Ending {
    /// Pages store things when they are left. One that hangs does not hold up the rest for long.
    pub fn wait(self) {
        let _ = self.0.recv_timeout(Duration::from_millis(500));
        if self.1 && PRIVATE.fetch_sub(1, Relaxed) == 1 {
            crate::downloads::stop_all(Some(true));
            forget_private();
        }
    }
}
fn forget_private() {
    let was = crate::net::context();
    crate::net::enter(crate::net::Context { private: true, guest: false });
    crate::downloads::clear(0, true);
    crate::net::forget_cookies(None, 0);
    crate::net::forget_cache();
    crate::web::sys::end_private();
    crate::net::enter(was);
}

impl App {
    pub fn new(emit: Emit, size: (u32, u32), scale: f32, private: bool) -> App {
        let (done, wait) = channel();
        // What was still on its way when the last private window closed must not be found by the next one.
        if private && PRIVATE.fetch_add(1, Relaxed) == 0 {
            forget_private();
        }
        App {
            number: NEXT_WINDOW.fetch_add(1, Relaxed),
            private,
            offer: vec![],
            unsaved: None,
            forgotten: crate::settings::FORGOTTEN.load(Relaxed),
            scrolled: 0.0,
            panel: None,
            files: None,
            since: profile::now(),
            note: None,
            ask: None,
            sure: false,
            done: (Some(done), wait),
            emit,
            fonts: FontSet::load_system(),
            canvas: None,
            size,
            scale,
            tabs: vec![],
            active: 0,
            closed: vec![],
            focus: Focus::Page,
            focused: true,
            address: Line::default(),
            suggest: vec![],
            suggest_at: None,
            find_open: false,
            find: Line::default(),
            console_open: false,
            console: Line::default(),
            filter: Line::default(),
            show: Show::All,
            console_up: 0,
            commands: vec![],
            command_at: 0,
            mouse: (-1.0, -1.0),
            touch: Default::default(),
            drag: Drag::None,
            menu: None,
            fullscreen: false,
            stage: None,
            marked: false,
            last_click: (Instant::now(), -100.0),
            start: Instant::now(),
            redraw: true,
            requests: vec![],
        }
    }

    // ───────────────────────── geometry (logical pixels) ─────────────────────────

    fn dims(&self) -> (f32, f32) {
        (self.size.0 as f32 / self.scale, self.size.1 as f32 / self.scale)
    }
    fn page_area(&self) -> Rect {
        let (w, h) = self.dims();
        if self.fullscreen {
            return Rect { x: 0.0, y: 0.0, width: w, height: h };
        }
        let top = TAB_BAR_H + TOOLBAR_H + if self.offer.is_empty() { 0.0 } else { OFFER_H };
        let bottom = STATUS_H + if self.console_open { CONSOLE_H } else { 0.0 };
        Rect { x: 0.0, y: top, width: w, height: (h - top - bottom).max(1.0) }
    }
    fn window_buttons(&self) -> [Rect; 3] {
        let w = self.dims().0;
        [3.0, 2.0, 1.0].map(|i| Rect { x: w - 44.0 * i, y: 0.0, width: 44.0, height: TAB_BAR_H })
    }
    fn pinned(&self) -> usize {
        self.tabs.iter().take_while(|t| t.pinned).count()
    }
    /// Where the tabs that are not pinned begin and end, and how far apart they are.
    fn strip(&self) -> (f32, f32, f32) {
        let start = 8.0 + self.pinned() as f32 * PINNED_W;
        let room = (self.window_buttons()[0].x - if self.private { 102.0 } else { 52.0 } - start).max(TAB_W.0);
        let n = (self.tabs.len() - self.pinned()).max(1) as f32;
        let step = (room / n).clamp(TAB_W.0, TAB_W.1);
        (start, start + room.min(step * n), step)
    }
    /// How far the tabs can be scrolled to the side.
    fn overflow(&self) -> f32 {
        let (a, b, step) = self.strip();
        (step * (self.tabs.len() - self.pinned()) as f32 - (b - a)).max(0.0)
    }
    fn tab_rect(&self, i: usize) -> Rect {
        let (p, r) = (self.pinned(), Rect { x: 8.0, y: 5.0, width: PINNED_W - 4.0, height: TAB_BAR_H - 5.0 });
        if i < p {
            return Rect { x: r.x + i as f32 * PINNED_W, ..r };
        }
        let (start, _, step) = self.strip();
        Rect { x: start + step * (i - p) as f32 - self.scrolled.min(self.overflow()), width: step - 4.0, ..r }
    }
    fn tab_close(&self, i: usize) -> Rect {
        let r = self.tab_rect(i);
        Rect { x: r.x + r.width - 24.0, y: r.y + 7.0, width: 18.0, height: 18.0 }
    }
    /// Whether a tab has a button to close it. Narrow ones need the room for their title, unless
    /// they are in front.
    fn closes(&self, i: usize) -> bool {
        !self.tabs[i].pinned && (i == self.active || self.strip().2 > 120.0)
    }
    /// The tab at a point of the window.
    fn tab_at(&self, x: f32, y: f32) -> Option<usize> {
        let (p, (a, b, _)) = (self.pinned(), self.strip());
        (0..self.tabs.len()).find(|&i| self.tab_rect(i).contains(x, y) && (i < p || x >= a && x < b))
    }
    fn place_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    /// The arrows at the ends of a row of tabs that is too long.
    fn tab_arrows(&self) -> [Option<Rect>; 2] {
        let ((a, b, _), over) = (self.strip(), self.overflow());
        let r = Rect { x: a - 4.0, y: 5.0, width: 18.0, height: TAB_BAR_H - 5.0 };
        [(over > 0.0 && self.scrolled > 0.0).then_some(r), (self.scrolled < over).then_some(Rect { x: b - 16.0, ..r })]
    }
    fn scroll_tabs(&mut self, by: f32) {
        self.scrolled = (self.scrolled + by).clamp(0.0, self.overflow());
        self.redraw = true;
    }
    /// Scrolls the row until a tab is seen.
    fn show_tab(&mut self, i: usize) {
        self.scrolled = self.scrolled.min(self.overflow());
        if i < self.pinned() || self.overflow() == 0.0 {
            return;
        }
        let ((a, b, _), r) = (self.strip(), self.tab_rect(i));
        let (left, right) = (a + 14.0 - r.x, r.x + r.width + 16.0 - b);
        if left > 0.0 { self.scroll_tabs(-left) } else if right > 0.0 { self.scroll_tabs(right) }
    }
    fn add_button(&self) -> Rect {
        Rect { x: self.strip().1 + 4.0, y: 7.0, width: 28.0, height: 26.0 }
    }
    fn menu_button(&self) -> Rect {
        icon_button((self.dims().0 - 42.0).max(200.0))
    }
    fn console_button(&self) -> Rect {
        icon_button(self.menu_button().x - 36.0)
    }
    /// Only there when there is something in the list.
    fn files_button(&self) -> Option<Rect> {
        self.files.map(|_| icon_button(self.menu_button().x - 72.0))
    }
    fn address_rect(&self) -> Rect {
        let (x, end) = (152.0, self.files_button().unwrap_or(self.console_button()).x);
        Rect { x, y: TAB_BAR_H + 7.0, width: (end - 8.0 - x).max(80.0), height: 30.0 }
    }
    /// What there is to know about the site.
    fn site_button(&self) -> Rect {
        let a = self.address_rect();
        Rect { x: a.x + 4.0, y: a.y + 3.0, width: 26.0, height: 24.0 }
    }
    /// Where the address stands.
    fn address_text(&self) -> Rect {
        let a = self.address_rect();
        Rect { x: a.x + 34.0, width: a.width - 70.0, ..a }
    }
    fn star(&self) -> Rect {
        let a = self.address_rect();
        Rect { x: a.x + a.width - 32.0, y: a.y, width: 30.0, height: a.height }
    }
    fn find_rect(&self) -> Rect {
        let a = self.page_area();
        Rect { x: (a.width - 380.0).max(8.0), y: a.y + 8.0, width: 360.0, height: 38.0 }
    }
    fn find_buttons(&self) -> [Rect; 3] {
        let r = self.find_rect();
        [96.0, 66.0, 34.0].map(|d| Rect { x: r.x + r.width - d, y: r.y + 5.0, width: 28.0, height: 28.0 })
    }
    fn dialog_rect(&self) -> Rect {
        let a = self.page_area();
        let w = 440.0f32.min(a.width - 20.0);
        Rect { x: (a.width - w) * 0.5, y: a.y + 40.0, width: w, height: 200.0 }
    }
    fn dialog_buttons(&self) -> [Rect; 2] {
        let r = self.dialog_rect();
        [210.0, 106.0].map(|d| Rect { x: r.x + r.width - d, y: r.y + r.height - 44.0, width: 94.0, height: 30.0 })
    }
    /// Track and thumb of the page's scroll bar.
    fn scrollbar(&self) -> Option<(Rect, Rect)> {
        let (y, height, port) = self.tabs.get(self.active)?.extent;
        let a = self.page_area();
        if height <= port + 1.0 || port <= 0.0 {
            return None;
        }
        let track = Rect { x: a.x + a.width - 12.0, y: a.y, width: 12.0, height: a.height };
        let h = (port / height * a.height).max(30.0).min(a.height);
        let t = (y / (height - port)).clamp(0.0, 1.0);
        Some((track, Rect { x: track.x + 2.0, y: a.y + t * (a.height - h), width: 8.0, height: h }))
    }
    fn zoom(&self) -> f32 {
        self.tabs.get(self.active).map_or(1.0, |t| t.zoom)
    }

    // ───────────────────────── tabs ─────────────────────────

    fn view(&self, zoom: f32) -> (u32, u32, f32) {
        let a = self.page_area();
        (self.size.0, (a.height * self.scale).round() as u32, self.scale * zoom)
    }
    fn send(&self, c: Cmd) {
        if let Some(t) = self.tabs.get(self.active) {
            let _ = t.tx.send(c);
        }
    }
    fn send_view(&self) {
        let (w, h, s) = self.view(self.zoom());
        self.send(Cmd::View(w, h, s));
    }

    pub fn open(&mut self, url: &str, front: bool) {
        self.add_tab(Cmd::Open(url.into()), url, front, !front);
    }
    /// Starts the thread of a tab.
    fn start_tab(&self, id: u64, zoom: f32) -> Sender<Cmd> {
        tab::spawn(id, self.view(zoom), self.emit.clone(), self.done.0.clone(), self.private)
    }
    /// `near`: a link of the tab in front opened it.
    fn add_tab(&mut self, first: Cmd, url: &str, front: bool, near: bool) {
        let mut t = Tab::new(url.into(), LOADING.into());
        t.tx = self.start_tab(t.id, 1.0);
        t.loading = true;
        let _ = t.tx.send(Cmd::Active { visible: front, focused: front && self.focused });
        let _ = t.tx.send(first);
        // They open next to the one they came from, those in the background one after the other.
        let mut i = self.tabs.len();
        if let Some(from) = self.tabs.get(self.active).map(|t| t.id).filter(|_| near) {
            t.from = from;
            i = self.active + 1;
            i += self.tabs[i..].iter().take_while(|t| t.from == from && !front).count();
            i = i.max(self.pinned());
        }
        self.tabs.insert(i, t);
        self.changed();
        if front {
            self.activate(i);
        }
        self.redraw = true;
    }

    fn activate(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if i != self.active {
            self.leave_stage();
            self.send(Cmd::Active { visible: false, focused: false });
        }
        (self.active, self.console_up) = (i, 0);
        self.wake_tab(i);
        self.show_tab(i);
        self.changed();
        self.menu = None;
        self.panel = None;
        self.set_suggestions(vec![]);
        self.focus = Focus::Page;
        self.show_url();
        self.send_view();
        self.send(Cmd::Active { visible: true, focused: self.focused });
        self.redraw = true;
    }
    fn show_url(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        self.marked = profile::bookmarked(&t.url);
        if self.focus != Focus::Address {
            let u = if t.url == HOME { String::new() } else { t.url.clone() };
            self.address.set(&u);
        }
    }

    fn close(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        // The last one stays until its window is really closed, and is one of its tabs then.
        if self.tabs.len() == 1 {
            return self.requests.push(Window::Close);
        }
        let t = self.tabs.remove(i);
        let _ = t.tx.send(Cmd::Close);
        let from = t.from;
        self.closed.push(Closed::Tab(t.saved(), i));
        let n = self.closed.len().saturating_sub(50);
        self.closed.drain(..n);
        self.changed();
        self.closed_at(i, from);
    }
    /// Chooses the tab to show after the one at `i` went: another one of the same page, or that page.
    fn closed_at(&mut self, i: usize, from: u64) {
        let kin = self.tabs.get(i).is_some_and(|t| t.from == from);
        let to = match self.place_of(from) {
            Some(p) if i == self.active && !kin => p,
            _ if i < self.active || self.active >= self.tabs.len() => self.active.saturating_sub(1),
            _ => self.active,
        };
        self.active = to;
        self.activate(to);
    }

    /// Moves a tab to another place, among those of its kind.
    fn move_tab(&mut self, i: usize, to: usize) {
        let front = self.tabs[self.active].id;
        let t = self.tabs.remove(i);
        let p = self.pinned();
        let to = if t.pinned { to.min(p) } else { to.clamp(p, self.tabs.len()) };
        self.tabs.insert(to, t);
        self.active = self.place_of(front).unwrap_or(0);
        self.changed();
        self.redraw = true;
    }
    fn on_tab(&mut self, what: OnTab, id: u64) {
        let Some(i) = self.place_of(id) else { return };
        match what {
            OnTab::Reload if self.tabs[i].asleep => self.activate(i),
            OnTab::Reload => drop(self.tabs[i].tx.send(Cmd::Reload)),
            OnTab::Copy => {
                let i = self.lay(self.tabs[i].saved(), i + 1);
                self.activate(i);
            }
            OnTab::Pin => {
                self.tabs[i].pinned ^= true;
                // Without this one, so that it counts neither before nor after.
                let to = self.tabs.iter().filter(|t| t.pinned && t.id != id).count();
                self.move_tab(i, to);
                self.show_tab(self.active);
            }
            OnTab::Close => self.close(i),
            OnTab::CloseOthers | OnTab::CloseRight => {
                let gone: Vec<u64> = self.tabs.iter().enumerate().filter(|(n, t)| !t.pinned && t.id != id && (*n > i || what == OnTab::CloseOthers)).map(|t| t.1.id).collect();
                if gone.contains(&self.tabs[self.active].id) {
                    self.activate(i);
                }
                for g in gone {
                    self.close(self.place_of(g).unwrap());
                }
            }
        }
        self.redraw = true;
    }
    fn tab_menu(&mut self, i: usize) {
        let t = &self.tabs[i];
        let of = |a: OnTab| Act::Tab(a, t.id);
        let others = self.tabs.iter().filter(|o| !o.pinned && o.id != t.id).count();
        let right = self.tabs[i + 1..].iter().filter(|o| !o.pinned).count();
        let mut v = vec![("Yeni sekme\tCtrl+T".to_string(), Act::Press("t", CTRL)), ("Yenile".into(), of(OnTab::Reload)), ("Sekmeyi çoğalt".into(), of(OnTab::Copy)), (if t.pinned { "Sabitlemeyi kaldır" } else { "Sabitle" }.into(), of(OnTab::Pin)), ("Kapat\tCtrl+W".into(), of(OnTab::Close))];
        if others > 0 {
            v.push(("Diğer sekmeleri kapat".into(), of(OnTab::CloseOthers)));
        }
        if right > 0 {
            v.push(("Sağdaki sekmeleri kapat".into(), of(OnTab::CloseRight)));
        }
        if !self.closed.is_empty() {
            v.push(("Kapatılanı yeniden aç\tCtrl+Shift+T".into(), Act::Press("T", (true, true, false))));
        }
        let (x, y) = self.mouse;
        self.popup(x, y, 230.0, v, None);
    }
    fn app_menu(&mut self) {
        let v = [
            ("Yeni sekme", "Ctrl+T", "t", CTRL),
            ("Yeni pencere", "Ctrl+N", "n", CTRL),
            ("Yeni gizli pencere", "Ctrl+Shift+N", "N", (true, true, false)),
            ("İndirilenler", "Ctrl+J", "j", CTRL),
            ("Geçmiş", "Ctrl+H", "h", CTRL),
            ("Yer imleri", "Ctrl+Shift+B", "B", (true, true, false)),
            ("Sayfada bul", "Ctrl+F", "f", CTRL),
            ("Sayfayı kaydet…", "Ctrl+S", "s", CTRL),
            ("Yazdır…", "Ctrl+P", "p", CTRL),
            ("PDF olarak kaydet…", "Ctrl+Shift+P", "P", (true, true, false)),
            ("Sayfa kaynağı", "Ctrl+U", "u", CTRL),
            ("Konsol", "F12", "F12", Default::default()),
            ("Ayarlar", "Ctrl+,", ",", CTRL),
            ("Oxide'dan çık", "Ctrl+Shift+Q", "Q", (true, true, false)),
        ];
        let r = self.menu_button();
        let v = v.map(|(t, k, key, m)| (format!("{t}\t{k}"), Act::Press(key, m))).to_vec();
        self.popup(r.x + r.width - 250.0, r.y + r.height + 4.0, 250.0, v, None);
    }

    fn trust(&self, t: &Tab) -> Trust {
        match t.url.split(':').next().unwrap_or("") {
            "oxide" | "about" => Trust::Own,
            _ if t.own => Trust::Failed,
            "view-source" => Trust::Own,
            "file" => Trust::Disk,
            "https" => Trust::Secure,
            "http" => Trust::Open,
            _ => Trust::Page,
        }
    }

    fn go(&mut self, text: &str) {
        self.focus = Focus::Page;
        self.set_suggestions(vec![]);
        self.send(Cmd::Open(text.into()));
        self.show_url();
        self.redraw = true;
    }
    fn set_zoom(&mut self, by: i32) {
        let z = self.zoom();
        let i = ZOOMS.iter().position(|v| *v >= z - 0.01).unwrap_or(6) as i32;
        let z = if by == 0 { 1.0 } else { ZOOMS[(i + by).clamp(0, ZOOMS.len() as i32 - 1) as usize] };
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.zoom = z;
        }
        self.changed();
        self.send_view();
        self.redraw = true;
    }

    // ───────────────────────── events from tabs ─────────────────────────

    pub fn event(&mut self, id: u64, e: Event) {
        if let Event::Opened(urls) = e {
            for u in urls {
                self.open(&u, true);
            }
            return self.requests.push(Window::Front);
        }
        if let Event::Files = e {
            return self.count_files();
        }
        let Some(i) = self.place_of(id) else { return };
        let (front, only) = (i == self.active, self.tabs.len() == 1);
        let t = &mut self.tabs[i];
        match e {
            Event::Frame(pm, y, h, port) => {
                t.extent = (y, h, port);
                if let Some(old) = t.frame.replace(pm) {
                    let _ = t.tx.send(Cmd::Buffer(old));
                }
                self.redraw |= front;
            }
            Event::Page { url, title, loading, back, forward, own } => {
                if t.url != url {
                    t.status = None;
                    if front && matches!(self.panel, Some(Panel::Site(_))) {
                        self.panel = None;
                    }
                }
                let ready = t.loading && !loading;
                (t.url, t.title, t.loading, t.back, t.forward, t.own) = (url, title, loading, back, forward, own);
                if ready {
                    self.changed();
                }
                if front {
                    self.show_url();
                }
                self.redraw = true;
            }
            Event::Trail(urls, at) => {
                t.trail = (urls, at);
                self.changed();
            }
            Event::Place(n, name) => self.requests.push(Window::Place(n, name)),
            Event::Spent if only => drop(t.tx.send(Cmd::Open(HOME.into()))),
            Event::Spent => {
                let t = self.tabs.remove(i);
                let _ = t.tx.send(Cmd::Close);
                if front {
                    self.closed_at(i, t.from);
                } else {
                    self.active -= (i < self.active) as usize;
                }
                self.changed();
                self.tabs[self.active].status = t.status;
                self.redraw = true;
            }
            Event::Save(name) => self.requests.push(Window::Keep(id, name)),
            Event::Keep(path, how) => drop(t.tx.send(Cmd::Keep(path, how))),
            Event::Print(side) => {
                self.requests.push(Window::Print(id, side));
                if !front {
                    self.activate(i);
                }
                self.leave_stage();
            }
            Event::Printer(p) => drop(t.tx.send(Cmd::Printer(p))),
            Event::Icon(p) => {
                t.icon = p;
                self.redraw = true;
            }
            Event::Hover(l, c) => {
                self.redraw |= front && t.link != l;
                (t.link, t.cursor) = (l, c);
            }
            Event::Console(v) => {
                self.say(i, v);
            }
            Event::Open(r, focus) => self.open_request(r, focus),
            Event::Copied(s) => copy(&s),
            Event::Status(s) => {
                t.status = Some(s);
                self.redraw = true;
            }
            Event::Found(a, n) => {
                t.found = (a, n);
                self.redraw = true;
            }
            Event::Dialog { kind, message, value } => {
                let mut input = Line::default();
                input.set(&value);
                input.all();
                t.dialog = Some(Dialog { kind, message, input });
                self.redraw = true;
                if !front {
                    self.activate(i);
                }
                self.leave_stage();
            }
            Event::Options { select, x, y, w, items, at } if front => {
                let z = t.zoom;
                let a = self.page_area();
                let items: Vec<_> = items.into_iter().map(|(o, s)| (s, Act::Choose(select, o))).collect();
                self.popup(a.x + x * z, a.y + y * z, w * z, items, at);
            }
            Event::Menu(x, y, target) if front => {
                let z = t.zoom;
                let a = self.page_area();
                self.context_menu(a.x + x * z, a.y + y * z, target);
            }
            Event::Pinch if front => self.pinch(),
            Event::Full(on) => self.stage_asked(i, on),
            Event::Fresh if front => {
                self.redraw |= self.menu.take().is_some();
                self.leave_stage();
            }
            Event::Options { .. } | Event::Menu(..) | Event::Pinch | Event::Fresh | Event::Opened(_) | Event::Files => {}
        }
    }
    /// Whether a tab of this window has that number.
    pub fn owns(&self, id: u64) -> bool {
        self.place_of(id).is_some()
    }
    fn count_files(&mut self) {
        let list = crate::downloads::list(self.private);
        let run: Vec<_> = list.iter().filter(|i| i.state == crate::downloads::State::Running).collect();
        let part = (!run.is_empty()).then(|| run.iter().map(|i| i.part().unwrap_or(0.0)).sum::<f32>() / run.len() as f32);
        // The list of the last time is no reason for a button.
        let new = list.iter().any(|i| i.when >= self.since);
        self.files = (new || self.files.is_some() && !list.is_empty()).then_some(part);
        self.redraw = true;
    }
    /// The colours or the settings are other ones now.
    pub fn look(&mut self) {
        for t in &self.tabs {
            let _ = t.tx.send(Cmd::Look);
        }
        let n = crate::settings::FORGOTTEN.load(Relaxed);
        if std::mem::replace(&mut self.forgotten, n) != n {
            self.closed.clear();
        }
        self.redraw = true;
    }
    fn open_request(&mut self, r: Request, focus: bool) {
        let u = r.url.clone();
        self.add_tab(Cmd::Load(r), &u, focus, true);
    }

    fn popup(&mut self, x: f32, y: f32, min: f32, items: Vec<(String, Act)>, at: Option<usize>) {
        if items.is_empty() {
            return;
        }
        let (w, h) = self.dims();
        // Long names are not measured any further than the window is wide.
        let wide = items.iter().map(|i| if self.fonts.cut(&i.0, 13.0, false, false, w).is_some() { w } else { self.fonts.measure_text(&i.0.replace('\t', "      "), 13.0, false, false) }).fold(0.0, f32::max) + 32.0;
        let width = wide.max(min).min(w - 8.0);
        let rows = items.len().min(((h - 60.0) / ROW_H) as usize).clamp(1, 14);
        let height = rows as f32 * ROW_H + 8.0;
        let y = if y + height > h - 4.0 { (h - 4.0 - height).max(0.0) } else { y };
        let first = at.map_or(0, |a| a.saturating_sub(rows / 2)).min(items.len() - rows);
        self.menu = Some(Menu { area: Rect { x: x.min(w - width - 4.0).max(0.0), y, width, height }, items, at, first, rows });
        self.redraw = true;
    }

    fn context_menu(&mut self, x: f32, y: f32, t: Target) {
        let mut v: Vec<(String, Act)> = vec![];
        let mut add = |s: &str, a: Act| v.push((s.into(), a));
        let (own, private) = (crate::net::is_local(&self.tabs[self.active].url), self.private);
        let may = |u: &str| own || !crate::net::is_local(u);
        if let Some(u) = t.link {
            if may(&u) {
                add("Bağlantıyı yeni sekmede aç", Act::Open(u.clone()));
                if !private {
                    add("Bağlantıyı gizli pencerede aç", Act::Private(u.clone()));
                }
                add("Bağlantıyı farklı kaydet…", Act::Fetch(u.clone()));
            }
            add("Bağlantı adresini kopyala", Act::Copy(u));
        }
        if let Some(u) = t.image {
            if may(&u) {
                add("Resmi yeni sekmede aç", Act::Open(u.clone()));
                add("Resmi farklı kaydet…", Act::Fetch(u.clone()));
            }
            add("Resim adresini kopyala", Act::Copy(u));
        }
        if t.field {
            add("Kes", Act::Edit("x"));
        }
        if !t.selection.is_empty() {
            add("Kopyala", Act::Edit("c"));
            if !t.field {
                let s: String = t.selection.split_whitespace().collect::<Vec<_>>().join(" ");
                let short: String = s.chars().take(24).collect();
                add(&format!("Web'de ara: “{short}”"), Act::Open(crate::net::search_url(&s)));
            }
        }
        if t.field {
            add("Yapıştır", Act::Edit("v"));
        }
        add("Tümünü seç", Act::Edit("a"));
        let i = &self.tabs[self.active];
        if i.back {
            add("Geri", Act::Back);
        }
        if i.forward {
            add("İleri", Act::Forward);
        }
        add("Yenile", Act::Reload);
        if crate::source::address(&i.url).is_some() {
            add("Sayfayı farklı kaydet…", Act::Press("s", CTRL));
            add("Sayfa kaynağını görüntüle", Act::Press("u", CTRL));
        }
        add("Yazdır…", Act::Press("p", CTRL));
        add(if self.marked { "Yer imlerinden çıkar" } else { "Yer imlerine ekle" }, Act::Bookmark);
        add("Ayarlar", Act::Open("oxide://settings".into()));
        self.popup(x, y, 180.0, v, None);
    }

    fn run(&mut self, a: Act) {
        match a {
            Act::Choose(s, o) => self.send(Cmd::Choose(s, o)),
            Act::Open(u) => self.open(&u, false),
            Act::Copy(s) => copy(&s),
            Act::Edit(k) => {
                for down in [true, false] {
                    self.send(Cmd::Key(Key { down, key: k.into(), code: format!("Key{}", k.to_uppercase()), text: String::new(), repeat: false, mods: (true, false, false) }));
                }
            }
            Act::Back => self.send(Cmd::Traverse(-1)),
            Act::Forward => self.send(Cmd::Traverse(1)),
            Act::Reload => self.send(Cmd::Reload),
            Act::Bookmark => self.bookmark(),
            Act::Tab(what, id) => self.on_tab(what, id),
            Act::Private(u) => self.requests.push(Window::New(Opening { private: true, urls: vec![u], ..Default::default() })),
            Act::Fetch(u) => self.send(Cmd::Fetch(u)),
            Act::ClearConsole => self.clear_console(),
            Act::Press(key, mods) => {
                self.shortcut(&Key { down: true, key: key.into(), code: String::new(), text: String::new(), repeat: false, mods });
            }
        }
    }
    /// Opens the source of the page in a tab of its own.
    fn show_source(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        match crate::source::address(&t.url) {
            Some(u) => {
                self.add_tab(Cmd::Open(u.clone()), &u, true, true);
            }
            None => self.note = Some("Bu sayfanın kaynağı gösterilemiyor.".into()),
        }
    }
    fn bookmark(&mut self) {
        if let Some(t) = self.tabs.get(self.active) {
            profile::toggle_bookmark(&t.url, &t.title);
        }
        self.show_url();
        self.redraw = true;
    }

    // ───────────────────────── input ─────────────────────────

    pub fn resize(&mut self, w: u32, h: u32, scale: f32) {
        if (w, h) == (0, 0) {
            return;
        }
        (self.size, self.scale) = ((w, h), scale);
        self.menu = None;
        self.send_view();
        self.stage_ready();
        self.redraw = true;
    }
    pub fn focus(&mut self, on: bool) {
        self.focused = on;
        self.menu = None;
        self.send(Cmd::Active { visible: true, focused: on });
        self.redraw = true;
    }
    pub fn hide(&mut self, hidden: bool) {
        self.send(Cmd::Active { visible: !hidden, focused: !hidden && self.focused });
    }

    fn page_point(&self) -> (f32, f32) {
        let (a, z) = (self.page_area(), self.zoom());
        ((self.mouse.0 - a.x) / z, (self.mouse.1 - a.y) / z)
    }
    /// Whether the pointer is over the page itself and not over something on top of it.
    fn on_page(&self) -> bool {
        let (x, y) = self.mouse;
        self.page_area().contains(x, y)
            && self.menu.is_none()
            && !self.dialog_open()
            && !self.panel_rect().is_some_and(|r| r.contains(x, y))
            && !(self.find_open && self.find_rect().contains(x, y))
            && !(self.focus == Focus::Address && self.suggest_rect().is_some_and(|r| r.contains(x, y)))
            && !self.scrollbar().is_some_and(|s| s.0.contains(x, y))
    }
    fn dialog_open(&self) -> bool {
        self.ask.is_some() || self.tabs.get(self.active).is_some_and(|t| t.dialog.is_some())
    }
    fn set_suggestions(&mut self, list: Vec<(String, String)>) {
        (self.suggest, self.suggest_at) = (list, None);
    }
    /// The marked suggestion: title and address.
    fn suggestion(&self) -> Option<&(String, String)> {
        self.suggest.get(self.suggest_at?)
    }
    /// The suggestion under the pointer. It lights up, but only the arrow keys mark one for Enter.
    fn suggest_under(&self) -> Option<usize> {
        let r = self.suggest_rect().filter(|r| r.contains(self.mouse.0, self.mouse.1))?;
        let i = ((self.mouse.1 - r.y - 4.0) / 32.0).floor();
        (i >= 0.0 && (i as usize) < self.suggest.len()).then_some(i as usize)
    }
    fn suggest_rect(&self) -> Option<Rect> {
        let a = self.address_rect();
        (!self.suggest.is_empty()).then(|| Rect { x: a.x, y: a.y + a.height + 4.0, width: a.width, height: self.suggest.len() as f32 * 32.0 + 8.0 })
    }

    pub fn mouse_move(&mut self, x: f32, y: f32, m: Mods) {
        let was = (self.on_page(), self.mouse.1 < self.page_area().y);
        self.mouse = (x / self.scale, y / self.scale);
        let (x, y) = self.mouse;
        match self.drag {
            Drag::Scrollbar(grip) => {
                let a = self.page_area();
                if let (Some((_, thumb)), Some(t)) = (self.scrollbar(), self.tabs.get(self.active)) {
                    let k = ((y - grip - a.y) / (a.height - thumb.height).max(1.0)).clamp(0.0, 1.0);
                    self.send(Cmd::ScrollTo(k * (t.extent.1 - t.extent.2)));
                }
                return;
            }
            Drag::Address => {
                self.address.caret = self.address_index(x);
                self.redraw = true;
                return;
            }
            Drag::Tab(id, grip, from, moved) => {
                if moved || (x - from).abs() > 5.0 {
                    self.drag = Drag::Tab(id, grip, from, true);
                    self.drag_tab(id, x - grip);
                }
                return;
            }
            _ => {}
        }
        if let Some(n) = &mut self.menu {
            let at = n.under((x, y));
            if at.is_some() && at != n.at {
                n.at = at;
                self.redraw = true;
            }
            return;
        }
        if self.on_page() || self.drag == Drag::Page {
            let (px, py) = self.page_point();
            self.send(Cmd::Pointer(Pointer::Move, px, py, 0, m));
        } else if was.0 {
            self.send(Cmd::Pointer(Pointer::Leave, 0.0, 0.0, 0, m));
        }
        // Buttons light up under the pointer.
        self.redraw |= was.1 || y < self.page_area().y || !was.0 || !self.on_page();
    }
    /// Puts the tab that is held where its middle is over the place of another one.
    fn drag_tab(&mut self, id: u64, left: f32) {
        let Some(i) = self.place_of(id) else { return };
        let p = self.pinned();
        let ((a, b, step), pinned) = (self.strip(), self.tabs[i].pinned);
        let (first, step, n) = if pinned { (8.0, PINNED_W, p) } else { (a - self.scrolled, step, self.tabs.len() - p) };
        let to = ((left - first) / step).round().clamp(0.0, n as f32 - 1.0) as usize + if pinned { 0 } else { p };
        if to != i {
            self.move_tab(i, to);
        }
        // At the ends of a long row the others come along.
        if !pinned && self.overflow() > 0.0 {
            if left < a + 8.0 { self.scroll_tabs(-10.0) } else if left + step > b - 8.0 { self.scroll_tabs(10.0) }
        }
        self.redraw = true;
    }
    pub fn mouse_leave(&mut self) {
        if self.drag == Drag::None {
            self.mouse = (-1.0, -1.0);
            self.send(Cmd::Pointer(Pointer::Leave, 0.0, 0.0, 0, Default::default()));
            self.redraw = true;
        }
    }

    /// Pointer position in device pixels.
    pub fn pointer(&self) -> (f32, f32) {
        (self.mouse.0 * self.scale, self.mouse.1 * self.scale)
    }
    pub fn travel(&self, by: i32) {
        self.send(Cmd::Traverse(by));
    }
    pub fn cursor(&self) -> Cursor {
        let (x, y) = self.mouse;
        if self.menu.is_some() || self.dialog_open() {
            return Cursor::Default;
        }
        if self.on_page() || self.drag == Drag::Page {
            return self.tabs.get(self.active).map_or(Cursor::Default, |t| t.cursor);
        }
        let button = self.star().contains(x, y) || self.site_button().contains(x, y);
        if !self.fullscreen && self.address_rect().contains(x, y) && !button || self.find_open && self.find_rect().contains(x, y) && x < self.find_buttons()[0].x { Cursor::Text } else { Cursor::Default }
    }

    fn address_index(&self, x: f32) -> usize {
        let a = self.address_text();
        let at = self.fonts.offsets(&self.address.text, 13.0, false, false);
        let shift = if self.focus == Focus::Address { (at[self.address.caret] - a.width + 4.0).max(0.0) } else { 0.0 };
        let x = x - a.x + shift;
        (0..at.len()).min_by(|p, q| (at[*p] - x).abs().total_cmp(&(at[*q] - x).abs())).unwrap_or(0)
    }

    /// `button`: 0 left, 1 middle, 2 right.
    pub fn mouse_button(&mut self, button: i32, down: bool, m: Mods) {
        let (x, y) = self.mouse;
        self.redraw = true;
        if !down {
            let was = std::mem::replace(&mut self.drag, Drag::None);
            if was == Drag::Page || self.on_page() {
                let (px, py) = self.page_point();
                self.send(Cmd::Pointer(Pointer::Up, px, py, button, m));
            }
            return;
        }
        self.note = None;
        // What counts is the row under the pointer now, not the one marked last.
        if let Some(mut n) = self.menu.take() {
            n.at = n.under((x, y));
            if let Some(i) = n.chosen().filter(|_| button == 0) {
                self.run(i);
            }
            // The right button goes on to the menu of what is there.
            if button != 2 || n.area.contains(x, y) {
                return;
            }
        }
        if self.panel.is_some() {
            if self.click_panel(button) {
                return;
            }
            // The buttons that opened it close it themselves.
            if !self.files_button().is_some_and(|r| r.contains(x, y)) && !self.site_button().contains(x, y) {
                self.panel = None;
            }
        }
        if self.focus == Focus::Address && self.suggest_rect().is_some_and(|r| r.contains(x, y)) {
            if let Some(u) = self.suggest_under().filter(|_| button == 0).map(|i| self.suggest[i].1.clone()) {
                self.go(&u);
            }
            return;
        }
        if self.dialog_open() && self.page_area().contains(x, y) {
            let b = self.dialog_buttons();
            if b[1].contains(x, y) {
                self.answer(true);
            } else if b[0].contains(x, y) {
                self.answer(false);
            }
            return;
        }
        if self.find_open && self.find_rect().contains(x, y) {
            let b = self.find_buttons();
            self.focus = Focus::Find;
            match b.iter().position(|r| r.contains(x, y)) {
                Some(2) => self.close_find(),
                Some(i) => self.search(if i == 0 { -1 } else { 1 }),
                None => {}
            }
            return;
        }
        if let Some((track, thumb)) = self.scrollbar().filter(|s| s.0.contains(x, y)) {
            if thumb.contains(x, y) || y >= thumb.y && y < thumb.y + thumb.height {
                self.drag = Drag::Scrollbar(y - thumb.y);
            } else if let Some(t) = self.tabs.get(self.active) {
                let _ = track;
                let page = t.extent.2 * 0.88;
                self.send(Cmd::ScrollTo(t.extent.0 + if y < thumb.y { -page } else { page }));
            }
            return;
        }
        if self.on_page() {
            self.focus = Focus::Page;
            self.set_suggestions(vec![]);
            self.show_url();
            let (px, py) = self.page_point();
            if button == 0 {
                self.drag = Drag::Page;
            }
            return self.send(Cmd::Pointer(Pointer::Down, px, py, button, m));
        }
        if !self.offer.is_empty() && self.offer_rect().contains(x, y) {
            if let Some(i) = self.offer_buttons().iter().position(|b| b.contains(x, y)).filter(|_| button == 0) {
                self.take_offer(i == 0);
            }
        } else if y < TAB_BAR_H {
            self.click_tab_bar(button);
        } else if y < TAB_BAR_H + TOOLBAR_H {
            self.click_toolbar(button, m);
        } else if self.console_open && self.console_rect().contains(x, y) {
            self.click_console(button);
        }
    }

    fn click_tab_bar(&mut self, button: i32) {
        let (x, y) = self.mouse;
        if let Some(i) = self.window_buttons().iter().position(|r| r.contains(x, y)) {
            if button == 0 {
                self.requests.push([Window::Minimize, Window::Maximize, Window::Close].into_iter().nth(i).unwrap());
            }
            return;
        }
        if self.add_button().contains(x, y) {
            return self.new_tab();
        }
        if let Some(i) = self.tab_arrows().iter().position(|r| r.is_some_and(|r| r.contains(x, y))) {
            let step = self.strip().2 * 3.0;
            return self.scroll_tabs(if i == 0 { -step } else { step });
        }
        if let Some(i) = self.tab_at(x, y) {
            match button {
                0 if self.closes(i) && self.tab_close(i).contains(x, y) => self.close(i),
                0 => {
                    self.activate(i);
                    let r = self.tab_rect(i);
                    self.drag = Drag::Tab(self.tabs[i].id, x - r.x, x, false);
                }
                1 => self.close(i),
                _ => self.tab_menu(i),
            }
            return;
        }
        if button == 0 {
            let twice = self.last_click.0.elapsed() < Duration::from_millis(450) && (self.last_click.1 - x).abs() < 6.0;
            self.last_click = (Instant::now(), if twice { -100.0 } else { x });
            self.requests.push(if twice { Window::Maximize } else { Window::Move });
        }
    }
    fn new_tab(&mut self) {
        self.open(HOME, true);
        self.focus_address();
    }
    /// The bar is not there while something fills the screen.
    fn show_address(&mut self) {
        if self.stage.is_some() {
            self.leave_stage();
        } else if self.fullscreen {
            self.toggle_fullscreen();
        }
        self.focus_address();
    }
    fn focus_address(&mut self) {
        self.focus = Focus::Page;
        self.show_url();
        // What was typed before is gone, and so is the list for it.
        self.set_suggestions(vec![]);
        self.focus = Focus::Address;
        self.panel = None;
        self.address.all();
        self.redraw = true;
    }

    fn click_toolbar(&mut self, button: i32, m: Mods) {
        let (x, y) = self.mouse;
        if self.star().contains(x, y) {
            return self.bookmark();
        }
        if self.site_button().contains(x, y) {
            return self.toggle_site();
        }
        if self.address_rect().contains(x, y) {
            let twice = self.last_click.0.elapsed() < Duration::from_millis(450) && (self.last_click.1 - x).abs() < 4.0;
            self.last_click = (Instant::now(), x);
            if self.focus != Focus::Address {
                self.focus_address();
            } else if button == 0 {
                let i = self.address_index(x);
                self.address.caret = i;
                if twice {
                    return self.address.mark_word();
                }
                if !m.1 {
                    self.address.anchor = i;
                }
                self.drag = Drag::Address;
            }
            return;
        }
        self.focus = Focus::Page;
        self.show_url();
        if button != 0 {
            return;
        }
        match [10.0, 44.0, 78.0, 112.0].iter().position(|&b| icon_button(b).contains(x, y)) {
            Some(0) => self.send(Cmd::Traverse(-1)),
            Some(1) => self.send(Cmd::Traverse(1)),
            Some(2) => self.reload(),
            Some(3) => self.go(HOME),
            _ if self.console_button().contains(x, y) => self.toggle_console(),
            _ if self.menu_button().contains(x, y) => self.app_menu(),
            _ if self.files_button().is_some_and(|r| r.contains(x, y)) => self.toggle_files(),
            _ => {}
        }
    }
    fn reload(&mut self) {
        self.send(if self.tabs.get(self.active).is_some_and(|t| t.loading) { Cmd::Stop } else { Cmd::Reload });
    }
    pub fn wheel(&mut self, dx: f32, dy: f32, m: Mods) {
        if let Some(n) = &mut self.menu {
            let max = n.items.len() - n.rows;
            n.first = (n.first as i32 + if dy > 0.0 { 3 } else { -3 }).clamp(0, max as i32) as usize;
            n.at = n.under(self.mouse).or(n.at);
            self.redraw = true;
            return;
        }
        if self.wheel_panel(dy) || self.wheel_console(dy) {
            return;
        }
        if self.mouse.1 < TAB_BAR_H && !self.fullscreen {
            return self.scroll_tabs(if dy != 0.0 { dy } else { dx });
        }
        if m.0 && dy != 0.0 {
            return self.set_zoom(if dy < 0.0 { 1 } else { -1 });
        }
        if self.on_page() || self.scrollbar().is_some_and(|s| s.0.contains(self.mouse.0, self.mouse.1)) {
            let (x, y) = self.page_point();
            let (dx, dy) = if m.1 { (dy, dx) } else { (dx, dy) };
            self.send(Cmd::Wheel(x, y, dx, dy, m));
        }
    }

    fn search(&mut self, step: i32) {
        self.send(Cmd::Find(self.find.get(), step));
    }
    fn close_find(&mut self) {
        self.find_open = false;
        self.focus = Focus::Page;
        self.send(Cmd::Find(String::new(), 0));
        self.redraw = true;
    }
    /// Asks before running downloads are lost. True when the window has to stay for now.
    pub fn hold(&mut self, running: usize, w: Window) -> bool {
        if running == 0 || self.sure {
            return false;
        }
        let message = format!("{running} indirme sürüyor. {} indirme yarıda kalır.", if w == Window::Quit { "Oxide'dan çıkarsan" } else { "Pencereyi kapatırsan" });
        (self.ask, self.menu, self.redraw) = (Some((Dialog { kind: "close".into(), message, input: Line::default() }, w)), None, true);
        self.requests.push(Window::Front);
        true
    }
    fn answer(&mut self, ok: bool) {
        if let Some((_, w)) = self.ask.take() {
            self.redraw = true;
            self.sure = ok;
            return if ok { self.requests.push(w) };
        }
        if let Some(d) = self.tabs.get_mut(self.active).and_then(|t| t.dialog.take()) {
            self.send(Cmd::Answer(ok.then(|| d.input.get())));
        }
        self.redraw = true;
    }

    pub fn key(&mut self, k: Key) {
        let (ctrl, shift, alt) = k.mods;
        if !k.down {
            if self.focus == Focus::Page && !self.dialog_open() {
                self.send(Cmd::Key(k));
            }
            return;
        }
        self.redraw = true;
        if self.shortcut(&k) {
            return;
        }
        if let Some(n) = &mut self.menu {
            let last = n.items.len() - 1;
            match k.key.as_str() {
                "Escape" => self.menu = None,
                "ArrowDown" => n.at = Some(n.at.map_or(0, |a| (a + 1).min(last))),
                "ArrowUp" => n.at = Some(n.at.map_or(last, |a| a.saturating_sub(1))),
                "Enter" | " " => {
                    if let Some(i) = self.menu.take().and_then(|n| n.chosen()) {
                        self.run(i);
                    }
                }
                _ => {}
            }
            if let Some(n) = &mut self.menu {
                let a = n.at.unwrap_or(0);
                n.first = n.first.clamp((a + 1).saturating_sub(n.rows), a);
            }
            return;
        }
        if k.key == "Escape" && self.stage.is_some() {
            return self.leave_stage();
        }
        if k.key == "Escape" && !self.dialog_open() && self.panel.take().is_some() {
            return;
        }
        if self.dialog_open() {
            match k.key.as_str() {
                "Enter" => self.answer(true),
                "Escape" => self.answer(false),
                _ => {
                    if let Some(d) = self.tabs[self.active].dialog.as_mut().filter(|d| d.kind == "prompt" && self.ask.is_none()) {
                        d.input.key(&k);
                    }
                }
            }
            return;
        }
        match self.focus {
            Focus::Page => {
                if k.key == "Escape" && self.fullscreen {
                    return self.toggle_fullscreen();
                }
                if k.key == "Escape" && self.tabs[self.active].loading {
                    self.send(Cmd::Stop);
                }
                // AltGr reports as Ctrl+Alt; the text it types is what counts.
                let mods = if ctrl && alt && !k.text.is_empty() { (false, shift, false) } else { k.mods };
                self.send(Cmd::Key(Key { mods, ..k }));
            }
            Focus::Address => self.address_key(k),
            Focus::Find => match k.key.as_str() {
                "Escape" => self.close_find(),
                "Enter" => self.search(if shift { -1 } else { 1 }),
                _ => {
                    if self.find.key(&k) {
                        self.search(0);
                    }
                }
            },
            Focus::Console | Focus::Filter => self.console_key(&k),
        }
    }

    fn address_key(&mut self, k: Key) {
        match k.key.as_str() {
            "Enter" => {
                let t = self.suggestion().map_or_else(|| crate::net::typed(&self.address.get()), |s| s.1.clone());
                match (t.trim().is_empty(), k.mods.2) {
                    (true, _) => {}
                    (_, true) => self.open(&t, true),
                    _ => self.go(&t),
                }
            }
            "Escape" => {
                self.focus = Focus::Page;
                self.set_suggestions(vec![]);
                self.show_url();
            }
            "ArrowDown" | "ArrowUp" if !self.suggest.is_empty() => {
                let n = self.suggest.len();
                self.suggest_at = Some(match (self.suggest_at, k.key == "ArrowDown") {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                });
            }
            _ => {
                if self.address.key(&k) {
                    self.set_suggestions(profile::suggest(&self.address.get(), 7));
                }
            }
        }
    }

    /// Browser shortcuts, which pages cannot intercept.
    fn shortcut(&mut self, k: &Key) -> bool {
        let (ctrl, shift, alt) = k.mods;
        let key = k.key.to_lowercase();
        if ctrl && !alt {
            match key.as_str() {
                "t" if shift => self.reopen(),
                "n" => self.requests.push(Window::New(Opening { private: shift, ..Default::default() })),
                "q" if shift => self.requests.push(Window::Quit),
                "j" if !shift => self.toggle_files(),
                "t" => self.new_tab(),
                "w" | "f4" => self.close(self.active),
                "l" => self.show_address(),
                "r" => self.send(Cmd::Reload),
                "f" => {
                    self.find_open = true;
                    self.focus = Focus::Find;
                    self.find.all();
                }
                "u" if !shift => self.show_source(),
                "s" if !shift => self.send(Cmd::Save(false)),
                "p" => self.send(if shift { Cmd::Save(true) } else { Cmd::Print }),
                "g" if self.find_open => self.search(if shift { -1 } else { 1 }),
                "," => self.open("oxide://settings", true),
                "h" => self.open("oxide://history", true),
                "b" if shift => self.open("oxide://bookmarks", true),
                "d" => self.bookmark(),
                "i" | "j" if shift => self.toggle_console(),
                "+" | "=" => self.set_zoom(1),
                "-" => self.set_zoom(-1),
                "0" => self.set_zoom(0),
                "tab" | "pagedown" | "pageup" => {
                    let n = self.tabs.len();
                    let back = shift && key == "tab" || key == "pageup";
                    self.activate((self.active + if back { n - 1 } else { 1 }) % n.max(1));
                }
                d if d.len() == 1 && ("1"..="9").contains(&d) => {
                    let i = d.parse::<usize>().unwrap() - 1;
                    self.activate(if i == 8 { self.tabs.len() - 1 } else { i.min(self.tabs.len() - 1) });
                }
                _ => return false,
            }
            return true;
        }
        match (key.as_str(), alt) {
            ("arrowleft", true) => self.send(Cmd::Traverse(-1)),
            ("arrowright", true) => self.send(Cmd::Traverse(1)),
            ("home", true) => self.go(HOME),
            ("d", true) => self.show_address(),
            ("f4", true) => self.requests.push(Window::Close),
            ("f5", _) => self.send(Cmd::Reload),
            ("f6", _) => self.show_address(),
            ("f3", _) if self.find_open => self.search(if shift { -1 } else { 1 }),
            ("f11", _) => self.toggle_fullscreen(),
            ("f12", _) => self.toggle_console(),
            _ => return false,
        }
        true
    }
    /// Ends all pages; called when the window goes away.
    pub fn shut(&mut self) -> Ending {
        self.offer.clear();
        for t in &self.tabs {
            let _ = t.tx.send(Cmd::Close);
        }
        self.done.0 = None;
        Ending(std::mem::replace(&mut self.done.1, channel().1), self.private)
    }

    /// When something has to happen without new events.
    pub fn wake(&self) -> Option<Instant> {
        let turning = self.tabs.iter().any(|t| t.loading).then(|| Instant::now() + Duration::from_millis(90));
        [turning, self.unsaved, self.stage_due(), self.touch_due()].into_iter().flatten().min()
    }
    /// Does what `wake` was waiting for.
    pub fn tick(&mut self) {
        self.redraw |= self.tabs.iter().any(|t| t.loading);
        self.stage_tick();
        self.touch_tick();
        if self.unsaved.is_some_and(|t| t <= Instant::now()) {
            self.keep_tabs();
        }
    }
    pub fn window_title(&self) -> String {
        let name = if self.private { "Oxide (gizli)" } else { "Oxide" };
        self.tabs.get(self.active).map_or(name.into(), |t| format!("{} – {name}", t.title))
    }

    // ───────────────────────── drawing ─────────────────────────

    /// Draws the whole window into `canvas`.
    pub fn draw(&mut self) {
        let (w, h) = self.size;
        let mut pm = match self.canvas.take() {
            Some(p) if (p.width(), p.height()) == (w, h) => p,
            _ => match Pixmap::new(w, h) {
                Some(p) => p,
                None => return,
            },
        };
        self.redraw = false;
        let th = theme::of_window(self.private);
        let a = self.page_area();
        let s = self.scale;
        let (top, rows) = ((a.y * s).round() as u32, (a.height * s).round() as u32);
        let frame = self.tabs.get(self.active).and_then(|t| t.frame.as_ref());
        if frame.is_none_or(|f| f.width() < w || f.height() < rows) {
            fill_rect(&mut pm, 0.0, top as f32, w as f32, rows as f32, if frame.is_some() { Color::WHITE } else { th.blank });
        }
        if let Some(f) = frame {
            blit_rows(&mut pm, f, top, rows);
        }
        let mut ui = Ui { pm: &mut pm, fonts: &self.fonts, s, th };
        if let Some((_, thumb)) = self.scrollbar() {
            let hot = matches!(self.drag, Drag::Scrollbar(_)) || thumb.contains(self.mouse.0, self.mouse.1);
            ui.round(thumb, 4.0, Color::rgba(110, 118, 132, if hot { 220 } else { 150 }));
        }
        if !self.fullscreen {
            self.draw_tabs(&mut ui);
            self.draw_toolbar(&mut ui);
            if self.console_open {
                self.draw_console(&mut ui);
            }
            self.draw_status(&mut ui);
            if !self.offer.is_empty() {
                self.draw_offer(&mut ui);
            }
        }
        self.draw_stage(&mut ui);
        if self.find_open {
            self.draw_find(&mut ui);
        }
        if let Some(d) = self.ask.as_ref().map(|a| &a.0).or_else(|| self.tabs.get(self.active)?.dialog.as_ref()) {
            self.draw_dialog(&mut ui, d);
        }
        if self.focus == Focus::Address {
            self.draw_suggestions(&mut ui);
        }
        self.draw_panel(&mut ui);
        if let Some(n) = &self.menu {
            ui.round(n.area, 8.0, th.panel);
            ui.outline(n.area, 8.0, th.edge);
            for (row, i) in (n.first..n.first + n.rows).enumerate() {
                let r = Rect { x: n.area.x + 4.0, y: n.area.y + 4.0 + row as f32 * ROW_H, width: n.area.width - 8.0, height: ROW_H };
                if n.at == Some(i) {
                    ui.round(r, 5.0, th.mark(70));
                }
                let r = Rect { x: r.x + 10.0, width: r.width - 16.0, ..r };
                // Only entries of the browser itself name a key.
                match n.items[i].0.split_once('\t').filter(|_| !matches!(n.items[i].1, Act::Choose(..))) {
                    Some((t, key)) => {
                        let w = self.fonts.measure_text(key, 11.5, false, false) + 6.0;
                        ui.label(Rect { width: r.width - w, ..r }, t, 13.0, false, false, th.text);
                        ui.label(Rect { x: r.x + r.width - w, width: w, ..r }, key, 11.5, false, false, th.muted);
                    }
                    None => ui.label(r, &n.items[i].0, 13.0, false, false, th.text),
                }
            }
        }
        self.canvas = Some(pm);
    }

    fn hot(&self, r: Rect) -> bool {
        r.contains(self.mouse.0, self.mouse.1) && self.menu.is_none()
    }

    fn draw_tabs(&self, ui: &mut Ui) {
        let (w, th) = (self.dims().0, ui.th);
        let bar = Rect { x: 0.0, y: 0.0, width: w, height: TAB_BAR_H };
        ui.rect(bar, th.bar);
        let (p, (a, b, _)) = (self.pinned(), self.strip());
        let held = match self.drag {
            Drag::Tab(id, grip, _, true) => self.place_of(id).map(|i| (i, self.mouse.0 - grip)),
            _ => None,
        };
        let draw = |ui: &mut Ui, i: usize| {
            let r = self.tab_rect(i);
            // The one that is held follows the pointer, above the others.
            let r = match held.filter(|h| h.0 == i) {
                Some((_, x)) if i < p => Rect { x: x.clamp(8.0, a - PINNED_W), ..r },
                Some((_, x)) => Rect { x: x.clamp(a, (b - r.width).max(a)), ..r },
                None => r,
            };
            self.draw_tab(ui, i, r);
        };
        (p..self.tabs.len()).filter(|&i| held.is_none_or(|h| h.0 != i)).for_each(|i| draw(ui, i));
        if let Some((i, _)) = held.filter(|h| h.0 >= p) {
            draw(ui, i);
        }
        // Covers what of a long row sticks out.
        ui.rect(Rect { width: a - 2.0, ..bar }, th.bar);
        ui.rect(Rect { x: b, width: w - b, ..bar }, th.bar);
        for (r, f) in self.tab_arrows().into_iter().zip([draw_icon_back as fn(&mut Pixmap, f32, f32, f32, Color), draw_icon_forward]) {
            if let Some(r) = r {
                ui.rect(r, if self.hot(r) { th.hot } else { th.bar });
                ui.icon(r, f, th.text);
            }
        }
        (0..p).filter(|&i| held.is_none_or(|h| h.0 != i)).for_each(|i| draw(ui, i));
        if let Some((i, _)) = held.filter(|h| h.0 < p) {
            draw(ui, i);
        }
        let add = self.add_button();
        if self.hot(add) {
            ui.round(add, 6.0, th.hot);
        }
        ui.icon(add, draw_icon_plus, th.text);
        let [min, max, close] = self.window_buttons();
        if self.private {
            ui.label(Rect { x: min.x - 50.0, width: 44.0, ..min }, "Gizli", 12.0, true, false, th.accent);
        }
        for (r, f, c) in [(min, draw_icon_minimize as fn(&mut Pixmap, f32, f32, f32, Color), th.hot), (max, draw_icon_maximize, th.hot), (close, cross, Color::rgb(220, 38, 38))] {
            let hot = self.hot(r);
            if hot {
                ui.rect(r, c);
            }
            ui.icon(r, f, if hot && r.x == close.x { Color::WHITE } else { th.text });
        }
    }
    fn draw_tab(&self, ui: &mut Ui, i: usize, r: Rect) {
        let (t, on, th) = (&self.tabs[i], i == self.active, ui.th);
        let bg = if on { th.tool } else if self.hot(r) { th.hot } else { th.tab };
        ui.round(Rect { height: r.height + 5.0, ..r }, 7.0, bg);
        if on {
            ui.rect(Rect { x: r.x + 8.0, width: r.width - 16.0, height: 2.0, ..r }, th.accent);
        }
        let ic = Rect { x: r.x + if t.pinned { (r.width - 16.0) * 0.5 } else { 10.0 }, y: r.y + 8.0, width: 16.0, height: 16.0 };
        if t.loading {
            // Dots chasing each other.
            let k = (self.start.elapsed().as_millis() / 90) as usize;
            for d in 0..8 {
                let a = d as f32 * std::f32::consts::FRAC_PI_4;
                let fade = 60 + 195 * ((d + 8 - k % 8) % 8) as u32 / 7;
                ui.round(Rect { x: ic.x + 6.7 + 5.5 * a.cos(), y: ic.y + 6.7 + 5.5 * a.sin(), width: 2.8, height: 2.8 }, 1.4, th.mark(fade as u8));
            }
        } else if let Some(p) = &t.icon {
            blit_icon(ui.pm, p, (ic.x * ui.s).round(), (ic.y * ui.s).round(), 16.0 * ui.s);
        } else if t.pinned {
            // Without a picture the first letter tells them apart.
            let c = t.title.chars().find(|c| c.is_alphanumeric()).unwrap_or('•').to_uppercase().to_string();
            ui.round(ic, 8.0, th.mark(if t.asleep { 90 } else { 170 }));
            let w = self.fonts.measure_text(&c, 11.0, true, false);
            ui.label(Rect { x: ic.x + (16.0 - w) * 0.5, width: w + 4.0, ..ic }, &c, 11.0, true, false, Color::WHITE);
        } else {
            ui.round(Rect { x: ic.x + 3.0, y: ic.y + 3.0, width: 10.0, height: 10.0 }, 5.0, th.mark(if t.asleep { 70 } else { 170 }));
        }
        if t.pinned {
            return;
        }
        let c = Rect { x: r.x + r.width - 24.0, ..self.tab_close(i) };
        let closes = self.closes(i);
        ui.label(Rect { x: r.x + 32.0, width: if closes { c.x - r.x - 36.0 } else { r.width - 38.0 }, ..r }, &t.title, 12.5, on, false, if on { th.text } else { th.muted });
        if !closes {
            return;
        }
        if self.hot(c) {
            ui.round(c, 9.0, th.hover);
        }
        ui.icon(c, cross, th.muted);
    }

    fn draw_toolbar(&self, ui: &mut Ui) {
        let th = ui.th;
        let w = self.dims().0;
        let bar = Rect { x: 0.0, y: TAB_BAR_H, width: w, height: TOOLBAR_H };
        ui.rect(bar, th.tool);
        ui.rect(Rect { y: bar.y + bar.height - 1.0, height: 1.0, ..bar }, th.edge);
        let Some(t) = self.tabs.get(self.active) else { return };
        let dim = |on: bool| if on { th.text } else { th.faint };
        let reload: fn(&mut Pixmap, f32, f32, f32, Color) = if t.loading { cross } else { draw_icon_reload };
        for (x, f, c) in [(10.0, draw_icon_back as fn(&mut Pixmap, f32, f32, f32, Color), dim(t.back)), (44.0, draw_icon_forward, dim(t.forward)), (78.0, reload, th.text), (112.0, draw_icon_home, th.text)] {
            let r = icon_button(x);
            if self.hot(r) {
                ui.round(r, 6.0, th.hover);
            }
            ui.icon(r, f, c);
        }
        let m = self.menu_button();
        if self.hot(m) {
            ui.round(m, 6.0, th.hover);
        }
        for i in 0..3 {
            ui.round(Rect { x: m.x + 14.2, y: m.y + 7.5 + i as f32 * 6.0, width: 3.2, height: 3.2 }, 1.6, th.text);
        }
        if let (Some(r), Some(part)) = (self.files_button(), self.files) {
            let open = matches!(self.panel, Some(Panel::Files(_)));
            if open || self.hot(r) {
                ui.round(r, 6.0, if open { th.mark(55) } else { th.hover });
            }
            ui.icon(r, draw_icon_download, if part.is_some() { th.accent } else { th.text });
            if let Some(k) = part {
                let line = Rect { x: r.x + 5.0, y: r.y + r.height - 4.0, width: r.width - 10.0, height: 2.5 };
                ui.rect(line, th.edge);
                ui.rect(Rect { width: line.width * k, ..line }, th.accent);
            }
        }
        let a = self.address_rect();
        let focused = self.focus == Focus::Address;
        ui.round(a, 15.0, th.field);
        ui.outline(a, 15.0, if focused { th.accent } else { th.edge });
        let site = self.site_button();
        if self.hot(site) || matches!(self.panel, Some(Panel::Site(_))) {
            ui.round(site, 12.0, th.hover);
        }
        match self.trust(t) {
            Trust::Secure => ui.icon(site, draw_icon_lock, th.muted),
            Trust::Own => ui.outline(Rect { x: site.x + 8.0, y: site.y + 7.0, width: 10.0, height: 10.0 }, 5.0, th.accent),
            Trust::Open | Trust::Failed => ui.icon(site, draw_icon_info, th.error),
            Trust::Disk | Trust::Page => ui.icon(site, draw_icon_info, th.muted),
        }
        ui.line(self.address_text(), &self.address, 13.0, false, focused, "Adres yaz ya da web'de ara");
        let star = self.star();
        ui.label(Rect { x: star.x + 7.0, ..star }, if self.marked { "★" } else { "☆" }, 15.0, false, false, if self.marked || self.hot(star) { th.accent } else { th.muted });
        let c = self.console_button();
        if self.console_open || self.hot(c) {
            ui.round(c, 6.0, if self.console_open { th.mark(55) } else { th.hover });
        }
        ui.label(Rect { x: c.x + 8.0, ..c }, ">_", 13.0, true, true, if self.console_open { th.accent } else { th.text });
    }

    fn draw_status(&self, ui: &mut Ui) {
        let th = ui.th;
        let (w, h) = self.dims();
        let r = Rect { x: 0.0, y: h - STATUS_H, width: w, height: STATUS_H };
        ui.rect(r, th.bar);
        ui.rect(Rect { height: 1.0, ..r }, th.edge);
        let Some(t) = self.tabs.get(self.active) else { return };
        let left = match (&t.link, self.note.as_ref().or(t.status.as_ref())) {
            (Some(l), _) => l.clone(),
            (_, Some(s)) => s.clone(),
            // The whole name of a tab that has no room for it.
            _ if self.mouse.1 < TAB_BAR_H && self.menu.is_none() && self.tab_at(self.mouse.0, self.mouse.1).is_some() => {
                let t = &self.tabs[self.tab_at(self.mouse.0, self.mouse.1).unwrap()];
                format!("{} — {}", t.title, t.url)
            }
            _ if t.loading => format!("Yükleniyor: {}", t.url),
            _ => "Hazır".into(),
        };
        ui.label(Rect { x: 10.0, width: w - 240.0, ..r }, &left, 11.5, false, false, th.muted);
        if (t.zoom - 1.0).abs() > 0.01 {
            ui.label(Rect { x: w - 215.0, width: 50.0, ..r }, &format!("%{:.0}", t.zoom * 100.0), 11.5, false, false, th.muted);
        }
        ui.label(Rect { x: w - 160.0, width: 150.0, ..r }, "Oxide Engine • Pure Rust", 11.5, true, false, th.accent);
    }

    fn draw_find(&self, ui: &mut Ui) {
        let th = ui.th;
        let r = self.find_rect();
        ui.round(r, 9.0, th.panel);
        ui.outline(r, 9.0, if self.focus == Focus::Find { th.accent } else { th.edge });
        ui.line(Rect { x: r.x + 12.0, width: r.width - 170.0, ..r }, &self.find, 13.0, false, self.focus == Focus::Find, "Sayfada bul");
        let (a, n) = self.tabs.get(self.active).map_or((0, 0), |t| t.found);
        if !self.find.text.is_empty() {
            ui.label(Rect { x: r.x + r.width - 152.0, width: 52.0, ..r }, &format!("{a}/{n}"), 12.0, false, false, if n == 0 { th.error } else { th.muted });
        }
        for (b, l) in self.find_buttons().into_iter().zip(["▲", "▼", ""]) {
            if self.hot(b) {
                ui.round(b, 6.0, th.hover);
            }
            if l.is_empty() { ui.icon(b, cross, th.text) } else { ui.label(Rect { x: b.x + 9.0, ..b }, l, 11.0, false, false, th.text) }
        }
    }

    fn draw_dialog(&self, ui: &mut Ui, d: &Dialog) {
        let th = ui.th;
        ui.rect(self.page_area(), Color::rgba(0, 0, 0, 110));
        let r = self.dialog_rect();
        ui.round(r, 12.0, th.panel);
        ui.outline(r, 12.0, th.edge);
        let own = d.kind == "close";
        let head = if own { "İndirmeler bitmedi".into() } else { format!("{} diyor ki", crate::net::host_of(&self.tabs[self.active].url).unwrap_or("Bu sayfa".into())) };
        ui.label(Rect { x: r.x + 20.0, y: r.y + 12.0, width: r.width - 40.0, height: 22.0 }, &head, 13.0, true, false, th.accent);
        let max = r.width - 40.0;
        let lines = wrap(&self.fonts, &d.message, 13.5, max);
        let prompt = d.kind == "prompt";
        for (i, l) in lines.iter().take(if prompt { 3 } else { 5 }).enumerate() {
            ui.label(Rect { x: r.x + 20.0, y: r.y + 40.0 + i as f32 * 20.0, width: max, height: 20.0 }, l, 13.5, false, false, th.text);
        }
        if prompt {
            let f = Rect { x: r.x + 20.0, y: r.y + 108.0, width: max, height: 32.0 };
            ui.round(f, 6.0, th.field);
            ui.outline(f, 6.0, th.accent);
            ui.line(Rect { x: f.x + 10.0, width: f.width - 20.0, ..f }, &d.input, 13.0, false, true, "");
        }
        for (b, l) in self.dialog_buttons().into_iter().zip(if own { ["Vazgeç", "Kapat"] } else { ["İptal", "Tamam"] }).skip((d.kind == "alert") as usize) {
            let main = matches!(l, "Tamam" | "Kapat");
            ui.round(b, 7.0, if main { th.accent } else { th.edge });
            ui.label(Rect { x: b.x + (b.width - self.fonts.measure_text(l, 13.0, true, false)) * 0.5, ..b }, l, 13.0, true, false, if main { Color::WHITE } else { th.text });
        }
    }

    fn draw_suggestions(&self, ui: &mut Ui) {
        let th = ui.th;
        let Some(r) = self.suggest_rect() else { return };
        ui.round(r, 10.0, th.panel);
        ui.outline(r, 10.0, th.edge);
        let under = self.suggest_under();
        for (i, (t, u)) in self.suggest.iter().enumerate() {
            let q = Rect { x: r.x + 4.0, y: r.y + 4.0 + i as f32 * 32.0, width: r.width - 8.0, height: 32.0 };
            if self.suggest_at == Some(i) {
                ui.round(q, 6.0, th.mark(60));
            } else if under == Some(i) {
                ui.round(q, 6.0, th.hover);
            }
            let half = q.width * 0.45;
            ui.label(Rect { x: q.x + 12.0, width: half - 20.0, ..q }, if t.is_empty() { u } else { t }, 13.0, false, false, th.text);
            ui.label(Rect { x: q.x + half, width: q.width - half - 12.0, ..q }, u, 12.0, false, false, th.muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};

    /// The browser without a window: input goes in, `canvas` and state come out.
    pub(in crate::shell) struct Driver {
        pub app: App,
        pub rx: Receiver<(u64, Event)>,
    }
    impl Driver {
        pub fn new(url: &str) -> Driver {
            Driver::with(url, false)
        }
        pub fn with(url: &str, private: bool) -> Driver {
            let (tx, rx) = channel();
            let emit: Emit = Arc::new(move |id, e| drop(tx.send((id, e))));
            let mut app = App::new(emit, (1000, 700), 1.0, private);
            app.open(url, true);
            Driver { app, rx }
        }
        pub fn run(&mut self, time: Duration) {
            let end = Instant::now() + time;
            while let Ok((id, e)) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                self.app.event(id, e);
            }
        }
        /// Runs until `f` holds. The limit is long, because the computer may have other work to do.
        pub fn until(&mut self, what: &str, f: impl Fn(&App) -> bool) {
            let end = Instant::now() + Duration::from_secs(60);
            while !f(&self.app) {
                match self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                    Ok((id, e)) => self.app.event(id, e),
                    Err(_) => panic!("timed out waiting for: {what}; title {:?}, console {:?}", self.tab().title, *self.tab().console),
                }
            }
        }
        pub fn ready(&mut self) {
            self.until("page", |a| a.tabs[a.active].frame.is_some() && !a.tabs[a.active].loading);
        }
        pub fn title(&mut self, t: &str) {
            self.until(t, |a| a.tabs[a.active].title == t);
        }
        pub fn tab(&self) -> &Tab {
            &self.app.tabs[self.app.active]
        }
        pub fn at(&mut self, x: f32, y: f32) {
            self.app.mouse_move(x, y, Mods::default());
        }
        pub fn click(&mut self, x: f32, y: f32, button: i32) {
            self.at(x, y);
            self.app.mouse_button(button, true, Mods::default());
            self.app.mouse_button(button, false, Mods::default());
        }
        /// Clicks a point of the page.
        pub fn page(&mut self, x: f32, y: f32) {
            self.click(x, y + TAB_BAR_H + TOOLBAR_H, 0);
        }
        pub fn press(&mut self, key: &str, mods: Mods) {
            for down in [true, false] {
                let text = if key.chars().count() == 1 && !mods.0 { key.to_string() } else { String::new() };
                self.app.key(Key { down, key: key.into(), code: String::new(), text, repeat: false, mods });
            }
        }
        pub fn write(&mut self, s: &str) {
            s.chars().for_each(|c| self.press(&c.to_string(), Mods::default()));
        }
        pub fn eval(&mut self, src: &str) -> String {
            let n = self.tab().console.len();
            self.app.send(Cmd::Eval(src.into()));
            self.until(src, |a| a.tabs[a.active].console.len() > n);
            self.tab().console.last().unwrap().1.clone()
        }
    }
    const SHIFT: Mods = (false, true, false);

    pub(in crate::shell) fn page(body: &str) -> String {
        format!("data:text/html;charset=utf-8,{}", crate::net::percent_encode(&format!("<!DOCTYPE html><title>t</title><style>body{{margin:0;font:16px Arial}}</style>{body}")).replace('+', "%20"))
    }

    #[test]
    fn typing_and_selecting_in_fields() {
        let mut d = Driver::new(&page("<input id=a style='position:absolute;left:10px;top:10px;width:200px' oninput='document.title=this.value'><textarea id=b style='position:absolute;left:10px;top:60px;width:200px;height:80px'></textarea>"));
        d.ready();
        d.page(50.0, 20.0);
        d.write("merhaba dünya");
        d.title("merhaba dünya");
        d.press("ArrowLeft", (true, true, false));
        d.write("X");
        d.title("merhaba X");
        d.press("a", CTRL);
        d.press("Backspace", Mods::default());
        d.write("ş");
        d.title("ş");
        d.page(50.0, 100.0);
        d.write("ab");
        d.press("Enter", Mods::default());
        d.write("cd");
        d.press("ArrowUp", Mods::default());
        d.write("!");
        assert_eq!(d.eval("b.value"), "\"ab!\ncd\"");
        assert_eq!(d.eval("[b.selectionStart, document.activeElement.id].join()"), "\"3,b\"");
        d.press("Home", SHIFT);
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("b.selectionStart + ':' + b.selectionEnd"), "\"0:3\"");
    }

    #[test]
    fn navigation_history_and_tabs() {
        let two = page("<title>iki</title><p>iki");
        let mut d = Driver::new(&page(&format!("<a href='{two}' style='position:absolute;left:0;top:0;width:300px;height:40px'>git</a><script>addEventListener('click', e => 0)</script>")));
        d.ready();
        assert!(!d.tab().back);
        d.at(20.0, 100.0);
        d.until("hover", |a| a.tabs[0].link.is_some() && a.tabs[0].cursor == Cursor::Pointer);
        d.page(20.0, 20.0);
        d.until("second page", |a| a.tabs[0].back && !a.tabs[0].loading);
        assert_eq!(d.tab().url, two);
        d.eval("history.pushState(1, '', '#x'); addEventListener('popstate', e => document.title = 'pop' + location.hash)");
        d.press("ArrowLeft", (false, false, true));
        d.title("pop");
        assert!(d.tab().back && d.tab().forward);
        d.press("ArrowLeft", (false, false, true));
        d.until("first page", |a| !a.tabs[0].back && !a.tabs[0].loading);
        assert!(d.tab().forward);
        // A middle click opens a background tab.
        d.click(20.0, 100.0, 1);
        d.until("tab", |a| a.tabs.len() == 2 && !a.tabs[1].loading);
        assert_eq!(d.app.active, 0);
        d.press("Tab", CTRL);
        assert_eq!(d.app.active, 1);
        d.press("w", CTRL);
        assert_eq!(d.app.tabs.len(), 1);
        d.press("T", (true, true, false));
        assert_eq!(d.app.tabs.len(), 2);
        d.press("w", CTRL);
        d.press("w", CTRL);
        assert_eq!(d.app.requests.pop(), Some(Window::Close));
    }

    #[test]
    fn scrolling_find_and_zoom() {
        let mut d = Driver::new(&page("<div style='height:3000px'>üst</div><b>Iğ</b>dır <i>son</i><div style='height:900px'></div>"));
        d.ready();
        d.at(300.0, 300.0);
        d.app.wheel(0.0, 300.0, Mods::default());
        d.until("wheel", |a| (a.tabs[0].extent.0 - 300.0).abs() < 1.0);
        d.press("f", CTRL);
        d.write("ığdır");
        d.until("match", |a| a.tabs[0].found == (1, 1) && a.tabs[0].extent.0 > 2500.0);
        d.press("Escape", Mods::default());
        d.press("Home", Mods::default());
        d.until("top", |a| a.tabs[0].extent.0 == 0.0);
        // Dragging the thumb of the scroll bar.
        let (_, t) = d.app.scrollbar().unwrap();
        d.at(t.x + 2.0, t.y + 5.0);
        d.app.mouse_button(0, true, Mods::default());
        d.at(t.x + 2.0, 690.0);
        d.app.mouse_button(0, false, Mods::default());
        d.until("bottom", |a| a.tabs[0].extent.0 > 3000.0);
        d.press("+", CTRL);
        d.until("zoom", |a| (a.tabs[0].extent.2 - a.page_area().height / 1.1).abs() < 1.0);
        assert_eq!(d.eval("innerWidth"), "909");
    }

    #[test]
    fn text_that_sticks_is_selected_and_found_where_it_is_seen() {
        let mut d = Driver::new(&page("<div style='height:200px'></div><nav style='position:sticky;top:0;height:20px'>menu</nav><p style='margin:0'>below</p><div style='height:3000px'></div>"));
        d.ready();
        let (x, y) = (300.0, TAB_BAR_H + TOOLBAR_H);
        for by in [500.0, 700.0] {
            d.at(x, 300.0);
            d.app.wheel(0.0, by, Mods::default());
            let to = if by == 500.0 { 500.0 } else { 1200.0 };
            d.until("wheel", |a| (a.tabs[0].extent.0 - to).abs() < 1.0);
            d.at(1.0, y + 10.0);
            d.app.mouse_button(0, true, Mods::default());
            d.at(90.0, y + 10.0);
            d.app.mouse_button(0, false, Mods::default());
            assert_eq!(d.eval("String(getSelection())"), "\"menu\"");
            d.eval("getSelection().removeAllRanges()");
        }
        d.press("f", CTRL);
        d.write("menu");
        d.until("match", |a| a.tabs[0].found == (1, 1));
        assert_eq!(d.eval("Math.round(scrollY)"), "1200");
    }

    #[test]
    fn text_that_sticks_in_a_moved_box() {
        let mut d = Driver::new(&page("<div style='height:100px'></div><div style='transform:translateY(40px)'><div style='height:60px'></div><nav style='position:sticky;top:0;height:20px'>menu</nav><div style='height:3000px'></div></div>"));
        d.ready();
        let y = TAB_BAR_H + TOOLBAR_H;
        // Asks for the places of the texts before anything scrolls.
        d.click(300.0, y + 300.0, 0);
        d.app.wheel(0.0, 300.0, Mods::default());
        d.until("wheel", |a| (a.tabs[0].extent.0 - 300.0).abs() < 1.0);
        d.at(1.0, y + 50.0);
        d.app.mouse_button(0, true, Mods::default());
        d.at(90.0, y + 50.0);
        d.app.mouse_button(0, false, Mods::default());
        assert_eq!(d.eval("String(getSelection())"), "\"menu\"");
    }

    #[test]
    fn what_the_pointer_changes_is_drawn() {
        let mut d = Driver::new(&page("<style>body{margin:0}p{margin:0;height:50px;background:#f00}p:hover{background:#00f}</style><p></p>"));
        d.ready();
        let sees = |a: &App, blue: bool| a.tabs[0].frame.as_ref().and_then(|f| f.pixel(10, 10)).is_some_and(|p| (p.blue() > 200, p.red() > 200) == (blue, !blue));
        d.at(300.0, 400.0);
        d.until("red", |a| sees(a, false));
        d.at(300.0, TAB_BAR_H + TOOLBAR_H + 20.0);
        d.until("blue", |a| sees(a, true));
        d.at(300.0, 400.0);
        d.until("red again", |a| sees(a, false));
    }

    #[test]
    fn selection_select_boxes_and_dialogs() {
        let mut d = Driver::new(&page("<p style='margin:0;position:absolute;left:10px;top:10px'>Bir iki üç</p><select id=s style='position:absolute;left:10px;top:60px' onchange='document.title=value'><option>a<option>b<option>c</select><button style='position:absolute;left:10px;top:100px;width:90px;height:30px' onclick=\"document.title=prompt('ad?','x')\">sor</button>"));
        d.ready();
        let y = 20.0 + TAB_BAR_H + TOOLBAR_H;
        d.click(40.0, y, 0);
        d.click(40.0, y, 0);
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("getSelection().toString()"), "\"iki\"");
        d.at(8.0, y);
        std::thread::sleep(Duration::from_millis(520));
        d.app.mouse_button(0, true, Mods::default());
        d.at(300.0, y);
        d.app.mouse_button(0, false, Mods::default());
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("getSelection().toString()"), "\"Bir iki üç\"");
        d.page(20.0, 70.0);
        d.until("menu", |a| a.menu.is_some());
        d.press("ArrowDown", Mods::default());
        d.press("Enter", Mods::default());
        d.title("b");
        d.page(40.0, 115.0);
        d.until("dialog", |a| a.dialog_open());
        d.app.draw();
        d.write("Oya");
        d.press("Enter", Mods::default());
        d.title("Oya");
    }

    /// Serves pages on a port of its own. `f` gets path and headers of a request and
    /// answers with the lines after `HTTP/1.1` and the body. Returns the origin.
    pub(in crate::shell) fn site(host: &str, f: impl Fn(&str, &str) -> (String, String) + Send + 'static) -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind((host, 0)).unwrap();
        let origin = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let (mut s, mut got, mut b) = (s.unwrap(), vec![], [0u8; 4096]);
                while !got.ends_with(b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(n) if n > 0 => got.extend(&b[..n]),
                        _ => break,
                    }
                }
                let got = String::from_utf8_lossy(&got).into_owned();
                let (head, body) = f(got.split(' ').nth(1).unwrap_or("/"), &got);
                let _ = s.write_all(format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        origin
    }
    fn html(s: &str) -> (String, String) {
        ("200 OK\r\nContent-Type: text/html; charset=utf-8".into(), format!("<!DOCTYPE html><title>t</title><style>body{{margin:0}}</style>{s}"))
    }
    const PIXEL: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4' fill='red'/></svg>";

    #[test]
    fn a_site_cannot_pass_for_another() {
        let theirs = site("127.0.0.2", |path, _| match path {
            "/w.js" => ("200 OK\r\nContent-Type: text/javascript".into(), "postMessage('ran as ' + self.origin)".into()),
            "/p.svg" => ("200 OK\r\nContent-Type: image/svg+xml".into(), PIXEL.into()),
            _ => html("<script>localStorage.key1 = 'secret'; document.cookie = 'sid=1; SameSite=Strict'; document.title = 'victim'</script>"),
        });
        let t = theirs.clone();
        let own = site("127.0.0.1", move |path, _| match path {
            "/moved" => (format!("302 Found\r\nLocation: {t}/w.js"), String::new()),
            "/w.js" => ("200 OK\r\nContent-Type: text/javascript".into(), "postMessage('ran as ' + self.origin)".into()),
            _ => html(&format!(
                "<script>
                const their = '{t}', own = location.href, out = [], proto = (C, k, get) => Object.defineProperty(C.prototype, k, {{ get, configurable: true }});
                const tryIt = f => {{ try {{ f(); out.push('done'); }} catch (e) {{ out.push(e.name); }} }};
                const run = u => new Promise(r => {{ try {{ const w = new Worker(u); w.onmessage = e => r(e.data); w.onerror = () => r('error'); }} catch (e) {{ r(e.name); }} }});
                onload = async () => {{
                    const i = new Image; i.src = their + '/p.svg'; await i.decode();
                    const c = document.createElement('canvas'), g = c.getContext('2d');
                    // Whatever a page does to the built-in classes must not help it.
                    proto(Location, 'origin', () => their); proto(URL, 'origin', () => their); proto(HTMLImageElement, 'currentSrc', () => own); proto(HTMLImageElement, 'src', () => own);
                    WeakMap.prototype.get = () => undefined;
                    for (const u of [their + '/x', 'http://127.0.0.1:1/', own.replace('//', '//a:b@'), 'file:///C:/', 'about:blank']) tryIt(() => history.pushState(0, '', u));
                    out.push(await run(their + '/w.js'), await run('/moved'), await run('/w.js'), URL.createObjectURL(new Blob(['x'])).startsWith('blob:' + own.slice(0, -1)));
                    g.drawImage(i, 0, 0); tryIt(() => g.getImageData(0, 0, 1, 1)); tryIt(() => c.toDataURL());
                    const f = document.createElement('iframe'); tryIt(() => {{ if (HTMLCanvasElement.prototype.toDataURL.call(f).length > 6) throw new Error('pixels of a frame'); }});
                    tryIt(() => history.replaceState(1, '', '/other?a#b'));
                    document.title = out.join();
                }}</script>"
            )),
        });
        let mut d = Driver::new(&theirs);
        d.title("victim");
        d.app.go(&own);
        d.until("result", |a| a.tabs[0].title.contains(','));
        let denied = "SecurityError,".repeat(5);
        assert_eq!(d.tab().title, format!("{denied}SecurityError,error,ran as {own},true,SecurityError,SecurityError,done,done"));
        assert_eq!(d.eval("[location.href, document.cookie, localStorage.length].join()"), format!("\"{own}/other?a#b,,0\""));
        // Documents without an origin only change the part after the hash.
        d.app.go(&page("<script>const r = []; for (const u of ['file:///C:/', 'data:text/html,x', location.href + '#a']) try { history.replaceState(0, '', u); r.push('done'); } catch (e) { r.push(e.name); } document.title = r.join()</script>"));
        d.title("SecurityError,SecurityError,done");
    }

    #[test]
    fn pages_act_for_the_user_only_after_a_click() {
        let body = "<form id=f action=about:blank target=_blank></form><a id=l href=about:blank target=_blank>x</a>\
            <button style='position:absolute;left:0;top:0;width:100px;height:50px' onclick='setTimeout(go, 30); setTimeout(go, 60); setTimeout(go, 90)'>x</button>\
            <script>const go = () => { f.submit(); }, copy = s => navigator.clipboard.writeText(s).then(() => 'yes', e => e.name);
            onload = () => { go(); setTimeout(() => l.click(), 20); setTimeout(() => open('about:blank'), 40); setTimeout(async () => document.title = await copy('unasked') + document.execCommand('copy'), 60); }</script>";
        let mut d = Driver::new(&page(body));
        d.title("NotAllowedErrorfalse");
        d.run(Duration::from_millis(200));
        assert_eq!(d.app.tabs.len(), 1);
        d.page(20.0, 20.0);
        d.run(Duration::from_millis(500));
        assert_eq!((d.app.tabs.len(), d.app.active), (2, 1), "one click opens one tab");
        d.app.activate(0);
        d.page(20.0, 20.0);
        d.app.send(Cmd::Eval("copy('asked for').then(r => document.title = r)".into()));
        d.until("yes", |a| a.tabs[0].title == "yes");
        let all = COPIED.lock().unwrap().clone();
        assert!(all.contains(&"asked for".into()) && !all.contains(&"unasked".into()), "{all:?}");
    }

    #[test]
    fn files_do_not_come_unasked() {
        let _one = crate::settings::only_me();
        let file = |name: &str| (format!("200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename={name}"), "data".to_string());
        let ads = std::sync::atomic::AtomicUsize::new(0);
        let theirs = site("127.0.0.2", move |path, _| match path {
            // First a file, then a page: this must not end up in the tab.
            "/ad" if ads.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 => file("ad.bin"),
            "/ad" => html("<script>document.title = 'taken over'</script>"),
            p => file(&p[1..]),
        });
        let t = theirs.clone();
        let own = site("127.0.0.1", move |path, _| match path {
            "/sealed" => html(&format!("<title>page</title><iframe src='{t}/ad' sandbox=allow-scripts></iframe><iframe src='{t}/ad2' sandbox='allow-scripts allow-same-origin'></iframe>")),
            "/frames" => html(&format!("<title>page</title><iframe src='{t}/one.bin'></iframe><script>onload = () => setTimeout(() => document.body.append(Object.assign(document.createElement('iframe'), {{ src: '{t}/two.bin' }})), 50)</script>")),
            _ => html(""),
        });
        let mut d = Driver::new(&format!("{own}/sealed"));
        d.ready();
        d.run(Duration::from_millis(400));
        assert_eq!((d.tab().url.clone(), d.tab().status.clone(), d.app.tabs.len()), (format!("{own}/sealed"), None, 1));
        d.app.go(&format!("{own}/frames"));
        // One file is taken, for the next one the user is asked.
        d.until("question", |a| a.tabs[0].dialog.is_some());
        assert!(d.tab().status.as_ref().unwrap().contains("one"), "{:?}", d.tab().status);
        let asked = d.tab().dialog.as_ref().unwrap().message.clone();
        assert!(asked.contains("two.bin") && asked.contains("127.0.0.2"), "{asked}");
        d.press("Escape", Mods::default());
        d.until("refusal", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.contains("two")));
        assert!(d.tab().status.as_ref().unwrap().contains("engellendi") && d.tab().url.ends_with("/frames"));
        // What the user opens needs no question, however often.
        for n in ["a.bin", "b.bin", "c.bin"] {
            d.app.go(&format!("{theirs}/{n}"));
            d.until(n, |a| a.tabs[0].status.as_ref().is_some_and(|s| s.starts_with("İndirildi") && s.contains(&n[..1]) && s.contains(".bin") && !s.contains("two")));
        }
    }

    #[test]
    fn what_uses_up_a_click() {
        let _one = crate::settings::only_me();
        let own = site("127.0.0.1", |path, _| match path {
            "/reload" => html("<title>page</title><script>let n = 0; onload = () => setInterval(() => { if (++n < 5) { history.replaceState(0, '', '/' + n + '.bin'); history.go(.5); } }, 150)</script>"),
            "/list" => html("<title>page</title><form id=f action=about:blank target=_blank></form>\
                <select style='position:absolute;left:0;top:0;width:100px;height:30px' onchange='f.submit()'><option>A<option>B</select>\
                <button style='position:absolute;left:200px;top:0;width:100px;height:50px' onclick=\"history.back(); setTimeout(() => window.open('about:blank'), 200)\">x</button>\
                <script>history.pushState(1, '', '#1')</script>"),
            "/frames" => html("<title>page</title><body style='margin:0'><button style='position:absolute;left:0;top:0;width:100px;height:50px' onclick='add(++n)'>x</button>\
                <button style='position:absolute;left:200px;top:0;width:100px;height:50px' onclick='add(8); add(9)'>x</button>\
                <script>let n = 0; const add = i => document.body.append(Object.assign(document.createElement('iframe'), { src: `/${i}.bin` }))</script>"),
            p if p.ends_with(".bin") => (format!("200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=click{}", &p[1..]), "data".into()),
            _ => html(""),
        });
        // A page that loads itself again is not the user doing so.
        let mut d = Driver::new(&format!("{own}/reload"));
        d.until("question", |a| a.tabs[0].dialog.is_some());
        assert!(d.tab().dialog.as_ref().unwrap().message.contains("click2.bin"));
        d.press("Escape", Mods::default());
        // Every click may bring a file, also into frames, but only one.
        d.app.go(&format!("{own}/frames"));
        d.until("page", |a| a.tabs[0].url.ends_with("/frames") && !a.tabs[0].loading);
        for i in 1..=3 {
            d.page(20.0, 20.0);
            d.until("file", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.starts_with("İndirildi") && s.contains(&format!("click{i}"))));
            d.run(Duration::from_millis(150));
        }
        d.page(220.0, 20.0);
        d.until("file", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.starts_with("İndirildi") && (s.contains("click8") || s.contains("click9"))));
        d.run(Duration::from_millis(500));
        // The second one belongs to nobody. It is the first of its kind on this page and taken.
        assert!(d.tab().dialog.is_none());
        d.page(220.0, 20.0);
        d.until("question", |a| a.tabs[0].dialog.is_some());
        d.press("Escape", Mods::default());
        // Steps within a document leave the click alone, and choosing from a list is one.
        d.app.go(&format!("{own}/list"));
        d.until("page", |a| a.tabs[0].url.ends_with("/list#1") && !a.tabs[0].loading);
        d.page(220.0, 20.0);
        d.until("tab", |a| a.tabs.len() == 2);
        d.app.activate(0);
        d.page(20.0, 15.0);
        d.until("list", |a| a.menu.is_some());
        d.run(Duration::from_millis(5200));
        d.press("ArrowDown", Mods::default());
        let r = d.app.menu.as_ref().unwrap().area;
        d.click(r.x + 20.0, r.y + r.height - 14.0, 0);
        d.until("tab", |a| a.tabs.len() == 3);
    }

    #[test]
    fn a_page_cannot_keep_the_user_from_leaving() {
        let own = site("127.0.0.1", |path, _| match path {
            "/slow" => {
                std::thread::sleep(Duration::from_millis(600));
                html("<script>document.title = 'yeni'</script>")
            }
            _ => html("<script>document.title = 'eski'; setInterval(() => { location.href = '/' + Math.random() }, 40); setInterval(() => location.reload(), 70)</script>"),
        });
        let mut d = Driver::new(&own);
        d.title("eski");
        d.app.go(&format!("{own}/slow"));
        d.title("yeni");
    }

    #[test]
    fn suggestions_are_forgotten_with_their_list() {
        let (one, two) = (page("<script>document.title = 'bir'</script>"), page("<script>document.title = 'iki'</script>"));
        profile::toggle_bookmark(&one, "zeytin bir");
        profile::toggle_bookmark(&two, "zeytin iki");
        let mut d = Driver::new("about:blank");
        d.ready();
        let choose = |d: &mut Driver, n: usize| {
            d.press("l", CTRL);
            d.write("zeytin");
            assert_eq!(d.app.suggest.len(), 2);
            (0..n).for_each(|_| d.press("ArrowDown", Mods::default()));
        };
        choose(&mut d, 2);
        d.press("Enter", Mods::default());
        d.title("iki");
        d.ready();
        d.eval("window.mark = 1");
        // The address is still in the bar; the choice belonged to the list that is gone.
        d.press("l", CTRL);
        d.press("Enter", Mods::default());
        let again = (0..60).any(|_| {
            d.run(Duration::from_millis(50));
            d.eval("typeof mark") == "\"undefined\""
        });
        assert!(again && d.tab().url == two);
        choose(&mut d, 1);
        d.press("Escape", Mods::default());
        d.press("l", CTRL);
        d.press("Enter", Mods::default());
        d.run(Duration::from_millis(200));
        assert_eq!(d.tab().url, two);
        // The same after picking with the mouse, and after leaving for another tab.
        choose(&mut d, 0);
        let r = d.app.suggest_rect().unwrap();
        d.click(r.x + 20.0, r.y + 10.0, 0);
        d.title("bir");
        d.press("l", CTRL);
        d.press("Enter", Mods::default());
        d.run(Duration::from_millis(200));
        assert_eq!(d.tab().url, one);
        // Leaving the bar another way ends the list as well, and passing over it chooses nothing.
        choose(&mut d, 2);
        d.press("f", CTRL);
        d.press("Escape", Mods::default());
        d.press("l", CTRL);
        assert!(d.app.suggest.is_empty());
        d.press("Escape", Mods::default());
        choose(&mut d, 0);
        d.at(r.x + 20.0, r.y + 50.0);
        d.app.draw();
        d.at(700.0, 500.0);
        assert!(d.app.suggestion().is_none() && d.app.suggest.len() == 2);
        choose(&mut d, 2);
        d.press("t", CTRL);
        d.press("l", CTRL);
        d.press("Enter", Mods::default());
        d.press("1", CTRL);
        assert_eq!(d.tab().url, one);
    }

    #[test]
    fn select_boxes_with_disabled_options() {
        let at = |i: i32| format!("style='position:absolute;left:10px;top:{}px;width:200px;height:24px'", 10 + i * 40);
        let mut d = Driver::new(&page(&format!(
            "<select id=a {}><option disabled>seçiniz<option>A<optgroup label=g disabled><option>x</optgroup><option selected>B</select>\
             <select id=b {}><option disabled selected>seçiniz<option>A<option>B</select><select id=c {}><option disabled>yok</select><select id=e {}></select>",
            at(0), at(1), at(2), at(3)
        )));
        d.ready();
        let open = |d: &mut Driver, i: i32| {
            d.page(40.0, 20.0 + i as f32 * 40.0);
            d.run(Duration::from_millis(150));
            d.app.menu.as_ref().map(|m| (m.items.iter().map(|i| i.0.clone()).collect::<Vec<_>>().join(","), m.at))
        };
        // The marked row is the chosen option, whatever comes before it.
        assert_eq!(open(&mut d, 0), Some(("A,B".into(), Some(1))));
        d.app.draw();
        d.press("Enter", Mods::default());
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("a.value"), "\"B\"");
        // Confirming what is chosen already is no change.
        d.eval("var n = 0; onchange = () => n++");
        open(&mut d, 0);
        d.press("Enter", Mods::default());
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("n"), "0");
        // Nothing is marked when the current one cannot be chosen.
        assert_eq!(open(&mut d, 1), Some(("A,B".into(), None)));
        d.app.draw();
        d.press("Enter", Mods::default());
        assert_eq!(d.eval("b.value"), "\"seçiniz\"");
        open(&mut d, 1);
        d.press("ArrowDown", Mods::default());
        d.press("Enter", Mods::default());
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("b.value"), "\"A\"");
        // No list without anything to choose.
        assert_eq!((open(&mut d, 2), open(&mut d, 3)), (None, None));
        // The arrow keys step over what is disabled, and stop at the ends.
        d.eval("a.selectedIndex = 1; a.focus()");
        d.press("ArrowDown", Mods::default());
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("a.value"), "\"B\"");
        for want in ["A", "A"] {
            d.press("ArrowUp", Mods::default());
            d.run(Duration::from_millis(100));
            assert_eq!(d.eval("a.value"), format!("{want:?}"));
        }
        // Without a choice nothing comes before, and the first option comes next.
        d.eval("a.selectedIndex = -1");
        for (key, want) in [("ArrowUp", ""), ("ArrowDown", "A")] {
            d.press(key, Mods::default());
            d.run(Duration::from_millis(100));
            assert_eq!(d.eval("a.value"), format!("{want:?}"));
        }
    }

    #[test]
    fn a_list_belongs_to_its_page_and_to_the_pointer() {
        let options: String = (0..40).map(|i| format!("<option>o{i}")).collect();
        let mut d = Driver::new(&page(&format!("<select id=s style='position:absolute;left:10px;top:10px;width:200px;height:24px'>{options}</select>")));
        d.ready();
        let open = |d: &mut Driver| {
            d.page(40.0, 20.0);
            d.until("list", |a| a.menu.is_some());
        };
        open(&mut d);
        let r = d.app.menu.as_ref().unwrap().area;
        // The list moves under a pointer that rests; the click counts where it is now.
        d.at(r.x + 20.0, r.y + 4.0 + ROW_H * 2.5);
        d.app.wheel(0.0, 1.0, Mods::default());
        d.app.mouse_button(0, true, Mods::default());
        d.app.mouse_button(0, false, Mods::default());
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("s.value"), "\"o5\"");
        open(&mut d);
        d.press("ArrowDown", Mods::default());
        d.click(r.x + 20.0, r.y + 1.0, 0);
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("s.value"), "\"o5\"");
        // A page that comes meanwhile closes the list, and does not take a choice for the old one.
        open(&mut d);
        let choice = d.app.menu.as_ref().unwrap().items[3].1.clone();
        d.app.send(Cmd::Open(page("<script>document.title = 'yeni'</script>")));
        d.title("yeni");
        d.ready();
        assert!(d.app.menu.is_none());
        d.app.run(choice);
        d.run(Duration::from_millis(100));
        assert_eq!(d.eval("document.title"), "\"yeni\"");
    }

    #[test]
    fn another_copy_opens_its_pages_here() {
        let mut d = Driver::new(&page("<p>x"));
        d.ready();
        let url = page("<script>document.title = 'devir'</script>");
        d.app.event(0, Event::Opened(vec![url.clone()]));
        d.title("devir");
        assert!(d.app.tabs.len() == 2 && d.app.active == 1 && d.tab().url == url && d.app.requests == [Window::Front]);
        // What there is to say stays until the user does something.
        d.app.note = Some("not".into());
        d.app.draw();
        d.page(300.0, 300.0);
        assert!(d.app.note.is_none());
    }

    #[test]
    fn long_texts_do_not_stop_the_window() {
        let mut d = Driver::new(&page("<a id=a style='position:absolute;left:0;top:0;width:300px;height:40px'>x</a><select id=s style='position:absolute;left:0;top:60px;width:200px;height:24px'><option id=o></select>"));
        d.ready();
        d.eval("const w = 'wide '.repeat(3e5); document.title = w; a.href = 'http://a.test/' + w; o.text = w; s.add(new Option('ş'.repeat(1e6))); 1");
        d.at(20.0, 10.0 + TAB_BAR_H + TOOLBAR_H);
        d.until("link", |a| a.tabs[0].link.is_some() && a.tabs[0].title.starts_with("wide"));
        let t = Instant::now();
        d.page(20.0, 70.0);
        d.until("list", |a| a.menu.is_some());
        d.app.draw();
        d.press("Escape", Mods::default());
        d.press("l", CTRL);
        d.app.address.set(&"x".repeat(300_000));
        d.app.draw();
        for x in 0..20 {
            d.click(300.0 + x as f32, TAB_BAR_H + 20.0, 0);
        }
        d.app.draw();
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
        assert!(d.tab().title.chars().count() <= 1000);
    }

    #[test]
    fn a_page_that_takes_all_memory_ends_alone() {
        let mut d = Driver::new(&page("<script>document.title = 'iyi'</script>"));
        d.ready();
        // A script that only wants too much for itself is stopped, even if it catches every error.
        let leak = |l: &str| page(&format!("<script>onclick = () => {{ {l}; const a = new Uint8Array(3e7); for (;;) try {{ l.push(new Uint8Array(3e7), a.slice()); }} catch {{}} }}</script>"));
        d.app.open(&leak("const l = []"), true);
        d.ready();
        d.page(50.0, 50.0);
        d.until("error", |a| a.tabs[1].console.iter().any(|l| l.1.contains("Out of memory")));
        assert_eq!(d.eval("new Uint8Array(3e8).length"), "300000000");
        // What the page keeps for good ends its tab.
        d.app.send(Cmd::Open(leak("var l = globalThis.l = []")));
        d.until("next page", |a| a.tabs[1].back && !a.tabs[1].loading);
        d.page(50.0, 50.0);
        d.until("error", |a| a.tabs[1].console.iter().filter(|l| l.1.contains("Out of memory")).count() > 1);
        d.app.send(Cmd::Eval("for (;;) globalThis.k = { k: globalThis.k }".into()));
        d.until("notice", |a| a.tabs[1].title.contains("çöktü"));
        // Garbage is found in handlers and after `await` as well.
        d.app.send(Cmd::Open(page("<script>const waste = () => { for (let i = 0; i < 60; i++) new Uint8Array(3e7).length; };\
            onload = async () => { waste(); await 0; waste(); await (async () => { await 0; waste(); })(); waste.call(1); waste.apply(1, [2]); waste.bind(1)(); document.title = 'tamam'; }</script>")));
        d.title("tamam");
        // A page that needs too much while it is loading is named as well.
        let url = page("<script>for (;;) globalThis.k = { k: globalThis.k }</script>");
        d.app.send(Cmd::Open(url.clone()));
        d.until("notice", |a| a.tabs[1].title.contains("çöktü"));
        assert_eq!(d.tab().url, url);
        // So is one that fills it with names of properties, which are gone with the page.
        d.app.send(Cmd::Open(page("<script>const o = globalThis.o = {}, s = 'x'.repeat(1e6); for (let i = 0; ; i++) o[s + i] = 1</script>")));
        d.until("next page", |a| a.tabs[1].loading);
        d.until("notice", |a| a.tabs[1].title.contains("çöktü") && !a.tabs[1].loading);
        // What goes back and forth between threads belongs to nobody for good.
        d.app.send(Cmd::Open(page("<script>const w = new Worker(URL.createObjectURL(new Blob(['onmessage = e => postMessage(e.data)']))); let n = 0;\
            const send = () => w.postMessage(new Uint8Array(3e7)); w.onmessage = e => ++n < 40 ? send() : document.title = 'geldi' + e.data.length; send()</script>")));
        d.title("geldi30000000");
        // A script may find out how much there is and go on with less, now or later.
        d.app.send(Cmd::Open(page("<script>var l = []; const fill = () => { try { for (;;) l.push(new Uint8Array(1e7)) } catch (e) { return e.name } }; let s = fill(); String(s); l.length = 3;\
            for (let i = 0, k = []; i < 150; i++) try { k.push(new Uint8Array(4e7)) } catch { l.n = i } s += (l.n > 100) + fill(); setTimeout(() => { l.length = 4; setTimeout(() => document.title = s + l.length, 50) }, 50)</script>")));
        d.title("RangeErrortrueRangeError4");
        // What is given up again is no reason to stop, and the tab works as before.
        d.app.send(Cmd::Open(page("<script>let n = 0; for (let i = 0; i < 100; i++) n += new Uint8Array(3e7).length; document.title = n</script>")));
        d.title("3000000000");
        d.press("1", CTRL);
        assert_eq!(d.eval("document.title"), "\"iyi\"");
    }

    #[test]
    fn large_canvases_stay_in_their_box() {
        let mut d = Driver::new(&page("<style>div{position:absolute;left:0;width:100px;height:100px;overflow:hidden}canvas{width:9000px;height:9000px;border-radius:40px}</style>\
            <div style='top:0'><canvas id=a width=10 height=10></canvas></div><div style='top:200px;transform:scale(.5) rotate(90deg)'><canvas id=b width=10 height=10></canvas></div>\
            <script>for (const c of [a, b]) { const g = c.getContext('2d'); g.fillStyle = 'red'; g.fillRect(0, 0, 10, 10); } document.title = 'tamam'</script>"));
        d.title("tamam");
        d.run(Duration::from_millis(200));
        d.app.draw();
        let at = |x: u32, y: u32| d.app.canvas.as_ref().unwrap().pixel(x, y + (TAB_BAR_H + TOOLBAR_H) as u32).map(|p| [p.red(), p.green()]).unwrap();
        assert_eq!([at(50, 50), at(3, 3), at(150, 50), at(50, 150)], [[255, 0], [255, 255], [255, 255], [255, 255]]);
        assert_eq!([at(50, 250), at(20, 250), at(80, 250)], [[255, 0], [255, 255], [255, 255]]);
    }

    #[test]
    fn what_pages_store_when_they_are_left_is_kept() {
        let own = site("127.0.0.1", |_, _| html("<script>addEventListener('pagehide', () => { localStorage.draft = 'son'; document.cookie = 'left=1;max-age=99' })</script>"));
        let mut d = Driver::new(&own);
        d.ready();
        d.app.shut().wait();
        let port = own.rsplit(':').next().unwrap();
        assert!(crate::web::sys::export_storage().contains(&format!("{port}\u{1f}draft\u{1f}son")));
    }

    #[test]
    fn a_busy_page_does_not_block_the_window() {
        let mut d = Driver::new(&page("<script>setTimeout(() => { const t = Date.now(); while (Date.now() - t < 1500); document.title = 'bitti'; }, 50)</script>"));
        d.ready();
        d.run(Duration::from_millis(150));
        let t = Instant::now();
        d.press("t", CTRL);
        d.until("new tab", |a| a.tabs.len() == 2 && a.tabs[1].frame.is_some());
        assert!(t.elapsed() < Duration::from_millis(1300), "{:?}", t.elapsed());
        d.press("1", CTRL);
        d.title("bitti");
    }

    #[test]
    fn pages_cannot_open_local_addresses() {
        let mut d = Driver::new(&page("<script>location.href = 'oxide://history/clear'</script>"));
        d.until("refusal", |a| a.tabs[0].console.iter().any(|c| c.1.contains("engellendi")));
        assert!(d.tab().url.starts_with("data:"));
        // Not even as a form.
        let mut d = Driver::new(&page("<form action='oxide://settings'><input name=search value=lite></form><script>document.forms[0].submit()</script>"));
        d.until("refusal", |a| a.tabs[0].console.iter().any(|c| c.1.contains("engellendi")));
        // Nor offer them in the menu; only the user's own typing turns a path into a file.
        for (link, offered) in [("oxide://history/clear", false), ("FILE:///C:/x.txt", false), ("https://a.test/", true)] {
            let mut d = Driver::new(&page(&format!("<a href='{link}' style='position:absolute;left:0;top:0;font-size:40px'>link</a>")));
            d.ready();
            d.click(20.0, 20.0 + TAB_BAR_H + TOOLBAR_H, 2);
            d.until("menu", |a| a.menu.is_some());
            assert_eq!(d.app.menu.as_ref().unwrap().items.iter().any(|i| matches!(&i.1, Act::Open(u) if u != "oxide://settings")), offered, "{link}");
        }
        assert_eq!(crate::net::typed(r"C:\a b\ö.html"), "file:///C:/a%20b/%C3%B6.html");
        assert_eq!(crate::net::typed("example.com/a"), "example.com/a");
        assert!(!crate::net::normalize_input("c:/windows/win.ini").starts_with("file:"));
    }

    /// Plays a script from `OXIDE_DRIVE` against real pages:
    /// `open URL;; wait S;; click X Y [BUTTON];; move X Y;; drag X Y X Y;; type TEXT;; key NAME;; wheel DY;; eval JS;; shot FILE;;
    /// set NAME VALUE` (a setting);; `private` (a new private window in place of this one).
    #[test]
    #[ignore]
    fn drive() {
        let script = std::env::var("OXIDE_DRIVE").unwrap();
        let mut d = Driver::new("about:blank");
        d.app.resize(1240, 820, 1.0);
        for c in script.split(";;").map(str::trim).filter(|c| !c.is_empty()) {
            let (op, arg) = c.split_once(' ').unwrap_or((c, ""));
            let n: Vec<f32> = arg.split(' ').filter_map(|v| v.parse().ok()).collect();
            match op {
                "open" => d.app.go(&crate::net::typed(arg)),
                "wait" => {
                    for _ in 0..(n[0] * 10.0) as i32 {
                        d.run(Duration::from_millis(100));
                        // Nobody is there to choose a printer.
                        if let Some(Window::Print(id, _)) = d.app.requests.pop_if(|r| matches!(r, Window::Print(..))) {
                            d.app.event(id, Event::Printer(None));
                        }
                        d.app.event(0, Event::Files);
                        d.app.tick();
                    }
                }
                "click" => d.click(n[0], n[1], n.get(2).map_or(0, |b| *b as i32)),
                "move" => d.at(n[0], n[1]),
                "drag" => {
                    d.at(n[0], n[1]);
                    d.app.mouse_button(0, true, Mods::default());
                    d.at(n[2], n[3]);
                }
                "set" => {
                    let (k, v) = arg.split_once(' ').unwrap_or((arg, ""));
                    profile::set(k, v);
                    theme::choose();
                    d.app.look();
                }
                "private" => {
                    d = Driver::with("about:blank", true);
                    d.app.resize(1240, 820, 1.0);
                }
                "type" => d.write(arg),
                "key" => d.press(arg.trim_start_matches("ctrl+").trim_start_matches("shift+"), (arg.starts_with("ctrl+"), arg.contains("shift+"), false)),
                "wheel" => d.app.wheel(0.0, n[0], Mods::default()),
                "eval" => println!("{arg} → {}", d.eval(arg)),
                "shot" => {
                    d.app.draw();
                    d.app.canvas.as_ref().unwrap().save_png(arg).unwrap();
                }
                _ => panic!("unknown step {c}"),
            }
        }
        for (l, m, _) in d.tab().console.iter() {
            println!("[{l}] {}", m.chars().take(300).collect::<String>());
        }
        println!("{} | {}", d.tab().url, d.tab().title);
    }
}
