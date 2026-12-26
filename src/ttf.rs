//! TrueType fonts: tables are read in place, outlines only when a glyph is drawn.

use std::collections::HashMap;
use std::sync::Arc;

use crate::cff::Cff;

/// Ligatures by first glyph: the glyphs that follow and what all become.
type Ligatures = HashMap<u16, Vec<(Vec<u16>, u16)>>;

/// Characters from here on stand for glyphs of icon fonts, by number.
pub const ICONS: u32 = 0xf0000;

/// An open font file (the first face of a collection), possibly at a point of its variation axes.
#[derive(Clone)]
pub struct Font {
    data: Arc<Vec<u8>>,
    glyf: usize,
    loca: usize,
    hmtx: usize,
    /// Glyphs with an advance of their own; the rest share the last one.
    advances: usize,
    long_loca: bool,
    cmap: usize,
    symbol: bool,
    count: usize,
    colr: Option<usize>,
    cpal: Option<usize>,
    cff: Option<Arc<Cff>>,
    fvar: Option<usize>,
    avar: Option<usize>,
    gvar: Option<usize>,
    hvar: Option<usize>,
    /// Position on each axis, -1 to 1; empty for the default instance.
    coords: Vec<f32>,
    /// Drawn heavier or leaning because the family lacks such a face.
    pub bold: bool,
    pub slant: bool,
    pub icons: Option<Arc<Ligatures>>,
    pub upem: f32,
    /// Font units: ascent, descent (positive), line gap.
    pub line: (f32, f32, f32),
    /// Font units: the width of a box that holds every glyph.
    pub widest: f32,
}

/// Coverage of a glyph: position of the bitmap from the pen, size, 8-bit values.
pub struct Raster {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    pub cover: Vec<u8>,
}

pub type Point = (f32, f32);
pub type Line = (Point, Point);

impl Font {
    /// Bytes of the file.
    pub fn size(&self) -> usize {
        self.data.len()
    }
    pub fn open(data: Vec<u8>) -> Option<Font> {
        let mut f = Font {
            data: Arc::new(data), glyf: 0, loca: 0, hmtx: 0, advances: 0, long_loca: false, cmap: 0, symbol: false, count: 0, colr: None, cpal: None, cff: None, fvar: None, avar: None, gvar: None, hvar: None,
            coords: vec![], bold: false, slant: false, icons: None, upem: 1000.0, line: (0.0, 0.0, 0.0), widest: 0.0,
        };
        let at = if f.data.starts_with(b"ttcf") { f.u32(12) } else { 0 };
        let table = |tag: &[u8]| (0..f.u16(at + 4)).map(|i| at + 12 + i * 16).find(|&r| f.data.get(r..r + 4) == Some(tag)).map(|r| f.u32(r + 8));
        let (head, hhea, maxp, cmap) = (table(b"head")?, table(b"hhea")?, table(b"maxp")?, table(b"cmap")?);
        let hmtx = table(b"hmtx")?;
        let cff = table(b"CFF ").and_then(|t| Cff::open(&f.data, t)).map(Arc::new);
        let (glyf, loca) = if cff.is_some() { (0, 0) } else { (table(b"glyf")?, table(b"loca")?) };
        let (fvar, avar, gvar, hvar, gsub) = (table(b"fvar"), table(b"avar"), table(b"gvar"), table(b"HVAR"), table(b"GSUB"));
        let (colr, cpal, os2) = (table(b"COLR"), table(b"CPAL"), table(b"OS/2"));
        // Unicode subtables; format 12 covers more than format 4.
        let best = (0..f.u16(cmap + 2)).map(|i| cmap + 4 + i * 8).filter_map(|r| {
            let sub = cmap + f.u32(r + 4);
            match (f.u16(r), f.u16(sub)) {
                (0 | 3, 12) => Some((2, sub, false)),
                (0 | 3, 4) => Some((1, sub, f.u16(r) == 3 && f.u16(r + 2) == 0)),
                _ => None,
            }
        });
        let (_, cmap, symbol) = best.max()?;
        (f.glyf, f.loca, f.hmtx, f.cmap, f.colr, f.cpal) = (glyf, loca, hmtx, cmap, colr, cpal);
        (f.cff, f.fvar, f.avar, f.gvar, f.hvar, f.symbol) = (cff, fvar, avar, gvar, hvar, symbol);
        f.advances = f.u16(hhea + 34).max(1);
        f.long_loca = f.u16(head + 50) != 0;
        f.count = f.u16(maxp + 4);
        f.upem = (f.u16(head + 18) as f32).max(1.0);
        f.widest = f.i16(head + 40) - f.i16(head + 36);
        // `USE_TYPO_METRICS` prefers the OS/2 values.
        let v = os2.filter(|&o| f.u16(o + 62) & 0x80 != 0).map_or(hhea + 4, |o| o + 68);
        f.line = (f.i16(v), -f.i16(v + 2), f.i16(v + 4));
        f.icons = gsub.and_then(|t| f.ligatures(t)).map(Arc::new);
        Some(f)
    }

