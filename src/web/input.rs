//! User input: pointer, keyboard and wheel events with their default actions.

use super::node::{node_of, wrap};
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pointer {
    Move,
    Down,
    Up,
    Leave,
}

#[derive(Default)]
pub struct PointerState {
    over: Option<NodeId>,
    down: Option<NodeId>,
    buttons: u32,
    clicks: (u32, Option<Instant>, (f32, f32)),
    last: (f32, f32),
    /// Slider or field being dragged, and the last click position.
    drag: Option<NodeId>,
    /// Frame the pointer is in, and the one it was pressed in.
    inside: Option<NodeId>,
    held: Option<NodeId>,
    /// Last real user gesture, for popup permission.
    pub gesture: Option<Instant>,
    /// When the page around noticed the gesture that it is about to pass on. All of them
    /// give it the same time, as it only counts once.
    pub(super) given: Option<Instant>,
    /// More than 0 while a finger acts as a mouse: the page heard of it as a pointer already.
    /// With 2 it does not want to hear of a mouse either.
    pub(super) finger: u8,
}
impl PointerState {
    pub fn active(&self) -> bool {
        self.gesture.is_some_and(|g| g.elapsed() < Duration::from_secs(5))
    }
}

/// Modifier keys: ctrl, shift, alt.
pub type Mods = (bool, bool, bool);

fn control_of(w: &Web, n: NodeId) -> Option<NodeId> {
    w.doc.dom.closest(n, |e| matches!(e.tag.as_str(), "a" | "area" | "button" | "input" | "label" | "summary" | "select" | "textarea"))
}

/// Checkboxes and radios change before the click handlers run. Returns the undo list.
pub fn pre_activate(vm: &mut Vm, _: &Value, a: &[Value]) -> R {
    let w = web(vm);
    let Some(c) = node_of(&arg(a, 0)).and_then(|n| control_of(w, n)) else { return Ok(Value::Null) };
    let ty = w.doc.dom.attr(c, "type").unwrap_or("").to_ascii_lowercase();
    if w.doc.dom.tag(c) != "input" || !matches!(ty.as_str(), "checkbox" | "radio") || w.doc.dom.disabled(c) {
        return Ok(Value::Null);
    }
    let group: Vec<NodeId> = if ty == "radio" { w.doc.dom.descendants(w.doc.dom.root_of(c)).into_iter().filter(|&o| w.doc.dom.attr(o, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))).collect() } else { vec![c] };
    let was = w.doc.dom.is_checked(c);
    let mut undo = vec![id_value(c), was.into()];
    for o in group {
        undo.extend([id_value(o), w.doc.dom.is_checked(o).into()]);
    }
    w.doc.set_checked(c, ty == "radio" || !was);
    Ok(vm.array(undo))
}
pub fn undo_activate(vm: &mut Vm, _: &Value, a: &[Value]) -> R {
    let Some(o) = arg(a, 0).obj() else { return Ok(U) };
    let v = o.array().cloned().unwrap_or_default();
    let d = &mut web(vm).doc.dom;
    for p in v[2..].chunks(2) {
        let (Value::Num(n), on) = (&p[0], p[1].truthy()) else { continue };
        if let Some(e) = d.el_mut(*n as NodeId) {
            e.checked = Some(on);
            d.state_changed(*n as NodeId);
        }
    }
    Ok(U)
}
/// Default action of a click that was not canceled. Returns a control whose state changed.
pub fn post_activate(vm: &mut Vm, _: &Value, a: &[Value]) -> R {
    let w = web(vm);
    if let Some(o) = arg(a, 1).obj() {
        let v = o.array().cloned().unwrap_or_default();
        let Some(Value::Num(n)) = v.first() else { return Ok(Value::Null) };
        let n = *n as NodeId;
        return Ok(if w.doc.dom.is_checked(n) != v[1].truthy() { wrap(vm, n) } else { Value::Null });
    }
    let Some(n) = node_of(&arg(a, 0)) else { return Ok(Value::Null) };
    let Some(c) = control_of(w, n) else { return Ok(Value::Null) };
    if w.doc.dom.disabled(c) {
        return Ok(Value::Null);
    }
    let ty = w.doc.dom.attr(c, "type").unwrap_or("").to_ascii_lowercase();
    match (w.doc.dom.tag(c), ty.as_str()) {
        ("label", _) => {
            let t = match w.doc.dom.attr(c, "for") {
                Some(id) => w.doc.dom.find_id(w.doc.dom.root_of(c), id),
                None => w.doc.dom.descendants(c).into_iter().find(|&x| matches!(w.doc.dom.tag(x), "input" | "select" | "textarea" | "button")),
            };
            let Some(t) = t.filter(|&t| t != n && !w.doc.dom.contains(t, n)) else { return Ok(Value::Null) };
            let (el, f) = (wrap(vm, t), w.cb.focus.clone());
            vm.call(&f, &U, &[el.clone()])?;
            fire(vm, el, "click", "PointerEvent", &[("bubbles", true.into()), ("cancelable", true.into()), ("composed", true.into())]);
        }
        ("input", "submit" | "image") | ("button", "" | "submit") => {
            if let Some(f) = w.doc.form_of(c) {
                let (f, c, s) = (wrap(vm, f), wrap(vm, c), w.cb.submit.clone());
                vm.call(&s, &U, &[f, c])?;
            }
        }
        ("a" | "area", _) => {
            if let Some((_, u)) = w.doc.link_at(c) {
                if let Some(js) = u.strip_prefix("javascript:") {
                    let code = String::from_utf8_lossy(&net::percent_decode(js)).into_owned();
                    let url = w.doc.url.clone();
                    if let Err(e) = vm.run_script(&code, &url, 0) {
                        report(vm, e);
                    }
                    return Ok(Value::Null);
                }
                let same = u.contains('#') && u.split('#').next() == w.doc.url.split('#').next();
                let blank = w.doc.dom.attr(c, "target").is_some_and(|t| t.eq_ignore_ascii_case("_blank"));
                if same && !blank {
                    let old = std::mem::replace(&mut w.doc.url, u.clone());
                    w.doc.url = old.clone();
                    if old != u {
                        super::sys::push(w, Value::Null, &u, false);
                        let f = vm.native_with(0, vec![w.cb.navigated.clone(), old.into(), u.as_str().into()], |vm, _, _| {
                            let (f, a) = (vm.data_of(0), [Value::Null, vm.data_of(1), vm.data_of(2), true.into()]);
                            vm.call(&f, &U, &a)
                        });
                        w.tasks.push_back(f);
                    }
                    w.doc.scroll_to_fragment(&u);
                    w.repaint = true;
                } else {
                    w.doc.activate(c, false);
                    let r = referrer_for(&w.doc.url, &u);
                    if let Some(n) = &mut w.doc.nav {
                        n.req.headers.push(("Referer".into(), r));
                    }
                }
            }
        }
        ("input" | "button", "reset") => {
            if let Some(f) = w.doc.form_of(c) {
                let f = wrap(vm, f);
                let m = vm.get_v(&f, Key::new("reset"))?;
                vm.call(&m, &f, &[])?;
            }
        }
        ("summary", _) => {
            w.doc.activate(c, false);
        }
        _ => {}
    }
    Ok(Value::Null)
}

