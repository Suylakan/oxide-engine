//! Integers of any size, for `BigInt`.

use std::cmp::Ordering;

/// Sign and magnitude; the magnitude has no leading zero limbs and zero is not negative.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Big {
    neg: bool,
    mag: Vec<u32>,
}

/// Larger results are a RangeError, so that `2n ** 10n ** 9n` cannot exhaust memory.
/// A million bits, as in Firefox: multiplying takes the square of that.
const MAX_LIMBS: usize = 1 << 15;
const TOO_BIG: &str = "Maximum BigInt size exceeded";
pub type Res = Result<Big, &'static str>;

fn trim(v: &mut Vec<u32>) {
    while v.last() == Some(&0) {
        v.pop();
    }
}
fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}
fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut c = 0u64;
    for (i, x) in a.iter().enumerate() {
        c += *x as u64 + b.get(i).copied().unwrap_or(0) as u64;
        out.push(c as u32);
        c >>= 32;
    }
    if c > 0 {
        out.push(c as u32);
    }
    out
}
/// `a - b` for `a >= b`.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, x) in a.iter().enumerate() {
        let d = *x as i64 - b.get(i).copied().unwrap_or(0) as i64 - borrow;
        borrow = (d < 0) as i64;
        out.push(d as u32);
    }
    trim(&mut out);
    out
}
fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, x) in a.iter().enumerate() {
        let mut c = 0u64;
        for (j, y) in b.iter().enumerate() {
            c += *x as u64 * *y as u64 + out[i + j] as u64;
            out[i + j] = c as u32;
            c >>= 32;
        }
        out[i + b.len()] = c as u32;
    }
    trim(&mut out);
    out
}
/// Divides in place by a single limb and returns the remainder.
fn div_small(a: &mut Vec<u32>, d: u32) -> u32 {
    let mut r = 0u64;
    for x in a.iter_mut().rev() {
        let v = r << 32 | *x as u64;
        *x = (v / d as u64) as u32;
        r = v % d as u64;
    }
    trim(a);
    r as u32
}
/// Knuth's algorithm D: quotient and remainder of magnitudes.
fn divrem_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp_mag(a, b).is_lt() {
        return (vec![], a.to_vec());
    }
    if b.len() == 1 {
        let mut q = a.to_vec();
        let r = div_small(&mut q, b[0]);
        return (q, if r == 0 { vec![] } else { vec![r] });
    }
    let s = b.last().unwrap().leading_zeros();
    let b = shl_mag(b, s as usize);
    let mut a = shl_mag(a, s as usize);
    let n = b.len();
    a.resize(a.len().max(n) + 1, 0);
    let m = a.len() - n;
    let mut q = vec![0u32; m];
    let (top, next) = (b[n - 1] as u64, b[n - 2] as u64);
    for j in (0..m).rev() {
        let num = (a.get(j + n).copied().unwrap_or(0) as u64) << 32 | a[j + n - 1] as u64;
        let (mut qh, mut rh) = (num / top, num % top);
        while qh >> 32 != 0 || qh * next > (rh << 32 | a[j + n - 2] as u64) {
            qh -= 1;
            rh += top;
            if rh >> 32 != 0 {
                break;
            }
        }
        let (mut borrow, mut carry) = (0i64, 0u64);
        for i in 0..n {
            carry += qh * b[i] as u64;
            let d = a[i + j] as i64 - (carry as u32) as i64 - borrow;
            a[i + j] = d as u32;
            borrow = (d < 0) as i64;
            carry >>= 32;
        }
        if j + n < a.len() {
            let d = a[j + n] as i64 - carry as i64 - borrow;
            a[j + n] = d as u32;
            borrow = (d < 0) as i64;
        }
        if borrow != 0 {
            qh -= 1;
            let mut c = 0u64;
            for i in 0..n {
                c += a[i + j] as u64 + b[i] as u64;
                a[i + j] = c as u32;
                c >>= 32;
            }
            if j + n < a.len() {
                a[j + n] = a[j + n].wrapping_add(c as u32);
            }
        }
        q[j] = qh as u32;
    }
    trim(&mut q);
    trim(&mut a);
    (q, shr_mag(&a, s as usize))
}
fn shl_mag(a: &[u32], n: usize) -> Vec<u32> {
    if a.is_empty() {
        return vec![];
    }
    let (w, b) = (n / 32, n % 32);
    let mut out = vec![0u32; w];
    let mut c = 0u32;
    for x in a {
        out.push(x << b | c);
        c = if b == 0 { 0 } else { x >> (32 - b) };
    }
    if c > 0 {
        out.push(c);
    }
    out
}
fn shr_mag(a: &[u32], n: usize) -> Vec<u32> {
    let (w, b) = (n / 32, n % 32);
    if w >= a.len() {
        return vec![];
    }
    let a = &a[w..];
    let mut out: Vec<u32> = (0..a.len()).map(|i| if b == 0 { a[i] } else { a[i] >> b | a.get(i + 1).copied().unwrap_or(0) << (32 - b) }).collect();
    trim(&mut out);
    out
}

