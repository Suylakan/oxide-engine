//! Date, with the system's time zone rules.

use super::builtins::arg;
use super::value::*;
use super::vm::{Vm, R};
use crate::net::days_from_civil;

const DAY: f64 = 86_400_000.0;
pub const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(tz: *const u8, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    }
    fn ms(s: &SystemTime) -> f64 {
        super::make(s.year as f64, s.month as f64 - 1.0, s.day as f64, s.hour as f64, s.minute as f64, s.second as f64, 0.0)
    }
    /// Local time minus UTC at the given UTC instant, in milliseconds.
    pub fn offset(t: f64) -> f64 {
        let f = super::fields(t);
        if !(1970..=2100).contains(&f.y) {
            return offset_at(1_700_000_000_000.0);
        }
        offset_at(t)
    }
    fn offset_at(t: f64) -> f64 {
        let f = super::fields(t);
        let u = SystemTime { year: f.y as u16, month: f.mo as u16 + 1, dow: f.wd as u16, day: f.d as u16, hour: f.h as u16, minute: f.mi as u16, second: f.s as u16, ms: 0 };
        let mut l = SystemTime::default();
        // SAFETY: plain structs in, plain struct out; null selects the current zone.
        if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &u, &mut l) } == 0 {
            return 0.0;
        }
        ms(&l) - ms(&u)
    }
}
#[cfg(not(windows))]
mod sys {
    pub fn offset(_: f64) -> f64 {
        0.0
    }
}
pub fn offset(t: f64) -> f64 {
    if t.is_nan() { 0.0 } else { sys::offset(t) }
}
fn to_utc(local: f64) -> f64 {
    let o = offset(local);
    local - offset(local - o)
}

#[derive(Clone, Copy, Debug)]
pub struct Fields {
    pub y: i64,
    pub mo: i64,
    pub d: i64,
    pub h: i64,
    pub mi: i64,
    pub s: i64,
    pub ms: i64,
    pub wd: i64,
}
pub fn fields(t: f64) -> Fields {
    let days = (t / DAY).floor() as i64;
    let r = t.rem_euclid(DAY) as i64;
    // Civil date from day count, on years starting in March.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let mo = if mp < 10 { mp + 2 } else { mp - 10 };
    Fields { y: yoe + era * 400 + (mo < 2) as i64, mo, d: doy - (153 * mp + 2) / 5 + 1, h: r / 3_600_000, mi: r / 60_000 % 60, s: r / 1000 % 60, ms: r % 1000, wd: (days + 4).rem_euclid(7) }
}
pub fn make(y: f64, mo: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    if ![y, mo, d, h, mi, s, ms].iter().all(|v| v.is_finite()) {
        return f64::NAN;
    }
    let y = y.trunc() + (mo.trunc() / 12.0).floor();
    if y.abs() > 400_000.0 {
        return f64::NAN;
    }
    let days = days_from_civil(y as i64, mo.trunc().rem_euclid(12.0) as i64 + 1, 1) as f64 + d.trunc() - 1.0;
    days * DAY + h.trunc() * 3_600_000.0 + mi.trunc() * 60_000.0 + s.trunc() * 1000.0 + ms.trunc()
}
fn clip(t: f64) -> f64 {
    if t.abs() <= 8.64e15 { t.trunc() + 0.0 } else { f64::NAN }
}
pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

