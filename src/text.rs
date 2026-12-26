//! Where text ended up on screen: carets in fields, mouse selection and find-in-page.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use tiny_skia::{Pixmap, Transform};

use crate::css::Color;
use crate::dom::{Dom, NodeId, NodeKind};
use crate::fonts::FontSet;
use crate::layout::{End, Kind, LBox, LayoutTree, Rect, TextFrag};
use crate::page::{Doc, mapped};
use crate::paint::{Hold, fill_rect};
use crate::style::{Cursor, Position, Style, TextAlign, TextTransform};

/// Offset of the `i`th character boundary from the start of a fragment.
fn offset(fonts: &FontSet, f: &TextFrag, i: usize) -> f32 {
    if i > 0 && &*f.text == "\t" {
        return f.w;
    }
    let (spec, face) = (&f.style.font, fonts.face(&f.style.font));
    f.text.chars().take(i).map(|c| fonts.advance(spec, &face, c) + f.style.letter_spacing).sum()
}
/// Character boundary closest to `x` from the start of a fragment.
fn nearest(fonts: &FontSet, f: &TextFrag, x: f32) -> usize {
    let (spec, face) = (&f.style.font, fonts.face(&f.style.font));
    let mut at = 0.0;
    for (i, c) in f.text.chars().enumerate() {
        let w = fonts.advance(spec, &face, c) + f.style.letter_spacing;
        if x < at + w * 0.5 {
            return i;
        }
        at += w;
    }
    f.text.chars().count()
}

// ───────────────────────── fields ─────────────────────────

/// Text a field shows for its value.
pub fn shown(dom: &Dom, n: NodeId) -> String {
    let v = dom.value_of(n);
    if dom.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("password")) { "•".repeat(v.chars().count()) } else { v }
}

/// Fragments of a field with the index of their first character in its text.
fn lines<'b>(b: &'b LBox, text: &[char]) -> Vec<(usize, usize, &'b TextFrag)> {
    let mut at = 0;
    let mut out = vec![];
    if text.is_empty() {
        return out;
    }
    for f in &b.texts {
        let t: Vec<char> = f.text.chars().collect();
        let Some(i) = (at..=text.len().saturating_sub(t.len())).find(|&i| text[i..].starts_with(&t)) else { continue };
        out.push((i, t.len(), f));
        at = i + t.len();
    }
    out
}
fn line_height(fonts: &FontSet, b: &LBox) -> f32 {
    let f = fonts.face(&b.style.font);
    b.style.line_px().unwrap_or_else(|| f.line(b.style.font.size))
}

/// Caret position inside the box of a field: x and baseline.
pub fn caret_xy(fonts: &FontSet, b: &LBox, text: &str, caret: usize) -> (f32, f32) {
    let s = &b.style;
    let mut left = s.border(3) + s.padding[3].or0(0.0);
    let side = match s.text_align {
        TextAlign::Center => 0.5,
        TextAlign::Right | TextAlign::End => 1.0,
        _ => 0.0,
    };
    left += (b.w - left - s.border(1) - s.padding[1].or0(0.0) - 1.0).max(0.0) * side;
    let v: Vec<char> = text.chars().collect();
    let caret = caret.min(v.len());
    let l = lines(b, &v);
    let first = || b.baseline.unwrap_or(s.border(0) + s.padding[0].or0(0.0) + (line_height(fonts, b) - s.font.size) * 0.5 + s.font.size * 0.9);
    let (end, x, y) = match l.iter().rev().find(|l| l.0 <= caret) {
        Some((at, n, f)) if caret <= at + n => return (f.x + offset(fonts, f, caret - at), f.y),
        Some((at, n, f)) => (at + n, f.x + f.w, f.y),
        None => (0, left, first()),
    };
    let breaks = v[end..caret].iter().filter(|c| **c == '\n').count();
    (if breaks > 0 { left } else { x }, y + breaks as f32 * line_height(fonts, b))
}

