//! A page that fills the screen, and the note that says which one does.

use super::*;
use crate::net;

/// How long the note stays.
const NOTE: Duration = Duration::from_secs(5);
/// How long to wait for the new size of the window.
const PATIENCE: Duration = Duration::from_millis(500);

#[derive(PartialEq)]
enum Step {
    /// The window grows; the page hears of it when it has its new size.
    Going,
    On,
    Leaving,
}

pub(super) struct Stage {
    tab: u64,
    since: Instant,
    step: Step,
    /// The window filled the screen before, as the user wanted.
    before: bool,
    /// Whether the note is seen.
    note: bool,
    site: String,
}

impl App {
    /// A page wants the screen, or has no more use for it.
    pub(super) fn stage_asked(&mut self, i: usize, on: bool) {
        let id = self.tabs[i].id;
        let own = self.stage.as_ref().is_some_and(|s| s.tab == id && s.step != Step::Leaving);
        if !on {
            return if own { self.leave_stage() } else { drop(self.tabs[i].tx.send(Cmd::Full(false))) };
        }
        if i != self.active || self.dialog_open() || self.stage.is_some() && !own {
            return drop(self.tabs[i].tx.send(Cmd::Full(false)));
        }
        if own {
            if self.stage.as_ref().is_some_and(|s| s.step == Step::On) {
                self.send(Cmd::Full(true));
            }
            return;
        }
        let url = &self.tabs[i].url;
        let site = net::host_of(url).filter(|h| !h.is_empty()).unwrap_or_else(|| "Bu sayfa".into());
        self.stage = Some(Stage { tab: id, since: Instant::now(), step: Step::Going, before: self.fullscreen, note: false, site });
        (self.menu, self.panel, self.find_open, self.focus) = (None, None, false, Focus::Page);
        self.set_suggestions(vec![]);
        self.redraw = true;
        if self.fullscreen {
            return self.stage_ready();
        }
        self.fullscreen = true;
        self.requests.push(Window::Fullscreen(true));
    }
    /// The window has its new size.
    pub(super) fn stage_ready(&mut self) {
        let Some(s) = self.stage.as_mut().filter(|s| s.step != Step::On) else { return };
        let (tab, on) = (s.tab, s.step == Step::Going);
        (s.step, s.since, s.note) = (Step::On, Instant::now(), on);
        if !on {
            self.stage = None;
        }
        self.send_view();
        if let Some(i) = self.place_of(tab) {
            let _ = self.tabs[i].tx.send(Cmd::Full(on));
        }
        self.redraw = true;
    }
    pub(super) fn leave_stage(&mut self) {
        let Some(s) = self.stage.as_mut().filter(|s| s.step != Step::Leaving) else { return };
        (s.step, s.since, s.note) = (Step::Leaving, Instant::now(), false);
        self.redraw = true;
        if s.before {
            return self.stage_ready();
        }
        self.fullscreen = false;
        self.requests.push(Window::Fullscreen(false));
    }
    /// F11: the user is done with it, whoever began.
    pub(super) fn toggle_fullscreen(&mut self) {
        if let Some(s) = &mut self.stage {
            s.before = false;
            return self.leave_stage();
        }
        self.fullscreen = !self.fullscreen;
        self.requests.push(Window::Fullscreen(self.fullscreen));
        self.send_view();
    }
    pub(super) fn stage_due(&self) -> Option<Instant> {
        let s = self.stage.as_ref()?;
        (s.step != Step::On || s.note).then_some(s.since + if s.note { NOTE } else { PATIENCE })
    }
    pub(super) fn stage_tick(&mut self) {
        let Some(s) = &mut self.stage else { return };
        if s.note && s.since.elapsed() >= NOTE {
            s.note = false;
            self.redraw = true;
        } else if s.step != Step::On && s.since.elapsed() >= PATIENCE {
            self.stage_ready();
        }
    }
    pub(super) fn draw_stage(&self, ui: &mut Ui) {
        let Some(s) = self.stage.as_ref().filter(|s| s.note) else { return };
        let (a, b) = (s.site.clone(), " tam ekranda. Çıkmak için Esc tuşuna basın.");
        let size = |t: &str, bold| self.fonts.measure_text(t, 14.0, bold, false) + 1.0;
        let (w, rest) = (self.dims().0, size(b, false));
        // The end of a long name says whose it is.
        let mut name = a.as_str();
        while !name.is_empty() && size(name, true) > w - rest - 80.0 {
            name = &name[name.chars().next().map_or(0, char::len_utf8)..];
        }
        let own = size(name, true);
        let r = Rect { x: ((w - own - rest) / 2.0 - 20.0).max(0.0), y: 24.0, width: own + rest + 40.0, height: 44.0 };
        ui.round(r, 22.0, Color::rgba(20, 24, 32, 235));
        ui.outline(r, 22.0, Color::rgba(255, 255, 255, 70));
        ui.label(Rect { x: r.x + 20.0, width: own + 2.0, ..r }, name, 14.0, true, false, Color::WHITE);
        ui.label(Rect { x: r.x + 20.0 + own, width: rest + 2.0, ..r }, b, 14.0, false, false, Color::WHITE);
    }
}