pub fn parse(s: &str) -> f64 {
    let s = s.trim();
    iso(s).unwrap_or_else(|| loose(s).unwrap_or(f64::NAN))
}
/// `YYYY-MM-DDTHH:mm:ss.sssZ` and its shorter forms.
fn iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let num = |a: usize, n: usize| s.get(a..a + n).filter(|t| t.bytes().all(|c| c.is_ascii_digit())).and_then(|t| t.parse::<f64>().ok());
    let (y, mut i) = match b.first()? {
        c @ (b'+' | b'-') => (num(1, 6)? * if *c == b'-' { -1.0 } else { 1.0 }, 7),
        _ => (num(0, 4)?, 4),
    };
    let (mut mo, mut d) = (1.0, 1.0);
    if b.get(i) == Some(&b'-') {
        mo = num(i + 1, 2)?;
        i += 3;
        if b.get(i) == Some(&b'-') {
            d = num(i + 1, 2)?;
            i += 3;
        }
    }
    if !(1.0..=12.0).contains(&mo) || !(1.0..=31.0).contains(&d) {
        return None;
    }
    if i == b.len() {
        return Some(make(y, mo - 1.0, d, 0.0, 0.0, 0.0, 0.0));
    }
    if !matches!(b[i], b'T' | b't' | b' ') {
        return None;
    }
    let h = num(i + 1, 2)?;
    if b.get(i + 3) != Some(&b':') {
        return None;
    }
    let mi = num(i + 4, 2)?;
    i += 6;
    let (mut sec, mut ms) = (0.0, 0.0);
    if b.get(i) == Some(&b':') {
        sec = num(i + 1, 2)?;
        i += 3;
        if matches!(b.get(i), Some(b'.' | b',')) {
            let e = b[i + 1..].iter().position(|c| !c.is_ascii_digit()).map_or(b.len(), |e| e + i + 1);
            ms = (format!("0.{}", &s[i + 1..e]).parse::<f64>().ok()? * 1000.0).floor();
            i = e;
        }
    }
    let t = make(y, mo - 1.0, d, h, mi, sec, ms);
    match s[i..].trim() {
        "" => Some(to_utc(t)),
        "Z" | "z" => Some(t),
        z => Some(t - zone(z)?),
    }
}
/// `+hh:mm` or `-hhmm`, in milliseconds.
fn zone(z: &str) -> Option<f64> {
    let sign = match z.as_bytes().first()? {
        b'+' => 1.0,
        b'-' => -1.0,
        _ => return None,
    };
    let d: String = z[1..].chars().filter(char::is_ascii_digit).collect();
    let v: f64 = d.parse().ok()?;
    let mins = if d.len() <= 2 { v * 60.0 } else { (v / 100.0).trunc() * 60.0 + v % 100.0 };
    Some(sign * mins * 60_000.0)
}
/// Formats like `Tue Mar 01 2022 10:00:00 GMT+0300`, `March 7, 2021 5:00 PM`, `3/7/2021`.
fn loose(s: &str) -> Option<f64> {
    let s = s.split('(').next().unwrap();
    let (mut y, mut mo, mut d) = (None, None, None);
    let (mut time, mut tz, mut pm) = ([0.0; 3], None, None);
    for w in s.split([' ', ',']).filter(|w| !w.is_empty()) {
        let l = w.to_ascii_lowercase();
        if w.contains(':') {
            for (i, p) in w.splitn(3, ':').enumerate() {
                time[i] = p.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()?;
            }
            if l.ends_with("pm") || l.ends_with("am") {
                pm = Some(l.ends_with("pm"));
            }
        } else if l == "am" || l == "pm" {
            pm = Some(l == "pm");
        } else if let Some(z) = l.strip_prefix("gmt").or(l.strip_prefix("utc")).or(l.strip_prefix('z')) {
            tz = Some(if z.is_empty() { 0.0 } else { zone(z)? });
        } else if (l.starts_with('+') || l.starts_with('-')) && l.len() == 5 {
            tz = zone(&l);
        } else if let Some(m) = MONTHS.iter().position(|m| l.len() >= 3 && m.to_ascii_lowercase().starts_with(l.trim_end_matches('.'))) {
            mo = Some(m as f64);
        } else if w.contains('/') || (w.contains('-') && w.len() > 5) {
            let p: Vec<f64> = w.split(['/', '-']).filter_map(|x| x.parse().ok()).collect();
            let [a, b, c] = p[..] else { return None };
            (mo, d, y) = if a > 31.0 { (Some(b - 1.0), Some(c), Some(a)) } else { (Some(a - 1.0), Some(b), Some(c)) };
        } else if let Ok(n) = l.trim_end_matches("st").trim_end_matches("nd").trim_end_matches("rd").trim_end_matches("th").parse::<f64>() {
            if d.is_none() && n <= 31.0 { d = Some(n) } else { y = Some(n) }
        } else if !DAYS.iter().any(|x| x.to_ascii_lowercase().starts_with(&l)) {
            return None;
        }
    }
    let mut y = y?;
    if y < 50.0 {
        y += 2000.0;
    } else if y < 100.0 {
        y += 1900.0;
    }
    if let Some(p) = pm {
        time[0] = time[0] % 12.0 + if p { 12.0 } else { 0.0 };
    }
    let t = make(y, mo?, d.unwrap_or(1.0), time[0], time[1], time[2], 0.0);
    Some(match tz {
        Some(z) => t - z,
        None => to_utc(t),
    })
}