    fn u16(&self, i: usize) -> usize {
        self.data.get(i..i + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
    }
    fn i16(&self, i: usize) -> f32 {
        self.u16(i) as u16 as i16 as f32
    }
    fn u32(&self, i: usize) -> usize {
        self.u16(i) << 16 | self.u16(i + 2)
    }

    /// Glyph for a character, 0 when the font has none.
    pub fn glyph(&self, ch: char) -> usize {
        let (mut c, t) = (ch as usize, self.cmap);
        if self.icons.is_some() && (ICONS as usize..ICONS as usize + 0xfffe).contains(&c) {
            return c - ICONS as usize;
        }
        // Symbol fonts keep their characters in the private use area.
        if self.symbol && c < 0x100 {
            c += 0xf000;
        }
        if self.u16(t) == 12 {
            let (mut lo, mut hi) = (0, self.u32(t + 12));
            while lo < hi {
                let m = (lo + hi) / 2;
                let g = t + 16 + m * 12;
                if c < self.u32(g) {
                    hi = m;
                } else if c > self.u32(g + 4) {
                    lo = m + 1;
                } else {
                    return self.u32(g + 8) + c - self.u32(g);
                }
            }
            return 0;
        }
        if c > 0xffff {
            return 0;
        }
        let n = self.u16(t + 6) / 2;
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let m = (lo + hi) / 2;
            if self.u16(t + 14 + m * 2) < c { lo = m + 1 } else { hi = m }
        }
        let (start, delta, range) = (t + 16 + (n + lo) * 2, t + 16 + (2 * n + lo) * 2, t + 16 + (3 * n + lo) * 2);
        if lo == n || self.u16(start) > c {
            return 0;
        }
        match self.u16(range) {
            0 => (c + self.u16(delta)) & 0xffff,
            r => match self.u16(range + r + (c - self.u16(start)) * 2) {
                0 => 0,
                g => (g + self.u16(delta)) & 0xffff,
            },
        }
    }

    /// Advance width in ems.
    pub fn advance(&self, g: usize) -> f32 {
        let own = self.u16(self.hmtx + g.min(self.advances - 1) * 4) as f32;
        let more = match (self.coords.is_empty(), self.hvar) {
            (true, _) => 0.0,
            (_, Some(t)) => self.advance_delta(t, g),
            _ => self.points(g, &mut |_| ()).1,
        };
        (own + more) / self.upem
    }

    /// Colored layers of an emoji, bottom first: glyph and color (none = text color).
    pub fn layers(&self, g: usize) -> Vec<(usize, Option<[u8; 4]>)> {
        let (Some(t), Some(p)) = (self.colr, self.cpal) else { return vec![] };
        let base = t + self.u32(t + 4);
        let (mut lo, mut hi) = (0, self.u16(t + 2));
        while lo < hi {
            let m = (lo + hi) / 2;
            if self.u16(base + m * 6) < g { lo = m + 1 } else { hi = m }
        }
        let r = base + lo * 6;
        if lo == self.u16(t + 2) || self.u16(r) != g {
            return vec![];
        }
        let colors = p + self.u32(p + 8);
        (0..self.u16(r + 4))
            .map(|i| {
                let l = t + self.u32(t + 8) + (self.u16(r + 2) + i) * 4;
                let c = self.u16(l + 2);
                let bgra = self.data.get(colors + c * 4..colors + c * 4 + 4).filter(|_| c != 0xffff);
                (self.u16(l), bgra.map(|b| [b[2], b[1], b[0], b[3]]))
            })
            .collect()
    }

    /// Bytes of a glyph in the file.
    fn glyph_at(&self, g: usize) -> Option<usize> {
        let at = |i: usize| if self.long_loca { self.u32(self.loca + i * 4) } else { self.u16(self.loca + i * 2) * 2 };
        (g < self.count && self.cff.is_none() && at(g + 1) > at(g)).then(|| self.glyf + at(g))
    }

