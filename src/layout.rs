//! Layout: box generation plus block (margin collapsing, floats), inline, flex,
//! grid, table and absolute positioning. Results form an immutable tree of
//! `LBox`es whose children carry offsets relative to the parent's border box.

mod pages;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::dom::{DOCUMENT, Dom, NodeId, NodeKind};
use crate::fonts::FontSet;
pub use pages::paginate;
use crate::style::{BorderStyle, Break, 
    Align, Display, FlexWrap, GridLine, Len, ListType, Overflow, Position, Side, Style, Styles, Template,
    TextAlign, TextTransform, Track, TrackSize, VAlign,
};
use crate::wrap::Wrap;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Box,
    /// One line-fragment of an inline element.
    Inline,
    Image,
    Svg,
    Canvas,
    Video,
    Checkbox,
    Select,
    TextField,
}

/// Why a text ends where it does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum End {
    #[default]
    Text,
    /// The line was full, and a space went away.
    Space,
    /// The same, in the middle of a word.
    Word,
    /// The last character is a hyphen that is not in the document.
    Hyphen,
}

#[derive(Debug, Clone)]
pub struct TextFrag {
    pub x: f32,
    /// Baseline, relative to the containing box.
    pub y: f32,
    pub w: f32,
    pub text: Rc<str>,
    pub style: Rc<Style>,
    pub node: Option<NodeId>,
    pub end: End,
}

#[derive(Debug, Clone)]
pub struct Child {
    pub x: f32,
    pub y: f32,
    pub b: Rc<LBox>,
    /// Number of the parent's text fragments that come before this child.
    pub at: usize,
    /// For a box that hangs further up than it belongs: the stacking contexts it is in.
    pub over: Option<Rc<[Rank]>>,
    /// How far `position: relative` moved the box down.
    down: f32,
}

#[derive(Debug, Clone)]
pub struct LBox {
    pub node: Option<NodeId>,
    pub style: Rc<Style>,
    pub kind: Kind,
    pub w: f32,
    pub h: f32,
    pub children: Vec<Child>,
    pub texts: Vec<TextFrag>,
    /// Extent of the content (used for scrolling and page height). For boxes that clip it
    /// also holds the padding and the borders behind the content.
    pub ext: (f32, f32),
    /// Where what is in the flow of a box that clips ends, to the right and below, with the padding
    /// and the border behind it.
    flow: (f32, f32),
    pub baseline: Option<f32>,
    last_baseline: Option<f32>,
    /// How high it had to be for its contents.
    used: f32,
    pending: Vec<Pending>,
    mt: Margin,
    mb: Margin,
    through: bool,
    pub first_frag: bool,
    pub last_frag: bool,
    /// Heights of the pieces in the columns before and after this one.
    pub cut: (f32, f32),
    /// Place in the order of the document (or of `order`), which paints from back to front.
    pub seq: u32,
    /// The lines of a text in columns, where it may be cut.
    lines: Option<Rc<[Line]>>,
    /// Controls of forms are never cut.
    control: bool,
    pub rim: Option<Rim>,
}
/// The title of a `fieldset` stands on its upper border.
#[derive(Debug, Clone, Copy)]
pub struct Rim {
    /// How much lower than under the border alone the contents begin.
    more: f32,
    /// How far down the border is moved, to be behind the middle of the title.
    pub down: f32,
    /// The place of the title, which no border runs through: from, to and how far down.
    pub gap: (f32, f32, f32),
}
impl LBox {
    /// How far the contents of a box reach.
    pub fn reach(&self) -> (f32, f32) {
        let (mut r, mut btm) = (0.0f32, 0.0f32);
        for t in &self.texts {
            // Kept spaces at the end of a line hang over.
            if !(t.style.white_space.wraps() && t.text.chars().all(|c| matches!(c, ' ' | '\t'))) {
                r = r.max(t.x + t.w);
            }
            btm = btm.max(t.y);
        }
        for c in &self.children {
            if c.b.style.position == Position::Fixed {
                continue;
            }
            let cut = if c.b.style.clipped_out { (true, true) } else { c.b.style.cuts() };
            let mut ce = (if cut.0 { c.b.w } else { c.b.ext.0 }, if cut.1 { c.b.h } else { c.b.ext.1 });
            if c.b.style.moved() {
                let m = crate::paint::transform_matrix(&c.b.style, c.b.w, c.b.h);
                ce = (m.tx + (m.sx * ce.0).max(0.0) + (m.kx * ce.1).max(0.0), m.ty + (m.ky * ce.0).max(0.0) + (m.sy * ce.1).max(0.0));
            }
            r = r.max(c.x + ce.0);
            btm = btm.max(c.y + ce.1);
        }
        (r, btm)
    }

    /// An empty box.
    fn bare(node: Option<NodeId>, style: Rc<Style>, w: f32, h: f32, seq: u32) -> LBox {
        LBox {
            node,
            style,
            kind: Kind::Box,
            w,
            h,
            children: vec![],
            texts: vec![],
            ext: (w, h),
            flow: (0.0, 0.0),
            baseline: None,
            last_baseline: None,
            used: h,
            pending: vec![],
            mt: Margin::default(),
            mb: Margin::default(),
            through: false,
            first_frag: true,
            last_frag: true,
            cut: (0.0, 0.0),
            seq,
            lines: None,
            control: false,
            rim: None,
        }
    }

    /// Whether this is the side where the box goes on in another piece.
    pub fn open(&self, side: usize) -> bool {
        let first = if self.kind == Kind::Inline { 3 } else { 0 };
        side == first && !self.first_frag || side == (first + 2) % 4 && !self.last_frag
    }
    pub fn border(&self, side: usize) -> f32 {
        if self.open(side) { 0.0 } else { self.style.border(side) }
    }
}

/// `z-index`, then place in the document.
pub type Rank = (i32, u32);

/// Whether a child of `parent` leaves the normal painting order, and whether it is a
/// stacking context that keeps its descendants together.
pub fn stacks(parent: &Style, s: &Style) -> (bool, bool) {
    let z = s.z_index.is_some() && (s.positioned() || orders(parent));
    let own = z || s.opacity < 1.0 || s.moved() || s.masked() || s.isolate != 0 || matches!(s.position, Position::Fixed | Position::Sticky);
    (own || s.positioned(), own)
}
/// `z-index` works on items of these even when they are not positioned.
fn orders(s: &Style) -> bool {
    matches!(s.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
}
/// The level a child of `parent` is painted on.
pub fn level(parent: &Style, s: &Style) -> i32 {
    if s.positioned() || orders(parent) { s.z_index.unwrap_or(0) } else { 0 }
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    id: usize,
    x: f32,
    y: f32,
    /// Alignment in a flex or grid container: fraction and room, across and down.
    al: [f32; 4],
}

#[derive(Debug, Clone, Copy, Default)]
struct Margin {
    pos: f32,
    neg: f32,
}
impl Margin {
    fn of(v: f32) -> Self {
        Margin { pos: v.max(0.0), neg: v.min(0.0) }
    }
    fn join(self, o: Margin) -> Self {
        Margin { pos: self.pos.max(o.pos), neg: self.neg.min(o.neg) }
    }
    fn get(self) -> f32 {
        self.pos + self.neg
    }
}

#[derive(Debug, Clone, PartialEq)]
enum BKind {
    Normal,
    Text(Rc<str>),
    Br,
    Leaf(Kind),
}

struct BoxNode {
    node: Option<NodeId>,
    style: Rc<Style>,
    kind: BKind,
    kids: Vec<usize>,
    marker: Option<String>,
    intrinsic: Cell<Option<(f32, f32)>>,
    /// The same of the contents alone, whatever the width is.
    raw: Cell<Option<(f32, f32)>>,
    cache: RefCell<Vec<(Cons, Rc<LBox>)>>,
    span: (usize, usize),
    seq: u32,
    up: usize,
    /// Whether the box may be cut into columns.
    cols: bool,
    /// For a part of a box that something spanning all columns divides: its own style, and
    /// whether it is the first and the last one.
    part: Option<(Rc<Style>, bool, bool)>,
    /// The title of a `fieldset`, which is not one of the `kids`.
    title: Option<usize>,
}

/// Constraints for laying out one box. `w`/`h` force the border-box size.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Cons {
    cb_w: f32,
    cb_h: Option<f32>,
    w: Option<f32>,
    h: Option<f32>,
    shrink: bool,
    /// The height from the style does not count: how high are the contents?
    free: bool,
    /// `h` came from the contents: parts of it mean nothing for them.
    soft: bool,
}

#[derive(Default)]
struct Inner {
    children: Vec<Child>,
    texts: Vec<TextFrag>,
    pending: Vec<Pending>,
    h: f32,
    baseline: Option<f32>,
    last_baseline: Option<f32>,
    mt: Margin,
    mb: Margin,
    empty: bool,
    collapse_top: bool,
    collapse_bottom: bool,
    lines: Vec<Line>,
    /// Where the tracks of a grid end.
    tracks: Option<(f32, f32)>,
}
impl Inner {
    fn add(&mut self, x: f32, y: f32, b: Rc<LBox>) {
        self.pending.extend(b.pending.iter().map(|p| Pending { x: p.x + x, y: p.y + y, ..*p }));
        self.children.push(Child { x, y, b, at: self.texts.len(), over: None, down: 0.0 });
    }
}

/// Float placement within one block formatting context (BFC coordinates).
#[derive(Default)]
struct Floats {
    list: Vec<(Rect, bool)>,
}
impl Floats {
    /// Free horizontal band inside [l, r] for the vertical range [y, y+h).
    fn band(&self, y: f32, h: f32, l: f32, r: f32) -> (f32, f32) {
        let (mut a, mut b) = (l, r);
        for (f, left) in &self.list {
            if f.y < y + h.max(0.01) && f.y + f.height > y && f.height > 0.0 {
                if *left {
                    a = a.max(f.x + f.width);
                } else {
                    b = b.min(f.x);
                }
            }
        }
        (a, b)
    }
    /// Where a float begins below `y` that reaches into the band.
    fn next_top(&self, y: f32, (a, b): (f32, f32)) -> Option<f32> {
        let cuts = |(f, left): &&(Rect, bool)| f.y > y + 0.01 && f.height > 0.0 && if *left { f.x + f.width > a } else { f.x < b };
        self.list.iter().filter(cuts).map(|(f, _)| f.y).min_by(f32::total_cmp)
    }
    fn next_edge(&self, y: f32) -> Option<f32> {
        self.list.iter().map(|(f, _)| f.y + f.height).filter(|&e| e > y + 0.01).min_by(f32::total_cmp)
    }
    fn clear(&self, s: Side) -> f32 {
        self.list
            .iter()
            .filter(|(_, left)| matches!((s, left), (Side::Both, _) | (Side::Left, true) | (Side::Right, false)))
            .map(|(f, _)| f.y + f.height)
            .fold(f32::NEG_INFINITY, f32::max)
    }
    fn place(&mut self, w: f32, h: f32, y: f32, l: f32, r: f32, left: bool) -> (f32, f32) {
        let mut y = self.list.iter().map(|(f, _)| f.y).fold(y, f32::max);
        loop {
            let (a, b) = self.band(y, h, l, r);
            if b - a >= w - 0.01 || (a <= l && b >= r) {
                let x = if left { a } else { b - w };
                self.list.push((Rect { x, y, width: w, height: h }, left));
                return (x, y);
            }
            match self.next_edge(y) {
                Some(n) => y = n,
                None => {
                    self.list.push((Rect { x: l, y, width: w, height: h }, left));
                    return (l, y);
                }
            }
        }
    }
}

pub struct LayoutTree {
    pub root: Rc<LBox>,
    pub width: f32,
    pub height: f32,
}

pub type ImageSize<'a> = &'a dyn Fn(&str) -> Option<(f32, f32)>;

struct Cx<'a> {
    dom: &'a Dom,
    styles: &'a Styles,
    fonts: &'a FontSet,
    images: ImageSize<'a>,
    boxes: Vec<BoxNode>,
    vw: f32,
    vh: f32,
    /// Top-layer element whose box is being made.
    top: Option<NodeId>,
    /// Whether the boxes will be cut into sheets of paper.
    paper: bool,
}

pub fn build_layout(dom: &Dom, styles: &Styles, vw: f32, vh: f32, fonts: &FontSet, images: ImageSize<'_>) -> LayoutTree {
    build(Cx { dom, styles, fonts, images, boxes: Vec::with_capacity(1024), vw, vh, top: None, paper: false })
}
/// A layout that also says where its lines are, for `paginate`.
pub fn layout_for_paper(dom: &Dom, styles: &Styles, vw: f32, vh: f32, fonts: &FontSet, images: ImageSize<'_>) -> LayoutTree {
    build(Cx { dom, styles, fonts, images, boxes: Vec::with_capacity(1024), vw, vh, top: None, paper: true })
}
fn build(mut cx: Cx) -> LayoutTree {
    let (dom, styles, vw, vh) = (cx.dom, cx.styles, cx.vw, cx.vh);
    // Percentages of the root element are those of the window.
    let rs = styles.get(DOCUMENT).map_or_else(Style::initial, |s| (**s).clone());
    let rs = Rc::new(Style { display: Display::Block, height: Len::Px(vh), ..rs });
    let mut kids = Vec::new();
    for &c in dom.children(DOCUMENT) {
        cx.gen_node(c, &mut kids);
    }
    // The top layer: outside its ancestors' clips and stacking contexts.
    for &(t, _) in &dom.top {
        let mut up = dom.parent_or_host(t);
        while let Some(p) = up.filter(|&p| p == DOCUMENT || dom.el(p).is_none() || styles.get(p).is_some_and(|s| s.display != Display::None)) {
            up = dom.parent_or_host(p);
        }
        if up.is_some() || styles.get(t).is_none_or(|s| s.display == Display::None) {
            continue;
        }
        if let Some(s) = styles.backdrop.get(&t).filter(|s| s.display != Display::None) {
            let i = cx.push(None, Rc::new(top_style(s)), BKind::Normal, vec![]);
            kids.push(i);
        }
        cx.top = Some(t);
        cx.gen_node(t, &mut kids);
    }
    let root = cx.push(None, rs, BKind::Normal, kids);
    cx.number(root);
    let cons = Cons { cb_w: vw, cb_h: Some(vh), w: Some(vw), h: None, shrink: false, free: false, soft: false };
    let mut b = Rc::try_unwrap(cx.layout_uncached(root, cons)).unwrap_or_else(|_| unreachable!());
    // Whatever is still pending resolves against the initial containing block.
    cx.resolve_pending(&mut b, vw, vh, 0.0, 0.0, true);
    // The window scrolls over the margins of the root, too.
    let (width, height) = (b.ext.0.max(b.flow.0), b.ext.1.max(b.h).max(b.flow.1));
    LayoutTree { root: Rc::new(b), width, height }
}

// ───────────────────────── changes of looks ─────────────────────────

/// `s` with what `from` passes on to its contents without moving anything.
fn inks(s: &Style, from: &Style) -> Style {
    Style {
        color: from.color,
        visible: from.visible,
        cursor: from.cursor,
        pointer_events: from.pointer_events,
        scheme: from.scheme.clone(),
        exact: from.exact,
        dark: from.dark,
        fill: from.fill.clone(),
        stroke: from.stroke.clone(),
        stroke_width: from.stroke_width,
        stroke_dashoffset: from.stroke_dashoffset,
        svg: from.svg.clone(),
        deco: from.deco,
        deco_color: from.deco_color,
        ..s.clone()
    }
}
/// `s` with everything of `from` that only matters when painting.
fn skin(s: &Style, from: &Style) -> Style {
    Style {
        vars: from.vars.clone(),
        background: from.background,
        bg_layers: from.bg_layers.clone(),
        bg_clip_text: from.bg_clip_text,
        border_color: from.border_color,
        radius: from.radius.clone(),
        outline: from.outline,
        shadows: from.shadows.clone(),
        filter: from.filter.clone(),
        backdrop: from.backdrop.clone(),
        blend: from.blend,
        opacity: from.opacity,
        transform: from.transform.clone(),
        place: from.place.clone(),
        transform_origin: from.transform_origin.clone(),
        mask: from.mask.clone(),
        motion: from.motion.clone(),
        ..inks(s, from)
    }
}

/// How a style changed: before, after, and whether the contents inherit some of it.
struct Change {
    old: Rc<Style>,
    new: Rc<Style>,
    ink: bool,
}
impl Change {
    /// None when boxes may move or belong to another stacking context.
    fn of(old: &Rc<Style>, new: &Rc<Style>) -> Option<Change> {
        let (a, b) = (&**old, &**new);
        let kept = a.moved() == b.moved() && a.masked() == b.masked() && (a.opacity < 1.0) == (b.opacity < 1.0) && (a.deco == 0) == (b.deco == 0);
        if !kept || skin(a, b) != *b {
            return None;
        }
        Some(Change { old: old.clone(), new: new.clone(), ink: inks(a, b) != *a })
    }
}

struct Repaint<'a> {
    dom: &'a Dom,
    nodes: HashMap<NodeId, Change>,
    /// Of pseudo-elements, by the address of the style they had.
    loose: HashMap<*const Style, Change>,
    /// Styles of the pseudo-elements that stay as they are.
    still: HashMap<*const Style, Rc<Style>>,
}

/// The tree with new styles, if the changes from `old` to `new` leave every box where it is.
pub fn repaint(dom: &Dom, old: &Styles, new: &Styles, tree: &Rc<LayoutTree>) -> Option<Rc<LayoutTree>> {
    let mut r = Repaint { dom, nodes: HashMap::new(), loose: HashMap::new(), still: HashMap::new() };
    for i in 0..old.map.len().max(new.map.len()) {
        match (old.map.get(i).and_then(|s| s.as_ref()), new.map.get(i).and_then(|s| s.as_ref())) {
            (None, None) => {}
            (Some(a), Some(b)) if Rc::ptr_eq(a, b) => {}
            (Some(a), Some(b)) if i as NodeId != DOCUMENT => drop(r.nodes.insert(i as NodeId, Change::of(a, b)?)),
            _ => return None,
        }
    }
    let same = |a: &HashMap<NodeId, Rc<Style>>, b: &HashMap<NodeId, Rc<Style>>| a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| Rc::ptr_eq(a, b) || a == b));
    if !same(&old.placeholder, &new.placeholder) || !same(&old.backdrop, &new.backdrop) {
        return None;
    }
    let mut kept = Vec::new();
    for (a, b) in [(&old.before, &new.before), (&old.after, &new.after)] {
        if a.len() != b.len() {
            return None;
        }
        for (k, a) in a {
            let b = b.get(k)?;
            if Rc::ptr_eq(a, b) {
                kept.push(a);
            } else if r.loose.insert(Rc::as_ptr(a), Change::of(a, b)?).is_some_and(|c| c.new != *b) {
                return None;
            }
        }
    }
    if r.nodes.is_empty() && r.loose.is_empty() {
        return Some(tree.clone());
    }
    // Their text is told apart by its style only.
    let alike = |a: &Rc<Style>| r.loose.contains_key(&Rc::as_ptr(a)) || r.loose.len() <= 8 && r.loose.values().any(|c| c.old == *a);
    if !r.loose.is_empty() && kept.iter().any(|k| alike(k)) {
        return None;
    }
    r.still = kept.iter().map(|k| (Rc::as_ptr(k), (*k).clone())).collect();
    let root = r.boxed(&tree.root, None).ok()?.unwrap_or_else(|| tree.root.clone());
    let (width, height) = (root.ext.0.max(root.flow.0), root.ext.1.max(root.h).max(root.flow.1));
    Some(Rc::new(LayoutTree { root, width, height }))
}

impl Repaint<'_> {
    /// `b` with new styles, if anything in it changed. `owner` is the change of the closest
    /// element around when its contents inherit from it. Fails when a layout is needed after all.
    fn boxed(&self, b: &Rc<LBox>, owner: Option<&Change>) -> Result<Option<Rc<LBox>>, ()> {
        let change = match b.node {
            Some(n) => self.nodes.get(&n),
            None => self.loose.get(&Rc::as_ptr(&b.style)),
        };
        // Pseudo-elements inherit from their own element, which need not be the one around the box.
        let own = change.or(owner.filter(|_| b.node.is_none() && !self.still.contains_key(&Rc::as_ptr(&b.style))));
        // Boxes may have a variant of the style of their element.
        let style = match (change, own) {
            (Some(c), _) if Rc::ptr_eq(&b.style, &c.old) => Some(c.new.clone()),
            (Some(c), _) => Some(Rc::new(skin(&b.style, &c.new))),
            (None, Some(c)) => Some(Rc::new(inks(&b.style, &c.new))),
            _ => None,
        };
        let inner = own.filter(|c| c.ink);
        let mut texts = Vec::new();
        for (i, t) in b.texts.iter().enumerate() {
            if let Some(s) = self.text(t, inner)? {
                texts.push((i, s));
            }
        }
        let mut kids = Vec::new();
        for (i, c) in b.children.iter().enumerate() {
            if let Some(k) = self.boxed(&c.b, inner)? {
                kids.push((i, k));
            }
        }
        if style.is_none() && texts.is_empty() && kids.is_empty() {
            return Ok(None);
        }
        let reach = |a: &LBox, b: &LBox| a.ext != b.ext || a.style.moved() && (&a.style.transform, &a.style.place, &a.style.transform_origin) != (&b.style.transform, &b.style.place, &b.style.transform_origin);
        let grown = kids.iter().any(|(i, k)| reach(&b.children[*i].b, k));
        let mut out = (**b).clone();
        if grown {
            Cx::set_extent(&mut out);
            if out.ext != b.ext {
                return Err(());
            }
        }
        out.style = style.unwrap_or(out.style);
        texts.into_iter().for_each(|(i, s)| out.texts[i].style = s);
        kids.into_iter().for_each(|(i, k)| out.children[i].b = k);
        if grown {
            Cx::set_extent(&mut out);
        }
        Ok(Some(Rc::new(out)))
    }

    fn text(&self, t: &TextFrag, owner: Option<&Change>) -> Result<Option<Rc<Style>>, ()> {
        let Some(n) = t.node else {
            // Generated content, bullets and the like.
            let of = |s: &Style| Cx::anon_style(s, Display::Inline);
            let new = |c: &Change| if Rc::ptr_eq(&t.style, &c.old) { Some(c.new.clone()) } else { (*t.style == *of(&c.old)).then(|| of(&c.new)) };
            let mine = owner.map(new);
            // The same text may be that of a pseudo-element that stays as it is.
            if matches!(mine, Some(Some(_))) && self.still.values().any(|k| k.color == t.style.color && k.font == t.style.font && *t.style == *of(k)) {
                return Err(());
            }
            // Pseudo-elements in a line have no box, so their text may stand in that of any other.
            if self.loose.len() > 8 && mine.is_none() {
                return Err(());
            }
            let mut found = mine.clone().flatten();
            for c in self.loose.values() {
                match (new(c), &found) {
                    (None, _) => {}
                    (Some(n), Some(f)) if n == *f => {}
                    (Some(n), None) if mine.is_some() => found = Some(n),
                    _ => return Err(()),
                }
            }
            return if mine.is_some() && found.is_none() { Err(()) } else { Ok(found) };
        };
        let owner = match self.dom.parent(n) {
            _ if self.dom.el(n).is_some() => n,
            Some(p) => if let NodeKind::Shadow(h) = self.dom.node(p).kind { h } else { p },
            None => return Err(()),
        };
        match self.nodes.get(&owner) {
            Some(c) if Rc::ptr_eq(&t.style, &c.old) => Ok(Some(c.new.clone())),
            Some(_) => Err(()),
            None => Ok(None),
        }
    }
}

/// Finds a difference between two trees that should be the same.
#[cfg(debug_assertions)]
pub fn compare(a: &LBox, b: &LBox, at: &str) -> Option<String> {
    let at = format!("{at} > {:?}{:?}", a.kind, a.node);
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    if a.kind != b.kind || a.node != b.node || a.children.len() != b.children.len() || a.texts.len() != b.texts.len() || a.seq != b.seq {
        return Some(format!("{at}: structure"));
    }
    if !near(a.w, b.w) || !near(a.h, b.h) || !near(a.ext.0, b.ext.0) || !near(a.ext.1, b.ext.1) {
        return Some(format!("{at}: size {:?} {:?}", (a.w, a.h, a.ext), (b.w, b.h, b.ext)));
    }
    let bare = |s: &Style| Style { vars: Default::default(), ..s.clone() };
    if bare(&a.style) != bare(&b.style) {
        return Some(format!("{at}: style"));
    }
    // Of what only matters when painting, texts keep what is painted with them.
    let ink = |s: &Style| Style { vars: Default::default(), ..inks(&skin(s, &a.style), s) };
    if let Some((x, _)) = a.texts.iter().zip(&b.texts).find(|(x, y)| x.text != y.text || x.node != y.node || !near(x.x, y.x) || !near(x.y, y.y) || ink(&x.style) != ink(&y.style)) {
        return Some(format!("{at}: text {}", x.text));
    }
    a.children.iter().zip(&b.children).find_map(|(x, y)| {
        if !near(x.x, y.x) || !near(x.y, y.y) || x.over != y.over { Some(format!("{at}: place")) } else { compare(&x.b, &y.b, &at) }
    })
}

/// Style of a box on the top layer.
fn top_style(s: &Style) -> Style {
    let position = if s.out_of_flow() { s.position } else { Position::Absolute };
    let display = match s.display {
        Display::Inline | Display::InlineBlock | Display::Contents => Display::Block,
        Display::InlineFlex => Display::Flex,
        Display::InlineGrid => Display::Grid,
        d => d,
    };
    Style { position, display, z_index: Some(i32::MAX), float: Side::None, ..s.clone() }
}

fn is_ws(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_whitespace())
}

