//! Fonts from the web: WOFF and WOFF2 files become plain font files. Holds the
//! decompressors these formats need, Inflate (RFC 1951) and Brotli (RFC 7932).

use std::sync::LazyLock;

/// Bits of a compressed stream, least significant first. Reads zeros past the end.
struct Bits<'a> {
    d: &'a [u8],
    at: usize,
    buf: u64,
    n: u32,
}

impl<'a> Bits<'a> {
    fn new(d: &'a [u8]) -> Bits<'a> {
        Bits { d, at: 0, buf: 0, n: 0 }
    }
    #[inline]
    fn peek(&mut self, k: u32) -> usize {
        while self.n < k {
            self.buf |= (self.d.get(self.at).copied().unwrap_or(0) as u64) << self.n;
            self.at += 1;
            self.n += 8;
        }
        (self.buf & ((1u64 << k) - 1)) as usize
    }
    #[inline]
    fn skip(&mut self, k: u32) {
        self.buf >>= k;
        self.n -= k;
    }
    #[inline]
    fn take(&mut self, k: u32) -> usize {
        let v = self.peek(k);
        self.skip(k);
        v
    }
    /// Whether more was read than there is.
    fn over(&self) -> bool {
        self.at - self.n as usize / 8 > self.d.len()
    }
    /// The next `n` whole bytes.
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        self.skip(self.n % 8);
        let from = self.at - self.n as usize / 8;
        (self.buf, self.n, self.at) = (0, 0, from + n);
        self.d.get(from..from + n)
    }
}

/// A canonical prefix code.
struct Code {
    /// By the next bits: symbol << 5 | 16 | length, 0 when the code is longer.
    fast: Vec<u32>,
    count: [u16; 16],
    symbols: Vec<u16>,
}
const FAST: u32 = 9;

impl Code {
    fn new(lens: &[u8]) -> Code {
        let mut count = [0u16; 16];
        lens.iter().for_each(|l| count[*l as usize] += 1);
        count[0] = 0;
        let mut at = [0u16; 16];
        (1..16).for_each(|i| at[i] = at[i - 1] + count[i - 1]);
        let used: usize = count.iter().map(|c| *c as usize).sum();
        let mut symbols = vec![0u16; used.max(1)];
        for (s, l) in lens.iter().enumerate().filter(|l| *l.1 > 0) {
            symbols[at[*l as usize] as usize] = s as u16;
            at[*l as usize] += 1;
        }
        let mut fast = vec![0u32; 1 << FAST];
        let (mut code, mut i) = (0u32, 0);
        for len in 1..=FAST {
            for _ in 0..count[len as usize] {
                let first = (code.reverse_bits() >> (32 - len)) as usize;
                (first..1 << FAST).step_by(1 << len).for_each(|k| fast[k] = (symbols[i] as u32) << 5 | 16 | len);
                code += 1;
                i += 1;
            }
            code <<= 1;
        }
        Code { fast, count, symbols }
    }

    /// As in Brotli, where a lone symbol takes no bits.
    fn lone(lens: &[u8]) -> Code {
        let mut c = Code::new(lens);
        if c.symbols.len() == 1 {
            c.fast.fill((c.symbols[0] as u32) << 5 | 16);
        }
        c
    }

    #[inline]
    fn read(&self, b: &mut Bits) -> usize {
        let v = b.peek(15);
        let e = self.fast[v & ((1 << FAST) - 1)];
        if e != 0 {
            b.skip(e & 15);
            return (e >> 5) as usize;
        }
        let (mut code, mut first, mut index) = (0usize, 0, 0);
        for len in 1..=15 {
            code |= v >> (len - 1) & 1;
            let c = self.count[len] as usize;
            if code < first + c {
                b.skip(len as u32);
                return self.symbols[index + code - first] as usize;
            }
            index += c;
            first = (first + c) << 1;
            code <<= 1;
        }
        b.skip(15);
        0
    }
}

/// Copies from `dist` bytes back; the ranges may overlap.
fn repeat(out: &mut Vec<u8>, dist: usize, len: usize) {
    let from = out.len() - dist;
    if dist >= len {
        out.extend_from_within(from..from + len);
    } else {
        (0..len).for_each(|i| out.push(out[from + i]));
    }
}