fn this_time(vm: &mut Vm, t: &Value) -> R<f64> {
    match t.obj().map(|o| &o.data().kind) {
        Some(Kind::Date(d)) => Ok(*d),
        _ => Err(vm.type_error("this is not a Date object.")),
    }
}
fn zone_text(t: f64) -> String {
    let o = offset(t) / 60_000.0;
    format!("GMT{}{:02}{:02}", if o < 0.0 { '-' } else { '+' }, (o.abs() / 60.0) as i64, o.abs() as i64 % 60)
}
fn iso_text(t: f64) -> String {
    let f = fields(t);
    let y = if (0..=9999).contains(&f.y) { format!("{:04}", f.y) } else { format!("{}{:06}", if f.y < 0 { '-' } else { '+' }, f.y.abs()) };
    format!("{y}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", f.mo + 1, f.d, f.h, f.mi, f.s, f.ms)
}
pub fn text(t: f64, date: bool, time: bool) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    let f = fields(t + offset(t));
    let d = format!("{} {} {:02} {:04}", &DAYS[f.wd as usize][..3], &MONTHS[f.mo as usize][..3], f.d, f.y);
    let c = format!("{:02}:{:02}:{:02} {}", f.h, f.mi, f.s, zone_text(t));
    match (date, time) {
        (true, true) => format!("{d} {c}"),
        (true, _) => d,
        _ => c,
    }
}