impl Cx<'_> {
    // ───────────────────────── box generation ─────────────────────────

    fn push(&mut self, node: Option<NodeId>, style: Rc<Style>, kind: BKind, kids: Vec<usize>) -> usize {
        self.boxes.push(BoxNode {
            node,
            style,
            kind,
            kids,
            marker: None,
            part: None,
            title: None,
            intrinsic: Cell::new(None),
            raw: Cell::new(None),
            cache: RefCell::new(Vec::new()),
            span: (1, 1),
            seq: 0,
            up: 0,
            cols: false,
        });
        self.boxes.len() - 1
    }

    /// Numbers all boxes in the order they are painted in.
    fn number(&mut self, root: usize) {
        let (mut todo, mut n) = (vec![(root, root)], 0);
        while let Some((i, up)) = todo.pop() {
            (self.boxes[i].seq, self.boxes[i].up) = (n, up);
            let around = &self.boxes[up];
            self.boxes[i].cols = self.paper || i != up && (in_columns(&around.style) || around.cols && !solid(&around.style));
            n += 1;
            if in_columns(&self.boxes[i].style) && !self.boxes[i].kids.is_empty() {
                let kids = std::mem::take(&mut self.boxes[i].kids);
                self.boxes[i].kids = kids.into_iter().flat_map(|k| self.divide(k)).collect();
            }
            let at = todo.len();
            todo.extend(self.boxes[i].kids.iter().rev().map(|&k| (k, i)));
            if orders(&self.boxes[i].style) {
                todo[at..].sort_by_key(|k| std::cmp::Reverse(self.boxes[k.0].style.order));
            }
            todo.extend(self.boxes[i].title.map(|k| (k, i)));
        }
    }

    /// A box in columns in parts, if something inside of it spans all columns: that then stands
    /// between them.
    fn divide(&mut self, id: usize) -> Vec<usize> {
        if !self.in_flow_block(id) || self.boxes[id].kind != BKind::Normal || self.boxes[id].style.col_span || solid(&self.boxes[id].style) || crate::limits::deep() {
            return vec![id];
        }
        // Nothing spans the columns from inside of a formatting context of its own.
        if self.bfc_root(&self.boxes[id].style) || self.fits(id) || self.boxes[id].node.is_some_and(|n| self.dom.tag(n) == "fieldset") {
            return vec![id];
        }
        let old = self.boxes[id].kids.clone();
        let kids: Vec<usize> = old.iter().flat_map(|&k| self.divide(k)).collect();
        let spans = |cx: &Self, k: usize| cx.in_flow_block(k) && cx.boxes[k].style.col_span;
        if !kids.iter().any(|&k| spans(self, k)) {
            return vec![id];
        }
        let style = self.boxes[id].style.clone();
        // Boxes that hang in this one go to its first or last part, and empty ones that cover it to all.
        let (mut head, mut tail, mut each) = (vec![], vec![], vec![]);
        let mut stays = |cx: &Self, k: usize, deep: bool| {
            let (b, s) = (&cx.boxes[k], &cx.boxes[k].style);
            if !style.abs_container() || s.position != Position::Absolute || matches!(b.kind, BKind::Text(_) | BKind::Br) {
                return true;
            }
            // Where it stands sideways may be up to the box it is in.
            if deep && s.inset[1].is_auto() && s.inset[3].is_auto() {
                return true;
            }
            match (s.inset[0].is_auto(), s.inset[2].is_auto()) {
                (true, true) => return true,
                (false, false) if b.kind == BKind::Normal && b.kids.is_empty() && s.height.is_auto() => each.push(k),
                (false, _) => head.push(k),
                _ => tail.push(k),
            }
            false
        };
        let (mut out, mut run) = (vec![], vec![]);
        for k in kids {
            if !stays(self, k, false) {
                continue;
            }
            // They may also stand between the words of a line, or in parts of boxes further inside.
            let mut look = vec![(k, false)];
            while let Some((k, deep)) = look.pop() {
                let b = &self.boxes[k];
                if b.node.is_some() && b.part.is_none() || b.kind != BKind::Normal || b.style.abs_container() || stacks(&style, &b.style).1 {
                    continue;
                }
                let deep = deep || b.node.is_some();
                let mut inner = std::mem::take(&mut self.boxes[k].kids);
                inner.retain(|&i| stays(self, i, deep));
                look.extend(inner.iter().map(|&i| (i, deep)));
                self.boxes[k].kids = inner;
            }
            if !spans(self, k) {
                run.push(k);
                continue;
            }
            // The first part also stands for a box that begins with it.
            if !run.is_empty() || out.is_empty() {
                out.push(Err(std::mem::take(&mut run)));
            }
            out.push(Ok(k));
        }
        // What a box has below its contents stands below the last of them.
        out.push(Err(run));
        // Many of them over many parts are too many.
        if each.len() * out.len() > 4000 {
            head.append(&mut each);
        }
        let (node, marker) = (self.boxes[id].node, self.boxes[id].marker.take());
        let last = out.iter().rposition(Result::is_err);
        let full = |x: &Result<usize, Vec<usize>>| x.as_ref().is_err_and(|run| !run.is_empty());
        let (from, to) = (out.iter().position(full).or(Some(0)), out.iter().rposition(full).or(last));
        let mut looks: HashMap<(usize, bool, bool), Rc<Style>> = HashMap::new();
        let mut one = |cx: &mut Self, (i, k): (usize, Result<usize, Vec<usize>>)| {
            let mut run = match k {
                Ok(k) => return k,
                Err(run) => run,
            };
            let (first, end) = (i == 0, Some(i) == last);
            run.extend(head.iter().filter(|_| Some(i) == from).chain(tail.iter().filter(|_| Some(i) == to)));
            for &k in &each {
                let (n, own) = (cx.boxes[k].node, cx.boxes[k].style.clone());
                let look = looks.entry((k, first, end)).or_insert_with(|| {
                    let mut s = (*own).clone();
                    for (side, _) in [(0, first), (2, end)].into_iter().filter(|x| !x.1) {
                        (s.inset[side], s.margin[side], s.padding[side], s.border_style[side]) = (Len::ZERO, Len::ZERO, Len::ZERO, BorderStyle::None);
                    }
                    Rc::new(s)
                });
                let k = cx.push(n, look.clone(), BKind::Normal, vec![]);
                cx.boxes[k].part = Some((own, first, end));
                run.push(k);
            }
            // The height is not known to be shared: the parts are as high as their contents.
            let mut s = Style { height: Len::Auto, aspect: None, ..(*style).clone() };
            if !end {
                s.min_height = Len::Auto;
            }
            for side in [(!first).then_some(0), (!end).then_some(2)].into_iter().flatten() {
                (s.margin[side], s.padding[side], s.border_style[side]) = (Len::ZERO, Len::ZERO, BorderStyle::None);
            }
            let k = cx.push(node, Rc::new(s), BKind::Normal, run);
            cx.boxes[k].part = Some((style.clone(), first, end));
            cx.boxes[k].marker = marker.clone().filter(|_| Some(i) == from);
            k
        };
        out.into_iter().enumerate().map(|x| one(self, x)).collect()
    }

    /// The stacking contexts between box `id` and the box `out` it hangs in.
    fn over(&self, id: usize, out: &LBox) -> Option<Rc<[Rank]>> {
        let mut v = Vec::new();
        let mut i = self.boxes[id].up;
        while self.boxes[i].up != i && self.boxes[i].seq > out.seq {
            let (b, up) = (&self.boxes[i], &self.boxes[self.boxes[i].up]);
            if stacks(&up.style, &b.style).1 {
                v.push((level(&up.style, &b.style), b.seq));
            }
            i = b.up;
        }
        v.reverse();
        (!v.is_empty()).then(|| v.into())
    }

    fn inline_level(&self, id: usize) -> bool {
        let b = &self.boxes[id];
        match b.kind {
            BKind::Text(_) | BKind::Br => true,
            _ => b.style.display.inline_level() && b.style.float == Side::None && !b.style.out_of_flow(),
        }
    }
    fn in_flow_block(&self, id: usize) -> bool {
        let b = &self.boxes[id];
        !matches!(b.kind, BKind::Text(_) | BKind::Br) && !b.style.display.inline_level() && !b.style.out_of_flow() && b.style.float == Side::None
    }

    fn anon_style(p: &Style, d: Display) -> Rc<Style> {
        Rc::new(Style { display: d, ..Style::inherit(p) })
    }

    fn gen_text(&mut self, t: &str, st: &Rc<Style>, node: Option<NodeId>, out: &mut Vec<usize>) {
        if t.is_empty() {
            return;
        }
        let t: Rc<str> = match st.text_transform {
            TextTransform::None => t.into(),
            TextTransform::Upper if st.two_i => t.replace('i', "İ").to_uppercase().into(),
            TextTransform::Lower if st.two_i => t.replace("I\u{307}", "i").replace('İ', "i").replace('I', "ı").to_lowercase().into(),
            TextTransform::Upper => t.to_uppercase().into(),
            TextTransform::Lower => t.to_lowercase().into(),
            TextTransform::Capitalize => {
                let mut o = String::with_capacity(t.len());
                let mut start = true;
                for c in t.chars() {
                    if start && c == 'i' && st.two_i {
                        o.push('İ');
                    } else if start && c.is_alphanumeric() {
                        o.extend(c.to_uppercase());
                    } else {
                        o.push(c);
                    }
                    start = !(c.is_alphanumeric() || c == '\'' || c == '’');
                }
                o.into()
            }
        };
        let t = self.fonts.spell(&st.font, &t).map_or(t, Into::into);
        let i = self.push(node, st.clone(), BKind::Text(t), vec![]);
        out.push(i);
    }

    fn gen_pseudo(&mut self, st: Option<Rc<Style>>, node: NodeId, out: &mut Vec<usize>) {
        let Some(st) = st else { return };
        if st.display == Display::None {
            return;
        }
        let mut kids = Vec::new();
        let ts = Self::anon_style(&st, Display::Inline);
        let content = st.content.clone().unwrap_or_default();
        self.gen_text(&content, &ts, None, &mut kids);
        let _ = node;
        let i = self.push(None, st, BKind::Normal, kids);
        out.push(i);
    }

    fn gen_node(&mut self, id: NodeId, out: &mut Vec<usize>) {
        let dom = self.dom;
        let e = match &dom.node(id).kind {
            NodeKind::Text(t) => {
                let Some(p) = dom.parent(id) else { return };
                let st = self.text_style(p, id);
                self.gen_text(t, &st, Some(id), out);
                return;
            }
            NodeKind::Element(e) => e,
            _ => return,
        };
        let Some(mut st) = self.styles.get(id).cloned() else { return };
        if st.display == Display::None || st.display == Display::Column {
            return;
        }
        // What is not made of its contents is gone without its box.
        const REPLACED: [&str; 16] = ["img", "svg", "canvas", "video", "audio", "iframe", "embed", "object", "input", "select", "textarea", "br", "wbr", "meter", "progress", "frame"];
        if st.display == Display::Contents && REPLACED.contains(&e.tag.as_str()) {
            return;
        }
        if !dom.top.is_empty() && dom.on_top(id).is_some() {
            if self.top.take() != Some(id) {
                return;
            }
            st = Rc::new(top_style(&st));
        }
        if e.tag == "html" && dom.parent(id) == Some(DOCUMENT) && matches!(st.display, Display::Block | Display::ListItem) {
            // Margins of the body stay inside of the root.
            st = Rc::new(Style { display: Display::FlowRoot, ..(*st).clone() });
        }
        let of_window = e.tag == "html" || e.tag == "body" && dom.parent(id).is_none_or(|p| self.styles.get(p).is_none_or(|s| !s.clips()));
        if of_window && st.clips() {
            // The overflow of the root is that of the window, or else that of the body.
            let mut s = (*st).clone();
            s.overflow_x = Overflow::Visible;
            s.overflow_y = Overflow::Visible;
            st = Rc::new(s);
        }
        let leaf = match e.tag.as_str() {
            "img" => Some(Kind::Image),
            "svg" => Some(Kind::Svg),
            "canvas" => Some(Kind::Canvas),
            "video" | "iframe" | "embed" | "object" => Some(Kind::Video),
            "input" => match e.attr("type").unwrap_or("text").to_ascii_lowercase().as_str() {
                // Without the look of the system it is a box like any other, which may have pseudo-elements.
                "checkbox" | "radio" => (!st.appearance_none).then_some(Kind::Checkbox),
                "image" => Some(Kind::Image),
                _ => Some(Kind::TextField),
            },
            "select" => Some(Kind::Select),
            "br" => {
                let i = self.push(Some(id), st, BKind::Br, vec![]);
                out.push(i);
                return;
            }
            "wbr" => {
                // The mark tells it from a character of the page.
                let i = self.push(None, st, BKind::Text("\u{200b}".into()), vec![]);
                self.boxes[i].marker = Some(String::new());
                out.push(i);
                return;
            }
            _ => None,
        };
        if let Some(k) = leaf {
            let mut st = st;
            if st.display == Display::Inline {
                st = Rc::new(Style { display: Display::InlineBlock, ..(*st).clone() });
            }
            let i = self.push(Some(id), st, BKind::Leaf(k), vec![]);
            out.push(i);
            return;
        }
        let mut kids = Vec::new();
        self.gen_pseudo(self.styles.before.get(&id).cloned(), id, &mut kids);
        if e.tag == "textarea" {
            let v = dom.value_of(id);
            let (v, s) = if v.is_empty() {
                let ph = e.attr("placeholder").unwrap_or("").to_string();
                (ph, self.placeholder_style(id, &st))
            } else {
                (v, Self::anon_style(&st, Display::Inline))
            };
            // There is a line to write on behind the last break.
            let next = v.is_empty() || v.ends_with('\n');
            self.gen_text(&v, &s, None, &mut kids);
            if next {
                kids.push(self.push(None, s, BKind::Br, vec![]));
            }
        } else {
            for c in dom.flat_children(id) {
                self.gen_node(c, &mut kids);
            }
        }
        self.gen_pseudo(self.styles.after.get(&id).cloned(), id, &mut kids);

        if st.display == Display::Contents {
            out.extend(kids);
            return;
        }
        let marker = (st.display == Display::ListItem && st.list_type != ListType::None).then(|| self.marker(id, st.list_type));
        let marker = marker.filter(|m| {
            if st.list_inside {
                let k = self.inner_marker(m, &st);
                kids.insert(0, k);
            }
            !st.list_inside
        });
        let title = if e.tag == "fieldset" { kids.iter().position(|&k| self.is_title(k)).map(|i| kids.remove(i)) } else { None };
        let own = match (e.tag.as_str(), st.display) {
            ("legend", d) => d.blockify(),
            ("input", Display::Block) => Display::FlowRoot,
            ("fieldset", Display::Block | Display::Table) => Display::FlowRoot,
            // Buttons and text fields are never cut into lines.
            ("fieldset", Display::Inline | Display::InlineTable) | ("button" | "textarea", Display::Inline) => Display::InlineBlock,
            (_, d) => d,
        };
        if own != st.display {
            st = Rc::new(Style { display: own, ..(*st).clone() });
        }
        let kids = self.fix_children(&mut st, kids);
        let i = self.push(Some(id), st, BKind::Normal, kids);
        self.boxes[i].title = title;
        if matches!(e.tag.as_str(), "td" | "th") {
            let g = |n: &str| e.attr(n).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).min(1000);
            // No rows means all that are left of the group.
            self.boxes[i].span = (g("colspan").max(1), if g("rowspan") == 0 { 1000 } else { g("rowspan") });
        }
        self.boxes[i].marker = marker;
        out.push(i);
    }

    /// Whether a child of a `fieldset` is its title.
    fn is_title(&self, k: usize) -> bool {
        let b = &self.boxes[k];
        b.kind == BKind::Normal && !b.style.floats && !b.style.out_of_flow() && b.node.is_some_and(|n| self.dom.tag(n) == "legend")
    }

    /// Lays out the title of a `fieldset` whose contents are `cw` wide and whose border and padding are `e`.
    fn title(&self, k: usize, cw: f32, e: &[f32; 4], border: f32) -> (Child, Rim) {
        let ks = &self.boxes[k].style;
        let b = self.layout(k, Cons { cb_w: cw, shrink: true, ..Default::default() });
        let (ml, mr) = (ks.margin[3].resolve(cw), ks.margin[1].resolve(cw));
        let free = cw - b.w - ml.unwrap_or(0.0) - mr.unwrap_or(0.0);
        let side = match (ml, mr, ks.text_align) {
            _ if free <= 0.0 => 0.0,
            (None, None, _) => 0.5,
            (None, Some(_), _) => 1.0,
            (Some(_), None, _) => 0.0,
            (.., TextAlign::Center) => 0.5,
            (.., TextAlign::Right) => 1.0,
            _ => 0.0,
        };
        let (x, y) = (e[3] + ml.unwrap_or(0.0) + free * side, ((border - b.h) * 0.5).max(0.0));
        let more = (b.h + ks.margin[2].or0(cw) - border).max(0.0);
        let rim = Rim { more, down: ((b.h - border) * 0.5).max(0.0), gap: (x, x + b.w, y + b.h) };
        let (rx, ry) = Self::rel_offset(ks, cw, None);
        (Child { x: x + rx, y: y + ry, b, at: 0, over: None, down: ry }, rim)
    }

    fn placeholder_style(&self, id: NodeId, st: &Style) -> Rc<Style> {
        match self.styles.placeholder.get(&id) {
            Some(p) => {
                let mut c = p.color;
                c.a = (c.a as f32 * p.opacity.clamp(0.0, 1.0)) as u8;
                Rc::new(Style { display: Display::Inline, color: c, ..Style::inherit(p) })
            }
            None => Rc::new(Style { color: if st.dark { crate::css::Color::rgb(169, 169, 169) } else { crate::css::Color::rgb(117, 117, 117) }, ..Style::inherit(st) }),
        }
    }

    fn text_style(&self, parent: NodeId, id: NodeId) -> Rc<Style> {
        // Text assigned to a slot inherits from the slot's position; the host is close enough.
        let _ = id;
        let p = match self.dom.node(parent).kind {
            NodeKind::Shadow(h) => h,
            _ => parent,
        };
        match self.styles.get(p) {
            Some(s) => s.clone(),
            None => Rc::new(Style::initial()),
        }
    }

    /// Inserts anonymous boxes so children are consistently block- or inline-level.
    fn fix_children(&mut self, st: &mut Rc<Style>, kids: Vec<usize>) -> Vec<usize> {
        match st.display {
            Display::Inline => {
                if kids.iter().any(|&k| self.in_flow_block(k)) {
                    // Block-in-inline: promote the inline to a block container.
                    *st = Rc::new(Style { display: Display::Block, ..(**st).clone() });
                    return self.fix_children(st, kids);
                }
                kids
            }
            Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid => {
                // Texts in a row are one item, unless there is nothing but white space.
                let text = |b: &BoxNode| matches!(b.kind, BKind::Text(_) | BKind::Br);
                let mut out = Vec::new();
                let mut rest = kids.as_slice();
                while let Some(&k) = rest.first() {
                    let n = rest.iter().take_while(|&&k| text(&self.boxes[k])).count();
                    let (run, after) = rest.split_at(n.max(1));
                    rest = after;
                    if n == 0 {
                        out.push(k);
                    } else if !run.iter().all(|&k| matches!(&self.boxes[k].kind, BKind::Text(t) if is_ws(t))) {
                        let s = Self::anon_style(st, Display::Block);
                        let a = self.push(None, s, BKind::Normal, run.to_vec());
                        out.push(a);
                    }
                }
                out
            }
            Display::Table | Display::InlineTable => self.wrap_table(st, kids, |d| d.rows() || d == Display::Caption),
            Display::RowGroup | Display::HeaderGroup | Display::FooterGroup => self.wrap_table(st, kids, |d| d == Display::Row),
            Display::Row => self.wrap_table(st, kids, |d| d == Display::Cell),
            _ => {
                let kids = self.wrap_cells(st, kids);
                if !kids.iter().any(|&k| self.in_flow_block(k)) {
                    return kids;
                }
                let mut out = Vec::new();
                let mut run: Vec<usize> = Vec::new();
                for k in kids {
                    if self.in_flow_block(k) {
                        self.flush_run(st, &mut run, &mut out);
                        out.push(k);
                    } else {
                        run.push(k);
                    }
                }
                self.flush_run(st, &mut run, &mut out);
                out
            }
        }
    }

    fn flush_run(&mut self, st: &Rc<Style>, run: &mut Vec<usize>, out: &mut Vec<usize>) {
        if run.is_empty() {
            return;
        }
        let has_inline = run.iter().any(|&k| match &self.boxes[k].kind {
            BKind::Text(t) => !is_ws(t) || !self.boxes[k].style.white_space.collapses(),
            _ => self.inline_level(k),
        });
        if has_inline {
            let s = Rc::new(Style { ellipsis: st.ellipsis, ..(*Self::anon_style(st, Display::Block)).clone() });
            let a = self.push(None, s, BKind::Normal, std::mem::take(run));
            out.push(a);
        } else {
            out.extend(run.drain(..).filter(|&k| !matches!(self.boxes[k].kind, BKind::Text(_))));
        }
    }

    /// Puts rows and cells outside of a table into one of their own.
    fn wrap_cells(&mut self, st: &Rc<Style>, kids: Vec<usize>) -> Vec<usize> {
        let part = |b: &BoxNode| b.kind == BKind::Normal && !b.style.out_of_flow() && (b.style.display.rows() || b.style.display == Display::Cell);
        if !kids.iter().any(|&k| part(&self.boxes[k])) {
            return kids;
        }
        let mut out = Vec::new();
        let mut run: Vec<usize> = Vec::new();
        // Spaces between two cells belong to the table, those after the last one do not.
        let mut spaces: Vec<usize> = Vec::new();
        for k in kids {
            let b = &self.boxes[k];
            if part(b) {
                run.append(&mut spaces);
                run.push(k);
            } else if !run.is_empty() && matches!(&b.kind, BKind::Text(t) if is_ws(t)) {
                spaces.push(k);
            } else {
                self.wrap_run(st, Display::Table, &mut run, &mut out);
                out.append(&mut spaces);
                out.push(k);
            }
        }
        self.wrap_run(st, Display::Table, &mut run, &mut out);
        out.append(&mut spaces);
        out
    }

    fn wrap_table(&mut self, st: &Rc<Style>, kids: Vec<usize>, ok: fn(Display) -> bool) -> Vec<usize> {
        let mut out = Vec::new();
        let mut run: Vec<usize> = Vec::new();
        let inner = if st.display == Display::Row { Display::Cell } else { Display::Row };
        for k in kids {
            let b = &self.boxes[k];
            if matches!(&b.kind, BKind::Text(t) if is_ws(t)) {
                continue;
            }
            let text = matches!(b.kind, BKind::Text(_) | BKind::Br);
            if !text && b.style.out_of_flow() || (b.kind == BKind::Normal && ok(b.style.display)) {
                self.wrap_run(st, inner, &mut run, &mut out);
                out.push(k);
            } else {
                run.push(k);
            }
        }
        self.wrap_run(st, inner, &mut run, &mut out);
        out
    }
    fn wrap_run(&mut self, st: &Rc<Style>, d: Display, run: &mut Vec<usize>, out: &mut Vec<usize>) {
        if run.is_empty() {
            return;
        }
        let mut s = Self::anon_style(st, d);
        let kids = std::mem::take(run);
        let kids = self.fix_children(&mut s, kids);
        let a = self.push(None, s, BKind::Normal, kids);
        out.push(a);
    }

    /// The mark of a list item at the beginning of its text.
    fn inner_marker(&mut self, m: &str, st: &Style) -> usize {
        let mut ts = Self::anon_style(st, Display::Inline);
        let own = Style { white_space: crate::style::WhiteSpace::Pre, text_transform: TextTransform::None, deco: 0, ..(*ts).clone() };
        let em = st.font.size;
        let room = match st.list_type {
            ListType::Disc | ListType::Circle | ListType::Square => em + 1.0 + ((self.fonts.face(&st.font).metrics(em)[0].round() * 2.0 / 3.0).floor() + 1.0).div_euclid(2.0),
            ListType::Closed | ListType::Open => em * 1.06,
            _ => 0.0,
        };
        let text = if room > 0.0 { m.to_string() } else { format!("{m} ") };
        let mut kids = Vec::new();
        self.gen_text(&text, &Rc::new(own), None, &mut kids);
        if room > 0.0 {
            Rc::make_mut(&mut ts).margin[1] = Len::Px(room - self.fonts.measure(m, &st.font, 0.0));
        }
        self.push(None, ts, BKind::Normal, kids)
    }

    fn marker(&self, id: NodeId, t: ListType) -> String {
        match t {
            ListType::Disc => return "•".into(),
            ListType::Circle => return "◦".into(),
            ListType::Square => return "▪".into(),
            ListType::Closed => return "▸".into(),
            ListType::Open => return "▾".into(),
            _ => {}
        }
        let dom = self.dom;
        let mut n = 1i64;
        if let Some(p) = dom.parent(id) {
            n = dom.attr(p, "start").and_then(|s| s.parse().ok()).unwrap_or(1);
            for &c in dom.children(p) {
                if let Some(v) = dom.attr(c, "value").and_then(|v| v.parse().ok()) {
                    n = v;
                }
                if c == id {
                    break;
                }
                if dom.tag(c) == "li" {
                    n += 1;
                }
            }
        }
        let alpha = |mut n: i64, a: u8| {
            let mut s = String::new();
            while n > 0 {
                n -= 1;
                s.insert(0, (a + (n % 26) as u8) as char);
                n /= 26;
            }
            s
        };
        let roman = |mut n: i64| {
            let mut s = String::new();
            for (v, r) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
                while n >= v {
                    s.push_str(r);
                    n -= v;
                }
            }
            s
        };
        let s = match t {
            ListType::LowerAlpha => alpha(n, b'a'),
            ListType::UpperAlpha => alpha(n, b'A'),
            ListType::LowerRoman => roman(n),
            ListType::UpperRoman => roman(n).to_uppercase(),
            _ => n.to_string(),
        };
        format!("{s}.")
    }

    // ───────────────────────── sizing helpers ─────────────────────────

    /// Border + padding per side.
    fn edges(&self, s: &Style, cb_w: f32) -> [f32; 4] {
        std::array::from_fn(|i| s.border(i) + s.padding[i].or0(cb_w).max(0.0))
    }

    fn to_border_box(s: &Style, v: f32, pb: f32) -> f32 {
        if s.border_box { v.max(pb) } else { v + pb }
    }

    fn min_max_w(&self, id: usize, s: &Style, cb_w: f32, pb: f32) -> (f32, f32) {
        let f = |l: &Len| -> Option<f32> {
            match l {
                Len::MinContent => Some(self.intrinsic(id).0),
                Len::MaxContent => Some(self.intrinsic(id).1),
                Len::FitContent => {
                    let (a, b) = self.intrinsic(id);
                    Some(b.min(a.max(cb_w)))
                }
                _ => l.resolve(cb_w).map(|v| Self::to_border_box(s, v, pb)),
            }
        };
        (f(&s.min_width).unwrap_or(0.0).max(pb), f(&s.max_width).unwrap_or(f32::INFINITY))
    }

    fn min_max_h(s: &Style, cb_h: Option<f32>, pb: f32) -> (f32, f32) {
        let f = |l: &Len| l.resolve_opt(cb_h).map(|v| Self::to_border_box(s, v, pb));
        (f(&s.min_height).unwrap_or(0.0).max(pb), f(&s.max_height).unwrap_or(f32::INFINITY))
    }

    /// (min-content, max-content) border-box widths.
    fn intrinsic(&self, id: usize) -> (f32, f32) {
        let b = &self.boxes[id];
        if let Some(v) = b.intrinsic.get() {
            return v;
        }
        // Break pathological recursion.
        b.intrinsic.set(Some((0.0, 0.0)));
        let s = &b.style;
        let e = self.edges(s, 0.0);
        let pb = e[1] + e[3];
        let (mut lo, mut hi) = if let BKind::Leaf(k) = &b.kind {
            let (w, _) = self.leaf_size(id, k, Cons { cb_w: -1.0, cb_h: None, w: None, h: None, shrink: true, free: false, soft: false });
            // What shrinks with its container does not hold it open.
            if s.width.is_pct() || (s.max_width.is_pct() && matches!(k, Kind::Image | Kind::Video | Kind::Canvas | Kind::Svg)) { (pb, w) } else { (w, w) }
        } else {
            let (a, z) = self.content_intrinsic(id);
            (if s.width.is_pct() && self.text_area(id).is_some() { pb } else { a + pb }, z + pb)
        };
        if !matches!(b.kind, BKind::Leaf(_)) {
            if let Len::Px(w) = s.width {
                lo = Self::to_border_box(s, w, pb);
                hi = lo;
            }
        }
        if let (Some(r), Len::Auto, false) = (s.aspect, &s.width, matches!(b.kind, BKind::Leaf(_))) {
            // A height says how wide the box is.
            let wide = |l: &Len| if let Len::Px(h) = l { Some(Self::to_border_box(s, h * r, pb)) } else { None };
            if let Some(w) = wide(&s.height) {
                (lo, hi) = (w, w);
            }
            if let Some(w) = wide(&s.max_height) {
                (lo, hi) = (lo.min(w), hi.min(w));
            }
            if let Some(w) = wide(&s.min_height) {
                (lo, hi) = (lo.max(w), hi.max(w));
            }
        }
        if let Len::Px(m) = s.min_width {
            let m = Self::to_border_box(s, m, pb);
            lo = lo.max(m);
            hi = hi.max(m);
        }
        if let Len::Px(m) = s.max_width {
            let m = Self::to_border_box(s, m, pb);
            lo = lo.min(m);
            hi = hi.min(m);
        }
        b.intrinsic.set(Some((lo, hi)));
        (lo, hi)
    }

    fn outer_intrinsic(&self, id: usize) -> (f32, f32) {
        let (a, b) = self.intrinsic(id);
        let s = &self.boxes[id].style;
        let m = s.margin[1].or0(0.0) + s.margin[3].or0(0.0);
        ((a + m).max(0.0), (b + m).max(0.0))
    }

    /// How wide a box in a line or a float is with its margins.
    fn outer_width(&self, k: usize, (cw, ch): (f32, Option<f32>)) -> f32 {
        let s = &self.boxes[k].style;
        self.layout(k, Cons { cb_w: cw, cb_h: ch, w: None, h: None, shrink: true, free: false, soft: false }).w + s.margin[1].or0(cw) + s.margin[3].or0(cw)
    }

    fn content_intrinsic(&self, id: usize) -> (f32, f32) {
        if let Some(v) = self.boxes[id].raw.get() {
            return v;
        }
        let v = self.contents_width(id);
        self.boxes[id].raw.set(Some(v));
        v
    }

    fn contents_width(&self, id: usize) -> (f32, f32) {
        let s = &self.boxes[id].style;
        let (mut lo, mut hi) = self.plain_intrinsic(id);
        if in_columns(s) {
            let n = s.columns.unwrap_or(1).min(MAX_COLUMNS) as f32;
            let gaps = (n - 1.0) * if s.col_gap.is_auto() { s.font.size } else { s.col_gap.or0(0.0) };
            match s.col_width {
                Some(w) => (lo, hi) = (lo.max(w), hi.max(lo).max(w)),
                None => lo = lo * n + gaps,
            }
            hi = hi * n + gaps;
        }
        if let Some(k) = self.boxes[id].title {
            let (a, b) = self.outer_intrinsic(k);
            (lo, hi) = (lo.max(a), hi.max(b));
        }
        (lo, hi)
    }

    /// The same as if everything stood in one column.
    fn plain_intrinsic(&self, id: usize) -> (f32, f32) {
        if let Some((w, _)) = self.text_area(id) {
            return (w, w);
        }
        let b = &self.boxes[id];
        let s = &b.style;
        let flow: Vec<usize> = b.kids.iter().copied().filter(|&k| !self.boxes[k].style.out_of_flow() || matches!(self.boxes[k].kind, BKind::Text(_))).collect();
        match s.display {
            Display::Flex | Display::InlineFlex if s.flex_column && s.flex_wrap != FlexWrap::No && (matches!(s.height, Len::Px(_)) || matches!(s.max_height, Len::Px(_))) => {
                let e = self.edges(s, 0.0);
                let pb = e[0] + e[2];
                let wide = flow.iter().map(|&k| self.outer_intrinsic(k)).fold((0.0f32, 0.0f32), |a, b| (a.0.max(b.0), a.1.max(b.1)));
                let (_, hi) = Self::min_max_h(s, None, pb);
                let ch = s.height.resolve_opt(None).map(|h| (Self::to_border_box(s, h, pb).min(hi) - pb).max(0.0));
                let all = self.flex(id, wide.1, ch, 0.0, (hi - pb).max(0.0), true).h;
                (wide.0, all.max(wide.0))
            }
            Display::Flex | Display::InlineFlex => {
                let gap = s.col_gap.or0(0.0) * flow.len().saturating_sub(1) as f32;
                let v: Vec<(f32, f32)> = flow.iter().map(|&k| {
                    let ks = &self.boxes[k].style;
                    let Some(Len::Px(p)) = ks.flex_basis.as_ref().filter(|_| !s.flex_column) else { return self.outer_intrinsic(k) };
                    // The size it starts with is the most for an item that does not grow, and the least for one that does not shrink.
                    let e = self.edges(ks, 0.0);
                    let (base, (a, b)) = (Self::to_border_box(ks, *p, e[1] + e[3]), self.intrinsic(k));
                    let least = match &ks.min_width {
                        Len::Auto if ks.scroller() => 0.0,
                        Len::Auto => imin_content(self, k, a),
                        l => Self::to_border_box(ks, l.or0(0.0), e[1] + e[3]),
                    };
                    let most = if let Len::Px(m) = ks.max_width { Self::to_border_box(ks, m, e[1] + e[3]) } else { f32::INFINITY };
                    let m = ks.margin[1].or0(0.0) + ks.margin[3].or0(0.0);
                    let fit = |v: f32| {
                        let v = if ks.flex_grow == 0.0 { v.min(base) } else { v };
                        let v = if ks.flex_shrink == 0.0 { v.max(base) } else { v };
                        (v.min(most).max(least) + m).max(0.0)
                    };
                    // Several lines are as wide as an item wants to be without them.
                    (if s.flex_wrap == FlexWrap::No { fit(a) } else { self.outer_intrinsic(k).0 }, fit(b))
                }).collect();
                let maxf = |f: fn(&(f32, f32)) -> f32| v.iter().map(f).fold(0.0, f32::max);
                if s.flex_column {
                    (maxf(|x| x.0), maxf(|x| x.1))
                } else {
                    let sum: f32 = v.iter().map(|x| x.1).sum::<f32>() + gap;
                    let lo = if s.flex_wrap == FlexWrap::No { v.iter().map(|x| x.0).sum::<f32>() + gap } else { maxf(|x| x.0) };
                    (lo, sum.max(lo))
                }
            }
            Display::Grid | Display::InlineGrid => {
                let g = self.place_grid(id, &flow, 0.0, true);
                let (gap, needs) = (s.col_gap.or0(0.0), self.grid_col_needs(&g, s));
                let sum = |v: Vec<f32>| v.iter().sum::<f32>() + gap * v.len().saturating_sub(1) as f32;
                (sum(track_limits(&g.cols, &needs, None, gap).0), sum(size_tracks(&g.cols, &needs, Err((0.0, f32::INFINITY)), gap, false)))
            }
            Display::Table | Display::InlineTable => {
                let t = self.collect_table(id);
                let (lo, hi, _) = self.table_cols(&t);
                let sp = if s.border_collapse { 0.0 } else { s.border_spacing.0 * (lo.len() + 1) as f32 };
                (lo.iter().sum::<f32>() + sp, hi.iter().sum::<f32>() + sp)
            }
            _ => {
                if flow.iter().any(|&k| self.in_flow_block(k)) || flow.iter().all(|&k| self.boxes[k].style.float != Side::None && !self.inline_level(k)) {
                    let (mut lo, mut hi, mut fsum) = (0.0f32, 0.0f32, 0.0f32);
                    for &k in &flow {
                        let (a, b) = self.outer_intrinsic(k);
                        lo = lo.max(a);
                        if self.boxes[k].style.float != Side::None {
                            fsum += b;
                            hi = hi.max(fsum);
                        } else {
                            fsum = 0.0;
                            hi = hi.max(b);
                        }
                    }
                    return (lo, hi);
                }
                let segs = self.segments(&b.kids, s, None);
                let (mut lo, mut hi, mut x, mut fl) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                let mut trail = 0.0;
                for sg in &segs {
                    let atom_float = sg.toks.iter().filter_map(|t| if let Tok::Float(k) = t { Some(self.outer_intrinsic(*k)) } else { None });
                    for (a, b) in atom_float {
                        lo = lo.max(a);
                        fl += b;
                    }
                    lo = lo.max(if s.break_all && s.white_space.wraps() { sg.w.min(s.font.size) } else { sg.min_w + sg.hyphen });
                    x += sg.w;
                    trail = sg.space;
                    x += sg.space;
                    hi = hi.max(x - trail);
                    if sg.newline {
                        x = 0.0;
                    }
                }
                let _ = trail;
                hi += fl;
                (lo.min(hi.max(lo)), hi + 0.01)
            }
        }
    }

    // ───────────────────────── generic box layout ─────────────────────────

    fn layout(&self, id: usize, c: Cons) -> Rc<LBox> {
        if let Some((_, b)) = self.boxes[id].cache.borrow().iter().find(|(k, _)| *k == c) {
            return b.clone();
        }
        let r = self.layout_uncached(id, c);
        let mut cache = self.boxes[id].cache.borrow_mut();
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push((c, r.clone()));
        r
    }

    fn layout_uncached(&self, id: usize, c: Cons) -> Rc<LBox> {
        let mut fl = Floats::default();
        self.layout_in(id, c, &mut fl, 0.0, 0.0, true)
    }

    /// Used border-box width of a non-replaced box.
    fn used_width(&self, id: usize, c: &Cons, pb: f32) -> f32 {
        let s = &self.boxes[id].style;
        if let Some(w) = c.w {
            return w.max(pb);
        }
        let m = s.margin[1].or0(c.cb_w) + s.margin[3].or0(c.cb_w);
        let fit = |avail: f32| {
            let (lo, hi) = self.intrinsic(id);
            hi.min(lo.max(avail))
        };
        let avail = (c.cb_w - m).max(0.0);
        let w = match &s.width {
            Len::Auto => {
                if let (Some(r), Some(h)) = (s.aspect, s.height.resolve_opt(c.cb_h)) {
                    Self::to_border_box(s, h * r, pb)
                } else if c.shrink || matches!(s.display, Display::Table | Display::InlineTable) || self.fits(id) {
                    fit(avail)
                } else {
                    avail
                }
            }
            Len::MinContent => self.intrinsic(id).0,
            Len::MaxContent => self.intrinsic(id).1,
            Len::FitContent => fit(avail),
            l => Self::to_border_box(s, l.or0(c.cb_w), pb),
        };
        let (lo, hi) = self.min_max_w(id, s, c.cb_w, pb);
        let w = match s.aspect.filter(|_| s.width.is_auto() && (!s.max_height.is_auto() || !s.min_height.is_auto())) {
            // Limits of the height are limits of the width, too.
            Some(r) => {
                let wide = |l: &Len| l.resolve_opt(c.cb_h).map(|h| Self::to_border_box(s, h * r, pb));
                w.min(wide(&s.max_height).unwrap_or(f32::INFINITY)).max(wide(&s.min_height).unwrap_or(0.0))
            }
            None => w,
        };
        let w = w.min(hi).max(lo);
        if matches!(s.display, Display::Table | Display::InlineTable) && !s.table_fixed { w.max(self.intrinsic_auto_min(id)) } else { w }
    }

    /// Whether a box is only as wide as it needs to be even where others fill the line.
    fn fits(&self, id: usize) -> bool {
        let b = &self.boxes[id];
        b.part.is_none() && b.node.is_some_and(|n| matches!(self.dom.tag(n), "button" | "textarea" | "input"))
    }
    /// The size of the contents of a `<textarea>`, which has nothing to do with its text.
    fn text_area(&self, id: usize) -> Option<(f32, f32)> {
        let b = &self.boxes[id];
        let e = b.node.and_then(|n| self.dom.el(n)).filter(|e| e.tag == "textarea")?;
        let count = |name: &str, or: u32| e.attr(name).and_then(|v| v.trim().parse::<u32>().ok()).filter(|n| *n > 0).unwrap_or(or).min(10_000) as f32;
        let (s, face) = (&b.style, self.fonts.face(&b.style.font));
        let line = s.line_px().unwrap_or_else(|| face.line(s.font.size));
        // There is always room for the scroll bar.
        let bar = if matches!(s.overflow_y, Overflow::Auto | Overflow::Scroll) { 15.0 } else { 0.0 };
        Some(((count("cols", 20) * face.average(s.font.size)).ceil() + bar, count("rows", 2) * line))
    }

    /// Tables never shrink below their content's min width.
    fn intrinsic_auto_min(&self, id: usize) -> f32 {
        let s = &self.boxes[id].style;
        let e = self.edges(s, 0.0);
        self.content_intrinsic(id).0 + e[1] + e[3]
    }

    fn bfc_root(&self, s: &Style) -> bool {
        s.scroller() || s.out_of_flow() || s.float != Side::None || in_columns(s) || !matches!(s.display, Display::Block | Display::ListItem)
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_in(&self, id: usize, c: Cons, fl: &mut Floats, ox: f32, oy: f32, bfc: bool) -> Rc<LBox> {
        let b = &self.boxes[id];
        let s = &b.style;
        if let BKind::Leaf(k) = &b.kind {
            return self.layout_leaf(id, k, c);
        }
        let mut e = self.edges(s, c.cb_w);
        let (pbw, mut pbh) = (e[1] + e[3], e[0] + e[2]);
        let w = self.used_width(id, &c, pbw);
        let cw = (w - pbw).max(0.0);
        let (minh, maxh) = Self::min_max_h(s, c.cb_h, pbh);
        let mut def_h = c.h.or_else(|| s.height.resolve_opt(c.cb_h).filter(|_| !c.free).map(|h| Self::to_border_box(s, h, pbh)));
        if def_h.is_none() {
            if let Some(r) = s.aspect {
                let base = if s.border_box { w } else { cw };
                def_h = Some(Self::to_border_box(s, base / r, pbh));
            }
        }
        let def_h = def_h.or_else(|| Some(self.text_area(id)?.1 + pbh));
        let def_h = def_h.map(|h| if c.h.is_some() { h.max(pbh) } else { h.min(maxh).max(minh) });
        let title = b.title.map(|k| self.title(k, cw, &e, s.border(0)));
        let mut def_h = def_h;
        if let Some((_, rim)) = &title {
            e[0] += rim.more;
            pbh += rim.more;
            def_h = def_h.map(|h| h.max(pbh));
        }
        let (mut ch, mut minh, mut maxh) = (def_h.map(|h| (h - pbh).max(0.0)), minh, maxh);
        if let (Some(h), true) = (def_h, c.soft && !matches!(s.display, Display::Table | Display::InlineTable)) {
            (ch, minh, maxh) = (None, h, h);
        }

        let mut inner = match s.display {
            Display::Flex | Display::InlineFlex => self.flex(id, cw, ch, (minh - pbh).max(0.0), (maxh - pbh).max(0.0), false),
            Display::Grid | Display::InlineGrid => self.grid(id, cw, ch, (minh - pbh).max(0.0), (maxh - pbh).max(0.0)),
            Display::Table | Display::InlineTable => self.table(id, cw, ch.or(Some(minh - pbh).filter(|h| *h > 0.0)), ch.is_some()),
            _ => {
                let mut own = Floats::default();
                if in_columns(s) {
                    self.columns(id, cw, ch, maxh - pbh)
                } else {
                    let (f, x, y) = if bfc { (&mut own, 0.0, 0.0) } else { (fl, ox + e[3], oy + e[0]) };
                    let can_top = !bfc && e[0] == 0.0;
                    let can_bot = !bfc && e[2] == 0.0 && def_h.is_none() && minh <= pbh;
                    let mut r = self.flow(id, &b.kids, cw, ch, f, x, y, can_top, can_bot);
                    if bfc {
                        r.h = r.h.max(own.clear(Side::Both));
                    }
                    r
                }
            }
        };

        if b.marker.is_some() && inner.baseline.is_none() {
            // The mark of a list item without a line stands on one of its own.
            let (up, down) = self.strut(s);
            (inner.h, inner.empty) = (inner.h.max(up + down), false);
        }
        let mut h = def_h.unwrap_or_else(|| (inner.h + pbh).min(maxh).max(minh).max(if title.is_some() { pbh } else { 0.0 }));
        // Tables are never lower than their rows.
        if s.aspect.is_some() && c.h.is_none() && s.height.is_auto() && !s.scroller() || matches!(s.display, Display::Table | Display::InlineTable) {
            h = h.max(inner.h + pbh);
        }
        let is_button = b.node.is_some_and(|n| self.dom.tag(n) == "button");
        let vshift = if is_button && !matches!(s.display, Display::Flex | Display::Grid | Display::InlineFlex | Display::InlineGrid) {
            ((h - pbh - inner.h) * 0.5).max(0.0)
        } else {
            0.0
        };

        // An empty button stands on the line with the end of its contents.
        let blank = is_button.then_some(h - e[2]);
        let (dx, dy) = (e[3], e[0] + vshift);
        for ch in &mut inner.children {
            ch.x += dx;
            ch.y += dy;
        }
        for t in &mut inner.texts {
            t.x += dx;
            t.y += dy;
        }
        if matches!(s.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) {
            // Boxes out of the flow stand where they would as the only item.
            let grid = matches!(s.display, Display::Grid | Display::InlineGrid);
            for &k in b.kids.iter().filter(|&&k| self.boxes[k].style.out_of_flow()) {
                let ks = &self.boxes[k].style;
                let own = |a: Align, items: Align| if a == Align::Auto { items } else { a };
                let cross = own(ks.align_self, s.align_items);
                let (ax, ay) = if grid { (own(ks.justify_self, s.justify_items), cross) } else if s.flex_column { (cross, s.justify_content) } else { (s.justify_content, cross) };
                let part = |a: Align| match a {
                    Align::Center | Align::Around | Align::Evenly => 0.5,
                    Align::End => 1.0,
                    _ => 0.0,
                };
                // Reversed containers start at the other end.
                let main = |a: Align| if s.flex_reverse && !grid { 1.0 - part(a) } else { part(a) };
                let (ax, ay) = if s.flex_column { (part(ax), main(ay)) } else { (main(ax), part(ay)) };
                inner.pending.push(Pending { id: k, x: 0.0, y: 0.0, al: [ax, w - e[1] - e[3], ay, h - e[0] - e[2]] });
            }
        }
        for p in &mut inner.pending {
            p.x += dx;
            p.y += dy;
        }
        let rim = title.map(|(c, rim)| {
            inner.pending.extend(c.b.pending.iter().map(|p| Pending { x: p.x + c.x, y: p.y + c.y, ..*p }));
            inner.children.insert(0, c);
            inner.lines.iter_mut().for_each(|l| l.kids += 1);
            inner.empty = false;
            rim
        });
        if let Some(m) = &b.marker {
            let base = dy + inner.baseline.unwrap_or_else(|| self.strut(s).0);
            let mw = self.fonts.measure(m, &s.font, 0.0);
            let gap = if m.ends_with('.') { s.font.size * 0.3 } else { s.font.size * 0.5 };
            inner.texts.push(TextFrag { x: dx - mw - gap, y: base, w: mw, text: m.as_str().into(), style: Rc::new(Style { deco: 0, ..(*Self::anon_style(s, Display::Inline)).clone() }), node: None, end: End::Text });
            inner.empty = false;
        }

        let own_t = Margin::of(s.margin[0].or0(c.cb_w));
        let own_b = Margin::of(s.margin[2].or0(c.cb_w));
        let through = inner.empty && h == 0.0 && pbh == 0.0 && !bfc;
        let mut mt = if inner.collapse_top { own_t.join(inner.mt) } else { own_t };
        let mut mb = if inner.collapse_bottom { own_b.join(inner.mb) } else { own_b };
        if through {
            mt = mt.join(mb).join(inner.mt).join(inner.mb);
            mb = mt;
        }
        let flow = if s.scroller() || id + 1 == self.boxes.len() { self.flow_end(&inner, s, cw, ch, (dx, dy), (w, h), &e) } else { (0.0, 0.0) };
        let (style, first_frag, last_frag) = b.part.clone().unwrap_or_else(|| (s.clone(), true, true));
        let mut out = LBox {
            node: b.node,
            style,
            kind: Kind::Box,
            w,
            h,
            used: inner.h + pbh,
            children: inner.children,
            texts: inner.texts,
            ext: (w, h),
            flow,
            baseline: inner.baseline.map(|v| v + dy).or(blank),
            last_baseline: inner.last_baseline.map(|v| v + dy).or(blank),
            pending: inner.pending,
            mt,
            mb,
            through,
            first_frag,
            last_frag,
            cut: (0.0, 0.0),
            seq: b.seq,
            control: b.cols && b.node.is_some_and(|n| matches!(self.dom.tag(n), "button" | "textarea" | "select" | "input")),
            rim,
            lines: (b.cols && !inner.lines.is_empty()).then(|| inner.lines.iter().map(|l| Line { y: l.y + dy, ..*l }).collect()),
        };
        if s.abs_container() {
            let (bt, bl) = (s.border(0) + rim.map_or(0.0, |r| r.more), s.border(3));
            let (pw, ph) = (w - bl - s.border(1), h - bt - s.border(2));
            self.resolve_pending(&mut out, pw, ph, bl, bt, s.moved());
        } else {
            Self::set_extent(&mut out);
        }
        Rc::new(out)
    }

    /// Where the contents of a box that clips end, with the padding and the border behind them.
    fn flow_end(&self, inner: &Inner, s: &Style, cw: f32, ch: Option<f32>, (dx, dy): (f32, f32), (w, h): (f32, f32), e: &[f32; 4]) -> (f32, f32) {
        let (right, below) = (w - e[1], h - e[2]);
        let (mut r, mut b) = (0.0f32, 0.0f32);
        if let Some((x, y)) = inner.tracks {
            (r, b) = (x + dx, y + dy);
        } else {
            for c in &inner.children {
                let cs = &c.b.style;
                let (rx, ry) = Self::rel_offset(cs, cw, ch);
                r = r.max(c.x - rx + c.b.w + cs.margin[1].or0(cw));
                b = b.max(c.y - ry + c.b.h + cs.margin[2].or0(cw));
            }
            for t in &inner.texts {
                let mut x = t.x + t.w;
                // Spaces hang behind the end of a line.
                if x > right && t.style.white_space.wraps() {
                    let end = &t.text[t.text.trim_end_matches(' ').len()..];
                    x -= if end.is_empty() { 0.0 } else { self.fonts.measure(end, &t.style.font, t.style.letter_spacing) };
                }
                r = r.max(x);
            }
            if !matches!(s.display, Display::Flex | Display::InlineFlex) {
                b = inner.h + dy;
            }
        }
        // Sums of widths are not exact.
        (if r > right + 0.1 { r + e[1] } else { 0.0 }, if b > below + 0.01 { b + e[2] } else { 0.0 })
    }

    fn set_extent(b: &mut LBox) {
        let (r, btm) = b.reach();
        b.ext = if b.style.scroller() {
            let far = |a: f32, b: f32| if a > b + 0.01 { a } else { b };
            (far((r + b.style.border(1)).max(b.flow.0), b.w), far((btm + b.style.border(2)).max(b.flow.1), b.h))
        } else {
            (r.max(b.w), btm.max(b.h))
        };
    }

    fn resolve_pending(&self, out: &mut LBox, cbw: f32, cbh: f32, px: f32, py: f32, take_fixed: bool) {
        let mut list = std::mem::take(&mut out.pending);
        let mut keep = Vec::new();
        while !list.is_empty() {
            for p in std::mem::take(&mut list) {
                let fixed = self.boxes[p.id].style.position == Position::Fixed;
                if fixed && !take_fixed {
                    keep.push(p);
                    continue;
                }
                let (w, h) = if fixed && out.node.is_none() { (self.vw, self.vh) } else { (cbw, cbh) };
                let (mut x, mut y, b) = self.layout_abs(p.id, w, h, p.x - px, p.y - py);
                let ps = &self.boxes[p.id].style;
                let outer = |a: usize, z: usize| ps.margin[a].or0(w) + ps.margin[z].or0(w);
                if ps.inset[1].is_auto() && ps.inset[3].is_auto() {
                    x += p.al[0] * (p.al[1] - b.w - outer(1, 3));
                }
                if ps.inset[0].is_auto() && ps.inset[2].is_auto() {
                    y += p.al[2] * (p.al[3] - b.h - outer(0, 2));
                }
                let (x, y) = (x + px, y + py);
                list.extend(b.pending.iter().map(|q| Pending { x: q.x + x, y: q.y + y, ..*q }));
                let over = self.over(p.id, out);
                out.children.push(Child { x, y, b, at: out.texts.len(), over, down: 0.0 });
            }
        }
        out.pending = keep;
        Self::set_extent(out);
    }

    /// Absolutely positioned box; returns its offset within the containing block.
    fn layout_abs(&self, id: usize, cbw: f32, cbh: f32, sx: f32, sy: f32) -> (f32, f32, Rc<LBox>) {
        let s = &self.boxes[id].style;
        let e = self.edges(s, cbw);
        let ins: [Option<f32>; 4] = [
            s.inset[0].resolve(cbh),
            s.inset[1].resolve(cbw),
            s.inset[2].resolve(cbh),
            s.inset[3].resolve(cbw),
        ];
        let m: [Option<f32>; 4] = std::array::from_fn(|i| s.margin[i].resolve(cbw));
        let mh = m[1].unwrap_or(0.0) + m[3].unwrap_or(0.0);
        let mv = m[0].unwrap_or(0.0) + m[2].unwrap_or(0.0);
        let leaf = matches!(self.boxes[id].kind, BKind::Leaf(_));
        let mut c = Cons { cb_w: cbw, cb_h: Some(cbh), w: None, h: None, shrink: true, free: false, soft: false };
        let is_table = matches!(s.display, Display::Table);
        if !leaf && s.width.is_auto() && !(s.aspect.is_some() && !s.height.is_auto()) {
            let (lo, hi) = self.min_max_w(id, s, cbw, e[1] + e[3]);
            if let (Some(l), Some(r), false) = (ins[3], ins[1], is_table) {
                c.w = Some((cbw - l - r - mh).max(0.0).min(hi).max(lo));
            } else {
                let avail = cbw - ins[3].or(ins[1]).unwrap_or(if self.boxes[id].style.orig_inline { 0.0 } else { sx.max(0.0) }) - mh;
                let (a, b) = self.intrinsic(id);
                c.w = Some(b.min(a.max(avail)).min(hi).max(lo));
            }
        }
        if !leaf && s.height.is_auto() && s.aspect.is_none() {
            if let (Some(t), Some(b)) = (ins[0], ins[2]) {
                let (lo, hi) = Self::min_max_h(s, Some(cbh), e[0] + e[2]);
                c.h = Some((cbh - t - b - mv).max(0.0).min(hi).max(lo));
            }
        }
        let b = self.layout(id, c);
        let axis = |lo: Option<f32>, hi: Option<f32>, ml: Option<f32>, mr: Option<f32>, size: f32, cb: f32, st: f32| -> f32 {
            match (lo, hi) {
                (Some(l), Some(r)) => {
                    let free = cb - l - r - size - ml.unwrap_or(0.0) - mr.unwrap_or(0.0);
                    match (ml, mr) {
                        (None, None) => l + (free * 0.5).max(0.0),
                        (None, Some(_)) => l + free,
                        _ => l + ml.unwrap_or(0.0),
                    }
                }
                (Some(l), None) => l + ml.unwrap_or(0.0),
                (None, Some(r)) => cb - r - size - mr.unwrap_or(0.0),
                _ => st + ml.unwrap_or(0.0),
            }
        };
        let x = axis(ins[3], ins[1], m[3], m[1], b.w, cbw, sx);
        let y = axis(ins[0], ins[2], m[0], m[2], b.h, cbh, sy);
        (x, y, b)
    }

    /// Offset applied by `position: relative` (sticky is resolved while painting).
    fn rel_offset(s: &Style, cbw: f32, cbh: Option<f32>) -> (f32, f32) {
        if s.position != Position::Relative {
            return (0.0, 0.0);
        }
        let x = s.inset[3].resolve(cbw).or_else(|| s.inset[1].resolve(cbw).map(|v| -v)).unwrap_or(0.0);
        let y = s.inset[0].resolve_opt(cbh).or_else(|| s.inset[2].resolve_opt(cbh).map(|v| -v)).unwrap_or(0.0);
        (x, y)
    }

    // ───────────────────────── replaced / leaf boxes ─────────────────────────

    /// Natural (width, height, ratio) of replaced content.
    fn natural(&self, id: usize, k: &Kind) -> (Option<f32>, Option<f32>, Option<f32>) {
        let Some(n) = self.boxes[id].node else { return (None, None, None) };
        let e = self.dom.el(n).unwrap();
        let num = |a: &str| e.attr(a).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
        match k {
            Kind::Image => {
                let src = crate::page::image_src(self.dom, n, self.vw);
                if let Some((w, h)) = src.and_then(|s| (self.images)(&s)) {
                    let r = if h > 0.0 { Some(w / h) } else { None };
                    return (Some(w), Some(h), r);
                }
                let r = match (num("width"), num("height")) {
                    (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
                    _ => None,
                };
                (Some(0.0), Some(0.0), r)
            }
            Kind::Svg => {
                let vb = e.attr_ci("viewBox").map(|v| v.split([' ', ',']).filter_map(|x| x.trim().parse::<f32>().ok()).collect::<Vec<_>>());
                let r = vb.filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).map(|v| v[2] / v[3]);
                let em = self.boxes[id].style.font.size;
                let size = |a: &str| {
                    let v = e.attr_ci(a)?.trim();
                    match v.strip_suffix("em") {
                        Some(v) => v.parse::<f32>().ok().map(|x| x * em),
                        None => v.trim_end_matches("px").parse().ok(),
                    }
                };
                match (size("width"), size("height")) {
                    (Some(w), Some(h)) if w > 0.0 && h > 0.0 => (Some(w), Some(h), Some(w / h)),
                    (w, h) => (w, h, r),
                }
            }
            Kind::Canvas => {
                let (w, h) = (num("width").unwrap_or(300.0), num("height").unwrap_or(150.0));
                (Some(w), Some(h), Some(w / h.max(1.0)))
            }
            _ => (Some(300.0), Some(150.0), None),
        }
    }

    /// Border-box size of a leaf.
    fn leaf_size(&self, id: usize, k: &Kind, c: Cons) -> (f32, f32) {
        let s = &self.boxes[id].style;
        let e = self.edges(s, c.cb_w);
        let (pw, ph) = (e[1] + e[3], e[0] + e[2]);
        let (lo_w, hi_w) = {
            let f = |l: &Len| l.resolve(c.cb_w).map(|v| Self::to_border_box(s, v, pw));
            let hi = if c.cb_w < 0.0 && s.max_width.is_pct() { None } else { f(&s.max_width) };
            (f(&s.min_width).unwrap_or(0.0).max(pw), hi.unwrap_or(f32::INFINITY))
        };
        let (lo_h, hi_h) = Self::min_max_h(s, c.cb_h, ph);
        let spec_w = c.w.or_else(|| match &s.width {
            l if l.is_pct() && c.cb_w < 0.0 => None,
            l => l.resolve(c.cb_w).map(|v| Self::to_border_box(s, v, pw)),
        });
        let spec_h = c.h.or_else(|| s.height.resolve_opt(c.cb_h).filter(|_| !c.free).map(|v| Self::to_border_box(s, v, ph)));
        match k {
            Kind::Checkbox => (spec_w.unwrap_or(13.0).min(hi_w).max(lo_w), spec_h.unwrap_or(13.0).min(hi_h).max(lo_h)),
            Kind::TextField | Kind::Select => {
                let n = self.boxes[id].node.unwrap();
                let el = self.dom.el(n).unwrap();
                let cw = if *k == Kind::Select {
                    let inner = select_padding(s);
                    self.dom.options(n).iter().map(|&o| self.fonts.measure(&self.dom.option_value_text(o), &s.font, s.letter_spacing)).fold(0.0, f32::max).ceil() + inner[1] + inner[3]
                } else {
                    match el.attr("type").unwrap_or("text").to_ascii_lowercase().as_str() {
                        t @ ("submit" | "button" | "reset") => self.fonts.measure(&button_label(el, t), &s.font, s.letter_spacing),
                        "range" => 129.0,
                        "color" => 6.0,
                        "file" => 245.0,
                        "date" => 108.0,
                        "month" | "week" => 121.0,
                        "time" => 66.0,
                        _ => self.fonts.face(&s.font).field(s.font.size, el.attr("size").and_then(|v| v.trim().parse::<u16>().ok()).filter(|v| *v > 0).unwrap_or(20) as f32),
                    }
                };
                let w = spec_w.unwrap_or(cw + pw).min(hi_w).max(lo_w);
                let tall = if *k == Kind::Select {
                    let ([up, down, _], inner) = (self.fonts.face(&s.font).metrics(s.font.size), select_padding(s));
                    // Only the look of the system ignores the height of lines.
                    s.line_px().filter(|_| s.appearance_none).unwrap_or(up + down) + inner[0] + inner[2]
                } else {
                    self.line_height(s)
                };
                let tall = if el.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("range")) { 16.0 } else { tall };
                let h = spec_h.unwrap_or(tall + ph).min(hi_h).max(lo_h);
                (w, h)
            }
            _ => {
                let (nw, nh, nr) = self.natural(id, k);
                let ratio = if matches!(k, Kind::Image) { nr.or(s.aspect) } else { s.aspect.or(nr) };
                let (cw, ch);
                match (spec_w, spec_h) {
                    (Some(w), Some(h)) => return (if c.w.is_some() { w } else { w.min(hi_w).max(lo_w) }, if c.h.is_some() { h } else { h.min(hi_h).max(lo_h) }),
                    (Some(w), None) => {
                        let w = if c.w.is_some() { w } else { w.min(hi_w).max(lo_w) };
                        let h = ratio.map(|r| (w - pw) / r).or(nh).unwrap_or(150.0) + ph;
                        return (w, h.min(hi_h).max(lo_h));
                    }
                    (None, Some(h)) => {
                        let h = if c.h.is_some() { h } else { h.min(hi_h).max(lo_h) };
                        let w = ratio.map(|r| (h - ph) * r).or(nw).unwrap_or(300.0) + pw;
                        return (w.min(hi_w).max(lo_w), h);
                    }
                    _ => {
                        cw = nw.unwrap_or(if ratio.is_some() && c.cb_w > 0.0 && !c.shrink { c.cb_w - pw } else { 300.0f32.min(if c.cb_w >= 0.0 { c.cb_w } else { 300.0 }) });
                        ch = nh.unwrap_or(ratio.map(|r| cw / r).unwrap_or(150.0));
                    }
                }
                let (mut w, mut h) = (cw + pw, ch + ph);
                // Constrained natural size keeps its ratio.
                if w > hi_w {
                    w = hi_w;
                    if let Some(r) = ratio {
                        h = (w - pw) / r + ph;
                    }
                }
                if h > hi_h {
                    h = hi_h;
                    if let Some(r) = ratio {
                        w = ((h - ph) * r + pw).min(hi_w);
                    }
                }
                if w < lo_w {
                    w = lo_w;
                    if let Some(r) = ratio {
                        h = ((w - pw) / r + ph).min(hi_h);
                    }
                }
                (w, h.max(lo_h))
            }
        }
    }

    fn layout_leaf(&self, id: usize, k: &Kind, c: Cons) -> Rc<LBox> {
        let b = &self.boxes[id];
        let s = &b.style;
        let (w, h) = self.leaf_size(id, k, c);
        let mut texts = Vec::new();
        let mut baseline = (*k == Kind::Checkbox).then_some(h);
        if matches!(k, Kind::TextField | Kind::Select) {
            let n = b.node.unwrap();
            let el = self.dom.el(n).unwrap();
            let mut e = self.edges(s, c.cb_w);
            if *k == Kind::Select {
                let inner = select_padding(s);
                e = std::array::from_fn(|i| e[i] + inner[i]);
            }
            let ty = el.attr("type").unwrap_or("text").to_ascii_lowercase();
            let (text, st, center) = if *k == Kind::Select {
                (self.dom.selected_option(n).map(|o| self.dom.option_value_text(o)).unwrap_or_default(), s.clone(), false)
            } else {
                match ty.as_str() {
                    "submit" | "button" | "reset" => (button_label(el, &ty), s.clone(), true),
                    "range" | "color" => (String::new(), s.clone(), false),
                    "file" => ("Dosya seç".into(), s.clone(), false),
                    _ => {
                        let v = self.dom.value_of(n);
                        if v.is_empty() {
                            (el.attr("placeholder").unwrap_or("").to_string(), self.placeholder_style(n, s), false)
                        } else if ty == "password" {
                            ("•".repeat(v.chars().count()), s.clone(), false)
                        } else {
                            (v, s.clone(), false)
                        }
                    }
                }
            };
            let [up, down, _] = self.fonts.face(&s.font).metrics(s.font.size);
            let ih = h - e[0] - e[2];
            let base = e[0] + (ih - up - down) * 0.5 + up;
            baseline = Some(match ty.as_str() {
                "range" => h,
                "color" => h - 6.0,
                _ => base,
            });
            if !text.is_empty() {
                let tw = self.fonts.measure(&text, &st.font, st.letter_spacing);
                let avail = w - e[1] - e[3];
                let ti = st.text_indent.or0(avail);
                let side = match st.text_align {
                    TextAlign::Center => 0.5,
                    TextAlign::Right | TextAlign::End if *k == Kind::TextField && !center => 1.0,
                    _ => if center { 0.5 } else { 0.0 },
                };
                let x = e[3] + ti + (avail - tw - ti).max(0.0) * side;
                texts.push(TextFrag { x, y: base, w: tw, text: text.into(), style: st, node: None, end: End::Text });
            }
        }
        Rc::new(LBox {
            kind: k.clone(),
            texts,
            baseline,
            last_baseline: baseline,
            mt: Margin::of(s.margin[0].or0(c.cb_w)),
            mb: Margin::of(s.margin[2].or0(c.cb_w)),
            ..LBox::bare(b.node, s.clone(), w, h, b.seq)
        })
    }

    fn line_height(&self, s: &Style) -> f32 {
        s.line_px().unwrap_or_else(|| self.fonts.face(&s.font).line(s.font.size))
    }

    /// How far a line of text of this style reaches up and down from its baseline.
    fn strut(&self, s: &Style) -> (f32, f32) {
        let [up, down, _] = self.fonts.face(&s.font).metrics(s.font.size);
        let lh = self.line_height(s);
        let up = up + ((lh - up - down) * 0.5).floor();
        (up, lh - up)
    }

    // ───────────────────────── block flow ─────────────────────────

    /// Collapsed top margin a child will expose, computed before laying it out.
    fn peek_mt(&self, id: usize, cb_w: f32) -> Margin {
        let b = &self.boxes[id];
        let mut m = Margin::of(b.style.margin[0].or0(cb_w));
        if b.kind != BKind::Normal || self.bfc_root(&b.style) || self.fits(id) || self.edges(&b.style, cb_w)[0] != 0.0 {
            return m;
        }
        if let Some(&k) = b.kids.iter().find(|&&k| self.in_flow_block(k) || self.inline_level(k)) {
            if self.in_flow_block(k) && self.boxes[k].style.clear == Side::None {
                m = m.join(self.peek_mt(k, cb_w));
            }
        }
        m
    }

    #[allow(clippy::too_many_arguments)]
    fn flow(&self, id: usize, kids: &[usize], cw: f32, ch: Option<f32>, fl: &mut Floats, ox: f32, oy: f32, can_top: bool, can_bot: bool) -> Inner {
        let b = &self.boxes[id];
        let s = &b.style;
        if !kids.iter().any(|&k| self.in_flow_block(k)) {
            return self.inline(kids, s, cw, ch, fl, ox, oy, b.cols || in_columns(s));
        }
        let mut out = Inner { empty: true, ..Default::default() };
        let mut y = 0.0f32;
        let mut mg = Margin::default();
        let mut at_top = can_top;
        for &k in kids {
            let kb = &self.boxes[k];
            let ks = &kb.style;
            if ks.out_of_flow() {
                let yy = y + if at_top { 0.0 } else { mg.get() };
                out.pending.push(Pending { id: k, x: 0.0, y: yy, al: [own_side(ks, s).unwrap_or(0.0), cw, 0.0, 0.0] });
                continue;
            }
            if ks.float != Side::None {
                let yy = y + if at_top { 0.0 } else { mg.get() };
                self.place_float(k, cw, ch, fl, ox, oy, yy, &mut out);
                continue;
            }
            let pm = self.peek_mt(k, cw);
            let joined = mg.join(pm);
            let mut top = if at_top { y } else { y + joined.get() };
            let mut cleared = false;
            if ks.clear != Side::None {
                let cy = fl.clear(ks.clear) - oy;
                if cy > top {
                    top = cy;
                    cleared = true;
                }
            }
            let new_bfc = kb.kind != BKind::Normal || self.bfc_root(ks) || self.fits(k);
            let e_ml = ks.margin[3].resolve(cw);
            let e_mr = ks.margin[1].resolve(cw);
            let mut x = e_ml.unwrap_or(0.0);
            let mut avail = cw;
            let side = own_side(ks, s);
            // Where the free room puts a box that is not as wide as it could be.
            let moved = |room: f32, side: f32| {
                let free = room - e_ml.unwrap_or(0.0) - e_mr.unwrap_or(0.0);
                match (e_ml, e_mr) {
                    _ if free <= 0.0 => free * side,
                    (Some(_), Some(_)) => free * side,
                    (None, None) => free * 0.5,
                    (None, _) => free,
                    _ => 0.0,
                }
            };
            let lb;
            let floats = fl.list.len();
            if new_bfc {
                // A new formatting context sits beside floats, never under them.
                let mut wide = None;
                if !fl.list.is_empty() {
                    let (ml, mr) = (e_ml.unwrap_or(0.0), e_mr.unwrap_or(0.0));
                    let table = matches!(ks.display, Display::Table | Display::InlineTable);
                    let normal = kb.kind == BKind::Normal;
                    let own = Cons { cb_w: cw, cb_h: ch, w: None, h: None, shrink: false, free: false, soft: false };
                    // It tries one free rectangle after the other, from the top edge to the next float below.
                    let (from, mut deep) = (top, 1.0);
                    loop {
                        let (l, r) = fl.band(oy + top, deep, ox, ox + cw);
                        if l <= ox && r >= ox + cw {
                            break;
                        }
                        let end = fl.next_top(oy + top + deep - 1.0, (l, r)).map(|e| e - oy - top);
                        let left = (l - ox).max(ml);
                        let room = ((r - ox).min(cw - mr) - left).max(0.0);
                        // What says nothing about its width takes what there is.
                        let (need, w) = if !normal {
                            (self.layout(k, own).w, None)
                        } else if !ks.width.is_auto() || ks.aspect.is_some() || self.fits(k) {
                            (self.used_width(k, &own, 0.0), None)
                        } else if table || side.is_some() {
                            let (lo, hi) = self.intrinsic(k);
                            (lo, Some(hi.min(room.max(lo))))
                        } else {
                            let e = self.edges(ks, cw);
                            let (lo, hi) = self.min_max_w(k, ks, cw, e[1] + e[3]);
                            let w = room.max(0.0).min(hi).max(lo);
                            (w, Some(w))
                        };
                        // Margins that pull it out need some room to do so.
                        let low = |h: f32| self.layout(k, Cons { w, shrink: side.is_some(), ..own }).h <= h + 0.02;
                        if left + need <= r - ox + 0.5 && need <= room + 0.5 && r - l >= -(ml + mr) && end.is_none_or(low) {
                            (x, avail, wide) = (left, room + ml + mr, w);
                            break;
                        }
                        // A narrower one that reaches further down, or the next one below.
                        if let Some(e) = end.filter(|e| { let (l, r) = fl.band(oy + top, e + 1.0, ox, ox + cw); l <= r }) {
                            deep = e + 1.0;
                            continue;
                        }
                        match fl.next_edge(oy + top) {
                            Some(n) => (top, deep) = (n - oy, 1.0),
                            None => break,
                        }
                    }
                    // The margins above it no longer touch those of the parent.
                    cleared |= at_top && top > from;
                }
                let c = Cons { cb_w: cw, cb_h: ch, w: wide, h: None, shrink: side.is_some(), free: false, soft: false };
                lb = self.layout(k, c);
            } else {
                let c = Cons { cb_w: cw, cb_h: ch, w: None, h: None, shrink: side.is_some(), free: false, soft: false };
                // Its lines have to know where the box really is, because of the floats beside it.
                let to = side.map_or(0.0, |v| moved(avail - self.used_width(k, &c, 0.0), v));
                lb = self.layout_in(k, c, fl, ox + x + to, oy + top, false);
            }
            // Horizontal auto margins.
            let free = avail - lb.w - e_ml.unwrap_or(0.0) - e_mr.unwrap_or(0.0);
            if let (Some(side), true) = (side, free <= 0.0 || e_ml.is_some() && e_mr.is_some()) {
                x += free * side;
            } else if free > 0.0 {
                match (e_ml, e_mr) {
                    (None, None) => x += free * 0.5,
                    (None, Some(_)) => x += free,
                    _ if s.text_align == TextAlign::BlockCenter && lb.w < avail => x += free * 0.5,
                    _ if s.text_align == TextAlign::BlockRight && lb.w < avail => x += free,
                    _ => {}
                }
            }
            let (rx, ry) = Self::rel_offset(ks, cw, ch);
            if lb.through && !cleared {
                // Empty block: its margins merge with the surrounding ones.
                mg = mg.join(lb.mt);
                if !lb.children.is_empty() || lb.node.is_some() || !lb.pending.is_empty() {
                    let yy = if at_top { y } else { y + mg.get() };
                    out.add(x + rx, yy + ry, lb);
                    out.children.last_mut().unwrap().down = ry;
                }
                continue;
            }
            let real = mg.join(lb.mt);
            let mut ty = if cleared {
                top
            } else if at_top {
                out.mt = out.mt.join(real);
                y
            } else if top > y + joined.get() + 0.01 {
                top
            } else {
                y + real.get()
            };
            if at_top && cleared {
                out.mt = out.mt.join(mg);
            }
            // The first line of a list item is not above the one of its mark.
            let line = if b.marker.is_some() && out.baseline.is_none() { lb.baseline } else { None };
            let push = line.map_or(0.0, |v| (self.strut(s).0 - v).max(0.0));
            let from = if cleared { ty } else { top };
            ty += push;
            if !new_bfc && ty != from {
                // Its margin turned out to be another one than it seemed at first.
                fl.list[floats..].iter_mut().for_each(|f| f.0.y += ty - from);
            }
            at_top = false;
            y = ty + lb.h;
            mg = lb.mb;
            out.empty = false;
            if out.baseline.is_none() {
                out.baseline = lb.baseline.map(|v| v + ty);
            }
            if let Some(v) = lb.last_baseline {
                out.last_baseline = Some(v + ty);
            }
            out.add(x + rx, ty + ry, lb);
            out.children.last_mut().unwrap().down = ry;
        }
        out.collapse_top = can_top;
        if at_top {
            out.mt = out.mt.join(mg);
            out.mb = mg;
            out.collapse_bottom = can_bot;
        } else if can_bot {
            out.mb = mg;
            out.collapse_bottom = true;
        } else {
            y += mg.get();
        }
        out.h = y.max(0.0);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn place_float(&self, k: usize, cw: f32, ch: Option<f32>, fl: &mut Floats, ox: f32, oy: f32, y: f32, out: &mut Inner) {
        let ks = &self.boxes[k].style;
        let lb = self.layout(k, Cons { cb_w: cw, cb_h: ch, w: None, h: None, shrink: true, free: false, soft: false });
        let m: [f32; 4] = std::array::from_fn(|i| ks.margin[i].or0(cw));
        let mut top = oy + y;
        if ks.clear != Side::None {
            top = top.max(fl.clear(ks.clear));
        }
        let (fx, fy) = fl.place(lb.w + m[1] + m[3], lb.h + m[0] + m[2], top, ox, ox + cw, ks.float == Side::Left);
        let (rx, ry) = Self::rel_offset(ks, cw, ch);
        out.add(fx - ox + m[3] + rx, fy - oy + m[0] + ry, lb);
        out.children.last_mut().unwrap().down = ry;
    }

    /// Lays out the children of a block in columns. Those that span all columns
    /// stand between rows of columns.
    fn columns(&self, id: usize, cw: f32, ch: Option<f32>, max: f32) -> Inner {
        let s = &self.boxes[id].style;
        let gap = if s.col_gap.is_auto() { s.font.size } else { s.col_gap.or0(cw).max(0.0) };
        let count = s.columns.unwrap_or(usize::MAX);
        let n = s.col_width.map_or(count, |w| count.min((((cw + gap) / (w.max(1.0) + gap)) as usize).max(1))).min(MAX_COLUMNS);
        let w = ((cw - gap * (n - 1) as f32) / n as f32).max(1.0);
        let spans = |k: &usize| self.in_flow_block(*k) && self.boxes[*k].style.col_span;
        let mut out = Inner::default();
        let mut rest = &self.boxes[id].kids[..];
        while let Some(first) = rest.first() {
            let one = spans(first);
            let (run, after) = rest.split_at(rest.iter().position(|k| spans(k) != one).unwrap_or(rest.len()));
            rest = after;
            let y = out.h;
            let mut part = if one {
                self.flow(id, run, cw, ch, &mut Floats::default(), 0.0, 0.0, false, false)
            } else {
                // Only a known height is filled up, and what stands above a heading never.
                // Without a height only breaks that are asked for begin a new column.
                let room = ch.unwrap_or(max) - y;
                self.spread(id, run, n, w, gap, ch, room, s.col_fill && rest.is_empty() && (ch.is_some() || !max.is_finite()))
            };
            part.children.iter_mut().for_each(|c| (c.y, c.at) = (c.y + y, c.at + out.texts.len()));
            part.texts.iter_mut().for_each(|t| t.y += y);
            part.pending.iter_mut().for_each(|p| p.y += y);
            out.h += part.h;
            out.baseline = out.baseline.or(part.baseline.map(|b| b + y));
            out.last_baseline = part.last_baseline.map(|b| b + y).or(out.last_baseline);
            out.children.append(&mut part.children);
            out.texts.append(&mut part.texts);
            out.pending.append(&mut part.pending);
        }
        out
    }

    /// One row of columns: everything is laid out in a single long column, which is then cut.
    #[allow(clippy::too_many_arguments)]
    fn spread(&self, id: usize, kids: &[usize], n: usize, w: f32, gap: f32, ch: Option<f32>, room: f32, full: bool) -> Inner {
        let s = &self.boxes[id].style;
        let mut floats = Floats::default();
        let one = self.flow(id, kids, w, ch, &mut floats, 0.0, 0.0, false, false);
        let mut strip = Strip::default();
        let end = strip.gather(&one.children, &one.lines, 0.0, s).map_or(0.0, |r| r.1);
        strip.finish();
        let total = one.h.max(floats.clear(Side::Both)).max(end);
        let h = match full {
            true if room.is_finite() => room,
            true => strip.fill(f32::INFINITY, end).iter().map(|c| if c.1 < end { c.1 } else { total } - c.0).fold(0.0, f32::max),
            false => strip.balance(total, n).min(room),
        }
        .max(1.0);
        let cuts = Cuts { cols: strip.fill(h, end), h };
        let mut parts = Vec::new();
        cuts.deal(&one.children, &one.texts, &one.lines, 0.0, &|k| cuts.cols[k].0, &mut parts);
        let step = w + gap;
        let last = cuts.cols.len() - 1;
        let mut out = Inner { h: if total > 0.0 { h } else { 0.0 }, baseline: one.baseline, last_baseline: one.last_baseline.map(|b| b - cuts.cols[last].0), ..Default::default() };
        if s.col_rule.1 != BorderStyle::None && s.col_rule.0 > 0.0 {
            let (rw, style, color) = s.col_rule;
            let line = Rc::new(Style { border_width: [0.0, 0.0, 0.0, rw], border_style: [BorderStyle::None, BorderStyle::None, BorderStyle::None, style], border_color: [None, None, None, color], ..(*Self::anon_style(s, Display::Block)).clone() });
            for k in 1..=last {
                let b = LBox::bare(None, line.clone(), rw, h, self.boxes[id].seq);
                out.children.push(Child { x: k as f32 * step - (gap + rw) * 0.5, y: 0.0, b: Rc::new(b), at: 0, over: None, down: 0.0 });
            }
        }
        for (k, p) in parts.into_iter().enumerate() {
            let (x, texts) = (k as f32 * step, out.texts.len());
            out.children.extend(p.children.into_iter().map(|c| Child { x: c.x + x, at: c.at + texts, ..c }));
            out.texts.extend(p.texts.into_iter().map(|t| TextFrag { x: t.x + x, ..t }));
        }
        out.pending = one.pending;
        for p in &mut out.pending {
            let k = cuts.column(p.y);
            (p.x, p.y) = (p.x + k as f32 * step, p.y - cuts.cols[k].0);
        }
        out
    }

    // ───────────────────────── inline formatting ─────────────────────────

    fn hyphen(&self, bx: usize) -> f32 {
        let s = &self.boxes[bx].style;
        self.fonts.measure("-", &s.font, s.letter_spacing)
    }

    /// `room`: the size of the box around them, if it is known.
    fn segments(&self, kids: &[usize], around: &Style, room: Option<(f32, Option<f32>)>) -> Vec<Seg> {
        let mut b = SegBuilder { cx: self, room, wraps: around.white_space.wraps(), segs: vec![], cur: Seg::default(), space: true, wrap: Wrap::default(), may: true };
        for &k in kids {
            b.item(k);
        }
        b.finish();
        b.segs
    }

    #[allow(clippy::too_many_arguments)]
    fn inline(&self, kids: &[usize], cs: &Rc<Style>, cw: f32, ch: Option<f32>, fl: &mut Floats, ox: f32, oy: f32, note: bool) -> Inner {
        let segs = self.segments(kids, cs, Some((cw, ch)));
        let mut out = Inner { empty: true, ..Default::default() };
        let mut lb = LineBuilder {
            cx: self,
            cs,
            cw,
            ch,
            y: 0.0,
            items: Vec::new(),
            open: Vec::new(),
            x: 0.0,
            left: 0.0,
            right: cw,
            trail: 0.0,
            wait: Vec::new(),
            lines: 0,
            note,
            clamp: cs.line_clamp.unwrap_or(usize::MAX),
            done: false,
        };
        lb.start_line(fl, ox, oy);
        lb.x = cs.text_indent.or0(cw);
        for (i, sg) in segs.iter().enumerate() {
            if lb.done {
                break;
            }
            let mut ahead = 0.0;
            for t in &sg.toks {
                match t {
                    Tok::Float(k) => {
                        // Text that comes before it finds its line first.
                        if ahead > 0.0 {
                            lb.fit(&segs[i..], &mut out, fl, ox, oy);
                        }
                        lb.float(*k, ahead, &mut out, fl, ox, oy);
                    }
                    Tok::Text { w, .. } => ahead += w,
                    _ => {}
                }
            }
            lb.fit(&segs[i..], &mut out, fl, ox, oy);
            if lb.done {
                break;
            }
            lb.place(sg, &mut out, fl, ox, oy);
            if sg.newline {
                let last = i + 1 == segs.len();
                lb.finish_line(&mut out, fl, ox, oy, true);
                if last {
                    lb.items.clear();
                }
            }
        }
        if !lb.done && lb.items.iter().any(|i| !matches!(i, LItem::Open(_))) {
            lb.finish_line(&mut out, fl, ox, oy, true);
        }
        lb.late_floats(&mut out, fl, ox, oy);
        out.h = lb.y;
        out.empty = lb.lines == 0;
        out
    }

    // ───────────────────────── flexbox ─────────────────────────

    /// With `measure` only the width of all columns together is found, as the height of the result.
    fn flex(&self, id: usize, cw: f32, ch: Option<f32>, min_h: f32, max_h: f32, measure: bool) -> Inner {
        let b = &self.boxes[id];
        let s = &b.style;
        let col = s.flex_column;
        let mut out = Inner::default();
        let mut ids: Vec<usize> = Vec::new();
        for &k in &b.kids {
            if !self.boxes[k].style.out_of_flow() {
                ids.push(k);
            }
        }
        ids.sort_by_key(|&k| self.boxes[k].style.order);
        let main_size = if col { ch } else { Some(cw) };
        let main_gap = if col { s.row_gap.or0(ch.unwrap_or(0.0)) } else { s.col_gap.or0(cw) };
        let cross_gap = if col { s.col_gap.or0(cw) } else { s.row_gap.or0(ch.unwrap_or(0.0)) };

        struct It {
            id: usize,
            base: f32,
            hyp: f32,
            min: f32,
            max: f32,
            size: f32,
            m: [f32; 4],
            auto: [bool; 4],
            /// Padding and border along the line.
            pad: f32,
            align: Align,
            frozen: bool,
            /// The size along the line came from the contents.
            soft: bool,
            b: Option<Rc<LBox>>,
        }
        let mut items: Vec<It> = Vec::with_capacity(ids.len());
        for k in ids {
            let ks = &self.boxes[k].style;
            let m: [f32; 4] = std::array::from_fn(|i| ks.margin[i].or0(cw));
            let auto: [bool; 4] = std::array::from_fn(|i| ks.margin[i].is_auto());
            let e = self.edges(ks, cw);
            let align = match ks.align_self {
                Align::Auto => s.align_items,
                a => a,
            };
            let align = match align {
                Align::Normal => Align::Stretch,
                Align::Baseline if col => Align::Start,
                a => a,
            };
            let basis = ks.flex_basis.clone().unwrap_or(Len::Auto);
            let leaf = matches!(self.boxes[k].kind, BKind::Leaf(_));
            let (base, min, max);
            let mut soft = false;
            if col {
                let pb = e[0] + e[2];
                let (lo, hi) = Self::min_max_h(ks, ch, pb);
                let w = self.flex_cross_width(k, cw, &m, &auto, align, s.flex_wrap != FlexWrap::No);
                let content = |this: &Self| this.layout(k, Cons { cb_w: cw, cb_h: ch, w, h: None, shrink: true, free: false, soft: false }).h;
                let explicit = match &basis {
                    Len::Auto => ks.height.resolve_opt(ch),
                    l => l.resolve_opt(ch),
                };
                soft = ch.is_none() && explicit.is_none() && ks.aspect.is_none();
                let bs = match explicit {
                    Some(v) => Self::to_border_box(ks, v, pb),
                    None => content(self),
                };
                // Automatic minimum size: the height of the contents, but not more than the height that is set.
                // Items that have their own height already only get smaller than it in a box of a known height.
                let own = ks.height.resolve_opt(ch).map(|v| Self::to_border_box(ks, v, pb));
                let auto_min = if !ks.min_height.is_auto() || ks.scroller() || own.is_some_and(|v| v <= bs && (ks.flex_shrink == 0.0 || ch.is_none() && !max_h.is_finite())) {
                    0.0
                } else if explicit.is_none() {
                    bs
                } else {
                    let all = self.layout(k, Cons { cb_w: cw, cb_h: None, w, h: None, shrink: true, free: own.is_some(), soft: false }).h;
                    all.min(own.unwrap_or(f32::INFINITY))
                };
                (base, min, max) = (bs, lo.max(auto_min).min(hi.max(lo)), hi);
            } else {
                let pb = e[1] + e[3];
                let (lo, hi) = self.min_max_w(k, ks, cw, pb);
                let (imin, imax) = self.intrinsic(k);
                let spec = match &ks.width {
                    Len::Auto => None,
                    Len::MinContent => Some(imin),
                    Len::MaxContent | Len::FitContent => Some(imax),
                    l => Some(Self::to_border_box(ks, l.or0(cw), pb)),
                };
                let leaf_w = || self.layout(k, Cons { cb_w: cw, cb_h: ch, w: None, h: self.stretch_h(k, ch, &m, &auto, align, s), shrink: true, free: false, soft: false }).w;
                let from_h = || ks.aspect.and_then(|r| ks.height.resolve_opt(ch).map(|h| Self::to_border_box(ks, h * r, pb)));
                // Its limits do not count for the size that an item starts with.
                let wide = || if ks.width.is_auto() && !leaf && ks.aspect.is_none() { self.content_intrinsic(k).1 + pb } else { imax };
                let bs = match &basis {
                    Len::Auto => spec.or_else(from_h).unwrap_or_else(|| if leaf { leaf_w() } else { wide() }),
                    Len::MaxContent => imax,
                    Len::MinContent => imin,
                    l => Self::to_border_box(ks, l.or0(cw), pb),
                };
                let auto_min = if ks.min_width.is_auto() && !ks.scroller() {
                    // Pictures and fields do not get narrower than they are by themselves.
                    let field = matches!(self.boxes[k].kind, BKind::Leaf(Kind::TextField | Kind::Select | Kind::Checkbox));
                    let c = match (leaf, ks.width.is_pct()) {
                        (true, _) if self.boxes[k].kind == BKind::Leaf(Kind::Checkbox) => 13.0,
                        (true, true) if field => pb,
                        (true, true) => imax,
                        (true, false) => leaf_w(),
                        _ => imin_content(self, k, imin),
                    };
                    c.min(spec.unwrap_or(f32::INFINITY)).min(hi)
                } else {
                    0.0
                };
                (base, min, max) = (bs, lo.max(auto_min), hi);
            }
            let hyp = base.min(max).max(min);
            items.push(It { id: k, base, hyp, min, max, size: hyp, m, auto, pad: if col { e[0] + e[2] } else { e[1] + e[3] }, align, frozen: false, soft, b: None });
        }

        // Line breaking
        let mm = |i: &It| if col { i.m[0] + i.m[2] } else { i.m[1] + i.m[3] };
        let mut lines: Vec<(usize, usize)> = Vec::new();
        // A limit is reason enough to begin a new line.
        let avail = main_size.unwrap_or(max_h);
        if s.flex_wrap == FlexWrap::No || !avail.is_finite() {
            lines.push((0, items.len()));
        } else {
            let (mut st, mut used) = (0, 0.0);
            for (i, it) in items.iter().enumerate() {
                let w = it.hyp + mm(it);
                if i > st && used + main_gap + w > avail + 0.05 {
                    lines.push((st, i));
                    st = i;
                    used = w;
                } else {
                    used += w + if i > st { main_gap } else { 0.0 };
                }
            }
            lines.push((st, items.len()));
        }
        if measure {
            let wide = |i: &It| self.outer_intrinsic(i.id).1;
            out.h = lines.iter().map(|&(a, z)| items[a..z].iter().map(wide).fold(0.0, f32::max)).sum::<f32>() + cross_gap * (lines.len() - 1) as f32;
            return out;
        }

        // Main sizes
        let mut main_used = 0.0f32;
        let auto_main = main_size.is_none();
        let total = lines.iter().map(|&(a, z)| items[a..z].iter().map(|i| i.hyp + mm(i)).sum::<f32>() + main_gap * (z - a).saturating_sub(1) as f32).fold(0.0, f32::max);
        let container_main = main_size.unwrap_or_else(|| total.min(max_h).max(min_h));
        for &(a, z) in &lines {
            let line = &mut items[a..z];
            let gaps = main_gap * line.len().saturating_sub(1) as f32;
            let margins: f32 = line.iter().map(mm).sum();
            let sum_hyp: f32 = line.iter().map(|i| i.hyp).sum();
            let grow = sum_hyp + margins + gaps < container_main;
            for it in line.iter_mut() {
                let ks = &self.boxes[it.id].style;
                let f = if grow { ks.flex_grow } else { ks.flex_shrink };
                it.frozen = f == 0.0 || (grow && it.base > it.hyp) || (!grow && it.base < it.hyp);
                it.size = if it.frozen { it.hyp } else { it.base };
            }
            let mut first = None;
            for _ in 0..line.len() + 1 {
                let used: f32 = line.iter().map(|i| if i.frozen { i.size } else { i.base }).sum::<f32>() + margins + gaps;
                let mut free = container_main - used;
                // Padding and borders do not shrink.
                let part = |i: &It| {
                    let ks = &self.boxes[i.id].style;
                    if grow { ks.flex_grow } else { ks.flex_shrink * (i.base - i.pad).max(0.0) }
                };
                let factor: f32 = line.iter().filter(|i| !i.frozen).map(part).sum();
                if line.iter().all(|i| i.frozen) || factor == 0.0 {
                    break;
                }
                // Factors that make less than one take only that part of the room there was at first.
                let some: f32 = line.iter().filter(|i| !i.frozen).map(|i| if grow { self.boxes[i.id].style.flex_grow } else { self.boxes[i.id].style.flex_shrink }).sum();
                let first = *first.get_or_insert(free);
                if some < 1.0 && (first * some).abs() < free.abs() {
                    free = first * some;
                }
                let mut viol = 0.0;
                let sizes: Vec<(f32, f32)> = line.iter().map(|i| {
                    if i.frozen {
                        return (i.size, 0.0);
                    }
                    let t = i.base + free * part(i) / factor;
                    let cl = t.min(i.max).max(i.min).max(0.0);
                    (cl, cl - t)
                }).collect();
                for v in &sizes {
                    viol += v.1;
                }
                for (it, (sz, v)) in line.iter_mut().zip(sizes) {
                    if it.frozen {
                        continue;
                    }
                    it.size = sz;
                    if viol.abs() < 0.001 || (viol > 0.0 && v > 0.0) || (viol < 0.0 && v < 0.0) {
                        it.frozen = true;
                    }
                }
            }
            main_used = main_used.max(line.iter().map(|i| i.size + mm(i)).sum::<f32>() + gaps);
        }

        // Cross sizes
        let single = lines.len() == 1 && s.flex_wrap == FlexWrap::No;
        let cross_def = if col { Some(cw) } else { ch };
        let mut line_cross: Vec<(f32, f32, f32)> = Vec::new();
        for &(a, z) in &lines {
            let (mut cross, mut asc, mut desc) = (0.0f32, 0.0f32, 0.0f32);
            for it in &mut items[a..z] {
                let c = if col {
                    let w = self.flex_cross_width(it.id, cw, &it.m, &it.auto, it.align, !single);
                    Cons { cb_w: cw, cb_h: ch, w, h: Some(it.size), shrink: true, free: false, soft: it.soft }
                } else {
                    Cons { cb_w: cw, cb_h: ch, w: Some(it.size), h: None, shrink: true, free: false, soft: false }
                };
                let lb = self.layout(it.id, c);
                let cs = if col { lb.w + it.m[1] + it.m[3] } else { lb.h + it.m[0] + it.m[2] };
                if !col && it.align == Align::Baseline {
                    let bl = lb.baseline.unwrap_or(lb.h) + it.m[0];
                    asc = asc.max(bl);
                    desc = desc.max(cs - bl);
                }
                cross = cross.max(cs);
                it.b = Some(lb);
            }
            line_cross.push((cross.max(asc + desc), asc, desc));
        }
        if single {
            line_cross[0].0 = match cross_def {
                Some(d) => d,
                None => line_cross[0].0.min(max_h).max(min_h),
            };
        }
        let cross_total: f32 = line_cross.iter().map(|l| l.0).sum::<f32>() + cross_gap * (lines.len() - 1) as f32;
        let container_cross = cross_def.unwrap_or(if col { cw } else { cross_total.min(max_h).max(min_h) });
        let mut cfree = container_cross - cross_total;
        let ac = if s.align_content == Align::Normal { Align::Stretch } else { s.align_content };
        if !single && ac == Align::Stretch && cfree > 0.0 {
            let add = cfree / lines.len() as f32;
            line_cross.iter_mut().for_each(|l| l.0 += add);
            cfree = 0.0;
        }
        let turned = s.flex_wrap == FlexWrap::Reverse;
        let turn = |a: Align| match a {
            Align::Start | Align::Stretch | Align::Normal if turned => Align::End,
            Align::End if turned => Align::Start,
            a => a,
        };
        let (mut cpos, cstep) = if single { (0.0, 0.0) } else { distribute(match ac {
            // With nothing to share out they stand at the start.
            Align::Between if lines.len() < 2 || cfree <= 0.0 => turn(Align::Start),
            ac => turn(ac),
        }, cfree, lines.len()) };
        if turned {
            lines.reverse();
            line_cross.reverse();
        }

        // Placement
        let mut based = false;
        for (li, &(a, z)) in lines.iter().enumerate() {
            let (lc, asc, desc) = line_cross[li];
            let n = z - a;
            let gaps = main_gap * n.saturating_sub(1) as f32;
            let used: f32 = items[a..z].iter().map(|i| i.size + mm(i)).sum::<f32>() + gaps;
            let mut free = container_main - used;
            let (ma, mb) = if col { (0, 2) } else { (3, 1) };
            let autos = items[a..z].iter().map(|i| i.auto[ma] as usize + i.auto[mb] as usize).sum::<usize>();
            let auto_add = if autos > 0 && free > 0.0 { free / autos as f32 } else { 0.0 };
            if auto_add > 0.0 {
                free = 0.0;
            }
            let jc = match s.justify_content {
                Align::Normal | Align::Stretch | Align::Auto => Align::Start,
                j => j,
            };
            let jc = if s.flex_reverse { match jc { Align::Start => Align::End, Align::End => Align::Start, j => j } } else { jc };
            let (mut pos, step) = distribute(jc, free, n);
            let order: Vec<usize> = if s.flex_reverse { (a..z).rev().collect() } else { (a..z).collect() };
            for i in order {
                let it = &items[i];
                let mut lb = it.b.clone().unwrap();
                let ks = &self.boxes[it.id].style;
                // Stretch in the cross axis.
                if !col && it.align == Align::Stretch && ks.height.is_auto() && !it.auto[0] && !it.auto[2] {
                    let e = self.edges(ks, cw);
                    let (lo, hi) = Self::min_max_h(ks, ch, e[0] + e[2]);
                    let h = (lc - it.m[0] - it.m[2]).min(hi).max(lo);
                    if (h - lb.h).abs() > 0.01 || self.has_pct_height_child(it.id) {
                        lb = self.layout(it.id, Cons { cb_w: cw, cb_h: ch, w: Some(it.size), h: Some(h), shrink: true, free: false, soft: false });
                    }
                }
                if col && !single && it.align == Align::Stretch && ks.width.is_auto() && !it.auto[1] && !it.auto[3] {
                    let e = self.edges(ks, cw);
                    let (lo, hi) = self.min_max_w(it.id, ks, cw, e[1] + e[3]);
                    let w = (lc - it.m[1] - it.m[3]).min(hi).max(lo);
                    if (w - lb.w).abs() > 0.01 {
                        lb = self.layout(it.id, Cons { cb_w: cw, cb_h: ch, w: Some(w), h: Some(it.size), shrink: true, free: false, soft: it.soft });
                    }
                }
                let (cs, c0, c1) = if col { (lb.w, 3, 1) } else { (lb.h, 0, 2) };
                let cfree = lc - cs - it.m[c0] - it.m[c1];
                let cx = match (it.auto[c0], it.auto[c1]) {
                    (true, true) => (cfree * 0.5).max(0.0),
                    (true, false) => cfree.max(0.0),
                    (false, true) => 0.0,
                    _ => match turn(it.align) {
                        Align::Center => cfree * 0.5,
                        Align::End => cfree,
                        Align::Baseline if !col => (if turned { lc - desc } else { asc }) - lb.baseline.unwrap_or(lb.h) - it.m[0],
                        _ => 0.0,
                    },
                } + it.m[c0];
                let m0 = it.m[ma] + if it.auto[ma] { auto_add } else { 0.0 };
                let m1 = it.m[mb] + if it.auto[mb] { auto_add } else { 0.0 };
                let mp = pos + m0;
                pos = mp + it.size + m1 + main_gap + step;
                let (x, y) = if col { (cpos + cx, mp) } else { (mp, cpos + cx) };
                let (rx, ry) = Self::rel_offset(ks, cw, ch);
                // Boxes without text stand on the line with their lower edge.
                if out.baseline.is_none() || it.align == Align::Baseline && li == 0 && !based {
                    based = it.align == Align::Baseline;
                    out.baseline = Some(lb.baseline.unwrap_or(lb.h) + y);
                }
                out.last_baseline = lb.last_baseline.map(|v| v + y).or(out.last_baseline);
                out.add(x + rx, y + ry, lb);
            }
            cpos += lc + cross_gap + cstep;
        }
        out.h = if col { if auto_main { main_used } else { container_main } } else { container_cross.max(if ch.is_none() { cross_total } else { 0.0 }) };
        out
    }

    fn has_pct_height_child(&self, id: usize) -> bool {
        self.boxes[id].kids.iter().any(|&k| self.boxes[k].style.height.is_pct() || self.boxes[k].style.min_height.is_pct())
    }

    fn stretch_h(&self, k: usize, ch: Option<f32>, m: &[f32; 4], auto: &[bool; 4], align: Align, s: &Style) -> Option<f32> {
        let ks = &self.boxes[k].style;
        if align == Align::Stretch && ks.height.is_auto() && !auto[0] && !auto[2] && s.flex_wrap == FlexWrap::No {
            ch.map(|h| (h - m[0] - m[2]).max(0.0))
        } else {
            None
        }
    }

    /// Forced width for a column-flex item (`None` lets it size itself).
    fn flex_cross_width(&self, k: usize, cw: f32, m: &[f32; 4], auto: &[bool; 4], align: Align, multi: bool) -> Option<f32> {
        let ks = &self.boxes[k].style;
        if !ks.width.is_auto() || multi {
            return None;
        }
        if align == Align::Stretch && !auto[1] && !auto[3] {
            let e = self.edges(ks, cw);
            let (lo, hi) = self.min_max_w(k, ks, cw, e[1] + e[3]);
            return Some((cw - m[1] - m[3]).min(hi).max(lo));
        }
        None
    }

    // ───────────────────────── grid ─────────────────────────

    fn place_grid(&self, id: usize, kids: &[usize], cw: f32, intrinsic: bool) -> GridPlan {
        let s = &self.boxes[id].style;
        let gap = s.col_gap.or0(cw);
        let (cols, col_names, fit_from) = expand_template(&s.grid_cols, if intrinsic { None } else { Some(cw) }, gap);
        let (rows, row_names, _) = expand_template(&s.grid_rows, None, 0.0);
        let area_cols = s.grid_areas.iter().map(Vec::len).max().unwrap_or(0);
        let ncols0 = cols.len().max(area_cols).max(1);
        let nrows0 = rows.len().max(s.grid_areas.len());
        let area = |n: &str| -> Option<(usize, usize, usize, usize)> {
            let mut r: Option<(usize, usize, usize, usize)> = None;
            for (y, row) in s.grid_areas.iter().enumerate() {
                for (x, a) in row.iter().enumerate() {
                    if a == n {
                        let q = r.get_or_insert((y, x, y + 1, x + 1));
                        q.2 = q.2.max(y + 1);
                        q.3 = q.3.max(x + 1);
                        q.1 = q.1.min(x);
                    }
                }
            }
            r
        };
        let line = |l: &GridLine, names: &[(usize, String)], n: usize, col: bool, end: bool| -> Option<i32> {
            match l {
                GridLine::Line(v) => Some(if *v > 0 { v - 1 } else { n as i32 + 1 + v }),
                GridLine::Named(nm) => {
                    if let Some(a) = area(nm) {
                        return Some(match (col, end) {
                            (true, false) => a.1,
                            (true, true) => a.3,
                            (false, false) => a.0,
                            (false, true) => a.2,
                        } as i32);
                    }
                    let suffix = format!("{nm}-{}", if end { "end" } else { "start" });
                    names.iter().find(|(_, x)| *x == suffix).or_else(|| names.iter().find(|(_, x)| x == nm)).map(|(i, _)| *i as i32)
                }
                _ => None,
            }
        };
        let resolve = |p: &(GridLine, GridLine), names: &[(usize, String)], n: usize, col: bool| -> (Option<usize>, usize) {
            let a = line(&p.0, names, n, col, false);
            let b = line(&p.1, names, n, col, true);
            let span = |l: &GridLine| if let GridLine::Span(k) = l { *k } else { 1 };
            match (a, b) {
                (Some(a), Some(b)) => {
                    let (a, b) = if a > b { (b, a) } else { (a, b) };
                    (Some(a.max(0) as usize), (b - a.max(0)).max(1) as usize)
                }
                (Some(a), None) => (Some(a.max(0) as usize), span(&p.1)),
                (None, Some(b)) => {
                    let sp = span(&p.0);
                    (Some((b - sp as i32).max(0) as usize), sp)
                }
                _ => (None, span(&p.0).max(span(&p.1))),
            }
        };
        let mut order: Vec<usize> = kids.to_vec();
        order.sort_by_key(|&k| self.boxes[k].style.order);
        let flow_col = s.auto_flow_col;
        let mut occ: std::collections::HashSet<(usize, usize)> = Default::default();
        let mut items: Vec<GItem> = Vec::new();
        let mut later = Vec::new();
        let mut ncols = ncols0;
        let mut nrows = nrows0;
        for k in order {
            let ks = &self.boxes[k].style;
            let (c, cs) = resolve(&ks.grid_col, &col_names, ncols0, true);
            let (r, rs) = resolve(&ks.grid_row, &row_names, nrows0.max(1), false);
            if let (Some(c), Some(r)) = (c, r) {
                for y in r..r + rs {
                    for x in c..c + cs {
                        occ.insert((y, x));
                    }
                }
                ncols = ncols.max(c + cs);
                nrows = nrows.max(r + rs);
                items.push(GItem { id: k, c, cs, r, rs });
            } else {
                ncols = ncols.max(if flow_col { c.map_or(0, |c| c + cs) } else { c.unwrap_or(0) + cs });
                if flow_col {
                    nrows = nrows.max(r.unwrap_or(0) + rs);
                }
                later.push((k, c, cs, r, rs));
            }
        }
        // Those that belong into one row (or column, if columns are filled) come first.
        let set = |occ: &mut std::collections::HashSet<(usize, usize)>, y: usize, x: usize, rs: usize, cs: usize| occ.extend((y..y + rs).flat_map(|y| (x..x + cs).map(move |x| (y, x))));
        let free = |occ: &std::collections::HashSet<(usize, usize)>, y: usize, x: usize, rs: usize, cs: usize| (y..y + rs).all(|yy| (x..x + cs).all(|xx| !occ.contains(&(yy, xx))));
        // (y, x) of a place on the long side (along which rows or columns are added) and the short one.
        let at = |long: usize, short: usize| if flow_col { (short, long) } else { (long, short) };
        let mut next: HashMap<usize, usize> = HashMap::new();
        later.retain(|&(k, c, cs, r, rs)| {
            let Some(long) = (if flow_col { c } else { r }) else { return true };
            let from = next.entry(long).or_insert(0);
            let mut short = if s.auto_flow_dense { 0 } else { *from };
            while { let (y, x) = at(long, short); !free(&occ, y, x, rs, cs) } {
                short += 1;
            }
            *from = short + if flow_col { rs } else { cs };
            let (y, x) = at(long, short);
            set(&mut occ, y, x, rs, cs);
            (ncols, nrows) = (ncols.max(x + cs), nrows.max(y + rs));
            items.push(GItem { id: k, c: x, cs, r: y, rs });
            false
        });
        let (mut long, mut short) = (0usize, 0usize);
        for (k, c, cs, r, rs) in later {
            let (own, size, most) = if flow_col { (r, rs, nrows.max(rs).max(1)) } else { (c, cs, ncols) };
            if s.auto_flow_dense {
                (long, short) = (0, 0);
            }
            let open = |long: usize, short: usize| { let (y, x) = at(long, short); free(&occ, y, x, rs, cs) };
            if let Some(own) = own {
                long += (own < short) as usize;
                while !open(long, own) {
                    long += 1;
                }
                short = own;
            } else {
                loop {
                    if short + size > most {
                        (long, short) = (long + 1, 0);
                    }
                    if open(long, short) {
                        break;
                    }
                    short += 1;
                }
            }
            let (y, x) = at(long, short);
            short += if own.is_some() { 0 } else { size };
            set(&mut occ, y, x, rs, cs);
            (ncols, nrows) = (ncols.max(x + cs), nrows.max(y + rs));
            items.push(GItem { id: k, c: x, cs, r: y, rs });
        }
        let fill = |mut v: Vec<Track>, n: usize, auto: &[Track]| {
            let st = v.len();
            while v.len() < n {
                let t = if auto.is_empty() { Track { min: TrackSize::Len(Len::Auto), max: TrackSize::Len(Len::Auto) } } else { auto[(v.len() - st) % auto.len()].clone() };
                v.push(t);
            }
            v
        };
        let mut cols = fill(cols, ncols, &s.auto_cols);
        if let Some(from) = fit_from {
            // auto-fit: collapse empty repeated tracks.
            for (i, c) in cols.iter_mut().enumerate().skip(from) {
                if !items.iter().any(|it| it.c <= i && i < it.c + it.cs) {
                    *c = Track { min: TrackSize::Len(Len::ZERO), max: TrackSize::Len(Len::ZERO) };
                }
            }
            while cols.len() > 1 && cols.last().unwrap().max == TrackSize::Len(Len::ZERO) && cols.len() > from {
                cols.pop();
            }
        }
        GridPlan { items, cols, rows: fill(rows, nrows, &s.auto_rows) }
    }

    /// What the items of a grid need of the columns.
    fn grid_col_needs(&self, g: &GridPlan, s: &Style) -> Vec<Need> {
        let gap = s.col_gap.or0(0.0);
        let one = |it: &GItem| {
            let (lo, hi) = self.outer_intrinsic(it.id);
            let (st, r) = (&self.boxes[it.id].style, it.c..it.c + it.cs);
            let mut min = lo;
            // A width that depends on the column says nothing about it.
            if matches!(st.width, Len::Auto | Len::Pct(_) | Len::Calc(_)) {
                if may_shrink(&g.cols[r.clone()], st.scroller() || !st.min_width.is_auto()) {
                    let e = self.edges(st, 0.0);
                    min = lo.min(Self::to_border_box(st, st.min_width.or0(0.0), e[1] + e[3]) + st.margin[1].or0(0.0) + st.margin[3].or0(0.0));
                } else if let Some(most) = g.cols[r.clone()].iter().map(|t| t.max.px()).sum::<Option<f32>>() {
                    min = lo.min(most + gap * (it.cs - 1) as f32);
                }
            }
            Need { r, min, lo, hi }
        };
        g.items.iter().map(one).collect()
    }

    /// `min` and `max`: how high the contents may get where `ch` is not known.
    fn grid(&self, id: usize, cw: f32, ch: Option<f32>, min: f32, max: f32) -> Inner {
        let b = &self.boxes[id];
        let s = &b.style;
        let mut out = Inner::default();
        let kids: Vec<usize> = b.kids.iter().copied().filter(|&k| !self.boxes[k].style.out_of_flow()).collect();
        if kids.is_empty() && s.grid_rows.tracks.is_empty() {
            return out;
        }
        let g = self.place_grid(id, &kids, cw, false);
        let cgap = s.col_gap.or0(cw);
        let mut rgap = s.row_gap.or0(ch.unwrap_or(0.0));
        let widths = size_tracks(&g.cols, &self.grid_col_needs(&g, s), Ok(cw), cgap, matches!(s.justify_content, Align::Normal | Align::Stretch));

        let pos = |sz: &[f32], gap: f32| {
            let mut p = Vec::with_capacity(sz.len() + 1);
            let mut x = 0.0;
            for w in sz {
                p.push(x);
                x += w + gap;
            }
            p.push(x);
            p
        };
        // An area reaches over the room between its tracks, but not over that behind them.
        let sum = |sz: &[f32], gap: f32| sz.iter().sum::<f32>() + gap * sz.len().saturating_sub(1) as f32;
        let span = |p: &[f32], sz: &[f32], a: usize, n: usize| p[a + n - 1] + sz[a + n - 1] - p[a];
        let mut xs = pos(&widths, cgap);
        let (o, st) = distribute(s.justify_content, cw - sum(&widths, cgap), widths.len());
        xs.iter_mut().enumerate().for_each(|(i, x)| *x += o + st * i as f32);
        // Pictures keep their size unless they are told to fill the area. Fields fill it.
        let own_size = |k: usize, a: Align| match &self.boxes[k].kind {
            BKind::Leaf(Kind::TextField | Kind::Select | Kind::Checkbox) => false,
            BKind::Leaf(_) => a != Align::Stretch,
            _ => false,
        };
        let cons = |it: &GItem, h: Option<f32>, area_h: Option<f32>| -> (Cons, f32) {
            let ks = &self.boxes[it.id].style;
            let aw = span(&xs, &widths, it.c, it.cs).max(0.0);
            let m = ks.margin[1].or0(aw) + ks.margin[3].or0(aw);
            let ja = match ks.justify_self {
                Align::Auto => s.justify_items,
                a => a,
            };
            let stretch = matches!(ja, Align::Normal | Align::Stretch) && ks.width.is_auto() && !ks.margin[1].is_auto() && !ks.margin[3].is_auto() && !own_size(it.id, ja) && !(ks.aspect.is_some() && !ks.height.is_auto());
            let e = self.edges(ks, aw);
            let w = stretch.then(|| {
                let (lo, hi) = self.min_max_w(it.id, ks, aw, e[1] + e[3]);
                (aw - m).max(0.0).min(hi).max(lo)
            });
            (Cons { cb_w: aw, cb_h: area_h, w, h, shrink: true, free: false, soft: false }, aw)
        };
        // Row sizes from content
        let one = |it: &GItem| {
            let (ks, r) = (&self.boxes[it.id].style, it.r..it.r + it.rs);
            let (c, aw) = cons(it, None, None);
            let m = ks.margin[0].or0(aw) + ks.margin[2].or0(aw);
            let h = self.layout(it.id, c).h + m;
            let mut min = h;
            if !matches!(ks.height, Len::Px(_)) && !matches!(self.boxes[it.id].kind, BKind::Leaf(_)) {
                if may_shrink(&g.rows[r.clone()], ks.scroller() || !ks.min_height.is_auto()) {
                    let e = self.edges(ks, aw);
                    min = h.min(Self::min_max_h(ks, None, e[0] + e[2]).0 + m);
                } else if let Some(most) = g.rows[r.clone()].iter().map(|t| t.max.px()).sum::<Option<f32>>() {
                    min = h.min(most + rgap * (it.rs - 1) as f32);
                }
            }
            Need { r, min, lo: h, hi: h }
        };
        let needs: Vec<Need> = g.items.iter().map(one).collect();
        let stretch_rows = matches!(s.align_content, Align::Normal | Align::Stretch);
        let mut heights = size_tracks(&g.rows, &needs, ch.ok_or((min, max)), rgap, stretch_rows);
        let mut whole = ch.unwrap_or_else(|| sum(&heights, rgap).min(max).max(min));
        // Parts of the height are known only now, and factors that make less than one leave
        // a part of it free that they asked for.
        let part = |l: &Len| matches!(l, Len::Pct(_) | Len::Calc(_));
        let parts = part(&s.row_gap) || g.rows.iter().any(|t| [&t.min, &t.max].iter().any(|t| matches!(t, TrackSize::Len(l) if part(l))));
        if ch.is_none() && (parts || g.rows.iter().filter_map(Track::fr).reduce(|a, b| a + b).is_some_and(|f| f < 1.0)) {
            rgap = s.row_gap.or0(whole);
            heights = size_tracks(&g.rows, &needs, Ok(whole), rgap, stretch_rows);
        }
        whole = whole.max(0.0);
        let mut ys = pos(&heights, rgap);
        // Content distribution
        let (o, st) = distribute(s.align_content, whole - sum(&heights, rgap), heights.len());
        ys.iter_mut().enumerate().for_each(|(i, y)| *y += o + st * i as f32);
        let end = |p: &[f32], sz: &[f32]| p.iter().zip(sz).last().map_or(0.0, |(p, w)| p + w);
        out.tracks = Some((end(&xs, &widths), end(&ys, &heights)));
        for it in &g.items {
            let ks = &self.boxes[it.id].style;
            let ah = span(&ys, &heights, it.r, it.rs);
            let al = match ks.align_self {
                Align::Auto => s.align_items,
                a => a,
            };
            let (c0, aw) = cons(it, None, Some(ah));
            let m: [f32; 4] = std::array::from_fn(|i| ks.margin[i].or0(aw));
            let stretch = matches!(al, Align::Normal | Align::Stretch) && ks.height.is_auto() && !ks.margin[0].is_auto() && !ks.margin[2].is_auto() && !own_size(it.id, al) && ks.aspect.is_none();
            let h = stretch.then(|| {
                let e = self.edges(ks, aw);
                let (lo, hi) = Self::min_max_h(ks, Some(ah), e[0] + e[2]);
                (ah - m[0] - m[2]).max(0.0).min(hi).max(lo)
            });
            let lb = self.layout(it.id, Cons { h, ..c0 });
            let ja = match ks.justify_self {
                Align::Auto => s.justify_items,
                a => a,
            };
            let place = |a: Align, free: f32, a0: bool, a1: bool, m0: f32| match (a0, a1) {
                (true, true) => (free * 0.5).max(0.0),
                (true, false) => free.max(0.0),
                _ => m0 + match a {
                    Align::Center => free * 0.5,
                    Align::End => free,
                    _ => 0.0,
                },
            };
            let x = xs[it.c] + place(ja, aw - lb.w - m[1] - m[3], ks.margin[3].is_auto(), ks.margin[1].is_auto(), m[3]);
            let y = ys[it.r] + place(al, ah - lb.h - m[0] - m[2], ks.margin[0].is_auto(), ks.margin[2].is_auto(), m[0]);
            let (rx, ry) = Self::rel_offset(ks, aw, Some(ah));
            if out.baseline.is_none() {
                out.baseline = Some(lb.baseline.unwrap_or(lb.h) + y);
            }
            out.last_baseline = lb.last_baseline.map(|v| v + y).or(out.last_baseline);
            out.add(x + rx, y + ry, lb);
        }
        out.h = whole;
        out
    }

    // ───────────────────────── tables ─────────────────────────

    fn collect_table(&self, id: usize) -> TablePlan {
        let mut t = TablePlan::default();
        let mut groups: Vec<(u8, Vec<usize>, Option<usize>)> = Vec::new();
        let (mut head, mut foot) = (false, false);
        for &k in &self.boxes[id].kids {
            let s = &self.boxes[k].style;
            if s.out_of_flow() {
                t.abs.push(k);
                continue;
            }
            match s.display {
                Display::Caption => t.captions.push(k),
                // Rows that follow each other are a group, too.
                Display::Row => match groups.last_mut() {
                    Some((_, rows, None)) => rows.push(k),
                    _ => groups.push((1, vec![k], None)),
                },
                // Only the first head stands above the rest, and the first foot below.
                Display::HeaderGroup => groups.push((std::mem::replace(&mut head, true) as u8, self.boxes[k].kids.clone(), Some(k))),
                Display::FooterGroup => groups.push((1 + !std::mem::replace(&mut foot, true) as u8, self.boxes[k].kids.clone(), Some(k))),
                _ => groups.push((1, self.boxes[k].kids.clone(), Some(k))),
            }
        }
        groups.sort_by_key(|g| g.0);
        for (_, mut rows, g) in groups {
            rows.retain(|&r| !self.boxes[r].style.out_of_flow());
            // Cells do not reach into another group.
            let mut occ: std::collections::HashSet<(usize, usize)> = Default::default();
            let end = t.rows.len() + rows.len();
            t.groups.push((g, t.rows.len()..end));
            for r in rows {
                let y = t.rows.len();
                t.rows.push(r);
                let mut x = 0;
                for &c in &self.boxes[r].kids {
                    if self.boxes[c].style.out_of_flow() {
                        continue;
                    }
                    while occ.contains(&(y, x)) {
                        x += 1;
                    }
                    let (cs, rs) = self.boxes[c].span;
                    let rs = rs.min(end - y);
                    for yy in y..y + rs {
                        for xx in x..x + cs {
                            occ.insert((yy, xx));
                        }
                    }
                    t.cells.push(GItem { id: c, c: x, cs, r: y, rs });
                    x += cs;
                    t.ncols = t.ncols.max(x);
                }
            }
        }
        t
    }

    /// A row, or a group of them, as a box of its own: it paints beneath its cells, may stick
    /// and may hold boxes that are out of the flow.
    fn table_part(&self, id: usize, w: f32, h: f32, inner: Inner) -> Rc<LBox> {
        let b = &self.boxes[id];
        let mut lb = LBox { children: inner.children, pending: inner.pending, ..LBox::bare(b.node, b.style.clone(), w, h, b.seq) };
        lb.pending.extend(b.kids.iter().filter(|&&k| self.boxes[k].style.out_of_flow()).map(|&id| Pending { id, x: 0.0, y: 0.0, al: [0.0; 4] }));
        if b.style.abs_container() {
            self.resolve_pending(&mut lb, w, h, 0.0, 0.0, b.style.moved());
        } else {
            Self::set_extent(&mut lb);
        }
        Rc::new(lb)
    }

    /// Per-column min / max widths and any specified width.
    fn table_cols(&self, t: &TablePlan) -> (Vec<f32>, Vec<f32>, Vec<Option<Len>>) {
        let n = t.ncols;
        let (mut lo, mut hi, mut spec) = (vec![0.0f32; n], vec![0.0f32; n], vec![None; n]);
        for c in t.cells.iter().filter(|c| c.cs == 1) {
            let s = &self.boxes[c.id].style;
            let e = self.edges(s, 0.0);
            let pb = e[1] + e[3];
            let ci = self.content_intrinsic(c.id);
            let (mut a, mut b) = (ci.0 + pb, ci.1 + pb);
            match &s.width {
                Len::Px(w) => {
                    let w = Self::to_border_box(s, *w, pb);
                    b = w.max(a);
                    if spec[c.c].is_none() {
                        spec[c.c] = Some(Len::Px(b));
                    }
                }
                l @ Len::Pct(_) => spec[c.c] = Some(l.clone()),
                _ => {}
            }
            if let Len::Px(m) = s.min_width {
                a = a.max(m);
                b = b.max(m);
            }
            if let Len::Px(m) = s.max_width {
                b = b.min(m).max(a);
            }
            lo[c.c] = lo[c.c].max(a);
            hi[c.c] = hi[c.c].max(b);
        }
        for c in t.cells.iter().filter(|c| c.cs > 1) {
            let (a, b) = self.intrinsic(c.id);
            let r = c.c..c.c + c.cs;
            for (v, need) in [(&mut lo, a), (&mut hi, b)] {
                let have: f32 = v[r.clone()].iter().sum();
                if need > have {
                    let tot: f32 = have.max(0.0);
                    let k = c.cs as f32;
                    for x in &mut v[r.clone()] {
                        *x += (need - have) * if tot > 0.0 { *x / tot } else { 1.0 / k };
                    }
                }
            }
        }
        for i in 0..n {
            hi[i] = hi[i].max(lo[i]);
        }
        (lo, hi, spec)
    }

    /// `known` tells whether `ch` is a height that parts of cells may refer to.
    fn table(&self, id: usize, cw: f32, ch: Option<f32>, known: bool) -> Inner {
        let s = &self.boxes[id].style;
        let t = self.collect_table(id);
        let mut out = Inner::default();
        for &k in &t.abs {
            out.pending.push(Pending { id: k, x: 0.0, y: 0.0, al: [0.0; 4] });
        }
        let mut y = 0.0;
        for &c in &t.captions {
            let lb = self.layout(c, Cons { cb_w: cw, cb_h: None, w: Some(cw), h: None, shrink: false, free: false, soft: false });
            let h = lb.h;
            out.add(0.0, y, lb);
            y += h;
        }
        let n = t.ncols;
        if n == 0 {
            for k in t.groups.iter().filter_map(|g| g.0) {
                out.add(0.0, y, self.table_part(k, cw, 0.0, Inner::default()));
            }
            out.h = y;
            return out;
        }
        let (sx, sy) = if s.border_collapse { (0.0, 0.0) } else { s.border_spacing };
        let avail = (cw - sx * (n + 1) as f32).max(0.0);
        let (lo, hi, spec) = self.table_cols(&t);
        let mut w: Vec<f32>;
        if s.table_fixed && !s.width.is_auto() {
            let mut sp: Vec<Option<f32>> = vec![None; n];
            for c in t.cells.iter().filter(|c| c.r == 0) {
                if let Some(v) = self.boxes[c.id].style.width.resolve(avail) {
                    for x in &mut sp[c.c..c.c + c.cs] {
                        *x = Some(v / c.cs as f32);
                    }
                }
            }
            let used: f32 = sp.iter().flatten().sum();
            let free = sp.iter().filter(|x| x.is_none()).count();
            let each = if free > 0 { ((avail - used) / free as f32).max(0.0) } else { 0.0 };
            w = sp.into_iter().map(|x| x.unwrap_or(each)).collect();
        } else {
            let pct: Vec<Option<f32>> = spec.iter().map(|l| if let Some(Len::Pct(p)) = l { Some(avail * p / 100.0) } else { None }).collect();
            let want: Vec<f32> = (0..n).map(|i| pct[i].map(|p| p.max(lo[i])).unwrap_or(hi[i])).collect();
            let sum: f32 = want.iter().sum();
            let sum_lo: f32 = lo.iter().sum();
            if sum <= avail {
                // Grow auto columns proportionally to their max width.
                w = want.clone();
                let extra = avail - sum;
                let auto: Vec<usize> = (0..n).filter(|&i| spec[i].is_none()).collect();
                let tgt: Vec<usize> = if auto.is_empty() { (0..n).collect() } else { auto };
                let tot: f32 = tgt.iter().map(|&i| want[i].max(0.01)).sum();
                for i in tgt {
                    w[i] += extra * want[i].max(0.01) / tot;
                }
            } else {
                let room = (avail - sum_lo).max(0.0);
                let flex: f32 = (0..n).map(|i| want[i] - lo[i]).sum();
                w = (0..n).map(|i| lo[i] + if flex > 0.0 { room * (want[i] - lo[i]) / flex } else { 0.0 }).collect();
            }
        }
        let mut xs = vec![sx];
        for i in 0..n {
            let x = xs[i] + w[i] + sx;
            xs.push(x);
        }
        let nr = t.rows.len();
        // Heights in percent wait until the table has its height.
        let mut rh = vec![0.0f32; nr];
        let mut kinds: Vec<RowKind> = Vec::with_capacity(nr);
        for (i, &r) in t.rows.iter().enumerate() {
            let own = &self.boxes[r].style.height;
            rh[i] = own.resolve_opt(None).unwrap_or(0.0);
            kinds.push(RowKind { fixed: !own.is_auto(), part: part_of(own), spans: false });
        }
        let cell_w = |c: &GItem| xs[c.c + c.cs] - xs[c.c] - sx;
        let mut boxes: Vec<Rc<LBox>> = Vec::with_capacity(t.cells.len());
        let mut wide: Vec<(std::ops::Range<usize>, f32)> = Vec::new();
        let on_line = |s: &Style| !matches!(s.vertical_align, VAlign::Top | VAlign::Middle | VAlign::Bottom);
        // How far the cells of a row reach up and down from that line.
        let mut above = vec![(0.0f32, 0.0f32); nr];
        for c in &t.cells {
            let cs = &self.boxes[c.id].style;
            let cwid = cell_w(c);
            // The contents are as high as they are; the height of the cell is one for the row.
            let lb = self.layout(c.id, Cons { cb_w: cwid, cb_h: None, w: Some(cwid), h: None, shrink: false, free: true, soft: false });
            let e = self.edges(cs, cwid);
            let h = lb.h.max(cs.height.resolve_opt(None).map_or(0.0, |v| Self::to_border_box(cs, v, e[0] + e[2])));
            // Cells that say nothing else stand on the same line of text.
            if on_line(cs) {
                let base = lb.baseline.unwrap_or(lb.h - e[2]);
                let l = &mut above[c.r];
                *l = (l.0.max(base), if c.rs == 1 { l.1.max(lb.h - base) } else { l.1 });
                rh[c.r] = rh[c.r].max(l.0 + l.1);
            }
            if c.rs == 1 {
                rh[c.r] = rh[c.r].max(h);
                let kind = &mut kinds[c.r];
                kind.fixed |= !cs.height.is_auto();
                kind.part = match (kind.part, part_of(&cs.height)) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            } else {
                kinds[c.r].spans = true;
                wide.push((c.r..c.r + c.rs, h));
            }
            boxes.push(lb);
        }
        wide.sort_by_key(|(r, _)| r.len());
        for (r, h) in wide {
            let room = h - sy * (r.len() - 1) as f32;
            grow_rows(&mut rh[r.clone()], &kinds[r], room, None);
        }
        // Groups of rows, with their height and the room between their rows.
        struct Part {
            rows: std::ops::Range<usize>,
            h: f32,
            gaps: f32,
            own: Len,
            body: bool,
        }
        let mut parts: Vec<Part> = t.groups.iter().filter(|g| !g.1.is_empty()).map(|(k, r)| {
            let gaps = sy * (r.len() - 1) as f32;
            let st = k.map(|k| &self.boxes[k].style);
            let own = st.map_or(Len::Auto, |s| s.height.clone());
            let have = rh[r.clone()].iter().sum::<f32>() + gaps;
            let body = st.is_none_or(|s| !matches!(s.display, Display::HeaderGroup | Display::FooterGroup));
            Part { rows: r.clone(), h: have.max(own.resolve_opt(None).unwrap_or(0.0)), gaps, own, body }
        }).collect();
        if let Some(h) = ch {
            let whole = h - y - sy * (parts.len() + 1) as f32;
            let mut free = whole - parts.iter().map(|p| p.h).sum::<f32>();
            for p in &mut parts {
                if let Some(v) = part_of(&p.own) {
                    let more = (whole * v / 100.0 - p.h).min(free).max(0.0);
                    p.h += more;
                    free -= more;
                }
            }
            // Heads and feet only grow if there is nothing between them.
            let pick = |f: &dyn Fn(&Part) -> bool| Some(parts.iter().enumerate().filter(|(_, p)| f(p)).map(|(i, _)| i).collect::<Vec<_>>()).filter(|v| !v.is_empty());
            let to = pick(&|p| p.body && p.own.is_auto()).or_else(|| pick(&|p| p.body)).or_else(|| pick(&|_| true)).unwrap_or_default();
            let tot: f32 = to.iter().map(|&i| parts[i].h).sum();
            for &i in to.iter().filter(|_| free > 0.0) {
                parts[i].h += if tot > 0.0 { free * parts[i].h / tot } else { free / to.len() as f32 };
            }
        }
        for p in &parts {
            if ch.is_some() || !p.own.is_auto() {
                grow_rows(&mut rh[p.rows.clone()], &kinds[p.rows.clone()], p.h - p.gaps, Some(p.h));
            }
        }
        let mut ys = vec![y + sy];
        for i in 0..nr {
            let v = ys[i] + rh[i] + sy;
            ys.push(v);
        }
        // Rows become boxes so their backgrounds paint beneath the cells.
        let mut rows: Vec<Inner> = (0..nr).map(|_| Inner::default()).collect();
        for (c, lb) in t.cells.iter().zip(boxes) {
            let cs = &self.boxes[c.id].style;
            let h = ys[c.r + c.rs] - ys[c.r] - sy;
            let cwid = cell_w(c);
            let parts = (known || matches!(cs.height, Len::Px(_))) && self.has_pct_height_child(c.id);
            let mut lb = if parts { self.layout(c.id, Cons { cb_w: cwid, cb_h: Some(h), w: Some(cwid), h: Some(h), shrink: false, free: false, soft: false }) } else { lb };
            let base = lb.baseline;
            let shift = match cs.vertical_align {
                VAlign::Middle => (h - lb.used) * 0.5,
                VAlign::Bottom => h - lb.used,
                _ if on_line(cs) => above[c.r].0 - base.unwrap_or(lb.used - self.edges(cs, cwid)[2]),
                _ => 0.0,
            }
            .max(0.0);
            if (h - lb.h).abs() > 0.01 || shift > 0.0 {
                let mut nb = LBox { h, ext: (lb.ext.0, lb.ext.1.max(h)), kind: Kind::Box, ..(*lb).clone() };
                nb.children.iter_mut().for_each(|c| c.y += shift);
                nb.texts.iter_mut().for_each(|c| c.y += shift);
                nb.pending.iter_mut().for_each(|c| c.y += shift);
                lb = Rc::new(nb);
            }
            if out.baseline.is_none() {
                out.baseline = base.map(|b| b + ys[c.r] + shift);
            }
            let (rx, ry) = Self::rel_offset(cs, cwid, None);
            rows[c.r].add(xs[c.c] - sx + rx, ry, lb);
        }
        let mut rows = rows.into_iter().enumerate();
        let w = xs[n] - sx - xs[0];
        for (g, r) in t.groups {
            let mut inner = Inner::default();
            let (x, y) = if g.is_some() { (0.0, ys[r.start]) } else { (-xs[0], 0.0) };
            for (i, row) in rows.by_ref().take(r.len()) {
                let k = t.rows[i];
                let (rx, ry) = Self::rel_offset(&self.boxes[k].style, w, None);
                inner.add(rx - x, ys[i] - y + ry, self.table_part(k, w, rh[i], row));
            }
            match g {
                Some(k) => {
                    let h = if r.is_empty() { 0.0 } else { ys[r.end] - sy - y };
                    let (rx, ry) = Self::rel_offset(&self.boxes[k].style, w, None);
                    out.add(xs[0] + rx, y + ry, self.table_part(k, w, h, inner));
                }
                None => {
                    out.pending.append(&mut inner.pending);
                    out.children.append(&mut inner.children);
                }
            }
        }
        out.last_baseline = out.baseline;
        out.h = ys[nr];
        out
    }
}

