//! Cuts a page of the web into pages of paper. The contents stay one long strip: whatever
//! would lie across the end of a page is moved down to the next one, with all that follows
//! it. Boxes side by side do so on their own. The strip is then painted in equal pieces.

use std::collections::HashSet;

use super::*;
use crate::limits;

/// The first of the contents would lie across the end of the page; whoever holds them moves down.
struct Ask;

/// A table that shows its head and its foot again on every page.
struct Open {
    head: f32,
    foot: f32,
}
/// How far something was moved, for boxes that hang elsewhere: old top, distance, left and right.
type Spot = (f32, f32, f32, f32);

struct Pager {
    h: f32,
    open: Vec<Open>,
    spots: Vec<Spot>,
    /// Boxes with a break inside that somebody asked for.
    forced: HashSet<*const LBox>,
    /// How many boxes may still be placed. Boxes in rows are placed twice at times.
    work: usize,
}

/// Something in the flow of a box: its number, its old top and bottom in the strip.
#[derive(Clone, Copy)]
struct Item {
    i: usize,
    top: f32,
    end: f32,
}

/// The tree with room at the ends of pages that are `h` high, and the number of pages.
pub fn paginate(tree: &LayoutTree, h: f32) -> (LayoutTree, usize) {
    let h = h.max(10.0);
    let mut p = Pager { h, open: vec![], spots: vec![], forced: HashSet::new(), work: 0 };
    p.work = p.look(&tree.root) * 8 + 1000;
    let root = p.place(&tree.root, 0.0, 0.0, 0.0, false).unwrap_or_else(|_| tree.root.clone());
    let end = end_of(&root, 0.0, 0);
    let tree = LayoutTree { width: tree.width, height: root.ext.1.max(root.h), root };
    (tree, ((end - 0.5) / h).ceil().max(1.0) as usize)
}

/// Where the contents end. The room below them that belongs to the page itself needs no paper.
fn end_of(b: &LBox, y: f32, depth: u32) -> f32 {
    if depth > 2 || b.kind != Kind::Box || b.style.cuts().1 && depth > 0 {
        return y + if b.style.cuts().1 { b.h } else { b.h.max(b.ext.1) };
    }
    let kids = b.children.iter().filter(|c| c.b.style.position != Position::Fixed).map(|c| end_of(&c.b, y + c.y, depth + 1));
    kids.chain(b.texts.iter().map(|t| y + t.y + t.style.font.size * 0.3)).fold(y, f32::max)
}

fn page(b: Break) -> bool {
    b == Break::Page
}
fn avoid(b: Break) -> bool {
    matches!(b, Break::Avoid | Break::AvoidPage)
}
fn flows(b: &LBox) -> bool {
    !b.style.out_of_flow() && b.kind != Kind::Inline
}
/// What the first or last box in a box asks for counts for that box as well.
fn asks(mut b: &LBox, side: usize) -> Break {
    loop {
        if b.style.breaks[side] != Break::Auto {
            return b.style.breaks[side];
        }
        let mut kids = b.children.iter().filter(|c| flows(&c.b) && c.b.style.float == Side::None);
        let next = if b.lines.is_some() || across(&b.style) { None } else if side == 0 { kids.next() } else { kids.next_back() };
        match next {
            Some(c) => b = &c.b,
            None => return Break::Auto,
        }
    }
}
/// Whether the contents of a box stand side by side.
fn across(s: &Style) -> bool {
    matches!(s.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid | Display::Row) || in_columns(s)
}
/// Whether a box stays in one piece on paper.
fn solid(b: &LBox) -> bool {
    let s = &b.style;
    b.kind != Kind::Box || b.control || s.moved() || s.masked() || s.line_clamp.is_some() || s.cuts().1 && !(s.height.is_auto() && s.max_height.is_auto())
}

impl Pager {
    /// Counts the boxes and finds those with breaks inside.
    fn look(&mut self, b: &Rc<LBox>) -> usize {
        if limits::deep() {
            return 1;
        }
        let (mut n, mut any) = (1, false);
        for c in &b.children {
            n += self.look(&c.b);
            any |= page(c.b.style.breaks[0]) || page(c.b.style.breaks[1]) || self.forced.contains(&Rc::as_ptr(&c.b));
        }
        if any {
            self.forced.insert(Rc::as_ptr(b));
        }
        n
    }

