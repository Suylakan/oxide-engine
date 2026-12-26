#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alloc;
mod cff;
mod css;
mod dom;
mod downloads;
mod filter;
mod fonts;
mod html;
mod js;
mod layout;
mod limits;
mod motion;
mod net;
mod page;
mod paint;
mod pdf;
mod profile;
mod save;
mod settings;
mod shell;
mod socket;
mod source;
mod style;
mod svg;
mod tab;
mod text;
mod theme;
mod ttf;
mod web;
mod webfont;
mod win;
mod wrap;

#[global_allocator]
static POOL: alloc::Pool = alloc::Pool;

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::windows::WindowAttributesExtWindows;
use winit::window::{CursorIcon, Fullscreen, Icon, ResizeDirection, Window, WindowId};

use style::Cursor;
use web::input::Mods;
use web::touch::Phase;

/// Time and calls spent per kind of work, for `--diag`.
static SPENT: [(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU64); 8] = [const { (std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)) }; 8];
pub fn spent(kind: usize, since: Instant) {
    use std::sync::atomic::Ordering::Relaxed;
    SPENT[kind].0.fetch_add(since.elapsed().as_micros() as u64, Relaxed);
    SPENT[kind].1.fetch_add(1, Relaxed);
}

type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

/// A window of the operating system and the browser shell in it.
struct Win {
    app: shell::App,
    window: Rc<Window>,
    surface: Surface,
    /// Edge of the borderless window under the pointer.
    edge: Option<ResizeDirection>,
}

/// Connects the operating system to the windows of the browser.
struct Host {
    emit: tab::Emit,
    wins: Vec<Win>,
    /// Number of the window that the user looked at last.
    front: u64,
    mods: ModifiersState,
    /// Windows that are still to be made, and something to tell the user in the first one.
    first: Vec<shell::session::Opening>,
    news: Option<String>,
    /// The last change of the settings that the windows know of.
    seen: u64,
}

impl Win {
    fn handle(&self) -> isize {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match self.window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        }
    }

    fn update_cursor(&mut self, x: f64, y: f64) {
        let w = &self.window;
        let (size, b) = (w.inner_size(), 5.0 * w.scale_factor());
        let free = !w.is_maximized() && w.fullscreen().is_none();
        let (l, r, t, d) = (x < b, x > size.width as f64 - b, y < b, y > size.height as f64 - b);
        self.edge = match (l, r, t, d) {
            _ if !free => None,
            (true, _, true, _) => Some(ResizeDirection::NorthWest),
            (_, true, true, _) => Some(ResizeDirection::NorthEast),
            (true, _, _, true) => Some(ResizeDirection::SouthWest),
            (_, true, _, true) => Some(ResizeDirection::SouthEast),
            (true, ..) => Some(ResizeDirection::West),
            (_, true, ..) => Some(ResizeDirection::East),
            (_, _, true, _) => Some(ResizeDirection::North),
            (_, _, _, true) => Some(ResizeDirection::South),
            _ => None,
        };
        w.set_cursor(match self.edge {
            Some(e) => CursorIcon::from(e),
            None => match self.app.cursor() {
                Cursor::Pointer => CursorIcon::Pointer,
                Cursor::Text => CursorIcon::Text,
                Cursor::NotAllowed => CursorIcon::NotAllowed,
                Cursor::Move => CursorIcon::Move,
                Cursor::Grab => CursorIcon::Grab,
                Cursor::Auto | Cursor::Default => CursorIcon::Default,
            },
        });
    }

    fn draw(&mut self) {
        let size = self.window.inner_size();
        let (Some(nw), Some(nh)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        self.app.draw();
        self.window.set_title(&self.app.window_title());
        let Some(pm) = self.app.canvas.as_ref().filter(|p| (p.width(), p.height()) == (size.width, size.height)) else { return };
        if self.surface.resize(nw, nh).is_ok() {
            if let Ok(mut b) = self.surface.buffer_mut() {
                paint::blit_to_softbuffer(pm, &mut b);
                let _ = b.present();
            }
        }
    }
}

