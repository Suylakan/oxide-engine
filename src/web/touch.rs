//! Fingers on a page: the events they cause, and what the browser does with them when the
//! page leaves them alone: scrolling, clicks, and marking the word under a finger that rests.

use super::input::{Mods, Pointer};
use super::node::{wrap, wrap_opt};
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

struct Finger {
    id: u64,
    /// The numbers it has in events of pointers and of touches.
    pointer: i32,
    touch: i32,
    first: bool,
    /// Where it came down. All its events go there.
    target: NodeId,
    at: (f32, f32),
}
/// What moves along with a finger, from the beginning to the end.
#[derive(Clone, Copy)]
enum Held {
    Frame(NodeId),
    Box(NodeId),
    View,
}
#[derive(Default)]
pub struct Fingers {
    list: Vec<Finger>,
    /// The frame that has all fingers.
    frame: Option<NodeId>,
    held: Option<Held>,
    /// The browser scrolls, and the page hears no more of pointers.
    taken: bool,
    /// The page did not want the events of a mouse that follow a tap.
    mute: bool,
    count: i32,
}
impl Fingers {
    fn none(&self) -> bool {
        self.list.is_empty() && self.frame.is_none()
    }
    /// The number of the pointer that acts as a mouse.
    pub fn last(&self) -> i32 {
        self.count + 1
    }
}

impl Page {
    /// A finger, in viewport coordinates. Returns whether the page canceled its event and wants
    /// to use it itself.
    pub fn finger(&mut self, phase: Phase, id: u64, x: f32, y: f32, m: Mods) -> bool {
        self.vm.set_budget(TASK_LIMIT);
        let at = self.gesture();
        let hit = if phase == Phase::Down { self.web.doc.hit(x, y) } else { None };
        if phase == Phase::Down && self.web.fingers.none() {
            let frame = hit.filter(|&n| self.kid(Some(n)).is_some());
            let f = &mut self.web.fingers;
            *f = Fingers { frame, count: f.count, ..Default::default() };
        }
        if phase == Phase::Up && !self.web.fingers.taken {
            self.web.pointer.gesture = Some(at);
        }
        if let Some(n) = self.web.fingers.frame {
            let Some((k, kx, ky)) = self.kid(Some(n)) else {
                self.web.fingers.frame = None;
                return false;
            };
            k.web.pointer.given = Some(at);
            let own = k.finger(phase, id, x - kx, y - ky, m);
            if k.web.fingers.none() {
                self.web.fingers.frame = None;
            }
            return own;
        }
        let place = |w: &Web| w.fingers.list.iter().position(|f| f.id == id);
        if phase == Phase::Down {
            let (Some(target), None) = (hit, place(&self.web)) else { return false };
            let f = &mut self.web.fingers;
            f.count += 1;
            let touch = (0..).find(|n| !f.list.iter().any(|f| f.touch == *n)).unwrap();
            f.list.push(Finger { id, pointer: f.count + 1, touch, first: f.list.is_empty(), target, at: (x, y) });
        }
        let Some(i) = place(&self.web) else { return false };
        self.web.fingers.list[i].at = (x, y);
        let taken = self.web.fingers.taken;
        let go = match phase {
            Phase::Down => {
                if !taken {
                    self.enters(i, true, m);
                    let go = self.pointer_event(i, "pointerdown", m);
                    self.web.fingers.mute |= !go;
                }
                self.touch_event(i, "touchstart", true, m)
            }
            Phase::Move => {
                if !taken {
                    self.pointer_event(i, "pointermove", m);
                }
                self.touch_event(i, "touchmove", !taken, m)
            }
            Phase::Up | Phase::Cancel => {
                let (p, t) = if phase == Phase::Up { ("pointerup", "touchend") } else { ("pointercancel", "touchcancel") };
                if !taken {
                    self.pointer_event(i, p, m);
                    self.enters(i, false, m);
                }
                let go = self.touch_event(i, t, phase == Phase::Up, m);
                self.web.fingers.list.retain(|f| f.id != id);
                go
            }
        };
        !go
    }