impl Page {
    fn mouse_event(&mut self, target: NodeId, ty: &str, x: f32, y: f32, button: i32, detail: u32, related: Option<NodeId>, m: Mods) -> bool {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        let finger = w.pointer.finger;
        if finger > 0 && ty.starts_with("pointer") || finger > 1 && !matches!(ty, "click" | "dblclick" | "contextmenu") {
            return true;
        }
        let class = if ty.starts_with("pointer") || matches!(ty, "click" | "auxclick" | "contextmenu") { "PointerEvent" } else { "MouseEvent" };
        let enter = ty.ends_with("enter") || ty.ends_with("leave");
        let (t, r, g) = (wrap(vm, target), node::wrap_opt(vm, related), Value::Obj(vm.global));
        let n = |v: f32| Value::Num(v as f64);
        let (lx, ly) = w.pointer.last;
        let go = fire(vm, t, ty, class, &[
            ("bubbles", (!enter).into()),
            ("cancelable", (!enter).into()),
            ("composed", (!enter).into()),
            ("view", g),
            ("detail", Value::Num(detail as f64)),
            ("clientX", n(x)),
            ("clientY", n(y)),
            ("screenX", n(x)),
            ("screenY", n(y + 90.0)),
            ("movementX", n(x - lx)),
            ("movementY", n(y - ly)),
            ("button", Value::Num(button as f64)),
            ("buttons", Value::Num(w.pointer.buttons as f64)),
            ("relatedTarget", r),
            ("ctrlKey", m.0.into()),
            ("shiftKey", m.1.into()),
            ("altKey", m.2.into()),
            ("pointerId", Value::Num(if finger > 0 { w.fingers.last() as f64 } else { 1.0 })),
            ("pointerType", if finger > 0 { "touch" } else { "mouse" }.into()),
            ("isPrimary", true.into()),
        ]);
        checkpoint(vm);
        go
    }

