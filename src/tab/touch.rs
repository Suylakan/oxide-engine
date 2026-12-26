//! What fingers on a page mean: a tap, scrolling, resting for the menu, moving a slider. The
//! page may use them itself instead. Two fingers belong to the window, which zooms with them.

use super::*;
use crate::web::touch::Phase;

/// The number that stands for every finger.
pub const ALL: u64 = u64::MAX;
/// How far a finger may move that taps, in CSS pixels.
const SLOP: f32 = 10.0;
const REST: Duration = Duration::from_millis(500);
/// How long a page glides on, and the pixels in a millisecond at which it stops.
const GLIDE: f32 = 400.0;
const STILL: f32 = 0.02;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum What {
    #[default]
    Nothing,
    Tap,
    /// Stops a page that glides, and is no tap.
    Stop,
    /// The page uses it.
    Page,
    Scroll,
    Slide,
    /// Nothing more comes of it.
    Over,
}
#[derive(Default)]
pub(super) struct Gesture {
    what: What,
    fingers: Vec<(u64, (f32, f32))>,
    from: (f32, f32),
    mods: Mods,
    /// When the only finger came down, as long as it rests.
    since: Option<Instant>,
    /// Whether it scrolls sideways and down.
    ways: (bool, bool),
    /// Where the finger was in the last moments.
    trace: VecDeque<(Instant, f32, f32)>,
    /// Pixels in a millisecond, and when they were last applied.
    glide: Option<(f32, f32, Instant)>,
}
impl Gesture {
    /// When something is to be done without a new event.
    pub fn due(&self) -> Option<Instant> {
        let glide = self.glide.map(|g| g.2 + Duration::from_millis(8));
        [self.since.map(|t| t + REST), glide].into_iter().flatten().min()
    }
    pub fn stop(&mut self) {
        self.glide = None;
    }
}