    /// Points of a simple glyph (flags, x, y, ends of the contours) with variations
    /// applied; also returns how much the variations widen the glyph.
    fn points(&self, g: usize, take: &mut dyn FnMut((&[u8], &[f32], &[f32], &[usize]))) -> (bool, f32) {
        let Some(p) = self.glyph_at(g) else { return (false, self.deltas(g, &mut vec![0.0; 4], &mut vec![0.0; 4], &[])) };
        let n = self.i16(p);
        if n < 0.0 {
            let k = self.components(p + 10).len() + 4;
            return (false, self.deltas(g, &mut vec![0.0; k], &mut vec![0.0; k], &[]));
        }
        let n = n as usize;
        let ends: Vec<usize> = (0..n).map(|c| self.u16(p + 10 + c * 2) + 1).collect();
        let total = ends.last().copied().unwrap_or(0);
        let mut i = p + 10 + n * 2;
        i += 2 + self.u16(i);
        let byte = |i: usize| self.data.get(i).copied().unwrap_or(0);
        let mut flags = Vec::with_capacity(total);
        while flags.len() < total {
            let f = byte(i);
            i += 1;
            let mut k = 1;
            if f & 8 != 0 {
                k += byte(i) as usize;
                i += 1;
            }
            flags.extend(std::iter::repeat_n(f, k.min(total - flags.len())));
        }
        let mut axis = |short: u8, same: u8| -> Vec<f32> {
            let mut v = 0.0;
            flags
                .iter()
                .map(|f| {
                    if f & short != 0 {
                        let d = byte(i) as f32;
                        v += if f & same != 0 { d } else { -d };
                        i += 1;
                    } else if f & same == 0 {
                        v += self.i16(i);
                        i += 2;
                    }
                    v
                })
                .collect()
        };
        let (mut xs, mut ys) = (axis(2, 16), axis(4, 32));
        let mut more = 0.0;
        if !self.coords.is_empty() {
            // Four further points hold the metrics.
            xs.resize(total + 4, 0.0);
            ys.resize(total + 4, 0.0);
            more = self.deltas(g, &mut xs, &mut ys, &ends);
        }
        take((&flags, &xs, &ys, &ends));
        (true, more)
    }

    /// Straight segments of the outline in font units.
    fn outline(&self, g: usize, m: [f32; 6], depth: u8, out: &mut Vec<Line>) {
        if let Some(c) = &self.cff {
            return c.outline(&self.data, g, m, out);
        }
        if depth > 6 {
            return;
        }
        if !self.points(g, &mut |p| contours(p, &m, out)).0 {
            let Some(p) = self.glyph_at(g) else { return };
            let parts = self.components(p + 10);
            let (mut xs, mut ys): (Vec<f32>, Vec<f32>) = parts.iter().map(|c| (c.1[4], c.1[5])).chain([(0.0, 0.0); 4]).unzip();
            self.deltas(g, &mut xs, &mut ys, &[]);
            for (i, (g, t)) in parts.iter().enumerate() {
                let k = [
                    m[0] * t[0] + m[2] * t[1],
                    m[1] * t[0] + m[3] * t[1],
                    m[0] * t[2] + m[2] * t[3],
                    m[1] * t[2] + m[3] * t[3],
                    m[0] * xs[i] + m[2] * ys[i] + m[4],
                    m[1] * xs[i] + m[3] * ys[i] + m[5],
                ];
                self.outline(*g, k, depth + 1, out);
            }
        }
    }

    /// Outline at `px` pixels per em with the pen at the origin, y down.
    pub fn lines(&self, g: usize, px: f32) -> Vec<Line> {
        let k = px / self.upem;
        let mut out = vec![];
        self.outline(g, [k, 0.0, if self.slant { 0.2 * k } else { 0.0 }, -k, 0.0, 0.0], 0, &mut out);
        out
    }

    /// Parts of a composite glyph with their placement.
    fn components(&self, mut p: usize) -> Vec<(usize, [f32; 6])> {
        let mut v = vec![];
        loop {
            let (flags, g) = (self.u16(p), self.u16(p + 2));
            p += 4;
            let (x, y);
            if flags & 1 != 0 {
                (x, y) = (self.i16(p), self.i16(p + 2));
                p += 4;
            } else {
                let b = self.u16(p);
                (x, y) = ((b >> 8) as u8 as i8 as f32, b as u8 as i8 as f32);
                p += 2;
            }
            let (x, y) = if flags & 2 != 0 { (x, y) } else { (0.0, 0.0) };
            let f = |i: usize| self.i16(i) / 16384.0;
            let mut t = [1.0, 0.0, 0.0, 1.0];
            if flags & 8 != 0 {
                (t[0], t[3]) = (f(p), f(p));
                p += 2;
            } else if flags & 0x40 != 0 {
                (t[0], t[3]) = (f(p), f(p + 2));
                p += 4;
            } else if flags & 0x80 != 0 {
                t = [f(p), f(p + 2), f(p + 4), f(p + 6)];
                p += 8;
            }
            v.push((g, [t[0], t[1], t[2], t[3], x, y]));
            if flags & 0x20 == 0 || v.len() > 64 {
                return v;
            }
        }
    }

