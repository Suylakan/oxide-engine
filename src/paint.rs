//! Software painter: a display list in CSS paint order (shared with hit testing),
//! rasterized with analytic coverage for boxes, borders and shadows.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use tiny_skia::{BlendMode, 
    Color as SkColor, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

use crate::filter::Op;
use crate::css::Color;
use crate::dom::{Dom, NodeId};
use crate::fonts::{FontSet, ui_spec};
use crate::pdf::Pdf;
use crate::layout::{Child, Kind, LBox, LayoutTree, Rank, Rect, TextFrag, level, stacks};
use crate::style::{BgLayer, GradShape, GradSize, BgImage, BgSize, BorderStyle, Display, Gradient, Len, ObjectFit, Overflow, Position, Side, Style, Styles, TfOp};

// ───────────────────────── decoded images ─────────────────────────

/// A decoded raster image, or the source of an SVG that is rasterized on demand.
pub struct Img {
    pub w: f32,
    pub h: f32,
    pub pixels: Option<Pixmap>,
    pub svg: Option<String>,
}

impl Img {
    /// Whether it has fewer pixels than the place it is drawn at has dots.
    fn coarse(&self, r: &Rect) -> bool {
        self.pixels.as_ref().is_some_and(|p| p.width() as f32 <= r.width && p.height() as f32 <= r.height)
    }
}

#[derive(Default)]
pub struct ScaleCache {
    map: HashMap<(usize, u32, u32), Rc<Pixmap>>,
    bytes: usize,
}

impl ScaleCache {
    pub fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }
    pub fn get(&mut self, img: &Arc<Img>, w: u32, h: u32) -> Option<Rc<Pixmap>> {
        let key = (Arc::as_ptr(img) as usize, w, h);
        if let Some(p) = self.map.get(&key) {
            return Some(p.clone());
        }
        if w == 0 || h == 0 || w > 8000 || h > 8000 {
            return None;
        }
        let p = if let Some(src) = &img.svg {
            let k = (w as f32 / img.w).max(h as f32 / img.h);
            let (_, _, pm) = crate::svg::rasterize_document(src, k)?;
            resample(&pm, w, h)?
        } else {
            resample(img.pixels.as_ref()?, w, h)?
        };
        if self.bytes > 48 << 20 {
            self.clear();
        }
        self.bytes += (w * h * 4) as usize;
        let p = Rc::new(p);
        self.map.insert(key, p.clone());
        Some(p)
    }
}

/// Separable area-average / bilinear resampling on premultiplied pixels.
pub fn resample(src: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    if src.width() == w && src.height() == h {
        return Some(src.clone());
    }
    let mut dst = Pixmap::new(w, h)?;
    let spans = |s: u32, d: u32| -> Vec<(usize, Vec<u32>)> {
        let r = s as f32 / d as f32;
        (0..d)
            .map(|i| {
                let c = (i as f32 + 0.5) * r - 0.5;
                let rad = r.max(1.0);
                let a = (c - rad).ceil().max(0.0) as usize;
                let b = ((c + rad).floor().max(0.0) as usize).min(s as usize - 1);
                let ws: Vec<f32> = (a..=b.max(a)).map(|x| (1.0 - (x as f32 - c).abs() / rad).max(0.0)).collect();
                let sum: f32 = ws.iter().sum::<f32>().max(1e-6);
                let mut q: Vec<u32> = ws.iter().map(|v| (v / sum * 65536.0) as u32).collect();
                let tot: u32 = q.iter().sum();
                let m = q.len() / 2;
                q[m] += 65536 - tot.min(65536);
                (a.min(s as usize - 1), q)
            })
            .collect()
    };
    let (sw, sh) = (src.width() as usize, src.height() as usize);
    let xs = spans(src.width(), w);
    let ys = spans(src.height(), h);
    let sd = src.data();
    let wd = w as usize;
    let mut tmp = vec![0u8; wd * sh * 4];
    for y in 0..sh {
        let row = &sd[y * sw * 4..(y + 1) * sw * 4];
        let out = &mut tmp[y * wd * 4..(y + 1) * wd * 4];
        for (x, (a, q)) in xs.iter().enumerate() {
            let mut acc = [0u32; 4];
            for (k, wgt) in q.iter().enumerate() {
                let p = &row[(a + k) * 4..(a + k) * 4 + 4];
                for c in 0..4 {
                    acc[c] += p[c] as u32 * wgt;
                }
            }
            for c in 0..4 {
                out[x * 4 + c] = (acc[c] >> 16) as u8;
            }
        }
    }
    let dd = dst.data_mut();
    let mut acc = vec![0u32; wd * 4];
    for (y, (a, q)) in ys.iter().enumerate() {
        acc.iter_mut().for_each(|v| *v = 0);
        for (k, wgt) in q.iter().enumerate() {
            let row = &tmp[(a + k) * wd * 4..(a + k + 1) * wd * 4];
            for (o, v) in acc.iter_mut().zip(row) {
                *o += *v as u32 * wgt;
            }
        }
        for (o, v) in dd[y * wd * 4..(y + 1) * wd * 4].iter_mut().zip(&acc) {
            *o = (v >> 16) as u8;
        }
    }
    Some(dst)
}

// ───────────────────────── display list ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}
impl Clip {
    fn and(self, o: Clip) -> Clip {
        Clip { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    fn empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

enum Effect<'t> {
    Opacity(f32),
    /// Rounds the layer to this box (in page coordinates).
    Round(Rect, [f32; 4]),
    Transform(Transform),
    Mask(&'t [BgLayer], Rect),
    Filter(&'t [Op], Color),
    Blend(BlendMode),
}

enum Item<'t> {
    Box { b: &'t LBox, x: f32, y: f32, clip: Clip },
    Text { t: &'t TextFrag, x: f32, y: f32, clip: Clip, fill: Option<Color> },
    Scrollbar { track: Rect, thumb: Rect, clip: Clip },
    Push(Clip),
    Pop(Effect<'t>),
    /// What is already painted, seen through a filter.
    Behind { ops: &'t [Op], r: Rect, rad: [f32; 4], clip: Clip, o: f32, color: Color },
}

/// What a positioned box paints, waiting for its turn in the stacking context.
struct Deferred<'t> {
    over: Option<Rc<[Rank]>>,
    rank: Rank,
    items: Vec<Item<'t>>,
}

#[derive(Clone, Copy)]
struct Ctx {
    clip: Clip,
    hold: Hold,
    fill: Option<Color>,
    scroll: (f32, f32),
}

struct Collector<'a, 't> {
    dom: &'a Dom,
    items: Vec<Item<'t>>,
    /// Painted content waiting for the stacking context it belongs to, by `LBox::seq`.
    strays: HashMap<u32, Vec<Deferred<'t>>>,
    /// Contexts that are not painted, nor what belongs to them.
    hidden: HashSet<u32>,
    all: bool,
    vw: f32,
    canvas_from: Option<NodeId>,
}

/// Radii in px, reduced so adjacent corners never overlap.
fn radii(s: &Style, w: f32, h: f32) -> [f32; 4] {
    if s.radius.iter().all(|r| *r == Len::ZERO) {
        return [0.0; 4];
    }
    let r: [f32; 4] = std::array::from_fn(|i| s.radius[i].or0(w.min(h)).max(0.0));
    let mut k = 1.0f32;
    for (a, b, d) in [(0, 1, w), (2, 3, w), (1, 2, h), (3, 0, h)] {
        if r[a] + r[b] > d {
            k = k.min(d / (r[a] + r[b]));
        }
    }
    r.map(|v| v * k)
}

pub fn transform_matrix(s: &Style, w: f32, h: f32) -> Transform {
    let (ox, oy) = (s.transform_origin.0.or0(w), s.transform_origin.1.or0(h));
    let mut t = Transform::from_translate(ox, oy);
    for op in s.place.iter().chain(&s.transform) {
        t = t.pre_concat(match op {
            TfOp::Translate(x, y) => Transform::from_translate(x.or0(w), y.or0(h)),
            TfOp::Scale(x, y) => Transform::from_scale(*x, *y),
            TfOp::Rotate(d) => Transform::from_rotate(*d),
            TfOp::Skew(x, y) => Transform::from_skew(x.to_radians().tan(), y.to_radians().tan()),
            TfOp::Matrix(m) => Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5]),
        });
    }
    t.pre_translate(-ox, -oy)
}

fn is_translate(t: &Transform) -> bool {
    (t.sx - 1.0).abs() < 1e-4 && (t.sy - 1.0).abs() < 1e-4 && t.kx.abs() < 1e-4 && t.ky.abs() < 1e-4
}

/// What sticky boxes hold on to: the closest scrollport and the table around them.
#[derive(Clone, Copy)]
pub struct Hold {
    port: Clip,
    table: Clip,
    /// Whether the port is that of the window, so that scrolling the page moves it.
    pub page: bool,
    window: (f32, f32),
    /// How far the contents are drawn from their place.
    off: (f32, f32),
}
impl Hold {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Hold {
        let port = Clip { x0: x, y0: y, x1: x + w, y1: y + h };
        Hold { port, table: port, page: true, window: (w, h), off: (0.0, 0.0) }
    }

    /// The same when the window shows the page from `x`, `y`.
    pub fn at(self, x: f32, y: f32) -> Hold {
        Hold { port: Hold::new(x + self.off.0, y + self.off.1, self.window.0, self.window.1).port, ..self }
    }

    /// For something drawn `x`, `y` away from its place.
    pub fn moved(self, x: f32, y: f32) -> Hold {
        let f = |c: Clip| Clip { x0: c.x0 + x, y0: c.y0 + y, x1: c.x1 + x, y1: c.y1 + y };
        Hold { port: f(self.port), table: f(self.table), off: (self.off.0 + x, self.off.1 + y), ..self }
    }

    /// For the contents of a fixed box, whose places count from the corner of the window.
    pub fn fixed(self) -> Hold {
        Hold { page: false, ..Hold { off: (0.0, 0.0), ..self }.at(0.0, 0.0) }
    }

    /// For the contents of `b`, which stands at `x`, `y`.
    pub fn inside(mut self, b: &LBox, x: f32, y: f32) -> Hold {
        let s = &b.style;
        let own = || Clip { x0: x + b.border(3), y0: y + if b.rim.is_some() { 0.0 } else { b.border(0) }, x1: x + b.w - b.border(1), y1: y + b.h - b.border(2) };
        if s.scroller() && b.kind != Kind::Inline {
            // The padding is no place to stick to.
            let p: [f32; 4] = std::array::from_fn(|i| s.padding[i].or0(b.w).max(0.0));
            let c = own();
            (self.port, self.page) = (Clip { x0: c.x0 + p[3], y0: c.y0 + p[0], x1: c.x1 - p[1], y1: c.y1 - p[2] }, false);
        }
        if matches!(s.display, Display::Table | Display::InlineTable) {
            self.table = own();
        }
        self
    }

    /// Where the child `c` of `b` is seen, whose contents start at `x`, `y`.
    pub fn stuck(&self, b: &LBox, (x, y): (f32, f32), child: &Child) -> (f32, f32) {
        let (c, at) = (&*child.b, (x + child.x, y + child.y));
        let s = &c.style;
        if s.position != Position::Sticky {
            return at;
        }
        // Parts of a table may go anywhere in it, others stay in their parent.
        let area = if s.display.rows() || s.display == Display::Cell {
            self.table
        } else {
            let p = &b.style;
            let e: [f32; 4] = std::array::from_fn(|i| if b.open(i) { 0.0 } else { p.border(i) + p.padding[i].or0(b.w) });
            let (w, h) = if p.scroller() { (b.ext.0.max(b.w), b.ext.1.max(b.h)) } else { (b.w, b.h) };
            Clip { x0: x + e[3], y0: y + e[0], x1: x + w - e[1], y1: y + h - e[2] }
        };
        let axis = |at: f32, size: f32, port: (f32, f32), area: (f32, f32), i: usize, j: usize| {
            let room = port.1 - port.0;
            let m = |i: usize| s.margin[i].or0(b.w);
            // The first side comes last: it wins when there is no room for both.
            let at = match s.inset[j].resolve(room).map(|v| port.1 - v - size).filter(|v| at > *v) {
                Some(want) => want.max((area.0 + m(i)).min(at)),
                None => at,
            };
            match s.inset[i].resolve(room).map(|v| port.0 + v).filter(|v| at < *v) {
                Some(want) => want.min((area.1 - m(j) - size).max(at)),
                None => at,
            }
        };
        let p = &self.port;
        (axis(at.0, c.w, (p.x0, p.x1), (area.x0, area.x1), 3, 1), axis(at.1, c.h, (p.y0, p.y1), (area.y0, area.y1), 0, 2))
    }
}

impl<'t> Collector<'_, 't> {
    /// Paints `b` as a stacking context.
    fn context(&mut self, b: &'t LBox, mut x: f32, mut y: f32, mut cx: Ctx) {
        let s = &b.style;
        if s.opacity <= 0.002 && !self.all || s.clipped_out {
            self.hidden.insert(b.seq);
            return;
        }
        let mut pops = Vec::new();
        if s.blend != BlendMode::SourceOver {
            self.items.push(Item::Push(cx.clip));
            pops.push(Effect::Blend(s.blend));
        }
        if s.moved() && b.kind != Kind::Inline {
            let t = transform_matrix(s, b.w, b.h);
            if is_translate(&t) {
                x += t.tx;
                y += t.ty;
                cx.hold = cx.hold.moved(t.tx, t.ty);
            } else {
                if (t.sx * t.sy - t.kx * t.ky).abs() < 1e-6 {
                    return;
                }
                let m = 60.0;
                let area = Clip { x0: x - m, y0: y - m, x1: x + b.ext.0.max(b.w).min(4000.0) + m, y1: y + b.ext.1.max(b.h).min(4000.0) + m };
                let full = Transform::from_translate(x, y).pre_concat(t).pre_translate(-x, -y);
                // The layer is clipped by the outer clip when composited.
                self.items.push(Item::Push(cx.clip));
                pops.push(Effect::Opacity(1.0));
                self.items.push(Item::Push(area));
                pops.push(Effect::Transform(full));
                cx.clip = area;
            }
        }
        if s.opacity < 0.999 {
            self.items.push(Item::Push(cx.clip));
            pops.push(Effect::Opacity(s.opacity));
        }
        if s.masked() {
            let r = Rect { x, y, width: b.w, height: b.h };
            let c = cx.clip.and(Clip { x0: x, y0: y, x1: x + b.w, y1: y + b.h });
            self.items.push(Item::Push(c));
            pops.push(Effect::Mask(&s.mask, r));
            cx.clip = c;
        }
        if !s.backdrop.is_empty() && b.w > 0.0 && b.h > 0.0 {
            // Inside of a translucent layer nothing is behind; look from outside of it.
            let it = Item::Behind { ops: &s.backdrop, r: Rect { x, y, width: b.w, height: b.h }, rad: radii(s, b.w, b.h), clip: cx.clip, o: s.opacity, color: s.color };
            let inner = pops.iter().rev().take_while(|p| matches!(p, Effect::Opacity(o) if *o < 1.0)).count();
            self.items.insert(self.items.len() - inner, it);
        }
        if !s.filter.is_empty() {
            self.items.push(Item::Push(cx.clip));
            pops.push(Effect::Filter(&s.filter, s.color));
        }
        let mut later = Vec::new();
        let at = self.items.len() + (b.node.is_none() || b.node != self.canvas_from) as usize;
        self.boxed(b, x, y, cx, &mut later);
        later.extend(self.strays.remove(&b.seq).into_iter().flatten().map(|d| Deferred { over: None, ..d }));
        self.flush(later, at);
        for p in pops.into_iter().rev() {
            self.items.push(Item::Pop(p));
        }
    }

    /// Adds the positioned content of a context whose own background ends before `at`.
    fn flush(&mut self, mut later: Vec<Deferred<'t>>, at: usize) {
        fn path<'a>(d: &'a Deferred) -> impl Iterator<Item = &'a Rank> {
            d.over.iter().flat_map(|o| o.iter()).chain([&d.rank])
        }
        later.sort_by(|a, b| path(a).cmp(path(b)));
        let below = later.partition_point(|d| path(d).next().is_some_and(|r| r.0 < 0));
        let rest = later.split_off(below);
        let at = at.min(self.items.len());
        self.items.splice(at..at, later.into_iter().flat_map(|d| d.items));
        rest.into_iter().for_each(|mut d| self.items.append(&mut d.items));
    }

    fn boxed(&mut self, b: &'t LBox, x: f32, y: f32, mut cx: Ctx, later: &mut Vec<Deferred<'t>>) {
        let s = &b.style;
        if s.clipped_out {
            return;
        }
        if b.node.is_none() || b.node != self.canvas_from {
            self.items.push(Item::Box { b, x, y, clip: cx.clip });
        }
        if s.bg_clip_text {
            cx.fill = s
                .bg_layers
                .iter()
                .find_map(|l| if let BgImage::Gradient(g) = &l.image { g.stops.first().map(|s| s.0) } else { None })
                .or((s.background.a > 0).then_some(s.background));
        }
        // Text fields and lists show their text themselves, cut and moved as needed.
        if b.children.is_empty() && b.texts.is_empty() || matches!(b.kind, Kind::TextField | Kind::Select) {
            return;
        }
        let mut round = None;
        cx.hold = cx.hold.inside(b, x, y);
        let (mut kx, mut ky) = (x, y);
        if s.clips() && b.kind != Kind::Inline {
            let (l, t) = (x + b.border(3), y + b.border(0));
            let (r, bt) = (x + b.w - b.border(1), y + b.h - b.border(2));
            let inf = 1e7;
            let cut = s.cuts();
            let c = Clip {
                x0: if cut.0 { l } else { -inf },
                x1: if cut.0 { r } else { inf },
                y0: if cut.1 { t } else { -inf },
                y1: if cut.1 { bt } else { inf },
            };
            cx.clip = cx.clip.and(c);
            if cx.clip.empty() {
                return;
            }
            let mut rr = radii(s, b.w, b.h);
            for i in (0..4).filter(|&i| b.open(i)) {
                (rr[i], rr[(i + 1) % 4]) = (0.0, 0.0);
            }
            if cut == (true, true) && rr.iter().any(|v| *v > 0.5) {
                let inner = [rr[0] - s.border(0).max(s.border(3)), rr[1] - s.border(0).max(s.border(1)), rr[2] - s.border(2).max(s.border(1)), rr[3] - s.border(2).max(s.border(3))].map(|v| v.max(0.0));
                round = Some((Rect { x: l, y: t, width: r - l, height: bt - t }, inner));
            }
            if let Some(e) = b.node.filter(|_| s.scroller()).and_then(|n| self.dom.el(n)) {
                kx -= e.scroll_left.min((b.ext.0 - b.w).max(0.0));
                ky -= e.scroll_top.min((b.ext.1 - b.h).max(0.0));
            }
        }
        if let Some((r, rad)) = round {
            self.items.push(Item::Push(cx.clip));
            let (mut own, at) = (Vec::new(), self.items.len());
            self.kids(b, kx, ky, cx, &mut own);
            self.flush(own, at);
            self.items.push(Item::Pop(Effect::Round(r, rad)));
        } else {
            self.kids(b, kx, ky, cx, later);
        }
        if s.bar && matches!(s.overflow_y, Overflow::Auto | Overflow::Scroll) && s.scroller() && b.ext.1 > b.h + 1.0 && b.w > 30.0 && b.h > 40.0 {
            if let Some(e) = b.node.and_then(|n| self.dom.el(n)) {
                let (th, tw) = ((b.h / b.ext.1 * b.h).max(24.0), 6.0);
                let max = b.ext.1 - b.h;
                let ty = y + (e.scroll_top.min(max) / max) * (b.h - th);
                let track = Rect { x: x + b.w - tw - 2.0, y, width: tw, height: b.h };
                self.items.push(Item::Scrollbar { track, thumb: Rect { x: track.x, y: ty, width: tw, height: th }, clip: cx.clip });
            }
        }
    }

    fn kids(&mut self, b: &'t LBox, x: f32, y: f32, cx: Ctx, later: &mut Vec<Deferred<'t>>) {
        let place = |c: &'t Child| -> (f32, f32) {
            if c.b.style.position == Position::Fixed && b.node.is_none() {
                return (x + c.x + cx.scroll.0, y + c.y + cx.scroll.1);
            }
            cx.hold.stuck(b, (x, y), c)
        };
        // What hangs in this box but belongs to a context further inside waits there,
        // the innermost first: one may be part of another.
        let mut far: Vec<_> = b.children.iter().filter_map(|c| Some((c, c.over.as_ref()?))).collect();
        far.sort_by_key(|(c, _)| std::cmp::Reverse(c.b.seq));
        for (c, over) in &far {
            let mut own = Vec::new();
            self.raised(b, c, place(c), cx, &mut own);
            own.iter_mut().for_each(|d| d.over = Some((*over).clone()));
            self.strays.entry(over[over.len() - 1].1).or_default().append(&mut own);
        }
        for pass in 1..4 {
            for c in &b.children {
                if c.over.is_some() {
                    continue;
                }
                let s = &c.b.style;
                let stack = stacks(&b.style, s).0;
                let want = if stack {
                    3
                } else if s.float != Side::None {
                    2
                } else {
                    1
                };
                if want != pass {
                    continue;
                }
                let at = place(c);
                match pass {
                    3 => self.raised(b, c, at, cx, later),
                    _ if out_of_sight(&c.b, at, &cx) => {}
                    _ => self.boxed(&c.b, at.0, at.1, cx, later),
                }
            }
            if pass == 1 {
                for t in &b.texts {
                    let ty = y + t.y;
                    let f = t.style.font.size * 1.5;
                    if ty + f >= cx.clip.y0 && ty - f <= cx.clip.y1 {
                        self.items.push(Item::Text { t, x: x + t.x, y: ty, clip: cx.clip, fill: cx.fill });
                    }
                }
            }
        }
        // Contexts that were not reached because they lie outside of a clip.
        for (_, over) in far {
            let left = self.strays.remove(&over[over.len() - 1].1);
            if !over.iter().any(|r| self.hidden.contains(&r.1)) {
                later.extend(left.into_iter().flatten());
            }
        }
        let _ = self.vw;
    }