pub fn install(vm: &mut Vm) {
    let p = vm.p.date;
    let c = vm.ctor("Date", 7, p, |vm, _, a| {
        if vm.new_target.is_undef() {
            return Ok(text(now(), true, true).into());
        }
        let proto = vm.proto_for(vm.p.date)?;
        let t = match a {
            [] => now(),
            [v] => match v.obj().map(|o| &o.data().kind) {
                Some(Kind::Date(d)) => *d,
                _ => match vm.to_primitive(v, "default")? {
                    Value::Str(s) => parse(&s.to_string()),
                    v => clip(vm.to_number(&v)?),
                },
            },
            _ => clip(to_utc(from_args(vm, a)?)),
        };
        Ok(vm.heap.alloc(Some(proto), Kind::Date(t)).into())
    });
    fn from_args(vm: &mut Vm, a: &[Value]) -> R<f64> {
        let mut n = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        for (i, v) in a.iter().take(7).enumerate() {
            n[i] = vm.to_number(v)?;
        }
        if (0.0..=99.0).contains(&n[0].trunc()) {
            n[0] = n[0].trunc() + 1900.0;
        }
        Ok(make(n[0], n[1], n[2], n[3], n[4], n[5], n[6]))
    }
    vm.def(c, "now", 0, |_, _, _| Ok(now().into()));
    vm.def(c, "parse", 1, |vm, _, a| Ok(parse(&vm.to_string(&arg(a, 0))?).into()));
    vm.def(c, "UTC", 7, |vm, _, a| Ok(clip(from_args(vm, a)?).into()));

    macro_rules! get {
        ($($l:literal $u:literal |$f:ident| $e:expr),* $(,)?) => { $(
            vm.def(p, $l, 0, |vm, t, _| { let t = this_time(vm, t)?; if t.is_nan() { return Ok(t.into()) } let $f = fields(t + offset(t)); Ok(($e as f64).into()) });
            vm.def(p, $u, 0, |vm, t, _| { let t = this_time(vm, t)?; if t.is_nan() { return Ok(t.into()) } let $f = fields(t); Ok(($e as f64).into()) });
        )* };
    }
    get! {
        "getFullYear" "getUTCFullYear" |f| f.y, "getMonth" "getUTCMonth" |f| f.mo, "getDate" "getUTCDate" |f| f.d, "getDay" "getUTCDay" |f| f.wd,
        "getHours" "getUTCHours" |f| f.h, "getMinutes" "getUTCMinutes" |f| f.mi, "getSeconds" "getUTCSeconds" |f| f.s, "getMilliseconds" "getUTCMilliseconds" |f| f.ms,
    }
    vm.def(p, "getYear", 0, |vm, t, _| { let t = this_time(vm, t)?; Ok(if t.is_nan() { t } else { fields(t + offset(t)).y as f64 - 1900.0 }.into()) });
    /// Replaces components from `first` on (0 = year … 6 = milliseconds).
    fn set(vm: &mut Vm, t: &Value, a: &[Value], first: usize, utc: bool) -> R {
        let old = this_time(vm, t)?;
        let base = if old.is_nan() { if first == 0 { 0.0 } else { f64::NAN } } else if utc { old } else { old + offset(old) };
        let mut n = if base.is_nan() { [f64::NAN; 7] } else { let f = fields(base); [f.y, f.mo, f.d, f.h, f.mi, f.s, f.ms].map(|v| v as f64) };
        let max = [3, 2, 1, 4, 3, 2, 1][first];
        n[first] = f64::NAN;
        for (i, v) in a.iter().take(max).enumerate() {
            n[first + i] = vm.to_number(v)?;
        }
        let r = make(n[0], n[1], n[2], n[3], n[4], n[5], n[6]);
        let r = clip(if utc { r } else { to_utc(r) });
        t.obj().unwrap().m().kind = Kind::Date(r);
        Ok(r.into())
    }
    macro_rules! put { ($($l:literal $u:literal $i:literal),*) => { $(
        vm.def(p, $l, 1, |vm, t, a| set(vm, t, a, $i, false));
        vm.def(p, $u, 1, |vm, t, a| set(vm, t, a, $i, true));
    )* }; }
    put!("setFullYear" "setUTCFullYear" 0, "setMonth" "setUTCMonth" 1, "setDate" "setUTCDate" 2, "setHours" "setUTCHours" 3, "setMinutes" "setUTCMinutes" 4, "setSeconds" "setUTCSeconds" 5, "setMilliseconds" "setUTCMilliseconds" 6);
    vm.def(p, "setTime", 1, |vm, t, a| {
        this_time(vm, t)?;
        let v = clip(vm.to_number(&arg(a, 0))?);
        t.obj().unwrap().m().kind = Kind::Date(v);
        Ok(v.into())
    });
    vm.def(p, "getTime", 0, |vm, t, _| Ok(this_time(vm, t)?.into()));
    vm.def(p, "valueOf", 0, |vm, t, _| Ok(this_time(vm, t)?.into()));
    vm.def(p, "getTimezoneOffset", 0, |vm, t, _| {
        let t = this_time(vm, t)?;
        Ok(if t.is_nan() { t } else { 0.0 - offset(t) / 60_000.0 }.into())
    });
    vm.def(p, "toISOString", 0, |vm, t, _| {
        let t = this_time(vm, t)?;
        if t.is_nan() { Err(vm.range_error("Invalid time value")) } else { Ok(iso_text(t).into()) }
    });
    vm.def(p, "toJSON", 1, |vm, t, _| match this_time(vm, t) {
        Ok(t) if t.is_nan() => Ok(Value::Null),
        _ => {
            let f = vm.get_v(t, Key::new("toISOString"))?;
            vm.call(&f, t, &[])
        }
    });
    vm.def(p, "toString", 0, |vm, t, _| Ok(text(this_time(vm, t)?, true, true).into()));
    vm.def(p, "toDateString", 0, |vm, t, _| Ok(text(this_time(vm, t)?, true, false).into()));
    vm.def(p, "toTimeString", 0, |vm, t, _| Ok(text(this_time(vm, t)?, false, true).into()));
    for n in ["toUTCString", "toGMTString"] {
        vm.def(p, n, 0, |vm, t, _| {
            let t = this_time(vm, t)?;
            if t.is_nan() {
                return Ok("Invalid Date".into());
            }
            let f = fields(t);
            Ok(format!("{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT", &DAYS[f.wd as usize][..3], f.d, &MONTHS[f.mo as usize][..3], f.y, f.h, f.mi, f.s).into())
        });
    }
    vm.def_sym(p, Key::sym_to_primitive, "[Symbol.toPrimitive]", 1, |vm, t, a| {
        let hint = vm.to_string(&arg(a, 0))?;
        for k in if hint == "number" { [Key::value_of, Key::to_string] } else { [Key::to_string, Key::value_of] } {
            let f = vm.get_v(t, k)?;
            if f.callable() {
                let r = vm.call(&f, t, &[])?;
                if r.obj().is_none() {
                    return Ok(r);
                }
            }
        }
        Err(vm.type_error("Cannot convert object to primitive value"))
    });
}
