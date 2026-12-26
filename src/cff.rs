//! PostScript outlines in OpenType fonts (`CFF ` table, Type 2 charstrings).

use crate::ttf::{Line, Point, curve};

#[derive(Clone, Default)]
pub struct Cff {
    glyphs: Index,
    global: Index,
    /// Local subroutines of each font dictionary.
    local: Vec<Index>,
    select: usize,
}

/// Where a list of byte strings lies: count, offset size, start of the offsets, start of the data.
#[derive(Clone, Copy, Default)]
struct Index(usize, usize, usize, usize);

fn num(d: &[u8], at: usize, n: usize) -> usize {
    d.get(at..at + n).map_or(0, |b| b.iter().fold(0, |v, x| v << 8 | *x as usize))
}

impl Index {
    /// The list at `at` and where it ends.
    fn open(d: &[u8], at: usize) -> (Index, usize) {
        let (n, size) = (num(d, at, 2), num(d, at + 2, 1));
        if n == 0 {
            return (Index::default(), at + 2);
        }
        let i = Index(n, size, at + 3, at + 2 + (n + 1) * size);
        (i, i.3 + num(d, i.2 + n * size, size))
    }
    fn get<'a>(&self, d: &'a [u8], i: usize) -> &'a [u8] {
        if i >= self.0 {
            return &[];
        }
        let at = |i: usize| self.3 + num(d, self.2 + i * self.1, self.1);
        d.get(at(i)..at(i + 1)).unwrap_or(&[])
    }
}

/// Operands of an operator in a dictionary.
fn dict(d: &[u8], want: usize) -> Option<Vec<f32>> {
    let (mut i, mut v) = (0, vec![]);
    while i < d.len() {
        let b = d[i] as usize;
        i += 1;
        match b {
            0..=21 => {
                let op = if b == 12 { i += 1; 1200 + num(d, i - 1, 1) } else { b };
                if op == want {
                    return Some(v);
                }
                v.clear();
            }
            28 => { v.push(num(d, i, 2) as u16 as i16 as f32); i += 2 }
            29 => { v.push(num(d, i, 4) as u32 as i32 as f32); i += 4 }
            30 => {
                // Decimal digits, two per byte.
                let mut s = String::new();
                'n: while i < d.len() {
                    i += 1;
                    for k in [d[i - 1] >> 4, d[i - 1] & 15] {
                        match k {
                            0..=9 => s.push((b'0' + k) as char),
                            10 => s.push('.'),
                            11 => s.push('e'),
                            12 => s.push_str("e-"),
                            14 => s.push('-'),
                            _ => break 'n,
                        }
                    }
                }
                v.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => v.push(b as f32 - 139.0),
            247..=250 => { v.push(((b - 247) * 256 + num(d, i, 1) + 108) as f32); i += 1 }
            251..=254 => { v.push(-(((b - 251) * 256 + num(d, i, 1) + 108) as f32)); i += 1 }
            _ => {}
        }
    }
    None
}

struct Pen<'a> {
    d: &'a [u8],
    cff: &'a Cff,
    local: Index,
    m: [f32; 6],
    out: &'a mut Vec<Line>,
    stack: Vec<f32>,
    at: Point,
    start: Point,
    hints: usize,
    /// Whether the glyph's width, an optional extra first operand, was passed.
    begun: bool,
    steps: u32,
}

impl Cff {
    /// `d` is the whole file.
    pub fn open(d: &[u8], at: usize) -> Option<Cff> {
        let (_, p) = Index::open(d, at + num(d, at + 2, 1));
        let (tops, p) = Index::open(d, p);
        let (_, p) = Index::open(d, p);
        let (global, _) = Index::open(d, p);
        let top = tops.get(d, 0);
        let offset = |op: usize| dict(top, op).and_then(|v| v.last().copied()).filter(|v| *v > 0.0).map(|v| at + v as usize);
        let private = |dd: &[u8]| {
            let v = dict(dd, 18).filter(|v| v.len() > 1)?;
            let (len, from) = (v[0] as usize, at + v[1] as usize);
            let subrs = *dict(d.get(from..from + len)?, 19)?.first()? as usize;
            Some(Index::open(d, from + subrs).0)
        };
        let glyphs = Index::open(d, offset(17)?).0;
        let mut c = Cff { glyphs, global, local: vec![], select: 0 };
        match offset(1236) {
            Some(a) => {
                let fonts = Index::open(d, a).0;
                c.local = (0..fonts.0).map(|i| private(fonts.get(d, i)).unwrap_or_default()).collect();
                c.select = offset(1237).unwrap_or(0);
            }
            None => c.local.push(private(top).unwrap_or_default()),
        }
        Some(c)
    }