    /// Paints a child of `b` that is not part of the normal flow into a list of its own.
    fn raised(&mut self, b: &'t LBox, c: &'t crate::layout::Child, at: (f32, f32), cx: Ctx, later: &mut Vec<Deferred<'t>>) {
        if out_of_sight(&c.b, at, &cx) {
            return;
        }
        let before = std::mem::take(&mut self.items);
        // Without a context of its own, what is positioned inside joins the one around.
        let mut inner = Vec::new();
        if stacks(&b.style, &c.b.style).1 {
            self.context(&c.b, at.0, at.1, cx);
        } else {
            self.boxed(&c.b, at.0, at.1, cx, &mut inner);
        }
        let rank = (level(&b.style, &c.b.style), c.b.seq);
        later.push(Deferred { over: None, rank, items: std::mem::replace(&mut self.items, before) });
        later.append(&mut inner);
    }
}

/// Where a row or a group of rows shows its background: only behind its cells, which may be
/// higher than the row. Returns `None` when those fill it, and for all other boxes.
fn cells(b: &LBox, clip: &Clip, (x, y): (f32, f32)) -> Option<Vec<(Clip, f32)>> {
    fn add(b: &LBox, clip: &Clip, (x, y): (f32, f32), out: &mut Vec<(Clip, f32)>, full: &mut bool) {
        let mut free = b.w;
        for c in b.children.iter().map(|c| (c, x + c.x, y + c.y)).filter(|c| c.0.b.style.display == Display::Cell) {
            let (c, x, y) = c;
            free -= c.b.w;
            *full &= (c.b.h - b.h).abs() < 0.01;
            let own = clip.and(Clip { x0: x, y0: y, x1: x + c.b.w, y1: y + c.b.h });
            if !own.empty() {
                out.push((own, c.b.h));
            }
        }
        *full &= free.abs() < 0.01;
    }
    if !b.style.display.rows() {
        return None;
    }
    let (mut out, mut full) = (vec![], true);
    if b.style.display == Display::Row {
        add(b, clip, (x, y), &mut out, &mut full);
    } else {
        let mut free = b.h;
        for c in b.children.iter().filter(|c| c.b.style.display == Display::Row) {
            free -= c.b.h;
            if y + c.y < clip.y1 && y + c.y + c.b.ext.1.max(c.b.h) > clip.y0 {
                add(&c.b, clip, (x + c.x, y + c.y), &mut out, &mut full);
            }
        }
        full &= free.abs() < 0.01 * b.children.len() as f32;
    }
    (!full).then_some(out)
}

/// Whether nothing of `b` can reach the clip.
fn out_of_sight(b: &LBox, (x, y): (f32, f32), cx: &Ctx) -> bool {
    let (w, h) = (b.ext.0.max(b.w), b.ext.1.max(b.h));
    let c = &cx.clip;
    !b.style.moved() && b.kind != Kind::Inline && (y > c.y1 + 80.0 || y + h < c.y0 - 80.0 || x > c.x1 + 80.0 || x + w < c.x0 - 80.0) && !has_escaping(b)
}

/// True when a box may paint outside its extent (negative offsets of descendants).
fn has_escaping(b: &LBox) -> bool {
    let rows = b.style.display.rows();
    let sticky = |c: &LBox| rows && (c.style.position == Position::Sticky || c.style.display.rows() && has_escaping(c));
    b.children.iter().any(|c| c.x < 0.0 || c.y < 0.0 || c.b.style.position == Position::Fixed || sticky(&c.b))
}

pub struct View<'a> {
    pub dom: &'a Dom,
    pub styles: &'a Styles,
    pub tree: &'a LayoutTree,
    pub fonts: &'a FontSet,
    pub images: &'a dyn Fn(&str) -> Option<Arc<Img>>,
    pub cache: &'a RefCell<ScaleCache>,
    pub canvases: &'a HashMap<NodeId, Pixmap>,
    /// Leaves the ground transparent.
    pub clear: bool,
    /// The document cannot be scrolled by hand.
    pub locked: bool,
    /// Caret position (chars) in the focused field, when it should be visible.
    pub caret: Option<usize>,
    /// Selection anchor and caret of the focused field.
    pub field: (usize, usize),
    pub scroll: (f32, f32),
    pub viewport: (f32, f32),
}

fn canvas_source(v: &View) -> (Option<NodeId>, Option<Rc<Style>>) {
    let has = |s: &Style| s.background.a > 0 || s.bg_layers.iter().any(|l| !l.is_blank());
    for tag in ["html", "body"] {
        if let Some(n) = v.dom.find_tag(0, tag) {
            if let Some(s) = v.styles.get(n) {
                if has(s) {
                    return (Some(n), Some(s.clone()));
                }
            }
        }
    }
    (None, None)
}

/// Everything there is to paint, back to front. With `all`, also what is fully transparent:
/// it still takes clicks.
fn display_list<'t>(v: &View<'t>, all: bool) -> (Vec<Item<'t>>, Option<Rc<Style>>) {
    let (node, style) = canvas_source(v);
    let mut c = Collector { dom: v.dom, items: Vec::new(), strays: HashMap::new(), hidden: HashSet::new(), all, vw: v.viewport.0, canvas_from: node };
    let port = Clip { x0: 0.0, y0: 0.0, x1: v.viewport.0, y1: v.viewport.1 };
    let cx = Ctx { clip: port, hold: Hold::new(0.0, 0.0, port.x1, port.y1), fill: None, scroll: v.scroll };
    c.context(&v.tree.root, -v.scroll.0, -v.scroll.1, cx);
    let (w, h, full) = (v.viewport.0, v.viewport.1, v.tree.height);
    // The window draws the scrollbar of the outermost document itself.
    if v.clear && !v.locked && full > h + 1.0 && w > 30.0 && h > 40.0 {
        let th = (h / full * h).max(24.0);
        let track = Rect { x: w - 8.0, y: 0.0, width: 6.0, height: h };
        c.items.push(Item::Scrollbar { track, thumb: Rect { y: v.scroll.1 / (full - h) * (h - th), height: th, ..track }, clip: port });
    }
    (c.items, style)
}