/// Raw Inflate data, giving up beyond `max` bytes.
pub fn inflate(d: &[u8], max: usize) -> Option<Vec<u8>> {
    const LEN: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const DIST: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
    let mut b = Bits::new(d);
    let mut out = Vec::with_capacity(max.min(1 << 24));
    loop {
        let last = b.take(1) == 1;
        let (lit, dist) = match b.take(2) {
            0 => {
                let n = b.bytes(4)?;
                let n = u16::from_le_bytes([n[0], n[1]]) as usize;
                out.extend_from_slice(b.bytes(n)?);
                if last {
                    return Some(out);
                }
                continue;
            }
            1 => {
                let l: Vec<u8> = (0..288).map(|i| match i { 0..144 => 8, 144..256 => 9, 256..280 => 7, _ => 8 }).collect();
                (Code::new(&l), Code::new(&[5; 30]))
            }
            2 => {
                let (nl, nd, nc) = (b.take(5) + 257, b.take(5) + 1, b.take(4) + 4);
                let mut c = [0u8; 19];
                for i in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15].into_iter().take(nc) {
                    c[i] = b.take(3) as u8;
                }
                let c = Code::new(&c);
                let mut l = Vec::with_capacity(nl + nd);
                while l.len() < nl + nd {
                    let (v, n) = match c.read(&mut b) {
                        16 => (*l.last()?, 3 + b.take(2)),
                        17 => (0, 3 + b.take(3)),
                        18 => (0, 11 + b.take(7)),
                        s => (s as u8, 1),
                    };
                    l.extend(std::iter::repeat_n(v, n));
                }
                l.truncate(nl + nd);
                (Code::new(&l[..nl]), Code::new(&l[nl..]))
            }
            _ => return None,
        };
        loop {
            match lit.read(&mut b) {
                256 => break,
                s if s < 256 => out.push(s as u8),
                s => {
                    let i = s - 257;
                    let extra = if (8..28).contains(&i) { (i as u32 - 4) / 4 } else { 0 };
                    let len = *LEN.get(i)? as usize + b.take(extra);
                    let i = dist.read(&mut b);
                    let extra = (i as u32 / 2).saturating_sub(1);
                    let dist = *DIST.get(i)? as usize + b.take(extra);
                    if dist > out.len() {
                        return None;
                    }
                    repeat(&mut out, dist, len);
                }
            }
            if out.len() > max || b.over() {
                return None;
            }
        }
        if last {
            return Some(out);
        }
    }
}

/// Appendices A and B of the RFC: the word list, the texts put around words, and
/// for each transformation the text before, the operation and the text after.
const WORDS: usize = 122_784;
static TABLES: LazyLock<Vec<u8>> = LazyLock::new(|| inflate(include_bytes!("brotli.bin"), 1 << 17).unwrap());

/// Appends a word of the static dictionary.
fn word(out: &mut Vec<u8>, len: usize, id: usize) -> Option<()> {
    const BITS: [u32; 25] = [0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5];
    let bits = *BITS.get(len).filter(|b| **b > 0)?;
    let start: usize = (4..len).map(|l| l << BITS[l]).sum::<usize>() + (id & ((1 << bits) - 1)) * len;
    let mut w = TABLES[start..start + len].to_vec();
    let rule = TABLES[WORDS + 217..].chunks_exact(3).nth(id >> bits)?;
    let affix = |n: u8| {
        let t = &TABLES[WORDS..WORDS + 217];
        let at = (0..n).fold(0, |i, _| i + 1 + t[i] as usize);
        &t[at + 1..at + 1 + t[at] as usize]
    };
    match rule[1] as usize {
        0 => {}
        n @ 1..=9 => w.truncate(len.saturating_sub(n)),
        n @ 12.. => drop(w.drain(..(n - 11).min(len))),
        n => {
            let mut i = 0;
            while i < w.len() {
                // Simplified case change, as the format defines it.
                let (at, x, step) = match w[i] {
                    b'a'..=b'z' => (i, 32, 1),
                    0..192 => (i, 0, 1),
                    192..224 => (i + 1, 32, 2),
                    _ => (i + 2, 5, 3),
                };
                if let Some(c) = w.get_mut(at) {
                    *c ^= x;
                }
                i += step;
                if n == 10 {
                    break;
                }
            }
        }
    }
    out.extend_from_slice(affix(rule[0]));
    out.extend_from_slice(&w);
    out.extend_from_slice(affix(rule[2]));
    Some(())
}