    fn page(&self, y: f32) -> f32 {
        ((y + EPS) / self.h).floor()
    }
    /// The first place for contents on the page of `y`.
    fn low(&self, y: f32) -> f32 {
        self.page(y) * self.h + self.open.iter().map(|o| o.head).sum::<f32>()
    }
    /// The first place on the page after `y`.
    fn next(&self, y: f32) -> f32 {
        self.low(y) + self.h
    }
    /// Where contents that begin at `y` have to end.
    fn end(&self, y: f32) -> f32 {
        (self.page(y) + 1.0) * self.h - self.open.iter().map(|o| o.foot).sum::<f32>()
    }
    fn fresh(&self, y: f32) -> bool {
        y <= self.low(y) + EPS
    }

    /// `b` with its top at `top`, after `old`. With `may` it can ask to be moved instead.
    fn place(&mut self, b: &Rc<LBox>, x: f32, old: f32, top: f32, may: bool) -> Result<Rc<LBox>, Ask> {
        self.spots.push((old, top - old, x, x + b.w));
        let fits = top + b.h.max(if b.style.cuts().1 { 0.0 } else { b.ext.1 }) <= self.end(top) + EPS;
        if fits && !self.forced.contains(&Rc::as_ptr(b)) || self.work == 0 || limits::deep() {
            return Ok(b.clone());
        }
        self.work -= 1;
        let whole = solid(b) || in_columns(&b.style) && b.h <= self.h;
        if !fits && may && (whole || avoid(b.style.breaks[2]) && b.h <= self.h) {
            return Err(Ask);
        }
        if solid(b) {
            return Ok(b.clone());
        }
        let first = self.spots.len();
        let mut n = LBox { lines: None, children: b.children.clone(), texts: b.texts.clone(), ..(**b).clone() };
        let more = match b.lines.clone().filter(|l| !l.is_empty()) {
            Some(lines) => self.lines(b, &mut n, &lines, x, old, top, may)?,
            None if across(&b.style) => self.rows(b, &mut n, x, old, top, may)?,
            None => self.stack(b, &mut n, x, old, top, may)?,
        };
        n.h = (b.h + more).max(0.0);
        n.lines = b.lines.clone();
        // What is out of the flow moves with whatever is beside it.
        for (c, old_c) in n.children.iter_mut().zip(&b.children) {
            if c.b.style.out_of_flow() && !(c.b.style.position == Position::Fixed && b.node.is_none()) {
                let (s, y, cx) = (&old_c.b.style, old + old_c.y, x + old_c.x);
                let near = |s: &&Spot| s.0 <= y + EPS;
                let by = if s.inset[0].is_auto() && !s.inset[2].is_auto() {
                    top - old + more
                } else {
                    let here = &self.spots[first..];
                    let beside = here.iter().filter(near).filter(|s| s.2 <= cx + 1.0 && cx < s.3 + 1.0).max_by(|a, b| a.0.total_cmp(&b.0));
                    beside.or_else(|| here.iter().filter(near).max_by(|a, b| a.0.total_cmp(&b.0))).map_or(top - old, |s| s.1)
                };
                c.y += by - (top - old);
                let keep = self.spots.len();
                if let Ok(k) = self.place(&old_c.b, cx, y, top + c.y, false) {
                    c.b = k;
                }
                self.spots.truncate(keep);
                if !s.inset[0].is_auto() && !s.inset[2].is_auto() && s.height.is_auto() && more > 0.0 {
                    let more = (more - (by - (top - old))).max(0.0);
                    c.b = Rc::new(LBox { h: c.b.h + more, ..(*c.b).clone() });
                }
            }
        }
        n.flow.1 += more;
        Cx::set_extent(&mut n);
        Ok(Rc::new(n))
    }