/// Topmost element at viewport coordinates.
pub fn hit_test(v: &View, x: f32, y: f32) -> Option<NodeId> {
    let (items, _) = display_list(v, true);
    // The clip of every group, by where it ends.
    let (mut open, mut clips) = (vec![], HashMap::new());
    for (i, it) in items.iter().enumerate() {
        match it {
            Item::Push(c) => open.push(c),
            Item::Pop(_) => drop(open.pop().map(|c| clips.insert(i, c))),
            _ => {}
        }
    }
    let (mut x, mut y, mut around) = (x, y, vec![]);
    for (i, it) in items.iter().enumerate().rev() {
        match it {
            Item::Pop(e) => {
                around.push((x, y));
                if clips.get(&i).is_some_and(|c| !matches!(e, Effect::Transform(_)) && !c.has(x, y)) {
                    x = f32::NAN;
                }
                if let Effect::Transform(t) = e {
                    let mut p = tiny_skia::Point::from_xy(x, y);
                    t.invert().unwrap_or_default().map_point(&mut p);
                    (x, y) = (p.x, p.y);
                }
            }
            Item::Push(_) => (x, y) = around.pop().unwrap_or((x, y)),
            Item::Box { b, x: bx, y: by, clip } => {
                if let Some(n) = b.node {
                    if b.style.pointer_events && b.style.visible && clip.has(x, y) && x >= *bx && x < bx + b.w && y >= *by && y < by + b.h && !v.dom.blocked(n) {
                        return Some(n);
                    }
                }
            }
            Item::Text { t, x: tx, y: ty, clip, .. } => {
                if let Some(n) = t.node.and_then(|n| if v.dom.el(n).is_some() { Some(n) } else { v.dom.parent_or_host(n) }) {
                    let f = v.fonts.face(&t.style.font);
                    let s = t.style.font.size;
                    if t.style.pointer_events && t.style.visible && clip.has(x, y) && x >= *tx && x < tx + t.w && y >= ty - f.ascent * s && y < ty + f.descent * s && !v.dom.blocked(n) {
                        return Some(n);
                    }
                }
            }
            _ => {}
        }
    }
    v.dom.modal().or_else(|| v.dom.find_tag(0, "body"))
}

// ───────────────────────── surfaces & coverage ─────────────────────────

struct Surface {
    pm: Pixmap,
    /// Device position of the surface's top-left pixel.
    ox: i32,
    oy: i32,
    /// Writes down what is drawn instead of drawing it.
    pen: Option<Box<Pdf>>,
}

#[derive(Clone, Copy)]
struct IRect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}
impl IRect {
    fn list(&self) -> [i32; 4] {
        [self.x0, self.y0, self.x1, self.y1]
    }
}

fn erf(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.3275911 * x.abs());
    let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * (-x * x).exp();
    if x < 0.0 { -y } else { y }
}

/// Signed distance to a rounded rectangle (negative inside).
fn sdf(px: f32, py: f32, r: &Rect, rad: &[f32; 4]) -> f32 {
    let (cx, cy) = (r.x + r.width * 0.5, r.y + r.height * 0.5);
    let (dx, dy) = (px - cx, py - cy);
    let q = match (dx < 0.0, dy < 0.0) {
        (true, true) => rad[0],
        (false, true) => rad[1],
        (false, false) => rad[2],
        (true, false) => rad[3],
    };
    let ax = dx.abs() - r.width * 0.5 + q;
    let ay = dy.abs() - r.height * 0.5 + q;
    ax.max(ay).min(0.0) + (ax.max(0.0).powi(2) + ay.max(0.0).powi(2)).sqrt() - q
}

/// Pixel coverage of a rounded rectangle.
fn coverage(px: i32, py: i32, r: &Rect, rad: &[f32; 4]) -> f32 {
    let (x, y) = (px as f32, py as f32);
    let square = {
        let w = (x + 1.0).min(r.x + r.width) - x.max(r.x);
        let h = (y + 1.0).min(r.y + r.height) - y.max(r.y);
        w.clamp(0.0, 1.0) * h.clamp(0.0, 1.0)
    };
    if square <= 0.0 || rad == &[0.0; 4] {
        return square;
    }
    let (cx, cy) = (x + 0.5, y + 0.5);
    let left = cx < r.x + r.width * 0.5;
    let top = cy < r.y + r.height * 0.5;
    let q = rad[match (left, top) {
        (true, true) => 0,
        (false, true) => 1,
        (false, false) => 2,
        (true, false) => 3,
    }];
    let in_x = if left { cx < r.x + q } else { cx > r.x + r.width - q };
    let in_y = if top { cy < r.y + q } else { cy > r.y + r.height - q };
    if !(in_x && in_y) {
        return square;
    }
    (0.5 - sdf(cx, cy, r, rad)).clamp(0.0, 1.0)
}

#[inline]
fn blend(d: &mut [u8], c: [u32; 4], cov: u32) {
    // `c` is premultiplied, `cov` in 0..=256
    let a = c[3] * cov >> 8;
    if a == 255 {
        d[0] = c[0] as u8;
        d[1] = c[1] as u8;
        d[2] = c[2] as u8;
        d[3] = 255;
        return;
    }
    let inv = 255 - a;
    for i in 0..4 {
        let s = c[i] * cov >> 8;
        let t = d[i] as u32 * inv + 128;
        d[i] = (s + (t + (t >> 8) >> 8)).min(255) as u8;
    }
}

fn premul(c: Color) -> [u32; 4] {
    let a = c.a as u32;
    [(c.r as u32 * a + 127) / 255, (c.g as u32 * a + 127) / 255, (c.b as u32 * a + 127) / 255, a]
}

const RAMP: usize = 1024;
/// Precomputed gradient ramp plus geometry in device space.
struct Ramp {
    lut: Vec<[u32; 4]>,
    linear: Option<(f32, f32, f32)>,
    center: (f32, f32, f32, f32),
    /// Starting angle of a conic gradient in turns.
    from: Option<f32>,
    /// Where the ramp starts, and one over its length.
    span: (f32, f32),
    repeat: bool,
}
#[derive(Clone, Copy)]
enum Ink<'a> {
    Solid([u32; 4]),
    Ramp(&'a Ramp),
}
impl Ramp {
    fn new(g: &Gradient, r: &Rect, s: f32) -> Ramp {
        let (w, h) = (r.width, r.height);
        let (mut linear, mut center, mut from) = (None, (0.0, 0.0, 1.0, 1.0), None);
        let mut line = |a: f32| {
            let (dx, dy) = (a.sin(), -a.cos());
            let total = ((w * dx).abs() + (h * dy).abs()).max(0.001);
            let (cx, cy) = (r.x + w * 0.5, r.y + h * 0.5);
            // t = (p - c)·d / total + 0.5
            linear = Some((dx / total, dy / total, 0.5 - (cx * dx + cy * dy) / total));
            total
        };
        let total = match &g.shape {
            GradShape::Linear(a) => line(a.to_radians()),
            GradShape::Corner(x, y) => line((x * h).atan2(-(y * w))),
            shape => {
                let (cx, cy) = (g.center.0.or0(w / s) * s, g.center.1.or0(h / s) * s);
                let (near, far) = ((cx.min(w - cx).abs(), cy.min(h - cy).abs()), (cx.max(w - cx), cy.max(h - cy)));
                let (rx, ry) = match shape {
                    GradShape::Radial { circle, size: GradSize::To { corner, far: f } } => {
                        let (x, y) = if *f { far } else { near };
                        match (circle, corner) {
                            (true, true) => (x.hypot(y), x.hypot(y)),
                            (true, false) if *f => (x.max(y), x.max(y)),
                            (true, false) => (x.min(y), x.min(y)),
                            (false, true) => (x * std::f32::consts::SQRT_2, y * std::f32::consts::SQRT_2),
                            _ => (x, y),
                        }
                    }
                    GradShape::Radial { size: GradSize::Len(a, b), .. } => (a.or0(w / s) * s, b.or0(h / s) * s),
                    GradShape::Conic(a) => {
                        from = Some(a / 360.0);
                        (1.0, 1.0)
                    }
                    _ => unreachable!(),
                };
                center = (r.x + cx, r.y + cy, rx.max(0.01), ry.max(0.01));
                rx.max(0.01)
            }
        };
        // Resolve stop positions.
        let n = g.stops.len();
        let mut pos: Vec<Option<f32>> = g.stops.iter().map(|(_, p)| p.as_ref().and_then(|l| l.resolve(total / s)).map(|v| v * s / total)).collect();
        if n > 0 {
            pos[0].get_or_insert(0.0);
            pos[n - 1].get_or_insert(1.0);
        }
        let mut last = f32::MIN;
        for p in pos.iter_mut().flatten() {
            *p = p.max(last);
            last = *p;
        }
        let mut i = 0;
        while i < n {
            if pos[i].is_none() {
                let j = (i..n).find(|&j| pos[j].is_some()).unwrap();
                let (a, b) = (pos[i - 1].unwrap(), pos[j].unwrap());
                for k in i..j {
                    pos[k] = Some(a + (b - a) * (k - i + 1) as f32 / (j - i + 1) as f32);
                }
                i = j;
            }
            i += 1;
        }
        let pos: Vec<f32> = pos.into_iter().map(|p| p.unwrap_or(0.0)).collect();
        let (lo, hi) = (pos.first().copied().unwrap_or(0.0), pos.last().copied().unwrap_or(1.0));
        let lut = (0..=RAMP)
            .map(|i| {
                let t = lo + (hi - lo) * i as f32 / RAMP as f32;
                let col = |k: usize| {
                    let c = g.stops[k].0;
                    let a = c.a as f32 / 255.0;
                    [c.r as f32 * a, c.g as f32 * a, c.b as f32 * a, c.a as f32]
                };
                let v = if n == 0 {
                    [0.0; 4]
                } else if i == 0 {
                    col(0)
                } else if i == RAMP {
                    col(n - 1)
                } else {
                    let k = (1..n).find(|&k| t < pos[k]).unwrap_or(n - 1);
                    let f = (t - pos[k - 1]) / (pos[k] - pos[k - 1]).max(1e-6);
                    let (a, b) = (col(k - 1), col(k));
                    std::array::from_fn(|c| a[c] + (b[c] - a[c]) * f)
                };
                v.map(|c| (c + 0.5) as u32)
            })
            .collect();
        Ramp { lut, linear, center, from, span: (lo, 1.0 / (hi - lo).max(1e-6)), repeat: g.repeat && hi - lo > 1e-5 }
    }
    #[inline]
    fn at(&self, x: i32, y: i32) -> [u32; 4] {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let t = match self.linear {
            Some((a, b, c)) => px * a + py * b + c,
            None => {
                let (cx, cy, rx, ry) = self.center;
                if let Some(f) = self.from {
                    return self.color((px - cx).atan2(cy - py) / std::f32::consts::TAU - f, true);
                }
                (((px - cx) / rx).powi(2) + ((py - cy) / ry).powi(2)).sqrt()
            }
        };
        self.color(t, false)
    }
    #[inline]
    fn color(&self, t: f32, turn: bool) -> [u32; 4] {
        let t = if turn { t - t.floor() } else { t };
        let t = (t - self.span.0) * self.span.1;
        let t = if self.repeat { t - t.floor() } else { t.clamp(0.0, 1.0) };
        self.lut[(t * RAMP as f32 + 0.5) as usize]
    }
}

impl Surface {
    fn new(pm: Pixmap, ox: i32, oy: i32) -> Surface {
        Surface { pm, ox, oy, pen: None }
    }
    /// Draws on a surface of its own, as large as what can be seen of `r`, and writes that
    /// down as a picture. False if this surface is one to draw on.
    fn aside(&mut self, r: &Rect, clip: &IRect, f: impl FnOnce(&mut Surface)) -> bool {
        if self.pen.is_none() {
            return false;
        }
        let Some(q) = self.range(r, clip) else { return true };
        let Some(pm) = Pixmap::new((q.x1 - q.x0) as u32, (q.y1 - q.y0) as u32) else { return true };
        let mut s = Surface::new(pm, q.x0, q.y0);
        f(&mut s);
        self.blit(&s.pm, q.x0, q.y0, clip, None, 1.0);
        true
    }
    /// Draws a picture where `m` puts its pixels.
    fn lay(&mut self, pm: &Pixmap, m: Transform, pp: &PixmapPaint) {
        if let Some(p) = &mut self.pen {
            let (w, h) = p.size();
            return p.image(pm, m, [0, 0, w.ceil() as i32, h.ceil() as i32], None, 1.0, pp.blend_mode);
        }
        self.pm.draw_pixmap(0, 0, pm.as_ref(), pp, m, None);
    }

    fn bounds(&self) -> IRect {
        if let Some(p) = &self.pen {
            return IRect { x0: 0, y0: 0, x1: p.size().0.ceil() as i32, y1: p.size().1.ceil() as i32 };
        }
        IRect { x0: self.ox, y0: self.oy, x1: self.ox + self.pm.width() as i32, y1: self.oy + self.pm.height() as i32 }
    }

    fn range(&self, r: &Rect, clip: &IRect) -> Option<IRect> {
        let b = self.bounds();
        let o = IRect {
            x0: (r.x.floor() as i32).max(clip.x0).max(b.x0),
            y0: (r.y.floor() as i32).max(clip.y0).max(b.y0),
            x1: ((r.x + r.width).ceil() as i32).min(clip.x1).min(b.x1),
            y1: ((r.y + r.height).ceil() as i32).min(clip.y1).min(b.y1),
        };
        (o.x1 > o.x0 && o.y1 > o.y0).then_some(o)
    }