    // ── variations ──

    /// Whether the font has a weight axis.
    pub fn varies(&self) -> bool {
        self.axes().any(|a| a.0 == *b"wght")
    }

    /// Tag, lowest, default and highest value of each axis.
    fn axes(&self) -> impl Iterator<Item = ([u8; 4], f32, f32, f32)> + '_ {
        let t = self.fvar.filter(|_| self.gvar.is_some()).unwrap_or(0);
        let (from, n, size) = (t + self.u16(t + 4), if t > 0 { self.u16(t + 8) } else { 0 }, self.u16(t + 10));
        (0..n).map(move |i| {
            let a = from + i * size;
            let v = |k: usize| self.u32(a + k) as u32 as i32 as f32 / 65536.0;
            (self.data.get(a..a + 4).map_or([0; 4], |t| t.try_into().unwrap()), v(4), v(8), v(12))
        })
    }

    /// Whether there is anything to set apart from the weight.
    pub fn flexible(&self) -> bool {
        self.axes().any(|a| a.0 != *b"wght")
    }

    /// The instance of a given weight, width and other settings, leaning when asked for
    /// and possible.
    pub fn instance(&self, weight: f32, italic: bool, width: f32, set: &[([u8; 4], f32)]) -> Font {
        let mut f = self.clone();
        f.coords = self
            .axes()
            .map(|(tag, lo, def, hi)| {
                let want = match &tag {
                    t if set.iter().any(|s| s.0 == *t) => set.iter().rfind(|s| s.0 == *t).unwrap().1,
                    b"wght" => weight,
                    b"wdth" => width,
                    b"ital" if italic => 1.0,
                    b"slnt" if italic => lo,
                    _ => def,
                };
                let v = want.clamp(lo, hi);
                if v < def { (v - def) / (def - lo) } else if v > def { (v - def) / (hi - def) } else { 0.0 }
            })
            .collect();
        // `avar` bends the axes.
        if let Some(t) = self.avar {
            let mut p = t + 8;
            for c in &mut f.coords {
                let n = self.u16(p);
                let at = |i: usize| (self.i16(p + 2 + i * 4) / 16384.0, self.i16(p + 4 + i * 4) / 16384.0);
                if let Some(i) = (1..n).find(|i| at(*i).0 >= *c) {
                    let (a, b) = (at(i - 1), at(i));
                    *c = if b.0 > a.0 { a.1 + (b.1 - a.1) * (*c - a.0) / (b.0 - a.0) } else { b.1 };
                }
                p += 2 + n * 4;
            }
        }
        if f.coords.iter().all(|c| *c == 0.0) {
            f.coords.clear();
        }
        f
    }

    /// How far a region of the design space applies: start, peak and end on each axis.
    fn weight_of(&self, region: impl Fn(usize) -> (f32, f32, f32)) -> f32 {
        let mut k = 1.0;
        for (i, &c) in self.coords.iter().enumerate() {
            let (lo, peak, hi) = region(i);
            if peak == 0.0 || c == peak {
                continue;
            }
            if c <= lo || c >= hi {
                return 0.0;
            }
            k *= if c < peak { (c - lo) / (peak - lo) } else { (hi - c) / (hi - peak) };
        }
        k
    }

    fn advance_delta(&self, t: usize, g: usize) -> f32 {
        let (store, map) = (t + self.u32(t + 4), self.u32(t + 8));
        let (mut outer, mut inner) = (0, g);
        if map > 0 {
            let m = t + map;
            let byte = |i: usize| self.data.get(i).copied().unwrap_or(0) as usize;
            let (n, from) = if byte(m) == 0 { (self.u16(m + 2), m + 4) } else { (self.u32(m + 2), m + 6) };
            let (size, bits) = ((byte(m + 1) >> 4 & 3) + 1, (byte(m + 1) & 15) + 1);
            let at = from + g.min(n.max(1) - 1) * size;
            let v = (at..at + size).fold(0, |v, i| v << 8 | byte(i));
            (outer, inner) = (v >> bits, v & ((1 << bits) - 1));
        }
        let regions = store + self.u32(store + 2);
        let axes = self.u16(regions);
        let d = store + self.u32(store + 8 + outer * 4);
        let (n, words, used) = (self.u16(d), self.u16(d + 2) & 0x7fff, self.u16(d + 4));
        if inner >= n || outer >= self.u16(store + 6) {
            return 0.0;
        }
        let row = d + 6 + used * 2 + inner * (used + words);
        (0..used)
            .map(|i| {
                let v = if i < words { self.i16(row + i * 2) } else { self.data.get(row + words + i).map_or(0.0, |b| *b as i8 as f32) };
                let r = regions + 4 + self.u16(d + 6 + i * 2) * axes * 6;
                let f = |k: usize| self.i16(r + k) / 16384.0;
                if v == 0.0 { 0.0 } else { v * self.weight_of(|a| (f(a * 6), f(a * 6 + 2), f(a * 6 + 4))) }
            })
            .sum()
    }

    /// Moves points by the glyph's variations; returns the change of the advance.
    fn deltas(&self, g: usize, xs: &mut [f32], ys: &mut [f32], ends: &[usize]) -> f32 {
        let Some(t) = self.gvar.filter(|_| !self.coords.is_empty()) else { return 0.0 };
        let axes = self.u16(t + 4);
        let from = |i: usize| t + self.u32(t + 16) + if self.u16(t + 14) & 1 != 0 { self.u32(t + 20 + i * 4) } else { self.u16(t + 20 + i * 2) * 2 };
        if g >= self.u16(t + 12) || from(g + 1) <= from(g) || axes != self.coords.len() {
            return 0.0;
        }
        let d = from(g);
        let byte = |i: usize| self.data.get(i).copied().unwrap_or(0) as usize;
        let f = |i: usize| self.i16(i) / 16384.0;
        let n = xs.len();
        // Point numbers; none stands for all of them.
        let numbers = |p: &mut usize| -> Option<Vec<usize>> {
            let mut c = byte(*p);
            *p += 1;
            if c & 0x80 != 0 {
                c = (c & 0x7f) << 8 | byte(*p);
                *p += 1;
            }
            if c == 0 {
                return None;
            }
            let (mut v, mut last) = (Vec::with_capacity(c), 0);
            while v.len() < c && *p < self.data.len() {
                let h = byte(*p);
                *p += 1;
                for _ in 0..(h & 0x7f) + 1 {
                    let wide = h & 0x80 != 0;
                    last += if wide { self.u16(*p) } else { byte(*p) };
                    *p += 1 + wide as usize;
                    v.push(last);
                }
            }
            v.truncate(c);
            Some(v)
        };
        let values = |p: &mut usize, count: usize| -> Vec<f32> {
            let mut v = Vec::with_capacity(count);
            while v.len() < count && *p < self.data.len() {
                let h = byte(*p);
                *p += 1;
                for _ in 0..(h & 0x3f) + 1 {
                    v.push(match h >> 6 {
                        2 | 3 => 0.0,
                        1 => { *p += 2; self.i16(*p - 2) }
                        _ => { *p += 1; byte(*p - 1) as u8 as i8 as f32 }
                    });
                }
            }
            v.resize(count, 0.0);
            v
        };
        let mut data = d + self.u16(d + 2);
        let shared = if self.u16(d) & 0x8000 != 0 { numbers(&mut data) } else { None };
        let (ox, oy) = (xs.to_vec(), ys.to_vec());
        let mut head = d + 4;
        for _ in 0..self.u16(d) & 0xfff {
            let (size, index) = (self.u16(head), self.u16(head + 2));
            head += 4;
            let mut peak = t + self.u32(t + 8) + (index & 0xfff) * axes * 2;
            if index & 0x8000 != 0 {
                peak = head;
                head += axes * 2;
            }
            let range = (index & 0x4000 != 0).then_some(head);
            if range.is_some() {
                head += axes * 4;
            }
            let k = self.weight_of(|a| {
                let p = f(peak + a * 2);
                match range {
                    Some(r) => (f(r + a * 2), p, f(r + (axes + a) * 2)),
                    None => (p.min(0.0), p, p.max(0.0)),
                }
            });
            let mut p = data;
            data += size;
            if k == 0.0 {
                continue;
            }
            let own = if index & 0x2000 != 0 { numbers(&mut p) } else { shared.clone() };
            let count = own.as_ref().map_or(n, Vec::len);
            let (dx, dy) = (values(&mut p, count), values(&mut p, count));
            let Some(own) = own else {
                (0..n).for_each(|i| { xs[i] += dx[i] * k; ys[i] += dy[i] * k });
                continue;
            };
            let mut set = vec![None; n];
            own.iter().zip(dx.iter().zip(&dy)).filter(|p| *p.0 < n).for_each(|(i, d)| set[*i] = Some((*d.0, *d.1)));
            fill_in(&mut set, &ox, &oy, ends);
            set.iter().enumerate().for_each(|(i, d)| if let Some(d) = d { xs[i] += d.0 * k; ys[i] += d.1 * k });
        }
        xs[n - 3] - ox[n - 3] - (xs[n - 4] - ox[n - 4])
    }

    // ── ligatures ──

    /// Ligatures of a font that spells its icons as words; `None` for text fonts.
    fn ligatures(&self, t: usize) -> Option<Ligatures> {
        let (features, lookups) = (t + self.u16(t + 6), t + self.u16(t + 8));
        let mut used: Vec<usize> = vec![];
        for i in 0..self.u16(features) {
            let r = features + 2 + i * 6;
            if matches!(self.data.get(r..r + 4), Some(b"liga" | b"rlig" | b"clig" | b"calt" | b"ccmp" | b"dlig")) {
                let f = features + self.u16(r + 4);
                used.extend((0..self.u16(f + 2)).map(|k| self.u16(f + 4 + k * 2)));
            }
        }
        used.sort();
        used.dedup();
        let mut out = Ligatures::new();
        let mut longest = 0;
        for l in used.into_iter().filter(|l| *l < self.u16(lookups)) {
            let l = lookups + self.u16(lookups + 2 + l * 2);
            for i in 0..self.u16(l + 4) {
                let (mut kind, mut s) = (self.u16(l), l + self.u16(l + 6 + i * 2));
                if kind == 7 {
                    (kind, s) = (self.u16(s + 2), s + self.u32(s + 4));
                }
                if kind != 4 {
                    continue;
                }
                for (k, first) in self.coverage(s + self.u16(s + 2)).into_iter().enumerate().take(self.u16(s + 4)) {
                    let set = s + self.u16(s + 6 + k * 2);
                    for j in 0..self.u16(set) {
                        let r = set + self.u16(set + 2 + j * 2);
                        let rest: Vec<u16> = (1..self.u16(r + 2)).map(|c| self.u16(r + 2 + c * 2) as u16).collect();
                        longest = longest.max(rest.len() + 1);
                        out.entry(first).or_default().push((rest, self.u16(r) as u16));
                    }
                }
            }
        }
        (longest >= 5).then(|| {
            out.values_mut().for_each(|v| v.sort_by_key(|l| std::cmp::Reverse(l.0.len())));
            out
        })
    }

    fn coverage(&self, t: usize) -> Vec<u16> {
        let n = self.u16(t + 2);
        if self.u16(t) == 1 {
            return (0..n).map(|i| self.u16(t + 4 + i * 2) as u16).collect();
        }
        (0..n).map(|i| t + 4 + i * 6).flat_map(|r| self.u16(r) as u16..=self.u16(r + 2) as u16).collect()
    }

    /// Replaces the words an icon font turns into pictures.
    pub fn spell(&self, text: &str) -> Option<String> {
        let map = self.icons.as_ref()?;
        let chars: Vec<char> = text.chars().collect();
        let ids: Vec<u16> = chars.iter().map(|c| self.glyph(*c) as u16).collect();
        let (mut out, mut i) = (String::new(), 0);
        while i < ids.len() {
            match map.get(&ids[i]).and_then(|v| v.iter().find(|l| ids[i + 1..].starts_with(&l.0))) {
                Some((rest, g)) => {
                    out.extend(char::from_u32(ICONS + *g as u32));
                    i += rest.len() + 1;
                }
                None => {
                    out.push(chars[i]);
                    i += 1;
                }
            }
        }
        Some(out)
    }

    /// Rasterizes a glyph at `px` pixels per em with the pen `shift` pixels right of a pixel edge.
    pub fn raster(&self, g: usize, px: f32, shift: f32) -> Raster {
        let k = px / self.upem;
        let mut lines = vec![];
        // Curves are split for the size they are drawn at.
        let lean = if self.slant { 0.2 * k } else { 0.0 };
        self.outline(g, [k, 0.0, lean, -k, shift, 0.0], 0, &mut lines);
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in lines.iter().flat_map(|l| [l.0, l.1]) {
            (x0, x1) = (x0.min(p.0), x1.max(p.0));
            (y0, y1) = (y0.min(p.1), y1.max(p.1));
        }
        if x1 <= x0 || y1 <= y0 || x1 - x0 > 8000.0 || y1 - y0 > 8000.0 {
            return Raster { x: 0, y: 0, w: 0, h: 0, cover: vec![] };
        }
        let (ox, oy) = (x0.floor(), y0.floor());
        let (w, h) = ((x1.ceil() - ox) as usize + 1, (y1.ceil() - oy) as usize);
        let mut area = Area { w, a: vec![0.0; w * h + 2] };
        for (a, b) in lines {
            area.line((a.0 - ox, a.1 - oy), (b.0 - ox, b.1 - oy));
        }
        let mut cover = Vec::with_capacity(w * h);
        for row in area.a[..w * h].chunks_exact(w) {
            let mut acc = 0.0f32;
            cover.extend(row.iter().map(|v| {
                acc += v;
                (acc.abs().min(1.0) * 255.0 + 0.5) as u8
            }));
        }
        if self.bold {
            // Strokes grow to the right by a part of the size.
            let by = (px / 22.0).max(0.6);
            let (n, part) = (by.ceil() as usize, by - by.ceil() + 1.0);
            let wide = w + n;
            let mut out = vec![0u8; wide * h];
            for (row, to) in cover.chunks_exact(w).zip(out.chunks_exact_mut(wide)) {
                for (x, c) in row.iter().enumerate().filter(|c| *c.1 > 0) {
                    (0..n).for_each(|k| to[x + k] = to[x + k].max(*c));
                    to[x + n] = to[x + n].max((*c as f32 * part) as u8);
                }
            }
            return Raster { x: ox as i32, y: oy as i32, w: wide, h, cover: out };
        }
        Raster { x: ox as i32, y: oy as i32, w, h, cover }
    }
}

