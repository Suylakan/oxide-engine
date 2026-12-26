//! Writes PDF files. Text stays text, with the outlines of its fonts; plain boxes are shapes,
//! and what is neither becomes a picture. Coordinates are dots of the page, down from its top.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

use tiny_skia::{BlendMode, PathBuilder, PathSegment, Pixmap, Transform};

use crate::css::Color;
use crate::fonts::{FaceId, FontSet, Spec};
use crate::layout::Rect;
use crate::paint::Img;

// ───────────────────────── Deflate ─────────────────────────

/// Bits, the lowest first.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    held: u64,
    n: u32,
}
impl Bits {
    fn put(&mut self, v: u32, n: u32) {
        self.held |= (v as u64) << self.n;
        self.n += n;
        while self.n >= 8 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.n -= 8;
        }
    }
}

/// Lengths of the codes for symbols that occur so often, none longer than `max`.
fn code_lengths(freq: &[u32], max: u8) -> Vec<u8> {
    let mut freq = freq.to_vec();
    loop {
        // Nodes of the tree: how often, and the two below.
        let mut nodes: Vec<(u32, usize, usize)> = freq.iter().map(|f| (*f, 0, 0)).collect();
        let mut heap: std::collections::BinaryHeap<_> = freq.iter().enumerate().filter(|f| *f.1 > 0).map(|(i, f)| std::cmp::Reverse((*f, i))).collect();
        let mut out = vec![0u8; freq.len()];
        if heap.len() < 2 {
            heap.into_iter().for_each(|h| out[h.0.1] = 1);
            return out;
        }
        while heap.len() > 1 {
            let (a, b) = (heap.pop().unwrap().0, heap.pop().unwrap().0);
            nodes.push((a.0 + b.0, a.1, b.1));
            heap.push(std::cmp::Reverse((a.0 + b.0, nodes.len() - 1)));
        }
        let mut depth = vec![0u8; nodes.len()];
        for i in (freq.len()..nodes.len()).rev() {
            (depth[nodes[i].1], depth[nodes[i].2]) = (depth[i].saturating_add(1), depth[i].saturating_add(1));
        }
        if depth[..freq.len()].iter().all(|d| *d <= max) {
            return depth[..freq.len()].to_vec();
        }
        // Flatter numbers make a flatter tree.
        freq.iter_mut().filter(|f| **f > 0).for_each(|f| *f = (*f >> 2) + 1);
    }
}
/// Codes for these lengths, with their bits in the order they are written in.
fn codes(len: &[u8]) -> Vec<(u32, u32)> {
    let mut code = 0u32;
    let mut out = vec![(0, 0); len.len()];
    for l in 1..=15u8 {
        code <<= 1;
        for (i, _) in len.iter().enumerate().filter(|x| *x.1 == l) {
            out[i] = (code.reverse_bits() >> (32 - l as u32), l as u32);
            code += 1;
        }
    }
    out
}

const LENGTHS: [(u16, u8); 29] = [(3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1), (13, 1), (15, 1), (17, 1), (19, 2), (23, 2), (27, 2), (31, 2), (35, 3), (43, 3), (51, 3), (59, 3), (67, 4), (83, 4), (99, 4), (115, 4), (131, 5), (163, 5), (195, 5), (227, 5), (258, 0)];
fn far(i: usize) -> (u32, u32) {
    if i < 4 { (i as u32 + 1, 0) } else { ((2 + (i as u32 & 1) << (i / 2 - 1)) + 1, i as u32 / 2 - 1) }
}