/// What decides how a row of a table grows.
#[derive(Clone, Copy)]
struct RowKind {
    /// Its height is given, by itself or by one of its cells.
    fixed: bool,
    part: Option<f32>,
    /// A cell that reaches into later rows begins here.
    spans: bool,
}
/// The share of a height in percent.
fn part_of(l: &Len) -> Option<f32> {
    if let Len::Pct(p) = l { Some(*p) } else { None }
}
/// Makes rows as high as `room` together. `whole` is what their percentages refer to; without it
/// they grow for a cell that reaches over all of them.
fn grow_rows(rh: &mut [f32], kinds: &[RowKind], room: f32, whole: Option<f32>) {
    let mut free = room - rh.iter().sum::<f32>();
    if free <= 0.0 {
        return;
    }
    // First those in percent, but not above their share.
    if let Some(all) = whole {
        let mut left = 100.0f32;
        let lack: Vec<f32> = rh.iter().zip(kinds).map(|(h, k)| k.part.map_or(0.0, |p| {
            let p = p.min(left);
            left -= p;
            (all * p / 100.0 - h).max(0.0)
        })).collect();
        let sum: f32 = lack.iter().sum();
        if sum > 0.0 {
            let k = (free / sum).min(1.0);
            rh.iter_mut().zip(&lack).for_each(|(h, l)| *h += l * k);
            free -= sum * k;
            if free <= 0.01 {
                return;
            }
        }
    }
    let fixed = |k: &RowKind| k.fixed && (k.part.is_none() || whole.is_some());
    let pick = |f: &dyn Fn(usize) -> bool| (0..rh.len()).filter(|&i| f(i)).collect::<Vec<_>>();
    let spans = pick(&|i| whole.is_none() && i > 0 && kinds[i].spans);
    let loose = pick(&|i| rh[i] > 0.0 && !fixed(&kinds[i]));
    let empty = pick(&|i| rh[i] <= 0.0);
    let full = pick(&|i| rh[i] > 0.0);
    let (to, even) = if !spans.is_empty() {
        (spans, true)
    } else if !loose.is_empty() {
        (loose, false)
    } else if whole.is_none() && full.is_empty() {
        (vec![rh.len() - 1], true)
    } else if whole.is_some() && !empty.is_empty() {
        let open: Vec<usize> = empty.iter().copied().filter(|&i| !fixed(&kinds[i])).collect();
        (if open.is_empty() { empty } else { open }, true)
    } else {
        (full, false)
    };
    let sum: f32 = to.iter().map(|&i| rh[i]).sum();
    for &i in &to {
        rh[i] += if even { free / to.len() as f32 } else { free * rh[i] / sum };
    }
}