impl Host {
    fn mods(&self) -> Mods {
        (self.mods.control_key(), self.mods.shift_key(), self.mods.alt_key())
    }

    /// Makes a window and fills it.
    fn open(&mut self, el: &ActiveEventLoop, o: shell::session::Opening) {
        // As large as usual, but never larger than the screen.
        let (mut size, mut at) = (PhysicalSize::new(1240, 820), PhysicalPosition::new(40, 40));
        if let Some(m) = el.primary_monitor().or_else(|| el.available_monitors().next()) {
            let (screen, k, o) = (m.size(), m.scale_factor(), m.position());
            let fit = |want: f64, have: u32| ((want * k) as u32).min((have as f64 * 0.88) as u32);
            size = PhysicalSize::new(fit(1240.0, screen.width), fit(820.0, screen.height));
            // Further windows do not hide the first one.
            let by = 28 * (self.wins.len() % 6) as i32;
            at = PhysicalPosition::new(o.x + (screen.width - size.width) as i32 / 2 + by, o.y + (screen.height - size.height) as i32 / 3 + by);
        }
        let attrs = Window::default_attributes()
            .with_title("Oxide")
            .with_decorations(false)
            .with_undecorated_shadow(true)
            .with_window_icon(window_icon(o.private))
            .with_min_inner_size(LogicalSize::new(420.0, 300.0))
            .with_inner_size(size)
            .with_position(at);
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            // Without any window there is nothing to go on with.
            Err(e) if self.wins.is_empty() => panic!("create window: {e}"),
            Err(_) => return,
        };
        let context = softbuffer::Context::new(window.clone()).expect("softbuffer context");
        let surface = Surface::new(&context, window.clone()).expect("softbuffer surface");
        let size = window.inner_size();
        let k = window.scale_factor() as f32;
        let mut app = shell::App::new(self.emit.clone(), (size.width, size.height), k, o.private);
        app.note = self.news.take();
        app.begin(o);
        self.front = app.number;
        let w = Win { app, window, surface, edge: None };
        win::set_owner(w.handle());
        self.wins.push(w);
    }

    fn find(&mut self, id: WindowId) -> Option<usize> {
        self.wins.iter().position(|w| w.window.id() == id)
    }

    /// Carries out what the shells asked of their windows and schedules drawing.
    fn after(&mut self, el: &ActiveEventLoop) {
        let seen = settings::changes();
        if std::mem::replace(&mut self.seen, seen) != seen {
            theme::choose();
            self.wins.iter_mut().for_each(|w| w.app.look());
        }
        let (mut i, count, mut gone) = (0, self.wins.len(), 0);
        let private = self.wins.iter().filter(|w| w.app.private).count();
        while let Some(win) = self.wins.get_mut(i) {
            let (w, owner) = (win.window.clone(), win.handle());
            let count = count - gone;
            let (mut closed, mut new) = (false, vec![]);
            for r in std::mem::take(&mut win.app.requests) {
                let lost = match r {
                    shell::Window::Quit => downloads::running(None),
                    shell::Window::Close if count == 1 => downloads::running(None),
                    shell::Window::Close if win.app.private && private == 1 => downloads::running(Some(true)),
                    _ => 0,
                };
                if lost > 0 && win.app.hold(lost, if r == shell::Window::Quit { shell::Window::Quit } else { shell::Window::Close }) {
                    w.set_minimized(false);
                    continue;
                }
                match r {
                    shell::Window::Close => closed = true,
                    shell::Window::Quit => {
                        self.wins.iter().for_each(|w| w.window.set_visible(false));
                        return self.quit(el);
                    }
                    shell::Window::New(o) => new.push(o),
                    shell::Window::Minimize => w.set_minimized(true),
                    shell::Window::Maximize => w.set_maximized(!w.is_maximized()),
                    shell::Window::Front => {
                        w.set_minimized(false);
                        w.focus_window();
                    }
                    shell::Window::Move => drop(w.drag_window()),
                    shell::Window::Shift(dx, dy) => {
                        if let Some(p) = w.outer_position().ok().filter(|_| !w.is_maximized()) {
                            w.set_outer_position(PhysicalPosition::new(p.x + dx, p.y + dy));
                        }
                    }
                    shell::Window::Fullscreen(on) => w.set_fullscreen(on.then_some(Fullscreen::Borderless(None))),
                    // The dialogs of Windows run on threads of their own, so that the pages go on.
                    shell::Window::Place(id, name) => drop(std::thread::spawn(move || {
                        let place = win::save_as(owner, &name, downloads::folder().as_deref(), &[("Tüm dosyalar", "*.*")]);
                        downloads::place(id, place.map(|p| p.0));
                    })),
                    shell::Window::Keep(tab, name) => {
                        let emit = self.emit.clone();
                        std::thread::spawn(move || {
                            if let Some((path, kind)) = win::save_as(owner, &name, downloads::folder().as_deref(), save::KINDS) {
                                // The dialog may have left the ending of the other kinds.
                                let pdf = path.with_extension("pdf");
                                let path = if kind == save::PDF && !path.exists() && !pdf.exists() { pdf } else { path };
                                emit(tab, tab::Event::Keep(path, kind));
                            }
                        });
                    }
                    shell::Window::Print(tab, side) => {
                        let emit = self.emit.clone();
                        std::thread::spawn(move || emit(tab, tab::Event::Printer(win::ask_printer(owner, side))));
                    }
                    shell::Window::Reveal(p) => drop(std::thread::spawn(move || win::show(&p))),
                    shell::Window::Launch(p) => drop(std::thread::spawn(move || win::open(&p))),
                }
            }
            if closed {
                if self.wins.len() == 1 && new.is_empty() {
                    w.set_visible(false);
                    return self.quit(el);
                }
                self.close(i);
                gone += 1;
            } else {
                if win.app.redraw {
                    w.request_redraw();
                }
                i += 1;
            }
            new.into_iter().for_each(|o| self.open(el, o));
        }
    }

    /// Ends one window of several.
    fn close(&mut self, i: usize) {
        let mut w = self.wins.remove(i);
        w.window.set_visible(false);
        let tabs = w.app.group();
        let last = !w.app.private && self.wins.iter().all(|w| w.app.private);
        w.app.keep_tabs();
        if let Some(other) = self.wins.iter_mut().rfind(|o| !o.app.private && !w.app.private) {
            other.app.keep_closed(tabs);
        }
        // The tabs of the last window that was not private are those of the next start.
        if !w.app.private && !last {
            profile::keep_tabs(w.app.number, None);
        }
        let end = w.app.shut();
        std::thread::spawn(move || end.wait());
    }
    /// Ends the browser.
    fn quit(&mut self, el: &ActiveEventLoop) {
        profile::leave();
        for w in &mut self.wins {
            w.app.keep_tabs();
        }
        downloads::stop_all(None);
        let ends: Vec<_> = self.wins.iter_mut().map(|w| w.app.shut()).collect();
        ends.into_iter().for_each(shell::Ending::wait);
        profile::save();
        el.exit();
    }
}