/// A number from 1 to 256.
fn small(b: &mut Bits) -> usize {
    if b.take(1) == 0 {
        return 1;
    }
    let n = b.take(3) as u32;
    1 + (1 << n) + b.take(n)
}

fn brotli_code(b: &mut Bits, size: usize) -> Option<Code> {
    let mut lens = vec![0u8; size];
    let skip = b.take(2);
    if skip == 1 {
        let n = b.take(2) + 1;
        let width = usize::BITS - (size - 1).leading_zeros();
        let mut s = [0; 4];
        for x in &mut s[..n] {
            *x = b.take(width);
            if *x >= size {
                return None;
            }
        }
        let l: &[u8] = match n {
            1 => &[1],
            2 => &[1, 1],
            3 => &[1, 2, 2],
            _ if b.take(1) == 0 => &[2; 4],
            _ => &[1, 2, 3, 3],
        };
        l.iter().zip(s).for_each(|(l, s)| lens[s] = *l);
        return Some(Code::lone(&lens));
    }
    let mut c = [0u8; 18];
    let mut space = 32i32;
    for i in [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15].into_iter().skip(skip) {
        let v = b.peek(4);
        let (l, n) = match v & 3 {
            0 => (0, 2),
            1 => (4, 2),
            2 => (3, 2),
            _ if v & 4 == 0 => (2, 3),
            _ if v & 8 == 0 => (1, 4),
            _ => (5, 4),
        };
        b.skip(n);
        c[i] = l;
        if l > 0 {
            space -= 32 >> l;
            if space <= 0 {
                break;
            }
        }
    }
    let c = Code::lone(&c);
    let (mut i, mut last, mut run, mut of, mut space) = (0, 8u8, 0usize, 0u8, 32768i32);
    while i < size && space > 0 {
        let s = c.read(b);
        if s < 16 {
            run = 0;
            lens[i] = s as u8;
            i += 1;
            if s > 0 {
                last = s as u8;
                space -= 32768 >> s;
            }
            continue;
        }
        let bits = s as u32 - 14;
        let l = if s == 16 { last } else { 0 };
        if of != l {
            (run, of) = (0, l);
        }
        let old = run;
        run = if run > 0 { (run - 2) << bits } else { 0 } + b.take(bits) + 3;
        let n = run - old;
        if i + n > size {
            return None;
        }
        lens[i..i + n].fill(l);
        i += n;
        if l > 0 {
            space -= (n as i32) << (15 - l);
        }
    }
    (!b.over()).then(|| Code::lone(&lens))
}

/// Which of the block types of one category is current, and for how long.
struct Blocks {
    n: usize,
    types: Option<(Code, Code)>,
    now: usize,
    before: usize,
    left: usize,
}
impl Blocks {
    fn new(b: &mut Bits) -> Option<Blocks> {
        let n = small(b);
        let mut x = Blocks { n, types: None, now: 0, before: 1, left: usize::MAX };
        if n > 1 {
            let codes = (brotli_code(b, n + 2)?, brotli_code(b, 26)?);
            x.left = Blocks::count(&codes.1, b);
            x.types = Some(codes);
        }
        Some(x)
    }
    fn count(c: &Code, b: &mut Bits) -> usize {
        const BASE: [u16; 26] = [1, 5, 9, 13, 17, 25, 33, 41, 49, 65, 81, 97, 113, 145, 177, 209, 241, 305, 369, 497, 753, 1265, 2289, 4337, 8433, 16625];
        const BITS: [u8; 26] = [2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 7, 8, 9, 10, 11, 12, 13, 24];
        let i = c.read(b);
        BASE[i] as usize + b.take(BITS[i] as u32)
    }
    #[inline]
    fn next(&mut self, b: &mut Bits) {
        if self.left == 0 {
            if let Some((t, c)) = &self.types {
                let new = match t.read(b) {
                    0 => self.before,
                    1 => (self.now + 1) % self.n,
                    k => k - 2,
                };
                (self.before, self.now) = (self.now, new);
                self.left = Blocks::count(c, b);
            }
        }
        self.left = self.left.wrapping_sub(1);
    }
}