    /// The browser itself uses the fingers from now on, to scroll or to zoom.
    pub fn take_fingers(&mut self) {
        let before = std::mem::replace(&mut self.web.fingers.taken, true);
        if let Some((k, _, _)) = self.kid(self.web.fingers.frame) {
            return k.take_fingers();
        }
        if !before {
            for i in 0..self.web.fingers.list.len() {
                self.pointer_event(i, "pointercancel", Mods::default());
                self.enters(i, false, Mods::default());
            }
        }
    }

    /// Entering and leaving everything around the target, which happens with the finger.
    fn enters(&mut self, i: usize, on: bool, m: Mods) {
        let t = self.web.fingers.list[i].target;
        let mut around: Vec<NodeId> = std::iter::successors(Some(t), |n| self.web.doc.dom.parent_or_host(*n)).filter(|n| self.web.doc.dom.el(*n).is_some()).collect();
        if on {
            around.reverse();
        }
        self.pointer_event(i, if on { "pointerover" } else { "pointerout" }, m);
        for n in around {
            self.pointer_event_at(i, n, if on { "pointerenter" } else { "pointerleave" }, m);
        }
    }
    fn pointer_event(&mut self, i: usize, ty: &str, m: Mods) -> bool {
        let t = self.web.fingers.list[i].target;
        self.pointer_event_at(i, t, ty, m)
    }
    fn pointer_event_at(&mut self, i: usize, target: NodeId, ty: &str, m: Mods) -> bool {
        let f = &self.web.fingers.list[i];
        let ((x, y), id, first) = (f.at, f.pointer, f.first);
        let alone = ty.ends_with("enter") || ty.ends_with("leave");
        // The finger is on the glass from the first event to the one before `pointerup`.
        let down = matches!(ty, "pointerdown" | "pointermove");
        let button = if matches!(ty, "pointermove") { -1.0 } else { 0.0 };
        let vm = &mut *self.vm;
        let (t, g, none) = (wrap(vm, target), Value::Obj(vm.global), wrap_opt(vm, None));
        let n = |v: f32| Value::Num(v as f64);
        let go = fire(vm, t, ty, "PointerEvent", &[
            ("bubbles", (!alone).into()),
            ("cancelable", (!alone && ty != "pointercancel").into()),
            ("composed", (!alone).into()),
            ("view", g),
            ("clientX", n(x)),
            ("clientY", n(y)),
            ("screenX", n(x)),
            ("screenY", n(y + 90.0)),
            ("button", Value::Num(button)),
            ("buttons", n(down as i32 as f32)),
            ("relatedTarget", none),
            ("ctrlKey", m.0.into()),
            ("shiftKey", m.1.into()),
            ("altKey", m.2.into()),
            ("pointerId", Value::Num(id as f64)),
            ("pointerType", "touch".into()),
            ("isPrimary", first.into()),
            ("pressure", n(if down { 0.5 } else { 0.0 })),
            ("width", n(24.0)),
            ("height", n(24.0)),
        ]);
        checkpoint(vm);
        go
    }
    fn touch_event(&mut self, i: usize, ty: &str, can: bool, m: Mods) -> bool {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        let mut all = vec![];
        for f in &w.fingers.list {
            all.extend([Value::Num(f.touch as f64), wrap(vm, f.target), Value::Num(f.at.0 as f64), Value::Num(f.at.1 as f64)]);
        }
        let (all, f) = (vm.array(all), w.cb.touch.clone());
        let r = vm.call(&f, &U, &[ty.into(), Value::Num(i as f64), all, can.into(), m.0.into(), m.1.into(), m.2.into()]);
        let go = match r {
            Ok(v) => v.truthy(),
            Err(e) => {
                vm.hold(|vm| report(vm, e));
                true
            }
        };
        checkpoint(vm);
        go
    }

