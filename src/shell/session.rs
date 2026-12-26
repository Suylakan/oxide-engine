//! What is written down of the tabs, and how they come back: when the browser starts again,
//! after a crash, and with Ctrl+Shift+T.

use std::time::{Duration, Instant};

use super::*;

/// A tab that is not there now: its history, the place in it, and how it looked.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Saved {
    pub urls: Vec<String>,
    pub at: usize,
    pub title: String,
    pub pinned: bool,
    /// In percent.
    pub zoom: u32,
}
/// The tabs of a window and which of them was in front.
pub type Group = (Vec<Saved>, usize);

/// What a new window begins with.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Opening {
    pub private: bool,
    pub tabs: Group,
    /// Addresses to open as well; the last one comes to the front.
    pub urls: Vec<String>,
    /// Windows that a crash took, for the user to decide.
    pub offer: Vec<Group>,
    /// Windows of the last time, for Ctrl+Shift+T.
    pub closed: Vec<Group>,
}

/// What Ctrl+Shift+T brings back.
#[derive(Clone)]
pub enum Closed {
    Tab(Saved, usize),
    Window(Group),
}

const TABS: usize = 1000;
/// How long changes wait, so that a busy page does not keep the disk busy.
const LATER: Duration = Duration::from_secs(4);

/// Whether an address means something the next time, and is not a whole file itself.
fn lasts(u: &str) -> bool {
    !u.is_empty() && u.len() <= 4000 && !u.starts_with("blob:") && !u.contains(char::is_control)
}

/// One line for the window, and one for each tab.
fn write(g: &Group) -> String {
    let mut s = String::new();
    let mut at = 0;
    for (i, t) in g.0.iter().take(TABS).enumerate() {
        if !t.urls.get(t.at).is_some_and(|u| lasts(u)) {
            continue;
        }
        if i <= g.1 {
            at = s.lines().count();
        }
        let before = t.urls[..t.at].iter().filter(|u| lasts(u)).count();
        let title: String = t.title.chars().take(300).map(|c| if c.is_control() { ' ' } else { c }).collect();
        s += &format!("tab\t{}\t{before}\t{}\t{title}", if t.pinned { "pinned" } else { "-" }, t.zoom);
        for u in t.urls.iter().filter(|u| lasts(u)) {
            s += "\t";
            s += u;
        }
        s += "\n";
    }
    format!("window\t{at}\n{s}")
}
/// Whatever does not make sense is left out.
fn read(text: &str) -> Vec<Group> {
    let mut v: Vec<Group> = vec![];
    for l in text.lines() {
        let mut p = l.split('\t');
        match p.next() {
            Some("window") => v.push((vec![], p.next().and_then(|n| n.parse().ok()).unwrap_or(0))),
            Some("tab") => {
                let (pinned, at, zoom, title) = (p.next() == Some("pinned"), p.next(), p.next(), p.next());
                let urls: Vec<String> = p.filter(|u| lasts(u)).map(str::to_string).collect();
                let at = at.and_then(|n| n.parse().ok()).unwrap_or(0).min(urls.len().saturating_sub(1));
                let zoom = zoom.and_then(|z| z.parse().ok()).unwrap_or(100).clamp(30, 300);
                if let Some(g) = v.last_mut().filter(|g| !urls.is_empty() && g.0.len() < TABS) {
                    g.0.push(Saved { urls, at, title: title.unwrap_or("").into(), pinned, zoom });
                }
            }
            _ => {}
        }
    }
    v.retain(|g| !g.0.is_empty());
    v.iter_mut().for_each(|g| g.1 = g.1.min(g.0.len() - 1));
    v
}

/// The windows that the browser starts with. `asked`: addresses that it was started with.
pub fn openings(asked: &[String]) -> Vec<Opening> {
    let (text, closed) = profile::last_session();
    plan(asked, read(&text), closed, crate::settings::restores(), &crate::settings::start_page())
}
fn plan(asked: &[String], mut old: Vec<Group>, closed: bool, restore: bool, start: &str) -> Vec<Opening> {
    if closed && restore && !old.is_empty() {
        let mut v: Vec<Opening> = old.into_iter().map(|tabs| Opening { tabs, ..Default::default() }).collect();
        v.last_mut().unwrap().urls = asked.to_vec();
        return v;
    }
    let urls = if asked.is_empty() { vec![start.to_string()] } else { asked.to_vec() };
    // Nobody misses a window that only showed the start page.
    old.retain(|g| g.0.iter().any(|t| t.urls != [HOME] && t.urls != [start]));
    let (offer, closed) = if closed { (vec![], old) } else { (old, vec![]) };
    vec![Opening { urls, offer, closed, ..Default::default() }]
}