    /// Pointer input in viewport coordinates. `button`: 0 left, 1 middle, 2 right.
    /// Returns whether the page canceled the event.
    pub fn pointer(&mut self, kind: Pointer, x: f32, y: f32, button: i32, m: Mods) -> bool {
        self.vm.set_budget(TASK_LIMIT);
        let at = self.gesture();
        let hit = if kind == Pointer::Leave { None } else { self.web.doc.hit(x, y) };
        // A frame gets the pointer while it is over it or was pressed in it.
        let inner = self.web.pointer.held.or(hit).filter(|&n| kind != Pointer::Leave && self.kid(Some(n)).is_some());
        let before = std::mem::replace(&mut self.web.pointer.inside, inner);
        if before != inner {
            if let Some((k, _, _)) = self.kid(before) {
                k.pointer(Pointer::Leave, 0.0, 0.0, 0, m);
            }
        }
        let old = self.web.pointer.over;
        let old = old.filter(|&o| self.web.doc.dom.is_connected(o));
        if hit != old {
            self.web.pointer.over = hit;
            self.web.doc.dom.set_hovered(hit);
            let chain = |w: &Web, n: Option<NodeId>| {
                let mut v = vec![];
                let mut c = n;
                while let Some(x) = c {
                    if w.doc.dom.el(x).is_some() {
                        v.push(x);
                    }
                    c = w.doc.dom.parent_or_host(x);
                }
                v
            };
            let (a, b) = (chain(&self.web, old), chain(&self.web, hit));
            for p in ["pointer", "mouse"] {
                if let Some(o) = old {
                    self.mouse_event(o, &format!("{p}out"), x, y, 0, 0, hit, m);
                }
                for &n in a.iter().filter(|n| !b.contains(n)) {
                    self.mouse_event(n, &format!("{p}leave"), x, y, 0, 0, hit, m);
                }
                if let Some(h) = hit {
                    self.mouse_event(h, &format!("{p}over"), x, y, 0, 0, old, m);
                }
                for &n in b.iter().rev().filter(|n| !a.contains(n)) {
                    self.mouse_event(n, &format!("{p}enter"), x, y, 0, 0, old, m);
                }
            }
        }
        if inner.is_some() {
            match kind {
                Pointer::Down => {
                    self.web.pointer.held = inner;
                    if self.web.pointer.finger == 0 {
                        self.web.pointer.gesture = Some(at);
                    }
                    if self.web.doc.dom.focused != inner {
                        self.set_focus(inner);
                    }
                }
                Pointer::Up => self.web.pointer.held = None,
                _ => {}
            }
            self.web.pointer.last = (x, y);
            // Losing the focus runs script, which may have removed it.
            let Some((k, kx, ky)) = self.kid(inner) else { return false };
            k.web.pointer.given = Some(at);
            return k.pointer(kind, x - kx, y - ky, button, m);
        }
        let Some(t) = hit else { return false };
        let mut go = true;
        match kind {
            Pointer::Move => {
                self.mouse_event(t, "pointermove", x, y, -1, 0, None, m);
                go = self.mouse_event(t, "mousemove", x, y, 0, 0, None, m);
                if self.web.pointer.buttons & 1 != 0 {
                    self.drag(x, y);
                }
            }
            Pointer::Down => {
                let p = &mut self.web.pointer;
                // With a finger it was the end of the touch that counted.
                if p.finger == 0 {
                    p.gesture = Some(at);
                }
                p.buttons |= [1, 4, 2][button.clamp(0, 2) as usize];
                let near = (p.clicks.2.0 - x).abs() < 5.0 && (p.clicks.2.1 - y).abs() < 5.0;
                let again = near && p.clicks.1.is_some_and(|t| t.elapsed() < Duration::from_millis(500));
                p.clicks = (if again { p.clicks.0 + 1 } else { 1 }, Some(Instant::now()), (x, y));
                p.down = Some(t);
                let n = p.clicks.0;
                self.mouse_event(t, "pointerdown", x, y, button, n, None, m);
                go = self.mouse_event(t, "mousedown", x, y, button, n, None, m);
                if go && button == 0 {
                    let f = self.web.doc.focusable(t);
                    if f != self.web.doc.dom.focused {
                        self.set_focus(f);
                    }
                    self.press(t, x, y, n, m.1);
                }
            }
            Pointer::Up => {
                self.web.pointer.buttons &= ![1, 4, 2][button.clamp(0, 2) as usize];
                let n = self.web.pointer.clicks.0;
                self.web.doc.text.start = None;
                if let Some(s) = self.web.pointer.drag.take().filter(|&s| self.is_range(s)) {
                    self.changed(s);
                }
                self.mouse_event(t, "pointerup", x, y, button, n, None, m);
                self.mouse_event(t, "mouseup", x, y, button, n, None, m);
                // A click goes to the nearest common ancestor of press and release.
                let down = self.web.pointer.down.take().filter(|&d| self.web.doc.dom.is_connected(d));
                let target = down.and_then(|d| {
                    let mut c = Some(t);
                    while let Some(x) = c {
                        let mut p = Some(d);
                        while let Some(q) = p {
                            if q == x && self.web.doc.dom.el(x).is_some() {
                                return Some(x);
                            }
                            p = self.web.doc.dom.parent_or_host(q);
                        }
                        c = self.web.doc.dom.parent_or_host(x);
                    }
                    None
                });
                if let Some(c) = target {
                    match button {
                        0 => {
                            let ctrl = m.0;
                            go = self.mouse_event(c, "click", x, y, 0, n, None, m);
                            if let Some(nav) = self.web.doc.nav.as_mut().filter(|_| ctrl) {
                                (nav.new_tab, nav.behind) = (true, !m.1);
                            }
                            if n == 2 {
                                self.mouse_event(c, "dblclick", x, y, 0, 2, None, m);
                            }
                        }
                        1 => {
                            go = self.mouse_event(c, "auxclick", x, y, 1, n, None, m);
                            if let (true, Some((_, u))) = (go, self.web.doc.link_at(c)) {
                                self.web.doc.navigate(&u, true);
                                self.web.doc.nav.iter_mut().for_each(|n| n.behind = !m.1);
                            }
                        }
                        _ => go = self.mouse_event(c, "contextmenu", x, y, 2, n, None, m),
                    }
                }
            }
            Pointer::Leave => {}
        }
        self.web.pointer.last = (x, y);
        !go
    }