    /// Lines of text. Returns by how much they end further down.
    #[allow(clippy::too_many_arguments)]
    fn lines(&mut self, b: &LBox, n: &mut LBox, lines: &[Line], x: f32, old: f32, top: f32, may: bool) -> Result<f32, Ask> {
        let base = top - old;
        let (count, orphans, widows) = (lines.len(), b.style.orphans.max(1) as usize, b.style.widows.max(1) as usize);
        let mut by = vec![base; count];
        let (mut shift, mut start, mut i) = (base, 0, 0);
        while i < count {
            let l = &lines[i];
            let y = old + l.y + shift;
            by[i] = shift;
            if y + l.h <= self.end(y) + EPS || l.h > self.h && (self.fresh(y) || i > start) {
                let low = self.low(y);
                if y < low - EPS {
                    shift += low - y;
                    by[i] = shift;
                }
                i += 1;
                continue;
            }
            // Neither a few lines alone at the end of a page, nor alone on the next one.
            let mut at = if count - i < widows { count.saturating_sub(widows) } else { i };
            if at <= start || start == 0 && at < orphans {
                at = start;
            }
            if at == start {
                let y = old + lines[start].y + by[start];
                if start == 0 && may {
                    return Err(Ask);
                }
                if self.fresh(y) || start > 0 {
                    at = i;
                }
            }
            let y = old + lines[at].y + by[at];
            if self.fresh(y) {
                // Higher than the page.
                i += 1;
                continue;
            }
            shift = by[at] + self.next(y) - y;
            (start, i) = (at, at);
        }
        for (l, s) in lines.iter().zip(&by) {
            self.spots.push((old + l.y, *s, x, x + b.w));
        }
        let (mut row, mut more) = (0, shift - base);
        for (i, c) in n.children.iter_mut().enumerate() {
            while row + 1 < count && i >= lines[row].kids {
                row += 1;
            }
            if c.b.style.out_of_flow() {
                continue;
            }
            let float = c.b.style.float != Side::None;
            let s = if float { lines.iter().zip(&by).take_while(|l| l.0.y <= c.y + EPS).last().map_or(base, |l| *l.1) } else { by[row] };
            let (kx, ky) = (x + c.x, old + c.y);
            let mut to = ky + s;
            let old_end = c.y + c.b.h;
            if float {
                let fresh = self.fresh(to);
                match self.place(&c.b.clone(), kx, ky, to, !fresh) {
                    Ok(k) => c.b = k,
                    Err(Ask) => {
                        to = self.next(to);
                        c.b = self.place(&c.b.clone(), kx, ky, to, false).unwrap_or_else(|_| c.b.clone());
                    }
                }
            }
            c.y = to - top;
            if float && old_end <= b.h + EPS {
                more = more.max(c.y + c.b.h - b.h);
            }
        }
        row = 0;
        for (i, t) in n.texts.iter_mut().enumerate() {
            while row < count && i >= lines[row].texts {
                row += 1;
            }
            // Marks of lists come last and belong to the first line.
            t.y += by[if row < count { row } else { 0 }] - base;
        }
        Ok(more)
    }

    fn items(b: &LBox, old: f32) -> Vec<Item> {
        b.children.iter().enumerate().filter(|(_, c)| flows(&c.b)).map(|(i, c)| Item { i, top: old + c.y - c.down, end: old + c.y - c.down + c.b.h }).collect()
    }