/// Character index for a point inside the box of a field.
pub fn caret_from(fonts: &FontSet, b: &LBox, text: &str, x: f32, y: f32) -> usize {
    let v: Vec<char> = text.chars().collect();
    let h = line_height(fonts, b);
    let l = lines(b, &v);
    let Some(best) = l.iter().min_by(|p, q| ((p.2.y - h * 0.3 - y).abs(), p.2.x).partial_cmp(&((q.2.y - h * 0.3 - y).abs(), q.2.x)).unwrap()) else { return v.len() };
    let row: Vec<_> = l.iter().filter(|p| (p.2.y - best.2.y).abs() < 1.0).collect();
    // Empty lines have no fragments of their own.
    let below = ((y - (best.2.y - h * 0.3)) / h).round();
    if below != 0.0 && l.len() < v.iter().filter(|c| **c == '\n').count() + 1 {
        let mut at = best.0 + best.1;
        for _ in 0..below.max(0.0) as usize {
            match v[at..].iter().position(|c| *c == '\n') {
                Some(i) => at += i + 1,
                None => return v.len(),
            }
        }
        return at;
    }
    let f = row.iter().rev().find(|p| x >= p.2.x).unwrap_or(&row[0]);
    f.0 + nearest(fonts, f.2, x - f.2.x)
}

/// Highlight rectangles of a field's selection, relative to its box.
pub fn field_marks(fonts: &FontSet, b: &LBox, text: &str, from: usize, to: usize) -> Vec<Rect> {
    let v: Vec<char> = text.chars().collect();
    lines(b, &v)
        .into_iter()
        .filter_map(|(at, n, f)| {
            let (s, e) = (from.max(at), to.min(at + n));
            let (a, c) = (offset(fonts, f, s.saturating_sub(at)), offset(fonts, f, e.saturating_sub(at)));
            (s < e).then(|| Rect { x: f.x + a, y: f.y - f.style.font.size, width: c - a, height: f.style.font.size * 1.3 })
        })
        .collect()
}

// ───────────────────────── page text ─────────────────────────

/// A fragment in document coordinates.
pub struct Run {
    /// Left and upper edge, which change while the page scrolls if the text sticks.
    at: Cell<(f32, f32)>,
    h: f32,
    frag: TextFrag,
    fixed: bool,
    /// Whether it may stick to an edge of the window.
    sticks: bool,
    clip: Cell<(f32, f32, f32, f32)>,
    /// Turns its place into that in the document. Only for the places of nodes.
    m: Option<Box<Transform>>,
}
impl Run {
    fn x(&self) -> f32 {
        self.at.get().0
    }
    fn y(&self) -> f32 {
        self.at.get().1
    }
}
/// Fragment and character index.
pub type Pos = (usize, usize);

pub struct Selection {
    runs: Rc<Vec<Run>>,
    from: Pos,
    to: Pos,
}
pub struct Find {
    query: String,
    runs: Rc<Vec<Run>>,
    hits: Vec<(Pos, Pos)>,
    at: usize,
}

/// All text of a layout, for one position of everything that scrolls.
struct Runs {
    tree: Rc<LayoutTree>,
    version: u64,
    scroll: (f32, f32),
    /// What sticks to the window, each with the number of its first run.
    sticky: Vec<(usize, Place)>,
    all: Rc<Vec<Run>>,
}
/// Where the contents of the box `b` are; this is about its child `i`.
#[derive(Clone)]
struct Place {
    b: Rc<LBox>,
    i: usize,
    x: f32,
    y: f32,
    hold: Hold,
    fixed: bool,
    clip: (f32, f32, f32, f32),
    m: Transform,
}

/// The characters of a node in one of its runs.
struct Piece {
    run: usize,
    /// From where to where each of them comes from.
    at: Vec<(u32, u32)>,
    /// Their edges, counted from the start of the run.
    xs: Vec<f32>,
}

#[derive(Default)]
pub struct TextState {
    cache: Option<Runs>,
    /// The same with hidden text, and where the runs of each node are.
    places: Option<(Runs, HashMap<NodeId, Vec<usize>>)>,
    /// The characters of nodes that a script asked about, for one layout.
    pieces: Option<(Rc<LayoutTree>, HashMap<NodeId, Vec<Piece>>)>,
    pub sel: Option<Selection>,
    find: Option<Find>,
    /// Where a drag that may become a selection began.
    pub start: Option<Pos>,
}