    fn row(&mut self, y: i32) -> &mut [u8] {
        let w = self.pm.width() as usize * 4;
        let i = (y - self.oy) as usize * w;
        &mut self.pm.data_mut()[i..i + w]
    }

    fn fill_rrect(&mut self, r: &Rect, rad: &[f32; 4], clip: &IRect, paint: Ink) {
        if self.aside(r, clip, |s| s.fill_rrect(r, rad, clip, paint)) {
            return;
        }
        let Some(q) = self.range(r, clip) else { return };
        let ox = self.ox;
        // Pixels strictly inside need no coverage computation.
        let (sx0, sx1) = (r.x.ceil() as i32, (r.x + r.width).floor() as i32);
        let (top, bot) = (rad[0].max(rad[1]), rad[2].max(rad[3]));
        let maxr = |a: f32, b: f32| a.max(b).ceil() as i32;
        for y in q.y0..q.y1 {
            let fy = y as f32;
            let corner = fy < r.y + top || fy + 1.0 > r.y + r.height - bot;
            let full_row = fy >= r.y && fy + 1.0 <= r.y + r.height;
            let (mut a, mut b) = (sx0, sx1);
            if corner {
                a += maxr(rad[0], rad[3]);
                b -= maxr(rad[1], rad[2]);
            }
            if !full_row {
                (a, b) = (q.x1, q.x1);
            }
            let (a, b) = (a.clamp(q.x0, q.x1), b.clamp(q.x0, q.x1));
            let b = b.max(a);
            let row = self.row(y);
            let mut edge = |x: i32| {
                let c = coverage(x, y, r, rad);
                if c > 0.0 {
                    let i = (x - ox) as usize * 4;
                    let col = match paint {
                        Ink::Solid(c) => c,
                        Ink::Ramp(g) => g.at(x, y),
                    };
                    blend(&mut row[i..i + 4], col, (c * 256.0) as u32);
                }
            };
            (q.x0..a).for_each(&mut edge);
            (b..q.x1).for_each(&mut edge);
            let span = &mut row[(a - ox) as usize * 4..(b - ox) as usize * 4];
            let solid = match paint {
                Ink::Solid(c) => Some(c),
                // Vertical gradients have one color per row.
                Ink::Ramp(g) => g.linear.filter(|l| l.0.abs() * (q.x1 - q.x0) as f32 * 512.0 < 1.0).map(|_| g.at(a, y)),
            };
            match solid {
                Some(c) if c[3] == 255 => {
                    let px = [c[0] as u8, c[1] as u8, c[2] as u8, 255];
                    span.chunks_exact_mut(4).for_each(|d| d.copy_from_slice(&px));
                }
                Some(c) => span.chunks_exact_mut(4).for_each(|d| blend(d, c, 256)),
                None => {
                    let Ink::Ramp(g) = paint else { continue };
                    let put = |d: &mut [u8], c: [u32; 4]| if c[3] > 0 { blend(d, c, 256) };
                    if let (Some((dx, dy, c)), false) = (g.linear, g.repeat) {
                        // Steps through the ramp in fixed point.
                        let k = g.span.1 * RAMP as f32;
                        let t = (((a as f32 + 0.5) * dx + (y as f32 + 0.5) * dy + c - g.span.0) * k + 0.5) as f64;
                        let (mut t, step) = ((t * 65536.0) as i64, (dx as f64 * k as f64 * 65536.0) as i64);
                        for d in span.chunks_exact_mut(4) {
                            put(d, g.lut[(t >> 16).clamp(0, RAMP as i64) as usize]);
                            t += step;
                        }
                    } else {
                        span.chunks_exact_mut(4).enumerate().for_each(|(i, d)| put(d, g.at(a + i as i32, y)));
                    }
                }
            }
        }
    }

    fn solid(&mut self, r: &Rect, rad: &[f32; 4], clip: &IRect, c: Color) {
        if let Some(p) = &mut self.pen {
            p.rect(r, rad, clip.list(), c);
        } else if c.a > 0 {
            self.fill_rrect(r, rad, clip, Ink::Solid(premul(c)));
        }
    }

    fn shadow(&mut self, r: &Rect, rad: &[f32; 4], blur: f32, clip: &IRect, color: Color, hole: Option<(&Rect, &[f32; 4])>, inset: bool) {
        let c = premul(color);
        if c[3] == 0 {
            return;
        }
        let sigma = (blur * 0.5).max(0.01);
        let ext = blur * 1.3 + 1.0;
        let area = if inset {
            *hole.unwrap().0
        } else {
            Rect { x: r.x - ext, y: r.y - ext, width: r.width + ext * 2.0, height: r.height + ext * 2.0 }
        };
        if self.aside(&area, clip, |s| s.shadow(r, rad, blur, clip, color, hole, inset)) {
            return;
        }
        let Some(q) = self.range(&area, clip) else { return };
        let soft = rad.map(|v| v.max(sigma * 1.2).min(r.width.min(r.height).max(0.0) * 0.5));
        let ox = self.ox;
        // The middle of the box is never touched: covered by the box itself, or
        // too far from the edges for an inner shadow.
        let core = match hole {
            Some((h, _)) if !inset => Some((*h, 0.0)),
            _ if inset => Some((*r, ext)),
            _ => None,
        };
        let corner = |v: f32, w: f32| v + w.max(1.0);
        for y in q.y0..q.y1 {
            let row = self.row(y);
            let mut skip = (q.x1, q.x1);
            if let Some((h, m)) = core {
                let big = if m > 0.0 { soft } else { hole.map_or([0.0; 4], |h| *h.1) };
                let fy = y as f32;
                let depth = (fy - h.y).min(h.y + h.height - fy - 1.0);
                let tall = big.iter().copied().fold(0.0, f32::max);
                let m = if depth >= corner(m, tall) { m + 1.0 } else if m == 0.0 && depth >= 1.0 { tall + 1.0 } else { f32::MAX };
                if m < h.width * 0.5 {
                    skip = (((h.x + m).ceil() as i32).clamp(q.x0, q.x1), ((h.x + h.width - m).floor() as i32).clamp(q.x0, q.x1));
                }
            }
            for x in (q.x0..skip.0).chain(skip.1.max(skip.0)..q.x1) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut mul = 1.0;
                if let Some((hr, hrad)) = hole {
                    let cv = coverage(x, y, hr, hrad);
                    mul = if inset { cv } else { 1.0 - cv };
                    if mul <= 0.0 {
                        continue;
                    }
                }
                let d = sdf(px, py, r, &soft);
                let mut v = if blur < 0.5 { (0.5 - d).clamp(0.0, 1.0) } else { 0.5 - 0.5 * erf(d / (sigma * std::f32::consts::SQRT_2)) };
                if inset {
                    v = 1.0 - v;
                }
                let cov = (v * mul * 256.0) as u32;
                if cov > 0 {
                    let i = (x - ox) as usize * 4;
                    blend(&mut row[i..i + 4], c, cov);
                }
            }
        }
    }

    /// Border ring between `r` and its inner edge; the side is chosen per pixel.
    fn border(&mut self, r: &Rect, rad: &[f32; 4], w: [f32; 4], col: [Color; 4], style: [BorderStyle; 4], clip: &IRect) {
        let Some(q) = self.range(r, clip) else { return };
        let inner = Rect { x: r.x + w[3], y: r.y + w[0], width: (r.width - w[1] - w[3]).max(0.0), height: (r.height - w[0] - w[2]).max(0.0) };
        let irad = [rad[0] - w[0].max(w[3]), rad[1] - w[0].max(w[1]), rad[2] - w[2].max(w[1]), rad[3] - w[2].max(w[3])].map(|v| v.max(0.0));
        if let Some(p) = &mut self.pen {
            let on: Vec<usize> = (0..4).filter(|&i| w[i] > 0.0 && col[i].a > 0).collect();
            let plain = on.iter().all(|&i| !matches!(style[i], BorderStyle::Dashed | BorderStyle::Dotted) && !(style[i] == BorderStyle::Double && w[i] >= 3.0));
            if plain && w.iter().zip(&col).all(|(w, c)| *w == 0.0 || *c == col[on.first().copied().unwrap_or(0)]) {
                return on.first().into_iter().for_each(|&i| p.ring(r, rad, &inner, &irad, clip.list(), col[i]));
            }
            // The corners of the box and of what is in it, clockwise.
            let corners = |r: &Rect| [(r.x, r.y), (r.x + r.width, r.y), (r.x + r.width, r.y + r.height), (r.x, r.y + r.height)];
            let (a, b) = (corners(r), corners(&inner));
            if plain && *rad == [0.0; 4] {
                return on.iter().for_each(|&i| p.polygon(&[a[i], a[(i + 1) % 4], b[(i + 1) % 4], b[i]], clip.list(), col[i]));
            }
            // One side after the other, as most of the box is empty.
            let deep = [rad[0].max(rad[1]).max(w[0]), rad[1].max(rad[2]).max(w[1]), rad[2].max(rad[3]).max(w[2]), rad[3].max(rad[0]).max(w[3])];
            let (y0, y1) = (r.y + deep[0], r.y + r.height - deep[2]);
            let sides = [Rect { height: deep[0], ..*r }, Rect { x: r.x + r.width - deep[1], y: y0, width: deep[1], height: y1 - y0 }, Rect { y: y1, height: deep[2], ..*r }, Rect { y: y0, width: deep[3], height: y1 - y0, ..*r }];
            for q in sides.iter().filter(|q| q.width > 0.0 && q.height > 0.0) {
                let part = IRect { x0: clip.x0.max(q.x.round() as i32), y0: clip.y0.max(q.y.round() as i32), x1: clip.x1.min((q.x + q.width).round() as i32), y1: clip.y1.min((q.y + q.height).round() as i32) };
                self.aside(q, &part, |s| s.border(r, rad, w, col, style, &part));
            }
            return;
        }
        let c = col.map(premul);
        let hollow = inner.width > 0.0 && inner.height > 0.0;
        let skip0 = (inner.x + irad[0].max(irad[3])).ceil() as i32;
        let skip1 = (inner.x + inner.width - irad[1].max(irad[2])).floor() as i32;
        let ox = self.ox;
        for y in q.y0..q.y1 {
            let fy = y as f32 + 0.5;
            let mid = hollow && fy - 0.5 >= inner.y && fy + 0.5 <= inner.y + inner.height;
            let row = self.row(y);
            let mut x = q.x0;
            while x < q.x1 {
                if mid && x >= skip0 && x < skip1 {
                    x = skip1;
                    continue;
                }
                let mut cv = coverage(x, y, r, rad);
                if cv > 0.0 && hollow {
                    cv -= coverage(x, y, &inner, &irad);
                }
                if cv > 0.003 {
                    let fx = x as f32 + 0.5;
                    let d = [(fy - r.y) / w[0].max(1e-4), (r.x + r.width - fx) / w[1].max(1e-4), (r.y + r.height - fy) / w[2].max(1e-4), (fx - r.x) / w[3].max(1e-4)];
                    let mut k = 0;
                    for i in 1..4 {
                        if d[i] < d[k] {
                            k = i;
                        }
                    }
                    let along = if k % 2 == 0 { fx - r.x } else { fy - r.y };
                    let on = match style[k] {
                        BorderStyle::Dashed => (along / (w[k] * 3.0).max(3.0)) as i32 % 2 == 0,
                        BorderStyle::Dotted => (along / w[k].max(1.0)) as i32 % 2 == 0,
                        BorderStyle::Double if w[k] >= 3.0 => !(0.34..0.67).contains(&d[k]),
                        _ => true,
                    };
                    if on && c[k][3] > 0 {
                        let i = (x - ox) as usize * 4;
                        blend(&mut row[i..i + 4], c[k], (cv * 256.0) as u32);
                    }
                }
                x += 1;
            }
        }
    }

    /// Draws `pm` with its top-left at (x, y), clipped to `clip` and a rounded rect.
    /// Draws a line through some points.
    fn stroke(&mut self, at: &[(f32, f32)], width: f32, color: Color, clip: &IRect) {
        if let Some(p) = &mut self.pen {
            return p.line(at, width, clip.list(), color);
        }
        let far = |f: fn(f32, f32) -> f32, i: usize, by: f32| at.iter().map(|p| [p.0, p.1][i]).reduce(f).unwrap_or(0.0) + by;
        let (x, y) = (far(f32::min, 0, -width).floor(), far(f32::min, 1, -width).floor());
        let Some(mut pm) = Pixmap::new((far(f32::max, 0, width) - x).ceil().max(1.0) as u32, (far(f32::max, 1, width) - y).ceil().max(1.0) as u32) else { return };
        let mut pb = PathBuilder::new();
        for (i, p) in at.iter().enumerate() {
            if i == 0 { pb.move_to(p.0 - x, p.1 - y) } else { pb.line_to(p.0 - x, p.1 - y) }
        }
        if let Some(p) = pb.finish() {
            stroke_icon_path(&mut pm, &p, width, color);
        }
        self.blit(&pm, x as i32, y as i32, clip, None, 1.0);
    }

    fn blit(&mut self, pm: &Pixmap, x: i32, y: i32, clip: &IRect, round: Option<(&Rect, &[f32; 4])>, opacity: f32) {
        if let Some(p) = &mut self.pen {
            return p.image(pm, Transform::from_translate(x as f32, y as f32), clip.list(), round, opacity, BlendMode::SourceOver);
        }
        let r = Rect { x: x as f32, y: y as f32, width: pm.width() as f32, height: pm.height() as f32 };
        let Some(mut q) = self.range(&r, clip) else { return };
        // Whole-pixel boxes with square corners only need clipping.
        let mut round = round;
        if let Some((r, _)) = round.filter(|(r, rad)| **rad == [0.0; 4] && [r.x, r.y, r.width, r.height].iter().all(|v| v.fract() == 0.0)) {
            q = IRect { x0: q.x0.max(r.x as i32), y0: q.y0.max(r.y as i32), x1: q.x1.min((r.x + r.width) as i32), y1: q.y1.min((r.y + r.height) as i32) };
            round = None;
        }
        let sw = pm.width() as usize;
        let data = pm.data();
        let ox = self.ox;
        let op = (opacity * 256.0) as u32;
        for py in q.y0..q.y1 {
            let src = &data[(py - y) as usize * sw * 4..];
            let row = self.row(py);
            let plain = match round {
                Some((r, rad)) => (py as f32) < r.y + rad[0].max(rad[1]) || py as f32 + 1.0 > r.y + r.height - rad[2].max(rad[3]) || r.x.fract() + r.width.fract() != 0.0,
                None => false,
            };
            if !plain && op == 256 && q.x1 > q.x0 {
                let n = (q.x1 - q.x0) as usize * 4;
                let (si, di) = ((q.x0 - x) as usize * 4, (q.x0 - ox) as usize * 4);
                for (d, s) in row[di..di + n].chunks_exact_mut(4).zip(src[si..si + n].chunks_exact(4)) {
                    match s[3] {
                        0 => {}
                        255 => d.copy_from_slice(s),
                        _ => blend(d, [s[0] as u32, s[1] as u32, s[2] as u32, s[3] as u32], 256),
                    }
                }
                continue;
            }
            for px in q.x0..q.x1 {
                let si = (px - x) as usize * 4;
                let s = &src[si..si + 4];
                if s[3] == 0 {
                    continue;
                }
                let mut cov = op;
                if let (true, Some((r, rad))) = (plain, round) {
                    cov = (coverage(px, py, r, rad) * op as f32) as u32;
                }
                let di = (px - ox) as usize * 4;
                blend(&mut row[di..di + 4], [s[0] as u32, s[1] as u32, s[2] as u32, s[3] as u32], cov);
            }
        }
    }

    fn glyphs(&mut self, fonts: &FontSet, spec: &crate::fonts::Spec, text: &str, x: f32, baseline: f32, spacing: f32, clip: &IRect, c: Color) -> f32 {
        if let Some(p) = &mut self.pen {
            return p.text(fonts, spec, text, x, baseline, spacing, clip.list(), c);
        }
        let face = fonts.face(spec);
        let pc = premul(c);
        let b = self.bounds();
        let clip = IRect { x0: clip.x0.max(b.x0), y0: clip.y0.max(b.y0), x1: clip.x1.min(b.x1), y1: clip.y1.min(b.y1) };
        let base = baseline.round() as i32;
        let mut pen = x;
        for ch in text.chars() {
            let adv = fonts.advance(spec, &face, ch) + spacing;
            if pc[3] > 0 && pen + adv * 2.0 + spec.size > clip.x0 as f32 && pen - spec.size < clip.x1 as f32 && !ch.is_whitespace() {
                let q = (pen * 3.0).round() as i32;
                let (ix, sub) = (q.div_euclid(3), q.rem_euclid(3));
                if let Some(g) = fonts.glyph(spec, ch, sub as u8) {
                    let gx = ix + g.x;
                    let gy = base + g.y;
                    let (x0, x1) = (gx.max(clip.x0), (gx + g.w as i32).min(clip.x1));
                    let (y0, y1) = (gy.max(clip.y0), (gy + g.h as i32).min(clip.y1));
                    let ox = self.ox;
                    for py in y0..y1 {
                        let row = self.row(py);
                        if g.color {
                            let src = &g.bitmap[(py - gy) as usize * g.w * 4..];
                            for px in x0..x1 {
                                let (i, j) = ((px - ox) as usize * 4, (px - gx) as usize * 4);
                                blend(&mut row[i..i + 4], [src[j] as u32, src[j + 1] as u32, src[j + 2] as u32, src[j + 3] as u32], pc[3] + (pc[3] >> 7));
                            }
                            continue;
                        }
                        let src = &g.bitmap[(py - gy) as usize * g.w..];
                        for px in x0..x1 {
                            let cv = src[(px - gx) as usize] as u32;
                            if cv > 0 {
                                let i = (px - ox) as usize * 4;
                                blend(&mut row[i..i + 4], pc, cv + (cv >> 7));
                            }
                        }
                    }
                }
            }
            pen += adv;
            if pen > clip.x1 as f32 + spec.size {
                break;
            }
        }
        pen - x
    }
}