fn context_map(b: &mut Bits, size: usize) -> Option<(Vec<u8>, usize)> {
    let trees = small(b);
    let mut map = vec![0u8; size];
    if trees > 1 {
        let max = if b.take(1) == 1 { b.take(4) + 1 } else { 0 };
        let c = brotli_code(b, trees + max)?;
        let mut i = 0;
        while i < size {
            match c.read(b) {
                0 => i += 1,
                s if s <= max => i += (1 << s) + b.take(s as u32),
                s => {
                    map[i] = (s - max) as u8;
                    i += 1;
                }
            }
            if b.over() {
                return None;
            }
        }
        if b.take(1) == 1 {
            let mut front: Vec<u8> = (0..=255).collect();
            for m in &mut map {
                let v = front.remove(*m as usize);
                front.insert(0, v);
                *m = v;
            }
        }
    }
    Some((map, trees))
}

/// Context of a literal from the two bytes before it.
fn literal_context(mode: usize, p1: u8, p2: u8) -> usize {
    const FIRST: [u8; 128] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 12, 16, 12, 12, 20, 12, 16, 24, 28, 12, 12, 32, 12, 36, 12, 44, 44, 44, 44, 44, 44, 44, 44, 44, 44, 32, 32, 24, 40, 28, 12, 12,
        48, 52, 52, 52, 48, 52, 52, 52, 48, 52, 52, 52, 52, 52, 48, 52, 52, 52, 52, 52, 48, 52, 52, 52, 52, 52, 24, 12, 28, 12, 12, 12, 56, 60, 60, 60, 56, 60, 60, 60, 56, 60, 60, 60, 60, 60, 56, 60, 60, 60, 60, 60, 56, 60, 60, 60, 60, 60, 24,
        12, 28, 12, 0,
    ];
    let signed = |b: u8| match b {
        0 => 0,
        1..16 => 1,
        16..64 => 2,
        64..128 => 3,
        128..192 => 4,
        192..240 => 5,
        240..255 => 6,
        255 => 7,
    };
    match mode {
        0 => p1 as usize & 63,
        1 => p1 as usize >> 2,
        2 => {
            let a = match p1 {
                0..128 => FIRST[p1 as usize],
                128..192 => p1 & 1,
                _ => 2 + (p1 & 1),
            };
            let b = match p2 {
                0..=32 | 127..192 => 0,
                b'a'..=b'z' => 3,
                b'0'..=b'9' | b'A'..=b'Z' | 192.. => 2,
                _ => 1,
            };
            (a | b) as usize
        }
        _ => signed(p1) << 3 | signed(p2),
    }
}