struct Texts<'a> {
    dom: &'a Dom,
    fonts: &'a FontSet,
    /// Whether text that cannot be seen counts.
    hidden: bool,
    runs: Vec<Run>,
    sticky: Vec<(usize, Place)>,
}
impl Texts<'_> {
    /// Adds the text of the child that `p` is about. `inside` of something that sticks to the
    /// window nothing else is noted.
    fn child(&mut self, p: &Place, inside: bool) {
        let c = &p.b.children[p.i];
        let sticks = c.b.style.position == Position::Sticky && p.hold.page;
        if sticks && !inside {
            self.sticky.push((self.runs.len(), p.clone()));
        }
        let (x, y) = p.hold.stuck(&p.b, (p.x, p.y), c);
        let mut q = Place { b: c.b.clone(), i: 0, x, y, ..*p };
        // Others are only fixed to something that is transformed.
        if c.b.style.position == Position::Fixed && p.b.node.is_none() {
            (q.fixed, q.hold) = (true, q.hold.fixed());
        }
        self.add(q, inside || sticks);
    }

    fn add(&mut self, mut p: Place, inside: bool) {
        let b = p.b.clone();
        let s = &b.style;
        if (s.opacity <= 0.002 || s.clipped_out) && !self.hidden {
            return;
        }
        if s.moved() && b.kind != Kind::Inline {
            let t = crate::paint::transform_matrix(s, b.w, b.h);
            if self.hidden {
                p.m = p.m.pre_translate(p.x, p.y).pre_concat(t).pre_translate(-p.x, -p.y);
            } else {
                (p.x, p.y, p.hold) = (p.x + t.tx, p.y + t.ty, p.hold.moved(t.tx, t.ty));
            }
        }
        p.hold = p.hold.inside(&b, p.x, p.y);
        if s.clips() {
            let (cut, all) = (s.cuts(), p.clip);
            if cut.0 {
                (p.clip.0, p.clip.2) = (all.0.max(p.x), all.2.min(p.x + b.w));
            }
            if cut.1 {
                (p.clip.1, p.clip.3) = (all.1.max(p.y), all.3.min(p.y + b.h));
            }
            if let Some(e) = b.node.filter(|_| s.scroller()).and_then(|n| self.dom.el(n)) {
                p.x -= e.scroll_left;
                p.y -= e.scroll_top;
            }
        }
        // Text of form controls belongs to the control.
        let control = b.node.is_some_and(|n| matches!(self.dom.tag(n), "input" | "textarea" | "select"));
        // Text and boxes in reading order.
        for i in 0..=b.texts.len() {
            while b.children.get(p.i).is_some_and(|c| c.at <= i || i == b.texts.len()) {
                self.child(&p, inside);
                p.i += 1;
            }
            if let Some(t) = b.texts.get(i).filter(|t| !control && (t.style.visible || self.hidden)) {
                let f = self.fonts.face(&t.style.font);
                let [up, down, _] = f.metrics(t.style.font.size);
                self.runs.push(Run { at: Cell::new((p.x + t.x, p.y + t.y - up)), h: up + down, frag: t.clone(), fixed: p.fixed, sticks: inside, clip: Cell::new(p.clip), m: (!p.m.is_identity()).then(|| Box::new(p.m)) });
            }
        }
    }
}

/// The characters of a text node with their places in UTF-16 units, to find those on the screen again.
struct Source {
    text: Vec<(char, usize)>,
    i: usize,
    /// How many more characters came out of the last one.
    rest: usize,
}
impl Source {
    fn at(&self, i: usize) -> usize {
        self.text.get(i).map_or_else(|| self.text.last().map_or(0, |t| t.1 + t.0.len_utf16()), |t| t.1)
    }
    /// From where to where the next character `c` that is shown comes from.
    fn find(&mut self, c: char, s: &Style) -> (usize, usize) {
        let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
        if self.rest > 0 {
            self.rest -= 1;
            return (self.at(self.i - 1), self.at(self.i));
        }
        let skip = |me: &mut Self, f: &dyn Fn(char) -> bool| while me.text.get(me.i).is_some_and(|t| f(t.0)) { me.i += 1 };
        if s.white_space.keeps_newlines() {
            skip(self, &|d| matches!(d, '\n' | '\r'));
        }
        if !space(c) {
            // Spaces that are not shown, and places for hyphens.
            skip(self, &|d| space(d) || d == '\u{ad}' && !matches!(c, '-' | '\u{2010}' | '\u{ad}'));
        }
        let from = self.i;
        if space(c) && s.white_space.collapses() {
            // The first of several is the one that is shown.
            skip(self, &space);
            return (self.at(from), self.at(from + 1));
        } else if let Some((d, _)) = self.text.get(from) {
            let n = match s.text_transform {
                TextTransform::Upper => d.to_uppercase().count(),
                TextTransform::Lower if !s.two_i => d.to_lowercase().count(),
                _ => 1,
            };
            (self.i, self.rest) = (from + 1, n - 1);
        }
        (self.at(from), self.at(self.i))
    }
}