fn block(w: &mut Bits, syms: &[(u16, u16)], last: bool) {
    let (mut lits, mut dists) = ([0u32; 286], [0u32; 30]);
    let kind = |len: u16| LENGTHS.partition_point(|l| l.0 <= len) - 1;
    let dist = |d: u16| (0..30).rev().find(|&i| far(i).0 <= d as u32).unwrap();
    for &(a, d) in syms {
        if d == 0 { lits[a as usize] += 1 } else { (lits[257 + kind(a)], dists[dist(d)]) = (lits[257 + kind(a)] + 1, dists[dist(d)] + 1) }
    }
    lits[256] = 1;
    // Some readers want two codes for distances.
    (dists[0], dists[1]) = (dists[0].max(1), dists[1].max(1));
    let (ll, dl) = (code_lengths(&lits, 15), code_lengths(&dists, 15));
    let used = |l: &[u8], least: usize| l.iter().rposition(|v| *v > 0).map_or(least, |i| (i + 1).max(least));
    let (nl, nd) = (used(&ll, 257), used(&dl, 1));
    // The lengths themselves, runs in short.
    let all: Vec<u8> = ll[..nl].iter().chain(&dl[..nd]).copied().collect();
    let mut runs: Vec<(u8, u32, u32)> = vec![];
    let mut i = 0;
    while i < all.len() {
        let n = all[i..].iter().take_while(|v| **v == all[i]).count();
        if all[i] == 0 && n >= 3 {
            let n = n.min(138);
            runs.push(if n < 11 { (17, n as u32 - 3, 3) } else { (18, n as u32 - 11, 7) });
            i += n;
        } else if n >= 4 {
            let n = (n - 1).min(6);
            runs.push((all[i], 0, 0));
            runs.push((16, n as u32 - 3, 2));
            i += n + 1;
        } else {
            runs.push((all[i], 0, 0));
            i += 1;
        }
    }
    let mut kinds = [0u32; 19];
    runs.iter().for_each(|r| kinds[r.0 as usize] += 1);
    let kl = code_lengths(&kinds, 7);
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let nk = ORDER.iter().rposition(|&i| kl[i] > 0).map_or(4, |i| (i + 1).max(4));
    w.put(last as u32 | 2 << 1, 3);
    w.put((nl - 257) as u32, 5);
    w.put((nd - 1) as u32, 5);
    w.put((nk - 4) as u32, 4);
    ORDER[..nk].iter().for_each(|&i| w.put(kl[i] as u32, 3));
    let (lc, dc, kc) = (codes(&ll), codes(&dl), codes(&kl));
    for (k, v, n) in runs {
        w.put(kc[k as usize].0, kc[k as usize].1);
        w.put(v, n);
    }
    for &(a, d) in syms {
        if d == 0 {
            w.put(lc[a as usize].0, lc[a as usize].1);
            continue;
        }
        let k = kind(a);
        w.put(lc[257 + k].0, lc[257 + k].1);
        w.put((a - LENGTHS[k].0) as u32, LENGTHS[k].1 as u32);
        let k = dist(d);
        w.put(dc[k].0, dc[k].1);
        w.put(d as u32 - far(k).0, far(k).1);
    }
    w.put(lc[256].0, lc[256].1);
}

/// Packs bytes as a zlib stream.
pub fn zlib(d: &[u8]) -> Vec<u8> {
    const NONE: u32 = u32::MAX;
    let mut w = Bits { out: vec![0x78, 0x9c], ..Default::default() };
    let mut head = vec![NONE; 1 << 15];
    let mut prev = vec![NONE; 1 << 15];
    let mut syms: Vec<(u16, u16)> = Vec::with_capacity(1 << 15);
    let hash = |i: usize| ((d[i] as u32 | (d[i + 1] as u32) << 8 | (d[i + 2] as u32) << 16).wrapping_mul(0x9e37_79b1) >> 17) as usize;
    let mut i = 0;
    while i < d.len() {
        let room = (d.len() - i).min(258);
        let (mut best, mut at) = (2, 0);
        if room > 2 {
            let mut c = head[hash(i)];
            for _ in 0..24 {
                if c == NONE || i - c as usize >= 32768 {
                    break;
                }
                let j = c as usize;
                if best >= room || d[j + best] == d[i + best] {
                    let n = d[j..j + room].iter().zip(&d[i..i + room]).take_while(|(a, b)| a == b).count();
                    if n > best {
                        (best, at) = (n, i - j);
                        if n == room || n > 100 {
                            break;
                        }
                    }
                }
                c = prev[j & 32767];
            }
        }
        let n = if at > 0 { best } else { 1 };
        syms.push(if at > 0 { (n as u16, at as u16) } else { (d[i] as u16, 0) });
        // Long runs would only find themselves.
        for k in (i..i + n).take(40) {
            if k + 2 < d.len() {
                (prev[k & 32767], head[hash(k)]) = (head[hash(k)], k as u32);
            }
        }
        i += n;
        if syms.len() == 1 << 15 && i < d.len() {
            block(&mut w, &syms, false);
            syms.clear();
        }
    }
    block(&mut w, &syms, true);
    if w.n > 0 {
        w.put(0, 8 - w.n);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for part in d.chunks(5552) {
        part.iter().for_each(|v| (a, b) = (a + *v as u32, b + a + *v as u32));
        (a, b) = (a % 65521, b % 65521);
    }
    w.out.extend((b << 16 | a).to_be_bytes());
    w.out
}

/// Rows of a picture, each as its difference from its neighbours if that is smaller.
fn rows(d: &[u8], width: usize, step: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() + d.len() / width.max(1));
    let none = vec![0u8; width];
    let mut tries: [Vec<u8>; 3] = Default::default();
    for (y, row) in d.chunks_exact(width).enumerate() {
        let up = if y > 0 { &d[(y - 1) * width..y * width] } else { &none[..] };
        if y > 0 && row == up {
            out.push(2);
            out.extend(&none);
            continue;
        }
        for (k, t) in tries.iter_mut().enumerate() {
            t.clear();
            t.extend((0..width).map(|i| {
                let (a, b, c) = (if i >= step { row[i - step] } else { 0 }, up[i], if i >= step { up[i - step] } else { 0 });
                row[i].wrapping_sub(match k {
                    0 => a,
                    1 => b,
                    _ => {
                        let p = a as i32 + b as i32 - c as i32;
                        let (x, y, z) = ((p - a as i32).abs(), (p - b as i32).abs(), (p - c as i32).abs());
                        if x <= y && x <= z { a } else if y <= z { b } else { c }
                    }
                })
            }));
        }
        let size = |t: &[u8]| t.iter().map(|v| (*v as i8).unsigned_abs() as u32).sum::<u32>();
        let k = (0..3).min_by_key(|&k| size(&tries[k])).unwrap();
        if size(row) <= size(&tries[k]) {
            out.push(0);
            out.extend(row);
        } else {
            out.push([1, 2, 4][k]);
            out.extend(&tries[k]);
        }
    }
    out
}