    pub fn outline(&self, d: &[u8], g: usize, m: [f32; 6], out: &mut Vec<Line>) {
        let s = self.select;
        let font = match (s, num(d, s, 1)) {
            (0, _) => 0,
            (_, 0) => num(d, s + 1 + g, 1),
            _ => (0..num(d, s + 1, 2)).map(|i| s + 3 + i * 3).take_while(|r| num(d, *r, 2) <= g).last().map_or(0, |r| num(d, r + 2, 1)),
        };
        let local = self.local.get(font).copied().unwrap_or_default();
        let mut p = Pen { d, cff: self, local, m, out, stack: vec![], at: (0.0, 0.0), start: (0.0, 0.0), hints: 0, begun: false, steps: 0 };
        p.run(self.glyphs.get(d, g), 0);
        p.close();
    }
}

impl Pen<'_> {
    fn map(&self, p: Point) -> Point {
        let m = &self.m;
        (m[0] * p.0 + m[2] * p.1 + m[4], m[1] * p.0 + m[3] * p.1 + m[5])
    }
    /// Closes the contour; the next one starts relative to its last point all the same.
    fn close(&mut self) {
        if self.at != self.start {
            self.out.push((self.map(self.at), self.map(self.start)));
        }
    }
    fn go(&mut self, dx: f32, dy: f32) {
        self.close();
        self.at = (self.at.0 + dx, self.at.1 + dy);
        self.start = self.at;
    }
    fn line(&mut self, dx: f32, dy: f32) {
        let q = (self.at.0 + dx, self.at.1 + dy);
        self.out.push((self.map(self.at), self.map(q)));
        self.at = q;
    }
    fn curve(&mut self, v: [f32; 6]) {
        let a = self.at;
        let b = (a.0 + v[0], a.1 + v[1]);
        let c = (b.0 + v[2], b.1 + v[3]);
        let e = (c.0 + v[4], c.1 + v[5]);
        let [a, b, c, e1] = [a, b, c, e].map(|p| self.map(p));
        // Two quadratic curves per half are close enough at text sizes.
        let mid = |a: Point, b: Point| ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let split = |a: Point, b: Point, c: Point, e: Point| {
            let (ab, bc, ce) = (mid(a, b), mid(b, c), mid(c, e));
            let (l, r) = (mid(ab, bc), mid(bc, ce));
            let m = mid(l, r);
            ([a, ab, l, m], [m, r, ce, e])
        };
        let (l, r) = split(a, b, c, e1);
        for h in [l, r] {
            let (x, y) = split(h[0], h[1], h[2], h[3]);
            for q in [x, y] {
                let k = |i: usize, j: usize| (3.0 * q[i].0 - q[j].0, 3.0 * q[i].1 - q[j].1);
                let (u, w) = (k(1, 0), k(2, 3));
                curve(q[0], ((u.0 + w.0) * 0.25, (u.1 + w.1) * 0.25), q[3], self.out);
            }
        }
        self.at = e;
    }

    /// Runs a charstring; true when the glyph is finished.
    fn run(&mut self, s: &[u8], depth: u8) -> bool {
        let mut i = 0;
        while i < s.len() {
            let b = s[i] as usize;
            i += 1;
            self.steps += 1;
            if self.steps > 200_000 || self.stack.len() > 512 {
                return true;
            }
            match b {
                28 => { self.stack.push(num(s, i, 2) as u16 as i16 as f32); i += 2; continue }
                32..=246 => { self.stack.push(b as f32 - 139.0); continue }
                247..=250 => { self.stack.push(((b - 247) * 256 + num(s, i, 1) + 108) as f32); i += 1; continue }
                251..=254 => { self.stack.push(-(((b - 251) * 256 + num(s, i, 1) + 108) as f32)); i += 1; continue }
                255 => { self.stack.push(num(s, i, 4) as u32 as i32 as f32 / 65536.0); i += 4; continue }
                10 | 29 => {
                    let subs = if b == 10 { self.local } else { self.cff.global };
                    let bias = if subs.0 < 1240 { 107 } else if subs.0 < 33900 { 1131 } else { 32768 };
                    let k = self.stack.pop().unwrap_or(0.0) as i32 + bias;
                    if depth < 10 && k >= 0 && self.run(subs.get(self.d, k as usize), depth + 1) {
                        return true;
                    }
                    continue;
                }
                11 => return false,
                _ => {}
            }
            let mut v = std::mem::take(&mut self.stack);
            // Hints, moves and the end may carry the width in front.
            let extra = match b {
                1 | 3 | 18 | 19 | 20 | 23 => v.len() % 2 == 1,
                21 => v.len() > 2,
                4 | 22 => v.len() > 1,
                14 => v.len() == 1 || v.len() == 5,
                _ => false,
            };
            if matches!(b, 1 | 3 | 4 | 14 | 18..=23) && !std::mem::replace(&mut self.begun, true) && extra {
                v.remove(0);
            }
            let n = v.len();
            let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
            match b {
                1 | 3 | 18 | 23 => self.hints += n / 2,
                19 | 20 => {
                    self.hints += n / 2;
                    i += self.hints.div_ceil(8);
                }
                21 => self.go(at(0), at(1)),
                22 => self.go(at(0), 0.0),
                4 => self.go(0.0, at(0)),
                5 => v.chunks_exact(2).for_each(|c| self.line(c[0], c[1])),
                6 | 7 => v.iter().enumerate().for_each(|(i, d)| if (i % 2 == 0) == (b == 6) { self.line(*d, 0.0) } else { self.line(0.0, *d) }),
                8 | 24 => {
                    v.chunks_exact(6).for_each(|c| self.curve(c.try_into().unwrap()));
                    if b == 24 && n >= 2 {
                        self.line(at(n - 2), at(n - 1));
                    }
                }
                25 if n >= 6 => {
                    v[..n - 6].chunks_exact(2).for_each(|c| self.line(c[0], c[1]));
                    self.curve(v[n - 6..].try_into().unwrap());
                }
                26 | 27 => {
                    let mut side = if n % 4 == 1 { at(0) } else { 0.0 };
                    for c in v[n % 4..].chunks_exact(4) {
                        self.curve(if b == 26 { [side, c[0], c[1], c[2], 0.0, c[3]] } else { [c[0], side, c[1], c[2], c[3], 0.0] });
                        side = 0.0;
                    }
                }
                30 | 31 => {
                    let mut flat = b == 31;
                    for (k, c) in v.chunks_exact(4).enumerate() {
                        let end = if n % 4 == 1 && (k + 1) * 4 + 1 == n { at(n - 1) } else { 0.0 };
                        self.curve(if flat { [c[0], 0.0, c[1], c[2], end, c[3]] } else { [0.0, c[0], c[1], c[2], c[3], end] });
                        flat = !flat;
                    }
                }
                14 => return true,
                12 => {
                    let op = num(s, i, 1);
                    i += 1;
                    match op {
                        34 => {
                            self.curve([at(0), 0.0, at(1), at(2), at(3), 0.0]);
                            self.curve([at(4), 0.0, at(5), -at(2), at(6), 0.0]);
                        }
                        35 => (0..2).for_each(|k| self.curve(std::array::from_fn(|i| at(k * 6 + i)))),
                        36 => {
                            self.curve([at(0), at(1), at(2), at(3), at(4), 0.0]);
                            self.curve([at(5), 0.0, at(6), at(7), at(8), -(at(1) + at(3) + at(7))]);
                        }
                        37 => {
                            let (dx, dy) = ((0..5).map(|i| at(i * 2)).sum::<f32>(), (0..5).map(|i| at(i * 2 + 1)).sum::<f32>());
                            let (x, y) = if dx.abs() > dy.abs() { (at(10), -dy) } else { (-dx, at(10)) };
                            self.curve(std::array::from_fn(&at));
                            self.curve([at(6), at(7), at(8), at(9), x, y]);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        false
    }
}