/// DOM `key` and `code` names; winit follows the same specification.
fn dom_key(e: &winit::event::KeyEvent, mods: Mods) -> tab::Key {
    let key = match &e.logical_key {
        Key::Character(s) => s.to_string(),
        Key::Named(NamedKey::Space) => " ".into(),
        Key::Named(NamedKey::Super) => "Meta".into(),
        Key::Named(n) => format!("{n:?}"),
        Key::Dead(_) => "Dead".into(),
        // Text that a program types for the user, such as a keyboard on the glass or a phone.
        Key::Unidentified(_) => match e.text.as_deref() {
            None | Some("") => "Unidentified".into(),
            Some("\r" | "\n") => "Enter".into(),
            Some("\t") => "Tab".into(),
            Some("\u{8}") => "Backspace".into(),
            Some("\u{1b}") => "Escape".into(),
            Some(t) => t.into(),
        },
    };
    let code = match e.physical_key {
        // Then the number of the key means nothing.
        _ if matches!(e.logical_key, Key::Unidentified(_)) => String::new(),
        PhysicalKey::Code(c) => format!("{c:?}").replace("Super", "Meta"),
        PhysicalKey::Unidentified(_) => String::new(),
    };
    tab::Key { down: e.state == ElementState::Pressed, key, code, text: e.text.as_ref().map(|t| t.to_string()).unwrap_or_default(), repeat: e.repeat, mods }
}