impl Worker {
    pub(super) fn touch(&mut self, phase: Phase, id: u64, x: f32, y: f32, m: Mods, now: Instant) {
        let (Some(p), g) = (&mut self.page, &mut self.touch) else { return };
        g.mods = m;
        if id == ALL {
            // The end of a touch may have been lost, such as while a dialog was open.
            for (id, at) in std::mem::take(&mut g.fingers) {
                p.finger(Phase::Cancel, id, at.0, at.1, m);
            }
            (g.what, g.since) = (What::Nothing, None);
            return;
        }
        match phase {
            Phase::Down => {
                let moving = g.glide.take().is_some() | self.glide.take().is_some();
                g.fingers.retain(|f| f.0 != id);
                g.fingers.push((id, (x, y)));
                let own = p.finger(phase, id, x, y, m);
                if g.fingers.len() == 1 {
                    g.what = if own { What::Page } else if moving { What::Stop } else { What::Tap };
                    g.from = (x, y);
                    g.since = (g.what == What::Tap).then_some(now);
                    g.trace.clear();
                } else {
                    g.since = None;
                    if !own && matches!(g.what, What::Tap | What::Stop | What::Scroll) {
                        g.what = What::Over;
                        p.take_fingers();
                        (self.emit)(self.id, Event::Pinch);
                    }
                }
            }
            Phase::Move => {
                let Some(f) = g.fingers.iter_mut().find(|f| f.0 == id) else { return };
                let old = std::mem::replace(&mut f.1, (x, y));
                match g.what {
                    What::Tap | What::Stop => {
                        let (dx, dy) = (x - g.from.0, y - g.from.1);
                        if dx.hypot(dy) <= SLOP {
                            return;
                        }
                        g.since = None;
                        if p.finger(phase, id, x, y, m) {
                            g.what = What::Page;
                            return;
                        }
                        p.take_fingers();
                        // Nearly straight is meant straight.
                        g.ways = (dx.abs() * 2.0 > dy.abs(), dy.abs() * 2.0 > dx.abs());
                        if g.ways == (true, false) && p.slides(g.from.0, g.from.1) {
                            g.what = What::Slide;
                            p.pointer(Pointer::Move, g.from.0, g.from.1, 0, m);
                            p.pointer(Pointer::Down, g.from.0, g.from.1, 0, m);
                            p.pointer(Pointer::Move, x, y, 0, m);
                            return;
                        }
                        g.what = What::Scroll;
                        g.trace.push_back((now, x, y));
                        // The way that could still have been a tap does not count.
                        let k = 1.0 - SLOP / dx.hypot(dy);
                        p.pan(Some(g.from), if g.ways.0 { -dx * k } else { 0.0 }, if g.ways.1 { -dy * k } else { 0.0 });
                        self.dirty = true;
                    }
                    What::Scroll => {
                        p.finger(phase, id, x, y, m);
                        g.trace.push_back((now, x, y));
                        while g.trace.front().is_some_and(|t| now.saturating_duration_since(t.0) > Duration::from_millis(100)) {
                            g.trace.pop_front();
                        }
                        p.pan(None, if g.ways.0 { old.0 - x } else { 0.0 }, if g.ways.1 { old.1 - y } else { 0.0 });
                        self.dirty = true;
                    }
                    What::Slide => drop(p.pointer(Pointer::Move, x, y, 0, m)),
                    What::Page => drop(p.finger(phase, id, x, y, m)),
                    What::Over | What::Nothing => {}
                }
            }
            Phase::Up | Phase::Cancel => {
                let n = g.fingers.len();
                g.fingers.retain(|f| f.0 != id);
                if g.fingers.len() == n {
                    return;
                }
                let what = if g.fingers.is_empty() { std::mem::take(&mut g.what) } else { g.what };
                g.since = None;
                if what == What::Slide {
                    p.pointer(Pointer::Up, x, y, 0, m);
                }
                if what == What::Scroll && phase == Phase::Up {
                    // A finger that rested before it left throws nothing.
                    let age = |t: Instant| now.saturating_duration_since(t);
                    let first = g.trace.iter().find(|t| age(t.0) <= Duration::from_millis(100)).copied();
                    if let Some((t, fx, fy)) = first {
                        let ms = age(t).as_secs_f32() * 1000.0;
                        let (vx, vy) = (if g.ways.0 { (x - fx) / ms.max(8.0) } else { 0.0 }, if g.ways.1 { (y - fy) / ms.max(8.0) } else { 0.0 });
                        g.glide = (vx.hypot(vy) > 0.1).then_some((vx.clamp(-8.0, 8.0), vy.clamp(-8.0, 8.0), Instant::now()));
                    }
                }
                let own = p.finger(phase, id, x, y, m);
                if what == What::Tap && phase == Phase::Up && !own {
                    self.tap(m);
                }
            }
        }
    }

    fn tap(&mut self, m: Mods) {
        let (Some(p), (x, y)) = (&mut self.page, self.touch.from) else { return };
        self.printed.set(false);
        if !p.tap(x, y, m) {
            let hit = p.hovered().0.doc().dom.hovered;
            self.show_caret();
            if let Some(h) = hit {
                self.open_select(h);
            }
        }
    }

    /// Goes on with what does not wait for the next event.
    pub(super) fn touch_step(&mut self) {
        let (Some(p), g) = (&mut self.page, &mut self.touch) else { return };
        if let Some((vx, vy, last)) = g.glide.filter(|g| g.2.elapsed() >= Duration::from_millis(8)) {
            let ms = (last.elapsed().as_secs_f32() * 1000.0).min(50.0);
            let moved = p.pan(None, -vx * ms, -vy * ms);
            let k = (-ms / GLIDE).exp();
            g.glide = (moved && (vx * k).hypot(vy * k) > STILL).then_some((vx * k, vy * k, Instant::now()));
            self.dirty = true;
        }
        if g.since.take_if(|t| t.elapsed() >= REST).is_some() {
            g.what = What::Over;
            let ((x, y), m) = (g.from, g.mods);
            let canceled = p.rest(x, y, m);
            for (id, at) in &g.fingers {
                p.finger(Phase::Cancel, *id, at.0, at.1, m);
            }
            let hit = p.hovered().0.doc().dom.hovered;
            self.dirty = true;
            if let Some(h) = hit.filter(|_| !canceled) {
                self.open_menu(h, x, y);
            }
        }
    }
}