/// The room that the arrow of a select and its text need, besides its padding.
fn select_padding(s: &Style) -> [f32; 4] {
    if s.appearance_none { [0.0; 4] } else { [1.0, 16.0, 1.0, 4.0] }
}

fn imin_content(cx: &Cx, k: usize, imin: f32) -> f32 {
    // `intrinsic` pins both values to an explicit width; the content minimum may be smaller.
    let s = &cx.boxes[k].style;
    if s.width.is_auto() { imin } else { cx.intrinsic_auto_min(k).min(imin) }
}

pub fn button_label(e: &crate::dom::Element, ty: &str) -> String {
    match e.attr("value") {
        Some(v) => v.to_string(),
        None => match ty {
            "submit" => "Gönder".into(),
            "reset" => "Sıfırla".into(),
            _ => String::new(),
        },
    }
}

/// (offset before the first item, extra space between items)
fn distribute(a: Align, free: f32, n: usize) -> (f32, f32) {
    let nf = n as f32;
    match a {
        Align::Center => (free * 0.5, 0.0),
        Align::End => (free, 0.0),
        Align::Between if n > 1 && free > 0.0 => (0.0, free / (nf - 1.0)),
        Align::Around if free > 0.0 && n > 0 => (free / nf * 0.5, free / nf),
        Align::Evenly if free > 0.0 => (free / (nf + 1.0), free / (nf + 1.0)),
        _ => (0.0, 0.0),
    }
}