/// The characters of a text in its runs `list`.
fn pieces(fonts: &FontSet, runs: &[Run], list: &[usize], text: &str) -> Vec<Piece> {
    let mut source = Source { text: text.chars().scan(0, |at, c| Some((c, std::mem::replace(at, *at + c.len_utf16())))).collect(), i: 0, rest: 0 };
    let mut out: Vec<Piece> = vec![];
    for &run in list {
        let (r, f) = (&runs[run], &runs[run].frag);
        let at: Vec<(u32, u32)> = f.text.chars().map(|c| source.find(c, &f.style)).map(|p| (p.0 as u32, p.1 as u32)).collect();
        let Some(first) = at.first() else { continue };
        let (spec, face) = (&f.style.font, fonts.face(&f.style.font));
        let mut xs = vec![0.0];
        for c in f.text.chars() {
            xs.push(xs[xs.len() - 1] + fonts.advance(spec, &face, c) + f.style.letter_spacing);
        }
        if at.len() == 1 {
            // A tab, or a space of a justified line.
            xs[1] = f.w;
        }
        // Between two words of a line are spaces that have no run of their own.
        if let Some(p) = out.last_mut() {
            let (q, end) = (&runs[p.run], p.at[p.at.len() - 1].1);
            if end < first.0 && (q.y() - r.y()).abs() < 0.01 && r.x() >= q.x() + q.frag.w - 0.5 {
                p.at.push((end, end + 1));
                p.xs.push(r.x() - q.x());
            }
        }
        out.push(Piece { run, at, xs });
    }
    out
}

/// What separates two consecutive runs when read as plain text.
fn gap(a: &Run, b: &Run) -> &'static str {
    let spaced = |s: &str, end: bool| if end { s.ends_with(char::is_whitespace) } else { s.starts_with(char::is_whitespace) };
    if (a.y() + a.h * 0.5 - b.y() - b.h * 0.5).abs() > a.h.max(b.h) * 0.5 {
        match a.frag.end {
            End::Word | End::Hyphen => "",
            End::Space if spaced(&a.frag.text, true) => "",
            End::Space => " ",
            End::Text => "\n",
        }
    } else if b.x() - a.x() - a.frag.w > a.h * 0.15 && !spaced(&a.frag.text, true) && !spaced(&b.frag.text, false) {
        " "
    } else {
        ""
    }
}

/// Whether the document has the character number `i` of a run, and not just its layout.
fn genuine(f: &TextFrag, i: usize, c: char) -> bool {
    !(f.end == End::Hyphen && c == '-' && i + 1 == f.text.chars().count() || c == '\u{200b}' && f.node.is_none())
}