    /// Boxes below each other, with floats beside them.
    #[allow(clippy::too_many_arguments)]
    fn stack(&mut self, b: &LBox, n: &mut LBox, x: f32, old: f32, top: f32, may: bool) -> Result<f32, Ask> {
        let base = top - old;
        let mut list = Self::items(b, old);
        let table = matches!(b.style.display, Display::Table | Display::InlineTable);
        if table {
            list.sort_by(|a, b| a.top.total_cmp(&b.top));
        }
        let shown = |i: &Item| b.children[i.i].b.style.display;
        // Only heads that leave room for what is below them.
        let part = |d: Display| list.iter().position(|i| shown(i) == d && i.end - i.top <= self.h * 0.25);
        let head = part(Display::HeaderGroup).filter(|&k| k + 1 < list.len());
        let foot = part(Display::FooterGroup).filter(|&k| k > head.map_or(0, |h| h + 1) || head.is_none() && k > 0);
        let body = head.map_or(0, |k| k + 1)..foot.unwrap_or(list.len());
        let gap = |a: usize, b: usize| (list[b].top - list[a].end).max(0.0);
        let own = Open { head: head.map_or(0.0, |k| list[k].end - list[k].top + gap(k, k + 1)), foot: foot.map_or(0.0, |k| list[k].end - list[k].top + gap(k - 1, k)) };
        let repeats = table && (head.is_some() || foot.is_some());
        let depth = self.open.len();
        // Where each was put, and what is in the flow before it.
        let mut at: Vec<(f32, f32)> = vec![(0.0, 0.0); list.len()];
        let (mut k, mut pushed, mut moved) = (0, None, usize::MAX);
        let mut floats: Vec<(f32, f32)> = vec![];
        let is_float = |k: usize| b.children[list[k].i].b.style.float != Side::None;
        while k < list.len() {
            self.open.truncate(depth);
            if repeats && body.contains(&k) {
                self.open.push(Open { ..own });
            }
            let it = list[k];
            let c = &b.children[it.i];
            let float = is_float(k);
            let prev = (0..k).rev().find(|&j| !is_float(j));
            let mut shift = prev.map_or(base, |j| at[j].1 - list[j].end);
            shift = floats.iter().filter(|f| f.0 <= it.top + EPS).map(|f| f.1).fold(shift, f32::max);
            let mut to = it.top + shift;
            let between = prev.map(|j| (asks(&b.children[list[j].i].b, 1), if float { Break::Auto } else { asks(&c.b, 0) }));
            if let Some((j, (a, z))) = prev.zip(between).filter(|_| !float) {
                let end = at[j].1;
                if page(a) || page(z) {
                    // The margin after such a break stays.
                    to = self.next(end - 2.0 * EPS) + c.b.mt.get().max(0.0);
                } else if self.page(to) > self.page(end - 2.0 * EPS) && end <= self.low(to) + EPS && !table && b.style.display != Display::RowGroup {
                    to = self.low(to);
                }
            }
            to = to.max(if self.page(to) > self.page(top) { self.low(to) } else { to });
            if pushed.take() == Some(k) {
                to = self.next(to);
            }
            let fresh = self.fresh(to);
            let placed = self.place(&c.b, x + c.x, it.top, to, !fresh);
            let new = match placed {
                Ok(new) => new,
                Err(Ask) => {
                    if prev.is_none() && may && !float {
                        self.open.truncate(depth);
                        return Err(Ask);
                    }
                    // What should stay together goes down together.
                    let mut first = k;
                    while !float && first > 0 {
                        let Some(j) = (0..first).rev().find(|&j| !is_float(j)) else { break };
                        let (p, q) = (&b.children[list[j].i].b, &b.children[list[first].i].b);
                        let tied = avoid(asks(p, 1)) || avoid(asks(q, 0)) || head == Some(j) || foot == Some(first) && first == k;
                        if !tied || self.page(at[j].0) != self.page(to) {
                            break;
                        }
                        first = j;
                    }
                    if first < k && first != moved {
                        if (0..first).all(is_float) {
                            if may {
                                self.open.truncate(depth);
                                return Err(Ask);
                            }
                        }
                        if !self.fresh(at[first].0) {
                            (pushed, moved, k) = (Some(first), first, first);
                            continue;
                        }
                    }
                    to = self.next(to);
                    self.place(&c.b, x + c.x, it.top, to, false).unwrap_or_else(|_| c.b.clone())
                }
            };
            at[k] = (to, to + new.h);
            if float {
                floats.push((it.end, to + new.h - it.end));
            }
            n.children[it.i].y = to + c.down - top;
            n.children[it.i].b = new;
            k += 1;
        }
        self.open.truncate(depth);
        // A mark of a list stands beside the first of the contents.
        let lead = list.first().map_or(0.0, |i| at[0].0 - i.top - base);
        n.texts.iter_mut().for_each(|t| t.y += lead);
        if repeats {
            self.again(b, n, &list, &at, head, foot, body, top);
        }
        let last = (0..list.len()).rev().find(|&k| !is_float(k));
        let more = last.map_or(0.0, |k| at[k].1 - list[k].end - base);
        let inside = |k: &usize| is_float(*k) && list[*k].end <= old + b.h + EPS;
        Ok((0..list.len()).filter(inside).map(|k| at[k].1 - top - b.h).fold(more, f32::max))
    }