fn window_icon(private: bool) -> Option<Icon> {
    let mut pm = tiny_skia::Pixmap::new(48, 48)?;
    paint::fill_rounded_rect(&mut pm, 0.0, 0.0, 48.0, 48.0, 12.0, css::Color::rgb(24, 26, 31));
    paint::stroke_rounded_rect(&mut pm, 9.0, 9.0, 30.0, 30.0, 15.0, 7.0, theme::of_window(private).accent);
    let rgba = pm.pixels().iter().flat_map(|p| { let c = p.demultiply(); [c.red(), c.green(), c.blue(), c.alpha()] }).collect();
    Icon::from_rgba(rgba, 48, 48).ok()
}

type Message = (u64, tab::Event);

impl ApplicationHandler<Message> for Host {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        for o in std::mem::take(&mut self.first) {
            self.open(el, o);
        }
        self.after(el);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        el.set_control_flow(self.wins.iter().filter_map(|w| w.app.wake()).min().map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
    fn new_events(&mut self, el: &ActiveEventLoop, cause: winit::event::StartCause) {
        if matches!(cause, winit::event::StartCause::ResumeTimeReached { .. }) {
            self.wins.iter_mut().for_each(|w| w.app.tick());
            self.after(el);
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, (id, e): Message) {
        if let tab::Event::Files = e {
            self.wins.iter_mut().for_each(|w| w.app.event(id, tab::Event::Files));
            return self.after(el);
        }
        // What other copies of the browser hand over never goes into a private window.
        let at = match &e {
            tab::Event::Opened(_) => self.wins.iter().position(|w| w.app.number == self.front && !w.app.private).or_else(|| self.wins.iter().rposition(|w| !w.app.private)),
            _ => self.wins.iter().position(|w| w.app.owns(id)),
        };
        match (at.map(|i| &mut self.wins[i]), e) {
            (None, tab::Event::Opened(urls)) => self.open(el, shell::session::Opening { urls, ..Default::default() }),
            // The page that a file came from is gone, but the user still wants it.
            (None, tab::Event::Place(id, name)) => match downloads::find(id).and_then(|f| self.wins.iter_mut().find(|w| w.app.private == f.private)) {
                Some(w) => w.app.requests.push(shell::Window::Place(id, name)),
                None => downloads::place(id, None),
            },
            (None, _) => {}
            (Some(w), e) => {
                let hover = matches!(e, tab::Event::Hover(..));
                w.app.event(id, e);
                if hover && w.edge.is_none() {
                    let p = w.app.pointer();
                    w.update_cursor(p.0 as f64, p.1 as f64);
                }
            }
        }
        self.after(el);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let m = self.mods();
        let Some(w) = self.find(id).map(|i| &mut self.wins[i]) else { return };
        match event {
            WindowEvent::CloseRequested => w.app.requests.push(shell::Window::Close),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let (s, k) = (w.window.inner_size(), w.window.scale_factor() as f32);
                w.app.hide(s.width == 0);
                w.app.resize(s.width, s.height, k);
            }
            WindowEvent::Focused(on) => {
                w.app.focus(on);
                if on {
                    self.front = w.app.number;
                    win::set_owner(w.handle());
                }
            }
            // The user made Windows light or dark.
            WindowEvent::ThemeChanged(_) => {
                if theme::choose() {
                    self.wins.iter_mut().for_each(|w| w.app.look());
                }
            }
            WindowEvent::ModifiersChanged(s) => self.mods = s.state(),
            WindowEvent::CursorMoved { position: p, .. } => {
                w.app.mouse_move(p.x as f32, p.y as f32, m);
                w.update_cursor(p.x, p.y);
            }
            WindowEvent::CursorLeft { .. } => w.app.mouse_leave(),
            WindowEvent::MouseInput { state, button, .. } => {
                let down = state == ElementState::Pressed;
                match (button, w.edge) {
                    (MouseButton::Left, Some(e)) if down => drop(w.window.drag_resize_window(e)),
                    (MouseButton::Left, _) => w.app.mouse_button(0, down, m),
                    (MouseButton::Middle, _) => w.app.mouse_button(1, down, m),
                    (MouseButton::Right, _) => w.app.mouse_button(2, down, m),
                    (MouseButton::Back, _) if down => w.app.travel(-1),
                    (MouseButton::Forward, _) if down => w.app.travel(1),
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let k = w.window.scale_factor() as f32;
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (-x * 100.0, -y * 100.0),
                    MouseScrollDelta::PixelDelta(p) => (-p.x as f32 / k, -p.y as f32 / k),
                };
                w.app.wheel(dx, dy, m);
            }
            WindowEvent::Touch(t) => {
                let phase = match t.phase {
                    TouchPhase::Started => Phase::Down,
                    TouchPhase::Moved => Phase::Move,
                    TouchPhase::Ended => Phase::Up,
                    TouchPhase::Cancelled => Phase::Cancel,
                };
                w.app.touch(phase, t.id, t.location.x as f32, t.location.y as f32, m);
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => w.app.key(dom_key(&event, m)),
            WindowEvent::RedrawRequested => w.draw(),
            _ => {}
        }
        self.after(el);
    }
}

/// Where a headless run prints the page to, whether with its grounds, and with title and address.
static PDF: std::sync::OnceLock<(std::path::PathBuf, bool, bool)> = std::sync::OnceLock::new();

/// Loads a page without a window. Returns a report and the first screenful.
fn headless(url: &str, w: f32, h: f32) -> (String, tiny_skia::Pixmap) {
    use std::fmt::Write;
    let start = Instant::now();
    let r = net::load_document(&net::Request::get(&net::normalize_input(url), "text/html,application/xhtml+xml,*/*;q=0.8"));
    let fetched = start.elapsed().as_millis();
    let mut p = web::Page::new(&r, (w, h), 1.0, Arc::new(|| {}), String::new(), 0);
    let mut pm = tiny_skia::Pixmap::new(w as u32, h as u32).unwrap();
    let t = Instant::now();
    let limit = std::env::var("OXIDE_WAIT").ok().and_then(|v| v.parse().ok()).unwrap_or(if cfg!(test) { 120 } else { 20 });
    let mut loaded = 0;
    let mut slow = Duration::ZERO;
    let mut quiet = Instant::now();
    while t.elapsed() < Duration::from_secs(limit) && quiet.elapsed() < Duration::from_millis(600) {
        let k = Instant::now();
        let changed = p.tick(Duration::from_millis(50));
        slow = slow.max(k.elapsed());
        spent(0, k);
        if changed {
            let k = Instant::now();
            p.doc().paint(&mut pm, 0.0, 0.0, false);
            spent(7, k);
        }
        if p.loaded() && loaded == 0 {
            loaded = t.elapsed().as_millis();
        }
        if changed || p.busy() {
            quiet = Instant::now();
        }
        if !p.next_wake().is_some_and(|w| w <= Instant::now()) {
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    let mut out = String::new();
    for s in std::env::var("OXIDE_EVAL").unwrap_or_default().split(";;").filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "> {s}\n{}", p.eval(s).unwrap_or_else(|e| format!("! {e}")));
    }
    if let Some((f, colors, notes)) = PDF.get() {
        let k = Instant::now();
        let r = p.web().print_to(page::print::Output::Pdf(f.clone()), *colors, *notes);
        let _ = writeln!(out, "pdf: {r:?} in {} ms", k.elapsed().as_millis());
    }
    let k = Instant::now();
    p.doc().paint(&mut pm, 0.0, 0.0, false);
    let paint = k.elapsed().as_secs_f32() * 1000.0;
    for (l, m) in &p.web().console {
        let _ = writeln!(out, "[{l}] {}", m.chars().take(700).collect::<String>());
    }
    let errors = p.web().errors;
    let d = p.doc();
    let (b, x) = d.box_count();
    let _ = writeln!(out, "{} ({}) status {}: nodes {} boxes {b} texts {x} errors {errors} fetch {fetched} load {loaded} total {} longest {} style {:.1}ms layout {:.1}ms paint {paint:.1}ms height {}", d.url, d.title(), r.status, d.dom.nodes.len(), t.elapsed().as_millis(), slow.as_millis(), d.style_ms, d.layout_ms, d.tree.as_ref().unwrap().height);
    let names = ["ticks", "style", "layout", "sheets", "gc", "parse", "compile", "paint"];
    let times: Vec<String> = names.iter().zip(&SPENT).map(|(n, s)| format!("{n} {}ms/{}", s.0.load(std::sync::atomic::Ordering::Relaxed) / 1000, s.1.load(std::sync::atomic::Ordering::Relaxed))).collect();
    let _ = writeln!(out, "spent: {}", times.join(", "));
    (out, pm)
}

/// What a command line argument names: a file that exists, or an address.
fn address(a: &str) -> String {
    let file = std::path::absolute(a).ok().filter(|p| p.is_file()).and_then(|p| url::Url::from_file_path(p).ok());
    file.map_or_else(|| net::typed(a), |u| u.to_string())
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize, d: f32| a.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    let home = ["oxide://home".to_string()];
    match a.first().map(String::as_str) {
        Some("--js") => return print!("{}", js::on_big_stack(move || js::run_files(&a[1..]))),
        Some("--diag") if a.len() > 1 => {
            let page = address(&a[1]);
            let (report, _) = js::on_big_stack(move || headless(&page, 1240.0, 820.0));
            match a.get(2) {
                Some(p) => std::fs::write(p, report).expect("write report"),
                None => print!("{report}"),
            }
            return;
        }
        // The page on paper; `colors` prints its grounds, too, `notes` its title and address.
        Some("--pdf") if a.len() > 2 => {
            let page = address(&a[1]);
            let _ = PDF.set((std::path::PathBuf::from(&a[2]), a[3..].contains(&"colors".into()), a[3..].contains(&"notes".into())));
            return print!("{}", js::on_big_stack(move || headless(&page, 1240.0, 820.0)).0);
        }
        Some("--shot") if a.len() > 2 => {
            let (page, w, h) = (address(&a[1]), n(3, 1240.0), n(4, 820.0));
            let (report, pm) = js::on_big_stack(move || headless(&page, w, h));
            print!("{report}");
            return pm.save_png(&a[2]).expect("write picture");
        }
        _ => {}
    }
    let asked: Vec<String> = a.iter().filter(|a| !a.starts_with('-')).map(|a| address(a)).collect();
    // Another copy that runs opens a new tab if there is nothing else to open.
    if !profile::init(if asked.is_empty() { &home } else { &asked }) {
        return;
    }
    theme::choose();
    let el = EventLoop::<Message>::with_user_event().build().expect("event loop");
    let proxy: EventLoopProxy<Message> = el.create_proxy();
    let emit: tab::Emit = Arc::new(move |id, e| drop(proxy.send_event((id, e))));
    let tell = emit.clone();
    profile::listen(move |v| tell(0, tab::Event::Opened(v)));
    let tell = emit.clone();
    downloads::listen(move || tell(0, tab::Event::Files));
    let mut host = Host { emit, wins: vec![], front: 0, mods: ModifiersState::empty(), first: shell::session::openings(&asked), news: profile::news(), seen: settings::changes() };
    let _ = el.run_app(&mut host);
}

#[cfg(test)]
mod tests {
    /// Runs the page of DOM tests the way `--diag` does.
    #[test]
    fn document_and_web_apis() {
        let mut pages = vec!["src/web/tests.html".to_string()];
        pages.extend(std::fs::read_dir("src/web/tests").unwrap().map(|f| f.unwrap().path().to_string_lossy().into_owned()).filter(|p| p.ends_with(".html")));
        for p in pages {
            let page = p.clone();
            let r = super::js::on_big_stack(move || super::headless(&super::address(&page), 1240.0, 820.0).0);
            assert!(r.contains("DOM: failed 0/"), "{p}: {r}");
        }
    }
}