// ───────────────────────── painter ─────────────────────────

struct Painter<'a> {
    v: &'a View<'a>,
    s: f32,
    /// Device offset of the viewport origin.
    dx: f32,
    dy: f32,
    layers: Vec<Surface>,
    /// Whether each open `Item::Push` has a surface of its own.
    open: Vec<bool>,
    /// Pixels that further layers may still use.
    room: usize,
}

/// Shrinks every layer to what is drawn in it and to what can be seen of it in `view`.
fn fit_layers(items: &mut [Item], view: Clip) {
    const NONE: Clip = Clip { x0: f32::MAX, y0: f32::MAX, x1: f32::MIN, y1: f32::MIN };
    let join = |a: Clip, b: Clip| if b.empty() { a } else { Clip { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) } };
    let around = |r: Rect, m: f32| Clip { x0: r.x - m, y0: r.y - m, x1: r.x + r.width + m, y1: r.y + r.height + m };
    // Smallest box around `c` after `t`, and a little more for smoothing.
    let mapped = |c: Clip, t: Transform| {
        let mut p = [(c.x0, c.y0), (c.x1, c.y0), (c.x0, c.y1), (c.x1, c.y1)].map(|(x, y)| tiny_skia::Point::from_xy(x, y));
        t.map_points(&mut p);
        p.iter().fold(NONE, |a, p| Clip { x0: a.x0.min(p.x - 2.0), y0: a.y0.min(p.y - 2.0), x1: a.x1.max(p.x + 2.0), y1: a.y1.max(p.y + 2.0) })
    };
    let mut open: Vec<(usize, Clip)> = vec![];
    // How far each layer moves things, by the place it begins at.
    let mut ends: HashMap<usize, (Option<Transform>, f32)> = HashMap::new();
    for i in 0..items.len() {
        let area = match &items[i] {
            Item::Push(_) => {
                open.push((i, NONE));
                continue;
            }
            Item::Pop(e) => {
                let Some((at, inner)) = open.pop() else { continue };
                let far = if let Effect::Filter(f, _) = e { crate::filter::reach(f) } else { 0.0 };
                let e = if let Effect::Transform(t) = e { Some(*t) } else { None };
                ends.insert(at, (e, far));
                let inner = Clip { x0: inner.x0 - far, y0: inner.y0 - far, x1: inner.x1 + far, y1: inner.y1 + far };
                let Item::Push(c) = &mut items[at] else { continue };
                *c = c.and(inner);
                match e {
                    Some(t) if !c.empty() => mapped(*c, t),
                    _ => *c,
                }
            }
            _ if open.is_empty() => continue,
            Item::Box { b, x, y, clip } => {
                let shadow = b.style.shadows.iter().map(|s| s.blur + s.spread.max(0.0) + s.x.abs().max(s.y.abs())).fold(0.0, f32::max);
                let m = 2.0 + shadow + b.style.outline.map_or(0.0, |o| o.0);
                around(Rect { x: *x, y: *y, width: b.w, height: b.h }, m).and(*clip)
            }
            Item::Text { t, x, y, clip, .. } => {
                let f = t.style.font.size;
                around(Rect { x: *x, y: *y - f, width: t.w, height: f * 1.4 }, f).and(*clip)
            }
            Item::Behind { r, clip, .. } => around(*r, 1.0).and(*clip),
            Item::Scrollbar { track, thumb, clip } => join(around(*track, 1.0), around(*thumb, 1.0)).and(*clip),
        };
        if let Some(o) = open.last_mut() {
            o.1 = join(o.1, area);
        }
    }
    // From the outside in: what the layer around does not show need not be painted.
    let mut seen = vec![view];
    for (i, it) in items.iter_mut().enumerate() {
        match it {
            Item::Push(c) => {
                let (t, far) = ends.get(&i).copied().unwrap_or((None, 0.0));
                let v = *seen.last().unwrap();
                // Edges of what is drawn turned or blurred are smoothed. All other layers stay
                // inside of the one around: blending needs both of them.
                let m = far + if t.is_some() || far > 0.0 { 2.0 } else { 0.0 };
                let v = Clip { x0: v.x0 - m, y0: v.y0 - m, x1: v.x1 + m, y1: v.y1 + m };
                let v = t.and_then(|t| t.invert()).map_or(v, |t| mapped(v, t));
                *c = c.and(v);
                seen.push(*c);
            }
            Item::Pop(_) if seen.len() > 1 => drop(seen.pop()),
            _ => {}
        }
    }
}

/// Paints the page into `pm`, with the viewport's origin at device (`dx`, `dy`).
pub fn paint_page(pm: &mut Pixmap, v: &View, s: f32, dx: f32, dy: f32) {
    let (vw, vh) = v.viewport;
    paint_part(pm, v, s, dx, dy, Clip { x0: 0.0, y0: 0.0, x1: vw, y1: vh });
}
/// Paints what lies in `part` of the window.
pub fn paint_part(pm: &mut Pixmap, v: &View, s: f32, dx: f32, dy: f32, part: Clip) {
    paint(pm, None, v, s, dx, dy, part);
}
/// Writes the window down in a file instead of painting it. `link` finds the target of an address.
pub fn write_page(pdf: Box<Pdf>, v: &View, s: f32, dx: f32, dy: f32, link: &dyn Fn(&str) -> Option<String>) -> Box<Pdf> {
    let (vw, vh) = v.viewport;
    let part = Clip { x0: 0.0, y0: 0.0, x1: vw, y1: vh };
    let mut pdf = paint(&mut Pixmap::new(1, 1).unwrap(), Some(pdf), v, s, dx, dy, part).unwrap();
    let mut open = 0;
    for it in display_list(v, false).0 {
        match it {
            Item::Push(_) => open += 1,
            Item::Pop(_) => open -= 1,
            Item::Text { t, x, y, clip, .. } if open == 0 && t.style.visible => {
                let up = std::iter::successors(t.node, |n| v.dom.parent_or_host(*n)).take(4096);
                let Some(to) = up.filter(|n| v.dom.tag(*n) == "a").find_map(|n| v.dom.attr(n, "href")).and_then(link) else { continue };
                let (f, z) = (v.fonts.face(&t.style.font), t.style.font.size);
                let c = clip.and(part).and(Clip { x0: x, y0: y - f.ascent * z, x1: x + t.w, y1: y + f.descent * z });
                if !c.empty() {
                    pdf.link(Rect { x: c.x0 * s + dx, y: c.y0 * s + dy, width: (c.x1 - c.x0) * s, height: (c.y1 - c.y0) * s }, to);
                }
            }
            _ => {}
        }
    }
    pdf
}
fn paint(pm: &mut Pixmap, pen: Option<Box<Pdf>>, v: &View, s: f32, dx: f32, dy: f32, part: Clip) -> Option<Box<Pdf>> {
    let (mut items, canvas) = display_list(v, false);
    let (vw, vh) = v.viewport;
    fit_layers(&mut items, part);
    let clip = IRect { x0: (dx + part.x0 * s) as i32, y0: (dy + part.y0 * s) as i32, x1: (dx + part.x1 * s).ceil() as i32, y1: (dy + part.y1 * s).ceil() as i32 };
    let taken = std::mem::replace(pm, Pixmap::new(1, 1).unwrap());
    let mut p = Painter { v, s, dx, dy, layers: vec![Surface { pen, ..Surface::new(taken, 0, 0) }], open: vec![], room: crate::limits::LAYERS };
    let area = Rect { x: dx, y: dy, width: vw * s, height: vh * s };
    if v.clear {
        p.top().pm.fill(tiny_skia::Color::TRANSPARENT);
    } else {
        p.top().solid(&area, &[0.0; 4], &clip, crate::css::canvas(v.styles.dark(v.dom)).0);
    }
    if let Some(st) = canvas {
        let r = Rect { x: -v.scroll.0, y: -v.scroll.1, width: vw.max(v.tree.width), height: v.tree.height.max(vh) };
        p.background(&st, r, r, [0.0; 4], part);
    }
    let mut skip = 0;
    for it in &items {
        // Layers without visible content are left out entirely.
        match it {
            Item::Push(c) if skip > 0 || c.empty() => skip += 1,
            Item::Pop(_) if skip > 0 => skip -= 1,
            _ if skip > 0 => {}
            _ => p.item(it),
        }
    }
    let top = p.layers.swap_remove(0);
    *pm = top.pm;
    top.pen
}