// ───────────────────────── the file ─────────────────────────

#[derive(Default)]
struct Font {
    /// The character, how wide it is, and the object with its outline.
    glyphs: Vec<(char, f32, usize)>,
}

/// A file in the making, with the page that is being drawn.
#[derive(Default)]
pub struct Pdf {
    /// Object `i + 1` of the file.
    objs: Vec<Vec<u8>>,
    pages: Vec<usize>,
    fonts: Vec<Font>,
    /// The font that still has room for characters of a face.
    open: HashMap<FaceId, usize>,
    known: HashMap<(FaceId, char), (usize, u8)>,
    /// Pictures of the page as they came, with the object that has them.
    shared: HashMap<usize, (Arc<Img>, usize)>,
    /// Transparency and ways to mix.
    states: Vec<(u8, &'static str)>,
    /// Pictures, by the number of their object.
    images: Vec<usize>,
    // The page.
    size: (f32, f32),
    out: String,
    clip: Option<[i32; 4]>,
    fill: Option<(Color, &'static str)>,
    links: Vec<(Rect, String)>,
}

const CATALOG: usize = 1;
const PAGES: usize = 2;
const INFO: usize = 3;
const RESOURCES: usize = 4;

/// A number as short as it gets.
struct N(f32);
impl std::fmt::Display for N {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let v = (self.0 as f64 * 100.0).round() / 100.0;
        if v.is_finite() { write!(f, "{}", if v == 0.0 { 0.0 } else { v }) } else { f.write_str("0") }
    }
}

fn text(s: &str) -> String {
    let mut o = String::from("<FEFF");
    s.encode_utf16().for_each(|u| _ = write!(o, "{u:04X}"));
    o + ">"
}

pub type Round<'a> = Option<(&'a Rect, &'a [f32; 4])>;

impl Pdf {
    pub fn new() -> Pdf {
        Pdf { objs: vec![vec![]; RESOURCES], ..Default::default() }
    }
    fn add(&mut self, o: Vec<u8>) -> usize {
        self.objs.push(o);
        self.objs.len()
    }
    fn stream(&mut self, dict: &str, d: &[u8]) -> usize {
        let d = zlib(d);
        let mut o = format!("<<{dict}/Filter/FlateDecode/Length {}>>stream\n", d.len()).into_bytes();
        o.extend(d);
        o.extend(b"\nendstream");
        self.add(o)
    }