impl Tab {
    pub(super) fn saved(&self) -> Saved {
        let (urls, at) = self.trail.clone();
        let (urls, at) = if urls.is_empty() { (vec![self.url.clone()], 0) } else { (urls, at) };
        let title = if self.title == LOADING { String::new() } else { self.title.clone() };
        Saved { urls, at, title, pinned: self.pinned, zoom: (self.zoom * 100.0).round() as u32 }
    }
}

impl App {
    /// Fills a new window.
    pub fn begin(&mut self, o: Opening) {
        let n = o.tabs.0.len();
        for t in o.tabs.0 {
            self.lay(t, self.tabs.len());
        }
        self.closed.splice(..0, o.closed.into_iter().map(Closed::Window));
        self.offer = o.offer;
        for u in &o.urls {
            self.open(u, true);
        }
        if self.tabs.is_empty() {
            self.new_tab();
        } else if o.urls.is_empty() {
            self.activate(o.tabs.1.min(n - 1));
        }
        self.send_view();
    }

    /// Puts a tab in its place without loading it: that happens when it is looked at.
    pub(super) fn lay(&mut self, s: Saved, at: usize) -> usize {
        let pinned = self.pinned();
        let at = if s.pinned { at.min(pinned) } else { at.clamp(pinned, self.tabs.len()) };
        let url = s.urls.get(s.at).cloned().unwrap_or_else(|| HOME.into());
        let title = if s.title.is_empty() { url.clone() } else { s.title };
        let t = Tab { pinned: s.pinned, zoom: s.zoom as f32 / 100.0, asleep: true, back: s.at > 0, forward: s.at + 1 < s.urls.len(), trail: (s.urls, s.at), ..Tab::new(url, title) };
        let front = self.tabs.get(self.active).map(|t| t.id);
        self.tabs.insert(at, t);
        self.active = self.tabs.iter().position(|t| Some(t.id) == front).unwrap_or(0);
        self.changed();
        at
    }
    /// Loads a tab that has only been a title so far.
    pub(super) fn wake_tab(&mut self, i: usize) {
        if !self.tabs[i].asleep {
            return;
        }
        let tx = self.start_tab(self.tabs[i].id, self.tabs[i].zoom);
        let t = &mut self.tabs[i];
        let _ = tx.send(Cmd::Restore(t.trail.0.clone(), t.trail.1));
        (t.tx, t.asleep, t.loading) = (tx, false, true);
    }

    /// Brings back what was closed last.
    pub(super) fn reopen(&mut self) {
        match self.closed.pop() {
            Some(Closed::Tab(s, at)) => {
                let i = self.lay(s, at);
                self.activate(i);
            }
            Some(Closed::Window(tabs)) => self.requests.push(Window::New(Opening { tabs, private: self.private, ..Default::default() })),
            None => {}
        }
    }
    /// The answer to the offer after a crash.
    pub(super) fn take_offer(&mut self, yes: bool) {
        let mut v = std::mem::take(&mut self.offer);
        if yes && !v.is_empty() {
            let (tabs, front) = v.remove(0);
            let mut id = 0;
            // The start page makes room; other tabs may be in use by now.
            let idle = self.tabs.len() == 1 && self.tabs[0].trail.0.len() < 2 && [HOME, &crate::settings::start_page()].contains(&self.tabs[0].url.as_str());
            let first = self.tabs[0].id;
            for (i, t) in tabs.into_iter().enumerate() {
                let at = self.lay(t, self.tabs.len());
                if i == front {
                    id = self.tabs[at].id;
                }
            }
            self.activate(self.place_of(id).unwrap_or(0));
            if let Some(i) = self.place_of(first).filter(|_| idle) {
                self.close(i);
                self.closed.pop();
            }
            for tabs in v {
                self.requests.push(Window::New(Opening { tabs, ..Default::default() }));
            }
        }
        profile::answered();
        self.send_view();
        self.redraw = true;
    }

    /// All tabs as they are now.
    pub fn group(&self) -> Group {
        (self.tabs.iter().map(Tab::saved).collect(), self.active)
    }
    pub fn keep_closed(&mut self, g: Group) {
        if !g.0.is_empty() {
            self.closed.push(Closed::Window(g));
        }
    }
    /// Notes that the tabs have to be written down again.
    pub(super) fn changed(&mut self) {
        if !self.private {
            self.unsaved.get_or_insert_with(|| Instant::now() + LATER);
        }
    }
    /// Hands the tabs to the profile, which writes them.
    pub fn keep_tabs(&mut self) {
        self.unsaved = None;
        if !self.private {
            profile::keep_tabs(self.number, Some(write(&self.group())));
        }
    }