    /// Whether the events of a mouse come from a finger, in this document and all inside of it.
    fn as_mouse(&mut self, on: bool, quiet: bool) {
        self.web.pointer.finger = if on { 1 + (quiet || self.web.fingers.mute) as u8 } else { 0 };
        for p in self.web.kids.iter_mut().filter_map(|k| k.page.as_mut()) {
            p.as_mouse(on, quiet);
        }
    }
    /// What a tap does that the page did not take for itself. Returns whether it canceled the press.
    pub fn tap(&mut self, x: f32, y: f32, m: Mods) -> bool {
        self.as_mouse(true, false);
        self.pointer(Pointer::Move, x, y, 0, m);
        let canceled = self.pointer(Pointer::Down, x, y, 0, m);
        self.pointer(Pointer::Up, x, y, 0, m);
        self.as_mouse(false, false);
        canceled
    }
    /// A finger that rested: marks the word under it and asks for the menu. Returns whether the
    /// page has a menu of its own.
    pub fn rest(&mut self, x: f32, y: f32, m: Mods) -> bool {
        self.as_mouse(true, true);
        self.pointer(Pointer::Move, x, y, 0, m);
        let (p, ox, oy) = self.hovered();
        p.mark_word(x - ox, y - oy);
        self.pointer(Pointer::Down, x, y, 2, m);
        let canceled = self.pointer(Pointer::Up, x, y, 2, m);
        self.as_mouse(false, false);
        canceled
    }
    /// Marks a word of the text or of a field, but nothing in links and buttons.
    fn mark_word(&mut self, x: f32, y: f32) {
        let Some(t) = self.web.doc.hit(x, y) else { return };
        let d = &self.web.doc.dom;
        let field = d.is_text_input(t);
        if !field && (self.web.doc.link_at(t).is_some() || d.closest(t, |e| matches!(e.tag.as_str(), "button" | "input" | "select" | "img" | "video" | "canvas")).is_some()) {
            return;
        }
        if field && d.focused != Some(t) {
            let f = self.web.doc.focusable(t);
            self.set_focus(f);
        }
        self.press(t, x, y, 2, false);
        self.release();
    }

    /// Whether a finger that moves sideways here moves a slider.
    pub fn slides(&mut self, x: f32, y: f32) -> bool {
        let hit = self.web.doc.hit(x, y);
        match self.kid(hit) {
            Some((k, kx, ky)) => k.slides(x - kx, y - ky),
            None => hit.is_some_and(|n| self.is_range(n) && !self.web.doc.dom.disabled(n)),
        }
    }
    /// Scrolls with a finger. `at` is where it came down and chooses what moves; without it the
    /// same moves on. False when nothing moved.
    pub fn pan(&mut self, at: Option<(f32, f32)>, dx: f32, dy: f32) -> bool {
        let old = self.web.doc.scroll;
        let mut inner = None;
        if let Some((x, y)) = at {
            let hit = self.web.doc.hit(x, y);
            if self.kid(hit).is_some_and(|(k, kx, ky)| k.pan(Some((x - kx, y - ky)), dx, dy)) {
                self.web.fingers.held = hit.map(Held::Frame);
                return true;
            }
            inner = self.web.doc.wheel(x, y, dx, dy);
            self.web.fingers.held = Some(inner.map_or(Held::View, Held::Box));
        } else {
            match self.web.fingers.held {
                Some(Held::Frame(n)) => return self.kid(Some(n)).is_some_and(|(k, _, _)| k.pan(None, dx, dy)),
                Some(Held::Box(n)) => inner = Some(n).filter(|&n| self.web.doc.scroll_by_hand(n, dx, dy)),
                Some(Held::View) => self.web.doc.push(dx, dy),
                None => return false,
            }
        }
        self.web.scrolled.extend(inner);
        let moved = inner.is_some() || self.web.doc.scroll != old;
        self.web.frame_wanted |= moved;
        self.web.repaint |= moved;
        moved
    }
}