    /// Adds the head and the foot of a table to all pages where it goes on.
    #[allow(clippy::too_many_arguments)]
    fn again(&self, b: &LBox, n: &mut LBox, list: &[Item], at: &[(f32, f32)], head: Option<usize>, foot: Option<usize>, body: std::ops::Range<usize>, top: f32) {
        let Some((start, end)) = body.clone().next().map(|k| (at[k].0, at[body.end - 1].1)) else { return };
        let (from, to) = (self.page(start), self.page(end - 2.0 * EPS));
        if to <= from || to - from > 5000.0 {
            return;
        }
        let above: f32 = self.open.iter().map(|o| o.head).sum();
        let below: f32 = self.open.iter().map(|o| o.foot).sum();
        let mut feet = vec![0.0f32; (to - from) as usize];
        for k in body {
            let g = &n.children[list[k].i].b;
            let rows = g.children.iter().filter(|c| c.b.style.display == Display::Row).map(|c| (at[k].0 + c.y, c.b.h));
            let all: Vec<(f32, f32)> = if g.style.display.rows() && g.style.display != Display::Row { rows.collect() } else { vec![(at[k].0, g.h)] };
            for (y, h) in all {
                let (a, z) = (self.page(y), self.page(y + h - 2.0 * EPS));
                for p in a as i64..=z as i64 {
                    if let Some(f) = feet.get_mut((p as f32 - from) as usize) {
                        *f = f.max(if p == z as i64 { y + h } else { f32::INFINITY });
                    }
                }
            }
        }
        for (i, foot_at) in feet.into_iter().enumerate() {
            let p = (from + i as f32 + 1.0) * self.h;
            if let Some(k) = head {
                let c = &b.children[list[k].i];
                n.children.push(Child { y: p + above - top + c.down, ..c.clone() });
            }
            if let Some(k) = foot {
                let c = &b.children[list[k].i];
                let gap = (list[k].top - list[k - 1].end).max(0.0);
                n.children.push(Child { y: (foot_at + gap).min(p - below - c.b.h) - top + c.down, ..c.clone() });
            }
        }
    }

    /// Boxes side by side: those in one row, or in one cell of a grid after the other.
    #[allow(clippy::too_many_arguments)]
    fn rows(&mut self, b: &LBox, n: &mut LBox, x: f32, old: f32, top: f32, may: bool) -> Result<f32, Ask> {
        let base = top - old;
        let mut list = Self::items(b, old);
        list.sort_by(|a, b| a.top.total_cmp(&b.top));
        let (mut from, mut above, mut last) = (0, base, None::<f32>);
        while from < list.len() {
            let mut end = list[from].end;
            let mut to = from + 1;
            while to < list.len() && list[to].top < end - EPS {
                end = end.max(list[to].end);
                to += 1;
            }
            let group = &list[from..to];
            let forced = last.is_some() && group.iter().any(|i| page(asks(&b.children[i.i].b, 0)));
            let mut shift = above;
            if let Some(l) = last.filter(|_| forced) {
                shift = self.next(l - 2.0 * EPS) - group[0].top;
            }
            let mut put: Vec<(f32, Rc<LBox>)> = vec![];
            let mut whole = true;
            'again: loop {
                put.clear();
                for (k, it) in group.iter().enumerate() {
                    let c = &b.children[it.i];
                    let over = group[k.saturating_sub(400)..k].iter().zip(&put[k.saturating_sub(400)..]).filter(|(g, _)| g.end <= it.top + EPS);
                    let s = over.map(|(g, p)| p.0 + p.1.h - g.end).fold(shift, f32::max);
                    let mut y = it.top + s;
                    if self.page(y) > self.page(top) {
                        y = y.max(self.low(y));
                    }
                    let fresh = self.fresh(y);
                    let new = match self.place(&c.b, x + c.x, it.top, y, !fresh) {
                        Ok(new) => new,
                        Err(Ask) => {
                            // The others beside its first lines go down with it.
                            if whole && it.top - group[0].top < 24.0 && !self.fresh(group[0].top + shift) {
                                if last.is_none() && may {
                                    return Err(Ask);
                                }
                                let g = group[0].top + shift;
                                (shift, whole) = (shift + self.next(g) - g, false);
                                continue 'again;
                            }
                            y = self.next(y);
                            self.place(&c.b, x + c.x, it.top, y, false).unwrap_or_else(|_| c.b.clone())
                        }
                    };
                    put.push((y, new));
                }
                break;
            }
            let low = group.iter().zip(&put).map(|(_, p)| p.0 + p.1.h).fold(f32::MIN, f32::max);
            for (it, (y, new)) in group.iter().zip(put) {
                let c = &mut n.children[it.i];
                // Those that reached down to the end of the row still do.
                c.b = if (it.end - end).abs() < 0.5 && new.h + 0.5 < low - y && !solid(&new) { Rc::new(LBox { h: low - y, ext: (new.ext.0, new.ext.1.max(low - y)), ..(*new).clone() }) } else { new };
                c.y = y + c.down - top;
            }
            above = above.max(low - end);
            last = Some(low);
            from = to;
        }
        Ok(if last.is_some() { above - base } else { 0.0 })
    }
}