impl Big {
    fn new(neg: bool, mut mag: Vec<u32>) -> Big {
        trim(&mut mag);
        Big { neg: neg && !mag.is_empty(), mag }
    }
    fn sized(self) -> Res {
        if self.mag.len() > MAX_LIMBS { Err(TOO_BIG) } else { Ok(self) }
    }
    pub fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }
    /// Digits in a base, without sign or prefix.
    pub fn digits(s: &str, radix: u32) -> Option<Big> {
        let mut m: Vec<u32> = vec![];
        for c in s.chars() {
            let mut c = c.to_digit(radix)? as u64;
            for x in m.iter_mut() {
                c += *x as u64 * radix as u64;
                *x = c as u32;
                c >>= 32;
            }
            if c > 0 {
                m.push(c as u32);
            }
        }
        (!s.is_empty()).then(|| Big::new(false, m))
    }
    /// `StringToBigInt`.
    pub fn parse(s: &str) -> Option<Big> {
        let t = s.trim();
        let prefixed = |p: [&str; 2]| t.strip_prefix(p[0]).or_else(|| t.strip_prefix(p[1]));
        if t.is_empty() {
            return Some(Big::default());
        }
        for (p, r) in [(["0x", "0X"], 16), (["0o", "0O"], 8), (["0b", "0B"], 2)] {
            if let Some(d) = prefixed(p) {
                return Big::digits(d, r);
            }
        }
        match t.strip_prefix('-') {
            Some(d) => Big::digits(d, 10).map(|b| b.neg()),
            None => Big::digits(t.strip_prefix('+').unwrap_or(t), 10),
        }
    }
    /// An integral number.
    pub fn from_f64(n: f64) -> Big {
        let (bits, a) = (n.abs().to_bits(), n.abs());
        if a < 18446744073709551616.0 {
            return Big { neg: n < 0.0 && a >= 1.0, ..Big::from(a as u64) };
        }
        let (e, m) = ((bits >> 52) as usize - 1075, bits & ((1 << 52) - 1) | 1 << 52);
        Big::new(n < 0.0, shl_mag(&Big::from(m).mag, e))
    }
    /// Nearest number, ties to even.
    pub fn to_f64(&self) -> f64 {
        let len = self.mag.len() * 32 - self.mag.last().map_or(0, |l| l.leading_zeros() as usize);
        let low = |m: &[u32]| m.first().copied().unwrap_or(0) as u64 | (m.get(1).copied().unwrap_or(0) as u64) << 32;
        let v = if len <= 64 {
            low(&self.mag) as f64
        } else if len > 1024 {
            f64::INFINITY
        } else {
            // 64 leading bits, the last one sticky, round correctly in the conversion.
            let s = len - 64;
            let top = low(&shr_mag(&self.mag, s));
            let lost = shl_mag(&shr_mag(&self.mag, s), s) != self.mag;
            (top | lost as u64) as f64 * 2f64.powi(s as i32)
        };
        if self.neg { -v } else { v }
    }
    /// The low 64 bits in two's complement.
    pub fn low64(&self) -> u64 {
        let v = self.mag.first().copied().unwrap_or(0) as u64 | (self.mag.get(1).copied().unwrap_or(0) as u64) << 32;
        if self.neg { v.wrapping_neg() } else { v }
    }
    pub fn neg(&self) -> Big {
        Big::new(!self.neg, self.mag.clone())
    }
    pub fn add(&self, o: &Big) -> Res {
        if self.neg == o.neg {
            return Big::new(self.neg, add_mag(&self.mag, &o.mag)).sized();
        }
        Ok(match cmp_mag(&self.mag, &o.mag) {
            Ordering::Less => Big::new(o.neg, sub_mag(&o.mag, &self.mag)),
            _ => Big::new(self.neg, sub_mag(&self.mag, &o.mag)),
        })
    }
    pub fn sub(&self, o: &Big) -> Res {
        self.add(&o.neg())
    }
    pub fn mul(&self, o: &Big) -> Res {
        if self.mag.len() + o.mag.len() > MAX_LIMBS {
            return Err(TOO_BIG);
        }
        Ok(Big::new(self.neg != o.neg, mul_mag(&self.mag, &o.mag)))
    }
    pub fn div(&self, o: &Big) -> Res {
        if o.is_zero() {
            return Err("Division by zero");
        }
        Ok(Big::new(self.neg != o.neg, divrem_mag(&self.mag, &o.mag).0))
    }
    pub fn rem(&self, o: &Big) -> Res {
        if o.is_zero() {
            return Err("Division by zero");
        }
        Ok(Big::new(self.neg, divrem_mag(&self.mag, &o.mag).1))
    }
    pub fn pow(&self, o: &Big) -> Res {
        if o.neg {
            return Err("Exponent must be non-negative");
        }
        let mut e = o.low64();
        if o.mag.len() > 1 && self.mag != [1] && !self.is_zero() {
            return Err(TOO_BIG);
        }
        let (mut r, mut b) = (Big::from(1u64), self.clone());
        while e > 0 {
            if e & 1 == 1 {
                r = r.mul(&b)?;
            }
            e >>= 1;
            if e > 0 {
                b = b.mul(&b)?;
            }
        }
        Ok(r)
    }
    pub fn shl(&self, o: &Big) -> Res {
        if o.neg {
            return self.shr(&o.neg());
        }
        if self.is_zero() {
            return Ok(Big::default());
        }
        if o.mag.len() > 1 || o.low64() as usize / 32 > MAX_LIMBS {
            return Err(TOO_BIG);
        }
        Big::new(self.neg, shl_mag(&self.mag, o.low64() as usize)).sized()
    }
    /// Rounds towards negative infinity.
    pub fn shr(&self, o: &Big) -> Res {
        if o.neg {
            return self.shl(&o.neg());
        }
        let n = if o.mag.len() > 1 { usize::MAX } else { o.low64() as usize };
        let q = Big::new(self.neg, shr_mag(&self.mag, n));
        if self.neg && shl_mag(&q.mag, if q.is_zero() { 0 } else { n }) != self.mag { q.sub(&Big::from(1u64)) } else { Ok(q) }
    }
    pub fn not(&self) -> Big {
        self.neg().sub(&Big::from(1u64)).unwrap()
    }
    /// Two's complement in `n` limbs.
    fn twos(&self, n: usize) -> Vec<u32> {
        let mut v = self.mag.clone();
        v.resize(n, 0);
        if self.neg {
            let mut c = 1u64;
            for x in v.iter_mut() {
                c += !*x as u64;
                *x = c as u32;
                c >>= 32;
            }
        }
        v
    }
    fn from_twos(v: Vec<u32>) -> Big {
        if v.last().is_some_and(|x| x >> 31 == 1) {
            let n = v.len();
            return Big { neg: true, ..Big::new(false, Big { neg: true, mag: v }.twos(n)) };
        }
        Big::new(false, v)
    }
    fn bits(&self, o: &Big, f: fn(u32, u32) -> u32) -> Res {
        let n = self.mag.len().max(o.mag.len()) + 1;
        Ok(Big::from_twos(self.twos(n).iter().zip(o.twos(n)).map(|(a, b)| f(*a, b)).collect()))
    }
    pub fn and(&self, o: &Big) -> Res {
        self.bits(o, |a, b| a & b)
    }
    pub fn or(&self, o: &Big) -> Res {
        self.bits(o, |a, b| a | b)
    }
    pub fn xor(&self, o: &Big) -> Res {
        self.bits(o, |a, b| a ^ b)
    }
    /// Value modulo 2^n, as an unsigned or signed number.
    pub fn wrap(&self, n: usize, signed: bool) -> Big {
        if n == 0 {
            return Big::default();
        }
        if self.mag.len() * 32 < n && !self.neg {
            return self.clone();
        }
        let mut v = self.twos(n / 32 + 1);
        let last = v.len() - 1;
        v[last] &= (1u32 << (n % 32)).wrapping_sub(1);
        let u = Big::new(false, v);
        let half = shl_mag(&[1], n - 1);
        if signed && cmp_mag(&u.mag, &half).is_ge() { u.sub(&Big::new(false, shl_mag(&half, 1))).unwrap() } else { u }
    }
    pub fn to_radix(&self, r: u32) -> String {
        if self.is_zero() {
            return "0".into();
        }
        // As many digits at a time as fit a limb.
        let mut k = 1;
        while (r as u64).pow(k + 1) <= u32::MAX as u64 {
            k += 1;
        }
        let (chunk, mut m, mut out) = (r.pow(k), self.mag.clone(), vec![]);
        while !m.is_empty() {
            let mut d = div_small(&mut m, chunk);
            for _ in 0..k {
                if d == 0 && m.is_empty() {
                    break;
                }
                out.push(char::from_digit(d % r, r).unwrap());
                d /= r;
            }
        }
        if self.neg {
            out.push('-');
        }
        out.iter().rev().collect()
    }
}
impl From<u64> for Big {
    fn from(v: u64) -> Big {
        Big::new(false, vec![v as u32, (v >> 32) as u32])
    }
}
impl From<i64> for Big {
    fn from(v: i64) -> Big {
        Big { neg: v < 0, ..Big::from(v.unsigned_abs()) }
    }
}
impl Ord for Big {
    fn cmp(&self, o: &Big) -> Ordering {
        match (self.neg, o.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_mag(&self.mag, &o.mag),
            (true, true) => cmp_mag(&o.mag, &self.mag),
        }
    }
}
impl PartialOrd for Big {
    fn partial_cmp(&self, o: &Big) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl std::fmt::Display for Big {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.to_radix(10))
    }
}
