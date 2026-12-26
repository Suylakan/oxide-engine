//! Number and string conversions.

use super::value::JsStr;

/// Shortest digits that round-trip, and the decimal exponent (`0.d1d2.. * 10^n`).
fn digits(v: f64) -> (Vec<u8>, i32) {
    let s = format!("{v:e}");
    let (m, e) = s.split_once('e').unwrap();
    (m.bytes().filter(|b| *b != b'.').collect(), e.parse::<i32>().unwrap() + 1)
}

pub fn to_string(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return (v as i64).to_string();
    }
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let (d, n) = digits(v.abs());
    let k = d.len() as i32;
    let d = String::from_utf8(d).unwrap();
    let body = if (k..=21).contains(&n) {
        d + &"0".repeat((n - k) as usize)
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &d[..n as usize], &d[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{}", "0".repeat(-n as usize), d)
    } else {
        exponent(&d, n - 1)
    };
    if v < 0.0 { format!("-{body}") } else { body }
}
fn exponent(d: &str, e: i32) -> String {
    let frac = if d.len() > 1 { format!(".{}", &d[1..]) } else { String::new() };
    format!("{}{}e{}{}", &d[..1], frac, if e < 0 { '-' } else { '+' }, e.abs())
}

pub fn to_js(v: f64) -> JsStr {
    JsStr::ascii(to_string(v).as_bytes())
}

/// `toFixed`: rounds the exact decimal expansion half up.
pub fn to_fixed(v: f64, n: usize) -> String {
    if v.abs() >= 1e21 || !v.is_finite() {
        return to_string(v);
    }
    let exact = format!("{:.1$}", v.abs(), 1080.min(n + 60));
    let dot = exact.find('.').unwrap();
    let mut d: Vec<u8> = exact.bytes().take(dot + 1 + n).collect();
    if exact.as_bytes()[dot + 1 + n] >= b'5' {
        round_up(&mut d);
    }
    let mut s = String::from_utf8(d).unwrap();
    if n == 0 {
        s.pop();
    }
    if v < 0.0 && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) { format!("-{s}") } else { s }
}
fn round_up(d: &mut Vec<u8>) {
    for i in (0..d.len()).rev() {
        match d[i] {
            b'.' => {}
            b'9' => d[i] = b'0',
            _ => {
                d[i] += 1;
                return;
            }
        }
    }
    d.insert(0, b'1');
}

/// `n` significant digits of a positive number, and its exponent.
fn significant(v: f64, n: usize) -> (String, i32) {
    let s = format!("{:.1$e}", v, n - 1);
    let (m, e) = s.split_once('e').unwrap();
    (m.replace('.', ""), e.parse().unwrap())
}
pub fn to_exponential(v: f64, n: Option<usize>) -> String {
    if !v.is_finite() {
        return to_string(v);
    }
    let (d, e) = match n {
        Some(n) => significant(v.abs(), n + 1),
        None => {
            let (d, e) = digits(v.abs());
            (String::from_utf8(d).unwrap(), e - 1)
        }
    };
    format!("{}{}", if v < 0.0 { "-" } else { "" }, exponent(&d, e))
}
pub fn to_precision(v: f64, n: usize) -> String {
    if !v.is_finite() {
        return to_string(v);
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let (d, e) = significant(v.abs(), n);
    if e < -6 || e >= n as i32 {
        return format!("{sign}{}", exponent(&d, e));
    }
    if e == n as i32 - 1 {
        return format!("{sign}{d}");
    }
    if e >= 0 {
        return format!("{sign}{}.{}", &d[..e as usize + 1], &d[e as usize + 1..]);
    }
    format!("{sign}0.{}{d}", "0".repeat((-e - 1) as usize))
}

pub fn to_radix(v: f64, r: u32) -> String {
    if r == 10 || !v.is_finite() {
        return to_string(v);
    }
    let digit = |d: u32| char::from_digit(d, r).unwrap();
    let (mut int, mut frac) = (v.abs().trunc(), v.abs().fract());
    let mut out = Vec::new();
    while int >= 1.0 {
        out.push(digit((int % r as f64) as u32));
        int = (int / r as f64).trunc();
    }
    if out.is_empty() {
        out.push('0');
    }
    if v < 0.0 {
        out.push('-');
    }
    out.reverse();
    if frac > 0.0 {
        out.push('.');
        // Stop once the remaining digits no longer distinguish neighbouring doubles.
        let mut eps = (f64::EPSILON * v.abs().max(f64::MIN_POSITIVE)).max(5e-324) / 2.0;
        loop {
            frac *= r as f64;
            eps *= r as f64;
            let d = frac.trunc();
            frac -= d;
            if frac > 0.5 && frac + eps > 1.0 && (d as u32) + 1 < r {
                out.push(digit(d as u32 + 1));
                break;
            }
            out.push(digit(d as u32));
            if frac < eps {
                break;
            }
        }
    }
    out.into_iter().collect()
}

pub fn is_space(c: u16) -> bool {
    matches!(c, 9..=13 | 32 | 0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff)
}

/// `Number(string)`.
pub fn parse(s: &JsStr) -> f64 {
    let Some(a) = s.as_ascii() else {
        let u = s.units();
        let st = u.iter().position(|c| !is_space(*c)).unwrap_or(u.len());
        let e = u.iter().rposition(|c| !is_space(*c)).map_or(st, |e| e + 1);
        return if st == 0 && e == u.len() { f64::NAN } else { parse(&JsStr::utf16(&u[st..e])) };
    };
    let t = a.trim_matches(|c: char| is_space(c as u16));
    if t.is_empty() {
        return 0.0;
    }
    let b = t.as_bytes();
    if b[0] == b'0' && b.len() > 2 {
        let r = match b[1] | 0x20 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 0,
        };
        if r > 0 {
            return t[2..].chars().try_fold(0.0, |a, c| c.to_digit(r).map(|d| a * r as f64 + d as f64)).unwrap_or(f64::NAN);
        }
    }
    match parse_prefix(t) {
        (v, n) if n == t.len() => v,
        _ => f64::NAN,
    }
}