/// Case folding that also equates the Turkish dotted and dotless letters.
fn fold(c: char) -> char {
    match c {
        'İ' | 'I' | 'ı' => 'i',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

fn search(runs: &[Run], query: &str) -> Vec<(Pos, Pos)> {
    let q: Vec<char> = query.chars().map(fold).collect();
    if q.is_empty() {
        return vec![];
    }
    let mut text: Vec<(char, Pos)> = vec![];
    for (i, r) in runs.iter().enumerate() {
        if i > 0 {
            let same = r.frag.node.is_some() && r.frag.node == runs[i - 1].frag.node;
            text.extend(gap(&runs[i - 1], r).chars().map(|c| (if same { ' ' } else { c }, (i, 0))));
        }
        // What cannot be seen does not divide a word.
        let seen = |&(k, c): &(usize, char)| !matches!(c, '\u{ad}' | '\u{200b}' | '\u{2060}' | '\u{feff}') && genuine(&r.frag, k, c);
        text.extend(r.frag.text.chars().enumerate().filter(seen).map(|(k, c)| (if matches!(c, '\u{a0}' | '\t') { ' ' } else { fold(c) }, (i, k))));
    }
    let mut out = vec![];
    let mut i = 0;
    while i + q.len() <= text.len() && out.len() < 5000 {
        if (0..q.len()).all(|k| text[i + k].0 == q[k]) {
            let e = text[i + q.len() - 1].1;
            out.push((text[i].1, (e.0, e.1 + 1)));
            i += q.len();
        } else {
            i += 1;
        }
    }
    out
}

impl Doc {
    fn runs(&mut self) -> Rc<Vec<Run>> {
        let tree = self.update_layout();
        if let Some(c) = self.text.cache.as_mut().filter(|c| Rc::ptr_eq(&c.tree, &tree) && c.version == self.scroll_version) {
            if !c.sticky.is_empty() && c.scroll != self.scroll {
                // Only what sticks to the window moved.
                let mut t = Texts { dom: &self.dom, fonts: &self.fonts, hidden: false, runs: vec![], sticky: vec![] };
                for (from, p) in &mut c.sticky {
                    p.hold = p.hold.at(self.scroll.0, self.scroll.1);
                    t.child(p, true);
                    for (new, r) in t.runs.drain(..).zip(&c.all[*from..]) {
                        r.at.set(new.at.get());
                        r.clip.set(new.clip.get());
                    }
                }
                c.scroll = self.scroll;
                #[cfg(debug_assertions)]
                if std::env::var_os("OXIDE_CHECK").is_some() {
                    let (all, tree) = (c.all.clone(), c.tree.clone());
                    let full = self.collect(tree, false).all;
                    let same = |a: &Run, b: &Run| a.at == b.at && a.clip == b.clip && a.fixed == b.fixed && a.sticks == b.sticks && a.frag.text == b.frag.text;
                    assert!(all.len() == full.len() && all.iter().zip(&*full).all(|(a, b)| same(a, b)), "stale texts after scrolling");
                    return all;
                }
            }
            return c.all.clone();
        }
        let new = self.collect(tree, false);
        let all = new.all.clone();
        self.text.cache = Some(new);
        all
    }

    fn collect(&self, tree: Rc<LayoutTree>, hidden: bool) -> Runs {
        let hold = Hold::new(self.scroll.0, self.scroll.1, self.viewport.0, self.viewport.1);
        let mut t = Texts { dom: &self.dom, fonts: &self.fonts, hidden, runs: vec![], sticky: vec![] };
        t.add(Place { b: tree.root.clone(), i: 0, x: 0.0, y: 0.0, hold, fixed: false, clip: (f32::MIN, f32::MIN, f32::MAX, f32::MAX), m: Transform::identity() }, false);
        Runs { version: self.scroll_version, scroll: self.scroll, sticky: t.sticky, all: Rc::new(t.runs), tree }
    }

    /// Where the characters `from..to` (in UTF-16 units) of a text are in the window, line by line.
    /// Without any characters it is the place of a caret.
    pub fn text_rects(&mut self, n: NodeId, from: usize, to: usize) -> Vec<Rect> {
        let tree = self.update_layout();
        let fresh = |c: &Runs| Rc::ptr_eq(&c.tree, &tree) && c.version == self.scroll_version && (c.sticky.is_empty() || c.scroll == self.scroll);
        if !self.text.places.as_ref().is_some_and(|c| fresh(&c.0)) {
            let runs = self.collect(tree, true);
            let mut at: HashMap<NodeId, Vec<usize>> = HashMap::new();
            for (i, r) in runs.all.iter().enumerate() {
                r.frag.node.into_iter().for_each(|n| at.entry(n).or_default().push(i));
            }
            self.text.places = Some((runs, at));
        }
        let (runs, at) = self.text.places.as_ref().unwrap();
        if !self.text.pieces.as_ref().is_some_and(|p| Rc::ptr_eq(&p.0, &runs.tree)) {
            self.text.pieces = Some((runs.tree.clone(), HashMap::new()));
        }
        let NodeKind::Text(text) = &self.dom.node(n).kind else { return vec![] };
        let new = || pieces(&self.fonts, &runs.all, at.get(&n).map_or(&[], |v| v), text);
        let all = &*self.text.pieces.as_mut().unwrap().1.entry(n).or_insert_with(new);
        let (from, to) = (from.min(u32::MAX as usize) as u32, to.min(u32::MAX as usize) as u32);
        let mut out: Vec<(Rect, &Run)> = vec![];
        let mut add = |p: &Piece, a: usize, z: usize| {
            let r = &runs.all[p.run];
            let new = Rect { x: r.x() + p.xs[a], y: r.y(), width: p.xs[z] - p.xs[a], height: r.h };
            match out.last_mut() {
                Some((o, _)) if (o.y - new.y).abs() < 0.01 && new.x >= o.x + o.width - 0.5 => o.width = new.x + new.width - o.x,
                _ => out.push((new, r)),
            }
        };
        if from == to {
            // The caret stands in the last line that begins before it.
            if let Some(p) = all.get(all.partition_point(|p| p.at[0].0 <= from).max(1) - 1) {
                let i = p.at.partition_point(|p| p.0 < from);
                add(p, i, i);
            }
        } else {
            for p in all[all.partition_point(|p| p.at.last().unwrap().1 <= from)..].iter().take_while(|p| p.at[0].0 < to) {
                let (a, z) = (p.at.partition_point(|p| p.1 <= from), p.at.partition_point(|p| p.0 < to));
                if a < z {
                    add(p, a, z);
                }
            }
        }
        let place = |(mut r, run): (Rect, &Run)| {
            if let Some(m) = &run.m {
                r = mapped(m, r);
            }
            if run.fixed { r } else { Rect { x: r.x - self.scroll.0, y: r.y - self.scroll.1, ..r } }
        };
        out.into_iter().map(place).collect()
    }

    /// Closest text position to a viewport point, and whether the point is on the text.
    pub fn text_at(&mut self, x: f32, y: f32) -> Option<(Pos, bool)> {
        let runs = self.runs();
        let mut best: Option<(f32, usize, f32)> = None;
        for (i, r) in runs.iter().enumerate() {
            let (px, py) = if r.fixed { (x, y) } else { (x + self.scroll.0, y + self.scroll.1) };
            if r.clip.get().2 <= r.x() || r.clip.get().0 >= r.x() + r.frag.w || r.clip.get().3 <= r.y() || r.clip.get().1 >= r.y() + r.h {
                continue;
            }
            let dy = (r.y() - py).max(py - r.y() - r.h).max(0.0);
            let dx = (r.x() - px).max(px - r.x() - r.frag.w).max(0.0);
            let cost = dy * 100.0 + dx;
            if best.is_none_or(|b| cost < b.0) {
                best = Some((cost, i, px - r.x()));
            }
        }
        best.map(|(c, i, dx)| ((i, nearest(&self.fonts, &runs[i].frag, dx)), c == 0.0))
    }

    pub fn select(&mut self, from: Pos, to: Pos) {
        let runs = self.runs();
        self.text.sel = Some(Selection { runs, from, to });
    }
    /// Selects the word or, for a triple click, the paragraph around a position.
    pub fn select_around(&mut self, p: Pos, word: bool) {
        let runs = self.runs();
        let Some(r) = runs.get(p.0) else { return };
        if word {
            let t: Vec<char> = r.frag.text.chars().collect();
            let kind = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
            let Some(k) = t.get(p.1.min(t.len().saturating_sub(1))).map(|c| kind(*c)) else { return };
            let p = p.1.min(t.len() - 1);
            let a = (0..p).rev().take_while(|&i| kind(t[i]) == k).last().unwrap_or(p);
            let b = (p..t.len()).take_while(|&i| kind(t[i]) == k).last().unwrap_or(p) + 1;
            let i = runs.iter().position(|x| std::ptr::eq(x, r)).unwrap();
            self.select((i, a), (i, b));
        } else {
            let same = |a: usize, b: usize| gap(&runs[a], &runs[b]) != "\n";
            let a = (1..=p.0).rev().take_while(|&i| same(i - 1, i)).last().map_or(p.0, |i| i - 1);
            let b = (p.0 + 1..runs.len()).take_while(|&i| same(i - 1, i)).last().unwrap_or(p.0);
            self.select((a, 0), (b, runs[b].frag.text.chars().count()));
        }
    }
    pub fn select_all(&mut self) {
        let runs = self.runs();
        if let Some(l) = runs.last() {
            self.select((0, 0), (runs.len() - 1, l.frag.text.chars().count()));
        }
    }

    /// Selected text of the focused field or the page.
    pub fn selected_text(&mut self) -> String {
        if let Some(n) = self.dom.focused.filter(|&n| self.dom.is_text_input(n)) {
            if self.anchor != self.caret && !self.dom.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("password")) {
                let (a, b) = (self.anchor.min(self.caret), self.anchor.max(self.caret));
                return self.dom.value_of(n).chars().skip(a).take(b - a).collect();
            }
        }
        let Some(s) = &self.text.sel else { return String::new() };
        let (a, b) = (s.from.min(s.to), s.from.max(s.to));
        let mut out = String::new();
        for i in a.0..=b.0.min(s.runs.len() - 1) {
            let r = &s.runs[i];
            if i > a.0 {
                out.push_str(gap(&s.runs[i - 1], r));
            }
            let (from, to) = (if i == a.0 { a.1 } else { 0 }, if i == b.0 { b.1 } else { usize::MAX });
            out.extend(r.frag.text.chars().enumerate().take(to).skip(from).filter(|&(k, c)| genuine(&r.frag, k, c)).map(|t| t.1));
        }
        out
    }

    /// Starts or continues a search. Returns the current match (1-based) and their number.
    pub fn find(&mut self, query: &str, step: i32) -> (usize, usize) {
        let runs = self.runs();
        let hits = search(&runs, query);
        if hits.is_empty() {
            self.text.find = (!query.is_empty()).then(|| Find { query: query.into(), runs, hits, at: 0 });
            return (0, 0);
        }
        let n = hits.len() as i32;
        let at = match &self.text.find {
            Some(f) if f.query == query && !f.hits.is_empty() => (f.at as i32 + step).rem_euclid(n) as usize,
            // A new query starts from what is on screen.
            _ => hits.iter().position(|h| runs[h.0.0].fixed || runs[h.0.0].y() >= self.scroll.1).unwrap_or(0),
        };
        let r = &runs[hits[at].0.0];
        let room = if r.sticks { 0.0 } else { 20.0 };
        if !r.fixed && (r.y() < self.scroll.1 + room || r.y() + r.h > self.scroll.1 + self.viewport.1 - room) {
            self.scroll.1 = r.y() - self.viewport.1 * 0.4;
            self.clamp_scroll();
        }
        self.text.find = Some(Find { query: query.into(), runs, hits, at });
        (at + 1, n as usize)
    }

    /// Draws selection and search highlights over a painted page.
    pub fn paint_marks(&mut self, pm: &mut Pixmap, dx: f32, dy: f32) {
        if self.text.sel.is_none() && self.text.find.is_none() {
            return;
        }
        let runs = self.runs();
        if self.text.sel.as_ref().is_some_and(|s| !Rc::ptr_eq(&s.runs, &runs)) {
            // Keep the selection across layouts that left its ends alone.
            let s = self.text.sel.take().unwrap();
            let same = |i: usize| runs.get(i).is_some_and(|r| r.frag.text == s.runs[i].frag.text && r.frag.node == s.runs[i].frag.node);
            if same(s.from.0) && same(s.to.0) {
                self.text.sel = Some(Selection { runs: runs.clone(), ..s });
            }
        }
        if let Some(f) = self.text.find.as_mut().filter(|f| !Rc::ptr_eq(&f.runs, &runs)) {
            f.hits = search(&runs, &f.query);
            f.at = f.at.min(f.hits.len().saturating_sub(1));
            f.runs = runs.clone();
        }
        let mut marks = vec![];
        if let Some(f) = &self.text.find {
            for (i, h) in f.hits.iter().enumerate() {
                marks.push((h.0, h.1, if i == f.at { Color::rgba(255, 120, 0, 130) } else { Color::rgba(255, 213, 0, 110) }));
            }
        }
        if let Some(s) = &self.text.sel {
            marks.push((s.from.min(s.to), s.from.max(s.to), Color::rgba(38, 128, 235, 90)));
        }
        let s = self.scale;
        for (a, b, col) in marks {
            for i in a.0..=b.0.min(runs.len() - 1) {
                let r = &runs[i];
                let (sx, sy) = if r.fixed { (0.0, 0.0) } else { self.scroll };
                if r.y() - sy > self.viewport.1 || r.y() + r.h - sy < 0.0 {
                    continue;
                }
                let x0 = r.x() + if i == a.0 { offset(&self.fonts, &r.frag, a.1) } else { 0.0 };
                let x1 = r.x() + if i == b.0 { offset(&self.fonts, &r.frag, b.1) } else { r.frag.w };
                let (x0, x1) = (x0.max(r.clip.get().0) - sx, x1.min(r.clip.get().2) - sx);
                let (y0, y1) = (r.y().max(r.clip.get().1) - sy, (r.y() + r.h).min(r.clip.get().3) - sy);
                let (y0, y1) = (y0.max(0.0), y1.min(self.viewport.1));
                if x1 > x0 && y1 > y0 {
                    fill_rect(pm, dx + x0 * s, dy + y0 * s, (x1 - x0) * s, (y1 - y0) * s, col);
                }
            }
        }
    }

    /// Mouse cursor for the element and point under the pointer.
    pub fn cursor(&mut self, n: Option<NodeId>, x: f32, y: f32) -> Cursor {
        let c = n.and_then(|n| self.styles.get(n)).map_or(Cursor::Auto, |s| s.cursor);
        if c == Cursor::Auto && self.text_at(x, y).is_some_and(|t| t.1) { Cursor::Text } else { c }
    }

    /// Box of the focused field with its position in the viewport.
    pub fn field_box(&mut self, n: NodeId) -> Option<(Rc<LBox>, f32, f32)> {
        let g = self.geometry();
        let g = g.get(&n)?;
        let (sx, sy) = if g.fixed { (0.0, 0.0) } else { self.scroll };
        Some((g.lbox.clone(), g.rect.x - sx, g.rect.y - sy))
    }
    /// How far a single-line field is scrolled to keep its caret visible.
    pub fn field_shift(&self, n: NodeId, b: &LBox) -> f32 {
        if self.dom.tag(n) == "textarea" || self.dom.focused != Some(n) {
            return 0.0;
        }
        let s = &b.style;
        let (l, r) = (s.border(3) + s.padding[3].or0(0.0), s.border(1) + s.padding[1].or0(0.0));
        (caret_xy(&self.fonts, b, &shown(&self.dom, n), self.caret).0 - l - (b.w - l - r) + 2.0).max(0.0)
    }
    /// Moves the caret of the focused field to a viewport point.
    pub fn caret_to(&mut self, x: f32, y: f32, extend: bool) {
        let Some(n) = self.dom.focused else { return };
        let Some((b, bx, by)) = self.field_box(n) else { return };
        let shift = self.field_shift(n, &b);
        let top = self.dom.el(n).map_or(0.0, |e| e.scroll_top);
        let at = caret_from(&self.fonts, &b, &shown(&self.dom, n), x - bx + shift, y - by + top);
        self.move_caret(at, extend);
    }
    /// Caret position one line up or down, or `None` past the first or last line.
    pub fn caret_line(&mut self, down: bool) -> Option<usize> {
        let n = self.dom.focused?;
        let (b, ..) = self.field_box(n)?;
        let t = shown(&self.dom, n);
        let h = line_height(&self.fonts, &b);
        let (x, y) = caret_xy(&self.fonts, &b, &t, self.caret);
        let p = caret_from(&self.fonts, &b, &t, x, y - h * 0.3 + if down { h } else { -h });
        let q = caret_xy(&self.fonts, &b, &t, p);
        ((q.1 - y).abs() > 1.0).then_some(p)
    }
    /// Scrolls a text area so that its caret is visible.
    pub fn reveal_caret(&mut self) {
        let Some(n) = self.focused_field().filter(|&n| self.dom.tag(n) == "textarea") else { return };
        let Some((b, ..)) = self.field_box(n) else { return };
        let (_, y) = caret_xy(&self.fonts, &b, &shown(&self.dom, n), self.caret);
        let h = line_height(&self.fonts, &b);
        let e = self.dom.el_mut(n).unwrap();
        let t = e.scroll_top.clamp((y + h * 0.4 - b.h).max(0.0), (y - h).max(0.0).max(y + h * 0.4 - b.h));
        if t != e.scroll_top {
            e.scroll_top = t;
            self.scroll_version += 1;
        }
    }
    pub fn move_caret(&mut self, at: usize, extend: bool) {
        self.caret = at;
        if !extend {
            self.anchor = at;
        }
    }
    pub fn focused_field(&self) -> Option<NodeId> {
        self.dom.focused.filter(|&n| self.dom.is_text_input(n) && self.dom.is_connected(n))
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_and_finding_over_lines() {
        let page = |html: &str| {
            let html = format!("<!DOCTYPE html><style>body{{margin:0;font:20px/20px Courier New;width:72px}}</style>{html}");
            Doc::new("about:blank", &html, (600.0, 400.0), 1.0, std::sync::Arc::new(|| {}))
        };
        let copy = |html: &str| {
            let mut d = page(html);
            d.select_all();
            d.selected_text()
        };
        assert_eq!(copy("aaa bbb ccc"), "aaa bbb ccc");
        assert_eq!(copy("aaa <b>bbb</b> <i>ccc</i>"), "aaa bbb ccc");
        assert_eq!(copy("well-known one"), "well-known one");
        assert_eq!(copy("aaaaa&shy;bbbb<wbr>cccc"), "aaaaabbbbcccc");
        assert_eq!(copy("日本語日本語"), "日本語日本語");
        assert_eq!(copy("<pre style='margin:0'>a\nb</pre>c"), "a\nb\nc");
        let hits = |html: &str, q: &str| page(html).find(q, 0).1;
        assert_eq!(hits("aaaaa&shy;bbbb aaaaa", "aaaaabbbb"), 1);
        assert_eq!(hits("aa<wbr>bbbbbb <b>aabb</b>", "aabb"), 2);
        assert_eq!(hits("well-known", "well-known"), 1);
        assert_eq!(hits("aaa bbb ccc", "bbb ccc"), 1);
    }
}