/// Moves of the points a variation does not mention, from those next to them.
fn fill_in(set: &mut [Option<(f32, f32)>], xs: &[f32], ys: &[f32], ends: &[usize]) {
    let mut first = 0;
    for &end in ends {
        let known: Vec<usize> = (first..end.min(set.len())).filter(|i| set[*i].is_some()).collect();
        for (k, &a) in known.iter().enumerate() {
            let b = known[(k + 1) % known.len()];
            let (da, db) = (set[a].unwrap(), set[b].unwrap());
            let mut i = if a + 1 == end { first } else { a + 1 };
            while i != b && i != a {
                let axis = |v: &[f32], da: f32, db: f32| {
                    let (lo, hi, dl, dh) = if v[a] <= v[b] { (v[a], v[b], da, db) } else { (v[b], v[a], db, da) };
                    if lo == hi { if da == db { da } else { 0.0 } } else if v[i] <= lo { dl } else if v[i] >= hi { dh } else { dl + (dh - dl) * (v[i] - lo) / (hi - lo) }
                };
                set[i] = Some((axis(xs, da.0, db.0), axis(ys, da.1, db.1)));
                i = if i + 1 == end { first } else { i + 1 };
            }
        }
        first = end;
    }
}

/// Segments of a simple glyph.
fn contours((flags, xs, ys, ends): (&[u8], &[f32], &[f32], &[usize]), m: &[f32; 6], out: &mut Vec<Line>) {
    let mut first = 0;
    for &end in ends {
        let end = end.min(flags.len());
        if end < first + 2 {
            first = end.max(first);
            continue;
        }
        let pt = |i: usize| (m[0] * xs[i] + m[2] * ys[i] + m[4], m[1] * xs[i] + m[3] * ys[i] + m[5]);
        let on = |i: usize| flags[i] & 1 != 0;
        let mid = |a: Point, b: Point| ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        // Between two off-curve points lies an implied on-curve one.
        let start = if on(first) { pt(first) } else if on(end - 1) { pt(end - 1) } else { mid(pt(first), pt(end - 1)) };
        let (mut cur, mut ctrl) = (start, None);
        for i in first..end {
            let q = pt(i);
            match (on(i), ctrl) {
                (true, None) => {
                    out.push((cur, q));
                    cur = q;
                }
                (true, Some(c)) => {
                    curve(cur, c, q, out);
                    (cur, ctrl) = (q, None);
                }
                (false, None) => ctrl = Some(q),
                (false, Some(c)) => {
                    let e = mid(c, q);
                    curve(cur, c, e, out);
                    (cur, ctrl) = (e, Some(q));
                }
            }
        }
        match ctrl {
            Some(c) => curve(cur, c, start, out),
            None => out.push((cur, start)),
        }
        first = end;
    }
}