    pub(super) fn offer_rect(&self) -> Rect {
        Rect { x: 0.0, y: TAB_BAR_H + TOOLBAR_H, width: self.dims().0, height: OFFER_H }
    }
    /// Yes and no.
    pub(super) fn offer_buttons(&self) -> [Rect; 2] {
        let r = self.offer_rect();
        [230.0, 106.0].map(|d| Rect { x: r.width - d, y: r.y + 6.0, width: if d > 200.0 { 116.0 } else { 94.0 }, height: 28.0 })
    }
    pub(super) fn draw_offer(&self, ui: &mut Ui) {
        let (r, th) = (self.offer_rect(), ui.th);
        let n: usize = self.offer.iter().map(|g| g.0.len()).sum();
        ui.rect(r, th.panel);
        ui.rect(Rect { y: r.y + r.height - 1.0, height: 1.0, ..r }, th.edge);
        ui.rect(Rect { width: 4.0, ..r }, th.accent);
        let [yes, no] = self.offer_buttons();
        ui.label(Rect { x: 18.0, width: yes.x - 30.0, ..r }, &format!("Oxide geçen sefer düzgün kapanmadı. {n} sekme açıktı."), 13.0, false, false, th.text);
        ui.button(yes, "Geri yükle", true, self.hot(yes));
        ui.button(no, "Kapat", false, self.hot(no));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(urls: &[&str], at: usize) -> Saved {
        Saved { urls: urls.iter().map(|u| u.to_string()).collect(), at, title: format!("t{at}"), pinned: false, zoom: 100 }
    }

    #[test]
    fn tabs_survive_being_written_down() {
        let g = (vec![Saved { pinned: true, zoom: 125, ..tab(&["https://a.test/"], 0) }, tab(&["https://b.test/1", "https://b.test/2", "https://b.test/3"], 1)], 1);
        assert_eq!(read(&(write(&g) + &write(&(vec![tab(&["oxide://home"], 0)], 0)))), [g, (vec![tab(&["oxide://home"], 0)], 0)]);
        // Addresses that mean nothing later are left out, and the place moves with them.
        let long = format!("data:text/html,{}", "x".repeat(5000));
        let g = (vec![tab(&[&long], 0), tab(&["blob:https://a.test/1", "https://a.test/", "https://b.test/"], 2)], 1);
        let r = read(&write(&g));
        assert_eq!((r[0].0.len(), r[0].0[0].urls.len(), r[0].0[0].at, r[0].1), (1, 2, 1, 0));
        // Damage costs what is damaged.
        assert_eq!(read("tab\t-\t0\t100\tx\thttps://a.test/\nwindow\t9\nunsinn\ntab\t-\t7\tx\nwindow\ntab\t-\t7\tx\tt\thttps://a.test/\n"), [(vec![Saved { title: "t".into(), ..tab(&["https://a.test/"], 0) }], 0)]);
    }

    #[test]
    fn what_a_start_shows() {
        let old = || vec![(vec![tab(&["https://a.test/"], 0)], 0), (vec![tab(&["https://b.test/"], 0)], 0)];
        let own = ["https://c.test/".to_string()];
        let v = plan(&[], old(), true, true, HOME);
        assert_eq!((v.len(), v[1].tabs.clone(), v[0].urls.len()), (2, old()[1].clone(), 0));
        let v = plan(&own, old(), true, true, HOME);
        assert_eq!((v.len(), &v[1].urls[..]), (2, &own[..]));
        // Otherwise they can be brought back, one window after the other.
        let v = plan(&[], old(), true, false, "https://start.test/");
        assert_eq!((v.len(), v[0].urls.join(""), v[0].closed.len(), v[0].offer.len()), (1, "https://start.test/".into(), 2, 0));
        // After a crash the user is always asked, as one of them may have caused it.
        let v = plan(&own, old(), false, true, HOME);
        assert_eq!((v.len(), &v[0].urls[..], v[0].offer.clone(), v[0].tabs.0.len()), (1, &own[..], old(), 0));
        assert!(plan(&[], vec![(vec![tab(&[HOME], 0)], 0)], false, false, HOME)[0].offer.is_empty());
    }
}