// ───────────────────────── cutting into columns ─────────────────────────

/// More columns than this are never made; the last one takes what is left.
const MAX_COLUMNS: usize = 1000;
/// Distances below this come from rounding.
const EPS: f32 = 0.05;

/// The share of the free room that `justify-self` puts to the left of a block in `around`, which
/// then is only as wide as its contents.
fn own_side(s: &Style, around: &Style) -> Option<f32> {
    match if s.justify_self == Align::Auto { around.justify_items } else { s.justify_self } {
        Align::Auto | Align::Normal | Align::Stretch => None,
        Align::Center => Some(0.5),
        Align::End => Some(1.0),
        _ => Some(0.0),
    }
}
/// Whether the contents of a box stand in columns.
fn in_columns(s: &Style) -> bool {
    (s.columns.is_some() || s.col_width.is_some()) && matches!(s.display, Display::Block | Display::ListItem | Display::FlowRoot | Display::InlineBlock | Display::Cell | Display::Caption)
}
/// Whether a box with this style always stays in one piece.
fn solid(s: &Style) -> bool {
    let block = matches!(s.display, Display::Block | Display::ListItem | Display::FlowRoot) || s.out_of_flow() && s.display == Display::Inline;
    !block || in_columns(s) || s.float != Side::None || s.out_of_flow() && !spread_out(s) || s.moved() || s.masked() || s.line_clamp.is_some() || s.scroller() || s.clips() && !(s.height.is_auto() && s.max_height.is_auto())
}
/// Whether a box that is out of the flow is as high as the box it hangs in, and cut with it.
fn spread_out(s: &Style) -> bool {
    s.position == Position::Absolute && (s.height.is_pct() || s.height.is_auto() && !s.inset[0].is_auto() && !s.inset[2].is_auto())
}
fn whole(b: &LBox) -> bool {
    b.kind != Kind::Box || b.control || solid(&b.style)
}

/// A line of text: where it is, and the number of boxes and texts up to its end.
#[derive(Debug, Clone, Copy)]
struct Line {
    y: f32,
    h: f32,
    kids: usize,
    texts: usize,
}

/// What stands in one long column, as ranges from top to bottom.
#[derive(Default)]
struct Strip {
    /// Ranges that cannot be cut, and those that should not be.
    hard: Vec<(f32, f32)>,
    soft: Vec<(f32, f32)>,
    /// The last lines of paragraphs, and the lowest place where a column may begin that keeps them together.
    ends: Vec<(f32, f32, f32)>,
    /// Empty room inside of boxes, which can be cut anywhere.
    open: Vec<(f32, f32)>,
    /// Where a new column has to begin.
    forced: Vec<f32>,
    /// Whether the box noted last asks for a new column before and after itself.
    asks: (bool, bool),
}

impl Strip {
    /// Notes the contents of a box with the style `s`, which begin at `t`. Returns their range.
    fn gather(&mut self, kids: &[Child], lines: &[Line], t: f32, s: &Style) -> Option<(f32, f32)> {
        let mut all: Option<(f32, f32)> = None;
        let mut grow = |r: (f32, f32)| all = Some(all.map_or(r, |a| (a.0.min(r.0), a.1.max(r.1))));
        for l in lines.iter().filter(|l| l.h > 0.0) {
            self.hard.push((t + l.y, t + l.y + l.h));
            grow((t + l.y, t + l.y + l.h));
        }
        if let [first, .., last] = lines {
            let (n, o, w) = (lines.len(), s.orphans.max(1) as usize, s.widows.max(1) as usize);
            let o1 = lines[o.min(n) - 1];
            self.soft.push((t + first.y, t + o1.y + o1.h));
            // The first lines matter more than the last ones.
            if n >= o + w {
                self.ends.push((t + lines[n - w].y, t + last.y + last.h, t + lines[n - w - o].y));
            }
        }
        let mut before: Option<&Child> = None;
        let (mut lead, mut force) = (false, false);
        for c in kids {
            let b = &c.b;
            let cs = &b.style;
            // What is in a line moves with it.
            if cs.out_of_flow() || b.kind == Kind::Inline || !lines.is_empty() && cs.float == Side::None {
                continue;
            }
            let y = t + c.y - c.down;
            self.asks = (false, false);
            let r = if whole(b) {
                self.hard.push((y, y + b.h));
                (y, y + b.h)
            } else {
                self.inside(b, y)
            };
            if cs.float == Side::None {
                force |= self.asks.0 || cs.breaks[0] == Break::Column;
            }
            let after = self.asks.1 || cs.breaks[1] == Break::Column;
            if r.1 <= r.0 {
                force |= after;
                continue;
            }
            if cs.breaks[2].avoid() {
                self.soft.push(r);
            }
            if cs.float == Side::None {
                match before {
                    // The margin after such a break stays.
                    Some(p) if force => self.forced.push((y - b.mt.get().max(0.0)).max(t + p.y - p.down + p.b.h)),
                    Some(p) if cs.breaks[0].avoid() || p.b.style.breaks[1].avoid() => {
                        self.soft.push((t + p.y - p.down + p.b.h - 4.0 * EPS, y + 4.0 * EPS));
                    }
                    Some(_) => {}
                    None => lead = force,
                }
                (before, force) = (Some(c), after);
            }
            grow(r);
        }
        self.asks = (lead || before.is_none() && force, before.is_some() && force);
        all
    }