    /// Begins a page of this size, in dots.
    pub fn begin(&mut self, w: f32, h: f32) {
        (self.size, self.clip, self.fill) = ((w, h), None, None);
        self.out.clear();
    }
    pub fn size(&self) -> (f32, f32) {
        self.size
    }
    /// Ends the page. `dots` for each inch.
    pub fn end(&mut self, dots: f32) {
        self.unclip();
        let k = 72.0 / dots;
        let (w, h) = (self.size.0 * k, self.size.1 * k);
        let body = format!("{k:.6} 0 0 {:.6} 0 {} cm\n{}", -k, N(h), std::mem::take(&mut self.out));
        let body = self.stream("", body.as_bytes());
        let mut links = String::new();
        for (r, to) in std::mem::take(&mut self.links) {
            let to: String = to.bytes().map(|c| if c.is_ascii_graphic() && !matches!(c, b'(' | b')' | b'\\') { (c as char).to_string() } else { format!("%{c:02X}") }).collect();
            let _ = write!(links, "<</Type/Annot/Subtype/Link/Border[0 0 0]/Rect[{} {} {} {}]/A<</S/URI/URI({to})>>>>", N(r.x * k), N(h - (r.y + r.height) * k), N((r.x + r.width) * k), N(h - r.y * k));
        }
        let links = if links.is_empty() { links } else { format!("/Annots[{links}]") };
        let page = self.add(format!("<</Type/Page/Parent {PAGES} 0 R/MediaBox[0 0 {} {}]/Resources {RESOURCES} 0 R/Contents {body} 0 R{links}>>", N(w), N(h)).into_bytes());
        self.pages.push(page);
    }

    fn unclip(&mut self) {
        if self.clip.take().is_some() {
            self.out.push_str("Q\n");
            self.fill = None;
        }
    }
    /// Cuts off what is drawn next, unless `r` lies inside of `c` anyway. False if nothing is left.
    fn within(&mut self, c: [i32; 4], r: &Rect) -> bool {
        let c = [c[0].max(0), c[1].max(0), c[2].min(self.size.0.ceil() as i32), c[3].min(self.size.1.ceil() as i32)];
        let (x1, y1) = (r.x + r.width, r.y + r.height);
        if c[2] <= c[0] || c[3] <= c[1] || r.x >= c[2] as f32 || r.y >= c[3] as f32 || x1 <= c[0] as f32 || y1 <= c[1] as f32 {
            return false;
        }
        if self.clip == Some(c) {
            return true;
        }
        self.unclip();
        if r.x < c[0] as f32 || r.y < c[1] as f32 || x1 > c[2] as f32 || y1 > c[3] as f32 {
            self.clip = Some(c);
            let _ = write!(self.out, "q {} {} {} {} re W n\n", c[0], c[1], c[2] - c[0], c[3] - c[1]);
            self.fill = None;
        }
        true
    }
    fn state(&mut self, a: u8, mix: &'static str) {
        let i = self.states.iter().position(|s| *s == (a, mix)).unwrap_or_else(|| {
            self.states.push((a, mix));
            self.states.len() - 1
        });
        let _ = write!(self.out, "/G{i} gs\n");
    }
    fn color(&mut self, c: Color, mix: &'static str) {
        let old = self.fill.replace((c, mix));
        if old.map_or((255, "Normal"), |o| (o.0.a, o.1)) != (c.a, mix) {
            self.state(c.a, mix);
        }
        if old.is_none_or(|o| (o.0.r, o.0.g, o.0.b) != (c.r, c.g, c.b)) {
            let v = |v: u8| (v as f32 / 255.0 * 1000.0).round() / 1000.0;
            let _ = if c.r == c.g && c.g == c.b { write!(self.out, "{} g\n", v(c.r)) } else { write!(self.out, "{} {} {} rg\n", v(c.r), v(c.g), v(c.b)) };
        }
    }

    fn outline(&mut self, r: &Rect, rad: &[f32; 4]) {
        let half = (r.width.min(r.height) * 0.5).max(0.0);
        let rad = rad.map(|v| v.clamp(0.0, half));
        let path = if rad == [0.0; 4] { None } else { crate::paint::round_rect_path(r.x, r.y, r.width, r.height, rad) };
        match path {
            Some(p) => self.path(&p),
            None => drop(write!(self.out, "{} {} {} {} re\n", N(r.x), N(r.y), N(r.width), N(r.height))),
        }
    }
    fn path(&mut self, p: &tiny_skia::Path) {
        let o = &mut self.out;
        let mut at = tiny_skia::Point::zero();
        for s in p.segments() {
            let _ = match s {
                PathSegment::MoveTo(a) => { at = a; write!(o, "{} {} m\n", N(a.x), N(a.y)) }
                PathSegment::LineTo(a) => { at = a; write!(o, "{} {} l\n", N(a.x), N(a.y)) }
                PathSegment::QuadTo(c, b) => {
                    let mid = |p: f32, c: f32| p + (c - p) * 2.0 / 3.0;
                    let (x, y) = ((mid(at.x, c.x), mid(at.y, c.y)), (mid(b.x, c.x), mid(b.y, c.y)));
                    at = b;
                    write!(o, "{} {} {} {} {} {} c\n", N(x.0), N(x.1), N(y.0), N(y.1), N(b.x), N(b.y))
                }
                PathSegment::CubicTo(a, b, c) => { at = c; write!(o, "{} {} {} {} {} {} c\n", N(a.x), N(a.y), N(b.x), N(b.y), N(c.x), N(c.y)) }
                PathSegment::Close => o.write_str("h\n"),
            };
        }
    }

