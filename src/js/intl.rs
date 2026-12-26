//! Internationalization: collation, normalization, and the natives behind `intl.js`.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use super::builtins::arg;
use super::date;
use super::unidata::PAIRS;
use super::value::*;
use super::vm::Vm;

type Tables = (HashMap<u16, (u16, u16)>, HashMap<(u16, u16), u16>);
fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| (PAIRS.iter().map(|p| (p[0], (p[1], p[2]))).collect(), PAIRS.iter().map(|p| ((p[1], p[2]), p[0])).collect()))
}
fn decompose(c: char, out: &mut Vec<char>) {
    let u = c as u32;
    if (0xac00..0xd7a4).contains(&u) {
        // Hangul syllables decompose arithmetically.
        let s = u - 0xac00;
        out.push(char::from_u32(0x1100 + s / 588).unwrap());
        out.push(char::from_u32(0x1161 + s % 588 / 28).unwrap());
        if s % 28 > 0 {
            out.push(char::from_u32(0x11a7 + s % 28).unwrap());
        }
        return;
    }
    match u16::try_from(u).ok().and_then(|u| tables().0.get(&u)) {
        Some(&(a, b)) => {
            decompose(char::from_u32(a as u32).unwrap(), out);
            out.push(char::from_u32(b as u32).unwrap());
        }
        None => out.push(c),
    }
}
/// NFD, or NFC when `decomposed` is false.
pub fn normalize(s: &str, decomposed: bool) -> String {
    let mut v = Vec::with_capacity(s.len());
    s.chars().for_each(|c| decompose(c, &mut v));
    if decomposed {
        return v.into_iter().collect();
    }
    let mut out: Vec<char> = Vec::with_capacity(v.len());
    for c in v {
        if let Some(&l) = out.last() {
            let (a, b) = (l as u32, c as u32);
            let joined = if (0x1100..0x1113).contains(&a) && (0x1161..0x1176).contains(&b) {
                Some(0xac00 + ((a - 0x1100) * 21 + b - 0x1161) * 28)
            } else if (0xac00..0xd7a4).contains(&a) && (a - 0xac00) % 28 == 0 && (0x11a8..0x11c3).contains(&b) {
                Some(a + b - 0x11a7)
            } else if a < 0x10000 && b < 0x10000 {
                tables().1.get(&(a as u16, b as u16)).map(|c| *c as u32)
            } else {
                None
            };
            if let Some(j) = joined.and_then(char::from_u32) {
                *out.last_mut().unwrap() = j;
                continue;
            }
        }
        out.push(c);
    }
    out.into_iter().collect()
}
fn is_mark(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}
/// Alphabetical order: base letters first, then accents, then case.
pub fn compare(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (x, y) = (normalize(a, true), normalize(b, true));
    let base = |s: &str| -> Vec<(u8, char)> {
        s.chars()
            .filter(|c| !is_mark(*c))
            .flat_map(char::to_lowercase)
            .map(|c| (if c.is_whitespace() { 0 } else if c.is_alphabetic() { 3 } else if c.is_numeric() { 2 } else { 1 }, c))
            .collect()
    };
    base(&x).cmp(&base(&y)).then_with(|| x.to_lowercase().cmp(&y.to_lowercase())).then_with(|| {
        // Lowercase sorts before uppercase.
        x.chars().zip(y.chars()).map(|(p, q)| p.is_uppercase().cmp(&q.is_uppercase())).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
    })
}
fn system_locale() -> &'static str {
    static L: OnceLock<String> = OnceLock::new();
    L.get_or_init(|| {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
            }
            let mut b = [0u16; 85];
            // SAFETY: the buffer has the documented maximum length.
            let n = unsafe { GetUserDefaultLocaleName(b.as_mut_ptr(), 85) };
            if n > 1 {
                return String::from_utf16_lossy(&b[..n as usize - 1]);
            }
        }
        "en-US".into()
    })
}

pub fn install(vm: &mut Vm) {
    let h = vm.object();
    vm.def(h, "compare", 2, |vm, _, a| {
        let (x, y) = (vm.to_string(&arg(a, 0))?, vm.to_string(&arg(a, 1))?);
        Ok(Value::Num(compare(&x, &y) as i32 as f64))
    });
    // [year, month, day, weekday, hour, minute, second, ms, offset] in local time or UTC.
    vm.def(h, "fields", 2, |vm, _, a| {
        let t = vm.to_number(&arg(a, 0))?;
        let off = if arg(a, 1).truthy() { 0.0 } else { date::offset(t) };
        let f = date::fields(t + off);
        let v = [f.y, f.mo, f.d, f.wd, f.h, f.mi, f.s, f.ms, off as i64 / 60_000].iter().map(|v| Value::Num(*v as f64)).collect();
        Ok(vm.array(v))
    });
    vm.set_s(h, "locale", system_locale());
    let f = vm.run_script(include_str!("intl.js"), "native", 0).and_then(|f| vm.call(&f, &Value::Undefined, &[h.into()]));
    if let Err(e) = f {
        panic!("intl: {}", vm.brief(&e));
    }
}