    /// Notes a box that can be cut, with its top at `t`.
    fn inside(&mut self, b: &LBox, t: f32) -> (f32, f32) {
        let s = &b.style;
        let edge = |i: usize| if b.open(i) { 0.0 } else { s.border(i) + s.padding[i].or0(b.w).max(0.0) };
        let (end, foot) = (t + b.h, edge(2));
        if let Some(r) = &b.rim {
            // The title stays with the first of the contents.
            self.hard.push((t, t + edge(0) + r.more + 4.0 * EPS));
        }
        let from = match self.gather(&b.children, b.lines.as_deref().unwrap_or(&[]), t, s) {
            // The first piece of the contents keeps the edge above it.
            Some((a, z)) => {
                if a > t {
                    self.hard.push((t, a + 4.0 * EPS));
                }
                z
            }
            None if b.h <= 0.0 => return (t, t),
            None => {
                self.hard.push((t, t + edge(0)));
                t + edge(0)
            }
        };
        if end > from {
            let room = (end - foot).max(from);
            self.open.push((from, room));
            if foot > 0.0 {
                self.hard.push((room - if room > from || from <= t { 0.0 } else { 4.0 * EPS }, end));
            }
        }
        (t, end.max(from))
    }

    /// Joins the ranges that overlap.
    fn finish(&mut self) {
        fn join(v: &mut Vec<(f32, f32)>) {
            v.retain(|r| r.1 > r.0);
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            v.dedup_by(|b, a| {
                let over = b.0 < a.1 - EPS;
                if over {
                    a.1 = a.1.max(b.1);
                }
                over
            });
        }
        join(&mut self.hard);
        self.soft.extend_from_slice(&self.hard);
        join(&mut self.soft);
        self.forced.sort_by(f32::total_cmp);
        // What should stay together is cut nevertheless where a new column has to begin.
        for f in &self.forced {
            let i = self.soft.partition_point(|r| r.0 < f - EPS);
            if let Some(r) = i.checked_sub(1).map(|i| &mut self.soft[i]).filter(|r| r.1 > f + EPS) {
                let rest = (*f, std::mem::replace(&mut r.1, *f));
                self.soft.insert(i, rest);
            }
        }
        self.ends.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.open.retain(|r| r.1 > r.0 + EPS);
        join(&mut self.open);
    }

    /// Where the first thing at or below `y` begins.
    fn next(&self, y: f32) -> Option<f32> {
        let first = |v: &[(f32, f32)]| v.get(v.partition_point(|r| r.0 < y - EPS)).map(|r| r.0);
        // In the middle of empty room things go on at once.
        let open = self.open.get(self.open.partition_point(|r| r.1 <= y + EPS)).map(|r| r.0.max(y));
        [first(&self.hard), open].into_iter().flatten().min_by(f32::total_cmp)
    }

    /// The lowest place above `y` to cut the column that begins at `from`.
    fn cut(&self, from: f32, y: f32) -> f32 {
        let top = self.next(from).unwrap_or(from);
        for (v, ends) in [(&self.soft, &self.ends[..]), (&self.soft, &[]), (&self.hard, &[])] {
            let mut at = y;
            while at > top + EPS {
                let inside = v[..v.partition_point(|r| r.0 < at - EPS)].last().filter(|r| r.1 > at + EPS).map(|r| r.0);
                let end = || ends[..ends.partition_point(|r| r.0 < at - EPS)].last().filter(|r| r.1 > at + EPS && top <= r.2 + EPS).map(|r| r.0);
                match inside.or_else(end) {
                    Some(up) => at = up,
                    None => return at,
                }
            }
        }
        // Nothing fits: what comes first sticks out.
        self.hard.get(self.hard.partition_point(|r| r.1 <= top + EPS)).map_or(y, |r| r.1.max(y))
    }

    /// Start and end of every column when they are `h` high and all contents end at `end`.
    fn fill(&self, h: f32, end: f32) -> Vec<(f32, f32)> {
        let mut v = vec![];
        let mut from = 0.0;
        loop {
            let seen = self.next(from).unwrap_or(from);
            let forced = self.forced[self.forced.partition_point(|f| *f <= seen + EPS)..].first().copied();
            let last = v.len() + 1 >= MAX_COLUMNS;
            let mut to = if last || end <= from + h + EPS { end } else { self.cut(from, from + h) };
            let mut then = self.next(to);
            if let Some(f) = forced.filter(|f| !last && (*f < to || then.is_none_or(|n| n >= *f - EPS))) {
                (to, then) = (to.min(f), Some(f));
            }
            v.push((from, to));
            match then.filter(|_| !last && to < end - EPS) {
                Some(n) => from = n,
                None => return v,
            }
        }
    }

    /// The smallest height at which the contents fit into `n` columns.
    fn balance(&self, total: f32, n: usize) -> f32 {
        let end = total.max(0.0);
        // Every part between forced breaks gets its share of the columns.
        let mut at = vec![0.0];
        at.extend(self.forced.iter().copied().filter(|f| *f < end));
        at.push(end);
        let mut runs: Vec<(f32, usize)> = at.windows(2).map(|w| (w[1] - w[0], 1)).take(MAX_COLUMNS).collect();
        let each = |r: &(f32, usize)| r.0 / r.1 as f32;
        let n = n.max(runs.len());
        for _ in runs.len()..n {
            runs.iter_mut().max_by(|a, b| each(a).total_cmp(&each(b))).unwrap().1 += 1;
        }
        // What comes first after a break stays together with the room above it.
        let first = |from: &f32| {
            let top = self.next(*from)?;
            self.soft[..self.soft.partition_point(|r| r.0 <= top + EPS)].last().filter(|r| r.1 > top).map(|r| r.1 - from)
        };
        let low = runs.iter().map(each).chain(self.soft.iter().map(|r| r.1 - r.0)).chain(self.ends.iter().map(|r| r.1 - r.0)).chain(at[..at.len() - 1].iter().filter_map(first)).fold(0.0, f32::max);
        let last = [&self.hard, &self.open].iter().filter_map(|v| v.last()).fold(0.0, |a: f32, r| a.max(r.1));
        let fits = |h: f32| self.fill(h, last).len() <= n;
        if fits(low) {
            return low;
        }
        let (mut lo, mut hi) = (low, end.max(low));
        while hi - lo > 0.1 && hi - lo > hi * 1e-5 {
            let h = (lo + hi) * 0.5;
            if fits(h) { hi = h } else { lo = h }
        }
        // The columns need not be higher than what is in them.
        let used = |c: &(f32, f32)| {
            let end = |v: &[(f32, f32)]| v[..v.partition_point(|r| r.0 < c.1 - EPS)].last().map_or(c.0, |r| r.1.min(c.1));
            end(&self.hard).max(end(&self.open)) - c.0
        };
        let tight = self.fill(hi, last).iter().map(used).fold(low, f32::max);
        if tight < hi && fits(tight) { tight } else { hi }
    }
}

/// The columns a strip was cut into: start and end of each, and their height.
struct Cuts {
    cols: Vec<(f32, f32)>,
    h: f32,
}
#[derive(Default)]
struct Part {
    children: Vec<Child>,
    texts: Vec<TextFrag>,
}

impl Cuts {
    /// The column that holds what begins at `y`.
    fn column(&self, y: f32) -> usize {
        self.cols.partition_point(|c| c.0 <= y + EPS).max(1) - 1
    }
    /// The column something that ends at `y` reaches.
    fn reach(&self, y: f32) -> usize {
        self.cols.partition_point(|c| c.0 < y - EPS).max(1) - 1
    }

    /// Hands out the contents of a box that begins at `t` of the strip. `top` tells where
    /// the piece of the box in a column begins.
    fn deal(&self, kids: &[Child], texts: &[TextFrag], lines: &[Line], t: f32, top: &dyn Fn(usize) -> f32, out: &mut Vec<Part>) {
        let first = self.column(t);
        let part = |out: &mut Vec<Part>, k: usize| {
            if out.len() <= k - first {
                out.resize_with(k - first + 1, Part::default);
            }
            k - first
        };
        let (mut line, mut row, mut next) = (0, 0, 0);
        let mut upto = |out: &mut Vec<Part>, end: usize| {
            while next < end {
                while row < lines.len() && next >= lines[row].texts {
                    row += 1;
                }
                // Bullets follow after the lines and belong to the first one.
                let k = lines.get(row).map_or(first, |l| self.column(t + l.y).max(first));
                let f = &texts[next];
                let i = part(out, k);
                out[i].texts.push(TextFrag { y: t + f.y - top(k), ..f.clone() });
                next += 1;
            }
        };
        for (i, c) in kids.iter().enumerate() {
            upto(out, c.at.min(texts.len()));
            while line + 1 < lines.len() && i >= lines[line].kids {
                line += 1;
            }
            let s = &c.b.style;
            let flows = lines.is_empty() || s.float != Side::None || s.out_of_flow();
            let dy = c.down;
            let y = if flows { t + c.y - dy } else { t + lines[line].y };
            let k = self.column(y).max(first);
            if flows && !whole(&c.b) {
                for (i, (j, b)) in self.pieces(&c.b, y).into_iter().enumerate() {
                    let (from, j) = (if i == 0 { y } else { self.cols[j].0 }, j.max(first));
                    let p = part(out, j);
                    let p = &mut out[p];
                    p.children.push(Child { x: c.x, y: from - top(j) + dy, b, at: p.texts.len(), ..c.clone() });
                }
            } else {
                let p = part(out, k);
                let p = &mut out[p];
                p.children.push(Child { y: t + c.y - top(k), at: p.texts.len(), ..c.clone() });
            }
        }
        upto(out, texts.len());
    }

    /// The pieces of a box with its top at `t`, each with its column.
    fn pieces(&self, b: &Rc<LBox>, t: f32) -> Vec<(usize, Rc<LBox>)> {
        let (first, last) = (self.column(t), self.reach(t + b.h).max(self.column(t)));
        // What sticks out at the bottom may be in later columns than the box itself.
        if self.reach(t + if b.style.cuts().1 { b.h } else { b.h.max(b.ext.1) }) <= first {
            return vec![(first, b.clone())];
        }
        let top = |k: usize| if k <= first { t } else { self.cols[k].0 };
        let mut parts = Vec::new();
        self.deal(&b.children, &b.texts, b.lines.as_deref().unwrap_or(&[]), t, &top, &mut parts);
        let n = parts.len().max(last - first + 1);
        parts.resize_with(n, Part::default);
        // A box that goes on in the next column fills this one.
        let high = |k: usize| (if k < last { (self.cols[k].0 + self.h).max(self.cols[k].1) } else { t + b.h } - top(k)).max(0.0);
        let (mut above, mut below) = (0.0, (first..=last).map(high).sum::<f32>());
        let mut out = Vec::with_capacity(n);
        for (i, p) in parts.into_iter().enumerate() {
            let k = first + i;
            if k > last && p.children.is_empty() && p.texts.is_empty() {
                continue;
            }
            let h = high(k);
            below = (below - h).max(0.0);
            let mut l = LBox { children: p.children, texts: p.texts, first_frag: k == first && b.first_frag, last_frag: k >= last && b.last_frag, cut: (above, below), ..LBox::bare(b.node, b.style.clone(), b.w, h, b.seq) };
            above += h;
            if k == first {
                (l.baseline, l.last_baseline, l.rim) = (b.baseline, b.last_baseline, b.rim);
            }
            Cx::set_extent(&mut l);
            out.push((k, Rc::new(l)));
        }
        out
    }
}

struct GItem {
    id: usize,
    c: usize,
    cs: usize,
    r: usize,
    rs: usize,
}
struct GridPlan {
    items: Vec<GItem>,
    cols: Vec<Track>,
    rows: Vec<Track>,
}
#[derive(Default)]
struct TablePlan {
    rows: Vec<usize>,
    cells: Vec<GItem>,
    captions: Vec<usize>,
    abs: Vec<usize>,
    ncols: usize,
    /// Groups with their rows; rows outside of a group are on their own.
    groups: Vec<(Option<usize>, std::ops::Range<usize>)>,
}

type Names = Vec<(usize, String)>;

fn expand_template(t: &Template, avail: Option<f32>, gap: f32) -> (Vec<Track>, Names, Option<usize>) {
    let mut v = t.tracks.clone();
    let Some((at, rep, fit)) = &t.auto_repeat else { return (v, t.names.clone(), None) };
    let sz = |t: &Track| {
        let a = avail.unwrap_or(0.0);
        let g = |s: &TrackSize| if let TrackSize::Len(l) = s { l.resolve(a) } else { None };
        g(&t.max).or_else(|| g(&t.min)).unwrap_or(0.0).max(g(&t.min).unwrap_or(0.0))
    };
    let n = match avail {
        Some(a) => {
            let fixed: f32 = v.iter().map(|t| sz(t) + gap).sum();
            let one: f32 = rep.iter().map(|t| sz(t) + gap).sum();
            if one > 0.0 { (((a - fixed + gap + 0.01) / one).floor() as usize).clamp(1, 500) } else { 1 }
        }
        None => 1,
    };
    let ins: Vec<Track> = (0..n).flat_map(|_| rep.iter().cloned()).collect();
    let k = ins.len();
    v.splice(at..at, ins);
    let names = t.names.iter().map(|(i, s)| (if i > at { i + k } else { *i }, s.clone())).collect();
    (v, names, fit.then_some(*at))
}

/// Grid track sizing given per-track min/max content contributions.
/// What an item of a grid needs of the tracks `r` it stands in: at least, and for its contents
/// at their narrowest and widest.
struct Need {
    r: std::ops::Range<usize>,
    min: f32,
    lo: f32,
    hi: f32,
}
/// Whether an item in these tracks may become smaller than its contents. `asked`: by its style.
fn may_shrink(tr: &[Track], asked: bool) -> bool {
    asked || tr.len() > 1 && tr.iter().any(|t| t.fr().is_some())
}

/// Deals `more` out to the tracks `to`, to all the same as far as they have `room`.
/// What is left then goes to those in `past`.
fn deal_out(to: &[usize], more: f32, room: impl Fn(usize) -> f32, past: impl Fn(usize) -> bool, mut add: impl FnMut(usize, f32)) {
    let mut open: Vec<(usize, f32, f32)> = to.iter().map(|&i| (i, room(i).max(0.0), 0.0)).collect();
    // The tracks with the least room are full first.
    open.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (mut left, n) = (more, open.len());
    for (k, t) in open.iter_mut().enumerate() {
        t.2 = t.1.min(left / (n - k) as f32);
        left -= t.2;
    }
    if left > 0.01 {
        let some = open.iter().filter(|t| past(t.0)).count();
        let each = left / if some > 0 { some } else { n } as f32;
        open.iter_mut().filter(|t| some == 0 || past(t.0)).for_each(|t| t.2 += each);
    }
    open.iter().for_each(|t| add(t.0, t.2));
}

/// The least sizes of tracks and those they grow to, before free room is given to them.
fn track_limits(tr: &[Track], needs: &[Need], avail: Option<f32>, gap: f32) -> (Vec<f32>, Vec<f32>) {
    // Sizes that depend on the contents are 1 (at the narrowest), 2 (`auto`) or 3 (at the widest).
    let known = |t: &TrackSize| match t {
        TrackSize::Len(Len::MinContent) => Err(1),
        TrackSize::Len(Len::MaxContent) => Err(3),
        TrackSize::Len(Len::Pct(_) | Len::Calc(_)) if avail.is_none() => Err(2),
        TrackSize::Len(l) => l.resolve(avail.unwrap_or(0.0)).map(|v| v.max(0.0)).ok_or(2),
        _ => Err(2),
    };
    let min: Vec<Result<f32, u8>> = tr.iter().map(|t| known(&t.min)).collect();
    let max: Vec<Result<f32, u8>> = tr.iter().map(|t| known(&t.max)).collect();
    let most = |i: usize| match &tr[i].max {
        TrackSize::Fit(l) => l.resolve_opt(avail).unwrap_or(f32::INFINITY),
        _ => f32::INFINITY,
    };
    let is_fr = |i: usize| tr[i].fr().is_some();
    let mut base: Vec<f32> = min.iter().map(|m| m.unwrap_or(0.0)).collect();
    // Without an end as long as nothing stands in them.
    let mut limit: Vec<f32> = max.iter().map(|m| m.unwrap_or(f32::INFINITY)).collect();
    for n in needs.iter().filter(|n| n.r.len() == 1 && !is_fr(n.r.start)) {
        let i = n.r.start;
        let of = |k: u8, auto: f32| [auto, n.lo, auto, n.hi][k as usize];
        if let Err(k) = min[i] {
            base[i] = base[i].max(of(k, n.min));
        }
        if let Err(k) = max[i] {
            let v = of(k, n.hi).min(most(i));
            limit[i] = if limit[i].is_finite() { limit[i].max(v) } else { v };
        }
    }
    let settle = |base: &[f32], limit: &mut [f32]| limit.iter_mut().zip(base).for_each(|(l, b)| *l = l.max(*b));
    settle(&base, &mut limit);
    let flex = |n: &Need| n.r.clone().any(is_fr);
    // Items over more and more tracks; those in flexible ones all together at the end.
    let mut wide: Vec<(usize, &Need)> = needs.iter().filter(|n| n.r.len() > 1 || flex(n)).map(|n| (if flex(n) { usize::MAX } else { n.r.len() }, n)).collect();
    wide.sort_by_key(|n| n.0);
    for group in wide.chunk_by(|a, b| a.0 == b.0) {
        let fr = group[0].0 == usize::MAX;
        for phase in 0..3 {
            let from = [[1, 2, 3], [1, 3, 3], [3, 3, 3]][phase];
            let mut plan = vec![0.0f32; tr.len()];
            for (_, n) in group {
                let need = [n.min, n.lo, n.hi][phase] - gap * (n.r.len() - 1) as f32;
                let more = need - base[n.r.clone()].iter().sum::<f32>();
                let to: Vec<usize> = n.r.clone().filter(|&i| more > 0.0 && min[i].is_err_and(|k| from.contains(&k)) && is_fr(i) == fr).collect();
                let sum: f32 = to.iter().filter_map(|&i| tr[i].fr()).sum();
                let mut add = |i: usize, v: f32| plan[i] = plan[i].max(v);
                if sum > 0.0 {
                    // Flexible tracks by their factors.
                    to.iter().for_each(|&i| add(i, more * tr[i].fr().unwrap_or(0.0) / sum));
                } else if !to.is_empty() {
                    deal_out(&to, more, |i| if fr { 0.0 } else { limit[i] - base[i] }, |i| max[i].is_err_and(|k| phase < 2 || k > 1), add);
                }
            }
            base.iter_mut().zip(plan).for_each(|(b, p)| *b += p);
            settle(&base, &mut limit);
        }
        let mut open = vec![false; tr.len()];
        for phase in 0..if fr { 0 } else { 2 } {
            let from = [[1, 2, 3], [2, 3, 3]][phase];
            let size: Vec<f32> = limit.iter().zip(&base).map(|(l, b)| if l.is_finite() { *l } else { *b }).collect();
            let mut plan = vec![None::<f32>; tr.len()];
            for (_, n) in group {
                let more = [n.lo, n.hi][phase] - gap * (n.r.len() - 1) as f32 - size[n.r.clone()].iter().sum::<f32>();
                let to: Vec<usize> = n.r.clone().filter(|&i| max[i].is_err_and(|k| from.contains(&k))).collect();
                to.iter().for_each(|&i| plan[i] = Some(plan[i].unwrap_or(0.0)));
                if more > 0.0 && !to.is_empty() {
                    deal_out(&to, more, |i| if open[i] || !limit[i].is_finite() { most(i) - size[i] } else { 0.0 }, |_| true, |i, v| plan[i] = plan[i].map(|p| p.max(v)));
                }
            }
            for (i, p) in plan.into_iter().enumerate().filter_map(|(i, p)| Some((i, p?))) {
                open[i] = !limit[i].is_finite();
                limit[i] = (size[i] + p).min(most(i).max(size[i]));
            }
        }
    }
    (0..tr.len()).for_each(|i| if !limit[i].is_finite() && !is_fr(i) { limit[i] = base[i] });
    (base, limit)
}

/// The size of `1fr` in a grid that is as large as its contents, whose tracks are `base` large at least.
fn fr_unit(tr: &[Track], base: &[f32], needs: &[Need], gap: f32) -> f32 {
    let own = tr.iter().zip(base).filter_map(|(t, b)| Some(b / t.fr()?.max(1.0))).fold(0.0, f32::max);
    needs.iter().fold(own, |unit, n| {
        let mut flex: Vec<(f32, f32)> = n.r.clone().filter_map(|i| Some((tr[i].fr()?, base[i]))).collect();
        let mut left = n.hi - gap * (n.r.len() - 1) as f32 - n.r.clone().filter(|&i| tr[i].fr().is_none()).map(|i| base[i]).sum::<f32>();
        loop {
            let sum: f32 = flex.iter().map(|f| f.0).sum();
            if sum <= 0.0 {
                return unit;
            }
            let one = (left / sum.max(1.0)).max(0.0);
            // Those that are larger anyway leave the rest to the others.
            let before = flex.len();
            flex.retain(|f| {
                let fits = one * f.0 >= f.1 - 0.01;
                left -= if fits { 0.0 } else { f.1 };
                fits
            });
            if flex.len() == before {
                return unit.max(one);
            }
        }
    })
}

/// `avail`: the size of the grid, or how small and how large it may get if it is as large as its contents.
fn size_tracks(tr: &[Track], needs: &[Need], avail: Result<f32, (f32, f32)>, gap: f32, stretch: bool) -> Vec<f32> {
    let n = tr.len();
    let gaps = gap * n.saturating_sub(1) as f32;
    let (mut base, limit) = track_limits(tr, needs, avail.ok(), gap);
    let is_fr = |i: usize| tr[i].fr().is_some();
    let av = match avail {
        Ok(av) => av,
        Err((least, most)) => {
            // As large as the contents want it.
            let mut all: Vec<f32> = (0..n).map(|i| if is_fr(i) { base[i] } else { limit[i] }).collect();
            let unit = fr_unit(tr, &all, needs, gap);
            all.iter_mut().zip(tr).for_each(|(b, t)| *b = b.max(unit * t.fr().unwrap_or(0.0)));
            let sum = all.iter().sum::<f32>() + gaps;
            if sum >= least && sum <= most {
                return all;
            }
            // Without flexible tracks a largest height does not make them smaller.
            if !(0..n).any(is_fr) {
                base.clone_from(&all);
            }
            sum.min(most).max(least)
        }
    };
    // Maximize non-flexible tracks up to their growth limit.
    let mut free = av - gaps - base.iter().sum::<f32>();
    for _ in 0..n {
        let open: Vec<usize> = (0..n).filter(|&i| !is_fr(i) && limit[i] - base[i] > 0.01).collect();
        if free <= 0.01 || open.is_empty() {
            break;
        }
        let each = free / open.len() as f32;
        for i in open {
            let add = each.min(limit[i] - base[i]);
            base[i] += add;
            free -= add;
        }
    }
    // Flexible tracks
    let fr = |i: usize| tr[i].fr().unwrap_or(0.0);
    let mut inflexible = vec![false; n];
    let unit = loop {
        let used: f32 = (0..n).filter(|&i| !is_fr(i) || inflexible[i]).map(|i| base[i]).sum();
        let sum: f32 = (0..n).filter(|&i| is_fr(i) && !inflexible[i]).map(fr).sum();
        let u = (av - gaps - used).max(0.0) / sum.max(1.0);
        match (0..n).find(|&i| is_fr(i) && !inflexible[i] && u * fr(i) < base[i] - 0.01) {
            Some(i) => inflexible[i] = true,
            None => break u,
        }
    };
    (0..n).filter(|&i| is_fr(i) && !inflexible[i]).for_each(|i| base[i] = base[i].max(unit * fr(i)));
    if stretch {
        let free = av - gaps - base.iter().sum::<f32>();
        let autos: Vec<usize> = (0..n).filter(|&i| matches!(tr[i].max, TrackSize::Len(Len::Auto))).collect();
        if free > 0.0 {
            autos.iter().for_each(|&i| base[i] += free / autos.len() as f32);
        }
    }
    base
}

// ───────────────────────── inline helpers ─────────────────────────

#[derive(Debug, Clone)]
enum Tok {
    Text { text: Rc<str>, w: f32, bx: usize },
    Space { w: f32, bx: usize, tab: bool },
    /// The end of a line: `<br>`, or a line break that is kept.
    Break,
    Open(usize),
    Close(usize),
    Atom(usize),
    Float(usize),
    Abs(usize),
}

/// Unbreakable run of inline content, optionally followed by a collapsible space.
#[derive(Debug, Default)]
struct Seg {
    toks: Vec<Tok>,
    w: f32,
    min_w: f32,
    space: f32,
    /// Width of the hyphen it gets when the line ends behind it.
    hyphen: f32,
    newline: bool,
    wraps: bool,
}

struct SegBuilder<'a, 'b> {
    cx: &'a Cx<'b>,
    /// Whether lines may be broken beside a box: what holds it decides.
    wraps: bool,
    room: Option<(f32, Option<f32>)>,
    segs: Vec<Seg>,
    cur: Seg,
    /// Last emitted character was a collapsible space.
    space: bool,
    wrap: Wrap,
    /// Whether the text before lets a line end behind it.
    may: bool,
}

/// Where a word may be divided. A hyphen takes its place if that happens.
const SOFT: char = '\u{ad}';

impl SegBuilder<'_, '_> {
    fn end_seg(&mut self, wraps: bool) {
        if !self.cur.toks.is_empty() {
            self.cur.wraps |= wraps;
            self.segs.push(std::mem::take(&mut self.cur));
        }
    }
    fn finish(&mut self) {
        self.end_seg(true);
    }
    /// A line may end here. Boxes that have just been opened go with what follows.
    fn cut(&mut self) {
        let n = self.cur.toks.iter().rposition(|t| !matches!(t, Tok::Open(_))).map_or(0, |i| i + 1);
        if n > 0 {
            let toks = self.cur.toks.split_off(n);
            let w: f32 = toks.iter().map(|t| if let Tok::Open(k) = t { self.cx.boxes[*k].style.edge(3) } else { 0.0 }).sum();
            self.widen(-w, -w);
            if let Some(Tok::Text { text, bx, .. }) = self.cur.toks.iter().rfind(|t| !matches!(t, Tok::Close(_))) {
                if text.ends_with(SOFT) {
                    self.cur.hyphen = self.cx.hyphen(*bx);
                }
            }
            self.end_seg(true);
            self.cur = Seg { toks, w, min_w: w, ..Seg::default() };
        }
    }
    fn widen(&mut self, w: f32, min: f32) {
        self.cur.w += w;
        self.cur.min_w += min;
    }
    /// The space at the end is followed by something.
    fn fill(&mut self) {
        let w = std::mem::take(&mut self.cur.space);
        self.widen(w, w);
    }
    fn word(&mut self, t: &str, bx: usize) {
        if t.is_empty() {
            return;
        }
        let s = &self.cx.boxes[bx].style;
        let w = self.cx.fonts.measure(t, &s.font, s.letter_spacing);
        self.fill();
        self.widen(w, if s.break_all && s.white_space.wraps() { w.min(s.font.size) } else { w });
        self.cur.wraps |= s.white_space.wraps();
        self.cur.toks.push(Tok::Text { text: t.into(), w, bx });
        self.space = false;
    }
    fn item(&mut self, k: usize) {
        let b = &self.cx.boxes[k];
        let s = &b.style;
        match &b.kind {
            BKind::Text(t) if b.marker.is_some() => {
                // `<wbr>`: spaces around it are neighbours.
                self.cur.toks.push(Tok::Text { text: (**t).into(), w: 0.0, bx: k });
                self.end_seg(true);
                self.wrap.stop();
                if let [.., a, b] = &mut self.segs[..] {
                    if self.space && b.w == 0.0 && !b.newline && !a.newline {
                        b.space += std::mem::take(&mut a.space);
                    }
                }
            }
            BKind::Text(t) => self.text(t, k),
            BKind::Br => {
                self.wrap.stop();
                self.cur.newline = true;
                self.cur.toks.push(Tok::Break);
                self.space = true;
                self.end_seg(true);
            }
            _ if s.out_of_flow() => self.cur.toks.push(Tok::Abs(k)),
            _ if s.float != Side::None => self.cur.toks.push(Tok::Float(k)),
            BKind::Normal if s.display == Display::Inline => {
                let l = s.edge(3);
                self.widen(l, l);
                self.cur.toks.push(Tok::Open(k));
                let wraps = std::mem::replace(&mut self.wraps, s.white_space.wraps());
                for &c in &b.kids {
                    self.item(c);
                }
                self.wraps = wraps;
                // Behind text that must not be divided a line may end.
                self.may |= wraps;
                // Closing edges stick to the preceding content.
                let r = s.edge(1);
                if let (true, Some(l)) = (self.cur.toks.is_empty(), self.segs.last_mut()) {
                    l.w += r;
                    l.min_w += r;
                    l.toks.push(Tok::Close(k));
                } else {
                    self.widen(r, r);
                    self.cur.toks.push(Tok::Close(k));
                }
            }
            _ => {
                let wraps = self.wraps;
                if self.wrap.before(Wrap::OBJECT, || None, false) && self.may {
                    self.cut();
                }
                let (lo, hi) = self.room.map_or_else(|| self.cx.outer_intrinsic(k), |r| (0.0, self.cx.outer_width(k, r)));
                self.fill();
                self.widen(hi, lo);
                self.cur.wraps = true;
                self.cur.toks.push(Tok::Atom(k));
                self.space = false;
                self.may = wraps;
                if wraps {
                    self.end_seg(true);
                }
            }
        }
    }
    fn push_space(&mut self, w: f32, bx: usize, wraps: bool, tab: bool) {
        self.fill();
        self.cur.space = w;
        self.cur.toks.push(Tok::Space { w, bx, tab });
        self.may = wraps;
        if wraps {
            self.end_seg(true);
        } else if !self.cx.boxes[bx].style.white_space.collapses() {
            self.fill();
        }
    }
    fn text(&mut self, t: &str, bx: usize) {
        let s = &self.cx.boxes[bx].style;
        let ws = s.white_space;
        let sp = self.cx.fonts.measure(" ", &s.font, s.letter_spacing);
        let mut st = 0;
        let mut at = 0;
        while let Some(c) = t[at..].chars().next() {
            let i = at;
            at += c.len_utf8();
            if c == '\n' && ws.keeps_newlines() {
                self.word(&t[st..i], bx);
                self.cur.newline = true;
                self.cur.toks.push(Tok::Break);
                self.space = true;
                self.end_seg(true);
                self.wrap.stop();
                st = i + 1;
            } else if matches!(c, ' ' | '\n' | '\t' | '\r' | '\x0c') {
                self.word(&t[st..i], bx);
                self.wrap.stop();
                st = i + 1;
                if ws.collapses() {
                    if !self.space {
                        self.space = true;
                        self.push_space(sp, bx, ws.wraps(), false);
                    }
                } else if c != '\r' {
                    self.push_space(if c == '\t' { sp * 8.0 } else { sp }, bx, ws.wraps(), c == '\t');
                }
            } else {
                let may = std::mem::replace(&mut self.may, ws.wraps());
                if self.wrap.before(c, || t[at..].chars().next(), s.keep_all) && may {
                    self.word(&t[st..i], bx);
                    self.cut();
                    st = i;
                }
                if c.is_ascii_alphanumeric() {
                    at += self.wrap.skip(&t.as_bytes()[at..]);
                }
            }
        }
        self.word(&t[st..], bx);
    }
}

enum LItem {
    Text { x: f32, w: f32, text: String, bx: usize },
    /// So many spaces, or none for a tab.
    Space { x: f32, w: f32, bx: usize, n: usize },
    Break,
    Open(OpenInl),
    Close { x: f32, bx: usize },
    Atom { x: f32, bx: usize, b: Rc<LBox>, m: [f32; 4] },
    Abs { x: f32, bx: usize },
}
#[derive(Clone)]
struct OpenInl {
    x: f32,
    bx: usize,
    first: bool,
}

struct LineBuilder<'a, 'b> {
    cx: &'a Cx<'b>,
    cs: &'a Rc<Style>,
    cw: f32,
    ch: Option<f32>,
    y: f32,
    items: Vec<LItem>,
    open: Vec<usize>,
    x: f32,
    left: f32,
    right: f32,
    trail: f32,
    /// Floats that come below the line.
    wait: Vec<usize>,
    lines: usize,
    /// Whether to write down where the lines are.
    note: bool,
    clamp: usize,
    done: bool,
}

impl LineBuilder<'_, '_> {
    fn start_line(&mut self, fl: &Floats, ox: f32, oy: f32) {
        let h = self.cx.line_height(self.cs);
        let (l, r) = fl.band(oy + self.y, h, ox, ox + self.cw);
        self.left = l - ox;
        self.right = r - ox;
    }

    /// Goes to the next line, or below floats, if there is no room here.
    fn fit(&mut self, segs: &[Seg], out: &mut Inner, fl: &mut Floats, ox: f32, oy: f32) {
        let sg = &segs[0];
        // A word that is divided needs room for its hyphen, unless more of it comes along.
        let fits = |x: f32, room: f32| {
            let mut w = x;
            for s in segs {
                w += s.w;
                if w > room + 0.02 || w + s.hyphen <= room + 0.02 {
                    return w <= room + 0.02;
                }
            }
            true
        };
        // Nothing that has no width needs a line of its own, even behind a space that hangs over.
        if sg.wraps && sg.w > 0.0 && self.has_content() && !fits(self.x, self.right - self.left) {
            self.finish_line(out, fl, ox, oy, false);
            if self.done {
                return;
            }
        }
        while !self.has_content() && sg.w > (self.right - self.left).max(0.0) + 0.02 && self.right - self.left < self.cw - 0.5 {
            let Some(n) = fl.next_edge(oy + self.y) else { break };
            self.y = n - oy;
            self.start_line(fl, ox, oy);
        }
    }