    pub fn rect(&mut self, r: &Rect, rad: &[f32; 4], clip: [i32; 4], c: Color) {
        if c.a > 0 && r.width > 0.0 && r.height > 0.0 && self.within(clip, r) {
            self.color(c, "Normal");
            self.outline(r, rad);
            self.out.push_str("f\n");
        }
    }
    /// What lies between two rectangles.
    pub fn ring(&mut self, r: &Rect, rad: &[f32; 4], inner: &Rect, irad: &[f32; 4], clip: [i32; 4], c: Color) {
        if c.a > 0 && self.within(clip, r) {
            self.color(c, "Normal");
            self.outline(r, rad);
            if inner.width > 0.0 && inner.height > 0.0 {
                self.outline(inner, irad);
            }
            self.out.push_str("f*\n");
        }
    }
    pub fn polygon(&mut self, at: &[(f32, f32)], clip: [i32; 4], c: Color) {
        let (x, y) = at.iter().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
        let (x1, y1) = at.iter().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
        if c.a > 0 && self.within(clip, &Rect { x, y, width: x1 - x, height: y1 - y }) {
            self.color(c, "Normal");
            for (i, p) in at.iter().enumerate() {
                let _ = write!(self.out, "{} {} {}\n", N(p.0), N(p.1), if i == 0 { "m" } else { "l" });
            }
            self.out.push_str("f\n");
        }
    }
    pub fn line(&mut self, at: &[(f32, f32)], width: f32, clip: [i32; 4], c: Color) {
        let (x, y) = at.iter().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.0 - width), a.1.min(p.1 - width)));
        let (x1, y1) = at.iter().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.0 + width), a.1.max(p.1 + width)));
        if c.a > 0 && self.within(clip, &Rect { x, y, width: x1 - x, height: y1 - y }) {
            let v = |v: u8| N(v as f32 / 255.0);
            let _ = write!(self.out, "q 1 J 1 j {} w {} {} {} RG\n", N(width), v(c.r), v(c.g), v(c.b));
            for (i, p) in at.iter().enumerate() {
                let _ = write!(self.out, "{} {} {}\n", N(p.0), N(p.1), if i == 0 { "m" } else { "l" });
            }
            self.out.push_str("S Q\n");
        }
    }

    fn picture(&mut self, pm: &Pixmap) -> usize {
        let (w, h) = (pm.width() as usize, pm.height() as usize);
        let clear = pm.data().chunks_exact(4).any(|p| p[3] < 255);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for p in pm.data().chunks_exact(4) {
            let a = p[3] as u32;
            match a {
                255 => rgb.extend(&p[..3]),
                0 => rgb.extend([255; 3]),
                _ => rgb.extend(p[..3].iter().map(|v| (*v as u32 * 255 / a).min(255) as u8)),
            }
        }
        let parms = |colors: usize| format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/BitsPerComponent 8/DecodeParms<</Predictor 15/Colors {colors}/Columns {w}>>");
        let mask = clear.then(|| {
            let a: Vec<u8> = pm.data().chunks_exact(4).map(|p| p[3]).collect();
            self.stream(&format!("{}/ColorSpace/DeviceGray", parms(1)), &rows(&a, w, 1))
        });
        let mask = mask.map_or(String::new(), |m| format!("/SMask {m} 0 R"));
        let n = self.stream(&format!("{}/ColorSpace/DeviceRGB/Interpolate true{mask}", parms(3)), &rows(&rgb, w * 3, 3));
        self.images.push(n);
        n
    }

    /// A picture; `m` tells where its pixels go.
    pub fn image(&mut self, pm: &Pixmap, m: Transform, clip: [i32; 4], round: Round, opacity: f32, mix: BlendMode) {
        if pm.data().chunks_exact(4).any(|p| p[3] > 0) {
            self.place(None, pm, m, clip, round, opacity, mix);
        }
    }
    /// A picture that may come again.
    pub fn shared(&mut self, img: &Arc<Img>, r: &Rect, clip: [i32; 4], round: Round) {
        let Some(pm) = &img.pixels else { return };
        let m = Transform::from_row(r.width / pm.width() as f32, 0.0, 0.0, r.height / pm.height() as f32, r.x, r.y);
        self.place(Some(img), pm, m, clip, round, 1.0, BlendMode::SourceOver);
    }
    #[allow(clippy::too_many_arguments)]
    fn place(&mut self, img: Option<&Arc<Img>>, pm: &Pixmap, m: Transform, clip: [i32; 4], round: Round, opacity: f32, mix: BlendMode) {
        let (w, h) = (pm.width() as f32, pm.height() as f32);
        let mut p = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].map(|(x, y)| tiny_skia::Point::from_xy(x, y));
        m.map_points(&mut p);
        let (x0, y0) = p.iter().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.x), a.1.min(p.y)));
        let (x1, y1) = p.iter().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.x), a.1.max(p.y)));
        if !self.within(clip, &Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }) {
            return;
        }
        let key = img.map(|i| Arc::as_ptr(i) as usize);
        let n = match key.and_then(|k| self.shared.get(&k)) {
            Some(s) => s.1,
            None => {
                let n = self.picture(pm);
                if let Some((k, i)) = key.zip(img) {
                    self.shared.insert(k, (i.clone(), n));
                }
                n
            }
        };
        self.out.push_str("q\n");
        if let Some((r, rad)) = round.filter(|r| r.1 != &[0.0; 4] || r.0.x > x0 || r.0.y > y0 || r.0.x + r.0.width < x1 || r.0.y + r.0.height < y1) {
            self.outline(r, rad);
            self.out.push_str("W n\n");
        }
        let mix = match mix {
            BlendMode::Multiply => "Multiply",
            BlendMode::Screen => "Screen",
            BlendMode::Overlay => "Overlay",
            BlendMode::Darken => "Darken",
            BlendMode::Lighten => "Lighten",
            BlendMode::ColorDodge => "ColorDodge",
            BlendMode::ColorBurn => "ColorBurn",
            BlendMode::HardLight => "HardLight",
            BlendMode::SoftLight => "SoftLight",
            BlendMode::Difference => "Difference",
            BlendMode::Exclusion => "Exclusion",
            BlendMode::Hue => "Hue",
            BlendMode::Saturation => "Saturation",
            BlendMode::Color => "Color",
            BlendMode::Luminosity => "Luminosity",
            _ => "Normal",
        };
        let was = self.fill.map_or((255, "Normal"), |f| (f.0.a, f.1));
        let now = ((opacity * 255.0).round() as u8, mix);
        if was != now {
            self.state(now.0, now.1);
        }
        let _ = write!(self.out, "{} {} {} {} {} {} cm /I{n} Do Q\n", N(m.sx * w), N(m.ky * w), N(-m.kx * h), N(-m.sy * h), N(m.tx + m.kx * h), N(m.ty + m.sy * h));
    }

    /// The font and the code that stand for a character. None for one that has colours of its own.
    fn glyph(&mut self, fonts: &FontSet, spec: &Spec, ch: char, width: f32) -> (usize, u8) {
        let face = fonts.which(spec, ch);
        if let Some(g) = self.known.get(&(face, ch)) {
            return *g;
        }
        let f = match self.open.get(&face) {
            Some(f) if self.fonts[*f].glyphs.len() < 255 => *f,
            _ => {
                self.fonts.push(Font::default());
                self.open.insert(face, self.fonts.len() - 1);
                self.fonts.len() - 1
            }
        };
        let mut pb = PathBuilder::new();
        fonts.outline(&Spec { size: 1000.0, ..*spec }, ch, 0.0, 0.0, 0.25, &mut pb);
        let path = pb.finish();
        let b = path.as_ref().map_or((0.0, 0.0, 0.0, 0.0), |p| { let b = p.bounds(); (b.left(), -b.bottom(), b.right(), -b.top()) });
        let mut o = format!("{} 0 {} {} {} {} d1\n", N(width), N(b.0.floor()), N(b.1.floor()), N(b.2.ceil()), N(b.3.ceil()));
        for s in path.iter().flat_map(|p| p.segments()) {
            let _ = match s {
                PathSegment::MoveTo(a) => write!(o, "{} {} m\n", a.x.round(), (-a.y).round() + 0.0),
                PathSegment::LineTo(a) => write!(o, "{} {} l\n", a.x.round(), (-a.y).round() + 0.0),
                _ => o.write_str("h\n"),
            };
        }
        o.push_str("f");
        let n = self.stream("", o.as_bytes());
        self.fonts[f].glyphs.push((ch, width, n));
        let g = (f, self.fonts[f].glyphs.len() as u8);
        self.known.insert((face, ch), g);
        g
    }

    /// Text from `x` on. Returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, fonts: &FontSet, spec: &Spec, s: &str, x: f32, y: f32, spacing: f32, clip: [i32; 4], c: Color) -> f32 {
        let face = fonts.face(spec);
        let mut pen = x;
        let mut run: (Option<usize>, f32, String) = (None, x, String::new());
        let wide: f32 = s.chars().map(|ch| fonts.advance(spec, &face, ch) + spacing).sum();
        let area = Rect { x: x - spec.size * 0.3, y: y - spec.size * 1.2, width: wide + spec.size * 0.6, height: spec.size * 1.7 };
        if c.a == 0 || !self.within(clip, &area) {
            return wide;
        }
        let show = |pdf: &mut Pdf, run: &mut (Option<usize>, f32, String)| {
            if let Some(f) = run.0.take() {
                pdf.color(c, "Normal");
                let _ = write!(pdf.out, "BT /F{f} {} Tf {} Tc 1 0 0 -1 {} {} Tm <{}> Tj ET\n", N(spec.size), N(spacing), N(run.1), N(y), run.2);
                run.2.clear();
            }
        };
        for ch in s.chars() {
            let adv = fonts.advance(spec, &face, ch);
            if adv == 0.0 && crate::fonts::is_zero_width(ch) {
                pen += spacing;
                continue;
            }
            let own = if (ch as u32) < 0x2000 { None } else { fonts.glyph(spec, ch, 0).filter(|g| g.color) };
            if let Some(g) = own {
                show(self, &mut run);
                if let Some(pm) = tiny_skia::IntSize::from_wh(g.w as u32, g.h as u32).and_then(|z| Pixmap::from_vec(g.bitmap.to_vec(), z)) {
                    self.image(&pm, Transform::from_translate((pen + g.x as f32).round(), (y + g.y as f32).round()), clip, None, c.a as f32 / 255.0, BlendMode::SourceOver);
                }
            } else {
                let (f, code) = self.glyph(fonts, spec, if ch.is_whitespace() { ' ' } else { ch }, adv / spec.size * 1000.0);
                if run.0 != Some(f) {
                    show(self, &mut run);
                    (run.0, run.1) = (Some(f), pen);
                }
                let _ = write!(run.2, "{code:02X}");
            }
            pen += adv + spacing;
        }
        show(self, &mut run);
        pen - x
    }
    pub fn link(&mut self, r: Rect, to: String) {
        // The pieces of a line are one place to click.
        if let Some((l, _)) = self.links.last_mut().filter(|l| l.1 == to && (l.0.y - r.y).abs() < 2.0 && r.x >= l.0.x) {
            (l.width, l.height) = ((r.x + r.width - l.x).max(l.width), l.height.max(r.height));
        } else if self.links.len() < 5000 {
            self.links.push((r, to));
        }
    }

    /// The whole file.
    pub fn finish(mut self, title: &str) -> Vec<u8> {
        let mut res = String::from("<</Font<<");
        for (i, f) in std::mem::take(&mut self.fonts).into_iter().enumerate() {
            let mut map = String::from("/CIDInit/ProcSet findresource begin 12 dict begin begincmap/CIDSystemInfo<</Registry(Adobe)/Ordering(UCS)/Supplement 0>>def/CMapName/A def/CMapType 2 def 1 begincodespacerange<00><FF>endcodespacerange\n");
            for (k, part) in f.glyphs.chunks(100).enumerate() {
                let _ = write!(map, "{} beginbfchar\n", part.len());
                for (j, g) in part.iter().enumerate() {
                    let _ = write!(map, "<{:02X}><", k * 100 + j + 1);
                    g.0.encode_utf16(&mut [0; 2]).iter().for_each(|u| _ = write!(map, "{u:04X}"));
                    map.push_str(">\n");
                }
                map.push_str("endbfchar\n");
            }
            map.push_str("endcmap CMapName currentdict/CMap defineresource pop end end");
            let map = self.stream("", map.as_bytes());
            let mut o = format!("<</Type/Font/Subtype/Type3/FontBBox[0 0 0 0]/FontMatrix[.001 0 0 .001 0 0]/Resources<<>>/FirstChar 1/LastChar {}/ToUnicode {map} 0 R/Widths[", f.glyphs.len());
            f.glyphs.iter().for_each(|g| _ = write!(o, "{} ", N(g.1)));
            o.push_str("]/CharProcs<<");
            f.glyphs.iter().enumerate().for_each(|(j, g)| _ = write!(o, "/g{} {} 0 R", j + 1, g.2));
            o.push_str(">>/Encoding<</Type/Encoding/Differences[1");
            (0..f.glyphs.len()).for_each(|j| _ = write!(o, "/g{}", j + 1));
            o.push_str("]>>>>");
            let n = self.add(o.into_bytes());
            let _ = write!(res, "/F{i} {n} 0 R");
        }
        res.push_str(">>/XObject<<");
        self.images.iter().for_each(|n| _ = write!(res, "/I{n} {n} 0 R"));
        res.push_str(">>/ExtGState<<");
        self.states.iter().enumerate().for_each(|(i, s)| _ = write!(res, "/G{i}<</ca {}/BM/{}>>", N(s.0 as f32 / 255.0), s.1));
        res.push_str(">>>>");
        self.objs[RESOURCES - 1] = res.into_bytes();
        self.objs[CATALOG - 1] = format!("<</Type/Catalog/Pages {PAGES} 0 R/ViewerPreferences<</DisplayDocTitle true>>>>").into_bytes();
        let kids: String = self.pages.iter().map(|p| format!("{p} 0 R ")).collect();
        self.objs[PAGES - 1] = format!("<</Type/Pages/Count {}/Kids[{kids}]>>", self.pages.len()).into_bytes();
        self.objs[INFO - 1] = format!("<</Title{}/Producer(Oxide)>>", text(title)).into_bytes();
        let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut at = vec![];
        for (i, o) in self.objs.iter().enumerate() {
            at.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend(o);
            out.extend(b"\nendobj\n");
        }
        let start = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).as_bytes());
        at.iter().for_each(|a| out.extend(format!("{a:010} 00000 n \n").as_bytes()));
        out.extend(format!("trailer\n<</Size {}/Root {CATALOG} 0 R/Info {INFO} 0 R>>\nstartxref\n{start}\n%%EOF\n", at.len() + 1).as_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_packed_comes_back() {
        let back = |d: &[u8]| {
            let z = zlib(d);
            let raw = crate::webfont::inflate(&z[2..z.len() - 4], 1 << 26).expect("a stream");
            assert!(raw == d, "{} bytes", d.len());
            z.len()
        };
        back(b"");
        back(b"a");
        back(b"abcabcabcabcabc");
        assert!(back(&[7; 1 << 20]) < 5000);
        let mut x = 1u32;
        let mut next = || {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (x >> 16) as u8
        };
        let noise: Vec<u8> = (0..200_000).map(|_| next()).collect();
        assert!(back(&noise) < 203_000);
        // Few symbols that occur very differently often need codes that are cut short.
        let steep: Vec<u8> = (0..24u32).flat_map(|i| vec![i as u8; 1 << (i / 2 + i / 5)]).collect();
        back(&steep);
        let words: Vec<u8> = (0..60_000u64).flat_map(|i| format!("{} ", i * i % 977).into_bytes()).collect();
        assert!(back(&words) < words.len() / 2);
    }

    #[test]
    fn pictures_keep_their_rows() {
        let d: Vec<u8> = (0..30 * 40 * 3).map(|i| (i * i / 7 % 251) as u8).collect();
        let r = rows(&d, 90, 3);
        assert_eq!(r.len(), 40 * 91);
        // Undone the way a reader does it.
        let mut out: Vec<u8> = vec![];
        for (y, l) in r.chunks(91).enumerate() {
            for i in 0..90 {
                let (a, b, c) = (if i > 2 { out[y * 90 + i - 3] } else { 0 }, if y > 0 { out[(y - 1) * 90 + i] } else { 0 }, if y > 0 && i > 2 { out[(y - 1) * 90 + i - 3] } else { 0 });
                let p = a as i32 + b as i32 - c as i32;
                let near = [a, b, c].into_iter().min_by_key(|v| (p - *v as i32).abs()).unwrap();
                out.push(l[i + 1].wrapping_add([0, a, b, 0, near][l[0] as usize]));
            }
        }
        assert!(out == d);
    }
}