impl Painter<'_> {
    fn top(&mut self) -> &mut Surface {
        self.layers.last_mut().unwrap()
    }
    fn dev(&self, r: Rect) -> Rect {
        Rect { x: r.x * self.s + self.dx, y: r.y * self.s + self.dy, width: r.width * self.s, height: r.height * self.s }
    }
    /// Snaps box edges to device pixels so adjacent boxes tile without seams.
    fn snap(&self, r: Rect) -> Rect {
        let d = self.dev(r);
        let (x0, y0) = (d.x.round(), d.y.round());
        let (mut x1, mut y1) = ((d.x + d.width).round(), (d.y + d.height).round());
        if d.width > 0.2 && x1 == x0 {
            x1 += 1.0;
        }
        if d.height > 0.2 && y1 == y0 {
            y1 += 1.0;
        }
        Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
    }
    fn iclip(&self, c: Clip) -> IRect {
        let f = |v: f32, d: f32| (v * self.s + d).round().clamp(-1e6, 1e6) as i32;
        IRect { x0: f(c.x0, self.dx), y0: f(c.y0, self.dy), x1: f(c.x1, self.dx), y1: f(c.y1, self.dy) }
    }

    fn item(&mut self, it: &Item) {
        match it {
            Item::Box { b, x, y, clip } => {
                if b.style.visible {
                    self.boxed(b, *x, *y, *clip);
                }
            }
            Item::Text { t, x, y, clip, fill } => {
                if t.style.visible {
                    self.text(t, *x, *y, *clip, *fill);
                }
            }
            Item::Scrollbar { track, thumb, clip } => {
                let c = self.iclip(*clip);
                let _ = track;
                let r = self.dev(*thumb);
                let rad = [r.width * 0.5; 4];
                self.top().solid(&r, &rad, &c, Color::rgba(128, 128, 128, 150));
            }
            Item::Behind { .. } if self.top().pen.is_some() => {}
            Item::Behind { ops, r, rad, clip, o, color } => {
                let (s, c, d) = (self.s, self.iclip(*clip), self.snap(*r));
                let top = self.top();
                // Only what lies under the box counts, so neighbours do not shine in.
                let Some(q) = top.range(&d, &c) else { return };
                let Some(mut pm) = Pixmap::new((q.x1 - q.x0) as u32, (q.y1 - q.y0) as u32) else { return };
                for (y, row) in (q.y0..).zip(pm.data_mut().chunks_exact_mut((q.x1 - q.x0) as usize * 4)) {
                    let at = (q.x0 - top.ox) as usize * 4;
                    row.copy_from_slice(&top.row(y)[at..at + row.len()]);
                }
                crate::filter::apply(&mut pm, ops, s, *color);
                // The edges of the picture mix with nothing; what is there is opaque all the same.
                pm.data_mut().chunks_exact_mut(4).filter(|p| p[3] > 0 && p[3] < 255).for_each(|p| {
                    let a = p[3] as u32;
                    p.iter_mut().for_each(|v| *v = (*v as u32 * 255 / a).min(255) as u8);
                });
                let rad = rad.map(|v| v * s);
                let c = IRect { x0: c.x0.max(d.x as i32), y0: c.y0.max(d.y as i32), x1: c.x1.min((d.x + d.width) as i32), y1: c.y1.min((d.y + d.height) as i32) };
                top.blit(&pm, q.x0, q.y0, &c, Some((&d, &rad)), *o);
            }
            Item::Push(clip) => {
                let c = self.iclip(*clip);
                let b = self.top().bounds();
                // Transformed layers may exceed the parent surface.
                let grow = 4096;
                let c = IRect { x0: c.x0.max(b.x0 - grow), y0: c.y0.max(b.y0 - grow), x1: c.x1.min(b.x1 + grow), y1: c.y1.min(b.y1 + grow) };
                let (w, h) = ((c.x1 - c.x0).clamp(1, 8192) as u32, (c.y1 - c.y0).clamp(1, 8192) as u32);
                // Without room for one more, the contents are painted without the effect.
                let size = w as usize * h as usize;
                let fits = size <= self.room;
                self.open.push(fits);
                if fits {
                    self.room -= size;
                    self.layers.push(Surface::new(Pixmap::new(w, h).unwrap(), c.x0, c.y0));
                }
            }
            Item::Pop(e) => {
                if !self.open.pop().unwrap() {
                    return;
                }
                let l = self.layers.pop().unwrap();
                self.room += l.pm.width() as usize * l.pm.height() as usize;
                let all = l.bounds();
                match e {
                    Effect::Opacity(o) => self.top().blit(&l.pm, l.ox, l.oy, &all, None, *o),
                    Effect::Round(r, rad) => {
                        let r = self.snap(*r);
                        let rad = rad.map(|v| v * self.s);
                        self.top().blit(&l.pm, l.ox, l.oy, &all, Some((&r, &rad)), 1.0);
                    }
                    Effect::Transform(t) => {
                        let (s, dx, dy) = (self.s, self.dx, self.dy);
                        let dev = Transform::from_translate(dx, dy).pre_scale(s, s);
                        let Some(inv) = dev.invert() else { return };
                        let top = self.top();
                        let m = Transform::from_translate(-top.ox as f32, -top.oy as f32).pre_concat(dev).pre_concat(*t).pre_concat(inv).pre_translate(l.ox as f32, l.oy as f32);
                        let pp = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
                        top.lay(&l.pm, m, &pp);
                    }
                    Effect::Filter(ops, color) => {
                        let (mut l, s) = (l, self.s);
                        crate::filter::apply(&mut l.pm, ops, s, *color);
                        self.top().blit(&l.pm, l.ox, l.oy, &all, None, 1.0);
                    }
                    Effect::Blend(mode) => {
                        let top = self.top();
                        let pp = PixmapPaint { blend_mode: *mode, ..Default::default() };
                        let at = Transform::from_translate((l.ox - top.ox) as f32, (l.oy - top.oy) as f32);
                        top.lay(&l.pm, at, &pp);
                    }
                    Effect::Mask(layers, r) => {
                        let mut l = l;
                        self.layers.push(Surface::new(Pixmap::new(l.pm.width(), l.pm.height()).unwrap(), l.ox, l.oy));
                        self.pictures(layers, *r, *r, [0.0; 4], Clip { x0: r.x, y0: r.y, x1: r.x + r.width, y1: r.y + r.height });
                        let m = self.layers.pop().unwrap();
                        for (p, m) in l.pm.data_mut().chunks_exact_mut(4).zip(m.pm.data().chunks_exact(4)) {
                            if m[3] < 255 {
                                p.iter_mut().for_each(|v| *v = (*v as u32 * m[3] as u32 / 255) as u8);
                            }
                        }
                        self.top().blit(&l.pm, l.ox, l.oy, &all, None, 1.0);
                    }
                }
            }
        }
    }

    fn background(&mut self, s: &Style, r: Rect, pad: Rect, rad: [f32; 4], clip: Clip) {
        let c = self.iclip(clip);
        let d = self.snap(r);
        if !s.bg_clip_text {
            self.top().solid(&d, &rad, &c, s.background);
            self.pictures(&s.bg_layers, r, pad, rad, clip);
        }
    }

    /// Paints the layers of a background or a mask, the first one on top.
    fn pictures(&mut self, layers: &[BgLayer], r: Rect, pad: Rect, rad: [f32; 4], clip: Clip) {
        let d = self.snap(r);
        for l in layers.iter().rev() {
            // Intrinsic size of the layer image
            let img = match &l.image {
                BgImage::Url(u) if u.is_empty() => continue,
                BgImage::Url(u) => match (self.v.images)(u) {
                    Some(i) => Some(i),
                    None => continue,
                },
                BgImage::Gradient(_) => None,
            };
            let nat = img.as_ref().map(|i| (i.w, i.h));
            let (pw, ph) = (pad.width, pad.height);
            let (w, h) = match (&l.size, nat) {
                (BgSize::Cover, Some((w, h))) => {
                    let k = (pw / w).max(ph / h);
                    (w * k, h * k)
                }
                (BgSize::Contain, Some((w, h))) => {
                    let k = (pw / w).min(ph / h);
                    (w * k, h * k)
                }
                (BgSize::Len(a, b), n) => match (a.resolve(pw), b.resolve(ph), n) {
                    (Some(a), Some(b), _) => (a, b),
                    (Some(a), None, Some((w, h))) => (a, a * h / w),
                    (None, Some(b), Some((w, h))) => (b * w / h, b),
                    (Some(a), None, None) => (a, ph),
                    (None, Some(b), None) => (pw, b),
                    (None, None, Some(n)) => n,
                    _ => (pw, ph),
                },
                (_, Some(n)) => n,
                _ => (pw, ph),
            };
            if w < 0.05 || h < 0.05 {
                continue;
            }
            let x = pad.x + l.pos.0.or0(pw - w);
            let y = pad.y + l.pos.1.or0(ph - h);
            let span = |p: f32, sz: f32, lo: f32, hi: f32, rep: bool| -> (i32, i32) {
                if rep { (((lo - p) / sz).floor() as i32, ((hi - p) / sz).ceil() as i32) } else { (0, 1) }
            };
            let vis = clip.and(Clip { x0: r.x, y0: r.y, x1: r.x + r.width, y1: r.y + r.height });
            if vis.empty() {
                continue;
            }
            let (i0, i1) = span(x, w, vis.x0, vis.x1, l.repeat.0);
            let (j0, j1) = span(y, h, vis.y0, vis.y1, l.repeat.1);
            if (i1 - i0) as i64 * (j1 - j0) as i64 > 40_000 {
                continue;
            }
            let ic = self.iclip(vis);
            // Repeated gradients are drawn once per size.
            let mut drawn: HashMap<(u32, u32), Pixmap> = HashMap::new();
            for j in j0..j1 {
                for i in i0..i1 {
                    let tile = Rect { x: x + i as f32 * w, y: y + j as f32 * h, width: w, height: h };
                    let t = self.snap(tile);
                    match (&l.image, &img) {
                        (BgImage::Gradient(g), _) if (i1 - i0) * (j1 - j0) > 3 && t.width < 2000.0 && t.height < 2000.0 && t.width >= 1.0 && t.height >= 1.0 => {
                            let pm = drawn.entry((t.width as u32, t.height as u32)).or_insert_with_key(|(w, h)| {
                                let all = Rect { x: 0.0, y: 0.0, width: *w as f32, height: *h as f32 };
                                let mut one = Surface::new(Pixmap::new(*w, *h).unwrap(), 0, 0);
                                let b = one.bounds();
                                one.fill_rrect(&all, &[0.0; 4], &b, Ink::Ramp(&Ramp::new(g, &all, self.s)));
                                one.pm
                            });
                            self.top().blit(pm, t.x as i32, t.y as i32, &ic, Some((&d, &rad)), 1.0);
                        }
                        (BgImage::Gradient(g), _) => {
                            let ramp = Ramp::new(g, &t, self.s);
                            let single = i1 - i0 == 1 && j1 - j0 == 1 && t == d;
                            let rr = if single { rad } else { [0.0; 4] };
                            self.top().fill_rrect(&t, &rr, &ic, Ink::Ramp(&ramp));
                        }
                        (_, Some(im)) if self.top().pen.is_some() && im.coarse(&t) => self.top().pen.as_mut().unwrap().shared(im, &t, ic.list(), Some((&d, &rad))),
                        (_, Some(im)) => {
                            let Some(pm) = self.v.cache.borrow_mut().get(im, t.width as u32, t.height as u32) else { continue };
                            self.top().blit(&pm, t.x as i32, t.y as i32, &ic, Some((&d, &rad)), 1.0);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn boxed(&mut self, b: &LBox, x: f32, y: f32, clip: Clip) {
        let st = &b.style;
        let down = b.rim.map_or(0.0, |r| r.down);
        let mut r = Rect { x, y: y + down, width: b.w, height: b.h - down };
        let outside = |m: f32| r.x - m > clip.x1 || r.x + r.width + m < clip.x0 || r.y - m > clip.y1 || r.y + r.height + m < clip.y0;
        if clip.empty() || outside(100.0) {
            return;
        }
        let s = self.s;
        let c = self.iclip(clip);
        let mut bw: [f32; 4] = std::array::from_fn(|i| b.border(i));
        let mut rad = radii(st, b.w, r.height).map(|v| v * s);
        if st.display.rows() && !st.border_collapse {
            bw = [0.0; 4];
        }
        for i in (0..4).filter(|&i| b.open(i)) {
            (rad[i], rad[(i + 1) % 4]) = (0.0, 0.0);
        }
        let d = self.snap(r);
        for sh in st.shadows.iter().rev().filter(|s| !s.inset) {
            let col = sh.color.unwrap_or(st.color);
            let q = Rect { x: d.x + (sh.x - sh.spread) * s, y: d.y + (sh.y - sh.spread) * s, width: d.width + sh.spread * 2.0 * s, height: d.height + sh.spread * 2.0 * s };
            if q.width > 0.0 && q.height > 0.0 {
                let rr = rad.map(|v| if v > 0.0 { (v + sh.spread * s).max(0.0) } else { 0.0 });
                self.top().shadow(&q, &rr, sh.blur * s, &c, col, Some((&d, &rad)), false);
            }
        }
        let native = matches!(b.kind, Kind::Checkbox) && !st.appearance_none;
        if !native && (st.background.a > 0 || st.bg_layers.iter().any(|l| !l.is_blank())) {
            // Pieces of a box show their part of a single background.
            let (all, high) = (Rect { y: r.y - b.cut.0, height: r.height + b.cut.0 + b.cut.1, ..r }, |i: usize| if b.cut == (0.0, 0.0) { bw[i] } else { st.border(i) });
            let pad = Rect { x: x + bw[3], y: all.y + high(0), width: (b.w - bw[1] - bw[3]).max(0.0), height: (all.height - high(0) - high(2)).max(0.0) };
            let (own, round) = if b.cut == (0.0, 0.0) { (clip, rad) } else { (clip.and(Clip { x0: x, y0: y, x1: x + b.w, y1: y + b.h }), radii(st, b.w, all.height).map(|v| v * s)) };
            match cells(b, &own, (x, y)) {
                Some(cells) => cells.iter().for_each(|(c, h)| {
                    let high = |r: Rect| Rect { height: r.height.max(*h), ..r };
                    self.background(st, high(all), high(pad), round, *c);
                }),
                None => self.background(st, all, pad, round, own),
            }
        }
        for sh in st.shadows.iter().filter(|s| s.inset) {
            let col = sh.color.unwrap_or(st.color);
            let q = Rect { x: d.x + (sh.x + sh.spread) * s, y: d.y + (sh.y + sh.spread) * s, width: d.width - sh.spread * 2.0 * s, height: d.height - sh.spread * 2.0 * s };
            self.top().shadow(&q, &rad, sh.blur * s, &c, col, Some((&d, &rad)), true);
        }
        if !native && bw.iter().any(|w| *w > 0.0) {
            let w = bw.map(|v| if v > 0.0 { (v * s).round().max(1.0) } else { 0.0 });
            let col = std::array::from_fn(|i| if bw[i] > 0.0 { st.border_color[i].unwrap_or(st.color) } else { Color::TRANSPARENT });
            // Around the title of a frame.
            let far = Clip { x0: f32::NEG_INFINITY, y0: f32::NEG_INFINITY, x1: f32::INFINITY, y1: f32::INFINITY };
            let around = b.rim.map_or(vec![far], |r| {
                let (from, to, end) = (x + r.gap.0, x + r.gap.1, y + r.gap.2);
                vec![Clip { x1: from, ..far }, Clip { x0: from, x1: to, y0: end, ..far }, Clip { x0: to, ..far }]
            });
            for part in around {
                let c = if b.rim.is_some() { self.iclip(clip.and(part)) } else { c };
                self.top().border(&d, &rad, w, col, st.border_style, &c);
            }
        }
        if let Some((w, col)) = st.outline {
            let k = (w * s).max(1.0).round();
            let q = Rect { x: d.x - k, y: d.y - k, width: d.width + k * 2.0, height: d.height + k * 2.0 };
            self.top().border(&q, &rad.map(|v| if v > 0.0 { v + k } else { 0.0 }), [k; 4], [col; 4], [BorderStyle::Solid; 4], &c);
        }

        // Content box
        let e: [f32; 4] = std::array::from_fn(|i| st.border(i) + st.padding[i].or0(b.w).max(0.0));
        r = Rect { x: x + e[3], y: y + e[0], width: (b.w - e[1] - e[3]).max(0.0), height: (b.h - e[0] - e[2]).max(0.0) };
        let Some(n) = b.node else { return };
        match b.kind {
            Kind::Video if self.v.canvases.contains_key(&n) => {
                // The document in a frame, painted by its own page.
                let q = self.snap(r);
                let v = self.v;
                self.top().blit(&v.canvases[&n], q.x as i32, q.y as i32, &c, Some((&q, &rad)), 1.0);
            }
            Kind::Image | Kind::Video => {
                let src = if b.kind == Kind::Image { crate::page::image_src(self.v.dom, n, self.v.viewport.0) } else { self.v.dom.attr(n, "poster").map(str::to_string) };
                let img = src.and_then(|u| (self.v.images)(&u));
                match img {
                    Some(img) => self.replaced(st, &img, r, rad, clip),
                    None if b.kind == Kind::Video && self.v.dom.tag(n) == "video" => {
                        let q = self.snap(r);
                        self.top().solid(&q, &rad, &c, Color::BLACK);
                    }
                    None => {
                        let alt = self.v.dom.attr(n, "alt").unwrap_or("");
                        if !alt.is_empty() && r.width > 20.0 && r.height > 10.0 {
                            let spec = crate::fonts::Spec { size: st.font.size.min(14.0) * s, ..st.font };
                            let q = self.dev(r);
                            let ic = self.iclip(clip.and(Clip { x0: r.x, y0: r.y, x1: r.x + r.width, y1: r.y + r.height }));
                            let fonts = self.v.fonts;
                            self.top().glyphs(fonts, &spec, alt, q.x, q.y + spec.size, 0.0, &ic, st.color);
                        }
                    }
                }
            }
            Kind::Canvas => {
                if let Some(pm) = self.v.canvases.get(&n) {
                    let q = self.snap(r);
                    if q.width.max(q.height) > 8192.0 {
                        // Only the part on the screen is scaled.
                        let Some(v) = self.top().range(&q, &c) else { return };
                        let Some(mut part) = Pixmap::new((v.x1 - v.x0) as u32, (v.y1 - v.y0) as u32) else { return };
                        let t = Transform::from_translate(q.x - v.x0 as f32, q.y - v.y0 as f32).pre_scale(q.width / pm.width() as f32, q.height / pm.height() as f32);
                        part.draw_pixmap(0, 0, pm.as_ref(), &PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() }, t, None);
                        self.top().blit(&part, v.x0, v.y0, &c, Some((&q, &rad)), 1.0);
                    } else if let Some(p) = resample(pm, q.width.max(1.0) as u32, q.height.max(1.0) as u32) {
                        self.top().blit(&p, q.x as i32, q.y as i32, &c, Some((&q, &rad)), 1.0);
                    }
                }
            }
            Kind::Svg => {
                let q = self.dev(r);
                // Only the part on the screen is drawn.
                let all = Rect { x: q.x.floor(), y: q.y.floor(), width: q.width.ceil() + 1.0, height: q.height.ceil() + 1.0 };
                let Some(v) = self.top().range(&all, &c) else { return };
                let (ix, iy) = (v.x0 as f32, v.y0 as f32);
                if let Some(mut pm) = Pixmap::new((v.x1 - v.x0) as u32, (v.y1 - v.y0) as u32) {
                    let t = Transform::from_translate(q.x - ix, q.y - iy).pre_scale(s, s);
                    crate::svg::render(pm.as_mut(), self.v.dom, self.v.styles, n, t, r.width, r.height, self.v.fonts);
                    self.top().blit(&pm, ix as i32, iy as i32, &c, None, 1.0);
                }
            }
            Kind::Checkbox => self.checkbox(n, st, r, clip),
            Kind::Select => {
                let t: Vec<TextFrag> = b.texts.clone();
                let ic = clip.and(Clip { x0: r.x, y0: r.y, x1: r.x + r.width, y1: r.y + r.height + 4.0 });
                for f in &t {
                    self.text(f, x + f.x, y + f.y, ic, None);
                }
                if !st.appearance_none {
                    let (cx, cy) = ((x + b.w - 11.0) * s + self.dx, (y + b.h * 0.5 - 1.0) * s + self.dy);
                    self.top().stroke(&[(cx - 4.0 * s, cy - 1.5 * s), (cx, cy + 2.5 * s), (cx + 4.0 * s, cy - 1.5 * s)], 1.4 * s, st.color, &c);
                }
            }
            Kind::TextField => self.field(b, n, x, y, r, clip),
            _ => {
                if self.v.dom.focused == Some(n) && self.v.dom.tag(n) == "textarea" {
                    let top = self.v.dom.el(n).map_or(0.0, |e| e.scroll_top.min((b.ext.1 - b.h).max(0.0)));
                    self.caret(b, n, x, y - top, clip.and(Clip { x0: x, y0: y, x1: x + b.w, y1: y + b.h }));
                }
            }
        }
    }

    fn replaced(&mut self, st: &Style, img: &Arc<Img>, r: Rect, rad: [f32; 4], clip: Clip) {
        let (w, h) = (img.w.max(0.01), img.h.max(0.01));
        let k = match st.object_fit {
            ObjectFit::Fill => None,
            ObjectFit::Contain => Some((r.width / w).min(r.height / h)),
            ObjectFit::Cover => Some((r.width / w).max(r.height / h)),
            ObjectFit::None => Some(1.0),
            ObjectFit::ScaleDown => Some((r.width / w).min(r.height / h).min(1.0)),
        };
        let (dw, dh) = k.map(|k| (w * k, h * k)).unwrap_or((r.width, r.height));
        let dest = self.snap(Rect { x: r.x + (r.width - dw) * 0.5, y: r.y + (r.height - dh) * 0.5, width: dw, height: dh });
        let bx = self.snap(r);
        let ic = self.iclip(clip.and(Clip { x0: r.x, y0: r.y, x1: r.x + r.width, y1: r.y + r.height }));
        if let Some(p) = self.top().pen.as_mut().filter(|_| img.coarse(&dest)) {
            return p.shared(img, &dest, ic.list(), Some((&bx, &rad)));
        }
        let Some(pm) = self.v.cache.borrow_mut().get(img, dest.width as u32, dest.height as u32) else { return };
        self.top().blit(&pm, dest.x as i32, dest.y as i32, &ic, Some((&bx, &rad)), 1.0);
    }

    fn checkbox(&mut self, n: NodeId, st: &Style, r: Rect, clip: Clip) {
        if st.appearance_none {
            return;
        }
        let c = self.iclip(clip);
        // The mark is always a square.
        let d = r.width.min(r.height);
        let r = Rect { x: r.x + (r.width - d) * 0.5, y: r.y + (r.height - d) * 0.5, width: d, height: d };
        let on = self.v.dom.is_checked(n);
        let radio = self.v.dom.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"));
        let d = self.snap(r);
        let s = self.s;
        let rad = [if radio { d.width * 0.5 } else { 2.0 * s }; 4];
        // The colours of Edge for its own fields.
        let (accent, field, edge, tick) = if st.dark { (Color::rgb(153, 200, 255), Color::rgb(59, 59, 59), Color::rgb(133, 133, 133), Color::rgb(59, 59, 59)) } else { (Color::rgb(0, 117, 255), Color::WHITE, Color::rgb(118, 118, 118), Color::WHITE) };
        let top = self.top();
        top.solid(&d, &rad, &c, if on && !radio { accent } else { field });
        if !on || radio {
            let k = s.round().max(1.0);
            let col = if on { accent } else { edge };
            top.border(&d, &rad, [k; 4], [col; 4], [BorderStyle::Solid; 4], &c);
        }
        if on && radio {
            let i = d.width * 0.25;
            let q = Rect { x: d.x + i, y: d.y + i, width: d.width - 2.0 * i, height: d.height - 2.0 * i };
            top.solid(&q, &[q.width * 0.5; 4], &c, accent);
        } else if on {
            let (x, y, w) = (d.x, d.y, d.width);
            top.stroke(&[(x + w * 0.22, y + w * 0.52), (x + w * 0.42, y + w * 0.72), (x + w * 0.78, y + w * 0.3)], 1.8 * s, tick, &c);
        }
    }

    fn field(&mut self, b: &LBox, n: NodeId, x: f32, y: f32, r: Rect, clip: Clip) {
        let s = self.s;
        let _st = &b.style;
        let ty = self.v.dom.attr(n, "type").unwrap_or("text").to_ascii_lowercase();
        let c = self.iclip(clip);
        if ty == "range" {
            let num = |a: &str, d: f32| self.v.dom.attr(n, a).and_then(|v| crate::css::num(&v)).unwrap_or(d);
            let (lo, hi) = (num("min", 0.0), num("max", 100.0));
            let v = crate::css::num(&self.v.dom.value_of(n)).unwrap_or((lo + hi) * 0.5);
            let t = ((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
            let bar = self.dev(Rect { x: r.x, y: r.y + r.height * 0.5 - 2.0, width: r.width, height: 4.0 });
            let top = self.top();
            top.solid(&bar, &[2.0 * s; 4], &c, Color::rgb(200, 200, 200));
            top.solid(&Rect { width: bar.width * t, ..bar }, &[2.0 * s; 4], &c, Color::rgb(0, 117, 255));
            let k = 7.0 * s;
            top.solid(&Rect { x: bar.x + (bar.width - 2.0 * k) * t, y: bar.y + 2.0 * s - k, width: 2.0 * k, height: 2.0 * k }, &[k; 4], &c, Color::rgb(0, 117, 255));
            return;
        }
        let ic = clip.and(Clip { x0: r.x - 1.0, y0: y, x1: r.x + r.width + 1.0, y1: y + b.h });
        let focused = self.v.dom.focused == Some(n);
        let editing = focused && self.v.dom.is_text_input(n);
        let shift = if editing {
            let at = crate::text::caret_xy(self.v.fonts, b, &crate::text::shown(self.v.dom, n), self.v.field.1).0;
            (at + x - r.x - r.width + 2.0).max(0.0)
        } else {
            0.0
        };
        for f in &b.texts {
            self.text(f, x + f.x - shift, y + f.y, ic, None);
        }
        if editing {
            self.caret(b, n, x - shift, y, ic);
        }
    }

    /// Caret and selection of the focused field; `x`, `y` is where its content starts.
    fn caret(&mut self, b: &LBox, n: NodeId, x: f32, y: f32, clip: Clip) {
        let (c, st, text) = (self.iclip(clip), &b.style, crate::text::shown(self.v.dom, n));
        let (o, at) = self.v.field;
        for m in crate::text::field_marks(self.v.fonts, b, &text, o.min(at), o.max(at)) {
            let q = self.dev(Rect { x: x + m.x, y: y + m.y, ..m });
            self.top().solid(&q, &[0.0; 4], &c, Color::rgba(38, 128, 235, 90));
        }
        if self.v.caret.is_some() {
            let (cx, base) = crate::text::caret_xy(self.v.fonts, b, &text, at);
            let q = self.dev(Rect { x: x + cx, y: y + base - st.font.size * 0.9, width: 1.0, height: st.font.size * 1.15 });
            let w = self.s.max(1.0).round();
            self.top().solid(&Rect { x: q.x.round(), width: w, ..q }, &[0.0; 4], &c, st.color);
        }
    }

    fn text(&mut self, t: &TextFrag, x: f32, y: f32, clip: Clip, fill: Option<Color>) {
        let s = self.s;
        let st = &t.style;
        let c = self.iclip(clip);
        let col = match fill {
            Some(f) if st.color.a < 40 || st.bg_clip_text => f,
            _ => st.color,
        };
        let spec = crate::fonts::Spec { size: st.font.size * s, ..st.font };
        let (px, py) = (x * s + self.dx, y * s + self.dy);
        let fonts = self.v.fonts;
        self.top().glyphs(fonts, &spec, &t.text, px, py, st.letter_spacing * s, &c, col);
        if st.deco != 0 {
            let dc = st.deco_color.unwrap_or(col);
            let th = (spec.size / 16.0).round().max(1.0);
            for (bit, off) in [(1u8, spec.size * 0.12), (2, -spec.size * 0.28), (4, -spec.size * 0.9)] {
                if st.deco & bit != 0 {
                    let r = Rect { x: px, y: (py + off).round(), width: t.w * s, height: th };
                    self.top().solid(&r, &[0.0; 4], &c, dc);
                }
            }
        }
    }
}

// ───────────────────────── browser chrome helpers ─────────────────────────

fn with_surface(pm: &mut Pixmap, f: impl FnOnce(&mut Surface, IRect)) {
    let taken = std::mem::replace(pm, Pixmap::new(1, 1).unwrap());
    let mut s = Surface::new(taken, 0, 0);
    let b = s.bounds();
    f(&mut s, b);
    *pm = s.pm;
}

pub fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    fill_rounded_rect(pixmap, x, y, w, h, 0.0, color);
}

pub fn fill_rounded_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    with_surface(pixmap, |s, b| s.solid(&Rect { x: x.round(), y: y.round(), width: w.round(), height: h.round() }, &[r.min(w * 0.5).min(h * 0.5).max(0.0); 4], &b, color));
}

pub fn stroke_rounded_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, color: Color) {
    let k = width.round().max(1.0);
    with_surface(pixmap, |s, b| s.border(&Rect { x: x.round(), y: y.round(), width: w.round(), height: h.round() }, &[r; 4], [k; 4], [color; 4], [BorderStyle::Solid; 4], &b));
}

/// Text whose left edge may lie outside the clip (x0, y0, x1, y1).
#[allow(clippy::too_many_arguments)]
pub fn draw_text_in(pixmap: &mut Pixmap, fonts: &FontSet, text: &str, x: f32, y: f32, size: f32, bold: bool, mono: bool, color: Color, clip: (f32, f32, f32, f32)) {
    let c = IRect { x0: clip.0 as i32, y0: clip.1 as i32, x1: clip.2 as i32, y1: clip.3 as i32 };
    with_surface(pixmap, |s, _| {
        s.glyphs(fonts, &ui_spec(size, bold, mono), text, x, y + size * 0.85, 0.0, &c, color);
    });
}

/// Copies a page frame below the browser chrome.
pub fn blit_rows(dst: &mut Pixmap, src: &Pixmap, y: u32, rows: u32) {
    let (dw, sw) = (dst.width() as usize * 4, src.width() as usize * 4);
    let n = rows.min(src.height()).min(dst.height().saturating_sub(y)) as usize;
    let w = dw.min(sw);
    for (d, s) in dst.data_mut().chunks_exact_mut(dw).skip(y as usize).zip(src.data().chunks_exact(sw)).take(n) {
        d[..w].copy_from_slice(&s[..w]);
    }
}
pub fn blit_icon(dst: &mut Pixmap, src: &Pixmap, x: f32, y: f32, size: f32) {
    let k = size / src.width() as f32;
    let p = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
    dst.draw_pixmap(0, 0, src.as_ref(), &p, Transform::from_row(k, 0.0, 0.0, k, x, y), None);
}

/// Rounded-rectangle outline used by the SVG renderer.
pub fn round_rect_path(x: f32, y: f32, w: f32, h: f32, r: [f32; 4]) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    const K: f32 = 0.5523;
    let mut p = PathBuilder::new();
    p.move_to(x + r[0], y);
    p.line_to(x + w - r[1], y);
    p.cubic_to(x + w - r[1] * (1.0 - K), y, x + w, y + r[1] * (1.0 - K), x + w, y + r[1]);
    p.line_to(x + w, y + h - r[2]);
    p.cubic_to(x + w, y + h - r[2] * (1.0 - K), x + w - r[2] * (1.0 - K), y + h, x + w - r[2], y + h);
    p.line_to(x + r[3], y + h);
    p.cubic_to(x + r[3] * (1.0 - K), y + h, x, y + h - r[3] * (1.0 - K), x, y + h - r[3]);
    p.line_to(x, y + r[0]);
    p.cubic_to(x, y + r[0] * (1.0 - K), x + r[0] * (1.0 - K), y, x + r[0], y);
    p.close();
    p.finish()
}

pub fn blit_to_softbuffer(pixmap: &Pixmap, dst: &mut [u32]) {
    for (out, p) in dst.iter_mut().zip(pixmap.data().chunks_exact(4)) {
        *out = (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32;
    }
}

/// Builds a pixmap from straight-alpha RGBA bytes.
pub fn pixmap_from_rgba(w: u32, h: u32, mut rgba: Vec<u8>) -> Option<Pixmap> {
    for p in rgba.chunks_exact_mut(4).filter(|p| p[3] < 255) {
        let a = p[3] as u32;
        p[..3].iter_mut().for_each(|v| *v = ((*v as u32 * a + 127) / 255) as u8);
    }
    Pixmap::from_vec(rgba, tiny_skia::IntSize::from_wh(w, h)?)
}


fn stroke_icon_path(pixmap: &mut Pixmap, path: &tiny_skia::Path, width: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(SkColor::from_rgba8(color.r, color.g, color.b, color.a));
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

/// Crisp vector toolbar & window control icons (no missing Unicode glyphs!).
pub fn draw_icon_back(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.5 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx + r, cy);
    pb.line_to(cx - r, cy);
    pb.move_to(cx - 0.5 * s, cy - r * 0.85);
    pb.line_to(cx - r, cy);
    pb.line_to(cx - 0.5 * s, cy + r * 0.85);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.7 * s, color);
    }
}

pub fn draw_icon_forward(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.5 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy);
    pb.line_to(cx + r, cy);
    pb.move_to(cx + 0.5 * s, cy - r * 0.85);
    pb.line_to(cx + r, cy);
    pb.line_to(cx + 0.5 * s, cy + r * 0.85);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.7 * s, color);
    }
}