    /// A float goes beside what stands on the line already, and `ahead` of text that comes before it. It waits for the end of the line if there is
    /// no room, or if it cannot be as high as the line.
    fn float(&mut self, k: usize, ahead: f32, out: &mut Inner, fl: &mut Floats, ox: f32, oy: f32) {
        let clear = self.cx.boxes[k].style.clear;
        let y = oy + self.y;
        let held = || clear != Side::None && fl.clear(clear) > y + 0.01 || fl.list.last().is_some_and(|(f, _)| f.y > y + 0.01);
        let used = self.x + if ahead > 0.0 { ahead } else { -self.trail };
        if !self.wait.is_empty() || (used > 0.0 || self.has_content()) && (used + self.cx.outer_width(k, (self.cw, self.ch)) > self.right - self.left + 0.02 || held()) {
            self.wait.push(k);
        } else {
            self.cx.place_float(k, self.cw, self.ch, fl, ox, oy, self.y, out);
            self.start_line(fl, ox, oy);
        }
    }

    fn late_floats(&mut self, out: &mut Inner, fl: &mut Floats, ox: f32, oy: f32) {
        for k in std::mem::take(&mut self.wait) {
            self.cx.place_float(k, self.cw, self.ch, fl, ox, oy, self.y, out);
        }
    }

    fn has_content(&self) -> bool {
        self.items.iter().any(|i| match i {
            LItem::Space { bx, .. } => !self.cx.boxes[*bx].style.white_space.collapses(),
            i => matches!(i, LItem::Text { .. } | LItem::Atom { .. }),
        })
    }

    fn place(&mut self, sg: &Seg, out: &mut Inner, fl: &mut Floats, ox: f32, oy: f32) {
        let cx = self.cx;
        for t in &sg.toks {
            if self.done {
                return;
            }
            match t {
                Tok::Text { text, w, bx } => {
                    let s = &cx.boxes[*bx].style;
                    let avail = self.right - self.left;
                    if (s.break_word || s.break_all) && s.white_space.wraps() && self.x + w > avail + 0.02 {
                        self.break_text(text, *bx, out, fl, ox, oy);
                    } else {
                        self.push_text(text, *w, *bx);
                    }
                }
                Tok::Space { w, bx, tab } => {
                    let collapses = cx.boxes[*bx].style.white_space.collapses();
                    if collapses && !self.has_content() {
                        continue;
                    }
                    match self.items.last_mut() {
                        Some(LItem::Space { w: all, bx: b, n, .. }) if b == bx && !collapses && *n > 0 && !tab => (*all, *n) = (*all + w, *n + 1),
                        _ => self.items.push(LItem::Space { x: self.x, w: *w, bx: *bx, n: !tab as usize }),
                    }
                    self.x += w;
                    if collapses {
                        self.trail = *w;
                    }
                }
                // It makes a line even where there is nothing else.
                Tok::Break => self.items.push(LItem::Break),
                Tok::Open(k) => {
                    let s = &cx.boxes[*k].style;
                    self.x += s.margin[3].or0(self.cw);
                    self.items.push(LItem::Open(OpenInl { x: self.x, bx: *k, first: true }));
                    self.x += s.border(3) + s.padding[3].or0(self.cw);
                    self.open.push(*k);
                }
                Tok::Close(k) => {
                    let s = &cx.boxes[*k].style;
                    self.x += s.border(1) + s.padding[1].or0(self.cw);
                    self.items.push(LItem::Close { x: self.x, bx: *k });
                    self.x += s.margin[1].or0(self.cw);
                    self.open.retain(|o| o != k);
                }
                Tok::Atom(k) => {
                    let s = &cx.boxes[*k].style;
                    let b = cx.layout(*k, Cons { cb_w: self.cw, cb_h: self.ch, w: None, h: None, shrink: true, free: false, soft: false });
                    let m: [f32; 4] = std::array::from_fn(|i| s.margin[i].or0(self.cw));
                    let w = b.w + m[1] + m[3];
                    self.items.push(LItem::Atom { x: self.x + m[3], bx: *k, b, m });
                    self.x += w;
                    self.trail = 0.0;
                }
                Tok::Abs(k) => self.items.push(LItem::Abs { x: self.x, bx: *k }),
                Tok::Float(_) => {}
            }
        }
    }

    fn push_text(&mut self, t: &str, w: f32, bx: usize) {
        if let [.., LItem::Text { w: pw, text, bx: pb, .. }] = self.items.as_mut_slice() {
            if *pb == bx {
                text.push_str(t);
                *pw += w;
                self.x += w;
                self.trail = 0.0;
                return;
            }
        }
        // Words and the spaces between them make one fragment, if they are in the same box.
        let (mut from, mut all) = (self.x, String::new());
        if let Some(&LItem::Space { x: at, bx: b, n, .. }) = self.items.last().filter(|_| self.cs.text_align != TextAlign::Justify) {
            if b == bx && n > 0 {
                self.items.pop();
                if let Some(LItem::Text { x, text, w: pw, .. }) = self.items.last_mut().filter(|i| matches!(i, LItem::Text { bx: b, .. } if *b == bx)) {
                    text.extend(std::iter::repeat_n(' ', n));
                    text.push_str(t);
                    *pw = self.x + w - *x;
                    self.x += w;
                    self.trail = 0.0;
                    return;
                }
                (from, all) = (at, " ".repeat(n));
            }
        }
        all.push_str(t);
        self.items.push(LItem::Text { x: from, w: self.x + w - from, text: all, bx });
        self.x += w;
        self.trail = 0.0;
    }

    fn break_text(&mut self, t: &str, bx: usize, out: &mut Inner, fl: &mut Floats, ox: f32, oy: f32) {
        let s = &self.cx.boxes[bx].style;
        let face = self.cx.fonts.face(&s.font);
        let mut buf = String::new();
        let mut bw = 0.0;
        for c in t.chars() {
            let w = self.cx.fonts.advance(&s.font, &face, c) + s.letter_spacing;
            if self.x + bw + w > self.right - self.left + 0.02 && (!buf.is_empty() || self.has_content()) {
                if !buf.is_empty() {
                    self.push_text(&buf, bw, bx);
                }
                self.finish_line(out, fl, ox, oy, false);
                if self.done {
                    return;
                }
                buf.clear();
                bw = 0.0;
            }
            buf.push(c);
            bw += w;
        }
        self.push_text(&buf, bw, bx);
    }

    /// Text metrics (ascent, descent) including half-leading.
    fn metrics(&self, s: &Style) -> (f32, f32) {
        self.cx.strut(s)
    }

    fn truncate(&mut self, avail: f32) {
        // Drops trailing content and appends an ellipsis.
        while let Some(it) = self.items.last_mut() {
            match it {
                LItem::Text { x, w, text, bx } => {
                    let s = &self.cx.boxes[*bx].style;
                    let ew = self.cx.fonts.measure("…", &s.font, s.letter_spacing);
                    let room = avail - *x - ew;
                    if room > 0.0 || *x <= 0.01 {
                        let face = self.cx.fonts.face(&s.font);
                        let (mut acc, mut cut) = (0.0, 0);
                        for (i, c) in text.char_indices() {
                            let cw = self.cx.fonts.advance(&s.font, &face, c) + s.letter_spacing;
                            if acc + cw > room {
                                break;
                            }
                            acc += cw;
                            cut = i + c.len_utf8();
                        }
                        text.truncate(cut);
                        let tl = text.trim_end().len();
                        text.truncate(tl);
                        text.push('…');
                        *w = self.cx.fonts.measure(text, &s.font, s.letter_spacing);
                        self.x = *x + *w;
                        return;
                    }
                    self.items.pop();
                }
                LItem::Open(_) | LItem::Abs { .. } => return,
                _ => {
                    self.items.pop();
                }
            }
        }
    }

    fn finish_line(&mut self, out: &mut Inner, fl: &mut Floats, ox: f32, oy: f32, forced: bool) {
        let cx = self.cx;
        // A collapsible space at the end goes away, and what is kept there hangs over.
        let ws = |bx: usize| cx.boxes[bx].style.white_space;
        // Only `<wbr>` has a mark.
        let gap = |bx: usize| cx.boxes[bx].marker.is_some();
        let last = self.items.iter().rposition(|i| match i {
            LItem::Space { bx, .. } => !ws(*bx).collapses(),
            LItem::Text { bx, .. } if gap(*bx) => false,
            i => !matches!(i, LItem::Close { .. } | LItem::Open(_) | LItem::Abs { .. } | LItem::Break),
        });
        let mut gone = 0.0;
        for mut it in self.items.split_off(last.map_or(0, |i| i + 1)) {
            match &mut it {
                LItem::Space { w, .. } => {
                    gone += *w;
                    continue;
                }
                LItem::Close { x, .. } | LItem::Abs { x, .. } | LItem::Text { x, .. } => *x -= gone,
                LItem::Open(o) => o.x -= gone,
                _ => {}
            }
            self.items.push(it);
        }
        self.x -= gone;
        let mut end = if forced { End::Text } else if gone > 0.0 { End::Space } else { End::Word };
        if end == End::Word {
            let last = self.items.iter().rposition(|i| !matches!(i, LItem::Close { .. })).unwrap_or(0);
            if let Some(LItem::Text { text, w, bx, .. }) = self.items.get_mut(last).filter(|i| matches!(i, LItem::Text { text, .. } if text.ends_with(SOFT))) {
                let more = cx.hyphen(*bx);
                text.pop();
                text.push('-');
                end = End::Hyphen;
                *w += more;
                self.x += more;
                for i in &mut self.items[last + 1..] {
                    if let LItem::Close { x, .. } = i {
                        *x += more;
                    }
                }
            }
        }
        let mut width = self.x;
        for it in self.items.iter().rev() {
            match it {
                LItem::Space { w, bx, .. } if ws(*bx).wraps() => width -= w,
                LItem::Close { .. } | LItem::Open(_) | LItem::Abs { .. } | LItem::Break => {}
                LItem::Text { bx, .. } if gap(*bx) => {}
                _ => break,
            }
        }
        let avail = self.right - self.left;
        if forced {
            // At the end of a paragraph only what has no room does.
            width = self.x.min(avail).max(width);
        }
        let last_clamped = self.lines + 1 >= self.clamp && !forced;
        if last_clamped || (self.cs.ellipsis && width > avail + 0.5 && self.has_content()) {
            if width > avail + 0.5 || last_clamped {
                self.truncate(avail);
                width = self.x;
            }
            // Close whatever the truncation left open so backgrounds stay consistent.
        }
        let free = avail - width;
        let mut shift = self.left;
        let mut extra = 0.0;
        match self.cs.text_align {
            TextAlign::Center | TextAlign::BlockCenter => shift += (free * 0.5).max(0.0),
            TextAlign::Right | TextAlign::BlockRight | TextAlign::End => shift += free.max(0.0),
            TextAlign::Justify if !forced && free > 0.0 => {
                let count = |i: &LItem| if let LItem::Space { n, .. } = i { (*n).max(1) } else { 0 };
                let n = self.items.iter().map(count).sum::<usize>();
                let n = n - self.items.iter().rev().find(|i| !matches!(i, LItem::Close { .. })).map_or(0, count);
                if n > 0 {
                    extra = free / n as f32;
                }
            }
            _ => {}
        }

        // Vertical metrics: baseline shifts per nested inline box.
        let edged = |bx: usize, i: usize| {
            let s = &cx.boxes[bx].style;
            // In old documents a margin alone makes no line.
            s.margin[i].or0(self.cw) != 0.0 && !cx.dom.loose_lines || s.border(i) + s.padding[i].or0(self.cw) != 0.0
        };
        let has_strut = self.items.iter().any(|i| match i {
            LItem::Open(o) => o.first && edged(o.bx, 3),
            LItem::Close { bx, .. } => edged(*bx, 1),
            LItem::Abs { .. } => false,
            _ => true,
        });
        // In old documents only text gives a line the height of its font. These boxes have text of their own;
        // the block has the number `MAX`. The items of a list hold every line that begins in them and not in an inline box.
        let mut held: Vec<usize> = Vec::new();
        let loose = cx.dom.loose_lines;
        // What `vertical-align: top` and `bottom` look at: here all inline boxes with contents count.
        let none = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut frame = none;
        if loose {
            // The open boxes, and whether something with a height stands in them already.
            let mut open = vec![(usize::MAX, false)];
            let inside = matches!(&self.items[..], [LItem::Open(o), next, ..] if !o.first && !matches!(next, LItem::Close { .. }));
            if self.cs.display == Display::ListItem && !inside {
                held.push(usize::MAX);
            }
            for i in &self.items {
                match i {
                    LItem::Open(o) => {
                        let edge = o.first && edged(o.bx, 3) || edged(o.bx, 1);
                        open.push((o.bx, edge));
                        if edge {
                            held.push(o.bx);
                        }
                    }
                    LItem::Close { bx, .. } => {
                        let full = open.iter().any(|o| o.0 == *bx && o.1);
                        open.retain(|o| o.0 != *bx);
                        open.last_mut().unwrap().1 |= full;
                    }
                    LItem::Break if open.last().unwrap().1 => {}
                    LItem::Text { bx, .. } if gap(*bx) && open.last().unwrap().1 => {}
                    LItem::Text { .. } | LItem::Space { .. } | LItem::Break => {
                        let top = open.last_mut().unwrap();
                        top.1 = true;
                        held.push(top.0);
                    }
                    LItem::Atom { bx, .. } => open.last_mut().unwrap().1 |= !matches!(cx.boxes[*bx].style.vertical_align, VAlign::Top | VAlign::Bottom),
                    _ => {}
                }
            }
        }
        let holds = |bx: usize| !loose || held.contains(&bx);
        let (mut asc, mut desc) = if has_strut && holds(usize::MAX) { self.metrics(self.cs) } else if has_strut && loose { none } else { (0.0, 0.0) };
        let mut stack: Vec<(usize, f32)> = Vec::new();
        let mut shifts: Vec<f32> = Vec::with_capacity(self.items.len());
        let mut late: Vec<(usize, f32, bool)> = Vec::new();
        let parent_font = |st: &Vec<(usize, f32)>| st.last().map(|(b, _)| cx.boxes[*b].style.clone()).unwrap_or_else(|| self.cs.clone());
        for (i, it) in self.items.iter().enumerate() {
            let cur = stack.last().map(|x| x.1).unwrap_or(0.0);
            match it {
                LItem::Open(o) => {
                    let s = &cx.boxes[o.bx].style;
                    let p = parent_font(&stack);
                    let d = match &s.vertical_align {
                        VAlign::Sub => p.font.size / 5.0 + 1.0,
                        VAlign::Super => -p.font.size / 3.0 - 1.0,
                        VAlign::Len(l) => -l.or0(cx.line_height(s)),
                        VAlign::Middle => {
                            let (a, d) = self.metrics(s);
                            (a - d) * 0.5 - p.font.size * 0.25
                        }
                        VAlign::Top => self.metrics(s).0 - self.metrics(&p).0,
                        VAlign::TextTop => self.metrics(s).0 - cx.fonts.face(&p.font).metrics(p.font.size)[0],
                        VAlign::TextBottom => cx.fonts.face(&p.font).metrics(p.font.size)[1] - self.metrics(s).1,
                        _ => 0.0,
                    };
                    stack.push((o.bx, cur + d));
                    shifts.push(cur + d);
                    if has_strut {
                        let (a, de) = self.metrics(s);
                        let (a, de) = (a - cur - d, de + cur + d);
                        if holds(o.bx) {
                            (asc, desc) = (asc.max(a), desc.max(de));
                        }
                        if loose && !matches!(self.items.get(i + 1), Some(LItem::Close { .. })) && !matches!(s.vertical_align, VAlign::Top | VAlign::Bottom) {
                            frame = (frame.0.max(a), frame.1.max(de));
                        }
                    }
                }
                LItem::Close { bx, .. } => {
                    shifts.push(cur);
                    stack.retain(|x| x.0 != *bx);
                }
                LItem::Text { bx, .. } if loose && gap(*bx) => shifts.push(cur),
                LItem::Text { bx, .. } => {
                    let (a, d) = self.metrics(&cx.boxes[*bx].style);
                    asc = asc.max(a - cur);
                    desc = desc.max(d + cur);
                    shifts.push(cur);
                }
                LItem::Atom { b, m, bx, .. } => {
                    let s = &cx.boxes[*bx].style;
                    let full = b.h + m[0] + m[2];
                    let bl = match s.display {
                        _ if s.scroller() && matches!(b.kind, Kind::Box) => None,
                        Display::InlineFlex | Display::InlineGrid | Display::InlineTable => b.baseline,
                        _ => b.last_baseline,
                    };
                    let base = bl.map(|v| v + m[0]).unwrap_or(full);
                    let p = parent_font(&stack);
                    // `top`: distance from the line's baseline up to the margin top.
                    let top = match &s.vertical_align {
                        VAlign::Top | VAlign::Bottom => {
                            late.push((i, full, s.vertical_align == VAlign::Top));
                            shifts.push(0.0);
                            continue;
                        }
                        VAlign::Middle => full * 0.5 + p.font.size * 0.25 - cur,
                        VAlign::Sub => base - p.font.size / 5.0 - 1.0 - cur,
                        VAlign::Super => base + p.font.size / 3.0 + 1.0 - cur,
                        VAlign::TextTop => cx.fonts.face(&p.font).metrics(p.font.size)[0] - cur,
                        VAlign::TextBottom => full - cx.fonts.face(&p.font).metrics(p.font.size)[1] - cur,
                        VAlign::Len(l) => base + l.or0(cx.line_height(s)) - cur,
                        VAlign::Baseline => base - cur,
                    };
                    asc = asc.max(top);
                    desc = desc.max(full - top);
                    shifts.push(top);
                }
                _ => shifts.push(cur),
            }
        }
        // The tallest one decides first how far the line reaches.
        late.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (mut up, mut down) = (asc.max(frame.0), desc.max(frame.1));
        if (up, down) == none {
            (up, down) = (0.0, 0.0);
        }
        for &(_, h, top) in &late {
            if h > up + down {
                if top { down = h - up } else { up = h - down }
            }
        }
        for (i, h, top) in late {
            shifts[i] = if top { up } else { h - down };
            (asc, desc) = (asc.max(shifts[i]), desc.max(h - shifts[i]));
        }
        if (asc, desc) == none {
            (asc, desc) = (0.0, 0.0);
        }

        let line_h = (asc + desc).max(0.0);
        let base_y = self.y + asc;
        let mut opens: Vec<(OpenInl, f32, (usize, usize))> = Vec::new();
        let mut added = 0.0;
        let flush_inl = |o: &OpenInl, sh: f32, slot: (usize, usize), x1: f32, last: bool, out: &mut Inner| {
            let s = &cx.boxes[o.bx].style;
            let [a, d, _] = cx.fonts.face(&s.font).metrics(s.font.size);
            let (pt, pb) = (s.padding[0].or0(self.cw) + s.border(0), s.padding[2].or0(self.cw) + s.border(2));
            let (rx, ry) = Cx::rel_offset(s, self.cw, self.ch);
            // Without a line there is nothing to stand on.
            let (up, h) = if has_strut { (sh - a - pt, a + d + pt + pb) } else { (0.0, 0.0) };
            let (x, y) = (shift + o.x + rx, base_y + up + ry);
            let mut b = LBox {
                kind: Kind::Inline,
                ext: (0.0, 0.0),
                first_frag: o.first,
                last_frag: last,
                ..LBox::bare(cx.boxes[o.bx].node, s.clone(), (x1 - o.x).max(0.0), h, cx.boxes[o.bx].seq)
            };
            // Boxes that paint in a layer of their own take their content along.
            if s.positioned() || s.opacity < 1.0 {
                b.children = out.children.drain(slot.0..).map(|c| Child { x: c.x - x, y: c.y - y, at: c.at.saturating_sub(slot.1), ..c }).collect();
                b.texts = out.texts.drain(slot.1..).map(|t| TextFrag { x: t.x - x, y: t.y - y, ..t }).collect();
                Cx::set_extent(&mut b);
            }
            out.children.insert(slot.0, Child { x, y, b: Rc::new(b), at: slot.1, over: None, down: 0.0 });
        };
        // Relative offsets of enclosing inline boxes move their content.
        let rel = |opens: &Vec<(OpenInl, f32, (usize, usize))>| {
            opens.iter().fold((0.0, 0.0), |acc, o| {
                let r = Cx::rel_offset(&cx.boxes[o.0.bx].style, self.cw, self.ch);
                (acc.0 + r.0, acc.1 + r.1)
            })
        };
        // Abspos descendants of a positioned inline resolve against that inline's box.
        let items = std::mem::take(&mut self.items);
        let line_start = (out.children.len(), out.texts.len());
        // From here on there are only spaces.
        let tail = items.iter().rposition(|i| matches!(i, LItem::Text { .. } | LItem::Atom { .. })).map_or(0, |i| i + 1);
        let words = items.iter().rposition(|i| matches!(i, LItem::Text { .. })).unwrap_or(0);
        if words + 1 != tail || items[tail..].iter().any(|i| matches!(i, LItem::Space { .. })) {
            end = if forced { End::Text } else { End::Space };
        }
        for (i, it) in items.iter().enumerate() {
            match it {
                LItem::Open(o) => opens.push((OpenInl { x: o.x + added, ..o.clone() }, shifts[i], (out.children.len(), out.texts.len()))),
                LItem::Close { x, bx } => {
                    if let Some(p) = opens.iter().rposition(|o| o.0.bx == *bx) {
                        let (o, sh, slot) = opens.remove(p);
                        flush_inl(&o, sh, slot, x + added, true, out);
                    }
                }
                LItem::Space { w, bx, x, n } => {
                    let b = &cx.boxes[*bx];
                    let more = extra * (*n).max(1) as f32;
                    let word = |i: usize| matches!(items.get(i), Some(LItem::Text { bx: o, .. }) if o == bx);
                    // Between two words of a text their places tell where it is.
                    let between = extra != 0.0 && b.style.deco == 0 && word(i + 1) && i > 0 && word(i - 1);
                    if *w > 0.0 && !between {
                        let (rx, ry) = rel(&opens);
                        let (at, y) = (shift + x + added + rx, base_y + shifts[i] + ry);
                        let hangs = i >= tail && b.style.white_space.wraps();
                        match out.texts[line_start.1..].last_mut() {
                            Some(t) if extra == 0.0 && *n > 0 && !hangs && i > 0 && word(i - 1) => {
                                (t.text, t.w) = (format!("{}{}", t.text, " ".repeat(*n)).into(), t.w + w);
                            }
                            _ => {
                                let text = if *n == 0 { "\t".into() } else { " ".repeat(*n).into() };
                                out.texts.push(TextFrag { x: at, y, w: w + more, text, style: b.style.clone(), node: b.node, end: if i > words { end } else { End::Text } });
                            }
                        }
                    }
                    added += more;
                }
                LItem::Break => {}
                LItem::Text { x, w, text, bx } => {
                    let (rx, ry) = rel(&opens);
                    out.texts.push(TextFrag {
                        x: shift + x + added + rx,
                        y: base_y + shifts[i] + ry,
                        w: *w,
                        text: text.as_str().into(),
                        style: cx.boxes[*bx].style.clone(),
                        node: cx.boxes[*bx].node,
                        end: if i == words { end } else { End::Text },
                    });
                }
                LItem::Atom { x, b, m, bx } => {
                    let (rx, ry) = rel(&opens);
                    let (r2, r3) = Cx::rel_offset(&cx.boxes[*bx].style, self.cw, self.ch);
                    out.add(shift + x + added + rx + r2, base_y - shifts[i] + m[0] + ry + r3, b.clone());
                }
                LItem::Abs { x, bx } => {
                    let block = !cx.boxes[*bx].style.orig_inline;
                    let (px, py) = if block { (0.0, if self.has_items(&items[..i]) { self.y + line_h } else { self.y }) } else { (shift + x + added, self.y) };
                    // Resolve against the nearest positioned inline ancestor when there is one.
                    if let Some((o, sh, _)) = opens.iter().rev().find(|o| cx.boxes[o.0.bx].style.abs_container()) {
                        let s = &cx.boxes[o.bx].style;
                        let [a, d, _] = cx.fonts.face(&s.font).metrics(s.font.size);
                        let end = items.iter().find_map(|z| if let LItem::Close { x, bx } = z { (*bx == o.bx).then_some(*x) } else { None }).unwrap_or(width);
                        let (cx0, cy0) = (shift + o.x, base_y + sh - a - s.padding[0].or0(self.cw));
                        let (cbw, cbh) = ((end - o.x).max(0.0), a + d + s.padding[0].or0(self.cw) + s.padding[2].or0(self.cw));
                        if cx.boxes[*bx].style.position != Position::Fixed {
                            let (ax, ay, b) = cx.layout_abs(*bx, cbw, cbh, px - cx0, py - cy0);
                            out.add(cx0 + ax, cy0 + ay, b);
                            continue;
                        }
                    }
                    out.pending.push(Pending { id: *bx, x: px, y: py, al: [0.0; 4] });
                }
            }
        }
        // Inline boxes that continue on the next line.
        let mut carry = Vec::new();
        for (o, sh, slot) in opens.into_iter().rev() {
            flush_inl(&o, sh, (slot.0.max(line_start.0), slot.1.max(line_start.1)), self.x + added, false, out);
            carry.push(o.bx);
        }
        if has_strut {
            if out.baseline.is_none() {
                out.baseline = Some(base_y);
            }
            out.last_baseline = Some(base_y);
            if self.note {
                out.lines.push(Line { y: self.y, h: line_h, kids: out.children.len(), texts: out.texts.len() });
            }
            self.y += line_h;
            self.lines += 1;
        }
        self.x = 0.0;
        self.trail = 0.0;
        self.late_floats(out, fl, ox, oy);
        if self.lines >= self.clamp {
            self.done = true;
            return;
        }
        self.start_line(fl, ox, oy);
        for bx in carry.into_iter().rev() {
            if self.open.contains(&bx) {
                self.items.push(LItem::Open(OpenInl { x: 0.0, bx, first: false }));
            }
        }
    }

