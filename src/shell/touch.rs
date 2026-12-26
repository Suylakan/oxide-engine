//! Fingers on the window. Those on the page go to its tab; what the browser draws itself is
//! tapped, held and moved here.

use super::*;
use crate::web::touch::Phase;

const SLOP: f32 = 10.0;
const REST: Duration = Duration::from_millis(500);

struct Finger {
    id: u64,
    from: (f32, f32),
    at: (f32, f32),
    seen: Instant,
}
#[derive(Clone, Copy, Default, PartialEq)]
enum What {
    #[default]
    Nothing,
    /// On something of the browser; may become a tap.
    Press,
    /// Moves something as a mouse would.
    Mouse,
    /// Moves a list, by its rows, or the row of tabs.
    List,
    Window,
    Page,
    /// Zooms: how large the page was, and the distance of the fingers then.
    Pinch(f32, f32),
    Over,
}
#[derive(Default)]
pub(super) struct Touch {
    what: What,
    fingers: Vec<Finger>,
    since: Option<Instant>,
    /// What is left of the way that a list did not follow yet.
    rest: f32,
}

impl App {
    /// A finger, in device pixels of the window.
    pub fn touch(&mut self, phase: Phase, id: u64, x: f32, y: f32, m: Mods) {
        let (p, now) = ((x / self.scale, y / self.scale), Instant::now());
        match phase {
            Phase::Down => {
                // One that left without a word must not make a pair with this one.
                self.touch.fingers.retain(|f| f.id != id && f.seen.elapsed() < Duration::from_secs(10));
                let first = self.touch.fingers.is_empty();
                self.touch.fingers.push(Finger { id, from: p, at: p, seen: now });
                if first {
                    self.mouse = p;
                    let page = self.on_page();
                    (self.touch.what, self.touch.rest) = (if page { What::Page } else { What::Press }, 0.0);
                    self.touch.since = (!page).then_some(now);
                    self.redraw = true;
                    if page {
                        self.touch_page(Phase::Cancel, tab::touch::ALL, p, m);
                        (self.note, self.panel, self.focus) = (None, None, Focus::Page);
                        self.set_suggestions(vec![]);
                        self.show_url();
                    }
                } else {
                    self.touch.since = None;
                }
                if self.touch.what == What::Page {
                    self.touch_page(phase, id, p, m);
                }
            }
            Phase::Move => {
                let Some(f) = self.touch.fingers.iter_mut().find(|f| f.id == id) else { return };
                let (from, old) = (f.from, std::mem::replace(&mut f.at, p));
                f.seen = now;
                if self.touch.what == What::Press && (p.0 - from.0).hypot(p.1 - from.1) > SLOP {
                    self.touch.since = None;
                    self.touch.what = self.grabbed(from);
                    if self.touch.what == What::Mouse {
                        self.mouse_button(0, true, m);
                    }
                }
                match self.touch.what {
                    What::Page => self.touch_page(phase, id, p, m),
                    What::Mouse => self.mouse_move(x, y, m),
                    What::List => self.move_list(p.0 - old.0, p.1 - old.1),
                    // The finger stays over the same place of the window.
                    What::Window => self.requests.push(Window::Shift(((p.0 - from.0) * self.scale) as i32, ((p.1 - from.1) * self.scale) as i32)),
                    What::Pinch(zoom, far) => {
                        if let Some(d) = self.spread() {
                            self.zoom_to(zoom * d / far.max(1.0));
                        }
                    }
                    _ => {}
                }
            }
            Phase::Up | Phase::Cancel => {
                let Some(i) = self.touch.fingers.iter().position(|f| f.id == id) else { return };
                let f = self.touch.fingers.remove(i);
                let what = if self.touch.fingers.is_empty() { std::mem::take(&mut self.touch.what) } else { self.touch.what };
                self.touch.since = None;
                match what {
                    What::Page => self.touch_page(phase, id, p, m),
                    What::Mouse => {
                        self.mouse_move(x, y, m);
                        self.mouse_button(0, false, m);
                    }
                    What::Press if phase == Phase::Up && self.touch.fingers.is_empty() => {
                        self.press_at(f.from, 0, m);
                    }
                    _ => {}
                }
                if self.touch.fingers.is_empty() {
                    // Nothing lights up where no finger is.
                    self.mouse = (-1.0, -1.0);
                    self.redraw = true;
                }
            }
        }
    }
    fn touch_page(&self, phase: Phase, id: u64, p: (f32, f32), m: Mods) {
        let (a, z) = (self.page_area(), self.zoom());
        self.send(Cmd::Touch(phase, id, (p.0 - a.x) / z, (p.1 - a.y) / z, m, Instant::now()));
    }
    /// A click at one place.
    fn press_at(&mut self, p: (f32, f32), button: i32, m: Mods) {
        self.mouse_move(p.0 * self.scale, p.1 * self.scale, m);
        self.mouse_button(button, true, m);
        self.mouse_button(button, false, m);
        // The window is moved by fingers in a way of its own.
        self.requests.retain(|r| *r != Window::Move);
    }
    /// What a finger moves that came down at a place of the browser's own.
    fn grabbed(&mut self, (x, y): (f32, f32)) -> What {
        self.mouse = (x, y);
        let on = |r: Option<Rect>| r.is_some_and(|r| r.contains(x, y));
        if let Some(n) = &self.menu {
            return if n.area.contains(x, y) { What::List } else { What::Over };
        }
        if on(self.panel_rect()) || self.console_open && self.console_rect().contains(x, y) {
            return What::List;
        }
        if on(self.scrollbar().map(|s| s.0)) || self.focus == Focus::Address && self.address_text().contains(x, y) {
            return What::Mouse;
        }
        if self.dialog_open() || self.fullscreen || y >= TAB_BAR_H || self.window_buttons().iter().any(|r| r.contains(x, y)) {
            return What::Over;
        }
        match self.tab_at(x, y) {
            Some(_) if self.overflow() > 0.0 => What::List,
            Some(_) => What::Mouse,
            None => What::Window,
        }
    }
    fn move_list(&mut self, dx: f32, dy: f32) {
        self.redraw = true;
        if self.menu.is_none() && self.mouse.1 < TAB_BAR_H {
            return self.scroll_tabs(-dx);
        }
        let step = if self.menu.is_some() { ROW_H } else { 48.0 };
        self.touch.rest -= dy;
        while self.touch.rest.abs() >= step {
            let way = self.touch.rest.signum();
            self.touch.rest -= way * step;
            if let Some(n) = &mut self.menu {
                n.first = (n.first as i32 + way as i32).clamp(0, (n.items.len() - n.rows) as i32) as usize;
            } else if !self.wheel_panel(way) {
                self.wheel_console(way);
            }
        }
    }
    fn spread(&self) -> Option<f32> {
        let [a, b, ..] = &self.touch.fingers[..] else { return None };
        Some((a.at.0 - b.at.0).hypot(a.at.1 - b.at.1))
    }
    /// The page leaves two fingers to the browser.
    pub(super) fn pinch(&mut self) {
        if let (What::Page, Some(d)) = (self.touch.what, self.spread()) {
            self.touch.what = What::Pinch(self.zoom(), d);
            for i in 0..self.touch.fingers.len() {
                let f = &self.touch.fingers[i];
                self.touch_page(Phase::Cancel, f.id, f.at, Mods::default());
            }
        }
    }
    /// Sizes between those of the keys, but not so many that the page is laid out all the time.
    fn zoom_to(&mut self, z: f32) {
        let z = (z.clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]) * 20.0).round() / 20.0;
        if (z - self.zoom()).abs() > 0.01 {
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.zoom = z;
            }
            self.changed();
            self.send_view();
            self.redraw = true;
        }
    }

    /// When a finger has rested long enough for a menu.
    pub(super) fn touch_due(&self) -> Option<Instant> {
        self.touch.since.map(|t| t + REST)
    }
    pub(super) fn touch_tick(&mut self) {
        if self.touch.since.take_if(|t| t.elapsed() >= REST).is_some() {
            self.touch.what = What::Over;
            if let (Some(p), None) = (self.touch.fingers.first().map(|f| f.from), &self.menu) {
                self.press_at(p, 2, Mods::default());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Driver, page};
    use super::*;
    use Phase::*;

    const NONE: Mods = (false, false, false);
    const TOP: f32 = TAB_BAR_H + TOOLBAR_H;

    impl Driver {
        /// Moves a finger over the window.
        fn finger(&mut self, id: u64, phase: Phase, x: f32, y: f32) {
            self.app.touch(phase, id, x, y, NONE);
        }
        fn tap(&mut self, x: f32, y: f32) {
            self.finger(1, Down, x, y);
            self.finger(1, Up, x, y);
        }
        /// A finger that comes down, moves in steps and stays there for a moment before it leaves.
        fn swipe(&mut self, from: (f32, f32), to: (f32, f32), fling: bool) {
            self.finger(1, Down, from.0, from.1);
            for i in 1..=10 {
                std::thread::sleep(Duration::from_millis(8));
                let k = i as f32 / 10.0;
                self.finger(1, Move, from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
            }
            if !fling {
                std::thread::sleep(Duration::from_millis(130));
                self.finger(1, Move, to.0, to.1);
            }
            self.finger(1, Up, to.0, to.1);
        }
        fn scroll(&mut self) -> f32 {
            self.eval("scrollY").parse().unwrap()
        }
    }
    const HEAR: &str = "<script>var log=[],kinds='pointerdown pointermove pointerup pointercancel touchstart touchmove touchend touchcancel mousemove mousedown mouseup click dblclick contextmenu'.split(' ');for(let k of kinds)addEventListener(k,e=>{if(log.at(-1)!==k)log.push(k)},true)</script>";

    #[test]
    fn taps_click() {
        let mut d = Driver::new(&page(&format!("<button id=b style='position:absolute;left:20px;top:20px;width:200px;height:60px'>x</button><input id=i style='position:absolute;left:20px;top:100px;width:200px;height:30px'><input type=checkbox id=c style='position:absolute;left:20px;top:150px'>{HEAR}<script>b.onclick=e=>document.title=[e.pointerType,e.detail,e.isTrusted,e.pointerId>1]</script>")));
        d.ready();
        d.tap(100.0, TOP + 50.0);
        d.title("touch,1,true,true");
        assert_eq!(d.eval("log.join(' ')"), "\"pointerdown touchstart pointerup touchend mousemove mousedown mouseup click\"");
        assert_eq!(d.eval("[b.matches(':hover'),document.activeElement.id].join()"), "\"true,b\"");
        // A finger is never quite still.
        d.finger(1, Down, 60.0, TOP + 115.0);
        d.finger(1, Move, 64.0, TOP + 118.0);
        d.finger(1, Up, 64.0, TOP + 118.0);
        d.write("abc");
        assert_eq!(d.eval("i.value"), "\"abc\"");
        d.tap(28.0, TOP + 158.0);
        assert_eq!(d.eval("c.checked"), "true");
        // The page may keep everything for itself.
        d.eval("b.addEventListener('touchend',e=>e.preventDefault());log=[];document.title='-'");
        d.tap(100.0, TOP + 50.0);
        assert_eq!(d.eval("log.join(' ')+document.title"), "\"pointerdown touchstart pointerup touchend-\"");
        d.eval("i.addEventListener('pointerdown',e=>e.preventDefault());log=[]");
        d.tap(100.0, TOP + 115.0);
        assert_eq!(d.eval("log.join(' ')"), "\"pointerdown touchstart pointerup touchend click\"");
    }

    #[test]
    fn fingers_scroll() {
        let mut d = Driver::new(&page(&format!("<div id=box style='position:absolute;left:0;top:0;width:200px;height:200px;overflow:auto'><p style='height:300px'>a</div><div style='height:5000px'></div><a href='#x' style='position:absolute;left:300px;top:300px'>link</a>{HEAR}")));
        d.ready();
        d.swipe((500.0, TOP + 400.0), (500.0, TOP + 200.0), false);
        assert_eq!(d.eval("Math.round(scrollY)"), "190");
        assert_eq!(d.eval("log.join(' ')"), "\"pointerdown touchstart pointermove touchmove pointercancel touchmove touchend\"");
        // Thrown, it goes on for a while and comes to rest.
        d.swipe((500.0, TOP + 400.0), (500.0, TOP + 200.0), true);
        d.run(Duration::from_millis(100));
        let y = d.scroll();
        assert!(y > 400.0, "{y}");
        d.run(Duration::from_millis(300));
        assert!(d.scroll() > y);
        // A finger stops it, and that is no click.
        d.eval("scrollTo(0,0);log=[]");
        d.swipe((500.0, TOP + 400.0), (500.0, TOP + 200.0), true);
        d.finger(1, Down, 500.0, TOP + 300.0);
        d.finger(1, Up, 500.0, TOP + 300.0);
        let y = d.scroll();
        d.run(Duration::from_millis(100));
        assert_eq!((d.scroll(), d.eval("log.includes('click')").as_str()), (y, "false"));
        // The box under the finger moves first, and only the one that began.
        d.eval("scrollTo(0,0)");
        d.swipe((100.0, TOP + 180.0), (100.0, TOP + 20.0), false);
        assert_eq!(d.eval("[box.scrollTop>=100,scrollY].join()"), "\"true,0\"");
        d.swipe((100.0, TOP + 180.0), (100.0, TOP + 80.0), false);
        assert_eq!(d.eval("Math.round(scrollY)"), "90");
    }

    #[test]
    fn pages_use_fingers_themselves() {
        let mut d = Driver::new(&page(&format!("<div id=a style='width:300px;height:300px;background:red'></div><div style='height:5000px'></div>{HEAR}<script>a.addEventListener('touchmove',e=>e.preventDefault());document.addEventListener('touchmove',e=>e.preventDefault());a.addEventListener('touchmove',e=>{{let t=e.changedTouches[0];last=[e.touches.length,e.targetTouches.length,t.identifier,t.target.id,t.clientX,t.pageY,e.touches.item(0)===e.touches[0],Array.from(e.touches).length]}})</script>")));
        d.ready();
        d.swipe((150.0, TOP + 250.0), (150.0, TOP + 50.0), false);
        assert_eq!(d.eval("[...new Set(log)].join(' ')+scrollY"), "\"pointerdown touchstart pointermove touchmove pointerup touchend0\"");
        assert_eq!(d.eval("last.join()"), "\"1,1,0,a,150,50,true,1\"");
        // Listening on the whole document does not stop anything.
        d.swipe((600.0, TOP + 400.0), (600.0, TOP + 200.0), false);
        assert_eq!(d.eval("Math.round(scrollY)"), "190");
    }

    #[test]
    fn resting_fingers_ask_for_the_menu() {
        let mut d = Driver::new(&page(&format!("<p style='margin:20px'>eins zwei drei</p><a href='https://a.test/' style='position:absolute;left:20px;top:100px'>verweis</a><div id=own style='position:absolute;left:20px;top:200px;width:100px;height:50px' oncontextmenu='event.preventDefault();document.title=event.type+event.pointerType'>eigen</div>{HEAR}")));
        d.ready();
        d.finger(1, Down, 75.0, TOP + 30.0);
        d.until("menu", |a| a.menu.is_some());
        d.finger(1, Up, 75.0, TOP + 30.0);
        assert!(d.app.menu.as_ref().unwrap().items.iter().any(|i| i.0.starts_with("Kopyala")));
        assert_eq!(d.eval("[getSelection(),log.join(' ')].join()"), "\"zwei,pointerdown touchstart contextmenu pointercancel touchcancel\"");
        // Elsewhere it closes again.
        d.tap(600.0, TOP + 300.0);
        assert!(d.app.menu.is_none());
        d.finger(1, Down, 40.0, TOP + 110.0);
        d.until("menu", |a| a.menu.is_some());
        d.finger(1, Up, 40.0, TOP + 110.0);
        assert!(d.app.menu.as_ref().unwrap().items.iter().any(|i| i.0.contains("yeni sekmede")), "{:?}", d.app.menu.as_ref().unwrap().items.iter().map(|i| &i.0).collect::<Vec<_>>());
        d.app.menu = None;
        d.finger(1, Down, 40.0, TOP + 220.0);
        d.title("contextmenutouch");
        d.finger(1, Up, 40.0, TOP + 220.0);
        assert!(d.app.menu.is_none());
    }

    #[test]
    fn two_fingers_zoom() {
        let mut d = Driver::new(&page("<div id=a style='height:3000px'>x</div>"));
        d.ready();
        d.finger(1, Down, 400.0, TOP + 300.0);
        d.finger(2, Down, 600.0, TOP + 300.0);
        d.until("two fingers", |a| matches!(a.touch.what, What::Pinch(..)));
        d.finger(1, Move, 350.0, TOP + 300.0);
        d.finger(2, Move, 650.0, TOP + 300.0);
        assert!((d.tab().zoom - 1.5).abs() < 0.01, "{}", d.tab().zoom);
        d.finger(1, Up, 350.0, TOP + 300.0);
        d.finger(2, Move, 900.0, TOP + 300.0);
        d.finger(2, Up, 900.0, TOP + 300.0);
        assert!((d.tab().zoom - 1.5).abs() < 0.01);
        assert_eq!(d.eval("[innerWidth<700,scrollY].join()"), "\"true,0\"");
    }

    #[test]
    fn fingers_move_sliders_and_reach_into_frames() {
        let mut d = Driver::new(&page("<input id=r type=range style='position:absolute;left:0;top:0;width:200px;margin:0' value=0><iframe style='position:absolute;left:0;top:100px;width:300px;height:200px;border:0' srcdoc=\"<body style='margin:0;height:900px'><button style='width:100px;height:50px' onclick='parent.postMessage(event.pointerType+event.clientY,`*`)'>x</button><script>onscroll=e=>parent.postMessage(`s`+Math.round(scrollY),`*`)</script>\"></iframe><div style='height:4000px'></div><script>onmessage=e=>document.title=e.data</script>"));
        d.ready();
        let y: f32 = d.eval("r.getBoundingClientRect().height/2").parse().unwrap();
        d.swipe((10.0, TOP + y), (150.0, TOP + y), false);
        assert_eq!(d.eval("+r.value>65&&+r.value<85&&scrollX===0"), "true");
        d.tap(50.0, TOP + 120.0);
        d.title("touch20");
        d.swipe((200.0, TOP + 280.0), (200.0, TOP + 180.0), false);
        d.title("s90");
        assert_eq!(d.eval("scrollY"), "0");
    }

    #[test]
    fn fingers_use_the_window() {
        let mut d = Driver::new(&page("<div style='height:4000px'></div><script>document.title='eins'</script>"));
        d.ready();
        d.app.open(&page("<script>document.title='zwei'</script>"), true);
        d.title("zwei");
        let r = d.app.tab_rect(0);
        d.tap(r.x + 20.0, r.y + 10.0);
        assert_eq!((d.app.active, d.app.drag, d.app.mouse), (0, Drag::None, (-1.0, -1.0)));
        // The order of the tabs.
        d.swipe((r.x + 20.0, r.y + 10.0), (r.x + r.width + 60.0, r.y + 10.0), false);
        assert_eq!((d.app.active, d.app.tabs[1].title.as_str()), (1, "eins"));
        // Resting on a tab opens its menu, which can be tapped.
        d.finger(1, Down, r.x + 20.0, r.y + 10.0);
        std::thread::sleep(REST);
        assert!(d.app.wake().is_some_and(|t| t <= Instant::now()));
        d.app.tick();
        d.finger(1, Up, r.x + 20.0, r.y + 10.0);
        let m = d.app.menu.as_ref().expect("menu");
        let i = m.items.iter().position(|i| i.0.starts_with("Kapat")).unwrap_or_else(|| panic!("{:?}", m.items.iter().map(|i| &i.0).collect::<Vec<_>>()));
        let at = (m.area.x + 20.0, m.area.y + 4.0 + ROW_H * (i as f32 + 0.5));
        d.tap(at.0, at.1);
        assert_eq!((d.app.tabs.len(), d.tab().title.as_str()), (1, "eins"));
        // The empty part of the bar moves the window; twice makes it large.
        let x = d.app.window_buttons()[0].x - 30.0;
        d.app.requests.clear();
        d.swipe((x, 20.0), (x - 100.0, 60.0), false);
        assert!(d.app.requests.iter().all(|r| matches!(r, Window::Shift(..))) && !d.app.requests.is_empty());
        d.app.requests.clear();
        d.tap(x, 20.0);
        d.tap(x, 20.0);
        assert_eq!(d.app.requests, [Window::Maximize]);
        let a = d.app.address_text();
        d.tap(a.x + 40.0, a.y + 10.0);
        assert_eq!(d.app.focus, Focus::Address);
        // A finger that left while another tab was in front does not count as one that is there.
        d.eval("onclick=e=>document.title='klick'");
        d.finger(1, Down, 500.0, TOP + 200.0);
        d.app.open("about:blank", true);
        d.finger(1, Up, 500.0, TOP + 200.0);
        d.app.activate(0);
        d.tap(500.0, TOP + 220.0);
        d.title("klick");
        // The scroll bar of the page.
        d.until("bar", |a| a.scrollbar().is_some());
        let t = d.app.scrollbar().unwrap().1;
        d.swipe((t.x + 3.0, t.y + 5.0), (t.x + 3.0, t.y + 205.0), false);
        assert!(d.scroll() > 500.0);
    }
}