    pub(super) fn is_range(&self, n: NodeId) -> bool {
        self.web.doc.dom.tag(n) == "input" && self.web.doc.dom.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("range"))
    }

    /// Text caret, selection and slider handling of a primary button press.
    /// The button is up again, and moving marks nothing any more.
    pub(super) fn release(&mut self) {
        self.web.doc.text.start = None;
        self.web.pointer.drag = None;
    }
    pub(super) fn press(&mut self, t: NodeId, x: f32, y: f32, clicks: u32, extend: bool) {
        let range = self.is_range(t);
        let d = &mut self.web.doc;
        self.web.pointer.drag = None;
        if let Some(f) = d.focused_field().filter(|&f| f == t) {
            d.text.sel = None;
            match clicks {
                1 => d.caret_to(x, y, extend),
                2 => {
                    let v: Vec<char> = d.dom.value_of(f).chars().collect();
                    let c = d.caret.min(v.len());
                    let w = |c: &char| c.is_alphanumeric() || *c == '_';
                    d.anchor = c - v[..c].iter().rev().take_while(|c| w(c)).count();
                    d.caret = c + v[c..].iter().take_while(|c| w(c)).count();
                }
                _ => {
                    d.anchor = 0;
                    d.caret = d.dom.value_of(f).chars().count();
                }
            }
            self.web.pointer.drag = Some(f);
        } else if range {
            self.web.pointer.drag = Some(t);
            self.drag(x, y);
        } else {
            let control = d.dom.closest(t, |e| matches!(e.tag.as_str(), "button" | "input" | "select" | "textarea" | "video" | "canvas" | "img")).is_some();
            let at = d.text_at(x, y);
            match (&d.text.sel, extend, at) {
                (Some(_), true, Some((p, _))) if !control => d.text.start.map_or((), |s| d.select(s, p)),
                _ => {
                    d.text.sel = None;
                    d.text.start = at.filter(|_| !control).map(|a| a.0);
                    if let Some((p, true)) = at.filter(|_| clicks > 1 && !control) {
                        d.select_around(p, clicks == 2);
                    }
                }
            }
        }
        self.web.repaint = true;
    }

    fn drag(&mut self, x: f32, y: f32) {
        let d = &mut self.web.doc;
        match self.web.pointer.drag {
            Some(f) if d.dom.is_text_input(f) => {
                let (_, _, (px, py)) = self.web.pointer.clicks;
                if self.web.pointer.clicks.0 == 1 && (x - px).abs() + (y - py).abs() > 2.0 {
                    d.caret_to(x, y, true);
                }
            }
            Some(f) => {
                let Some((b, bx, _)) = d.field_box(f) else { return };
                let num = |a: &str, v: f64| d.dom.attr(f, a).and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(v);
                let (lo, hi, step) = (num("min", 0.0), num("max", 100.0), num("step", 1.0));
                let t = (((x - bx - 7.0) / (b.w - 14.0).max(1.0)) as f64).clamp(0.0, 1.0);
                let any = d.dom.attr(f, "step") == Some("any") || step <= 0.0;
                let v = lo + (hi - lo).max(0.0) * t;
                let v = if any { v } else { (lo + ((v - lo) / step).round() * step).min(hi) };
                let s = crate::js::num::to_string((v * 1e10).round() / 1e10);
                if d.dom.value_of(f) != s {
                    d.set_value(f, s);
                    let el = wrap(&mut self.vm, f);
                    fire(&mut self.vm, el, "input", "Event", &[("bubbles", true.into())]);
                    checkpoint(&mut self.vm);
                }
            }
            None => {
                let (px, py) = self.web.pointer.clicks.2;
                let (Some(s), true) = (d.text.start, (x - px).abs() + (y - py).abs() > 3.0) else { return };
                if let Some((p, _)) = d.text_at(x, y) {
                    d.select(s, p);
                }
            }
        }
        self.web.repaint = true;
    }

    fn clipboard(&mut self, ty: &str, text: &str) -> bool {
        let (el, f) = (self.active_element(), self.web.cb.clipboard.clone());
        self.vm.set_budget(TASK_LIMIT);
        let r = self.vm.call(&f, &U, &[el, ty.into(), text.into()]);
        let go = match r {
            Ok(v) => v.truthy(),
            Err(e) => {
                report(&mut self.vm, e);
                true
            }
        };
        checkpoint(&mut self.vm);
        go
    }
    fn active_element(&mut self) -> Value {
        let d = &self.web.doc.dom;
        let n = d.focused.or_else(|| d.find_tag(DOCUMENT, "body")).unwrap_or(DOCUMENT);
        wrap(&mut self.vm, n)
    }
    /// Whether the user has just acted on the page, which allows it one new tab or file.
    pub fn take_gesture(&mut self) -> bool {
        let active = self.web.pointer.active();
        self.web.pointer.gesture = None;
        active
    }
    /// Time of the gesture that is being handled.
    pub(super) fn gesture(&mut self) -> Instant {
        self.web.pointer.given.take().unwrap_or_else(Instant::now)
    }
    /// The user did something outside of the page that it hears of.
    pub fn acted(&mut self) {
        let at = self.gesture();
        self.web.pointer.gesture = Some(at);
        if let Some((k, _, _)) = self.kid(self.web.doc.dom.focused) {
            k.web.pointer.given = Some(at);
            k.acted();
        }
    }
    /// Text to put on the clipboard for a copy or cut command.
    pub fn copy(&mut self, cut: bool) -> Option<String> {
        self.web.copied = None;
        self.web.pointer.gesture = Some(Instant::now());
        if !self.clipboard(if cut { "cut" } else { "copy" }, "") {
            return self.web.copied.take();
        }
        let s = self.web.doc.selected_text();
        if cut && !s.is_empty() && self.web.doc.focused_field().is_some_and(|f| self.web.doc.dom.attr(f, "readonly").is_none()) {
            self.erase(true, false);
        }
        (!s.is_empty()).then_some(s)
    }
    pub fn paste(&mut self, text: &str) {
        if self.clipboard("paste", text) && self.web.doc.focused_field().is_some_and(|f| self.web.doc.dom.attr(f, "readonly").is_none()) {
            let area = self.web.doc.dom.focused.is_some_and(|f| self.web.doc.dom.tag(f) == "textarea");
            let t = text.replace("\r\n", "\n");
            self.type_text(&if area { t } else { t.replace('\n', " ") }, "insertFromPaste");
        }
    }
    pub fn select_all(&mut self) {
        let d = &mut self.web.doc;
        match d.focused_field() {
            Some(f) => {
                d.anchor = 0;
                d.caret = d.dom.value_of(f).chars().count();
            }
            None => d.select_all(),
        }
        self.web.repaint = true;
    }

    /// Tells the page whether it is on screen and has the keyboard.
    pub fn set_active(&mut self, visible: bool, focused: bool) {
        let (vm, w) = (&mut *self.vm, &mut *self.web);
        let g = Value::Obj(vm.global);
        if w.visible != visible {
            w.visible = visible;
            let d = wrap(vm, DOCUMENT);
            fire(vm, d, "visibilitychange", "Event", &[("bubbles", true.into())]);
        }
        if w.has_focus != focused {
            w.has_focus = focused;
            fire(vm, g, if focused { "focus" } else { "blur" }, "FocusEvent", &[]);
        }
        checkpoint(vm);
    }

    pub(super) fn set_focus(&mut self, n: Option<NodeId>) {
        let vm = &mut *self.vm;
        let (el, f) = (node::wrap_opt(vm, n), self.web.cb.focus.clone());
        task(vm, &f, &[el]);
        self.web.repaint = true;
    }

    /// Scrolls the page, or what is under a point. False when nothing moved.
    pub fn scroll_by(&mut self, at: Option<(f32, f32)>, dx: f32, dy: f32) -> bool {
        if let Some((x, y)) = at {
            let n = self.web.doc.hit(x, y);
            // At its end a frame leaves the wheel to the page around it.
            if self.kid(n).is_some_and(|(k, kx, ky)| k.scroll_by(Some((x - kx, y - ky)), dx, dy)) {
                return true;
            }
        }
        let old = self.web.doc.scroll;
        let inner = match at {
            Some((x, y)) => self.web.doc.wheel(x, y, dx, dy),
            None => {
                self.web.doc.push(dx, dy);
                None
            }
        };
        self.web.scrolled.extend(inner);
        let moved = inner.is_some() || self.web.doc.scroll != old;
        self.web.frame_wanted |= moved;
        self.web.repaint |= moved;
        moved
    }

    /// Wheel input. True unless a handler canceled the default scrolling.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, m: Mods) -> bool {
        self.vm.set_budget(TASK_LIMIT);
        let Some(t) = self.web.doc.hit(x, y) else { return true };
        if let Some((k, kx, ky)) = self.kid(Some(t)) {
            return k.wheel(x - kx, y - ky, dx, dy, m);
        }
        let vm = &mut *self.vm;
        let el = wrap(vm, t);
        let n = |v: f32| Value::Num(v as f64);
        let go = fire(vm, el, "wheel", "WheelEvent", &[
            ("bubbles", true.into()),
            ("cancelable", true.into()),
            ("composed", true.into()),
            ("deltaX", n(dx)),
            ("deltaY", n(dy)),
            ("clientX", n(x)),
            ("clientY", n(y)),
            ("ctrlKey", m.0.into()),
            ("shiftKey", m.1.into()),
        ]);
        checkpoint(vm);
        go
    }

    /// Key press with DOM `key`/`code` values. `text` is what the key would type.
    /// Returns whether the page or a form control consumed it.
    pub fn key(&mut self, down: bool, key: &str, code: &str, text: &str, repeat: bool, m: Mods) -> bool {
        self.vm.set_budget(TASK_LIMIT);
        let at = self.gesture();
        self.web.pointer.gesture = Some(at);
        let n = self.web.doc.dom.focused;
        if let Some((k, _, _)) = self.kid(n) {
            k.web.pointer.given = Some(at);
            return k.key(down, key, code, text, repeat, m);
        }
        let vm = &mut *self.vm;
        let w = &mut *self.web;
        let t = w.doc.dom.focused.or_else(|| w.doc.dom.find_tag(DOCUMENT, "body")).unwrap_or(DOCUMENT);
        let el = wrap(vm, t);
        let kc = key_code(key, code) as f64;
        let ev = |vm: &mut Vm, ty: &str, k: f64| {
            let e = [
                ("bubbles", true.into()),
                ("cancelable", true.into()),
                ("composed", true.into()),
                ("key", key.into()),
                ("code", code.into()),
                ("keyCode", Value::Num(k)),
                ("which", Value::Num(k)),
                ("charCode", Value::Num(if ty == "keypress" { k } else { 0.0 })),
                ("repeat", repeat.into()),
                ("ctrlKey", m.0.into()),
                ("shiftKey", m.1.into()),
                ("altKey", m.2.into()),
            ];
            let go = fire(vm, el.clone(), ty, "KeyboardEvent", &e);
            checkpoint(vm);
            go
        };
        if !down {
            ev(vm, "keyup", kc);
            return false;
        }
        if !ev(vm, "keydown", kc) {
            return true;
        }
        let typed = text.chars().next().filter(|c| !c.is_control() && (!m.0 || m.2));
        if typed.is_some() || key == "Enter" {
            if !ev(vm, "keypress", typed.map_or(13.0, |c| c as u32 as f64)) {
                return true;
            }
        }
        let Some(f) = self.web.doc.dom.focused else {
            return if key == "Tab" { self.tab(m.1); true } else { false };
        };
        let field = self.web.doc.dom.is_text_input(f) && self.web.doc.dom.attr(f, "readonly").is_none();
        let area = self.web.doc.dom.tag(f) == "textarea";
        match key {
            "Tab" => self.tab(m.1),
            "Enter" if !area => self.enter(f),
            "Enter" => self.type_text("\n", "insertLineBreak"),
            "Backspace" if field => self.erase(true, m.0),
            "Delete" if field => self.erase(false, m.0),
            "ArrowLeft" | "ArrowRight" | "Home" | "End" | "ArrowUp" | "ArrowDown" if self.web.doc.dom.is_text_input(f) => {
                let d = &mut self.web.doc;
                let v: Vec<char> = d.dom.value_of(f).chars().collect();
                let (c, o) = (d.caret.min(v.len()), d.anchor.min(v.len()));
                let line = |c: &&char| area && !m.0 && **c == '\n';
                let to = match key {
                    // Collapsing a selection goes to its edge.
                    "ArrowLeft" if c != o && !m.1 => c.min(o),
                    "ArrowRight" if c != o && !m.1 => c.max(o),
                    "ArrowLeft" if m.0 => c - word(&mut v[..c].iter().rev()),
                    "ArrowRight" if m.0 => c + word(&mut v[c..].iter()),
                    "ArrowLeft" => c.saturating_sub(1),
                    "ArrowRight" => (c + 1).min(v.len()),
                    "Home" => c - v[..c].iter().rev().take_while(|c| !line(c)).count(),
                    "End" => c + v[c..].iter().take_while(|c| !line(c)).count(),
                    "ArrowUp" => if area { d.caret_line(false).unwrap_or(0) } else { 0 },
                    _ => if area { d.caret_line(true).unwrap_or(v.len()) } else { v.len() },
                };
                d.move_caret(to, m.1);
            }
            " " if !field && matches!(self.web.doc.dom.tag(f), "button" | "input" | "summary") => {
                self.mouse_event(f, "click", 0.0, 0.0, 0, 0, None, m);
            }
            "ArrowUp" | "ArrowDown" if self.web.doc.dom.tag(f) == "select" => self.step_option(f, key == "ArrowDown"),
            "Escape" => {
                self.set_focus(None);
                return false;
            }
            _ if field && typed.is_some() => self.type_text(text, "insertText"),
            _ => return false,
        }
        self.web.doc.reveal_caret();
        self.web.repaint = true;
        true
    }

    fn enter(&mut self, f: NodeId) {
        let w = &mut *self.web;
        if matches!(w.doc.dom.tag(f), "a" | "button" | "summary") {
            self.mouse_event(f, "click", 0.0, 0.0, 0, 0, None, (false, false, false));
            return;
        }
        let Some(form) = w.doc.form_of(f) else { return };
        self.changed(f);
        let w = &mut *self.web;
        // Implicit submission goes through the default button when there is one.
        let submit = w.doc.form_controls(form).into_iter().find(|&c| {
            let ty = w.doc.dom.attr(c, "type").unwrap_or("").to_ascii_lowercase();
            matches!((w.doc.dom.tag(c), ty.as_str()), ("input", "submit" | "image") | ("button", "" | "submit"))
        });
        match submit {
            Some(b) => {
                self.mouse_event(b, "click", 0.0, 0.0, 0, 0, None, (false, false, false));
            }
            None => {
                let (el, s) = (wrap(&mut self.vm, form), self.web.cb.submit.clone());
                task(&mut self.vm, &s, &[el, Value::Null]);
            }
        }
    }

    fn step_option(&mut self, s: NodeId, next: bool) {
        let d = &mut self.web.doc.dom;
        let (all, can) = (d.options(s), d.enabled_options(s));
        let i = d.selected_option(s).and_then(|x| all.iter().position(|y| *y == x));
        // Without a choice the first option comes next and none before.
        let mut to = if next { all.iter().skip(i.map_or(0, |i| i + 1)).collect::<Vec<_>>() } else { all.iter().take(i.unwrap_or(0)).rev().collect() }.into_iter();
        if let Some(&n) = to.find(|o| can.contains(o)) {
            self.choose(s, n);
        }
    }
    /// Picks an option as the user would.
    pub fn choose(&mut self, select: NodeId, option: NodeId) {
        let d = &mut self.web.doc.dom;
        if d.selected_option(select) == Some(option) {
            return;
        }
        d.select_option(select, Some(option));
        for t in ["input", "change"] {
            let el = wrap(&mut self.vm, select);
            fire(&mut self.vm, el, t, "Event", &[("bubbles", true.into())]);
            checkpoint(&mut self.vm);
        }
    }

    fn changed(&mut self, f: NodeId) {
        let el = wrap(&mut self.vm, f);
        fire(&mut self.vm, el, "change", "Event", &[("bubbles", true.into())]);
        checkpoint(&mut self.vm);
    }

    fn input_event(&mut self, ty: &str, data: &str, kind: &str) -> bool {
        let Some(f) = self.web.doc.dom.focused else { return false };
        let el = wrap(&mut self.vm, f);
        let d = if data.is_empty() { Value::Null } else { data.into() };
        let go = fire(&mut self.vm, el, ty, "InputEvent", &[("bubbles", true.into()), ("composed", true.into()), ("cancelable", (ty == "beforeinput").into()), ("data", d), ("inputType", kind.into())]);
        checkpoint(&mut self.vm);
        go
    }
    /// Types or pastes into the focused field.
    pub fn type_text(&mut self, s: &str, kind: &str) {
        if self.input_event("beforeinput", s, kind) && self.web.doc.edit(s, 0, 0) {
            self.input_event("input", s, kind);
        }
        self.web.repaint = true;
    }
    fn erase(&mut self, back: bool, words: bool) {
        let Some(f) = self.web.doc.dom.focused else { return };
        let v: Vec<char> = self.web.doc.dom.value_of(f).chars().collect();
        let c = self.web.doc.caret.min(v.len());
        let n = if !words {
            1
        } else {
            if back { word(&mut v[..c].iter().rev()) } else { word(&mut v[c..].iter()) }
        };
        let kind = if back { "deleteContentBackward" } else { "deleteContentForward" };
        let (b, d) = if back { (n, 0) } else { (0, n) };
        if self.input_event("beforeinput", "", kind) && self.web.doc.edit("", b, d) {
            self.input_event("input", "", kind);
        }
    }

    fn tab(&mut self, back: bool) {
        self.web.doc.update_styles();
        let w = &self.web;
        let list: Vec<NodeId> = node::deep(&w.doc.dom, DOCUMENT)
            .into_iter()
            .filter(|&n| w.doc.takes_focus(n) && !w.doc.dom.attr(n, "tabindex").is_some_and(|t| t.trim_ascii_start().starts_with('-')))
            .collect();
        if list.is_empty() {
            return;
        }
        let i = w.doc.dom.focused.and_then(|f| list.iter().position(|&n| n == f));
        let j = match (i, back) {
            (None, false) => 0,
            (None, true) => list.len() - 1,
            (Some(i), false) => (i + 1) % list.len(),
            (Some(i), true) => (i + list.len() - 1) % list.len(),
        };
        self.set_focus(Some(list[j]));
        let d = &mut self.web.doc;
        if d.focused_field().is_some_and(|f| d.dom.tag(f) == "input") {
            self.select_all();
        }
        node::reveal_focus(&mut self.web, list[j]);
    }
}

/// Characters to the next word boundary.
fn word(it: &mut dyn Iterator<Item = &char>) -> usize {
    let v: Vec<char> = it.copied().collect();
    let sp = v.iter().take_while(|c| c.is_whitespace()).count();
    sp + v[sp..].iter().take_while(|c| !c.is_whitespace()).count()
}

/// Legacy `keyCode`.
fn key_code(key: &str, code: &str) -> u32 {
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Escape" => 27,
        " " => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        _ => match code.as_bytes() {
            [b'K', b'e', b'y', c] | [b'D', b'i', b'g', b'i', b't', c] => *c as u32,
            [b'F', r @ ..] if !r.is_empty() && r.iter().all(u8::is_ascii_digit) => 111 + std::str::from_utf8(r).unwrap().parse::<u32>().unwrap_or(1),
            _ => match key {
                ";" => 186,
                "=" => 187,
                "," => 188,
                "-" => 189,
                "." => 190,
                "/" => 191,
                _ => key.chars().next().filter(|_| key.chars().count() == 1).map_or(0, |c| c.to_ascii_uppercase() as u32),
            },
        },
    }
}