    fn has_items(&self, items: &[LItem]) -> bool {
        items.iter().any(|i| matches!(i, LItem::Text { .. } | LItem::Atom { .. }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{MediaEnv, parse_stylesheet};
    use crate::html::parse_html;
    use crate::style::{StyleSet, compute_styles};
    use std::sync::Arc;

    /// Lays out `body` content at 1000x800 and returns absolute rects of the given ids.
    fn tree(html: &str, css: &str) -> (Dom, LayoutTree) {
        let dom = parse_html(html);
        let env = MediaEnv { width: 1000.0, height: 800.0, scale: 1.0, dark: false, quirks: false, print: false };
        let sheet = parse_stylesheet(&format!("body{{margin:0;font:16px/20px Arial}}{css}"));
        let set = StyleSet::new(&[(DOCUMENT, Arc::new(sheet), String::new())], env);
        let st = compute_styles(&dom, &set);
        let t = build_layout(&dom, &st, 1000.0, 800.0, &FontSet::load_system(), &|_| Some((200.0, 100.0)));
        (dom, t)
    }

    fn rects(html: &str, css: &str, ids: &[&str]) -> Vec<(i32, i32, i32, i32)> {
        let (dom, t) = tree(html, css);
        fn find(b: &LBox, x: f32, y: f32, n: NodeId) -> Option<(i32, i32, i32, i32)> {
            if b.node == Some(n) {
                return Some((x.round() as i32, y.round() as i32, b.w.round() as i32, b.h.round() as i32));
            }
            b.children.iter().find_map(|c| find(&c.b, x + c.x, y + c.y, n))
        }
        ids.iter().map(|i| find(&t.root, 0.0, 0.0, dom.find_id(0, i).unwrap()).unwrap_or_else(|| panic!("no box for {i}"))).collect()
    }

    #[test]
    fn margin_collapse_and_percent_heights() {
        let r = rects(
            "<div id=a><p id=b>x</p></div><p id=c>y</p><div style='height:200px'><div id=d></div></div>",
            "p{margin:10px 0 30px} #d{height:50%;width:calc(100% - 100px);margin:0 auto;padding:5px;box-sizing:border-box}",
            &["a", "b", "c", "d"],
        );
        assert_eq!(r[0], (0, 10, 1000, 20));
        assert_eq!(r[1], (0, 10, 1000, 20));
        assert_eq!(r[2].1, 60);
        assert_eq!(r[3], (50, 110, 900, 100));
    }

    /// Heights and places in documents of the time when only text gave a line its height.
    #[test]
    fn lines_of_old_documents() {
        const OLD: &str = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">";
        let img = |h: u32, v: &str| format!("<b style='display:inline-block;width:30px;height:{h}px;vertical-align:{v}'></b>");
        let base = img(31, "baseline");
        let height = |tag: &str, s: &str| rects(&format!("{OLD}<{tag} id=a>{s}</{tag}>"), "small{font-size:13.3333px}", &["a"])[0].3;
        // One picture, two with a space, without one, on two lines.
        let lines = [base.clone(), format!("{base} {base}"), format!("{base}{base}"), format!("{base}<br>{base}")];
        assert_eq!(lines.each_ref().map(|s| height("div", s)), [31, 36, 31, 62]);
        assert_eq!(lines.each_ref().map(|s| height("li", s)), [36, 36, 36, 72]);
        assert_eq!(["<small>x</small>", "<small>x</small><br><small>y</small>", "<small>x<br>y</small>"].map(|s| (height("div", s), height("li", s))), [(20, 21), (40, 42), (40, 41)]);
        // A margin alone makes no line, a border does.
        assert_eq!(["<b style='margin-left:9px'></b>", "<b style='border-left:9px solid'></b>", "&#8203;", "<wbr>"].map(|s| height("div", s)), [0, 20, 20, 20]);
        // The line of a link around a picture stands where that of its text would be.
        let row = |s: &str| {
            let r = rects(&format!("{OLD}<div id=a><p id=b>{s}</p> Home</div>"), "p{display:inline-block;margin:0}", &["a", "b"]);
            (r[0].3, r[1].1)
        };
        assert_eq!([row(&format!("<a>{}</a>", img(40, "top"))), row(&format!("<a>{}</a>", img(40, "bottom"))), row(&img(40, "top"))], [(40, 0), (40, 0), (55, 15)]);
        // The highest one decides where the line ends.
        assert_eq!(height("div", &format!("{}{}", img(10, "top"), img(40, "bottom"))), 40);
    }

    #[test]
    fn floats_and_clear() {
        let r = rects(
            "<div id=w><div id=l></div><div id=r></div><div id=m>t</div><div id=c></div></div>",
            "#w{overflow:hidden} #l{float:left;width:100px;height:50px} #r{float:right;width:200px;height:80px} #m{overflow:hidden;height:10px} #c{clear:both;height:5px}",
            &["w", "l", "r", "m", "c"],
        );
        assert_eq!(r[1], (0, 0, 100, 50));
        assert_eq!(r[2], (800, 0, 200, 80));
        assert_eq!(r[3], (100, 0, 700, 10));
        assert_eq!(r[4].1, 80);
        assert_eq!(r[0].3, 85);
    }

    #[test]
    fn flexbox_grow_shrink_align() {
        let r = rects(
            "<div id=f><div id=a></div><div id=b></div><div id=c></div></div>
             <div id=g><div id=d></div><div id=e></div></div>",
            "#f{display:flex;height:100px;align-items:center;gap:10px} #a{width:100px;height:40px} #b{flex:1;align-self:stretch} #c{flex:0 0 200px;height:20px;margin-left:auto}
             #g{display:flex;width:300px;justify-content:space-between} #d,#e{width:200px;height:10px} #e{flex-shrink:3;min-width:0}",
            &["a", "b", "c", "d", "e"],
        );
        assert_eq!(r[0], (0, 30, 100, 40));
        assert_eq!(r[1], (110, 0, 680, 100));
        assert_eq!(r[2], (800, 40, 200, 20));
        assert_eq!(r[3].2, 175);
        assert_eq!(r[4].2, 125);
    }

    #[test]
    fn texts_in_a_row_are_one_item() {
        let r = rects(
            "<div id=g> <a id=a></a> <p> <a id=b></a> <a id=c></a> </p> </div>
             <div id=f>x<!-- --> <!-- -->y<i id=d></i></div><div id=h><span>x y</span><i id=e></i></div>",
            "#g{display:grid;grid-template-columns:100px 100px 100px;width:400px} #g a{height:10px} p{display:contents}
             #f,#h{display:flex;gap:50px;width:600px} i{width:5px;height:5px}",
            &["a", "b", "c", "d", "e"],
        );
        assert_eq!((r[0].0, r[1].0, r[2].0, r[2].1), (0, 100, 200, 0));
        assert_eq!(r[3].0, r[4].0);
    }

    #[test]
    fn boxes_outside_the_flow_follow_the_alignment() {
        let at = |css: &str| {
            let (_, t) = tree("<div id=f><i id=a></i>x</div>", &format!("body{{margin:0}}#f{{position:relative;width:200px;height:100px;{css}}}#a{{position:absolute;width:40px;height:20px;margin-left:4px}}"));
            fn find(b: &LBox, x: f32, y: f32) -> Option<(f32, f32)> {
                if b.w == 40.0 && b.h == 20.0 {
                    return Some((x, y));
                }
                b.children.iter().find_map(|c| find(&c.b, x + c.x, y + c.y))
            }
            find(&t.root, 0.0, 0.0).unwrap()
        };
        assert_eq!(at("display:flex;justify-content:center;align-items:flex-end"), (82.0, 80.0));
        assert_eq!(at("display:flex;flex-direction:column;align-items:center;justify-content:space-around"), (82.0, 40.0));
        assert_eq!(at("display:flex;flex-direction:row-reverse"), (160.0, 0.0));
        assert_eq!(at("display:grid;place-items:center"), (82.0, 40.0));
        assert_eq!(at("display:block"), (4.0, 0.0));
    }

    #[test]
    fn stray_cells_share_a_table() {
        let (_, t) = tree("<div><b>1</b> <!-- --> <b>2</b></div><p>z</p>", "body{margin:0}b{display:table-cell;width:50px;height:30px}");
        fn cells(b: &LBox, x: f32, y: f32, out: &mut Vec<(f32, f32)>) {
            if b.w == 50.0 {
                out.push((x, y));
            }
            b.children.iter().for_each(|c| cells(&c.b, x + c.x, y + c.y, out));
        }
        let mut v = vec![];
        cells(&t.root, 0.0, 0.0, &mut v);
        assert_eq!(v, [(0.0, 0.0), (50.0, 0.0)]);
    }

    #[test]
    fn shrinkable_grid_items_do_not_widen_tracks() {
        let r = rects(
            "<div id=g><p id=a>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</p><p id=b>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</p></div>",
            "#g{display:grid;width:100px;grid-template-columns:minmax(auto,1fr)} p{overflow:hidden;margin:0} #b{overflow:visible;min-width:0}",
            &["a", "b"],
        );
        assert_eq!((r[0].2, r[1].2), (100, 100));
    }

    #[test]
    fn layered_inline_boxes_own_their_content() {
        fn runs(b: &LBox, x: f32, out: &mut Vec<(String, i32)>) {
            out.extend(b.texts.iter().map(|t| (t.text.to_string(), (x + t.x).round() as i32)));
            b.children.iter().for_each(|c| runs(&c.b, x + c.x, out));
        }
        let of = |style: &str| {
            let (_, t) = tree("<p>aa <b id=b>bb <i>cc</i></b> dd</p>", &format!("p{{margin:0}} #b{{{style}}}"));
            let mut v = vec![];
            runs(&t.root, 0.0, &mut v);
            v.sort();
            v
        };
        assert_eq!(of(""), of("position:relative"));
        assert_eq!(of(""), of("opacity:.5"));
    }

    #[test]
    fn grid_areas_spans_and_auto_fill() {
        let r = rects(
            "<div id=g><i id=a></i><i id=b></i><i id=c></i></div><div id=h><i id=d></i><i id=e></i><i id=f></i><i id=k></i></div>",
            "#g{display:grid;grid-template:'x x' 30px 'y z' 40px / 200px 1fr;gap:10px} #a{grid-area:x} #b{grid-area:z} #c{grid-area:y}
             #h{display:grid;grid-template-columns:repeat(auto-fill,minmax(300px,1fr));gap:20px} #h i{height:10px} #f{grid-column:span 2}",
            &["a", "b", "c", "d", "e", "f", "k"],
        );
        assert_eq!(r[0], (0, 0, 1000, 30));
        assert_eq!(r[1], (210, 40, 790, 40));
        assert_eq!(r[2], (0, 40, 200, 40));
        assert_eq!(r[3].2, 320);
        assert_eq!(r[4].0, 340);
        assert_eq!((r[5].0, r[5].1, r[5].2), (0, 110, 660));
        assert_eq!((r[6].0, r[6].1), (680, 110));
    }

    #[test]
    fn absolute_positioning_uses_containing_block() {
        let r = rects(
            "<div id=p><span><div id=a></div></span><div id=b>hi</div><div id=c></div></div>",
            "#p{position:relative;width:400px;height:300px;margin:20px;border:2px solid} #a{position:absolute;inset:10px 20px auto auto;width:50px;height:10%}
             #b{position:absolute;bottom:0;left:0} #c{position:absolute;inset:0;margin:auto;width:100px;height:100px}",
            &["a", "b", "c"],
        );
        assert_eq!(r[0], (20 + 2 + 400 - 20 - 50, 20 + 2 + 10, 50, 30));
        assert_eq!((r[1].0, r[1].1, r[1].3), (22, 20 + 2 + 280, 20));
        assert!(r[1].2 < 30);
        assert_eq!(r[2], (22 + 150, 22 + 100, 100, 100));
    }

    #[test]
    fn groups_of_rows_are_boxes() {
        let html = "<table id=t cellspacing=2 cellpadding=0 width=100><tfoot id=f><tr><td>f</tfoot><thead id=h><tr id=r><td>h</thead><tbody id=b><tr><td rowspan=0 id=c>x<td>y<tr><td>y</tbody><tbody id=e></tbody><thead id=g><tr id=s><td>z<i id=a></i></thead></table>";
        let r = rects(html, "table{font:16px/20px Arial} #a{position:absolute;right:0;top:0;width:5px;height:5px} #g{position:relative} #s{position:relative;top:3px}", &["t", "h", "r", "b", "c", "e", "g", "s", "f", "a"]);
        assert_eq!(r[0], (0, 0, 100, 112), "{r:?}");
        let ys: Vec<_> = r[1..].iter().map(|r| (r.1, r.3)).collect();
        assert_eq!(ys, [(2, 20), (2, 20), (24, 42), (24, 42), (68, 0), (68, 20), (71, 20), (90, 20), (71, 5)]);
        assert_eq!((r[1].0, r[1].2, r[9].0), (2, 96, 93));
        // Without any cell there is nothing to see, but the groups can still be asked for their place.
        assert_eq!(rects("<table><tbody id=b></tbody></table>", "", &["b"])[0].3, 0);
    }

    #[test]
    fn items_that_may_shrink_do_not_widen_grids() {
        let page = |min: &str| rects(&format!("<div id=o><b id=s>x</b><div id=m><pre id=p style='min-width:{min}'>{}</pre><i id=t>x</i></div></div>", "wide ".repeat(300)), "#o,#m{display:grid;grid-template-columns:1fr 4fr;width:auto} #m{grid-template-columns:4fr 1fr} pre{margin:0;overflow:visible} b,i{display:block}", &["m", "p", "t"]);
        assert_eq!(page("1px"), [(200, 0, 800, 20), (200, 0, 640, 20), (840, 0, 160, 20)]);
        assert!(page("auto")[0].2 > 2000);
    }

    /// Every piece of the elements with the given ids, and all texts with their left end and baseline.
    #[allow(clippy::type_complexity)]
    fn pieces(html: &str, css: &str, ids: &[&str]) -> (Vec<Vec<(i32, i32, i32, i32)>>, Vec<(i32, i32, String)>) {
        let (dom, t) = tree(html, css);
        type Boxes = Vec<(NodeId, (i32, i32, i32, i32))>;
        fn walk(b: &LBox, x: f32, y: f32, boxes: &mut Boxes, texts: &mut Vec<(i32, i32, String)>) {
            boxes.extend(b.node.map(|n| (n, (x.round() as i32, y.round() as i32, b.w.round() as i32, b.h.round() as i32))));
            texts.extend(b.texts.iter().map(|t| ((x + t.x).round() as i32, (y + t.y).round() as i32, t.text.to_string())));
            b.children.iter().for_each(|c| walk(&c.b, x + c.x, y + c.y, boxes, texts));
        }
        let (mut boxes, mut texts) = (vec![], vec![]);
        walk(&t.root, 0.0, 0.0, &mut boxes, &mut texts);
        let of = |i: &&str| boxes.iter().filter(|b| Some(b.0) == dom.find_id(0, i)).map(|b| b.1).collect();
        (ids.iter().map(of).collect(), texts)
    }

    #[test]
    fn text_flows_through_columns() {
        let css = "#c{width:300px;column-gap:0;column-count:3} p{margin:0}";
        // (column, line) of every text
        let at = |html: &str, more: &str| -> Vec<(i32, i32)> { pieces(html, &format!("{css} {more}"), &[]).1.iter().map(|t| (t.0 / 100, t.1 / 20)).collect() };
        let six = "a<br>b<br>c<br>d<br>e<br>f";
        let want = [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)];
        // One text, in the box itself, in a paragraph and further inside.
        assert_eq!(at(&format!("<div id=c>{six}</div>"), ""), want);
        assert_eq!(at(&format!("<div id=c><p>{six}</div>"), ""), want);
        assert_eq!(at(&format!("<div id=c><section><p>{six}</p></section></div>"), ""), want);
        // What follows begins below.
        let (r, _) = pieces(&format!("<div id=c><section id=s><p id=p>{six}</p></section></div><div id=n>x</div>"), css, &["c", "s", "p", "n"]);
        assert_eq!(r[0], [(0, 0, 300, 40)]);
        assert_eq!(r[1], [(0, 0, 100, 40), (100, 0, 100, 40), (200, 0, 100, 40)]);
        assert_eq!((&r[2], &r[3][0].1), (&r[1], &40));
        // Two lines stay together at both ends, unless the page wants something else.
        assert_eq!(at("<div id=c>a<br>b<br>c</div>", ""), [(0, 0), (0, 1), (1, 0)]);
        assert_eq!(at("<div id=c>a<br>b<br>c</div>", "#c{orphans:3}"), [(0, 0), (0, 1), (0, 2)]);
        assert_eq!(at("<div id=c>a<br>b<br>c<br>d</div>", "#c{column-fill:auto;height:60px}"), [(0, 0), (0, 1), (1, 0), (1, 1)]);
        assert_eq!(at("<div id=c>a<br>b<br>c<br>d<br>e</div>", ""), [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0)]);
        assert_eq!(at("<div id=c>a<br>b<br>c</div>", "#c{orphans:1;widows:1}"), [(0, 0), (1, 0), (2, 0)]);
        assert_eq!(at("<div id=c>a<br>b<br>c<br>d<br>e</div>", "#c{widows:3;column-count:2}").iter().map(|t| t.0).collect::<Vec<_>>(), [0, 0, 1, 1, 1]);
        // Blocks go into columns as before; margins at a break go away.
        let blocks = "<p>a<p>b<p>c<p>d<p>e<p>f";
        assert_eq!(at(&format!("<div id=c>{blocks}</div>"), ""), want);
        let (r, _) = pieces("<div id=c><p id=x>a<p id=y>b<p id=z>c</div>", "#c{width:300px;column-gap:0;column-count:3} p{margin:10px 0}", &["c", "x", "y", "z"]);
        assert_eq!(r.concat(), [(0, 0, 300, 33), (0, 10, 100, 20), (100, 0, 100, 20), (200, 0, 100, 20)]);
    }

    #[test]
    fn boxes_are_cut_into_columns() {
        let css = "#c{width:300px;column-gap:0;column-count:3} p{margin:0}";
        let see = |html: &str, more: &str, ids: &[&str]| pieces(html, &format!("{css} {more}"), ids).0;
        // Edges are only at the ends, and a piece reaches to the end of its column.
        let r = see("<div id=c><div id=b><p id=p>a<br>b<br>c<br>d</p></div></div>", "#c{column-count:2} #b{padding:10px 5px;border:2px solid}", &["c", "b", "p"]);
        assert_eq!(r, [vec![(0, 0, 300, 52)], vec![(0, 0, 150, 52), (150, 0, 150, 52)], vec![(7, 12, 136, 40), (157, 0, 136, 40)]]);
        // An empty box is cut anywhere, a picture nowhere.
        assert_eq!(see("<div id=c><div id=b style='height:120px'></div></div>", "", &["c", "b"]), [vec![(0, 0, 300, 40)], vec![(0, 0, 100, 40), (100, 0, 100, 40), (200, 0, 100, 40)]]);
        assert_eq!(see("<div id=c><img id=i src=x style='display:block;height:90px;width:50px'><p id=p>x</div>", "", &["c", "i", "p"]).concat(), [(0, 0, 300, 90), (0, 0, 50, 90), (100, 0, 100, 20)]);
        // Neither are flex boxes, tables, scrolling boxes and those that say so.
        for s in ["display:flex;flex-direction:column", "display:grid", "overflow:auto", "break-inside:avoid", "page-break-inside:avoid", "-webkit-column-break-inside:avoid", "transform:rotate(1deg)"] {
            assert_eq!(see(&format!("<div id=c><div id=b style='{s}'><p>a<p>b<p>c<p>d</div><p id=p>x</div>"), "", &["b", "p"]).concat(), [(0, 0, 100, 80), (100, 0, 100, 20)], "{s}");
        }
        // Boxes that are out of the flow, float or are moved.
        let r = see("<div id=c><div id=b>a<br>b<br>c<br>d<br>e<br>f<i id=t></i><i id=u></i></div></div>", "#b{position:relative} i{position:absolute;width:5px;height:5px} #t{top:0;right:0} #u{bottom:0;left:0}", &["t", "u"]);
        assert_eq!(r.concat(), [(95, 0, 5, 5), (200, 35, 5, 5)]);
        let r = see("<div id=c><p>a<br>b<br>c<br>d<p id=p>e<br>f<i id=t></i></div>", "#p{position:relative;top:-7px;left:3px} i{display:inline-block;width:5px;height:5px}", &["p"]);
        assert_eq!(r.concat(), [(203, -7, 100, 40)]);
        let r = see("<div id=c><p>a<br>b<br>c<br>d<b id=t></b><p><i id=f></i>e<br>f</div>", "#t{position:absolute;width:1px;height:1px} #f{float:right;width:10px;height:30px}", &["t", "f"]);
        assert_eq!((r[0][0].0 / 100, r[0][0].1, r[1][0]), (1, 20, (290, 0, 10, 30)));
        // The line between columns.
        let (dom, t) = tree("<div id=c>a<br>b<br>c<br>d</div>", "#c{width:210px;columns:2;column-gap:10px;column-rule:2px solid red}");
        let c = &t.root.children[0].b.children[0].b.children[0];
        assert_eq!((c.b.node, c.b.children.iter().map(|l| (l.x, l.y, l.b.w, l.b.h)).collect::<Vec<_>>()), (dom.find_id(0, "c"), vec![(104.0, 0.0, 2.0, 40.0)]));
    }

    #[test]
    fn columns_have_the_wanted_number_and_height() {
        let see = |c: &str, html: &str, more: &str, ids: &[&str]| pieces(&format!("<div id=c style='{c}'>{html}</div>"), &format!("#c{{width:300px;column-gap:0}} p{{margin:0}} {more}"), ids).0;
        let four = "<p id=p>a<br>b<br>c<br>d</p>";
        // From the width, at most as many as the count says.
        assert_eq!(see("columns:140px", four, "", &["p"])[0], [(0, 0, 150, 40), (150, 0, 150, 40)]);
        assert_eq!(see("columns:500px", four, "", &["c", "p"]).concat(), [(0, 0, 300, 80), (0, 0, 300, 80)]);
        assert_eq!(see("columns:2 50px", four, "", &["p"])[0].len(), 2);
        assert_eq!(see("columns:140px;column-gap:40px", four, "", &["p"])[0], [(0, 0, 300, 80)]);
        // A given height: what does not fit goes into further columns to the side.
        assert_eq!(see("columns:3;height:40px;column-fill:auto", four, "", &["c", "p"]), [vec![(0, 0, 300, 40)], vec![(0, 0, 100, 40), (100, 0, 100, 40)]]);
        assert_eq!(see("columns:2;height:20px", four, "p{orphans:1;widows:1}", &["p"])[0].len(), 4);
        assert_eq!(see("columns:2;max-height:20px;orphans:1;widows:1", four, "", &["c", "p"]), [vec![(0, 0, 300, 20)], vec![(0, 0, 150, 20), (150, 0, 150, 20), (300, 0, 150, 20), (450, 0, 150, 20)]]);
        assert_eq!(see("columns:2;height:200px;column-fill:auto", four, "", &["p"])[0].len(), 1);
        assert_eq!(see("columns:2;height:200px", four, "", &["c", "p"]), [vec![(0, 0, 300, 200)], vec![(0, 0, 150, 40), (150, 0, 150, 40)]]);
        // Breaks where the page wants them, also from inside of a box or from an empty one.
        for (b, i) in [("break-before:column", 1), ("-webkit-column-break-before:always", 1), ("break-after:column", 0)] {
            let html = |i: usize, b: &str| ["x", "y", "z"].iter().enumerate().map(|(k, t)| format!("<section><p id={t}{}>{t}</p></section>", if k == i { format!(" style='{b}'") } else { String::new() })).collect::<String>();
            assert_eq!(see("columns:3", &html(i, b), "", &["x", "y", "z"]).concat().iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(), [(0, 0), (100, 0), (200, 0)], "{b}");
            assert_eq!(see("columns:2", &html(i, b), "", &["x", "y", "z"]).concat().iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(), [(0, 0), (150, 0), (150, 20)], "{b}");
        }
        assert_eq!(see("columns:3", "<p>a</p><div style='break-after:column'></div><p id=b>b", "", &["b"])[0][0].0, 100);
        assert_eq!(see("columns:3", "<p id=b style='page-break-before:always'>a<p id=d style='page-break-before:always'>a", "", &["b", "d"]).concat().len(), 2);
        // A heading stays with its text.
        assert_eq!(see("columns:2", "<p>a<br>b<br>c</p><h6 id=h>h</h6><p id=x>d<br>e</p>", "h6{margin:0;font:inherit;break-after:avoid}", &["h", "x"]).concat(), [(150, 0, 150, 20), (150, 20, 150, 40)]);
        // What spans all columns stands between them.
        let r = see("columns:3", "<p>a<br>b<br>c<br>d<br>e<br>f</p><h6 id=h>h</h6><p id=x>a<br>b<br>c<br>d<br>e<br>f</p>", "h6{column-span:all;font:inherit;margin:5px 0}", &["c", "h", "x"]);
        assert_eq!(r, [vec![(0, 0, 300, 110)], vec![(0, 45, 300, 20)], vec![(0, 70, 100, 40), (100, 70, 100, 40), (200, 70, 100, 40)]]);
        // As wide as its columns need when nothing else is said.
        assert_eq!(see("columns:3;float:left;width:auto;column-gap:10px", "<img src=x style='display:block;width:50px;height:10px'>", "", &["c"])[0][0].2, 170);
        assert_eq!(see("column-width:70px;float:left;width:auto", "<img src=x style='display:block;width:50px;height:10px'>", "", &["c"])[0][0].2, 70);
    }

    #[test]
    fn what_columns_cut_and_what_they_keep() {
        let see = |c: &str, html: &str, more: &str, ids: &[&str]| pieces(&format!("<div id=c style='{c}'>{html}</div>"), &format!("#c{{width:300px;column-gap:0}} p,h6{{margin:0;font:inherit}} {more}"), ids).0;
        let lines = |n: usize| vec!["x"; n].join("<br>");
        // A layer over a box is cut like the box, others stay in one piece.
        for css in ["inset:0", "top:0;bottom:0;left:0;width:100%", "top:0;left:0;width:100%;height:100%"] {
            let r = see("columns:2", &format!("<div id=w style='position:relative'><p>{}</p><a id=o style='position:absolute;{css}'></a></div>", lines(8)), "", &["w", "o"]);
            assert_eq!(r, vec![vec![(0, 0, 150, 80), (150, 0, 150, 80)]; 2], "{css}");
        }
        let r = see("columns:2", &format!("<div style='position:relative'><p>{}</p><a id=o style='position:absolute;top:70px;height:30px;width:9px'></a></div>", lines(8)), "", &["o"]);
        assert_eq!(r[0], [(0, 70, 9, 30)]);
        // Controls of forms are never cut, but a frame around them is.
        for t in ["<button id=b>x</button>", "<textarea id=b></textarea>", "<select id=b></select>", "<input id=b>"] {
            let r = see("columns:2", &format!("<p id=p>{}</p>{t}<p>x</p>", lines(2)), "#b{display:block;height:60px;width:100px;box-sizing:border-box}", &["b", "c"]);
            assert_eq!(r, [vec![(150, 0, 100, 60)], vec![(0, 0, 300, 80)]], "{t}");
        }
        assert_eq!(see("columns:2", &format!("<fieldset id=f>{}</fieldset>", lines(8)), "#f{margin:0;border:0;padding:0}", &["f"])[0].len(), 2);
        // Boxes with a formatting context of their own.
        assert_eq!(see("display:flow-root;columns:3", &format!("<div id=p style='display:flow-root'>{}</div>", lines(6)), "", &["p"])[0], [(0, 0, 100, 40), (100, 0, 100, 40), (200, 0, 100, 40)]);
        // Columns that are filled one after the other: only with a height, and not above a heading.
        assert_eq!(see("columns:2;column-fill:auto;height:200px", &format!("<p id=p>{}</p><h6 id=h style='column-span:all'>h</h6><p id=q>{}</p>", lines(4), lines(3)), "", &["p", "h", "q"]), [vec![(0, 0, 150, 40), (150, 0, 150, 40)], vec![(0, 40, 300, 20)], vec![(0, 60, 150, 60)]]);
        assert_eq!(see("columns:2;column-fill:auto;max-height:200px", &format!("<p id=p>{}</p>", lines(4)), "", &["c", "p"]), [vec![(0, 0, 300, 40)], vec![(0, 0, 150, 40), (150, 0, 150, 40)]]);
        // The margin after a break that was asked for stays; after others there is none.
        assert_eq!(see("columns:2", "<p>x</p><p id=p style='margin-top:10px;break-before:column'>x</p>", "", &["c", "p"]), [vec![(0, 0, 300, 30)], vec![(150, 10, 150, 20)]]);
        assert_eq!(see("columns:2", "<p style='margin-bottom:50px'>x</p><section><p id=p style='margin-top:10px;break-before:column'>x</p></section>", "", &["p"])[0], [(150, 10, 150, 20)]);
        assert_eq!(see("columns:2", "<p>x</p><p id=p style='margin-top:10px'>x</p>", "", &["p"])[0], [(150, 0, 150, 20)]);
        // Moved boxes belong where they would be without that.
        let r = see("columns:2;height:40px", &format!("<p>{}</p><p id=p style='position:relative;top:-50%'>x</p>", lines(2)), "", &["p"]);
        assert_eq!(r[0], [(150, -20, 150, 20)]);
    }

    #[test]
    fn what_spans_all_columns_from_deeper_inside() {
        let see = |html: &str, more: &str, ids: &[&str]| pieces(&format!("<div id=c>{html}</div>"), &format!("#c{{width:300px;column-gap:0;columns:3}} p,h6{{margin:0;font:inherit}} h6{{column-span:all}} {more}"), ids).0;
        let p = |i: &str| format!("<p id={i}>x<br>x<br>x</p>");
        let r = see(&format!("<section id=s><div id=d>{}<h6 id=h>h</h6>{}</div></section>", p("a"), p("b")), "p{orphans:1;widows:1}", &["c", "s", "h", "a", "b"]);
        assert_eq!(r[0], [(0, 0, 300, 60)]);
        assert_eq!(r[1], [(0, 0, 100, 20), (100, 0, 100, 20), (200, 0, 100, 20), (0, 40, 100, 20), (100, 40, 100, 20), (200, 40, 100, 20)]);
        assert_eq!(r[2..], [vec![(0, 20, 300, 20)], vec![(0, 0, 100, 20), (100, 0, 100, 20), (200, 0, 100, 20)], vec![(0, 40, 100, 20), (100, 40, 100, 20), (200, 40, 100, 20)]]);
        // Edges only above the first and below the last part.
        let r = see(&format!("<section id=s>{}<h6 id=h>h</h6>{}</section>", "<p id=a>x</p>", "<p id=b>x</p>"), "#s{border:3px solid;padding:4px;margin:0}", &["s", "a", "h", "b"]);
        assert_eq!(r, [vec![(0, 0, 100, 27), (0, 47, 100, 27)], vec![(7, 7, 86, 20)], vec![(0, 27, 300, 20)], vec![(7, 47, 86, 20)]]);
        // At the beginning, twice, and in a list.
        let r = see("<ul id=s><li id=l><h6 id=h>h</h6><h6 id=i>i</h6><p id=a>x</p></ul>", "ul{margin:0;padding:0 0 0 30px}", &["h", "i", "a"]);
        assert_eq!(r, [vec![(0, 0, 300, 20)], vec![(0, 20, 300, 20)], vec![(30, 40, 70, 20)]]);
        // The room above the first line belongs to the height of the columns.
        let r = see("<div id=s><p id=a>x</p><h6 id=h>h</h6><p id=b>x</p></div>", "#s{margin:16px 0}", &["a", "h", "b", "c"]);
        assert_eq!(r, [vec![(0, 16, 100, 20)], vec![(0, 36, 300, 20)], vec![(0, 56, 100, 20)], vec![(0, 0, 300, 76)]]);
        // A height is that of the whole box, and boxes that hang in it go to the part they are nearest to.
        let r = see("<div id=s><p>x</p><h6>h</h6><p>x</p>a<b id=a></b><b id=b></b><b id=d></b></div>", "#s{position:relative;height:200px} b{position:absolute;left:0;width:9px} #a{top:0;height:5px} #b{bottom:0;height:5px} #d{top:0;bottom:0}", &["s", "a", "b", "d"]);
        assert_eq!(r[1..], [vec![(0, 0, 9, 5)], vec![(100, 55, 9, 5)], vec![(0, 0, 9, 20), (0, 40, 9, 20), (100, 40, 9, 20)]], "{r:?}");
        assert_eq!(see("<div style='overflow:hidden'><h6 id=h>h</h6></div><fieldset style='margin:0;padding:0;border:0'><h6 id=i>h</h6></fieldset>", "", &["h", "i"]), [vec![(0, 0, 100, 20)], vec![(100, 0, 100, 20)]]);
        // What a box that ends with it has at its lower end, and boxes in a box between.
        let r = see("<div id=s><p id=a>x</p><h6 id=h>h</h6></div>", "#s{padding:0 0 9px;border-bottom:3px solid}", &["s", "a", "h", "c"]);
        assert_eq!(r, [vec![(0, 0, 100, 20), (0, 40, 100, 12)], vec![(0, 0, 100, 20)], vec![(0, 20, 300, 20)], vec![(0, 0, 300, 52)]]);
        let r = see("<div id=s><div><p>x</p><h6>h</h6><p>x</p><b id=a></b><b id=b></b><b id=d></b></div></div>", "#s{position:relative} b{position:absolute;left:0;width:9px} #a{top:3px;height:5px} #b{top:0;bottom:0} #d{height:5px}", &["a", "b", "d"]);
        assert_eq!(r, [vec![(0, 3, 9, 5)], vec![(0, 0, 9, 20), (0, 40, 9, 20)], vec![(0, 60, 9, 5)]]);
        // Many covers over many parts are not copied for all of them.
        let many = format!("<div id=s>{}{}</div>", "<b></b>".repeat(300), "<h6>h</h6><p>x</p>".repeat(300));
        let (dom, tree) = tree(&format!("<div id=c>{many}</div>"), "#c{columns:3} #s{position:relative} h6{column-span:all} b{position:absolute;inset:0}");
        fn count(b: &LBox) -> usize {
            1 + b.children.iter().map(|c| count(&c.b)).sum::<usize>()
        }
        assert!(dom.find_id(0, "s").is_some() && count(&tree.root) < 4000);
        // Not from inside of something that stays in one piece.
        assert_eq!(see("<div style='overflow:auto'><h6 id=h>h</h6></div><div style='columns:1'><h6 id=i>h</h6></div>", "", &["h", "i"]), [vec![(0, 0, 100, 20)], vec![(100, 0, 100, 20)]]);
    }

    #[test]
    fn buttons_and_text_areas_have_a_size_of_their_own() {
        let css = "#o{width:600px} button{display:block;padding:0;border:0} textarea{padding:0;border:0;font:20px/30px monospace;vertical-align:top}";
        let r = rects("<div id=o><button id=a>x</button><button id=b style='width:100%'>x</button><button id=c style='margin:auto'>x</button><div style='display:flex;flex-direction:column'><button id=d>x</button></div></div>", css, &["a", "b", "c", "d"]);
        assert!(r[0].2 < 20 && r[0].0 == 0 && r[1].2 == 600 && r[2].2 == r[0].2 && (r[2].0 - 300).abs() < 10 && r[3].2 == 600, "{r:?}");
        let r = rects("<div id=o><textarea id=a></textarea><textarea id=b cols=10 rows=4>x\n\n\n\n\n\n\n\n\ny</textarea><textarea id=c rows=0 cols=x style='display:block;height:50px'></textarea><textarea id=d style='display:block;width:50%;line-height:10px'></textarea></div>", css, &["a", "b", "c", "d"]);
        assert_eq!([r[0].3, r[1].3, r[2].3, r[3].3, r[3].2], [60, 120, 50, 20, 300]);
        // Next to the letters is room for a scroll bar.
        assert!(r[0].2 > 180 && r[0].2 < 260 && ((r[1].2 - 15) * 2 - (r[0].2 - 15)).abs() < 2 && r[2].2 == r[0].2, "{r:?}");
    }

    #[test]
    fn rows_without_a_group() {
        // Made by script, or with CSS: cells reach into the following rows.
        let mut dom = parse_html("<table id=t cellspacing=0 cellpadding=0><tr><td id=a rowspan=2>a<td id=b>b<tr><td id=c>c</table>");
        let find = |d: &Dom, i: &str| d.find_id(0, i).unwrap();
        let (t, body) = (find(&dom, "t"), dom.parent(dom.parent(find(&dom, "a")).unwrap()).unwrap());
        for r in dom.children(body).to_vec() {
            dom.append(t, r);
        }
        dom.detach(body);
        let env = MediaEnv { width: 1000.0, height: 800.0, scale: 1.0, dark: false, quirks: false, print: false };
        let set = StyleSet::new(&[(DOCUMENT, Arc::new(parse_stylesheet("body{margin:0;font:16px/20px Arial}td{width:50px}")), String::new())], env);
        let tree = build_layout(&dom, &compute_styles(&dom, &set), 1000.0, 800.0, &FontSet::load_system(), &|_| None);
        fn at(b: &LBox, x: f32, y: f32, n: NodeId) -> Option<(i32, i32, i32)> {
            if b.node == Some(n) { Some((x as i32, y as i32, b.h as i32)) } else { b.children.iter().find_map(|c| at(&c.b, x + c.x, y + c.y, n)) }
        }
        assert_eq!(["a", "b", "c"].map(|i| at(&tree.root, 0.0, 0.0, find(&dom, i)).unwrap()), [(0, 0, 40), (50, 0, 20), (50, 20, 20)]);
        // Only the first foot goes to the end.
        let r = rects("<table cellspacing=0 cellpadding=0><tfoot><tr><td id=a>x<tfoot><tr><td id=b>x<tbody><tr><td id=c>x</table>", "td{height:20px}", &["a", "b", "c"]);
        assert_eq!([r[0].1, r[1].1, r[2].1], [40, 0, 20]);
    }

    #[test]
    fn nothing_gets_lost_between_columns() {
        let mut seed = 7u32;
        let mut dice = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        fn grow(dice: &mut dyn FnMut(u32) -> u32, deep: u32, n: &mut u32, out: &mut String) {
            for _ in 0..1 + dice(4) {
                let css: String = (0..dice(3)).map(|_| ["margin:9px 0;", "padding:7px;", "border:1px solid;", "height:33px;", "overflow:hidden;", "position:relative;top:3px;", "column-span:all;", "break-inside:avoid;", "break-before:column;", "margin-top:-5px;", "float:left;", "display:flex;", "min-height:90px;", "clear:left;", "opacity:.5;", "line-height:3px;"][dice(15) as usize]).collect();
                out.push_str(&format!("<div style='{css}'>"));
                if deep > 0 && dice(2) == 0 {
                    grow(dice, deep - 1, n, out);
                } else {
                    for _ in 0..dice(9) {
                        *n += 1;
                        out.push_str(&format!("w{n}<br>"));
                    }
                }
                out.push_str("</div>");
            }
        }
        for round in 0..400 {
            let (mut n, mut html) = (0, String::new());
            grow(&mut dice, 4, &mut n, &mut html);
            let more = ["", "height:50px", "max-height:77px", "column-fill:auto;height:1px", "column-rule:1px solid"][dice(5) as usize];
            let (r, texts) = pieces(&format!("<div id=c style='width:400px;columns:{};{more}'>{html}</div>", 1 + dice(5)), "", &["c"]);
            let mut seen: Vec<u32> = texts.iter().map(|t| t.2[1..].parse().unwrap()).collect();
            seen.sort_unstable();
            assert_eq!(seen, (1..=n).collect::<Vec<_>>(), "round {round}: {html}");
            assert_eq!(r[0].len(), 1);
            assert!(texts.iter().all(|t| t.0 >= 0 && t.0 < 200_000), "round {round}: {html}");
        }
    }

    #[test]
    fn table_columns_and_images() {
        let r = rects(
            "<table id=t cellspacing=0 cellpadding=0 width=600><tr><td width=100 id=a>x<td id=b>y<tr><td colspan=2 id=c>z</table><img id=i style='max-width:100px;height:auto' width=400 height=200>",
            "",
            &["t", "a", "b", "c", "i"],
        );
        assert_eq!(r[0].2, 600);
        assert_eq!((r[1].2, r[2].2, r[3].2), (100, 500, 600));
        assert_eq!((r[4].2, r[4].3), (100, 50));
    }

    #[test]
    fn inline_wrapping_and_vertical_align() {
        let r = rects(
            "<div id=d style='width:100px'>aaaaaaa bbbbbbb ccccccc <b id=b>dd</b></div><div id=n>a<span id=s></span></div>",
            "#s{display:inline-block;width:10px;height:60px;vertical-align:middle} #n{white-space:nowrap}",
            &["d", "b", "n"],
        );
        assert_eq!(r[0].3, 60, "two words never fit on one 100px line");
        assert_eq!(r[1].1 / 20, 2);
        assert!(r[2].3 >= 60);
    }
}