pub fn brotli(d: &[u8], max: usize) -> Option<Vec<u8>> {
    const INSERT: [(u16, u8); 24] = [
        (0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 1), (8, 1), (10, 2), (14, 2), (18, 3), (26, 3), (34, 4), (50, 4), (66, 5), (98, 5), (130, 6), (194, 7), (322, 8), (578, 9), (1090, 10), (2114, 12), (6210, 14), (22594, 24),
    ];
    const COPY: [(u16, u8); 24] = [
        (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 1), (12, 1), (14, 2), (18, 2), (22, 3), (30, 3), (38, 4), (54, 4), (70, 5), (102, 5), (134, 6), (198, 7), (326, 8), (582, 9), (1094, 10), (2118, 24),
    ];
    let b = &mut Bits::new(d);
    let window = match (b.take(1), 0) {
        (0, _) => 16,
        _ => match b.take(3) {
            0 => match b.take(3) {
                0 => 17,
                1 => return None,
                n => 8 + n,
            },
            n => 17 + n,
        },
    };
    let window = (1usize << window) - 16;
    let mut out: Vec<u8> = Vec::with_capacity(max.min(1 << 24));
    let mut ring = [4usize, 11, 15, 16];
    loop {
        let last = b.take(1) == 1;
        if last && b.take(1) == 1 {
            return Some(out);
        }
        let nibbles = b.take(2) as u32 + 4;
        if nibbles == 7 {
            b.take(1);
            let n = b.take(2) as u32;
            let n = if n > 0 { b.take(n * 8) + 1 } else { 0 };
            b.bytes(n)?;
            if last {
                return Some(out);
            }
            continue;
        }
        let end = out.len() + b.take(nibbles * 4) + 1;
        if end > max {
            return None;
        }
        if !last && b.take(1) == 1 {
            let n = end - out.len();
            out.extend_from_slice(b.bytes(n)?);
            continue;
        }
        let (mut lits, mut cmds, mut dists) = (Blocks::new(b)?, Blocks::new(b)?, Blocks::new(b)?);
        let post = b.take(2) as u32;
        let direct = b.take(4) << post;
        let modes: Vec<usize> = (0..lits.n).map(|_| b.take(2)).collect();
        let (lit_map, lit_trees) = context_map(b, 64 * lits.n)?;
        let (dist_map, dist_trees) = context_map(b, 4 * dists.n)?;
        let mut codes = |n: usize, size: usize| (0..n).map(|_| brotli_code(b, size)).collect::<Option<Vec<_>>>();
        let (lit_codes, cmd_codes, dist_codes) = (codes(lit_trees, 256)?, codes(cmds.n, 704)?, codes(dist_trees, 16 + direct + (48 << post))?);
        while out.len() < end {
            cmds.next(b);
            let s = cmd_codes.get(cmds.now)?.read(b);
            // Cells of 64 commands: ranges of insert and copy lengths.
            let (ins, copy) = [(0, 0), (0, 8), (0, 0), (0, 8), (8, 0), (8, 8), (0, 16), (16, 0), (8, 16), (16, 8), (16, 16)][s >> 6];
            let (ins, copy) = (INSERT[ins + (s >> 3 & 7)], COPY[copy + (s & 7)]);
            let ins = ins.0 as usize + b.take(ins.1 as u32);
            let copy = copy.0 as usize + b.take(copy.1 as u32);
            if b.over() || out.len() + ins > end {
                return None;
            }
            for _ in 0..ins {
                lits.next(b);
                let n = out.len();
                let (p1, p2) = (if n > 0 { out[n - 1] } else { 0 }, if n > 1 { out[n - 2] } else { 0 });
                let t = lit_map[lits.now * 64 + literal_context(modes[lits.now], p1, p2)];
                out.push(lit_codes.get(t as usize)?.read(b) as u8);
            }
            if out.len() >= end {
                break;
            }
            let mut code = 0;
            if s >= 128 {
                dists.next(b);
                let t = dist_map[dists.now * 4 + copy.min(5) - 2];
                code = dist_codes.get(t as usize)?.read(b);
            }
            let dist = match code {
                0..4 => ring[code],
                4..16 => {
                    let k = (code - 4) % 6;
                    let by = [-1i64, 1, -2, 2, -3, 3][k];
                    usize::try_from(ring[(code - 4) / 6] as i64 + by).ok().filter(|d| *d > 0)?
                }
                _ if code < 16 + direct => code - 15,
                _ => {
                    let c = code - direct - 16;
                    let (hi, lo) = (c >> post, c & ((1 << post) - 1));
                    let bits = 1 + (c >> (post + 1)) as u32;
                    ((((2 + (hi & 1)) << bits) - 4 + b.take(bits)) << post) + lo + direct + 1
                }
            };
            let far = window.min(out.len());
            if dist > far {
                word(&mut out, copy, dist - far - 1)?;
            } else {
                if code != 0 {
                    ring = [dist, ring[0], ring[1], ring[2]];
                }
                repeat(&mut out, dist, copy);
            }
        }
        if out.len() != end || b.over() {
            return None;
        }
        if last {
            return Some(out);
        }
    }
}

/// Big-endian reader.
struct Read<'a> {
    d: &'a [u8],
    at: usize,
}
impl<'a> Read<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        self.at = self.at.checked_add(n)?;
        self.d.get(self.at - n..self.at)
    }
    fn u8(&mut self) -> Option<usize> {
        Some(self.take(1)?[0] as usize)
    }
    fn u16(&mut self) -> Option<usize> {
        Some(self.u8()? << 8 | self.u8()?)
    }
    fn u32(&mut self) -> Option<usize> {
        Some(self.u16()? << 16 | self.u16()?)
    }
    /// `UIntBase128`
    fn long(&mut self) -> Option<usize> {
        let mut v = 0usize;
        for _ in 0..5 {
            let b = self.u8()?;
            v = v << 7 | b & 127;
            if b < 128 {
                return Some(v);
            }
        }
        None
    }
    /// `255UInt16`
    fn short(&mut self) -> Option<usize> {
        match self.u8()? {
            253 => self.u16(),
            254 => Some(self.u8()? + 506),
            255 => Some(self.u8()? + 253),
            n => Some(n),
        }
    }
}

const LIMIT: usize = 64 << 20;