/// Splits a quadratic curve into segments no more than about a tenth of a pixel off.
pub fn curve(a: Point, c: Point, b: Point, out: &mut Vec<Line>) {
    let (dx, dy) = (a.0 - 2.0 * c.0 + b.0, a.1 - 2.0 * c.1 + b.1);
    let n = ((dx * dx + dy * dy).sqrt() * 2.5).sqrt().ceil().clamp(1.0, 24.0) as usize;
    let mut last = a;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let p = (u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0, u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1);
        out.push((last, p));
        last = p;
    }
}

/// Signed-area accumulation: each cell holds the change of coverage at its column.
struct Area {
    w: usize,
    a: Vec<f32>,
}
impl Area {
    fn line(&mut self, p: Point, q: Point) {
        if p.1 == q.1 {
            return;
        }
        let (dir, p, q) = if p.1 < q.1 { (1.0, p, q) } else { (-1.0, q, p) };
        let slope = (q.0 - p.0) / (q.1 - p.1);
        let mut x = p.0;
        let rows = self.a.len() / self.w;
        for y in p.1 as usize..(q.1.ceil() as usize).min(rows) {
            let row = y * self.w;
            let dy = (y as f32 + 1.0).min(q.1) - (y as f32).max(p.1);
            let next = x + slope * dy;
            let d = dy * dir;
            let (l, r) = if x < next { (x, next) } else { (next, x) };
            let (l, r) = (l.max(0.0), r.max(0.0));
            let (first, end) = (l.floor(), r.ceil());
            let i = row + first as usize;
            if end <= first + 1.0 {
                // Within one column.
                let m = 0.5 * (l + r) - first;
                self.a[i] += d * (1.0 - m);
                self.a[i + 1] += d * m;
            } else {
                let s = 1.0 / (r - l);
                let f = 1.0 - (l - first);
                let a0 = 0.5 * s * f * f;
                let last = r - end + 1.0;
                let am = 0.5 * s * last * last;
                let n = (end - first) as usize;
                self.a[i] += d * a0;
                if n == 2 {
                    self.a[i + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - (l - first));
                    self.a[i + 1] += d * (a1 - a0);
                    for k in 2..n - 1 {
                        self.a[i + k] += d * s;
                    }
                    let a2 = a1 + (n as f32 - 3.0) * s;
                    self.a[i + n - 1] += d * (1.0 - a2 - am);
                }
                self.a[i + n] += d * am;
            }
            x = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_equals_area() {
        // A triangle and a square with a hole, against their exact areas.
        let shape = |pts: &[&[Point]]| {
            let mut a = Area { w: 42, a: vec![0.0; 42 * 40 + 2] };
            for c in pts {
                (0..c.len()).for_each(|i| a.line(c[i], c[(i + 1) % c.len()]));
            }
            let mut sum = 0.0;
            for row in a.a[..42 * 40].chunks_exact(42) {
                let mut acc = 0.0f32;
                sum += row.iter().map(|v| { acc += v; acc.abs() }).sum::<f32>();
            }
            sum
        };
        let (a, b, c): (Point, Point, Point) = ((1.3, 2.1), (37.7, 8.4), (12.2, 38.9));
        let exact = ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1)).abs() / 2.0;
        assert!((shape(&[&[a, b, c]]) - exact).abs() < 0.1);
        assert!((shape(&[&[(2.5, 2.5), (30.5, 2.5), (30.5, 30.5), (2.5, 30.5)], &[(10.0, 10.0), (10.0, 20.0), (20.0, 20.0), (20.0, 10.0)]]) - 684.0).abs() < 0.1);
    }