pub fn draw_icon_reload(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.4 * s;
    let mut pb = PathBuilder::new();
    // 280-degree arc approximated cleanly with 16 segments
    let steps = 16;
    let start_a: f32 = -0.35;
    let end_a: f32 = 4.65;
    for i in 0..=steps {
        let a = start_a + (end_a - start_a) * (i as f32 / steps as f32);
        let px = cx + r * a.cos();
        let py = cy + r * a.sin();
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    // Arrowhead near top-right
    let ax = cx + r * start_a.cos();
    let ay = cy + r * start_a.sin();
    pb.move_to(ax - 3.6 * s, ay - 0.8 * s);
    pb.line_to(ax, ay);
    pb.line_to(ax + 0.6 * s, ay - 3.6 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.65 * s, color);
    }
}

pub fn draw_icon_home(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    // Roof
    pb.move_to(cx - 6.2 * s, cy - 0.2 * s);
    pb.line_to(cx, cy - 5.8 * s);
    pb.line_to(cx + 6.2 * s, cy - 0.2 * s);
    // Walls & floor
    pb.move_to(cx - 4.4 * s, cy - 1.5 * s);
    pb.line_to(cx - 4.4 * s, cy + 5.2 * s);
    pb.line_to(cx + 4.4 * s, cy + 5.2 * s);
    pb.line_to(cx + 4.4 * s, cy - 1.5 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.6 * s, color);
    }
}