/// Turns any font file of the web into a TrueType or OpenType one.
pub fn unpack(d: Vec<u8>) -> Option<Vec<u8>> {
    let mut r = Read { d: &d, at: 0 };
    let tables = match d.get(..4)? {
        b"wOFF" => {
            r.at = 12;
            let n = r.u16()?;
            r.at = 44;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                let tag: [u8; 4] = r.take(4)?.try_into().ok()?;
                let (at, packed, len) = (r.u32()?, r.u32()?, r.u32()?);
                r.u32()?;
                let t = d.get(at..at.checked_add(packed)?)?;
                v.push((tag, if packed < len { inflate(t.get(2..)?, len.min(LIMIT))? } else { t.to_vec() }));
            }
            v
        }
        b"wOF2" => woff2(r)?,
        _ => return Some(d),
    };
    let mut out = d[4..8].to_vec();
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0; 6]);
    let mut at = 12 + tables.len() * 16;
    for (tag, t) in &tables {
        out.extend(tag);
        out.extend([0; 4]);
        out.extend((at as u32).to_be_bytes());
        out.extend((t.len() as u32).to_be_bytes());
        at += t.len().next_multiple_of(4);
    }
    for (_, t) in &tables {
        out.extend(t);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}

type Table = ([u8; 4], Vec<u8>);

fn woff2(mut r: Read) -> Option<Vec<Table>> {
    const TAGS: &[u8] = b"cmapheadhheahmtxmaxpnameOS/2postcvt fpgmglyflocaprepCFF VORGEBDTEBLCgasphdmxkernLTSHPCLTVDMXvheavmtxBASEGDEFGPOSGSUBEBSCJSTFMATHCBDTCBLCCOLRCPALSVG sbixacntavarbdatblocbslncvarfdscfeatfmtxfvargvarhstyjustlcarmortmorxopbdproptrakZapfSilfGlatGlocFeatSill";
    r.at = 12;
    let n = r.u16()?;
    r.at = 20;
    let packed = r.u32()?;
    r.at = 48;
    // Tag, whether it was transformed, length in the stream.
    let mut list: Vec<([u8; 4], bool, usize)> = Vec::with_capacity(n);
    for _ in 0..n {
        let f = r.u8()?;
        let tag: [u8; 4] = if f & 63 == 63 { r.take(4)? } else { TAGS.get((f & 63) * 4..(f & 63) * 4 + 4)? }.try_into().ok()?;
        let plain = if matches!(&tag, b"glyf" | b"loca") { 3 } else { 0 };
        let mut len = r.long()?;
        if f >> 6 != plain {
            len = r.long()?;
        }
        list.push((tag, f >> 6 != plain, len));
    }
    let total: usize = list.iter().map(|t| t.2).sum();
    let data = brotli(r.d.get(r.at..(r.at + packed).min(r.d.len()))?, total.min(LIMIT))?;
    let mut at = 0;
    let mut out: Vec<Table> = Vec::with_capacity(n);
    let (mut loca, mut metrics) = (None, None);
    for (tag, changed, len) in list {
        let t = data.get(at..at + len)?;
        at += len;
        match (&tag, changed) {
            (b"glyf", true) => {
                let (g, l) = glyphs(t)?;
                out.push((tag, g));
                loca = Some(l);
            }
            (b"loca", true) => {}
            (b"hmtx", true) => metrics = Some(t),
            _ => out.push((tag, t.to_vec())),
        }
    }
    if let Some(l) = loca {
        out.push((*b"loca", l));
        // Offsets are written in the long format.
        *out.iter_mut().find(|t| &t.0 == b"head")?.1.get_mut(51)? = 1;
    }
    if let Some(t) = metrics {
        // The side bearings left out are those of the outlines.
        let h = &out.iter().find(|t| &t.0 == b"hhea")?.1;
        let n = Read { d: h, at: 34 }.u16()?;
        let v = t.get(1..1 + n * 2)?.chunks(2).flat_map(|a| [a[0], a[1], 0, 0]).collect();
        out.push((*b"hmtx", v));
    }
    Some(out)
}