    #[test]
    fn system_fonts() {
        let open = |n: &str| Font::open(std::fs::read(format!("C:\\Windows\\Fonts\\{n}")).unwrap()).unwrap();
        let f = open("arial.ttf");
        assert_eq!((f.upem, f.advance(f.glyph('A')), f.glyph('\u{e000}')), (2048.0, 1366.0 / 2048.0, 0));
        // `I` is a plain bar; `ş` is a composite glyph with a descender.
        let i = f.raster(f.glyph('I'), 100.0, 0.0);
        assert_eq!((i.y, i.h), (-72, 72));
        assert!(i.cover.chunks(i.w).nth(30).unwrap().iter().filter(|c| **c == 255).count() >= 8);
        let s = f.raster(f.glyph('ş'), 100.0, 0.0);
        assert!(s.y + s.h as i32 > 15 && s.w > 40);
        let v = open("bahnschrift.ttf");
        let width = |set: &[([u8; 4], f32)], w: f32| { let i = v.instance(400.0, false, w, set); i.advance(i.glyph('m')) };
        assert!(v.flexible() && width(&[], 75.0) < width(&[], 100.0) * 0.95);
        assert_eq!(width(&[(*b"wdth", 75.0)], 100.0), width(&[], 75.0));
        let e = open("seguiemj.ttf");
        assert!(e.layers(e.glyph('😀')).len() > 1);
    }
}