/// Longest decimal literal at the start of `t`, and its length (0 when none).
pub fn parse_prefix(t: &str) -> (f64, usize) {
    let b = t.as_bytes();
    let sign = matches!(b.first(), Some(b'+' | b'-')) as usize;
    if t[sign..].starts_with("Infinity") {
        return (if b[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY }, sign + 8);
    }
    let run = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut e = run(sign);
    let mut n = e - sign;
    if b.get(e) == Some(&b'.') {
        let f = run(e + 1);
        n += f - e - 1;
        if n > 0 {
            e = f;
        }
    }
    if n == 0 {
        return (f64::NAN, 0);
    }
    if b.get(e).is_some_and(|c| c | 0x20 == b'e') {
        let s = e + 1 + matches!(b.get(e + 1), Some(b'+' | b'-')) as usize;
        let f = run(s);
        if f > s {
            e = f;
        }
    }
    (t[..e].parse().unwrap_or(f64::NAN), e)
}

#[inline(always)]
pub fn rem(x: f64, y: f64) -> f64 {
    let (i, j) = (x as i32, y as i32);
    if i as f64 == x && j as f64 == y && i > 0 && j > 0 { (i % j) as f64 } else { x % y }
}
#[inline]
pub fn to_int32(v: f64) -> i32 {
    let i = v as i32;
    if i as f64 == v {
        return i;
    }
    if !v.is_finite() {
        return 0;
    }
    if v.abs() < 9e18 {
        return v as i64 as i32;
    }
    (v.trunc() % 4294967296.0) as i64 as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting() {
        for (v, s) in [(0.1, "0.1"), (1e21, "1e+21"), (123456789012345680000.0, "123456789012345680000"), (1.5e-7, "1.5e-7"), (0.000001, "0.000001"), (-1.25, "-1.25"), (5e-324, "5e-324")] {
            assert_eq!(to_string(v), s);
        }
        assert_eq!((to_fixed(1.005, 2), to_fixed(2.5, 0), to_fixed(-0.0001, 2), to_fixed(9.995, 1)), ("1.00".into(), "3".into(), "0.00".into(), "10.0".into()));
        assert_eq!((to_precision(123.456, 4), to_precision(0.00001, 2), to_precision(1e10, 3)), ("123.5".into(), "0.000010".into(), "1.00e+10".into()));
        assert_eq!((to_radix(255.0, 16), to_radix(0.5, 2), to_radix(-35.0, 36)), ("ff".into(), "0.1".into(), "-z".into()));
        assert_eq!(to_int32(4294967295.0), -1);
        assert_eq!(to_int32(1e20), 1661992960);
    }
    #[test]
    fn parsing() {
        let p = |s| parse(&JsStr::new(s));
        assert_eq!((p(" 12.5 "), p(""), p("0x1f"), p("1e3"), p(".5"), p("5.")), (12.5, 0.0, 31.0, 1000.0, 0.5, 5.0));
        assert!(p("12px").is_nan() && p("1e").is_nan() && p("inf").is_nan() && p(".").is_nan());
        assert_eq!(parse_prefix("12.5px"), (12.5, 4));
    }
}