/// Undoes the `glyf` transformation; returns the glyphs and their offsets.
fn glyphs(t: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut h = Read { d: t, at: 4 };
    let count = h.u16()?;
    h.u16()?;
    let mut at = 36usize;
    let mut streams = [const { Read { d: &[], at: 0 } }; 6];
    for s in &mut streams {
        let len = h.u32()?;
        *s = Read { d: t.get(at..at.checked_add(len)?)?, at: 0 };
        at += len;
    }
    let [contours, points, flags, coords, parts, boxes] = &mut streams;
    let has_box = boxes.take(count.div_ceil(32) * 4)?;
    let mut out = Vec::with_capacity(t.len() * 2);
    let mut loca = Vec::with_capacity(count * 4 + 4);
    let word = |out: &mut Vec<u8>, v: i32| out.extend((v as i16).to_be_bytes());
    for g in 0..count {
        loca.extend((out.len() as u32).to_be_bytes());
        let n = contours.u16()?;
        if n == 0 {
            continue;
        }
        out.extend((n as u16).to_be_bytes());
        match has_box[g / 8] >> (7 - g % 8) & 1 {
            1 => out.extend(boxes.take(8)?),
            _ => out.extend([0; 8]),
        }
        if n == 0xffff {
            let mut hinted = false;
            loop {
                let from = parts.at;
                let f = parts.u16()?;
                let scale = if f & 8 != 0 { 2 } else if f & 0x40 != 0 { 4 } else if f & 0x80 != 0 { 8 } else { 0 };
                parts.take(2 + if f & 1 != 0 { 4 } else { 2 } + scale)?;
                out.extend(&parts.d[from..parts.at]);
                hinted |= f & 0x100 != 0;
                if f & 0x20 == 0 {
                    break;
                }
            }
            if hinted {
                let n = coords.short()?;
                word(&mut out, n as i32);
                out.resize(out.len() + n, 0);
            }
        } else {
            let mut total = 0;
            for _ in 0..n {
                total += points.short()?;
                word(&mut out, total as i32 - 1);
            }
            word(&mut out, 0);
            let (mut xs, mut ys) = (Vec::with_capacity(total * 2), Vec::with_capacity(total * 2));
            for f in flags.take(total)? {
                let (on, f) = (f >> 7 == 0, (*f & 127) as i32);
                let mut byte = || Some(coords.u8()? as i32);
                let sign = |f: i32, v: i32| if f & 1 != 0 { v } else { -v };
                let (dx, dy) = match f {
                    0..10 => (0, sign(f, ((f & 14) << 7) + byte()?)),
                    10..20 => (sign(f, (((f - 10) & 14) << 7) + byte()?), 0),
                    20..84 => {
                        let (k, b) = (f - 20, byte()?);
                        (sign(f, 1 + (k & 0x30) + (b >> 4)), sign(f >> 1, 1 + ((k & 12) << 2) + (b & 15)))
                    }
                    84..120 => {
                        let k = f - 84;
                        (sign(f, 1 + (k / 12 << 8) + byte()?), sign(f >> 1, 1 + ((k % 12 >> 2) << 8) + byte()?))
                    }
                    120..124 => {
                        let (a, b, c) = (byte()?, byte()?, byte()?);
                        (sign(f, (a << 4) + (b >> 4)), sign(f >> 1, ((b & 15) << 8) + c))
                    }
                    _ => (sign(f, (byte()? << 8) + byte()?), sign(f >> 1, (byte()? << 8) + byte()?)),
                };
                out.push(on as u8);
                word(&mut xs, dx);
                word(&mut ys, dy);
            }
            out.extend(xs);
            out.extend(ys);
            // Hinting programs are not run.
            coords.short()?;
        }
        out.resize(out.len().next_multiple_of(4), 0);
    }
    loca.extend((out.len() as u32).to_be_bytes());
    Some((out, loca))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompressors() {
        // Checksum over the tables, which come out of the Inflate decoder.
        assert_eq!(TABLES.len(), WORDS + 217 + 363);
        let mut w = vec![];
        word(&mut w, 4, 0).unwrap();
        word(&mut w, 4, 1024).unwrap();
        assert_eq!(w, b"timetime ");
        // "hello hello hello hello" by zlib and by the reference Brotli encoder.
        assert_eq!(inflate(&[0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x27, 0x01], 64).unwrap(), b"hello hello hello hello");
        assert!(brotli(&[0x1b, 0xff, 0xff, 0xff], 64).is_none());
        // Files to check against, when given: compressed=plain.
        for p in std::env::var("OXIDE_BROTLI").unwrap_or_default().split(';').filter_map(|p| p.split_once('=')) {
            let (c, want) = (std::fs::read(p.0).unwrap(), std::fs::read(p.1).unwrap());
            assert!(brotli(&c, want.len()).unwrap() == want, "{}", p.0);
        }
    }
}