pub fn draw_icon_plus(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 4.8 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy);
    pb.line_to(cx + r, cy);
    pb.move_to(cx, cy - r);
    pb.line_to(cx, cy + r);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.6 * s, color);
    }
}

/// An arrow into a tray.
pub fn draw_icon_download(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - 6.0 * s);
    pb.line_to(cx, cy + 2.0 * s);
    pb.move_to(cx - 3.6 * s, cy - 1.4 * s);
    pb.line_to(cx, cy + 2.2 * s);
    pb.line_to(cx + 3.6 * s, cy - 1.4 * s);
    pb.move_to(cx - 5.4 * s, cy + 2.6 * s);
    pb.line_to(cx - 5.4 * s, cy + 5.4 * s);
    pb.line_to(cx + 5.4 * s, cy + 5.4 * s);
    pb.line_to(cx + 5.4 * s, cy + 2.6 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.6 * s, color);
    }
}
/// A closed padlock.
pub fn draw_icon_lock(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    fill_rounded_rect(pixmap, cx - 4.5 * s, cy - 1.0 * s, 9.0 * s, 7.0 * s, 1.5 * s, color);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 2.8 * s, cy - 0.5 * s);
    pb.line_to(cx - 2.8 * s, cy - 2.8 * s);
    pb.cubic_to(cx - 2.8 * s, cy - 6.6 * s, cx + 2.8 * s, cy - 6.6 * s, cx + 2.8 * s, cy - 2.8 * s);
    pb.line_to(cx + 2.8 * s, cy - 0.5 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.5 * s, color);
    }
}
/// An i in a circle.
pub fn draw_icon_info(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    stroke_rounded_rect(pixmap, cx - 6.0 * s, cy - 6.0 * s, 12.0 * s, 12.0 * s, 6.0 * s, 1.3 * s, color);
    fill_rect(pixmap, cx - 0.8 * s, cy - 1.0 * s, 1.6 * s, 4.4 * s, color);
    fill_rect(pixmap, cx - 0.8 * s, cy - 3.6 * s, 1.6 * s, 1.6 * s, color);
}
pub fn draw_icon_close(pixmap: &mut Pixmap, cx: f32, cy: f32, r_logical: f32, s: f32, color: Color) {
    let r = r_logical * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy - r);
    pb.line_to(cx + r, cy + r);
    pb.move_to(cx + r, cy - r);
    pb.line_to(cx - r, cy + r);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.5 * s, color);
    }
}

pub fn draw_icon_minimize(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.0 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy + 0.5 * s);
    pb.line_to(cx + r, cy + 0.5 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.5 * s, color);
    }
}

pub fn draw_icon_maximize(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 4.5 * s;
    stroke_rounded_rect(pixmap, cx - r, cy - r, r * 2.0, r * 2.0, 1.0 * s, 1.4 * s, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(html: &str, css: &str) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
        let dom = crate::html::parse_html(html);
        let set = crate::style::StyleSet::new(&[(0, Arc::new(crate::css::parse_stylesheet(css)), String::new())], crate::css::MediaEnv { width: 200.0, height: 100.0, scale: 1.0, dark: false, quirks: false, print: false });
        let styles = crate::style::compute_styles(&dom, &set);
        let fonts = FontSet::load_system();
        let tree = crate::layout::build_layout(&dom, &styles, 200.0, 100.0, &fonts, &|_| None);
        let v = View { dom: &dom, styles: &styles, tree: &tree, fonts: &fonts, images: &|_| None, cache: &Default::default(), canvases: &HashMap::new(), clear: false, locked: false, caret: None, field: (0, 0), scroll: (0.0, 0.0), viewport: (200.0, 100.0) };
        let mut pm = Pixmap::new(200, 100).unwrap();
        paint_page(&mut pm, &v, 1.0, 0.0, 0.0);
        move |x, y| pm.pixel(x, y).map(|p| [p.red(), p.green(), p.blue()]).unwrap()
    }

    #[test]
    fn positioned_boxes_keep_the_order_of_the_document() {
        let css = "body{margin:0}.f{position:relative;width:100px;height:50px}.f::before{content:'';position:absolute;inset:0;background:red}.f>*{position:relative;width:40px;height:40px;background:#0f0}";
        for d in ["flex", "grid", "block"] {
            let at = painted(&format!("<div class=f style='display:{d}'><p style='margin:0'></p></div>"), css);
            assert_eq!((at(10, 10), at(80, 10)), ([0, 255, 0], [255, 0, 0]), "{d}");
        }
        // `order` counts as the place in the document; a box that hangs elsewhere stays in its context.
        let at = painted("<div class=f style='display:flex'><p style='order:2;margin:0 -40px 0 0;background:#00f'></p><p style='margin:0 -40px 0 0'></p></div>", css);
        assert_eq!(at(10, 10), [0, 0, 255]);
        let at = painted("<div class=f style='opacity:.999'><div style='position:static;z-index:auto'><b style='position:absolute;left:0;top:0;width:9px;height:9px;background:#00f'></b></div><p style='margin:-40px 0 0'></p></div>", css);
        assert_eq!(at(4, 4)[2], 0);
    }

    #[test]
    fn rows_paint_behind_their_cells() {
        let css = "body{margin:0;background:#fff}table{border-spacing:10px}td{width:30px;height:20px;padding:0}";
        let (red, green, white) = ([255, 0, 0], [0, 255, 0], [255; 3]);
        let page = |css: &str| painted("<table><tbody><tr id=a><td><td><tr id=b><td></table>", css);
        for (who, both) in [("tbody", true), ("#a", false)] {
            let at = page(&format!("{css}{who}{{background:red}}"));
            // Cells, the gaps between them and the place of a missing cell.
            assert_eq!([at(20, 20), at(60, 20), at(45, 20), at(20, 35), at(20, 50), at(60, 50)], [red, red, white, white, if both { red } else { white }, white], "{who}");
        }
        // One picture for the whole row.
        let at = page(&format!("{css}#a{{background:linear-gradient(to right,red 50%,#0f0 50%)}}"));
        assert_eq!([at(15, 20), at(38, 20), at(45, 20), at(52, 20)], [red, red, white, green]);
        // Without gaps nothing changes; a cell that reaches down takes the colour of its row with it.
        let at = page("body{margin:0;background:#fff}table{border-spacing:0}td{width:30px;height:20px;padding:0}#a{background:red}");
        assert_eq!([at(1, 1), at(30, 10), at(59, 19), at(10, 30)], [red, red, red, white]);
        let at = painted("<table><tr id=a><td rowspan=2><td><tr id=b><td></table>", "body{margin:0}table{border-spacing:0}td{width:30px;height:20px;padding:0}#a{background:red}#b{background:#0f0}");
        assert_eq!([at(10, 10), at(10, 30), at(40, 10), at(40, 30)], [red, red, red, green]);
    }

    #[test]
    fn gradients_mask() {
        let css = "body{margin:0;background:#fff}div{width:100px;height:100px;background:#000}";
        let at = painted("<div style='mask-image:linear-gradient(to right,#000 50%,transparent 50%)'></div>", css);
        assert_eq!((at(20, 50), at(80, 50)), ([0; 3], [255; 3]));
        let at = painted("<div style='-webkit-mask:radial-gradient(20% 40% at 50% 50%,#000 90%,transparent)'></div>", css);
        assert_eq!((at(50, 50), at(50, 80), at(80, 50)), ([0; 3], [0; 3], [255; 3]));
        let at = painted("<div style='mask:linear-gradient(#000,#000) 0 0/50% 50% no-repeat'></div>", css);
        assert_eq!((at(20, 20), at(20, 80), at(80, 20)), ([0; 3], [255; 3], [255; 3]));
    }
}
